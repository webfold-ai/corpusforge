//! Provider parsers against recorded fixtures (tests/fixtures/catalog/, each a trimmed real response probed on 2026-10-30,
//! except where a test says it is hand-written). No network: the Http seam is a `FixtureHttp`.

use corpusforge::catalog::hf::HuggingFace;
use corpusforge::catalog::http::{FakeClock, Fetcher, FixtureHttp, RateLimiter};
use corpusforge::catalog::kaggle::{Kaggle, KaggleAuth};
use corpusforge::catalog::ngc::Ngc;
use corpusforge::catalog::pirateface::Pirateface;
use corpusforge::catalog::{sha256_hex, Gate, Kind, LicClass, SearchOpts, Source};
use std::rc::Rc;

fn fx(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/catalog")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn fetcher(f: &Rc<FixtureHttp>) -> Rc<Fetcher> {
    Rc::new(Fetcher::new(
        Box::new(f.clone()),
        Box::new(FakeClock::new(1_793_330_075.0)),
        RateLimiter::new(0.0),
        None,
    ))
}

const CLIMB: &str = "15905979e830dc1a9dc91ce2587a9c2b8fa62424";

fn hf_with_detail() -> (Rc<FixtureHttp>, HuggingFace) {
    let h = Rc::new(
        FixtureHttp::new()
            .route("https://huggingface.co/api/datasets?search=climbmix", 200, &fx("hf_datasets_list.json"))
            .route("https://huggingface.co/api/datasets?search=nemotron", 200, &fx("hf_nvidia_datasets_list.json"))
            .route("https://huggingface.co/api/models?search=qwen", 200, &fx("hf_models_list.json"))
            .route("https://huggingface.co/api/datasets/gvlassis/ClimbMix?blobs=true", 200, &fx("hf_dataset_detail.json"))
            .route("https://huggingface.co/api/datasets/severo/test_gated?blobs=true", 200, &fx("hf_dataset_gated.json"))
            .route("https://huggingface.co/api/datasets/gvlassis/ClimbMix/parquet", 200, &fx("hf_parquet.json"))
            .route_with(
                &format!("https://huggingface.co/api/datasets/gvlassis/ClimbMix/tree/{CLIMB}?recursive=true"),
                200,
                &[("link", "<https://huggingface.co/api/datasets/gvlassis/ClimbMix/tree/x?cursor=abc>; rel=\"next\"")],
                &fx("hf_tree_recursive_page1.json"),
            )
            .route("https://huggingface.co/api/datasets/gvlassis/ClimbMix/tree/x?cursor=abc", 200, &fx("hf_tree_cluster1.json"))
            .route("https://huggingface.co/api/datasets/gvlassis/ClimbMix/tree/", 200, &fx("hf_tree_cluster1.json")),
    );
    let p = HuggingFace::new(fetcher(&h), None);
    (h, p)
}

#[test]
fn hf_search_parses_licence_revision_provenance() {
    let (h, p) = hf_with_detail();
    let v = p
        .search(
            "climbmix",
            &SearchOpts {
                kind: None,
                limit: 5,
            },
        )
        .unwrap();
    assert_eq!(v.len(), 3);
    assert_eq!(
        h.requests()[0].url,
        "https://huggingface.co/api/datasets?search=climbmix&limit=5&full=true"
    );
    let n = &v[0];
    assert_eq!(
        (n.source.as_str(), n.id.as_str(), n.kind),
        ("huggingface", "hf:nvidia/Nemotron-ClimbMix", Kind::Dataset)
    );
    assert_eq!(n.licence.raw.as_deref(), Some("cc-by-nc-4.0"));
    assert_eq!(n.licence.class, LicClass::NonCommercial);
    assert_eq!(
        n.revision.as_deref(),
        Some("5eaa64b9c0c85b7f56af01d7dffdb0795816b12b")
    );
    assert_eq!(n.access.gated, Gate::No);
    assert_eq!(n.downloads, Some(11495));
    assert_eq!(n.languages, vec!["en"]);
    assert!(n.description.chars().count() <= 2000);
    assert_eq!(n.provenance.http_status, 200);
    assert_eq!(
        n.provenance.response_sha256,
        sha256_hex(fx("hf_datasets_list.json").as_bytes())
    );
    assert_eq!(n.provenance.endpoint, h.requests()[0].url);
    assert_eq!(v[1].id, "hf:karpathy/climbmix-400b-shuffle");
    assert_eq!(v[1].licence.spdx.as_deref(), Some("MIT"));
    assert_eq!(
        v[1].size_bytes, None,
        "a list payload has no size: null, not 0"
    );
}

