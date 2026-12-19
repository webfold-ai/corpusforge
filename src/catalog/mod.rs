//! The dataset catalog: one record schema (v1, docs/CATALOG.md) and one `Source` trait over Hugging Face, Kaggle, NVIDIA
//! (HF author `nvidia` and the NGC catalog), pirateface.co and schema.org JSON-LD.
//!
//! Every provider speaks HTTP through the [`http::Fetcher`] (an injectable [`http::Http`], a per-host rate limit, an
//! on-disk TTL cache, the response sha256), so tests run against recorded fixtures and the real client is `curl` with an
//! argv. Nothing here scrapes a search UI: Google Dataset Search has no API, so [`schemaorg`] reads the schema.org/Dataset
//! JSON-LD that publishers embed in their own pages. The licence of a result is recorded and coarsely classified, never a
//! reason to drop it. Unknown fields stay `None`/null.
//!
//! No std maps: lookups that need a table use hashtrinity `Table<String, _>`.

pub mod apply;
pub mod cli;
pub mod hf;
pub mod http;
pub mod kaggle;
pub mod ngc;
pub mod pirateface;
pub mod record;
pub mod resolve;
pub mod schemaorg;

use apeiron::map::hashtrinity::crypto::Sha256;

pub use record::{
    classify_licence, Access, DatasetRecord, FileEntry, Gate, Kind, LicClass, Licence, Provenance,
};

/// Catalog errors are plain strings, like the rest of the crate.
pub type Res<T> = Result<T, String>;

/// The User-Agent every request carries, so a publisher can see who is asking.
pub const USER_AGENT: &str = "corpusforge-catalog/0.2 (+https://github.com/webfold-ai/corpusforge)";

/// Options shared by every provider's `search`.
#[derive(Clone, Debug)]
pub struct SearchOpts {
    /// `None` means the provider's default (datasets).
    pub kind: Option<Kind>,
    pub limit: usize,
}

impl Default for SearchOpts {
    fn default() -> Self {
        SearchOpts {
            kind: None,
            limit: 10,
        }
    }
}

/// A catalog provider. HTTP is whatever [`http::Fetcher`] the provider was built with.
pub trait Source {
    /// The record `source` string this provider emits (`huggingface`, `kaggle`, ...).
    fn name(&self) -> &'static str;
    /// The kinds this provider can answer; an unsupported `opts.kind` is an error, not an empty list.
    fn kinds(&self) -> &'static [Kind];
    fn search(&self, query: &str, opts: &SearchOpts) -> Res<Vec<DatasetRecord>>;
    fn show(&self, id: &str) -> Res<DatasetRecord>;
}

/// Credentials read from the environment (and `~/.kaggle`), never required by Hugging Face.
#[derive(Clone, Debug, Default)]
pub struct Creds {
    pub hf_token: Option<String>,
    pub kaggle: Option<kaggle::KaggleAuth>,
    /// `CORPUSFORGE_KAGGLE_ANON=1`: try the Kaggle list endpoint without credentials (it answered 200 anonymously when probed).
    pub kaggle_anon: bool,
}

impl Creds {
    pub fn from_env() -> Creds {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        Creds {
            hf_token: env("HF_TOKEN"),
            kaggle: kaggle::KaggleAuth::discover(),
            kaggle_anon: env("CORPUSFORGE_KAGGLE_ANON").as_deref() == Some("1"),
        }
    }
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

pub fn sha256_hex(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    hex(&h.finalize())
}

/// Percent-encodes a query-string component (RFC 3986 unreserved characters stay).
pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Inverse of [`url_encode`] (also `+` to space); invalid escapes stay as written.
pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hexv = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hexv(b[i + 1]), hexv(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `https://datasetsearch.research.google.com/search?query=...`: for a human with a browser. There is no API behind it.
pub fn google_dataset_search_url(query: &str) -> String {
    format!(
        "https://datasetsearch.research.google.com/search?query={}",
        url_encode(query)
    )
}

/// Seconds since the epoch as `YYYY-MM-DDTHH:MM:SSZ` (proleptic Gregorian, days-from-civil inverse).
pub fn iso8601(epoch_s: u64) -> String {
    let days = (epoch_s / 86_400) as i64;
    let rem = epoch_s % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_known_points() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso8601(1_793_330_075), "2026-10-30T03:14:35Z");
    }

    #[test]
    fn url_codec_round_trips() {
        let q = "kimi k3/ü&=";
        assert_eq!(url_decode(&url_encode(q)), q);
        assert_eq!(url_decode("a+b%2Fc%zz%"), "a b/c%zz%");
        assert_eq!(
            google_dataset_search_url("climb mix"),
            "https://datasetsearch.research.google.com/search?query=climb%20mix"
        );
    }

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
