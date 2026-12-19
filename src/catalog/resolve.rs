//! `sources.json` (what `resolve` writes and `compile`, `slice` and `audit` read with `--sources`) and `fetch` (one Hugging Face
//! file, verified against the hub's LFS sha256).
//!
//! `sources.json` is `{"schema":1,"sources":[<catalog record>, ...]}` in canonical JSON: each entry is the pinned record (id, commit
//! sha, files with sizes and sha256, licence, access, retrieved_at, provenance). A gated repo is never resolved without a token and
//! a gate is never worked around. `fetch` downloads with `curl -C -` (resumable) into `OUT.part`, checks the size cap before the
//! first byte and the sha256 after the last, and only then renames to `OUT`.

use super::hf::{self, HuggingFace};
use super::record::{DatasetRecord, Kind};
use super::{hex, Res};
use crate::compiler::json::Json;
use apeiron::map::hashtrinity::crypto::Sha256;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

pub const SOURCES_SCHEMA: i64 = 1;

pub fn sources_json(records: &[DatasetRecord]) -> String {
    let arr = Json::Arr(records.iter().map(DatasetRecord::to_json).collect());
    format!(
        "{}\n",
        Json::obj()
            .with("schema", Json::Int(SOURCES_SCHEMA))
            .with("sources", arr)
            .canonical()
    )
}

pub fn parse_sources(text: &str) -> Res<Vec<DatasetRecord>> {
    let j = Json::parse(text)?;
    if j.get("schema").and_then(Json::as_i64) != Some(SOURCES_SCHEMA) {
        return Err("sources.json: schema is not 1".into());
    }
    j.get("sources")
        .and_then(Json::as_arr)
        .ok_or("sources.json: no 'sources' array")?
        .iter()
        .map(DatasetRecord::from_json)
        .collect()
}