#[test]
fn hf_detail_pins_the_known_climbmix_revision_and_keeps_a_null_licence_null() {
    let (_, p) = hf_with_detail();
    let r = p.show("hf:gvlassis/ClimbMix").unwrap();
    assert_eq!(r.revision.as_deref(), Some(CLIMB));
    assert_eq!(r.licence.raw, None);
    assert_eq!(
        r.licence.class,
        LicClass::Unknown,
        "no licence is recorded as unknown and the result is still returned"
    );
    assert_eq!(r.formats, vec!["parquet"]);
    assert_eq!(r.modalities, vec!["text"]);
    assert_eq!(r.size_bytes, Some(987_800_622_961));
    assert_eq!(r.files[0].path, ".gitattributes");
    assert_eq!(r.files[0].size, Some(2461));
    assert_eq!(r.files[0].sha256, None);
}

#[test]
fn hf_models_use_the_models_endpoint_and_the_license_tag() {
    let (_, p) = hf_with_detail();
    let v = p
        .search(
            "qwen",
            &SearchOpts {
                kind: Some(Kind::Model),
                limit: 2,
            },
        )
        .unwrap();
    assert_eq!(v.len(), 2);
    assert!(
        v.iter()
            .all(|r| r.kind == Kind::Model && r.id.starts_with("hf:models/")),
        "{:?}",
        v.iter().map(|r| &r.id).collect::<Vec<_>>()
    );
    assert!(v
        .iter()
        .all(|r| r.url.starts_with("https://huggingface.co/") && !r.url.contains("/datasets/")));
    // licence comes from a `license:` tag when the list payload has no cardData
    assert!(v.iter().any(|r| r.licence.raw.is_some()));
}

#[test]
fn nvidia_hf_route_sends_author_nvidia() {
    let (h, _) = hf_with_detail();
    let p = HuggingFace::nvidia(fetcher(&h), None);
    let v = p
        .search(
            "nemotron",
            &SearchOpts {
                kind: None,
                limit: 2,
            },
        )
        .unwrap();
    assert!(
        h.requests().last().unwrap().url.contains("author=nvidia"),
        "{:?}",
        h.requests().last()
    );
    assert!(
        !v.is_empty()
            && v.iter()
                .all(|r| r.source == "nvidia-hf" && r.id.starts_with("hf:nvidia/"))
    );
}

#[test]
fn hf_token_goes_in_a_header_only_when_set() {
    let (h, p) = hf_with_detail();
    p.show("hf:gvlassis/ClimbMix").unwrap();
    assert!(h.requests().last().unwrap().headers.is_empty());
    let p2 = HuggingFace::new(fetcher(&h), Some("hf_tok".into()));
    p2.show("hf:gvlassis/ClimbMix").unwrap();
    let last = h.requests().last().cloned().unwrap();
    assert!(last
        .headers
        .iter()
        .any(|(k, v)| k == "Authorization" && v == "Bearer hf_tok"));
    assert!(!last.url.contains("hf_tok"));
}

#[test]
fn gated_repo_is_reported_and_resolve_refuses_without_a_token() {
    let (h, p) = hf_with_detail();
    let r = p.show("hf:severo/test_gated").unwrap();
    assert_eq!(r.access.gated, Gate::Manual);
    assert_eq!(r.access.auth_required, Some(true));
    assert_eq!(r.access.terms_acceptance, Some(true));
    let n_before = h.requests().len();
    let e = p.resolve("hf:severo/test_gated", None).unwrap_err();
    assert!(e.contains("gated") && e.contains("HF_TOKEN"), "{e}");
    assert!(
        h.requests()[n_before..]
            .iter()
            .all(|q| !q.url.contains("/tree/")),
        "a refused resolve must not touch the file listing"
    );
}

