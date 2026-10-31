//! Hugging Face (`huggingface`) and NVIDIA's Hugging Face presence (`nvidia-hf`, the same API with `author=nvidia`: Nemotron,
//! ClimbMix, ...). Public API, no scraping. `HF_TOKEN` is honoured when set and never required; a gated repo is reported as
//! gated, and `resolve`/`fetch` refuse it without a token and never try to get around the gate.
//!
//! Endpoints (verified live, docs/CATALOG.md): `/api/{datasets,models}?search=&limit=&full=true`, `/api/{datasets,models}/ID?blobs=true`
//! (sha, gated, cardData, siblings with size), `.../revision/SHA`, `.../tree/REV?recursive=true` (LFS oids = sha256, `Link` header
//! pagination), `/api/datasets/ID/parquet`.
//!
//! Ids: a dataset is `hf:owner/name`; a model is `hf:models/owner/name`, because datasets and models share one namespace on the hub
//! and a bare `hf:owner/name` would be ambiguous.

use super::http::{url_with, Fetched, Fetcher};
use super::record::{
    truncate_chars, Access, DatasetRecord, FileEntry, Gate, Kind, Provenance, MAX_DESCRIPTION_CHARS,
};
use super::{classify_licence, iso8601, Res, SearchOpts, Source};
use crate::compiler::json::Json;
use std::rc::Rc;

const HOST: &str = "https://huggingface.co";
const MAX_TREE_PAGES: usize = 200;

pub struct HuggingFace {
    f: Rc<Fetcher>,
    token: Option<String>,
    author: Option<String>,
}

/// `hf:owner/name` -> (dataset, `owner/name`); `hf:models/owner/name` -> (model, `owner/name`); the `hf:` prefix is optional.
pub fn parse_id(id: &str) -> Res<(Kind, String)> {
    let s = id.strip_prefix("hf:").unwrap_or(id);
    let (kind, repo) = match s.strip_prefix("models/") {
        Some(r) => (Kind::Model, r),
        None => (Kind::Dataset, s.strip_prefix("datasets/").unwrap_or(s)),
    };
    let ok = repo.split('/').count() == 2
        && repo.split('/').all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        });
    if !ok {
        return Err(format!(
            "not a Hugging Face repo id: '{id}' (want hf:owner/name or hf:models/owner/name)"
        ));
    }
    Ok((kind, repo.to_string()))
}

pub fn record_id(kind: Kind, repo: &str) -> String {
    match kind {
        Kind::Dataset => format!("hf:{repo}"),
        Kind::Model => format!("hf:models/{repo}"),
    }
}

fn api(kind: Kind) -> &'static str {
    match kind {
        Kind::Dataset => "datasets",
        Kind::Model => "models",
    }
}

/// Where the repo lives on the web and where a file resolves.
pub fn repo_url(kind: Kind, repo: &str) -> String {
    match kind {
        Kind::Dataset => format!("{HOST}/datasets/{repo}"),
        Kind::Model => format!("{HOST}/{repo}"),
    }
}

pub fn file_url(kind: Kind, repo: &str, revision: &str, path: &str) -> String {
    format!("{}/resolve/{revision}/{path}", repo_url(kind, repo))
}

fn u64_at(j: &Json, k: &str) -> Option<u64> {
    match j.get(k) {
        Some(Json::Int(i)) if *i >= 0 => Some(*i as u64),
        _ => None,
    }
}

impl HuggingFace {
    pub fn new(f: Rc<Fetcher>, token: Option<String>) -> HuggingFace {
        HuggingFace {
            f,
            token,
            author: None,
        }
    }

