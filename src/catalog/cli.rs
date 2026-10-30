//! The `corpusforge search | show | resolve | fetch | open-url` commands. `main.rs` hands the raw argument list to [`run`]; flags
//! are parsed here so the five commands live in one place and `--help` works even though clap passes the arguments through.

use super::hf::{self, HuggingFace};
use super::http::Fetcher;
use super::kaggle::Kaggle;
use super::ngc::Ngc;
use super::pirateface::Pirateface;
use super::record::{DatasetRecord, Kind};
use super::resolve::{plan_fetch, run_fetch, write_source};
use super::schemaorg::SchemaOrg;
use super::{google_dataset_search_url, Creds, Res, SearchOpts, Source};
use crate::compiler::json::Json;
use std::path::PathBuf;
use std::rc::Rc;

pub const SEARCH_USAGE: &str = "corpusforge search QUERY [--source hf|kaggle|nvidia|pirateface|schemaorg|all] [--kind dataset|model] [--limit N] [--json]
                        [--pages FILE] [--enrich] [--no-cache] [--cache-ttl SECONDS]

Search dataset and model catalogs through their official APIs. --source all (default) asks Hugging Face, NVIDIA (HF author nvidia and
the NGC catalog), Kaggle and pirateface, plus schemaorg when --pages is given. --limit is per source. A provider that cannot answer
(Kaggle without credentials, a network error) prints its error on stderr; it is never an empty list.
  hf         Hugging Face API (HF_TOKEN honoured, never required)
  kaggle     Kaggle API (KAGGLE_USERNAME + KAGGLE_KEY, ~/.kaggle/kaggle.json, or KAGGLE_API_TOKEN; credentials required)
  nvidia     Hugging Face author nvidia (nvidia-hf) and the NGC catalog (nvidia-ngc)
  pirateface pirateface.co magnet index of models, search only (no torrent download); --enrich looks each hit up on Hugging Face for its licence
  schemaorg  schema.org/Dataset JSON-LD from the pages listed in --pages FILE (one https URL per line; robots.txt honoured)
Google Dataset Search has no API and is never scraped: `corpusforge open-url QUERY` prints its URL for a human.
The licence of a result is recorded and classified, never a reason to drop it. Output records follow docs/CATALOG.md (schema 1).";

pub const SHOW_USAGE: &str = "corpusforge show ID [--json]   ID is hf:owner/name, hf:models/owner/name, kaggle:owner/slug, ngc:org/team/name, pirateface:owner/name or schema-org:URL#key";
pub const RESOLVE_USAGE: &str = "corpusforge resolve ID [--revision SHA] --out sources.json   (Hugging Face ids)
Pins the dataset or model to a commit and lists every file with its size and sha256 (LFS oid) into sources.json, which
`compile`, `slice` and `audit` read with --sources. A gated repo is refused without HF_TOKEN and the gate is never bypassed.";
pub const FETCH_USAGE: &str = "corpusforge fetch ID --file PATH --out FILE [--revision SHA] [--max-bytes N] [--allow-unverified]   (Hugging Face ids)
Downloads one file with curl -C - (resumable), checks it against the hub's LFS sha256, refuses a gated repo without HF_TOKEN and
a file over --max-bytes (default 2 GiB).";
pub const OPEN_URL_USAGE: &str = "corpusforge open-url QUERY   prints the Google Dataset Search URL for a human to open. Google Dataset Search has no API and is not scraped; use `search --source schemaorg` on publisher pages instead.";

/// Parsed flags: values for the names in `with_value`, booleans for `switches`, everything else positional.
struct Flags {
    pos: Vec<String>,
    vals: Vec<(String, String)>,
    on: Vec<String>,
}

impl Flags {
    fn parse(args: &[String], with_value: &[&str], switches: &[&str]) -> Res<Flags> {
        let mut f = Flags {
            pos: Vec::new(),
            vals: Vec::new(),
            on: Vec::new(),
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if with_value.contains(&a.as_str()) {
                let v = it.next().ok_or(format!("{a} needs a value"))?;
                f.vals.push((a.clone(), v.clone()));
            } else if switches.contains(&a.as_str()) {
                f.on.push(a.clone());
            } else if a.starts_with("--") {
                return Err(format!("unknown option {a}"));
            } else {
                f.pos.push(a.clone());
            }
        }
        Ok(f)
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.vals
            .iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
    fn has(&self, k: &str) -> bool {
        self.on.iter().any(|n| n == k)
    }
    fn num<T: std::str::FromStr>(&self, k: &str) -> Res<Option<T>> {
        self.get(k)
            .map(|v| v.parse().map_err(|_| format!("{k}: '{v}' is not a number")))
            .transpose()
    }
}

fn wants_help(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

fn cache_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("CORPUSFORGE_CACHE") {
        return Some(PathBuf::from(d));
    }
    let base = std::env::var("XDG_CACHE_HOME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".cache"))
        })?;
    Some(base.join("corpusforge").join("catalog"))
}

