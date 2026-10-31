//! The schema.org/Dataset JSON-LD extractor on several shapes (hand-written pages: the shapes follow schema.org's own examples and
//! what publishers embed), malformed JSON, non-Dataset nodes, robots.txt handling and the page-list provider.

use corpusforge::catalog::http::{FakeClock, Fetcher, FixtureHttp, RateLimiter};
use corpusforge::catalog::schemaorg::{
    json_ld_blocks, parse_schema_org_datasets, parse_size, Robots, SchemaOrg,
};
use corpusforge::catalog::{LicClass, SearchOpts, Source};
use std::rc::Rc;

const URL: &str = "https://data.example.org/ds/1";

fn page(blocks: &[&str]) -> String {
    let mut s = String::from("<html><head><title>x</title>");
    for b in blocks {
        s.push_str(&format!(
            "<script type=\"application/ld+json\">{b}</script>"
        ));
    }
    s.push_str("</head><body><script>var x = {\"@type\":\"Dataset\",\"name\":\"not json-ld\"};</script></body></html>");
    s
}

#[test]
fn a_plain_dataset_node() {
    let html = page(&[r#"{
      "@context":"https://schema.org/","@type":"Dataset","name":"Ocean Temps","description":"Daily sea temperature.",
      "url":"https://data.example.org/ocean","identifier":"doi:10.1234/ocean","license":"https://creativecommons.org/licenses/by/4.0/",
      "keywords":"ocean, temperature , climate","inLanguage":"en","dateModified":"2025-02-03","creator":{"@type":"Organization","name":"NOAA"},
      "sameAs":["https://example.org/a"],"isAccessibleForFree":true,
      "distribution":[{"@type":"DataDownload","encodingFormat":"CSV","contentUrl":"https://data.example.org/ocean.csv","contentSize":"12 MB"},
                      {"@type":"DataDownload","encodingFormat":"CSV","contentUrl":"https://data.example.org/ocean2.csv","contentSize":"1000"}]}"#]);
    let v = parse_schema_org_datasets(&html, URL);
    assert_eq!(v.len(), 1, "the non-ld+json script is ignored");
    let r = &v[0];
    assert_eq!(r.source, "schema-org");
    assert_eq!(
        r.id,
        "schema-org:https://data.example.org/ds/1#doi:10.1234/ocean"
    );
    assert_eq!(r.title, "Ocean Temps");
    assert_eq!(r.url, "https://data.example.org/ocean");
    assert_eq!(r.licence.class, LicClass::Open);
    assert_eq!(r.licence.spdx.as_deref(), Some("CC-BY-4.0"));
    assert_eq!(r.tags, vec!["ocean", "temperature", "climate"]);
    assert_eq!(r.formats, vec!["CSV"]);
    assert_eq!(r.files.len(), 2);
    assert_eq!(r.files[0].size, Some(12_000_000));
    assert_eq!(r.size_bytes, Some(12_001_000));
    assert_eq!(r.languages, vec!["en"]);
    assert_eq!(r.updated_at.as_deref(), Some("2025-02-03"));
    assert_eq!(r.revision, None);
    let ex = r.extra.as_ref().unwrap();
    assert_eq!(ex.str_at("creator"), Some("NOAA"));
    assert_eq!(r.provenance.endpoint, URL);
    assert_eq!(
        r.retrieved_at, "",
        "the pure extractor does not know the time"
    );
}

#[test]
fn graph_array_and_data_catalog_shapes() {
    let graph = r#"{"@context":"https://schema.org","@graph":[{"@type":"WebSite","name":"Site"},{"@type":"Dataset","name":"G1","license":"MIT"},
                    {"@type":["Thing","Dataset"],"name":"G2"}]}"#;
    let arr = r#"[{"@type":"Dataset","name":"A1"},{"@type":"Person","name":"Not a dataset"},{"@type":"schema:Dataset","name":"A2"}]"#;
    let cat = r#"{"@type":"DataCatalog","name":"Cat","dataset":[{"@type":"Dataset","name":"C1"},{"@type":"Dataset","name":"C2"}]}"#;
    let one = r#"{"@type":"DataCatalog","name":"Cat","dataset":{"@type":"Dataset","name":"C3"}}"#;
    let names = |b: &str| {
        parse_schema_org_datasets(&page(&[b]), URL)
            .into_iter()
            .map(|r| r.title)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(graph), vec!["G1", "G2"]);
    assert_eq!(names(arr), vec!["A1", "A2"]);
    assert_eq!(names(cat), vec!["C1", "C2"]);
    assert_eq!(names(one), vec!["C3"]);
    // several blocks on one page, document order
    let v = parse_schema_org_datasets(&page(&[arr, cat]), URL);
    assert_eq!(v.len(), 4);
    // without an identifier the id is derived from the name, stably
    assert_eq!(v[0].id, "schema-org:https://data.example.org/ds/1#a1");
    assert_eq!(v[0].url, URL, "no url on the node: the page url");
    assert_eq!(v[0].licence.class, LicClass::Unknown);
}