#[test]
fn gated_repo_with_a_token_still_stops_when_the_hub_says_no() {
    let h = Rc::new(
        FixtureHttp::new()
            .route(
                "https://huggingface.co/api/datasets/severo/test_gated?blobs=true",
                200,
                &fx("hf_dataset_gated.json"),
            )
            .route(
                "https://huggingface.co/api/datasets/severo/test_gated/tree/",
                401,
                "{\"error\":\"Access to dataset is restricted\"}",
            ),
    );
    let p = HuggingFace::new(fetcher(&h), Some("tok".into()));
    let e = p.resolve("hf:severo/test_gated", None).unwrap_err();
    assert!(e.contains("401") && e.contains("gated"), "{e}");
}

#[test]
fn resolve_pins_the_commit_and_follows_pagination_with_lfs_sha256() {
    let (h, p) = hf_with_detail();
    let r = p.resolve("hf:gvlassis/ClimbMix", None).unwrap();
    assert_eq!(r.revision.as_deref(), Some(CLIMB));
    let tree_calls: Vec<String> = h
        .requests()
        .iter()
        .map(|q| q.url.clone())
        .filter(|u| u.contains("/tree/"))
        .collect();
    assert_eq!(tree_calls.len(), 2, "{tree_calls:?}");
    assert!(
        tree_calls[0].contains(&format!("/tree/{CLIMB}?recursive=true")),
        "the tree is read at the pinned commit, not main"
    );
    let lfs = r
        .files
        .iter()
        .find(|f| f.path == "cluster_id=1/train-00000-of-00027.parquet")
        .expect("file from page 2");
    assert_eq!(lfs.size, Some(275_448_674));
    assert_eq!(
        lfs.sha256.as_deref(),
        Some("85789f1df0bb0ead85653fa58237de07e72977853af0bc4eb3aec85a131b7065")
    );
    assert!(r
        .extra
        .as_ref()
        .unwrap()
        .str_at("tree_response_sha256")
        .is_some());
    // directories are not files
    assert!(r.files.iter().all(|f| !f.path.is_empty()));
    let e = r.canonical();
    assert!(e.contains("\"files\":["));
}

#[test]
fn a_link_header_pointing_off_the_hub_is_refused() {
    let h = Rc::new(
        FixtureHttp::new()
            .route(
                "https://huggingface.co/api/datasets/gvlassis/ClimbMix?blobs=true",
                200,
                &fx("hf_dataset_detail.json"),
            )
            .route_with(
                "https://huggingface.co/api/datasets/gvlassis/ClimbMix/tree/",
                200,
                &[("link", "<https://evil.test/steal>; rel=\"next\"")],
                "[]",
            ),
    );
    let p = HuggingFace::new(fetcher(&h), Some("tok".into()));
    assert!(p
        .resolve("hf:gvlassis/ClimbMix", None)
        .unwrap_err()
        .contains("refusing to follow"));
    assert!(h.requests().iter().all(|q| !q.url.contains("evil.test")));
}

#[test]
fn file_entry_reads_the_parent_directory() {
    let (h, p) = hf_with_detail();
    let e = p
        .file_entry(
            "hf:gvlassis/ClimbMix",
            CLIMB,
            "cluster_id=1/train-00000-of-00027.parquet",
        )
        .unwrap();
    assert_eq!(
        e.sha256.as_deref(),
        Some("85789f1df0bb0ead85653fa58237de07e72977853af0bc4eb3aec85a131b7065")
    );
    assert!(h
        .requests()
        .last()
        .unwrap()
        .url
        .contains("/tree/15905979e830dc1a9dc91ce2587a9c2b8fa62424/cluster_id%3D1?"));
    assert!(p
        .file_entry("hf:gvlassis/ClimbMix", CLIMB, "cluster_id=1/nope.bin")
        .is_err());
}

