//! Kaggle datasets through the official REST API: `GET https://www.kaggle.com/api/v1/datasets/list?search=Q&page=N` and
//! `.../datasets/view/OWNER/SLUG`. Authentication is HTTP basic from `KAGGLE_USERNAME` + `KAGGLE_KEY` (or `~/.kaggle/kaggle.json`);
//! a `KAGGLE_API_TOKEN` (or `~/.kaggle/access_token`) is sent as a bearer token, which Kaggle's current CLI documents but whose REST use
//! is unverified here. With no credentials the provider returns a clear "credentials required" error, never an empty list.
//! `CORPUSFORGE_KAGGLE_ANON=1` lets it try anyway: when probed (2026-10-30) the list and view endpoints answered 200 anonymously.
//! Basic and bearer auth themselves were NOT exercised (no credentials on the probing box); see docs/CATALOG.md.

use super::http::{url_with, Fetched, Fetcher};
use super::record::{
    truncate_chars, Access, DatasetRecord, Gate, Kind, Provenance, MAX_DESCRIPTION_CHARS,
};
use super::{classify_licence, iso8601, Res, SearchOpts, Source};
use crate::compiler::json::Json;
use std::rc::Rc;

const BASE: &str = "https://www.kaggle.com/api/v1";
/// Kaggle's list endpoint returns this many per page.
const PAGE: usize = 20;

#[derive(Clone, PartialEq, Eq)]
pub enum KaggleAuth {
    Basic { user: String, key: String },
    Bearer(String),
}

impl std::fmt::Debug for KaggleAuth {
    /// Never prints the secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KaggleAuth::Basic { user, .. } => write!(f, "Basic({user}, ***)"),
            KaggleAuth::Bearer(_) => write!(f, "Bearer(***)"),
        }
    }
}

impl KaggleAuth {
    /// Environment first, then `~/.kaggle/kaggle.json`, then `~/.kaggle/access_token`.
    pub fn discover() -> Option<KaggleAuth> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        if let (Some(user), Some(key)) = (env("KAGGLE_USERNAME"), env("KAGGLE_KEY")) {
            return Some(KaggleAuth::Basic { user, key });
        }
        if let Some(t) = env("KAGGLE_API_TOKEN") {
            return Some(KaggleAuth::Bearer(t));
        }
        let home = env("HOME")?;
        if let Ok(text) = std::fs::read_to_string(format!("{home}/.kaggle/kaggle.json")) {
            if let Some(a) = Self::from_kaggle_json(&text) {
                return Some(a);
            }
        }
        std::fs::read_to_string(format!("{home}/.kaggle/access_token"))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(KaggleAuth::Bearer)
    }

    pub fn from_kaggle_json(text: &str) -> Option<KaggleAuth> {
        let j = Json::parse(text).ok()?;
        Some(KaggleAuth::Basic {
            user: j.str_at("username")?.to_string(),
            key: j.str_at("key")?.to_string(),
        })
    }

    /// The Authorization header value; it goes to curl on stdin, never an argv.
    pub fn header(&self) -> (String, String) {
        let v = match self {
            KaggleAuth::Basic { user, key } => {
                format!("Basic {}", base64(format!("{user}:{key}").as_bytes()))
            }
            KaggleAuth::Bearer(t) => format!("Bearer {t}"),
        };
        ("Authorization".to_string(), v)
    }
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub struct Kaggle {
    f: Rc<Fetcher>,
    auth: Option<KaggleAuth>,
    anon: bool,
}

impl Kaggle {
    pub fn new(f: Rc<Fetcher>, auth: Option<KaggleAuth>, anon: bool) -> Kaggle {
        Kaggle { f, auth, anon }
    }

    fn credentials_required(why: &str) -> String {
        format!(
            "kaggle: credentials required ({why}). Set KAGGLE_USERNAME and KAGGLE_KEY (or put kaggle.json in ~/.kaggle), or KAGGLE_API_TOKEN; \
             see https://www.kaggle.com/docs/api. No results were fetched; this is not an empty result."
        )
    }

    fn get(&self, url: &str) -> Res<Fetched> {
        let headers: Vec<(String, String)> = self.auth.iter().map(KaggleAuth::header).collect();
        if headers.is_empty() && !self.anon {
            return Err(Self::credentials_required(
                "none found in the environment or ~/.kaggle",
            ));
        }
        let r = self.f.get(url, &headers)?;
        match r.status {
            200 => Ok(r),
            401 | 403 => Err(Self::credentials_required(&format!(
                "HTTP {} from Kaggle",
                r.status
            ))),
            404 => Err(format!("kaggle: not found: {url}")),
            s => Err(format!("kaggle: HTTP {s} for {url}")),
        }
    }