pub fn read_sources(path: &Path) -> Res<Vec<DatasetRecord>> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_sources(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Adds `rec` to the file at `path`, replacing an entry with the same id (so resolving two datasets into one file works).
pub fn write_source(path: &Path, rec: &DatasetRecord) -> Res<()> {
    let mut all = if path.exists() {
        read_sources(path)?
    } else {
        Vec::new()
    };
    all.retain(|r| r.id != rec.id);
    all.push(rec.clone());
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, sources_json(&all)).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The entry for `id` (with or without the `hf:` prefix), or an error naming the ids that are there.
pub fn find_source<'a>(all: &'a [DatasetRecord], id: &str) -> Res<&'a DatasetRecord> {
    let want = if id.contains(':') {
        id.to_string()
    } else {
        format!("hf:{id}")
    };
    all.iter().find(|r| r.id == want).ok_or_else(|| {
        format!(
            "--sources has no entry '{want}' (it has: {})",
            all.iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// `owner/name@sha` as slice manifests and the compiler record it.
pub fn pinned(rec: &DatasetRecord) -> String {
    match &rec.revision {
        Some(r) => format!("{}@{r}", rec.id.strip_prefix("hf:").unwrap_or(&rec.id)),
        None => rec.id.clone(),
    }
}

/// What `fetch` has decided before any byte moves.
#[derive(Debug, PartialEq, Eq)]
pub struct FetchPlan {
    pub url: String,
    pub expected_sha256: Option<String>,
    pub size: Option<u64>,
}

/// Refusals first: a gated repo without a token, a file over the cap, a file the hub gives no sha256 for (unless
/// `allow_unverified`).
pub fn plan_fetch(
    rec: &DatasetRecord,
    has_token: bool,
    entry: &super::FileEntry,
    max_bytes: u64,
    allow_unverified: bool,
) -> Res<FetchPlan> {
    if rec.access.gated.is_gated() && !has_token {
        return Err(format!("{} is gated on Hugging Face: fetch refuses without HF_TOKEN and does not try to get around the gate", rec.id));
    }
    let rev = rec
        .revision
        .as_deref()
        .ok_or("the hub gave no commit sha to pin")?;
    if let Some(sz) = entry.size {
        if sz > max_bytes {
            return Err(format!("{} is {sz} bytes, over the --max-bytes cap of {max_bytes}; raise the cap to fetch it", entry.path));
        }
    }
    if entry.sha256.is_none() && !allow_unverified {
        return Err(format!(
            "{}: the hub lists no sha256 for this file (it is not an LFS object), so it cannot be verified; pass --allow-unverified to fetch it anyway",
            entry.path
        ));
    }
    let (kind, repo) = hf::parse_id(&rec.id)?;
    let _ = kind;
    Ok(FetchPlan {
        url: hf::file_url(
            if rec.kind == Kind::Model {
                Kind::Model
            } else {
                Kind::Dataset
            },
            &repo,
            rev,
            &entry.path,
        ),
        expected_sha256: entry.sha256.clone(),
        size: entry.size,
    })
}

/// The argv of the download curl: resumable (`-C -`), https only (also across redirects), output to `part`. The token is NOT here;
/// it goes on stdin as a config line, and curl drops a custom Authorization header when a redirect leaves the host.
pub fn download_argv(url: &str, part: &Path) -> Res<Vec<String>> {
    super::http::check_https(url)?;
    Ok([
        "curl",
        "-sS",
        "--proto",
        "=https",
        "-L",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "5",
        "-C",
        "-",
        "-A",
        super::USER_AGENT,
        "-K",
        "-",
        "-o",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([
        part.display().to_string(),
        "-w".into(),
        "%{http_code}".into(),
        url.to_string(),
    ])
    .collect())
}

pub fn file_sha256(path: &Path) -> Res<String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// Downloads per `plan` to `out` (via `out.part`), verifies, and renames. Returns the sha256 of the final file.
pub fn run_fetch(plan: &FetchPlan, token: Option<&str>, out: &Path) -> Res<String> {
    let part = out.with_extension(format!(
        "{}part",
        out.extension()
            .map_or(String::new(), |e| format!("{}.", e.to_string_lossy()))
    ));
    let have = std::fs::metadata(&part).map(|m| m.len()).ok();
    // A finished .part (interrupted between the last byte and the rename) must not be asked for a range past its end: curl would get 416.
    let complete = matches!((have, plan.size), (Some(h), Some(s)) if h == s);
    if !complete {
        let argv = download_argv(&plan.url, &part)?;
        let cfg = match token {
            Some(t) => {
                super::http::curl_config(&[("Authorization".into(), format!("Bearer {t}"))])?
            }
            None => String::new(),
        };
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start curl: {e}"))?;
        if let Some(mut si) = child.stdin.take() {
            si.write_all(cfg.as_bytes())
                .map_err(|e| format!("curl stdin: {e}"))?;
        }
        let o = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
        let code = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !o.status.success() {
            return Err(format!(
                "curl failed ({}): {} (the partial file {} is kept; rerun to resume)",
                o.status,
                String::from_utf8_lossy(&o.stderr).trim(),
                part.display()
            ));
        }
        if code != "200" && code != "206" {
            return Err(format!(
                "download answered HTTP {code}; the partial file {} is kept",
                part.display()
            ));
        }
    }
    let got = file_sha256(&part)?;
    if let Some(want) = &plan.expected_sha256 {
        if !got.eq_ignore_ascii_case(want) {
            let _ = std::fs::remove_file(&part);
            return Err(format!("sha256 mismatch: the hub says {want}, the download is {got}; the partial file was deleted"));
        }
    }
    std::fs::rename(&part, out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(got)
}

pub fn resolve(hf: &HuggingFace, id: &str, revision: Option<&str>) -> Res<DatasetRecord> {
    hf.resolve(id, revision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::record::{Access, FileEntry, Gate};

    fn rec(gated: Gate) -> DatasetRecord {
        let mut r = DatasetRecord::new(
            "huggingface",
            "hf:a/b",
            Kind::Dataset,
            "b",
            "https://huggingface.co/datasets/a/b",
        );
        r.revision = Some("c".repeat(40));
        r.access = Access {
            gated,
            auth_required: Some(gated.is_gated()),
            terms_acceptance: Some(gated.is_gated()),
        };
        r
    }

    fn entry(size: Option<u64>, sha: Option<&str>) -> FileEntry {
        FileEntry {
            path: "d/x.parquet".into(),
            size,
            sha256: sha.map(String::from),
        }
    }

    #[test]
    fn plan_refusals() {
        let sha = "a".repeat(64);
        let ok = plan_fetch(
            &rec(Gate::No),
            false,
            &entry(Some(10), Some(&sha)),
            100,
            false,
        )
        .unwrap();
        assert_eq!(
            ok.url,
            format!(
                "https://huggingface.co/datasets/a/b/resolve/{}/d/x.parquet",
                "c".repeat(40)
            )
        );
        assert!(plan_fetch(
            &rec(Gate::Manual),
            false,
            &entry(Some(10), Some(&sha)),
            100,
            false
        )
        .unwrap_err()
        .contains("gated"));
        assert!(plan_fetch(
            &rec(Gate::Manual),
            true,
            &entry(Some(10), Some(&sha)),
            100,
            false
        )
        .is_ok());
        assert!(plan_fetch(
            &rec(Gate::No),
            false,
            &entry(Some(101), Some(&sha)),
            100,
            false
        )
        .unwrap_err()
        .contains("cap"));
        assert!(
            plan_fetch(&rec(Gate::No), false, &entry(Some(10), None), 100, false)
                .unwrap_err()
                .contains("allow-unverified")
        );
        assert!(plan_fetch(&rec(Gate::No), false, &entry(Some(10), None), 100, true).is_ok());
    }

    #[test]
    fn download_argv_resumes_and_hides_the_token() {
        let a = download_argv("https://huggingface.co/x", Path::new("/tmp/o.part")).unwrap();
        assert!(a.windows(2).any(|w| w == ["-C", "-"]));
        assert!(a.iter().any(|x| x == "=https"));
        assert!(download_argv("http://huggingface.co/x", Path::new("/tmp/o")).is_err());
    }

    #[test]
    fn sources_file_round_trip_and_replace() {
        let dir = std::env::temp_dir().join(format!("cfcat-src-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("sources.json");
        let mut a = rec(Gate::No);
        a.files = vec![entry(Some(3), Some(&"e".repeat(64)))];
        write_source(&p, &a).unwrap();
        let mut b = rec(Gate::No);
        b.id = "hf:a/c".into();
        write_source(&p, &b).unwrap();
        a.title = "changed".into();
        write_source(&p, &a).unwrap();
        let all = read_sources(&p).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(find_source(&all, "a/b").unwrap().title, "changed");
        assert_eq!(find_source(&all, "hf:a/c").unwrap().id, "hf:a/c");
        assert!(find_source(&all, "a/zzz").unwrap_err().contains("hf:a/b"));
        assert_eq!(pinned(&all[1]), format!("a/b@{}", "c".repeat(40)));
        assert!(parse_sources("{\"schema\":2,\"sources\":[]}").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sha256_of_a_file_matches_the_vector() {
        let dir = std::env::temp_dir().join(format!("cfcat-sha-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f"), b"abc").unwrap();
        assert_eq!(
            file_sha256(&dir.join("f")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
