//! pirateface.co: a BitTorrent magnet index of openly licensed MODELS, mostly synced from Hugging Face. SEARCH ONLY: this provider
//! never downloads a torrent (there is no BitTorrent client here and none is wanted), and it never touches `/api` (the site's
//! robots.txt disallows it) or the HTML UI. The one endpoint used is the site's documented terminal search,
//! `GET https://pirateface.co/s/QUERY` (words joined with `+`), which prints one model per line: `name  size  N seeds  magnet:?...`.
//!
//! What that listing does and does not carry (probed 2026-10-30): name, a rounded size (`56 GB`, or `-`), seeders, and a magnet URI
//! with the info-hash, trackers and a web-seed path `.../api/ws/OWNER/NAME/REVISION/` whose last segment is the Hugging Face commit the
//! torrent was built from. It has NO licence and NO 'Rescued' marker. So by default every record has `licence.class: unknown` with a
//! `provenance.note` saying why, `terms_acceptance: null`, and `extra.rescued: null`. With `enrich`, each hit is looked up on Hugging Face
//! (a public API call, not pirateface): a 200 supplies the licence (and sets `terms_acceptance` for Gemma/LFM/Muse/Qwen-style licences
//! that the site says need accepting) and, when the commit sha equals the web-seed revision, `mirror_of.verified`; a 404 leaves the
//! licence unknown and the note says the page is gone, which is consistent with 'Rescued' but not asserted as such.
//! `mirror_of` without enrichment is the site's own claim (the web-seed path), marked `verified: false`.

use super::hf::{self, HuggingFace};
use super::http::{host_of, Fetcher};
use super::record::{Access, DatasetRecord, Gate, Kind, Provenance};
use super::{classify_licence, iso8601, url_decode, url_encode, Res, SearchOpts, Source};
use crate::compiler::json::Json;
use std::rc::Rc;

const SEARCH: &str = "https://pirateface.co/s/";

/// One line of the terminal listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PfLine {
    pub name: String,
    /// The rounded size as printed (`56 GB`), `None` for `-`.
    pub size_display: Option<String>,
    pub seeders: u32,
    pub magnet: String,
    pub info_hash: Option<String>,
    /// The 40-hex commit in the web-seed path, which the site uses as the pinned Hugging Face revision.
    pub revision: Option<String>,
}

/// The query-string value of `key` in a magnet URI, percent-decoded.
fn magnet_param(magnet: &str, key: &str) -> Option<String> {
    let q = magnet.strip_prefix("magnet:?")?;
    q.split('&').find_map(|kv| {
        kv.strip_prefix(key)
            .and_then(|r| r.strip_prefix('='))
            .map(url_decode)
    })
}

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses the terminal listing. `Ok(vec![])` only for the site's explicit "No torrents match" message; text that has lines but
/// none that fit the format is an error (the format changed), not an empty result.
pub fn parse_listing(text: &str) -> Res<Vec<PfLine>> {
    if text.trim_start().starts_with("No torrents match") {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut bad = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let toks: Vec<&str> = line.split_whitespace().collect();
        let parsed = (|| {
            let magnet = *toks.last()?;
            if toks.len() < 4 || !magnet.starts_with("magnet:?") {
                return None;
            }
            let name = toks[0];
            // between the name and the magnet: `SIZE UNIT` or `-`, then `N seeds`
            let mid = &toks[1..toks.len() - 1];
            let (size_toks, seed_toks) = mid.split_at(mid.len().checked_sub(2)?);
            if !seed_toks[1].starts_with("seed") {
                return None;
            }
            let seeders: u32 = seed_toks[0].parse().ok()?;
            let size_display = match size_toks {
                ["-"] => None,
                [n, u] if n.parse::<f64>().is_ok() => Some(format!("{n} {u}")),
                _ => return None,
            };
            let info_hash = magnet_param(magnet, "xt")
                .and_then(|x| x.strip_prefix("urn:btih:").map(str::to_ascii_lowercase))
                .filter(|h| is_hex(h, 40));
            let revision = magnet_param(magnet, "ws").and_then(|w| {
                let seg: Vec<&str> = w
                    .split("/api/ws/")
                    .nth(1)?
                    .trim_end_matches('/')
                    .split('/')
                    .collect();
                seg.last()
                    .filter(|r| is_hex(r, 40))
                    .map(|r| r.to_ascii_lowercase())
            });
            Some(PfLine {
                name: name.to_string(),
                size_display,
                seeders,
                magnet: magnet.to_string(),
                info_hash,
                revision,
            })
        })();
        match parsed {
            Some(p) => out.push(p),
            None => bad += 1,
        }
    }
    if out.is_empty() && bad > 0 {
        return Err("pirateface: the listing has lines but none match `name size N seeds magnet:?...`; the format may have changed".into());
    }
    Ok(out)
}