    fn record(&self, j: &Json, fetched: &Fetched, query: &str, via: &str) -> Option<DatasetRecord> {
        let rf = j.str_at("ref")?;
        let url = j
            .str_at("url")
            .map(String::from)
            .unwrap_or_else(|| format!("https://www.kaggle.com/datasets/{rf}"));
        let mut r = DatasetRecord::new(
            "kaggle",
            &format!("kaggle:{rf}"),
            Kind::Dataset,
            j.str_at("title").unwrap_or(rf),
            &url,
        );
        let sub = j.str_at("subtitle").unwrap_or("");
        let desc = j
            .str_at("description")
            .filter(|d| !d.is_empty())
            .unwrap_or(sub);
        r.description = truncate_chars(desc, MAX_DESCRIPTION_CHARS);
        r.licence = classify_licence(j.str_at("licenseName"));
        // Listing is not a download: Kaggle downloads need an account, and a dataset's own rules page is not in this payload.
        r.access = Access {
            gated: Gate::Unknown,
            auth_required: Some(true),
            terms_acceptance: None,
        };
        r.size_bytes = match j.get("totalBytes") {
            Some(Json::Int(n))
                if *n >= 0 && j.get("hasTotalBytes").and_then(Json::as_bool) != Some(false) =>
            {
                Some(*n as u64)
            }
            _ => None,
        };
        r.tags = j
            .get("tags")
            .and_then(Json::as_arr)
            .map_or(Vec::new(), |a| {
                a.iter()
                    .filter_map(|t| t.as_str().or_else(|| t.str_at("name")).map(String::from))
                    .collect()
            });
        r.downloads = j
            .get("downloadCount")
            .and_then(Json::as_i64)
            .filter(|n| *n >= 0)
            .map(|n| n as u64);
        r.likes = j
            .get("voteCount")
            .and_then(Json::as_i64)
            .filter(|n| *n >= 0)
            .map(|n| n as u64);
        r.updated_at = j.str_at("lastUpdated").map(String::from);
        r.retrieved_at = iso8601(self.f.now_s() as u64);
        r.discovered_via = via.to_string();
        r.provenance = Provenance {
            query: query.to_string(),
            endpoint: fetched.url.clone(),
            http_status: fetched.status,
            response_sha256: fetched.sha256.clone(),
            note: if self.auth.is_none() {
                Some("fetched without credentials (CORPUSFORGE_KAGGLE_ANON=1)".into())
            } else {
                None
            },
        };
        // Kaggle versions are integers, not commit shas, so `revision` stays null.
        let mut ex = Json::obj().with(
            "version",
            j.get("currentVersionNumber").cloned().unwrap_or(Json::Null),
        );
        if let Some(o) = j.str_at("ownerRef") {
            ex = ex.with("owner_ref", Json::s(o));
        }
        r.extra = Some(ex);
        Some(r)
    }
}

impl Source for Kaggle {
    fn name(&self) -> &'static str {
        "kaggle"
    }

    fn kinds(&self) -> &'static [Kind] {
        &[Kind::Dataset]
    }

    fn search(&self, query: &str, opts: &SearchOpts) -> Res<Vec<DatasetRecord>> {
        if opts.kind == Some(Kind::Model) {
            return Err("kaggle: only datasets are supported by this provider (the models API is not implemented)".into());
        }
        let mut out: Vec<DatasetRecord> = Vec::new();
        let pages = opts.limit.div_ceil(PAGE).clamp(1, 5);
        for p in 1..=pages {
            let page = p.to_string();
            let url = url_with(
                &format!("{BASE}/datasets/list"),
                &[("search", query), ("page", page.as_str())],
            );
            let r = self.get(&url)?;
            let j = r.json()?;
            let arr = j
                .as_arr()
                .ok_or_else(|| format!("{url}: response is not an array"))?;
            let got = arr.len();
            out.extend(
                arr.iter()
                    .filter_map(|x| self.record(x, &r, query, "kaggle-api:datasets/list")),
            );
            if got < PAGE || out.len() >= opts.limit {
                break;
            }
        }
        out.truncate(opts.limit);
        Ok(out)
    }

    fn show(&self, id: &str) -> Res<DatasetRecord> {
        let rf = id.strip_prefix("kaggle:").unwrap_or(id);
        if rf.split('/').count() != 2 || rf.contains(['?', '#', ' ']) {
            return Err(format!(
                "not a Kaggle dataset id: '{id}' (want kaggle:owner/slug)"
            ));
        }
        let url = format!("{BASE}/datasets/view/{rf}");
        let r = self.get(&url)?;
        self.record(&r.json()?, &r, id, "kaggle-api:datasets/view")
            .ok_or_else(|| format!("{url}: response has no ref"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"user:key"), "dXNlcjprZXk=");
    }

    #[test]
    fn auth_parsing_and_debug_hides_secrets() {
        let a = KaggleAuth::from_kaggle_json(r#"{"username":"u","key":"sekrit"}"#).unwrap();
        assert_eq!(a.header().1, "Basic dTpzZWtyaXQ=");
        assert!(!format!("{a:?}").contains("sekrit"));
        assert!(KaggleAuth::from_kaggle_json("{}").is_none());
        assert!(KaggleAuth::from_kaggle_json("not json").is_none());
    }
}