fn fetcher(f: &Flags) -> Res<Rc<Fetcher>> {
    let ttl = f.num::<f64>("--cache-ttl")?.unwrap_or(3600.0);
    Ok(Fetcher::live(
        if f.has("--no-cache") {
            None
        } else {
            cache_dir()
        },
        ttl,
    ))
}

fn print_record(r: &DatasetRecord, json: bool) {
    if json {
        println!("{}", r.canonical());
    } else {
        println!("{}", r.line());
    }
}

/// Entry point for the five commands. `args` excludes the command name.
pub fn run(cmd: &str, args: &[String]) -> Res<()> {
    let usage = match cmd {
        "search" => SEARCH_USAGE,
        "show" => SHOW_USAGE,
        "resolve" => RESOLVE_USAGE,
        "fetch" => FETCH_USAGE,
        "open-url" => OPEN_URL_USAGE,
        o => return Err(format!("unknown catalog command '{o}'")),
    };
    if wants_help(args) {
        println!("{usage}");
        return Ok(());
    }
    match cmd {
        "search" => search(args),
        "show" => show(args),
        "resolve" => resolve_cmd(args),
        "fetch" => fetch_cmd(args),
        _ => open_url(args),
    }
}

fn open_url(args: &[String]) -> Res<()> {
    let f = Flags::parse(args, &[], &[])?;
    if f.pos.is_empty() {
        return Err(format!("usage: {OPEN_URL_USAGE}"));
    }
    println!("{}", google_dataset_search_url(&f.pos.join(" ")));
    Ok(())
}

/// The providers a `--source` value names, in output order.
fn providers(
    source: &str,
    fetch: &Rc<Fetcher>,
    creds: &Creds,
    pages: Option<Vec<String>>,
    enrich: bool,
) -> Res<Vec<Box<dyn Source>>> {
    let hf = || HuggingFace::new(fetch.clone(), creds.hf_token.clone());
    let nv = || HuggingFace::nvidia(fetch.clone(), creds.hf_token.clone());
    let mut v: Vec<Box<dyn Source>> = Vec::new();
    match source {
        "hf" => v.push(Box::new(hf())),
        "kaggle" => v.push(Box::new(Kaggle::new(
            fetch.clone(),
            creds.kaggle.clone(),
            creds.kaggle_anon,
        ))),
        "nvidia" => {
            v.push(Box::new(nv()));
            v.push(Box::new(Ngc::new(fetch.clone())));
        }
        "pirateface" => {
            let p = Pirateface::new(fetch.clone());
            v.push(Box::new(if enrich {
                p.with_hf_enrichment(hf())
            } else {
                p
            }));
        }
        "schemaorg" => v.push(Box::new(SchemaOrg::new(
            fetch.clone(),
            pages.ok_or("--source schemaorg needs --pages FILE")?,
        ))),
        "all" => {
            v.push(Box::new(hf()));
            v.push(Box::new(nv()));
            v.push(Box::new(Ngc::new(fetch.clone())));
            v.push(Box::new(Kaggle::new(
                fetch.clone(),
                creds.kaggle.clone(),
                creds.kaggle_anon,
            )));
            let p = Pirateface::new(fetch.clone());
            v.push(Box::new(if enrich {
                p.with_hf_enrichment(hf())
            } else {
                p
            }));
            if let Some(p) = pages {
                v.push(Box::new(SchemaOrg::new(fetch.clone(), p)));
            }
        }
        o => {
            return Err(format!(
                "--source must be hf, kaggle, nvidia, pirateface, schemaorg or all, not '{o}'"
            ))
        }
    }
    Ok(v)
}

