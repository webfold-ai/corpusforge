//! schema.org/Dataset JSON-LD: the data Google Dataset Search indexes. Google Dataset Search has NO public API and its UI is never
//! scraped here; publishers embed `<script type="application/ld+json">` blocks describing their datasets, and this module reads
//! those from pages the caller supplies (or a URL list, fetched politely: `/robots.txt` fetched and honoured per host).
//!
//! [`parse_schema_org_datasets`] is PURE (no I/O, no clock): HTML text and the page URL in, records out, so webfold can feed it
//! rendered pages. It never panics on malformed JSON (a bad block is skipped), takes `Dataset` nodes anywhere in a top-level array,
//! an `@graph`, or `DataCatalog.dataset`, and ignores every other node type. `retrieved_at` and the HTTP half of `provenance` are
//! left empty for the caller to stamp ([`stamp`]); `licence` is recorded and classified (URLs like creativecommons.org are mapped),
//! never a reason to drop a dataset.

use super::http::{host_of, Fetcher};
use super::record::{
    truncate_chars, Access, DatasetRecord, FileEntry, Gate, Kind, MAX_DESCRIPTION_CHARS,
};
use super::{classify_licence, iso8601, Res, SearchOpts, Source};
use crate::compiler::json::Json;
use apeiron::map::hashtrinity::Table;
use std::rc::Rc;

/// The raw text of every `<script type="application/ld+json">` block, in document order.
pub fn json_ld_blocks(html: &str) -> Vec<&str> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find("<script") {
        let start = at + i;
        let Some(gt) = lower[start..].find('>') else {
            break;
        };
        let tag = &lower[start..start + gt];
        let body_start = start + gt + 1;
        let Some(end) = lower[body_start..].find("</script") else {
            break;
        };
        if tag.contains("application/ld+json") {
            out.push(&html[body_start..body_start + end]);
        }
        at = body_start + end + 8;
    }
    out
}

fn type_names(n: &Json) -> Vec<String> {
    let norm = |s: &str| s.rsplit(['/', ':', '#']).next().unwrap_or(s).to_string();
    match n.get("@type") {
        Some(Json::Str(s)) => vec![norm(s)],
        Some(Json::Arr(a)) => a.iter().filter_map(Json::as_str).map(norm).collect(),
        _ => Vec::new(),
    }
}

/// Collects `Dataset` nodes from one parsed JSON-LD value.
fn collect<'a>(j: &'a Json, out: &mut Vec<&'a Json>, depth: usize) {
    if depth > 8 {
        return;
    }
    match j {
        Json::Arr(a) => a.iter().for_each(|x| collect(x, out, depth + 1)),
        Json::Obj(_) => {
            let types = type_names(j);
            if types.iter().any(|t| t == "Dataset") {
                out.push(j);
            }
            if types.iter().any(|t| t == "DataCatalog") {
                if let Some(d) = j.get("dataset") {
                    collect(d, out, depth + 1);
                }
            }
            if let Some(g) = j.get("@graph") {
                collect(g, out, depth + 1);
            }
        }
        _ => {}
    }
}

