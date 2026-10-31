//! The catalog record, schema v1 (docs/CATALOG.md): canonical JSON, a content-hash, and the licence classifier.
//!
//! The licence is RECORDED (`raw`, exactly as the source gave it) and coarsely CLASSIFIED (`class`, plus an `spdx` id when the
//! raw string names one). The class is a filter label for a human, not a legal reading, and no result is ever dropped for it.
//! Unknown stays null: a source that gave no size has `size_bytes: null`, never 0.

use super::{sha256_hex, Res};
use crate::compiler::json::Json;

pub const SCHEMA: i64 = 1;
pub const MAX_DESCRIPTION_CHARS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dataset,
    Model,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Dataset => "dataset",
            Kind::Model => "model",
        }
    }
    pub fn parse(s: &str) -> Res<Kind> {
        match s {
            "dataset" => Ok(Kind::Dataset),
            "model" => Ok(Kind::Model),
            o => Err(format!("kind must be dataset or model, not '{o}'")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LicClass {
    Open,
    Restricted,
    NonCommercial,
    Unknown,
}

impl LicClass {
    pub fn name(self) -> &'static str {
        match self {
            LicClass::Open => "open",
            LicClass::Restricted => "restricted",
            LicClass::NonCommercial => "noncommercial",
            LicClass::Unknown => "unknown",
        }
    }
    fn parse(s: &str) -> LicClass {
        match s {
            "open" => LicClass::Open,
            "restricted" => LicClass::Restricted,
            "noncommercial" => LicClass::NonCommercial,
            _ => LicClass::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Licence {
    pub raw: Option<String>,
    pub spdx: Option<String>,
    pub class: LicClass,
}

impl Licence {
    pub fn none() -> Licence {
        Licence {
            raw: None,
            spdx: None,
            class: LicClass::Unknown,
        }
    }
}

/// (normalised raw id, SPDX id or "", class). Hugging Face card ids are the main input; `normalise` folds spacing and case.
const TABLE: &[(&str, &str, LicClass)] = &[
    ("mit", "MIT", LicClass::Open),
    ("apache-2.0", "Apache-2.0", LicClass::Open),
    ("bsd", "", LicClass::Open),
    ("bsd-2-clause", "BSD-2-Clause", LicClass::Open),
    ("bsd-3-clause", "BSD-3-Clause", LicClass::Open),
    ("isc", "ISC", LicClass::Open),
    ("mpl-2.0", "MPL-2.0", LicClass::Open),
    ("unlicense", "Unlicense", LicClass::Open),
    ("wtfpl", "WTFPL", LicClass::Open),
    ("zlib", "Zlib", LicClass::Open),
    ("gpl-2.0", "GPL-2.0-only", LicClass::Open),
    ("gpl-3.0", "GPL-3.0-only", LicClass::Open),
    ("lgpl-3.0", "LGPL-3.0-only", LicClass::Open),
    ("agpl-3.0", "AGPL-3.0-only", LicClass::Open),
    ("cc0-1.0", "CC0-1.0", LicClass::Open),
    ("cc-by-2.0", "CC-BY-2.0", LicClass::Open),
    ("cc-by-3.0", "CC-BY-3.0", LicClass::Open),
    ("cc-by-4.0", "CC-BY-4.0", LicClass::Open),
    ("cc-by-sa-3.0", "CC-BY-SA-3.0", LicClass::Open),
    ("cc-by-sa-4.0", "CC-BY-SA-4.0", LicClass::Open),
    ("odc-by", "ODC-By-1.0", LicClass::Open),
    ("odbl", "ODbL-1.0", LicClass::Open),
    ("pddl", "PDDL-1.0", LicClass::Open),
    ("cdla-permissive-1.0", "CDLA-Permissive-1.0", LicClass::Open),
    ("cdla-permissive-2.0", "CDLA-Permissive-2.0", LicClass::Open),
    ("openmdw-1.1", "OpenMDW-1.1", LicClass::Open),
    ("cc-by-nc-2.0", "CC-BY-NC-2.0", LicClass::NonCommercial),
    ("cc-by-nc-3.0", "CC-BY-NC-3.0", LicClass::NonCommercial),
    ("cc-by-nc-4.0", "CC-BY-NC-4.0", LicClass::NonCommercial),
    (
        "cc-by-nc-sa-3.0",
        "CC-BY-NC-SA-3.0",
        LicClass::NonCommercial,
    ),
    (
        "cc-by-nc-sa-4.0",
        "CC-BY-NC-SA-4.0",
        LicClass::NonCommercial,
    ),
    (
        "cc-by-nc-nd-4.0",
        "CC-BY-NC-ND-4.0",
        LicClass::NonCommercial,
    ),
    ("cdla-sharing-1.0", "CDLA-Sharing-1.0", LicClass::Restricted),
    ("cc-by-nd-4.0", "CC-BY-ND-4.0", LicClass::Restricted),
    ("openrail", "", LicClass::Restricted),
    ("openrail++", "", LicClass::Restricted),
    ("creativeml-openrail-m", "", LicClass::Restricted),
    ("bigscience-openrail-m", "", LicClass::Restricted),
    ("bigscience-bloom-rail-1.0", "", LicClass::Restricted),
    ("bigcode-openrail-m", "", LicClass::Restricted),
    ("gemma", "", LicClass::Restricted),
    ("llama2", "", LicClass::Restricted),
    ("llama3", "", LicClass::Restricted),
    ("llama3.1", "", LicClass::Restricted),
    ("llama3.2", "", LicClass::Restricted),
    ("llama3.3", "", LicClass::Restricted),
    ("llama4", "", LicClass::Restricted),
    ("deepseek", "", LicClass::Restricted),
    // 'other' and the free-text placeholders say a custom licence exists but not which: unknown, not open and not restricted.
    ("other", "", LicClass::Unknown),
    ("unknown", "", LicClass::Unknown),
];

fn normalise(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace([' ', '_'], "-")
}

/// Classifies one licence string as a source gave it: a Hugging Face id (`cc-by-4.0`), a schema.org licence URL, or Kaggle's
/// free text (`CC0: Public Domain`). `None` and the empty string classify as unknown with `raw: None`.
pub fn classify_licence(raw: Option<&str>) -> Licence {
    let raw = match raw.map(str::trim) {
        Some(r) if !r.is_empty() => r,
        _ => return Licence::none(),
    };
    let n = normalise(raw);
    let from_table = |id: &str| {
        TABLE
            .iter()
            .find(|(k, _, _)| *k == id)
            .map(|(_, s, c)| (s.to_string(), *c))
    };
    let mk = |spdx: String, class: LicClass| Licence {
        raw: Some(raw.to_string()),
        spdx: if spdx.is_empty() { None } else { Some(spdx) },
        class,
    };
    if let Some((s, c)) = from_table(&n) {
        return mk(s, c);
    }
    if let Some(id) = licence_url_id(&n) {
        if let Some((s, c)) = from_table(&id) {
            return mk(s, c);
        }
    }
    // Kaggle-style free text. Order matters: the NC and SA forms contain the plain "cc by" text.
    let t = raw.to_ascii_lowercase();
    let has = |s: &str| t.contains(s);
    let guess = if has("cc0") || has("public domain") {
        Some("cc0-1.0")
    } else if has("cc by-nc-sa") || has("cc by-nc-nd") || has("cc by-nc") {
        Some("cc-by-nc-4.0")
    } else if has("cc by-sa 4.0") {
        Some("cc-by-sa-4.0")
    } else if has("cc by-sa 3.0") {
        Some("cc-by-sa-3.0")
    } else if has("cc by 4.0") {
        Some("cc-by-4.0")
    } else if has("odbl") || has("open database") {
        Some("odbl")
    } else if has("apache 2.0") || has("apache-2.0") {
        Some("apache-2.0")
    } else if has("gpl 2") || has("gpl-2") {
        Some("gpl-2.0")
    } else if has("gpl 3") || has("gpl-3") {
        Some("gpl-3.0")
    } else {
        None
    };
    if let Some((s, c)) = guess.and_then(from_table) {
        return mk(s, c);
    }
    // Any other cc-by-nc-* spelling is noncommercial even if the version is not in the table.
    if n.starts_with("cc-by-nc") {
        return mk(String::new(), LicClass::NonCommercial);
    }
    mk(String::new(), LicClass::Unknown)
}

/// `https://creativecommons.org/licenses/by-nc/4.0/` -> `cc-by-nc-4.0`; `.../publicdomain/zero/1.0/` -> `cc0-1.0`;
/// `https://spdx.org/licenses/MIT` -> `mit`; `https://opensource.org/licenses/MIT` -> `mit`. Input is already normalised.
fn licence_url_id(n: &str) -> Option<String> {
    let rest = n
        .strip_prefix("https://")
        .or_else(|| n.strip_prefix("http://"))?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    if let Some(p) = rest.strip_prefix("creativecommons.org/") {
        let parts: Vec<&str> = p.trim_end_matches('/').split('/').collect();
        return match parts.as_slice() {
            ["licenses", kind, ver, ..] => Some(format!("cc-{kind}-{ver}")),
            ["publicdomain", "zero", ver, ..] => Some(format!("cc0-{ver}")),
            _ => None,
        };
    }
    for host in [
        "spdx.org/licenses/",
        "opensource.org/licenses/",
        "opensource.org/license/",
    ] {
        if let Some(p) = rest.strip_prefix(host) {
            return Some(
                p.trim_end_matches('/')
                    .trim_end_matches(".html")
                    .to_string(),
            );
        }
    }
    None
}

/// Hugging Face `gated`: `false`, `"auto"`, `"manual"` (and `true` in old payloads).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    No,
    Yes,
    Auto,
    Manual,
    Unknown,
}

impl Gate {
    pub fn is_gated(self) -> bool {
        matches!(self, Gate::Yes | Gate::Auto | Gate::Manual)
    }
    fn to_json(self) -> Json {
        match self {
            Gate::No => Json::Bool(false),
            Gate::Yes => Json::Bool(true),
            Gate::Auto => Json::s("auto"),
            Gate::Manual => Json::s("manual"),
            Gate::Unknown => Json::Null,
        }
    }
    pub fn from_json(j: Option<&Json>) -> Gate {
        match j {
            Some(Json::Bool(false)) => Gate::No,
            Some(Json::Bool(true)) => Gate::Yes,
            Some(Json::Str(s)) if s == "auto" => Gate::Auto,
            Some(Json::Str(s)) if s == "manual" => Gate::Manual,
            _ => Gate::Unknown,
        }
    }
}

/// `auth_required` and `terms_acceptance` are `None` where the source does not say (schema v1 allows null there).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub gated: Gate,
    pub auth_required: Option<bool>,
    pub terms_acceptance: Option<bool>,
}

impl Access {
    pub fn unknown() -> Access {
        Access {
            gated: Gate::Unknown,
            auth_required: None,
            terms_acceptance: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    pub query: String,
    pub endpoint: String,
    pub http_status: u16,
    pub response_sha256: String,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DatasetRecord {
    pub source: String,
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub description: String,
    pub url: String,
    pub licence: Licence,
    pub access: Access,
    /// A commit sha, or None. Version labels (Kaggle `1`, NGC `2.0`) are not commit shas and go in `extra`.
    pub revision: Option<String>,
    pub size_bytes: Option<u64>,
    pub files: Vec<FileEntry>,
    pub formats: Vec<String>,
    pub modalities: Vec<String>,
    pub languages: Vec<String>,
    pub tags: Vec<String>,
    pub downloads: Option<u64>,
    pub likes: Option<u64>,
    pub updated_at: Option<String>,
    pub retrieved_at: String,
    pub discovered_via: String,
    pub provenance: Provenance,
    /// pirateface: the Hugging Face repo this torrent claims to mirror (`{id, revision, verified, basis}`).
    pub mirror_of: Option<Json>,
    /// Source-specific extras (magnet info-hash, seeders, schema.org creator, ...). Never read by the compiler.
    pub extra: Option<Json>,
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn opt_u64(v: Option<u64>) -> Json {
    match v {
        Some(n) if n <= i64::MAX as u64 => Json::Int(n as i64),
        Some(n) => Json::Num(n as f64),
        None => Json::Null,
    }
}

impl DatasetRecord {
    /// A record with every optional piece empty; providers fill what the source said.
    pub fn new(source: &str, id: &str, kind: Kind, title: &str, url: &str) -> DatasetRecord {
        DatasetRecord {
            source: source.into(),
            id: id.into(),
            kind,
            title: title.into(),
            description: String::new(),
            url: url.into(),
            licence: Licence::none(),
            access: Access::unknown(),
            revision: None,
            size_bytes: None,
            files: Vec::new(),
            formats: Vec::new(),
            modalities: Vec::new(),
            languages: Vec::new(),
            tags: Vec::new(),
            downloads: None,
            likes: None,
            updated_at: None,
            retrieved_at: String::new(),
            discovered_via: String::new(),
            provenance: Provenance {
                query: String::new(),
                endpoint: String::new(),
                http_status: 0,
                response_sha256: String::new(),
                note: None,
            },
            mirror_of: None,
            extra: None,
        }
    }

    fn body(&self, volatile: bool) -> Json {
        let strs = |v: &[String]| Json::strs(v);
        let mut o = Json::obj()
            .with("schema", Json::Int(SCHEMA))
            .with("source", Json::s(&self.source))
            .with("id", Json::s(&self.id))
            .with("kind", Json::s(self.kind.name()))
            .with("title", Json::s(&self.title))
            .with(
                "description",
                Json::Str(truncate_chars(&self.description, MAX_DESCRIPTION_CHARS)),
            )
            .with("url", Json::s(&self.url))
            .with(
                "licence",
                Json::obj()
                    .with("raw", Json::opt_s(&self.licence.raw))
                    .with("spdx", Json::opt_s(&self.licence.spdx))
                    .with("class", Json::s(self.licence.class.name())),
            )
            .with(
                "access",
                Json::obj()
                    .with("gated", self.access.gated.to_json())
                    .with(
                        "auth_required",
                        self.access.auth_required.map_or(Json::Null, Json::Bool),
                    )
                    .with(
                        "terms_acceptance",
                        self.access.terms_acceptance.map_or(Json::Null, Json::Bool),
                    ),
            )
            .with("revision", Json::opt_s(&self.revision))
            .with("size_bytes", opt_u64(self.size_bytes))
            .with("formats", strs(&self.formats))
            .with("modalities", strs(&self.modalities))
            .with("languages", strs(&self.languages))
            .with("tags", strs(&self.tags))
            .with("downloads", opt_u64(self.downloads))
            .with("likes", opt_u64(self.likes))
            .with("updated_at", Json::opt_s(&self.updated_at))
            .with("discovered_via", Json::s(&self.discovered_via));
        if !self.files.is_empty() {
            let f = self
                .files
                .iter()
                .map(|f| {
                    Json::obj()
                        .with("path", Json::s(&f.path))
                        .with("size", opt_u64(f.size))
                        .with("sha256", Json::opt_s(&f.sha256))
                })
                .collect();
            o = o.with("files", Json::Arr(f));
        }
        if let Some(m) = &self.mirror_of {
            o = o.with("mirror_of", m.clone());
        }
        if let Some(e) = &self.extra {
            o = o.with("extra", e.clone());
        }
        if volatile {
            o = o.with("retrieved_at", Json::s(&self.retrieved_at)).with(
                "provenance",
                Json::obj()
                    .with("query", Json::s(&self.provenance.query))
                    .with("endpoint", Json::s(&self.provenance.endpoint))
                    .with(
                        "http_status",
                        Json::Int(i64::from(self.provenance.http_status)),
                    )
                    .with("response_sha256", Json::s(&self.provenance.response_sha256))
                    .with("note", Json::opt_s(&self.provenance.note)),
            );
        }
        o
    }

    /// sha256 of the canonical JSON of everything that describes the dataset, EXCLUDING `retrieved_at` and `provenance`
    /// (they change on every fetch), so the same upstream state hashes the same on two days.
    pub fn content_hash(&self) -> String {
        sha256_hex(self.body(false).canonical().as_bytes())
    }

    pub fn to_json(&self) -> Json {
        match self.body(true) {
            Json::Obj(mut o) => {
                o.push(("content_hash".into(), Json::Str(self.content_hash())));
                Json::Obj(o)
            }
            j => j,
        }
    }

    pub fn canonical(&self) -> String {
        self.to_json().canonical()
    }

    pub fn from_json(j: &Json) -> Res<DatasetRecord> {
        if j.get("schema").and_then(Json::as_i64) != Some(SCHEMA) {
            return Err("record schema is not 1".into());
        }
        let st = |k: &str| {
            j.str_at(k)
                .map(String::from)
                .ok_or(format!("record field '{k}' missing"))
        };
        let ou = |v: Option<&Json>| match v {
            Some(Json::Int(i)) if *i >= 0 => Some(*i as u64),
            Some(Json::Num(f)) if *f >= 0.0 => Some(*f as u64),
            _ => None,
        };
        let list = |k: &str| -> Vec<String> {
            j.get(k).and_then(Json::as_arr).map_or(Vec::new(), |a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
        };
        let lic = j.get("licence");
        let acc = j.get("access");
        let prov = j.get("provenance");
        let pstr = |k: &str| prov.and_then(|p| p.str_at(k)).unwrap_or("").to_string();
        let tri = |v: Option<&Json>| v.and_then(Json::as_bool);
        let files = j
            .get("files")
            .and_then(Json::as_arr)
            .map_or(Vec::new(), |a| {
                a.iter()
                    .filter_map(|f| {
                        Some(FileEntry {
                            path: f.str_at("path")?.to_string(),
                            size: ou(f.get("size")),
                            sha256: f.str_at("sha256").map(String::from),
                        })
                    })
                    .collect()
            });
        Ok(DatasetRecord {
            source: st("source")?,
            id: st("id")?,
            kind: Kind::parse(&st("kind")?)?,
            title: st("title")?,
            description: j.str_at("description").unwrap_or("").to_string(),
            url: st("url")?,
            licence: Licence {
                raw: lic.and_then(|l| l.str_at("raw")).map(String::from),
                spdx: lic.and_then(|l| l.str_at("spdx")).map(String::from),
                class: LicClass::parse(lic.and_then(|l| l.str_at("class")).unwrap_or("unknown")),
            },
            access: Access {
                gated: Gate::from_json(acc.and_then(|a| a.get("gated"))),
                auth_required: tri(acc.and_then(|a| a.get("auth_required"))),
                terms_acceptance: tri(acc.and_then(|a| a.get("terms_acceptance"))),
            },
            revision: j.str_at("revision").map(String::from),
            size_bytes: ou(j.get("size_bytes")),
            files,
            formats: list("formats"),
            modalities: list("modalities"),
            languages: list("languages"),
            tags: list("tags"),
            downloads: ou(j.get("downloads")),
            likes: ou(j.get("likes")),
            updated_at: j.str_at("updated_at").map(String::from),
            retrieved_at: j.str_at("retrieved_at").unwrap_or("").to_string(),
            discovered_via: j.str_at("discovered_via").unwrap_or("").to_string(),
            provenance: Provenance {
                query: pstr("query"),
                endpoint: pstr("endpoint"),
                http_status: prov
                    .and_then(|p| p.get("http_status"))
                    .and_then(Json::as_i64)
                    .unwrap_or(0) as u16,
                response_sha256: pstr("response_sha256"),
                note: prov.and_then(|p| p.str_at("note")).map(String::from),
            },
            mirror_of: j.get("mirror_of").cloned(),
            extra: j.get("extra").cloned(),
        })
    }

    /// One line for a terminal: id, kind, licence class, size, title.
    pub fn line(&self) -> String {
        let size = self.size_bytes.map_or("-".to_string(), human_bytes);
        let gate = if self.access.gated.is_gated() {
            " GATED"
        } else {
            ""
        };
        format!(
            "{:<44} {:<7} {:<13} {:>9}{}  {}",
            self.id,
            self.kind.name(),
            self.licence.class.name(),
            size,
            gate,
            truncate_chars(&self.title, 60)
        )
    }
}

pub fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(raw: Option<&str>) -> (Option<String>, LicClass) {
        let l = classify_licence(raw);
        (l.spdx, l.class)
    }

    #[test]
    fn licence_classification_table() {
        assert_eq!(class(Some("mit")), (Some("MIT".into()), LicClass::Open));
        assert_eq!(
            class(Some("apache-2.0")),
            (Some("Apache-2.0".into()), LicClass::Open)
        );
        assert_eq!(
            class(Some("cc-by-4.0")),
            (Some("CC-BY-4.0".into()), LicClass::Open)
        );
        assert_eq!(
            class(Some("cc-by-nc-4.0")),
            (Some("CC-BY-NC-4.0".into()), LicClass::NonCommercial)
        );
        assert_eq!(class(Some("openrail")), (None, LicClass::Restricted));
        assert_eq!(class(Some("other")), (None, LicClass::Unknown));
        assert_eq!(class(None), (None, LicClass::Unknown));
        assert_eq!(classify_licence(None).raw, None);
        assert_eq!(classify_licence(Some("  ")).raw, None);
        // the raw string is kept as the source wrote it
        assert_eq!(
            classify_licence(Some("Apache-2.0")).raw.as_deref(),
            Some("Apache-2.0")
        );
        assert_eq!(
            class(Some("Apache-2.0")),
            (Some("Apache-2.0".into()), LicClass::Open)
        );
        // never an error and never a drop: a licence nobody has heard of is unknown with the raw text kept
        let l = classify_licence(Some("my-custom-eula-v7"));
        assert_eq!(
            (l.raw.as_deref(), l.class),
            (Some("my-custom-eula-v7"), LicClass::Unknown)
        );
    }

    #[test]
    fn licence_urls_and_free_text() {
        assert_eq!(
            class(Some("https://creativecommons.org/licenses/by/4.0/")),
            (Some("CC-BY-4.0".into()), LicClass::Open)
        );
        assert_eq!(
            class(Some("https://creativecommons.org/licenses/by-nc-sa/4.0/")),
            (Some("CC-BY-NC-SA-4.0".into()), LicClass::NonCommercial)
        );
        assert_eq!(
            class(Some("https://creativecommons.org/publicdomain/zero/1.0/")),
            (Some("CC0-1.0".into()), LicClass::Open)
        );
        assert_eq!(
            class(Some("https://spdx.org/licenses/MIT")),
            (Some("MIT".into()), LicClass::Open)
        );
        assert_eq!(
            class(Some("CC0: Public Domain")),
            (Some("CC0-1.0".into()), LicClass::Open)
        );
        assert_eq!(class(Some("CC BY-NC-SA 4.0")).1, LicClass::NonCommercial);
        assert_eq!(
            class(Some("Database: Open Database, Contents: Database Contents")).1,
            LicClass::Open
        );
        assert_eq!(
            class(Some("Other (specified in description)")).1,
            LicClass::Unknown
        );
        assert_eq!(class(Some("cc-by-nc-9.9")).1, LicClass::NonCommercial);
    }

    fn sample() -> DatasetRecord {
        let mut r = DatasetRecord::new(
            "huggingface",
            "hf:a/b",
            Kind::Dataset,
            "b",
            "https://huggingface.co/datasets/a/b",
        );
        r.licence = classify_licence(Some("mit"));
        r.access = Access {
            gated: Gate::Manual,
            auth_required: Some(true),
            terms_acceptance: Some(true),
        };
        r.revision = Some("a".repeat(40));
        r.size_bytes = Some(12);
        r.files = vec![FileEntry {
            path: "x".into(),
            size: Some(3),
            sha256: None,
        }];
        r.tags = vec!["t".into()];
        r.retrieved_at = "2026-10-30T00:00:00Z".into();
        r.provenance.query = "q".into();
        r.provenance.http_status = 200;
        r.provenance.response_sha256 = "f".repeat(64);
        r
    }

    #[test]
    fn canonical_hash_is_stable_and_ignores_volatile_fields() {
        let a = sample();
        let mut b = sample();
        b.retrieved_at = "2030-01-01T00:00:00Z".into();
        b.provenance.response_sha256 = "0".repeat(64);
        b.provenance.query = "other".into();
        assert_eq!(a.content_hash(), b.content_hash());
        assert_ne!(a.canonical(), b.canonical());
        // pinned: a change to the schema or the canonical form shows up here
        assert_eq!(
            a.content_hash(),
            "e502c09b60172a8ce3b518d400419d4177d1d8712b3870596aafc14ba2ddd6df"
        );
        assert_eq!(a.content_hash().len(), 64);
        let mut c = sample();
        c.size_bytes = Some(13);
        assert_ne!(a.content_hash(), c.content_hash());
    }

    #[test]
    fn json_round_trip_and_null_stays_null() {
        let a = sample();
        let text = a.canonical();
        let back = DatasetRecord::from_json(&Json::parse(&text).unwrap()).unwrap();
        assert_eq!(back, a);
        let mut u = sample();
        u.size_bytes = None;
        u.access = Access::unknown();
        u.revision = None;
        let j = u.to_json();
        assert!(j.get("size_bytes").unwrap().is_null());
        assert!(j.get("revision").unwrap().is_null());
        assert!(j.get("access").unwrap().get("gated").unwrap().is_null());
        assert_eq!(j.get("schema").and_then(Json::as_i64), Some(1));
        let long = {
            let mut r = sample();
            r.description = "é".repeat(5000);
            r
        };
        assert_eq!(
            long.to_json()
                .str_at("description")
                .unwrap()
                .chars()
                .count(),
            2000
        );
    }
}