fn search(args: &[String]) -> Res<()> {
    let f = Flags::parse(
        args,
        &["--source", "--kind", "--limit", "--pages", "--cache-ttl"],
        &["--json", "--enrich", "--no-cache"],
    )?;
    if f.pos.is_empty() {
        return Err(format!("usage: {SEARCH_USAGE}"));
    }
    let query = f.pos.join(" ");
    let source = f.get("--source").unwrap_or("all");
    let kind = f.get("--kind").map(Kind::parse).transpose()?;
    let limit = f.num::<usize>("--limit")?.unwrap_or(10).max(1);
    let pages = match f.get("--pages") {
        Some(p) => Some(SchemaOrg::parse_page_list(
            &std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?,
        )),
        None => None,
    };
    let creds = Creds::from_env();
    let fetch = fetcher(&f)?;
    let provs = providers(source, &fetch, &creds, pages, f.has("--enrich"))?;
    let json = f.has("--json");
    let single = provs.len() == 1;
    let (mut all, mut errors, mut asked) = (Vec::new(), 0usize, 0usize);
    for p in &provs {
        // With one provider named, its own kind is the default; under `all` the default is datasets and model-only providers sit out.
        let k = kind.or(if single {
            p.kinds().first().copied()
        } else {
            Some(Kind::Dataset)
        });
        if let Some(k) = k {
            if !p.kinds().contains(&k) {
                eprintln!(
                    "{}: skipped (does not serve {}s; pass --kind {})",
                    p.name(),
                    k.name(),
                    p.kinds()[0].name()
                );
                continue;
            }
        }
        asked += 1;
        match p.search(&query, &SearchOpts { kind: k, limit }) {
            Ok(v) => all.extend(v),
            Err(e) => {
                errors += 1;
                eprintln!(
                    "{}",
                    if e.starts_with(p.name()) {
                        e
                    } else {
                        format!("{}: {e}", p.name())
                    }
                );
            }
        }
    }
    if asked > 0 && errors == asked {
        return Err("every provider failed".into());
    }
    if json {
        println!(
            "{}",
            Json::Arr(all.iter().map(DatasetRecord::to_json).collect()).canonical()
        );
    } else {
        for r in &all {
            print_record(r, false);
            if r.source == "pirateface" {
                let ex = r.extra.as_ref();
                println!(
                    "    seeders {}  info-hash {}",
                    ex.and_then(|e| e.get("seeders"))
                        .and_then(Json::as_i64)
                        .unwrap_or(0),
                    ex.and_then(|e| e.str_at("info_hash")).unwrap_or("-")
                );
            }
        }
        if all.is_empty() {
            eprintln!("no results for '{query}' from {asked} provider(s)");
        }
    }
    Ok(())
}

fn show_source(id: &str, fetch: &Rc<Fetcher>, creds: &Creds) -> Res<Box<dyn Source>> {
    let prefix = id.split_once(':').map_or("hf", |(p, _)| p);
    Ok(match prefix {
        "hf" => Box::new(HuggingFace::new(fetch.clone(), creds.hf_token.clone())),
        "kaggle" => Box::new(Kaggle::new(
            fetch.clone(),
            creds.kaggle.clone(),
            creds.kaggle_anon,
        )),
        "ngc" => Box::new(Ngc::new(fetch.clone())),
        "pirateface" => Box::new(Pirateface::new(fetch.clone())),
        "schema-org" => Box::new(SchemaOrg::new(fetch.clone(), Vec::new())),
        o => {
            return Err(format!(
                "unknown id prefix '{o}:' (want hf:, kaggle:, ngc:, pirateface: or schema-org:)"
            ))
        }
    })
}

fn show(args: &[String]) -> Res<()> {
    let f = Flags::parse(args, &["--cache-ttl"], &["--json", "--no-cache"])?;
    let [id] = f.pos.as_slice() else {
        return Err(format!("usage: {SHOW_USAGE}"));
    };
    let fetch = fetcher(&f)?;
    let rec = show_source(id, &fetch, &Creds::from_env())?.show(id)?;
    if f.has("--json") {
        println!("{}", rec.canonical());
        return Ok(());
    }
    let lic = &rec.licence;
    println!("{}  ({}, {})", rec.id, rec.kind.name(), rec.source);
    println!("  title      {}", rec.title);
    println!("  url        {}", rec.url);
    println!(
        "  licence    {} [{}]{}",
        lic.raw.as_deref().unwrap_or("none recorded"),
        lic.class.name(),
        lic.spdx
            .as_ref()
            .map_or(String::new(), |s| format!(" spdx {s}"))
    );
    println!(
        "  access     gated {}  auth_required {}  terms_acceptance {}",
        gate_text(&rec),
        tri(rec.access.auth_required),
        tri(rec.access.terms_acceptance)
    );
    println!(
        "  revision   {}",
        rec.revision
            .as_deref()
            .unwrap_or("none (the source gives no commit sha)")
    );
    println!(
        "  size       {}   files {}",
        rec.size_bytes
            .map_or("unknown".into(), super::record::human_bytes),
        rec.files.len()
    );
    println!(
        "  updated    {}   downloads {}   likes {}",
        rec.updated_at.as_deref().unwrap_or("-"),
        rec.downloads.map_or("-".into(), |n| n.to_string()),
        rec.likes.map_or("-".into(), |n| n.to_string())
    );
    if let Some(n) = &rec.provenance.note {
        println!("  note       {n}");
    }
    println!(
        "  provenance {} -> HTTP {} sha256 {}",
        rec.provenance.endpoint, rec.provenance.http_status, rec.provenance.response_sha256
    );
    let d: String = rec.description.chars().take(300).collect();
    if !d.is_empty() {
        println!("  {}", d.replace('\n', " "));
    }
    Ok(())
}