#[test]
fn license_shapes_object_array_and_unknown() {
    let nodes = r#"[
      {"@type":"Dataset","name":"L1","license":{"@type":"CreativeWork","name":"Custom","url":"https://example.org/eula"}},
      {"@type":"Dataset","name":"L2","license":["https://creativecommons.org/licenses/by-nc/4.0/"]},
      {"@type":"Dataset","name":"L3","license":"https://creativecommons.org/publicdomain/zero/1.0/"},
      {"@type":"Dataset","name":"L4"}]"#;
    let v = parse_schema_org_datasets(&page(&[nodes]), URL);
    assert_eq!(v.len(), 4, "no licence is never a reason to drop a dataset");
    assert_eq!(
        (v[0].licence.class, v[0].licence.raw.as_deref()),
        (LicClass::Unknown, Some("Custom"))
    );
    assert_eq!(v[1].licence.class, LicClass::NonCommercial);
    assert_eq!(v[2].licence.spdx.as_deref(), Some("CC0-1.0"));
    assert_eq!(v[3].licence.raw, None);
}

#[test]
fn malformed_and_hostile_input_never_panics() {
    let bad: &[&str] = &[
        "{not json",
        "",
        "null",
        "42",
        "\"Dataset\"",
        r#"{"@type":"Dataset"}"#,
        r#"{"@type":"Dataset","name":""}"#,
        r#"{"@type":"Dataset","name":"dup","name":"again"}"#,
        r#"{"@type":{"x":1},"name":"y"}"#,
        r#"{"@graph":7}"#,
        r#"{"@type":"Dataset","name":"d","distribution":7,"keywords":7,"license":7,"identifier":{"value":"v"}}"#,
        "[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[",
    ];
    for b in bad {
        let v = parse_schema_org_datasets(&page(&[b]), URL);
        assert!(v.len() <= 1, "{b}: {}", v.len());
    }
    // unterminated tags and scripts
    for html in [
        "<script type=\"application/ld+json\">{\"@type\":\"Dataset\",\"name\":\"x\"}",
        "<script type=\"application/ld+json\"",
        "<script",
        "",
        "<SCRIPT TYPE='APPLICATION/LD+JSON'>{\"@type\":\"Dataset\",\"name\":\"upper\"}</SCRIPT>",
    ] {
        let _ = parse_schema_org_datasets(html, URL);
    }
    let v = parse_schema_org_datasets(
        "<SCRIPT TYPE='APPLICATION/LD+JSON'>{\"@type\":\"Dataset\",\"name\":\"upper\"}</SCRIPT>",
        URL,
    );
    assert_eq!(
        v.len(),
        1,
        "tag and type matching is case-insensitive and accepts single quotes"
    );
    // one bad block does not hide a good one
    let v = parse_schema_org_datasets(
        &page(&["{oops", r#"{"@type":"Dataset","name":"good"}"#]),
        URL,
    );
    assert_eq!(
        v.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
        vec!["good"]
    );
    assert_eq!(json_ld_blocks(&page(&["{}", "[]"])).len(), 2);
}

#[test]
fn sizes() {
    assert_eq!(parse_size("1024"), Some(1024));
    assert_eq!(parse_size("1.5 GB"), Some(1_500_000_000));
    assert_eq!(parse_size("2 MiB"), Some(2 * 1024 * 1024));
    assert_eq!(parse_size("1,000 KB"), Some(1_000_000));
    assert_eq!(parse_size("big"), None);
    assert_eq!(parse_size("12 parsecs"), None);
    assert_eq!(parse_size(""), None);
    // a partial total is never reported
    let v = parse_schema_org_datasets(
        &page(&[
            r#"{"@type":"Dataset","name":"p","distribution":[{"contentUrl":"https://a/1","contentSize":"1 KB"},{"contentUrl":"https://a/2"}]}"#,
        ]),
        URL,
    );
    assert_eq!(v[0].size_bytes, None);
}

#[test]
fn robots_rules() {
    let r = Robots::parse(
        "# c\nUser-agent: *\nDisallow: /private\nDisallow: /*.json$\nAllow: /private/open\n\nUser-agent: badbot\nDisallow: /\n\nUser-agent: corpusforge\nDisallow: /nocf\n",
    );
    // the group naming us wins over `*`
    assert!(r.allowed("corpusforge", "/private/x"));
    assert!(!r.allowed("corpusforge", "/nocf/a"));
    assert!(!r.allowed("badbot", "/anything"));
    let star = Robots::parse(
        "User-agent: *\nDisallow: /private\nDisallow: /*.json$\nAllow: /private/open\n",
    );
    assert!(!star.allowed("other", "/private/x"));
    assert!(
        star.allowed("other", "/private/open/y"),
        "the longer Allow wins"
    );
    assert!(!star.allowed("other", "/a/b.json"));
    assert!(star.allowed("other", "/a/b.json5"));
    assert!(star.allowed("other", "/public"));
    assert!(Robots::default().allowed("x", "/"));
    assert!(!Robots::parse("User-agent: *\nDisallow: /").allowed("x", "/a"));
    assert!(
        Robots::parse("User-agent: *\nDisallow:").allowed("x", "/a"),
        "an empty Disallow allows everything"
    );
}

fn provider(h: &Rc<FixtureHttp>, pages: &[&str]) -> SchemaOrg {
    let f = Rc::new(Fetcher::new(
        Box::new(h.clone()),
        Box::new(FakeClock::new(1_793_330_075.0)),
        RateLimiter::new(0.0),
        None,
    ));
    SchemaOrg::new(f, pages.iter().map(|s| s.to_string()).collect())
}

#[test]
fn provider_honours_robots_filters_by_query_and_stamps_provenance() {
    let ok = page(&[
        r#"{"@type":"Dataset","name":"Ocean Temps","description":"sea"}"#,
        r#"{"@type":"Dataset","name":"Soil Moisture"}"#,
    ]);
    let h = Rc::new(
        FixtureHttp::new()
            .route(
                "https://data.example.org/robots.txt",
                200,
                "User-agent: *\nDisallow: /secret\n",
            )
            .route("https://data.example.org/ok", 200, &ok)
            .route("https://data.example.org/secret/p", 200, &ok)
            .route("https://down.example.org/robots.txt", 503, "")
            .route("https://down.example.org/p", 200, &ok)
            .route("https://gone.example.org/robots.txt", 404, "")
            .route("https://gone.example.org/p", 200, &ok),
    );
    let p = provider(
        &h,
        &[
            "https://data.example.org/ok",
            "https://data.example.org/secret/p",
            "http://plain.example.org/x",
            "https://down.example.org/p",
            "https://gone.example.org/p",
        ],
    );
    let v = p
        .search(
            "ocean",
            &SearchOpts {
                kind: None,
                limit: 10,
            },
        )
        .unwrap();
    let urls: Vec<String> = h.requests().iter().map(|r| r.url.clone()).collect();
    assert!(
        !urls.iter().any(|u| u.contains("/secret/p")),
        "a disallowed path is never fetched: {urls:?}"
    );
    assert!(
        !urls.iter().any(|u| u == "https://down.example.org/p"),
        "robots.txt unavailable (5xx) means do not crawl"
    );
    assert!(
        urls.iter().any(|u| u == "https://gone.example.org/p"),
        "robots.txt 404 means no restrictions"
    );
    assert_eq!(
        urls.iter()
            .filter(|u| u.ends_with("/robots.txt") && u.contains("data.example.org"))
            .count(),
        1,
        "robots.txt is fetched once per host"
    );
    assert_eq!(v.len(), 2, "one match on each readable page");
    assert!(v.iter().all(|r| r.title == "Ocean Temps"));
    assert_eq!(v[0].retrieved_at, "2026-10-30T03:14:35Z");
    assert_eq!(v[0].provenance.http_status, 200);
    assert_eq!(v[0].provenance.response_sha256.len(), 64);
    assert_eq!(v[0].provenance.query, "ocean");
    let skipped = p.skipped.borrow().join("|");
    assert!(
        skipped.contains("secret/p: disallowed by robots.txt") && skipped.contains("not https"),
        "{skipped}"
    );
    assert!(urls.iter().all(|u| u.starts_with("https://")));
}

#[test]
fn provider_needs_pages_and_parses_the_page_list() {
    let h = Rc::new(FixtureHttp::new());
    assert!(provider(&h, &[])
        .search("x", &SearchOpts::default())
        .unwrap_err()
        .contains("--pages"));
    assert_eq!(
        SchemaOrg::parse_page_list("# c\n\n https://a/1 \nhttps://b/2\n"),
        vec!["https://a/1", "https://b/2"]
    );
}