#[test]
fn parquet_shards_flatten_and_404_is_empty() {
    let (h, p) = hf_with_detail();
    let v = p.parquet_shards("hf:gvlassis/ClimbMix").unwrap();
    assert_eq!(v.len(), 2);
    assert!(v[0].ends_with("cluster_id=1/train/0.parquet"));
    let h2 = Rc::new(FixtureHttp::new().route(
        "https://huggingface.co/api/datasets/a/b/parquet",
        404,
        "{}",
    ));
    assert!(HuggingFace::new(fetcher(&h2), None)
        .parquet_shards("hf:a/b")
        .unwrap()
        .is_empty());
    let _ = h;
}

#[test]
fn hf_errors_are_errors_not_empty_lists() {
    let h = Rc::new(
        FixtureHttp::new()
            .route(
                "https://huggingface.co/api/datasets?search=boom",
                500,
                "oops",
            )
            .route("https://huggingface.co/api/datasets/a/gone", 404, "{}"),
    );
    let p = HuggingFace::new(fetcher(&h), None);
    assert!(p
        .search("boom", &SearchOpts::default())
        .unwrap_err()
        .contains("500"));
    assert!(p.show("hf:a/gone").unwrap_err().contains("not found"));
    assert!(p.show("hf:not-an-id").is_err());
}

// ---- Kaggle -------------------------------------------------------------------------------------------------------

#[test]
fn kaggle_without_credentials_is_a_clear_error_and_makes_no_request() {
    let h = Rc::new(FixtureHttp::new());
    let k = Kaggle::new(fetcher(&h), None, false);
    let e = k.search("titanic", &SearchOpts::default()).unwrap_err();
    assert!(
        e.contains("credentials required") && e.contains("KAGGLE_KEY"),
        "{e}"
    );
    assert!(h.requests().is_empty());
    assert!(k
        .show("kaggle:a/b")
        .unwrap_err()
        .contains("credentials required"));
}

#[test]
fn kaggle_401_is_credentials_required_not_an_empty_list() {
    let h =
        Rc::new(FixtureHttp::new().route("https://www.kaggle.com/api/v1/datasets/list", 401, "{}"));
    let auth = KaggleAuth::Basic {
        user: "u".into(),
        key: "k".into(),
    };
    let e = Kaggle::new(fetcher(&h), Some(auth), false)
        .search("x", &SearchOpts::default())
        .unwrap_err();
    assert!(
        e.contains("credentials required") && e.contains("401"),
        "{e}"
    );
}

#[test]
fn kaggle_parses_a_recorded_list_response_and_sends_basic_auth_in_a_header() {
    let h = Rc::new(FixtureHttp::new().route(
        "https://www.kaggle.com/api/v1/datasets/list?search=titanic&page=1",
        200,
        &fx("kaggle_datasets_list.json"),
    ));
    let auth = KaggleAuth::Basic {
        user: "u".into(),
        key: "k".into(),
    };
    let v = Kaggle::new(fetcher(&h), Some(auth), false)
        .search(
            "titanic",
            &SearchOpts {
                kind: None,
                limit: 5,
            },
        )
        .unwrap();
    assert_eq!(v.len(), 2);
    let r = &v[0];
    assert_eq!(
        (r.id.as_str(), r.source.as_str()),
        ("kaggle:heptapod/titanic", "kaggle")
    );
    assert_eq!(r.title, "Titanic");
    assert_eq!(r.size_bytes, Some(11090));
    assert_eq!(r.licence.class, LicClass::Open, "{:?}", r.licence);
    assert_eq!(
        r.licence.raw.as_deref(),
        Some("Database: Open Database, Contents: Database Contents")
    );
    assert_eq!(
        r.revision, None,
        "a Kaggle version number is not a commit sha"
    );
    assert_eq!(r.downloads, Some(172_090));
    assert_eq!(r.likes, Some(2175));
    assert_eq!(r.access.auth_required, Some(true));
    let q = h.requests()[0].clone();
    assert!(q
        .headers
        .iter()
        .any(|(k, v)| k == "Authorization" && v == "Basic dTpr"));
    assert!(!q.url.contains("dTpr"));
}