/// A string, or the first string found in a list / an object's `name`, `@id`, `url` or `value`.
fn text(j: Option<&Json>) -> Option<String> {
    match j? {
        Json::Str(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Json::Int(i) => Some(i.to_string()),
        Json::Arr(a) => a.iter().find_map(|x| text(Some(x))),
        o @ Json::Obj(_) => ["name", "@id", "url", "value", "identifier"]
            .iter()
            .find_map(|k| text(o.get(k))),
        _ => None,
    }
}

fn texts(j: Option<&Json>) -> Vec<String> {
    match j {
        Some(Json::Arr(a)) => a.iter().filter_map(|x| text(Some(x))).collect(),
        Some(x) => text(Some(x)).into_iter().collect(),
        None => Vec::new(),
    }
}

/// `"12 MB"`, `"1.5 GiB"`, `"1024"` (bytes) -> bytes. Decimal for KB/MB/GB/TB, binary for KiB/...; anything else is None.
pub fn parse_size(s: &str) -> Option<u64> {
    let t = s.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(t.len());
    let num: f64 = t[..split].replace(',', "").parse().ok()?;
    let mult: f64 = match t[split..].trim().to_ascii_lowercase().as_str() {
        "" | "b" | "byte" | "bytes" => 1.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024.0_f64.powi(4),
        _ => return None,
    };
    let v = num * mult;
    (v.is_finite() && (0.0..1.8e19).contains(&v)).then_some(v as u64)
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn dataset_record(n: &Json, page_url: &str) -> Option<DatasetRecord> {
    let name = text(n.get("name")).or_else(|| text(n.get("headline")))?;
    let ident = text(n.get("identifier"));
    let url = text(n.get("url")).unwrap_or_else(|| page_url.to_string());
    let key = ident.clone().unwrap_or_else(|| slug(&name));
    let page_base = page_url.split('#').next().unwrap_or(page_url);
    let mut r = DatasetRecord::new(
        "schema-org",
        &format!("schema-org:{page_base}#{key}"),
        Kind::Dataset,
        &name,
        &url,
    );
    r.description = truncate_chars(
        &texts(n.get("description")).join("\n"),
        MAX_DESCRIPTION_CHARS,
    );
    let lic = text(n.get("license"));
    r.licence = classify_licence(lic.as_deref());
    r.access = Access {
        gated: Gate::Unknown,
        auth_required: if n.get("isAccessibleForFree").and_then(Json::as_bool) == Some(false) {
            Some(true)
        } else {
            None
        },
        terms_acceptance: None,
    };
    let dists: Vec<&Json> = match n.get("distribution") {
        Some(Json::Arr(a)) => a.iter().collect(),
        Some(o @ Json::Obj(_)) => vec![o],
        _ => Vec::new(),
    };
    for d in dists {
        let size = match d.get("contentSize") {
            Some(Json::Int(i)) if *i >= 0 => Some(*i as u64),
            Some(Json::Str(s)) => parse_size(s),
            _ => None,
        };
        if let Some(fmt) = text(d.get("encodingFormat")) {
            if !r.formats.contains(&fmt) {
                r.formats.push(fmt);
            }
        }
        if let Some(cu) = text(d.get("contentUrl")) {
            r.files.push(FileEntry {
                path: cu,
                size,
                sha256: None,
            });
        }
    }
    // A total only when every listed file stated its size: a partial sum would read as a real size.
    if !r.files.is_empty() && r.files.iter().all(|f| f.size.is_some()) {
        r.size_bytes = Some(r.files.iter().filter_map(|f| f.size).sum());
    }
    r.languages = texts(n.get("inLanguage"));
    r.tags = match n.get("keywords") {
        Some(Json::Str(s)) => s
            .split(',')
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect(),
        other => texts(other),
    };
    r.updated_at = text(n.get("dateModified"));
    r.discovered_via = "schema.org-jsonld".into();
    r.provenance.query = page_url.to_string();
    r.provenance.endpoint = page_url.to_string();
    let mut ex = Json::obj()
        .with("page_url", Json::s(page_url))
        .with("identifier", ident.as_deref().map_or(Json::Null, Json::s))
        .with(
            "creator",
            text(n.get("creator")).map_or(Json::Null, Json::Str),
        )
        .with(
            "version",
            text(n.get("version")).map_or(Json::Null, Json::Str),
        )
        .with(
            "date_published",
            text(n.get("datePublished")).map_or(Json::Null, Json::Str),
        );
    let same = texts(n.get("sameAs"));
    ex = ex.with("same_as", Json::strs(&same));
    r.extra = Some(ex);
    Some(r)
}

/// Every schema.org `Dataset` described by JSON-LD in `html`. Pure; malformed blocks are skipped. See the module doc.
pub fn parse_schema_org_datasets(html: &str, page_url: &str) -> Vec<DatasetRecord> {
    let mut out = Vec::new();
    for block in json_ld_blocks(html) {
        let Ok(j) = Json::parse(block.trim().trim_start_matches('\u{feff}')) else {
            continue;
        };
        let mut nodes = Vec::new();
        collect(&j, &mut nodes, 0);
        out.extend(
            nodes
                .into_iter()
                .filter_map(|n| dataset_record(n, page_url)),
        );
    }
    out
}

/// Fills the fetch-time parts of a record produced by the pure extractor.
pub fn stamp(r: &mut DatasetRecord, retrieved_at: &str, status: u16, sha256: &str) {
    r.retrieved_at = retrieved_at.to_string();
    r.provenance.http_status = status;
    r.provenance.response_sha256 = sha256.to_string();
}

/// (user-agent tokens, (allow, path pattern) rules)
type RobotsGroup = (Vec<String>, Vec<(bool, String)>);

/// A parsed robots.txt (RFC 9309 subset: groups, `Allow`/`Disallow`, `*` and `$`, longest match wins, Allow wins a tie).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Robots {
    groups: Vec<RobotsGroup>,
}

impl Robots {
    pub fn parse(text: &str) -> Robots {
        let mut groups: Vec<RobotsGroup> = Vec::new();
        let mut last_was_agent = false;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "user-agent" => {
                    if !last_was_agent || groups.is_empty() {
                        groups.push((Vec::new(), Vec::new()));
                    }
                    if let Some(g) = groups.last_mut() {
                        g.0.push(v.to_ascii_lowercase());
                    }
                    last_was_agent = true;
                }
                "allow" | "disallow" => {
                    last_was_agent = false;
                    if let Some(g) = groups.last_mut() {
                        g.1.push((k == "allow", v.to_string()));
                    }
                }
                _ => {}
            }
        }
        Robots { groups }
    }

    /// May `agent` (a product token such as `corpusforge`) fetch `path` (with query)? The group naming the agent wins over `*`.
    pub fn allowed(&self, agent: &str, path: &str) -> bool {
        let agent = agent.to_ascii_lowercase();
        let named = self
            .groups
            .iter()
            .filter(|g| g.0.iter().any(|a| a != "*" && agent.contains(a.as_str())));
        let rules: Vec<&(bool, String)> = if named.clone().next().is_some() {
            named.flat_map(|g| g.1.iter()).collect()
        } else {
            self.groups
                .iter()
                .filter(|g| g.0.iter().any(|a| a == "*"))
                .flat_map(|g| g.1.iter())
                .collect()
        };
        let mut best: Option<(usize, bool)> = None;
        for (allow, pat) in rules {
            if pat.is_empty() || !pattern_match(pat, path) {
                continue;
            }
            let len = pat.len();
            best = match best {
                Some((l, a)) if l > len || (l == len && a) => Some((l, a)),
                _ => Some((len, *allow)),
            };
        }
        best.is_none_or(|(_, a)| a)
    }
}