    /// The `nvidia-hf` route: the same API restricted to author `nvidia`.
    pub fn nvidia(f: Rc<Fetcher>, token: Option<String>) -> HuggingFace {
        HuggingFace {
            f,
            token,
            author: Some("nvidia".into()),
        }
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    pub fn headers(&self) -> Vec<(String, String)> {
        self.token
            .iter()
            .map(|t| ("Authorization".to_string(), format!("Bearer {t}")))
            .collect()
    }

    fn get(&self, url: &str) -> Res<Fetched> {
        self.f.get(url, &self.headers())
    }

    fn get_ok(&self, url: &str) -> Res<Fetched> {
        let r = self.get(url)?;
        match r.status {
            200 => Ok(r),
            401 | 403 => Err(format!(
                "huggingface: HTTP {} for {url}: the repo is private or gated{}",
                r.status,
                if self.token.is_some() {
                    " and this token has no access"
                } else {
                    "; set HF_TOKEN if you have access (it is never required for public repos)"
                }
            )),
            404 => Err(format!("huggingface: not found: {url}")),
            s => Err(format!("huggingface: HTTP {s} for {url}")),
        }
    }

    /// Builds a record from one list or detail object. Provenance and time are filled by the caller's `fetched`.
    fn record(
        &self,
        j: &Json,
        kind: Kind,
        fetched: &Fetched,
        query: &str,
        via: &str,
    ) -> Option<DatasetRecord> {
        let repo = j.str_at("id").or_else(|| j.str_at("modelId"))?;
        let card = j.get("cardData");
        let card_str = |k: &str| {
            card.and_then(|c| c.get(k))
                .and_then(|v| v.as_str().map(String::from))
        };
        let tags: Vec<String> = j
            .get("tags")
            .and_then(Json::as_arr)
            .map_or(Vec::new(), |a| {
                a.iter()
                    .filter_map(|t| t.as_str().map(String::from))
                    .collect()
            });
        let tag_vals = |prefix: &str| -> Vec<String> {
            tags.iter()
                .filter_map(|t| t.strip_prefix(prefix).map(String::from))
                .collect()
        };
        // Licence: the card first (a string, or a list), then the `license:` tag the hub derives from it.
        let raw_lic = match card.and_then(|c| c.get("license")) {
            Some(Json::Str(s)) => Some(s.clone()),
            Some(Json::Arr(a)) => {
                let v: Vec<&str> = a.iter().filter_map(Json::as_str).collect();
                if v.is_empty() {
                    None
                } else {
                    Some(v.join(", "))
                }
            }
            _ => tag_vals("license:").into_iter().next(),
        };
        let mut r = DatasetRecord::new(
            if self.author.is_some() {
                "nvidia-hf"
            } else {
                "huggingface"
            },
            &record_id(kind, repo),
            kind,
            repo.rsplit('/').next().unwrap_or(repo),
            &repo_url(kind, repo),
        );
        r.description =
            truncate_chars(j.str_at("description").unwrap_or(""), MAX_DESCRIPTION_CHARS);
        r.licence = classify_licence(raw_lic.as_deref());
        let gated = Gate::from_json(j.get("gated"));
        r.access = Access {
            gated,
            auth_required: if gated == Gate::Unknown {
                None
            } else {
                Some(gated.is_gated())
            },
            terms_acceptance: if gated == Gate::Unknown {
                None
            } else {
                Some(gated.is_gated())
            },
        };
        r.revision = j.str_at("sha").map(String::from);
        r.size_bytes = u64_at(j, "usedStorage");
        r.formats = tag_vals("format:");
        r.modalities = tag_vals("modality:");
        let mut langs = tag_vals("language:");
        if let Some(Json::Arr(a)) = card.and_then(|c| c.get("language")) {
            for l in a.iter().filter_map(Json::as_str) {
                if !langs.iter().any(|x| x == l) {
                    langs.push(l.to_string());
                }
            }
        }
        r.languages = langs;
        r.files = j
            .get("siblings")
            .and_then(Json::as_arr)
            .map_or(Vec::new(), |a| {
                a.iter()
                    .filter_map(|s| {
                        Some(FileEntry {
                            path: s.str_at("rfilename")?.to_string(),
                            size: u64_at(s, "size"),
                            sha256: None,
                        })
                    })
                    .collect()
            });
        r.tags = tags;
        r.downloads = u64_at(j, "downloads");
        r.likes = u64_at(j, "likes");
        r.updated_at = j.str_at("lastModified").map(String::from);
        r.retrieved_at = iso8601(self.f.now_s() as u64);
        r.discovered_via = via.to_string();
        r.provenance = Provenance {
            query: query.to_string(),
            endpoint: fetched.url.clone(),
            http_status: fetched.status,
            response_sha256: fetched.sha256.clone(),
            note: None,
        };
        if card_str("license").as_deref() == Some("other") || card_str("license_name").is_some() {
            let e = Json::obj()
                .with(
                    "license_name",
                    card_str("license_name").map_or(Json::Null, |s| Json::Str(s)),
                )
                .with(
                    "license_link",
                    card_str("license_link").map_or(Json::Null, |s| Json::Str(s)),
                );
            r.extra = Some(e);
        }
        Some(r)
    }

    pub fn show_at(&self, id: &str, revision: Option<&str>) -> Res<DatasetRecord> {
        let (kind, repo) = parse_id(id)?;
        let url = match revision {
            Some(rev) => format!("{HOST}/api/{}/{repo}/revision/{rev}?blobs=true", api(kind)),
            None => format!("{HOST}/api/{}/{repo}?blobs=true", api(kind)),
        };
        let r = self.get_ok(&url)?;
        let j = r.json()?;
        self.record(&j, kind, &r, id, &format!("hf-api:{}/detail", api(kind)))
            .ok_or_else(|| format!("huggingface: {url}: response has no id"))
    }

    /// Every file at `revision` with its size and, for LFS files, the sha256 (the LFS oid). Small non-LFS files carry only a git
    /// blob sha1, which is not a sha256, so theirs stays null. Also returns the sha256 over the page response hashes.
    pub fn tree(&self, id: &str, revision: &str) -> Res<(Vec<FileEntry>, String)> {
        let (kind, repo) = parse_id(id)?;
        self.walk_tree(
            format!(
                "{HOST}/api/{}/{repo}/tree/{revision}?recursive=true&limit=1000",
                api(kind)
            ),
            id,
        )
    }

    /// One file's entry (size, LFS sha256) from its parent directory listing, so a single-file fetch does not walk the whole repo.
    pub fn file_entry(&self, id: &str, revision: &str, path: &str) -> Res<FileEntry> {
        let (kind, repo) = parse_id(id)?;
        let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
        let enc: Vec<String> = parent
            .split('/')
            .filter(|s| !s.is_empty())
            .map(super::url_encode)
            .collect();
        let dir = if enc.is_empty() {
            String::new()
        } else {
            format!("/{}", enc.join("/"))
        };
        let (files, _) = self.walk_tree(
            format!(
                "{HOST}/api/{}/{repo}/tree/{revision}{dir}?limit=1000",
                api(kind)
            ),
            id,
        )?;
        files
            .into_iter()
            .find(|f| f.path == path)
            .ok_or_else(|| format!("{id}: no file '{path}' at {revision}"))
    }

    fn walk_tree(&self, first_url: String, id: &str) -> Res<(Vec<FileEntry>, String)> {
        let mut url = first_url;
        let mut files = Vec::new();
        let mut page_hashes = String::new();
        for _ in 0..MAX_TREE_PAGES {
            let r = self.get_ok(&url)?;
            page_hashes.push_str(&r.sha256);
            let j = r.json()?;
            for e in j
                .as_arr()
                .ok_or_else(|| format!("{url}: tree is not an array"))?
            {
                if e.str_at("type") != Some("file") {
                    continue;
                }
                let Some(path) = e.str_at("path") else {
                    continue;
                };
                let lfs = e.get("lfs");
                files.push(FileEntry {
                    path: path.to_string(),
                    size: lfs
                        .and_then(|l| u64_at(l, "size"))
                        .or_else(|| u64_at(e, "size")),
                    sha256: lfs.and_then(|l| l.str_at("oid")).map(String::from),
                });
            }
            match r.header("link").and_then(next_link) {
                // The next page must stay on the hub: a Link header is not a licence to send the token elsewhere.
                Some(n) if n.starts_with("https://huggingface.co/") => url = n,
                Some(n) => return Err(format!("huggingface: refusing to follow a Link to {n}")),
                None => return Ok((files, super::sha256_hex(page_hashes.as_bytes()))),
            }
        }
        Err(format!(
            "huggingface: more than {MAX_TREE_PAGES} tree pages for {id}"
        ))
    }

    /// The parquet shard URLs of the hub's auto-converted view (`/api/datasets/ID/parquet`), flattened; empty when none exist.
    pub fn parquet_shards(&self, id: &str) -> Res<Vec<String>> {
        let (kind, repo) = parse_id(id)?;
        if kind != Kind::Dataset {
            return Err("the parquet endpoint is for datasets".into());
        }
        let r = self.get(&format!("{HOST}/api/datasets/{repo}/parquet"))?;
        if r.status == 404 {
            return Ok(Vec::new());
        }
        if r.status != 200 {
            return Err(format!("huggingface: HTTP {} for {}", r.status, r.url));
        }
        let mut out = Vec::new();
        collect_urls(&r.json()?, &mut out);
        Ok(out)
    }

    /// The pinned record `resolve` writes: the detail at `revision` (or the head), then every file at that exact commit. A gated
    /// repo is refused without a token; with one, a 401/403 from the hub still stops the resolve (the gate is never bypassed).
    pub fn resolve(&self, id: &str, revision: Option<&str>) -> Res<DatasetRecord> {
        let mut rec = self.show_at(id, revision)?;
        if rec.access.gated.is_gated() && self.token.is_none() {
            return Err(format!(
                "{} is gated on Hugging Face ({}): resolve will not emit download instructions for it without HF_TOKEN, and will not try to get around the gate",
                rec.id,
                gate_name(rec.access.gated)
            ));
        }
        let rev = rec
            .revision
            .clone()
            .ok_or_else(|| format!("{}: the hub gave no commit sha to pin", rec.id))?;
        let (files, tree_sha) = self.tree(id, &rev)?;
        rec.files = files;
        let ex = Json::obj().with("tree_response_sha256", Json::Str(tree_sha));
        rec.extra = Some(match rec.extra.take() {
            Some(Json::Obj(mut o)) => {
                o.push((
                    "tree_response_sha256".into(),
                    ex.get("tree_response_sha256")
                        .cloned()
                        .unwrap_or(Json::Null),
                ));
                Json::Obj(o)
            }
            _ => ex,
        });
        rec.discovered_via = "hf-api:resolve".into();
        Ok(rec)
    }
}

pub fn gate_name(g: Gate) -> &'static str {
    match g {
        Gate::No => "not gated",
        Gate::Yes => "gated",
        Gate::Auto => "gated: automatic approval",
        Gate::Manual => "gated: manual approval",
        Gate::Unknown => "gate unknown",
    }
}