#[test]
fn kaggle_show_uses_the_view_endpoint() {
    let h = Rc::new(FixtureHttp::new().route(
        "https://www.kaggle.com/api/v1/datasets/view/heptapod/titanic",
        200,
        &fx("kaggle_dataset_view.json"),
    ));
    let k = Kaggle::new(fetcher(&h), None, true);
    let r = k.show("kaggle:heptapod/titanic").unwrap();
    assert_eq!(r.id, "kaggle:heptapod/titanic");
    assert!(r
        .provenance
        .note
        .as_deref()
        .unwrap()
        .contains("without credentials"));
    assert!(k
        .search(
            "x",
            &SearchOpts {
                kind: Some(Kind::Model),
                limit: 1
            }
        )
        .is_err());
}

// ---- NVIDIA NGC ----------------------------------------------------------------------------------------------------

#[test]
fn ngc_parses_a_recorded_search_and_needs_no_key() {
    let h = Rc::new(FixtureHttp::new().route(
        "https://api.ngc.nvidia.com/v2/search/catalog/resources/MODEL?q=",
        200,
        &fx("ngc_model_search.json"),
    ));
    let n = Ngc::new(fetcher(&h));
    let v = n
        .search(
            "nemotron",
            &SearchOpts {
                kind: Some(Kind::Model),
                limit: 10,
            },
        )
        .unwrap();
    assert!(!v.is_empty());
    let r = &v[0];
    assert_eq!(r.source, "nvidia-ngc");
    assert!(r.id.starts_with("ngc:nvidia/"), "{}", r.id);
    assert_eq!(r.kind, Kind::Model);
    assert_eq!(r.revision, None);
    assert_eq!(r.licence.class, LicClass::Unknown);
    assert!(r.licence.raw.is_none());
    assert!(h.requests()[0].headers.is_empty(), "no key is sent");
    assert!(h.requests()[0].url.contains("%22query%22%3A%22nemotron%22"));
    // show is an exact-id search
    let again = n.show(&r.id).unwrap();
    assert_eq!(again.id, r.id);
    assert!(n.show("ngc:nvidia/nemo/definitely-not-there").is_err());
}

#[test]
fn ngc_401_is_credentials_required() {
    let h = Rc::new(FixtureHttp::new().route(
        "https://api.ngc.nvidia.com/",
        401,
        "{\"requestStatus\":{\"statusCode\":\"UNAUTHORIZED\"}}",
    ));
    let e = Ngc::new(fetcher(&h))
        .search("x", &SearchOpts::default())
        .unwrap_err();
    assert!(e.contains("credentials required"), "{e}");
}

// ---- pirateface ----------------------------------------------------------------------------------------------------

#[test]
fn pirateface_search_parses_the_recorded_terminal_listing() {
    let h = Rc::new(FixtureHttp::new().route(
        "https://pirateface.co/s/qwen",
        200,
        &fx("pirateface_search_qwen.txt"),
    ));
    let v = Pirateface::new(fetcher(&h))
        .search(
            "qwen",
            &SearchOpts {
                kind: None,
                limit: 10,
            },
        )
        .unwrap();
    assert_eq!(v.len(), 7);
    let r = &v[0];
    assert_eq!(
        (r.id.as_str(), r.kind, r.source.as_str()),
        ("pirateface:Qwen/Qwen3.8-27B", Kind::Model, "pirateface")
    );
    let ex = r.extra.as_ref().unwrap();
    assert_eq!(
        ex.str_at("info_hash"),
        Some("d394d1807bc3d6407b6bbb04da24094d69277f86")
    );
    assert_eq!(ex.get("seeders").and_then(|j| j.as_i64()), Some(29));
    assert_eq!(ex.str_at("size_display"), Some("56 GB"));
    assert!(
        ex.get("rescued").unwrap().is_null(),
        "the terminal listing carries no Rescued marker, so none is asserted"
    );
    assert_eq!(
        r.size_bytes, None,
        "a rounded display size is not a byte count"
    );
    assert_eq!(r.licence.class, LicClass::Unknown);
    assert!(r.provenance.note.as_deref().unwrap().contains("no licence"));
    assert_eq!(r.access.terms_acceptance, None);
    assert_eq!(
        r.revision.as_deref(),
        Some("1d4bf0f2ff6012fd82039f2fa52739d0dd7c60c0")
    );
    let m = r.mirror_of.as_ref().unwrap();
    assert_eq!(m.str_at("id"), Some("hf:models/Qwen/Qwen3.8-27B"));
    assert_eq!(m.get("verified").and_then(|j| j.as_bool()), Some(false));
    assert!(
        v.iter().any(|r| r
            .extra
            .as_ref()
            .unwrap()
            .get("size_display")
            .unwrap()
            .is_null()),
        "a '-' size stays null"
    );
    assert!(h.requests()[0].headers.is_empty());
    assert_eq!(
        v[0].provenance.response_sha256,
        sha256_hex(fx("pirateface_search_qwen.txt").as_bytes())
    );
}