fn gate_text(r: &DatasetRecord) -> String {
    match r.to_json().get("access").and_then(|a| a.get("gated")) {
        Some(Json::Str(s)) => s.clone(),
        Some(Json::Bool(b)) => b.to_string(),
        _ => "unknown".into(),
    }
}

fn tri(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "true",
        Some(false) => "false",
        None => "unknown",
    }
}

fn resolve_cmd(args: &[String]) -> Res<()> {
    let f = Flags::parse(
        args,
        &["--revision", "--out", "--cache-ttl"],
        &["--no-cache"],
    )?;
    let [id] = f.pos.as_slice() else {
        return Err(format!("usage: {RESOLVE_USAGE}"));
    };
    let out = f.get("--out").ok_or("resolve needs --out sources.json")?;
    if let Some((p, _)) = id.split_once(':') {
        if p != "hf" {
            return Err(format!("resolve supports Hugging Face ids only: '{p}:' has no commit-pinned file listing with sha256"));
        }
    }
    let creds = Creds::from_env();
    let hf = HuggingFace::new(fetcher(&f)?, creds.hf_token);
    let rec = hf.resolve(id, f.get("--revision"))?;
    write_source(std::path::Path::new(out), &rec)?;
    let total: u64 = rec.files.iter().filter_map(|x| x.size).sum();
    let hashed = rec.files.iter().filter(|x| x.sha256.is_some()).count();
    println!(
        "resolved {} @ {}: {} files ({} with sha256), {}; licence {} [{}]; wrote {out}",
        rec.id,
        rec.revision.as_deref().unwrap_or("?"),
        rec.files.len(),
        hashed,
        super::record::human_bytes(total),
        rec.licence.raw.as_deref().unwrap_or("none recorded"),
        rec.licence.class.name()
    );
    Ok(())
}

fn fetch_cmd(args: &[String]) -> Res<()> {
    let f = Flags::parse(
        args,
        &[
            "--file",
            "--out",
            "--revision",
            "--max-bytes",
            "--cache-ttl",
        ],
        &["--allow-unverified", "--no-cache"],
    )?;
    let [id] = f.pos.as_slice() else {
        return Err(format!("usage: {FETCH_USAGE}"));
    };
    let path = f.get("--file").ok_or("fetch needs --file PATH")?;
    let out = PathBuf::from(f.get("--out").ok_or("fetch needs --out FILE")?);
    let cap = f
        .num::<u64>("--max-bytes")?
        .unwrap_or(2 * 1024 * 1024 * 1024);
    hf::parse_id(id)?;
    let creds = Creds::from_env();
    let hf = HuggingFace::new(fetcher(&f)?, creds.hf_token.clone());
    let rec = hf.show_at(id, f.get("--revision"))?;
    let rev = rec
        .revision
        .clone()
        .ok_or("the hub gave no commit sha to pin")?;
    if rec.access.gated.is_gated() && creds.hf_token.is_none() {
        return Err(format!("{} is gated on Hugging Face: fetch refuses without HF_TOKEN and does not try to get around the gate", rec.id));
    }
    let entry = hf.file_entry(id, &rev, path)?;
    let plan = plan_fetch(
        &rec,
        creds.hf_token.is_some(),
        &entry,
        cap,
        f.has("--allow-unverified"),
    )?;
    let sha = run_fetch(&plan, creds.hf_token.as_deref(), &out)?;
    println!(
        "fetched {} @ {rev}: {} bytes, sha256 {sha}{}",
        entry.path,
        std::fs::metadata(&out).map_or(0, |m| m.len()),
        if plan.expected_sha256.is_some() {
            " (matches the hub's LFS oid)"
        } else {
            " (UNVERIFIED: the hub lists no sha256 for this file)"
        }
    );
    Ok(())
}