/// The `rel="next"` target of an RFC 8288 `Link` header.
pub fn next_link(h: &str) -> Option<String> {
    for part in h.split(',') {
        let (target, params) = part.split_once(';')?;
        if params.contains("rel=\"next\"") || params.contains("rel=next") {
            return Some(
                target
                    .trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string(),
            );
        }
    }
    None
}

fn collect_urls(j: &Json, out: &mut Vec<String>) {
    match j {
        Json::Str(s) if s.starts_with("https://") => out.push(s.clone()),
        Json::Arr(a) => a.iter().for_each(|x| collect_urls(x, out)),
        Json::Obj(o) => o.iter().for_each(|(_, v)| collect_urls(v, out)),
        _ => {}
    }
}

impl Source for HuggingFace {
    fn name(&self) -> &'static str {
        if self.author.is_some() {
            "nvidia-hf"
        } else {
            "huggingface"
        }
    }

    fn kinds(&self) -> &'static [Kind] {
        &[Kind::Dataset, Kind::Model]
    }

    fn search(&self, query: &str, opts: &SearchOpts) -> Res<Vec<DatasetRecord>> {
        let kind = opts.kind.unwrap_or(Kind::Dataset);
        let limit = opts.limit.clamp(1, 100).to_string();
        let mut params = vec![
            ("search", query),
            ("limit", limit.as_str()),
            ("full", "true"),
        ];
        if let Some(a) = &self.author {
            params.push(("author", a.as_str()));
        }
        let url = url_with(&format!("{HOST}/api/{}", api(kind)), &params);
        let r = self.get_ok(&url)?;
        let j = r.json()?;
        let arr = j
            .as_arr()
            .ok_or_else(|| format!("{url}: response is not an array"))?;
        let via = format!("hf-api:{}/search", api(kind));
        Ok(arr
            .iter()
            .filter_map(|x| self.record(x, kind, &r, query, &via))
            .take(opts.limit)
            .collect())
    }

    fn show(&self, id: &str) -> Res<DatasetRecord> {
        self.show_at(id, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert_eq!(
            parse_id("hf:gvlassis/ClimbMix").unwrap(),
            (Kind::Dataset, "gvlassis/ClimbMix".into())
        );
        assert_eq!(
            parse_id("hf:models/Qwen/Qwen3-0.6B").unwrap(),
            (Kind::Model, "Qwen/Qwen3-0.6B".into())
        );
        assert_eq!(parse_id("a/b").unwrap().0, Kind::Dataset);
        assert!(parse_id("hf:a").is_err());
        assert!(parse_id("hf:a/b/c").is_err());
        assert!(parse_id("hf:a/b?x=1").is_err());
        assert_eq!(record_id(Kind::Model, "a/b"), "hf:models/a/b");
        assert_eq!(
            file_url(Kind::Dataset, "a/b", "r", "x/y"),
            "https://huggingface.co/datasets/a/b/resolve/r/x/y"
        );
    }

    #[test]
    fn link_header() {
        let h = "<https://huggingface.co/api/x?cursor=abc>; rel=\"next\"";
        assert_eq!(
            next_link(h).as_deref(),
            Some("https://huggingface.co/api/x?cursor=abc")
        );
        assert_eq!(next_link("<https://a>; rel=\"prev\""), None);
    }
}