#[test]
fn pirateface_empty_listing_is_empty_and_a_dataset_kind_is_an_error() {
    let h = Rc::new(FixtureHttp::new().route(
        "https://pirateface.co/s/zzzzqqq",
        200,
        &fx("pirateface_search_empty.txt"),
    ));
    let p = Pirateface::new(fetcher(&h));
    assert!(p
        .search("zzzzqqq", &SearchOpts::default())
        .unwrap()
        .is_empty());
    assert!(p
        .search(
            "x",
            &SearchOpts {
                kind: Some(Kind::Dataset),
                limit: 1
            }
        )
        .is_err());
    let h2 = Rc::new(FixtureHttp::new().route(
        "https://pirateface.co/s/kimi+k3",
        200,
        "garbage\nmore garbage",
    ));
    assert!(
        Pirateface::new(fetcher(&h2))
            .search("kimi k3", &SearchOpts::default())
            .is_err(),
        "words are joined with + and an unknown format is an error"
    );
}

#[test]
fn pirateface_enrichment_takes_the_licence_from_hugging_face_and_flags_terms() {
    let listing = "google/gemma-4-26B-A4B-it   52 GB  25 seeds  magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&ws=https%3A%2F%2Fpirateface.co%2Fapi%2Fws%2Fgoogle%2Fgemma-4-26B-A4B-it%2Fbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb%2F\nghost/gone-model   -  3 seeds  magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc\n";
    let hfj = "{\"id\":\"google/gemma-4-26B-A4B-it\",\"sha\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\"gated\":\"manual\",\"cardData\":{\"license\":\"gemma\"},\"tags\":[]}";
    let h = Rc::new(
        FixtureHttp::new()
            .route("https://pirateface.co/s/gemma", 200, listing)
            .route(
                "https://huggingface.co/api/models/google/gemma-4-26B-A4B-it",
                200,
                hfj,
            )
            .route(
                "https://huggingface.co/api/models/ghost/gone-model",
                404,
                "{}",
            ),
    );
    let f = fetcher(&h);
    let p = Pirateface::new(f.clone()).with_hf_enrichment(HuggingFace::new(f, None));
    let v = p
        .search(
            "gemma",
            &SearchOpts {
                kind: None,
                limit: 10,
            },
        )
        .unwrap();
    assert_eq!(v[0].licence.raw.as_deref(), Some("gemma"));
    assert_eq!(v[0].licence.class, LicClass::Restricted);
    assert_eq!(v[0].access.terms_acceptance, Some(true));
    assert_eq!(
        v[0].mirror_of
            .as_ref()
            .unwrap()
            .get("verified")
            .and_then(|j| j.as_bool()),
        Some(true)
    );
    assert!(v[0]
        .provenance
        .note
        .as_deref()
        .unwrap()
        .contains("Hugging Face page"));
    assert_eq!(v[1].licence.class, LicClass::Unknown);
    assert!(v[1].provenance.note.as_deref().unwrap().contains("404"));
    assert!(v[1]
        .extra
        .as_ref()
        .unwrap()
        .get("rescued")
        .unwrap()
        .is_null());
}