/// robots pattern match: prefix match with `*` wildcards and an optional trailing `$` anchor.
fn pattern_match(pat: &str, path: &str) -> bool {
    let (pat, anchored) = pat.strip_suffix('$').map_or((pat, false), |p| (p, true));
    let parts: Vec<&str> = pat.split('*').collect();
    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            if !path.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if let Some(f) = path[pos..].find(part) {
            pos += f + part.len();
        } else {
            return false;
        }
    }
    !anchored || pos == path.len() || parts.last().is_some_and(|l| l.is_empty())
}

/// `/path?query` of an https URL.
fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.find(['/', '?']).map_or("/", |i| &rest[i..])
}

/// The page-list provider: fetches each listed page (https only, robots honoured per host) and extracts its JSON-LD datasets.
pub struct SchemaOrg {
    f: Rc<Fetcher>,
    pages: Vec<String>,
    robots: std::cell::RefCell<Table<String, Robots>>,
    pub skipped: std::cell::RefCell<Vec<String>>,
}

pub const AGENT: &str = "corpusforge";

impl SchemaOrg {
    pub fn new(f: Rc<Fetcher>, pages: Vec<String>) -> SchemaOrg {
        SchemaOrg {
            f,
            pages,
            robots: std::cell::RefCell::new(Table::new()),
            skipped: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// One URL per line; blank lines and `#` comments are ignored.
    pub fn parse_page_list(text: &str) -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect()
    }

    /// robots.txt for the host: 2xx parsed, 4xx means none (everything allowed, RFC 9309), 5xx or a transport failure means
    /// the host is treated as disallowing everything.
    fn robots_for(&self, url: &str) -> Robots {
        let host = host_of(url).to_string();
        if let Some(r) = self.robots.borrow().get_exact(&host) {
            return r.clone();
        }
        let r = match self.f.get(&format!("https://{host}/robots.txt"), &[]) {
            Ok(x) if x.status / 100 == 2 => Robots::parse(&x.body),
            Ok(x) if x.status / 100 == 4 => Robots::default(),
            _ => Robots::parse("User-agent: *\nDisallow: /"),
        };
        self.robots.borrow_mut().put(host, r.clone());
        r
    }

    fn matches(r: &DatasetRecord, query: &str) -> bool {
        let hay = format!("{} {} {}", r.title, r.description, r.tags.join(" ")).to_lowercase();
        query
            .split_whitespace()
            .all(|w| hay.contains(&w.to_lowercase()))
    }
}

impl Source for SchemaOrg {
    fn name(&self) -> &'static str {
        "schema-org"
    }

    fn kinds(&self) -> &'static [Kind] {
        &[Kind::Dataset]
    }

    fn search(&self, query: &str, opts: &SearchOpts) -> Res<Vec<DatasetRecord>> {
        if opts.kind == Some(Kind::Model) {
            return Err("schemaorg: only datasets are described by schema.org/Dataset".into());
        }
        if self.pages.is_empty() {
            return Err("schemaorg: no pages to read; pass --pages FILE (one https URL per line). Google Dataset Search has no API and is not scraped".into());
        }
        let mut out = Vec::new();
        for url in &self.pages {
            if !url.starts_with("https://") {
                self.skipped.borrow_mut().push(format!("{url}: not https"));
                continue;
            }
            if !self.robots_for(url).allowed(AGENT, path_of(url)) {
                self.skipped
                    .borrow_mut()
                    .push(format!("{url}: disallowed by robots.txt"));
                continue;
            }
            let r = self.f.get(url, &[])?;
            if r.status != 200 {
                self.skipped
                    .borrow_mut()
                    .push(format!("{url}: HTTP {}", r.status));
                continue;
            }
            let now = iso8601(self.f.now_s() as u64);
            for mut rec in parse_schema_org_datasets(&r.body, url) {
                stamp(&mut rec, &now, r.status, &r.sha256);
                rec.provenance.query = query.to_string();
                if Self::matches(&rec, query) {
                    out.push(rec);
                }
            }
        }
        out.truncate(opts.limit);
        Ok(out)
    }

    fn show(&self, id: &str) -> Res<DatasetRecord> {
        let page = id
            .strip_prefix("schema-org:")
            .unwrap_or(id)
            .split('#')
            .next()
            .unwrap_or("")
            .to_string();
        SchemaOrg::new(self.f.clone(), vec![page])
            .search(
                "",
                &SearchOpts {
                    kind: None,
                    limit: 1000,
                },
            )?
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| format!("schemaorg: no dataset '{id}' on that page"))
    }
}