/// Licences the site says need the downloader to accept terms before a magnet is shown (Gemma, LFM, Muse, Qwen Community).
pub fn needs_terms(licence_raw: &str, licence_name: Option<&str>) -> bool {
    let t = format!("{} {}", licence_raw, licence_name.unwrap_or("")).to_ascii_lowercase();
    ["gemma", "lfm", "muse", "qwen", "tongyi"]
        .iter()
        .any(|k| t.contains(k))
}

pub struct Pirateface {
    f: Rc<Fetcher>,
    /// Look each hit up on Hugging Face for its licence (extra requests).
    enrich: Option<HuggingFace>,
}

impl Pirateface {
    pub fn new(f: Rc<Fetcher>) -> Pirateface {
        Pirateface { f, enrich: None }
    }

    #[must_use]
    pub fn with_hf_enrichment(mut self, hf: HuggingFace) -> Pirateface {
        self.enrich = Some(hf);
        self
    }

    fn record(
        &self,
        l: &PfLine,
        query: &str,
        endpoint: &str,
        status: u16,
        sha: &str,
    ) -> DatasetRecord {
        let mut r = DatasetRecord::new(
            "pirateface",
            &format!("pirateface:{}", l.name),
            Kind::Model,
            l.name.rsplit('/').next().unwrap_or(&l.name),
            &format!("https://pirateface.co/models?q={}", url_encode(&l.name)),
        );
        r.access = Access {
            gated: Gate::Unknown,
            auth_required: None,
            terms_acceptance: None,
        };
        r.revision = l.revision.clone();
        r.retrieved_at = iso8601(self.f.now_s() as u64);
        r.discovered_via = "pirateface-terminal:/s".into();
        let mut note = "pirateface's terminal listing carries no licence and no Rescued marker; licence unknown, terms acceptance not determined".to_string();
        let mut mirror = Json::obj()
            .with("id", Json::Str(format!("hf:models/{}", l.name)))
            .with("revision", l.revision.as_deref().map_or(Json::Null, Json::s))
            .with("verified", Json::Bool(false))
            .with("basis", Json::s("web-seed path in the magnet; the site's claim, not checked against Hugging Face"));
        let mut hf_status: Json = Json::Null;
        if let Some(hf) = &self.enrich {
            match hf.show_at(&format!("hf:models/{}", l.name), None) {
                Ok(h) => {
                    r.licence = h.licence.clone();
                    let name = h
                        .extra
                        .as_ref()
                        .and_then(|e| e.str_at("license_name"))
                        .map(String::from);
                    if let Some(raw) = &h.licence.raw {
                        r.access.terms_acceptance = Some(needs_terms(raw, name.as_deref()));
                    }
                    note = if h.licence.raw.is_some() {
                        "licence taken from the Hugging Face page (not from pirateface); terms_acceptance follows the site's list of licences that need accepting".into()
                    } else {
                        "the Hugging Face page records no licence; licence unknown".into()
                    };
                    let same = l.revision.is_some() && l.revision == h.revision;
                    mirror = Json::obj()
                        .with("id", Json::Str(h.id.clone()))
                        .with("revision", h.revision.as_deref().map_or(Json::Null, Json::s))
                        .with("verified", Json::Bool(same))
                        .with("basis", Json::s(if same { "Hugging Face head commit equals the web-seed revision" } else { "Hugging Face head commit differs from the web-seed revision (the repo moved on)" }));
                    hf_status = Json::Int(200);
                }
                Err(e) if e.contains("not found") => {
                    note = "Hugging Face page not found (404): consistent with a Rescued listing, but the terminal listing does not mark Rescued so it is not asserted; licence unknown".into();
                    hf_status = Json::Int(404);
                }
                Err(e) => note = format!("Hugging Face lookup failed ({e}); licence unknown"),
            }
        }
        if r.licence.raw.is_none() {
            r.licence = classify_licence(None);
        }
        r.provenance = Provenance {
            query: query.to_string(),
            endpoint: endpoint.to_string(),
            http_status: status,
            response_sha256: sha.to_string(),
            note: Some(note),
        };
        r.mirror_of = Some(mirror);
        r.extra = Some(
            Json::obj()
                .with(
                    "info_hash",
                    l.info_hash.as_deref().map_or(Json::Null, Json::s),
                )
                .with("seeders", Json::Int(i64::from(l.seeders)))
                .with(
                    "size_display",
                    l.size_display.as_deref().map_or(Json::Null, Json::s),
                )
                .with("magnet", Json::s(&l.magnet))
                .with("rescued", Json::Null)
                .with("hf_lookup_status", hf_status),
        );
        r
    }
}

impl Source for Pirateface {
    fn name(&self) -> &'static str {
        "pirateface"
    }

    fn kinds(&self) -> &'static [Kind] {
        &[Kind::Model]
    }

    fn search(&self, query: &str, opts: &SearchOpts) -> Res<Vec<DatasetRecord>> {
        if opts.kind == Some(Kind::Dataset) {
            return Err("pirateface: it indexes models only (use --kind model)".into());
        }
        let words: Vec<String> = query.split_whitespace().map(url_encode).collect();
        if words.is_empty() {
            return Err("pirateface: empty query".into());
        }
        let url = format!("{SEARCH}{}", words.join("+"));
        let r = self.f.get(&url, &[])?;
        if r.status != 200 {
            return Err(format!(
                "pirateface: HTTP {} from {}",
                r.status,
                host_of(&url)
            ));
        }
        let lines = parse_listing(&r.body)?;
        Ok(lines
            .iter()
            .take(opts.limit)
            .map(|l| self.record(l, query, &url, r.status, &r.sha256))
            .collect())
    }

    fn show(&self, id: &str) -> Res<DatasetRecord> {
        let name = id.strip_prefix("pirateface:").unwrap_or(id);
        let found = self.search(
            &name.replace('/', " "),
            &SearchOpts {
                kind: Some(Kind::Model),
                limit: 100,
            },
        )?;
        found
            .into_iter()
            .find(|r| r.id == format!("pirateface:{name}"))
            .ok_or_else(|| {
                format!("pirateface: '{name}' not in the search results for its own name")
            })
    }
}

/// Convenience for callers that want the Hugging Face id a listing name maps to.
pub fn hf_id_of(name: &str) -> String {
    hf::record_id(Kind::Model, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const L1: &str = "Qwen/Qwen3.8-27B   56 GB  29 seeds  magnet:?xt=urn:btih:D394D1807BC3D6407B6BBB04DA24094D69277F86&tr=udp%3A%2F%2Ft.test%3A6969%2Fannounce&ws=https%3A%2F%2Fpirateface.co%2Fapi%2Fws%2FQwen%2FQwen3.8-27B%2F1d4bf0f2ff6012fd82039f2fa52739d0dd7c60c0%2F";

    #[test]
    fn parses_a_line() {
        let v = parse_listing(L1).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].name, "Qwen/Qwen3.8-27B");
        assert_eq!(v[0].size_display.as_deref(), Some("56 GB"));
        assert_eq!(v[0].seeders, 29);
        assert_eq!(
            v[0].info_hash.as_deref(),
            Some("d394d1807bc3d6407b6bbb04da24094d69277f86")
        );
        assert_eq!(
            v[0].revision.as_deref(),
            Some("1d4bf0f2ff6012fd82039f2fa52739d0dd7c60c0")
        );
    }

    #[test]
    fn dash_size_one_seed_and_garbage() {
        let l = "a/b  -  1 seeds  magnet:?xt=urn:btih:803a08e4d3750484fa8442eab5d6a96a8ecf5328";
        let v = parse_listing(l).unwrap();
        assert_eq!(
            (
                v[0].size_display.clone(),
                v[0].seeders,
                v[0].revision.clone()
            ),
            (None, 1, None)
        );
        assert!(parse_listing("this is not the format\nat all").is_err());
        assert_eq!(parse_listing("No torrents match \"x\" yet.\nBrowse or submit one: https://pirateface.co/models?q=x").unwrap(), vec![]);
        assert_eq!(parse_listing("").unwrap(), vec![]);
        // a bad line among good ones is skipped, not fatal
        assert_eq!(parse_listing(&format!("junk\n{L1}")).unwrap().len(), 1);
    }

    #[test]
    fn terms_licences() {
        assert!(needs_terms("gemma", None));
        assert!(needs_terms("other", Some("qwen")));
        assert!(needs_terms("lfm1.0", None));
        assert!(!needs_terms("apache-2.0", None));
        assert_eq!(hf_id_of("a/b"), "hf:models/a/b");
    }
}
