//! `corpusforge slice` — build reproducible, nested, leak-checked train/held-out byte slices from parquet text
//! corpora (and from byte files that already have a split), with a JSON manifest per slice.
//!
//! Commands (all via `corpusforge slice <cmd> ...`):
//! * `inspect FILE...`    print a parquet file's schema, row groups, codecs and row count (no data is read).
//! * `extract`            parquet text column -> a *doc store* (`.docs`): one record per unique document
//!                        (`key` = first 128 bits of SHA-256 of the text, `group`, `label`, bytes). Exact duplicates are
//!                        dropped; `--take N` / `--take-bytes B` keep the documents with the lowest keys (a uniform
//!                        random sample, reproducible from the content alone); `--probe-docs M --probe-out F` writes a
//!                        second, small store of the M lowest-key documents. A `<store>.src` line records the source
//!                        shard's file name, size and SHA-256 so the parquet can be deleted after extraction.
//! * `build`              doc stores -> `train_<N>.bin` rungs (nested prefixes of one train byte stream), one fixed
//!                        `heldout.bin`, `combined.bin` (largest rung followed by the held-out file, the layout
//!                        `fold_scale` wants), `docs.tsv` and `manifest.json`.
//! * `fixed`              the same artifacts for a byte file that already has a split (enwik8, an existing corpus).
//! * `neardup`            MinHash near-duplicate report between a train and a held-out file cut into chunks.
//! * `divergence`         byte-bigram Jensen-Shannon matrix between the labels of doc stores (picks dissimilar clusters).
//!
//! The split is at the level of a *group*: every document is its own group by default (document level split);
//! `--group-col` makes the group the SHA-256 of a column (repository name for code), so a repository is never on both
//! sides. Groups are ordered by `splitmix64(group)`, an order that depends on content alone; the first groups fill the
//! held-out file, the rest feed the train stream, documents inside a group in key order, documents joined by the
//! separator (default two newlines). Rungs cut the train stream at exact byte counts, so the last document of a rung
//! may be truncated; truncation only ever removes train bytes. Exact duplicate documents (by key) are collapsed
//! to one copy before the split, so no exact duplicate straddles it. Near duplicates are reported, not removed.
//!
//! No std collections: sorting and binary search over `Vec`s.

use crate::minhash::{self, MinHashParams};
use hashtrinity::crypto::sha256;
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;
use parquet::schema::types::Type;
use std::borrow::Cow;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

type R<T> = Result<T, String>;

const ORDER_SEED: u64 = 0xA076_1D64_78BD_642F;

// ------------------------------------------------------------------------------------------------------------
// small helpers

fn io<T>(r: std::io::Result<T>, what: &str) -> R<T> {
    r.map_err(|e| format!("{what}: {e}"))
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

fn sha_hex(b: &[u8]) -> String {
    hex(&sha256(b))
}

/// First 128 bits of SHA-256 of the document, big-endian.
fn key_of(text: &[u8]) -> u128 {
    let d = sha256(text);
    let mut k = [0u8; 16];
    k.copy_from_slice(&d[..16]);
    u128::from_be_bytes(k)
}

fn group_of_str(s: &str) -> u64 {
    let d = sha256(s.as_bytes());
    let mut k = [0u8; 8];
    k.copy_from_slice(&d[..8]);
    u64::from_be_bytes(k)
}

fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn order_of(group: u64) -> u64 {
    mix64(group ^ ORDER_SEED)
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

struct Args(Vec<String>);

impl Args {
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .position(|a| a == name)
            .and_then(|i| self.0.get(i + 1))
            .map(String::as_str)
    }
    fn all(&self, name: &str) -> Vec<&str> {
        let mut v = Vec::new();
        for (i, a) in self.0.iter().enumerate() {
            if a == name {
                if let Some(x) = self.0.get(i + 1) {
                    v.push(x.as_str());
                }
            }
        }
        v
    }
    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|a| a == name)
    }
    fn num<T: FromStr>(&self, name: &str, default: T) -> R<T> {
        match self.get(name) {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| format!("{name}: cannot parse '{v}'")),
        }
    }
    fn need(&self, name: &str) -> R<&str> {
        self.get(name).ok_or_else(|| format!("{name} is required"))
    }
    fn list_u64(&self, name: &str, default: &[u64]) -> R<Vec<u64>> {
        match self.get(name) {
            None => Ok(default.to_vec()),
            Some(v) => v
                .split(',')
                .map(|x| {
                    x.trim()
                        .parse()
                        .map_err(|_| format!("{name}: bad number '{x}'"))
                })
                .collect(),
        }
    }
}

// ------------------------------------------------------------------------------------------------------------
// doc store: key[16] group[8] label[4] len[4] bytes, little-endian, append-only

struct Doc {
    key: u128,
    group: u64,
    label: u32,
    text: Vec<u8>,
}

fn write_doc(w: &mut impl Write, d: &Doc) -> R<()> {
    io(w.write_all(&d.key.to_le_bytes()), "store write")?;
    io(w.write_all(&d.group.to_le_bytes()), "store write")?;
    io(w.write_all(&d.label.to_le_bytes()), "store write")?;
    io(
        w.write_all(&(d.text.len() as u32).to_le_bytes()),
        "store write",
    )?;
    io(w.write_all(&d.text), "store write")
}

fn read_store(path: &Path) -> R<Vec<Doc>> {
    let b = io(fs::read(path), &format!("read {}", path.display()))?;
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        if i + 32 > b.len() {
            return Err(format!(
                "{}: truncated record header at {i}",
                path.display()
            ));
        }
        let key = u128::from_le_bytes(b[i..i + 16].try_into().unwrap());
        let group = u64::from_le_bytes(b[i + 16..i + 24].try_into().unwrap());
        let label = u32::from_le_bytes(b[i + 24..i + 28].try_into().unwrap());
        let len = u32::from_le_bytes(b[i + 28..i + 32].try_into().unwrap()) as usize;
        i += 32;
        if i + len > b.len() {
            return Err(format!("{}: truncated record body at {i}", path.display()));
        }
        let text = b[i..i + len].to_vec();
        if key_of(&text) != key {
            return Err(format!(
                "{}: record at {i} fails its content key",
                path.display()
            ));
        }
        out.push(Doc {
            key,
            group,
            label,
            text,
        });
        i += len;
    }
    Ok(out)
}

// ------------------------------------------------------------------------------------------------------------
// parquet

fn open_parquet(path: &str) -> R<SerializedFileReader<File>> {
    let f = io(File::open(path), &format!("open {path}"))?;
    SerializedFileReader::new(f).map_err(|e| format!("parquet {path}: {e}"))
}

fn cmd_inspect(a: &Args) -> R<()> {
    for p in a.0.iter().filter(|x| !x.starts_with("--")) {
        let rd = open_parquet(p)?;
        let m = rd.metadata();
        let fm = m.file_metadata();
        println!(
            "{p}: {} bytes, {} rows, {} row groups, created_by {:?}",
            fs::metadata(p).map(|x| x.len()).unwrap_or(0),
            fm.num_rows(),
            m.num_row_groups(),
            fm.created_by()
        );
        for (i, c) in fm.schema_descr().columns().iter().enumerate() {
            let codec = m
                .row_groups()
                .first()
                .map(|g| format!("{:?}", g.column(i).compression()))
                .unwrap_or_default();
            println!(
                "  col {i}: {} {:?} codec {codec}",
                c.path(),
                c.physical_type()
            );
        }
        if let Some(kv) = fm.key_value_metadata() {
            for e in kv.iter().take(3) {
                let v = e.value.clone().unwrap_or_default();
                let cut = (0..=v.len().min(300))
                    .rev()
                    .find(|&i| v.is_char_boundary(i))
                    .unwrap_or(0);
                println!("  kv {} = {}", e.key, &v[..cut]);
            }
        }
    }
    Ok(())
}

struct RowSel {
    text_col: String,
    group_col: Option<String>,
    filter_col: Option<String>,
    filter_in: Vec<String>,
    /// optional second column that must equal a value (`--and-col language --and-eq Rust`)
    and_col: Option<String>,
    and_eq: String,
}

/// Calls `f(text, group_string, filter_index)` for every row that passes the filter (`filter_index` is the position of
/// the row's filter value in `--filter-in`, 0 without a filter); returns (rows seen, rows filtered out).
fn for_rows(
    path: &str,
    sel: &RowSel,
    f: &mut dyn FnMut(&[u8], Option<String>, usize) -> R<()>,
) -> R<(u64, u64)> {
    let rd = open_parquet(path)?;
    let schema = rd.metadata().file_metadata().schema();
    let mut want: Vec<&str> = vec![sel.text_col.as_str()];
    if let Some(g) = &sel.group_col {
        want.push(g);
    }
    if let Some(g) = &sel.filter_col {
        want.push(g);
    }
    if let Some(g) = &sel.and_col {
        want.push(g);
    }
    let fields: Vec<Arc<Type>> = schema
        .get_fields()
        .iter()
        .filter(|x| want.contains(&x.name()))
        .cloned()
        .collect();
    if !fields.iter().any(|x| x.name() == sel.text_col) {
        let names: Vec<&str> = schema.get_fields().iter().map(|x| x.name()).collect();
        return Err(format!(
            "{path}: no column '{}' (columns: {names:?})",
            sel.text_col
        ));
    }
    let proj = Type::group_type_builder(schema.name())
        .with_fields(fields)
        .build()
        .map_err(|e| format!("projection: {e}"))?;
    let (mut seen, mut skipped) = (0u64, 0u64);
    for row in rd
        .get_row_iter(Some(proj))
        .map_err(|e| format!("{path}: {e}"))?
    {
        let row = row.map_err(|e| format!("{path}: {e}"))?;
        seen += 1;
        let mut text: Option<Cow<[u8]>> = None;
        let mut group: Option<String> = None;
        let mut filt: Option<String> = None;
        let mut and_val: Option<String> = None;
        for (name, field) in row.get_column_iter() {
            let bytes: Option<Cow<[u8]>> = match field {
                Field::Str(s) => Some(Cow::Borrowed(s.as_bytes())),
                Field::Bytes(b) => Some(Cow::Borrowed(b.data())),
                _ => None,
            };
            if name == &sel.text_col {
                text = bytes;
            } else if Some(name) == sel.group_col.as_ref() {
                group = bytes.map(|b| String::from_utf8_lossy(&b).into_owned());
            } else if Some(name) == sel.filter_col.as_ref() {
                filt = bytes.map(|b| String::from_utf8_lossy(&b).into_owned());
            } else if Some(name) == sel.and_col.as_ref() {
                and_val = bytes.map(|b| String::from_utf8_lossy(&b).into_owned());
            }
        }
        if sel.and_col.is_some() && and_val.as_deref() != Some(sel.and_eq.as_str()) {
            skipped += 1;
            continue;
        }
        let mut fidx = 0usize;
        if sel.filter_col.is_some() {
            let pos = filt
                .as_deref()
                .and_then(|v| sel.filter_in.iter().position(|w| w.eq_ignore_ascii_case(v)));
            match pos {
                Some(i) => fidx = i,
                None => {
                    skipped += 1;
                    continue;
                }
            }
        }
        if let Some(t) = text {
            f(&t, group, fidx)?;
        } else {
            skipped += 1;
        }
    }
    Ok((seen, skipped))
}

fn cmd_extract(a: &Args) -> R<()> {
    let out = PathBuf::from(a.need("--out")?);
    let label: u32 = a.num("--label", 0)?;
    let label_from_filter = a.has("--label-from-filter");
    let take_docs: usize = a.num("--take", 0)?;
    let take_bytes: u64 = a.num("--take-bytes", 0)?;
    let probe_docs: usize = a.num("--probe-docs", 0)?;
    let max_doc: usize = a.num("--max-doc-bytes", 0)?;
    let min_doc: usize = a.num("--min-doc-bytes", 1)?;
    let sel = RowSel {
        text_col: a.get("--text-col").unwrap_or("text").to_string(),
        group_col: a.get("--group-col").map(str::to_string),
        filter_col: a.get("--filter-col").map(str::to_string),
        filter_in: a
            .get("--filter-in")
            .map(|v| v.split(',').map(|x| x.trim().to_string()).collect())
            .unwrap_or_default(),
        and_col: a.get("--and-col").map(str::to_string),
        and_eq: a.get("--and-eq").unwrap_or("").to_string(),
    };
    let files = a.all("--parquet");
    if files.is_empty() {
        return Err("--parquet FILE is required (repeatable)".into());
    }
    let mut store = BufWriter::new(io(
        OpenOptions::new().create(true).append(true).open(&out),
        "open store",
    )?);
    let mut probe = match a.get("--probe-out") {
        Some(p) => Some(BufWriter::new(io(
            OpenOptions::new().create(true).append(true).open(p),
            "open probe store",
        )?)),
        None => None,
    };
    let mut src = BufWriter::new(io(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{}.src", out.display())),
        "open .src",
    )?);
    for path in files {
        let raw = io(fs::read(path), &format!("read {path}"))?;
        let file_sha = sha_hex(&raw);
        let file_bytes = raw.len();
        drop(raw);
        // pass 1: keys and lengths only
        let mut kl: Vec<(u128, u32)> = Vec::new();
        let (mut too_small, mut too_big) = (0u64, 0u64);
        let (rows, filtered) = for_rows(path, &sel, &mut |t, _g, _f| {
            if t.len() < min_doc {
                too_small += 1;
            } else if max_doc > 0 && t.len() > max_doc {
                too_big += 1;
            } else {
                kl.push((key_of(t), t.len() as u32));
            }
            Ok(())
        })?;
        kl.sort_unstable();
        let before = kl.len();
        kl.dedup_by_key(|x| x.0);
        let dups = before - kl.len();
        // thresholds: the lowest keys, until the document or byte target is met
        let mut n_main = 0usize;
        let mut acc = 0u64;
        for (i, (_, l)) in kl.iter().enumerate() {
            if take_docs == 0 && take_bytes == 0 {
                n_main = kl.len();
                break;
            }
            if (take_docs > 0 && i >= take_docs) || (take_bytes > 0 && acc >= take_bytes) {
                break;
            }
            acc += u64::from(*l);
            n_main = i + 1;
        }
        let n_probe = probe_docs.min(kl.len());
        let n_sel = n_main.max(n_probe);
        let selected: Vec<u128> = kl[..n_sel].iter().map(|x| x.0).collect();
        let mut written = vec![false; n_sel];
        let (mut kept_main, mut kept_main_bytes, mut kept_probe) = (0u64, 0u64, 0u64);
        // pass 2: the selected documents
        for_rows(path, &sel, &mut |t, g, fi| {
            if t.len() < min_doc || (max_doc > 0 && t.len() > max_doc) {
                return Ok(());
            }
            let key = key_of(t);
            if let Ok(i) = selected.binary_search(&key) {
                if written[i] {
                    return Ok(());
                }
                written[i] = true;
                let group = match &g {
                    Some(s) => group_of_str(s),
                    None => (key >> 64) as u64,
                };
                let d = Doc {
                    key,
                    group,
                    label: if label_from_filter {
                        1 + fi as u32
                    } else {
                        label
                    },
                    text: t.to_vec(),
                };
                if i < n_main {
                    write_doc(&mut store, &d)?;
                    kept_main += 1;
                    kept_main_bytes += t.len() as u64;
                }
                if i < n_probe {
                    if let Some(p) = probe.as_mut() {
                        write_doc(p, &d)?;
                        kept_probe += 1;
                    }
                }
            }
            Ok(())
        })?;
        let line = format!(
            "{{\"file\":{},\"bytes\":{file_bytes},\"sha256\":\"{file_sha}\",\"rows\":{rows},\"rows_filtered_out\":{filtered},\"docs_below_min\":{too_small},\"docs_above_max\":{too_big},\"exact_duplicates_dropped\":{dups},\"unique_docs\":{},\"kept\":{kept_main},\"kept_bytes\":{kept_main_bytes},\"kept_probe\":{kept_probe},\"label\":{label}}}",
            json_str(
                Path::new(path)
                    .file_name()
                    .and_then(|x| x.to_str())
                    .unwrap_or(path)
            ),
            kl.len()
        );
        io(writeln!(src, "{line}"), "write .src")?;
        println!("extract {path}: {line}");
    }
    io(store.flush(), "flush store")?;
    if let Some(p) = probe.as_mut() {
        io(p.flush(), "flush probe")?;
    }
    io(src.flush(), "flush src")
}

// ------------------------------------------------------------------------------------------------------------
// near-duplicate report

struct NdReport {
    json: String,
}

/// `train`: (start offset in the train stream, text); `held`: texts. A train unit is counted present in a rung when it
/// starts before the rung's byte count (a unit cut by the rung boundary is counted, the conservative side).
fn neardup(
    train: &[(u64, Vec<u8>)],
    held: &[Vec<u8>],
    rungs: &[u64],
    p: &MinHashParams,
) -> NdReport {
    let k = p.bands * p.rows;
    let sig_of = |t: &[u8]| minhash::signature(&String::from_utf8_lossy(t), p);
    let mut tsig: Vec<u64> = Vec::with_capacity(train.len() * k);
    let mut buckets: Vec<(u128, u32)> = Vec::with_capacity(train.len() * p.bands);
    for (i, (_, t)) in train.iter().enumerate() {
        let s = sig_of(t);
        for (b, key) in minhash::band_keys(&s, p).into_iter().enumerate() {
            buckets.push((((b as u128) << 64) | u128::from(key), i as u32));
        }
        tsig.extend_from_slice(&s);
    }
    buckets.sort_unstable();
    let nr = rungs.len();
    // per rung: [candidate, >=0.5, >=0.8, >=0.95]
    let mut cnt = vec![[0u64; 4]; nr];
    // held-out bytes in units with a band candidate / with est. Jaccard >= 0.8
    let mut hb = vec![[0u64; 2]; nr];
    let held_total: u64 = held.iter().map(|h| h.len() as u64).sum();
    let mut capped = 0u64;
    let mut ident = vec![0u64; nr];
    for h in held {
        let hs = sig_of(h);
        let mut cands: Vec<u32> = Vec::new();
        for (b, key) in minhash::band_keys(&hs, p).into_iter().enumerate() {
            let bk = ((b as u128) << 64) | u128::from(key);
            let lo = buckets.partition_point(|x| x.0 < bk);
            for x in buckets[lo..].iter().take_while(|x| x.0 == bk) {
                cands.push(x.1);
            }
        }
        cands.sort_unstable();
        cands.dedup();
        if cands.len() > 512 {
            cands.truncate(512);
            capped += 1;
        }
        let est: Vec<(u64, f64)> = cands
            .iter()
            .map(|&j| {
                let ts = &tsig[j as usize * k..(j as usize + 1) * k];
                let eq = ts.iter().zip(hs.iter()).filter(|(a, b)| a == b).count();
                (train[j as usize].0, eq as f64 / k as f64)
            })
            .collect();
        for (ri, &r) in rungs.iter().enumerate() {
            let mut best: Option<f64> = None;
            for &(start, e) in &est {
                if start < r {
                    best = Some(best.map_or(e, |b: f64| b.max(e)));
                }
            }
            if let Some(b) = best {
                cnt[ri][0] += 1;
                hb[ri][0] += h.len() as u64;
                if b >= 0.5 {
                    cnt[ri][1] += 1;
                }
                if b >= 0.8 {
                    cnt[ri][2] += 1;
                    hb[ri][1] += h.len() as u64;
                }
                if b >= 0.95 {
                    cnt[ri][3] += 1;
                }
                if b >= 1.0 {
                    ident[ri] += 1;
                }
            }
        }
    }
    let mut per = Vec::new();
    for (ri, &r) in rungs.iter().enumerate() {
        let n_train = train.iter().filter(|x| x.0 < r).count();
        per.push(format!(
            "{{\"rung\":{r},\"train_units\":{n_train},\"held_with_band_candidate\":{},\"held_est_jaccard_ge_0.5\":{},\"held_est_jaccard_ge_0.8\":{},\"held_est_jaccard_ge_0.95\":{},\"held_identical_signature\":{},\"held_bytes_with_candidate\":{},\"held_bytes_est_jaccard_ge_0.8\":{}}}",
            cnt[ri][0], cnt[ri][1], cnt[ri][2], cnt[ri][3], ident[ri], hb[ri][0], hb[ri][1]
        ));
    }
    NdReport {
        json: format!(
            "{{\"method\":\"corpusforge::minhash signatures (word {}-shingles, {} bands x {} rows); a held-out unit is a candidate when it shares any LSH band with a train unit; est_jaccard is the fraction of equal signature slots of the best candidate\",\"held_units\":{},\"held_bytes\":{held_total},\"train_units_total\":{},\"candidate_lists_capped_at_512\":{capped},\"per_rung\":[{}]}}",
            p.shingle,
            p.bands,
            p.rows,
            held.len(),
            train.len(),
            per.join(",")
        ),
    }
}

/// Cut a byte file into chunks of at least `size` bytes, ending at a newline (or the end of the file).
fn chunk_ranges(b: &[u8], size: usize) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    let mut s = 0usize;
    while s < b.len() {
        let mut e = (s + size).min(b.len());
        while e < b.len() && b[e - 1] != b'\n' {
            e += 1;
        }
        v.push((s, e));
        s = e;
    }
    v
}

fn minhash_params(a: &Args) -> R<MinHashParams> {
    let d = MinHashParams::default();
    Ok(MinHashParams {
        shingle: a.num("--shingle", d.shingle)?,
        bands: a.num("--bands", d.bands)?,
        rows: a.num("--rows", d.rows)?,
    })
}

fn cmd_neardup(a: &Args) -> R<()> {
    let train = io(fs::read(a.need("--train")?), "read train")?;
    let held = io(fs::read(a.need("--held")?), "read held")?;
    let size: usize = a.num("--chunk-bytes", 8192)?;
    let rungs = a.list_u64("--rungs", &[train.len() as u64])?;
    let p = minhash_params(a)?;
    let tc: Vec<(u64, Vec<u8>)> = chunk_ranges(&train, size)
        .into_iter()
        .map(|(s, e)| (s as u64, train[s..e].to_vec()))
        .collect();
    let hc: Vec<Vec<u8>> = chunk_ranges(&held, size)
        .into_iter()
        .map(|(s, e)| held[s..e].to_vec())
        .collect();
    println!("{}", neardup(&tc, &hc, &rungs, &p).json);
    Ok(())
}

// ------------------------------------------------------------------------------------------------------------
// writing a slice

struct FileRec {
    name: String,
    bytes: u64,
    sha: String,
}

/// `--manifest-only`: recompute everything (hashes included) but do not rewrite the `.bin` files, so a running reader of
/// them is undisturbed and the manifest can be checked against the files already on disk.
static MANIFEST_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn put_file(dir: &Path, name: &str, data: &[u8]) -> R<FileRec> {
    if MANIFEST_ONLY.load(std::sync::atomic::Ordering::Relaxed) && name.ends_with(".bin") {
        return Ok(FileRec {
            name: name.to_string(),
            bytes: data.len() as u64,
            sha: sha_hex(data),
        });
    }
    io(fs::write(dir.join(name), data), &format!("write {name}"))?;
    Ok(FileRec {
        name: name.to_string(),
        bytes: data.len() as u64,
        sha: sha_hex(data),
    })
}

fn rung_name(r: u64) -> String {
    format!("train_{r}.bin")
}

fn json_files(fs_: &[FileRec]) -> String {
    let v: Vec<String> = fs_
        .iter()
        .map(|f| {
            format!(
                "{}:{{\"bytes\":{},\"sha256\":\"{}\"}}",
                json_str(&f.name),
                f.bytes,
                f.sha
            )
        })
        .collect();
    format!("{{{}}}", v.join(","))
}

/// Source metadata given on the command line, shared by `build` and `fixed`.
fn source_json(a: &Args) -> String {
    let g = |n: &str| json_str(a.get(n).unwrap_or(""));
    let mut s = format!(
        "{{\"dataset\":{},\"revision\":{},\"licence\":{},\"gated\":{},\"note\":{}",
        g("--source-id"),
        g("--source-rev"),
        g("--licence"),
        a.get("--gated").unwrap_or("false"),
        g("--note")
    );
    // Present only when the source block came from a resolved sources.json (`--sources`), so older manifests are unchanged.
    if let Some(h) = a.get("--catalog-hash") {
        s.push_str(&format!(",\"catalog_content_hash\":{}", json_str(h)));
    }
    s.push('}');
    s
}

fn labels_json(items: &[(u32, u64, u64)]) -> String {
    let s: Vec<String> = items
        .iter()
        .map(|(l, d, b)| format!("\"{l}\":{{\"docs\":{d},\"bytes\":{b}}}"))
        .collect();
    format!("{{{}}}", s.join(","))
}

/// rows of (label, 1, bytes) -> one (label, docs, bytes) per label, ascending by label
fn tally(rows: &[(u32, u64, u64)]) -> Vec<(u32, u64, u64)> {
    let mut v = rows.to_vec();
    v.sort_unstable_by_key(|x| x.0);
    let mut out: Vec<(u32, u64, u64)> = Vec::new();
    for (l, d, b) in v {
        match out.last_mut() {
            Some(last) if last.0 == l => {
                last.1 += d;
                last.2 += b;
            }
            _ => out.push((l, d, b)),
        }
    }
    out
}

fn cmd_build(a: &Args) -> R<()> {
    let dir = PathBuf::from(a.need("--out-dir")?);
    io(fs::create_dir_all(&dir), "mkdir out-dir")?;
    let name = a.need("--name")?;
    let held_bytes: usize = a.num("--held-bytes", 4_000_000)?;
    let rungs_req = a.list_u64("--rungs", &[1_000_000, 8_000_000, 32_000_000, 128_000_000])?;
    let frac: f64 = a.num("--max-group-frac", 0.2)?;
    let sep: Vec<u8> = a
        .get("--sep")
        .map(|s| s.replace("\\n", "\n").into_bytes())
        .unwrap_or_else(|| b"\n\n".to_vec());
    let unit_name = a.get("--unit").unwrap_or("document");
    let stores: Vec<&str> = a.need("--store")?.split(',').collect();
    let mut docs: Vec<Doc> = Vec::new();
    let mut shard_lines: Vec<String> = Vec::new();
    for s in &stores {
        docs.extend(read_store(Path::new(s))?);
        if let Ok(t) = fs::read_to_string(format!("{s}.src")) {
            shard_lines.extend(t.lines().map(str::to_string));
        }
    }
    let docs_read = docs.len();
    docs.sort_unstable_by(|x, y| (x.key, x.group).cmp(&(y.key, y.group)));
    docs.dedup_by_key(|d| d.key);
    let exact_dups = docs_read - docs.len();
    docs.sort_unstable_by(|x, y| (order_of(x.group), x.key).cmp(&(order_of(y.group), y.key)));
    // units = runs of equal group: (first doc, one past last, bytes)
    let mut units: Vec<(usize, usize, u64)> = Vec::new();
    let mut i = 0usize;
    while i < docs.len() {
        let mut j = i;
        let mut bytes = 0u64;
        while j < docs.len() && docs[j].group == docs[i].group {
            bytes += (docs[j].text.len() + sep.len()) as u64;
            j += 1;
        }
        units.push((i, j, bytes));
        i = j;
    }
    let limit = (held_bytes as f64 * frac) as u64;
    // held-out: the first units (in order) that are small enough, until at least held_bytes. A unit larger than
    // `frac` of the held-out size is never held out; it stays in the train pool.
    let mut held_list: Vec<usize> = Vec::new();
    let mut is_held = vec![false; units.len()];
    let (mut oversize_units, mut oversize_bytes) = (0u64, 0u64);
    let mut cum = 0u64;
    for (ui, u) in units.iter().enumerate() {
        if cum >= held_bytes as u64 {
            break;
        }
        if frac > 0.0 && u.2 > limit {
            oversize_units += 1;
            oversize_bytes += u.2;
            continue;
        }
        is_held[ui] = true;
        held_list.push(ui);
        cum += u.2;
    }
    let nheld_units = held_list.len();
    let train_list: Vec<usize> = (0..units.len()).filter(|&i| !is_held[i]).collect();
    if cum < held_bytes as u64 {
        return Err(format!(
            "only {cum} bytes available for the held-out file ({held_bytes} wanted)"
        ));
    }
    let mut held: Vec<u8> = Vec::with_capacity(cum as usize);
    let mut tsv = String::from("split\tlabel\tkey\tgroup\toffset\tlen\tfull_len\ttruncated\n");
    let mut held_rows: Vec<(u32, u64, u64)> = Vec::new();
    let mut held_texts: Vec<Vec<u8>> = Vec::new();
    let mut held_dropped = 0u64;
    let mut held_keys: Vec<u128> = Vec::new();
    let mut held_groups: Vec<u64> = Vec::new();
    for &ui in &held_list {
        let u = units[ui];
        held_groups.push(docs[u.0].group);
        for d in &docs[u.0..u.1] {
            let off = held.len();
            if off >= held_bytes {
                held_dropped += (d.text.len() + sep.len()) as u64;
                continue;
            }
            held.extend_from_slice(&d.text);
            held.extend_from_slice(&sep);
            let inside = (held.len().min(held_bytes) - off).min(d.text.len());
            tsv.push_str(&format!(
                "held\t{}\t{:032x}\t{:016x}\t{off}\t{inside}\t{}\t{}\n",
                d.label,
                d.key,
                d.group,
                d.text.len(),
                u8::from(inside < d.text.len())
            ));
            held_rows.push((d.label, 1, inside as u64));
            held_texts.push(d.text[..inside].to_vec());
            held_keys.push(d.key);
        }
    }
    held.truncate(held_bytes);
    held_keys.sort_unstable();
    held_groups.sort_unstable();
    // train stream
    let avail: u64 = train_list.iter().map(|&i| units[i].2).sum();
    let rungs: Vec<u64> = rungs_req.iter().copied().filter(|&r| r <= avail).collect();
    let skipped: Vec<u64> = rungs_req.iter().copied().filter(|&r| r > avail).collect();
    let max_r = rungs
        .iter()
        .copied()
        .max()
        .ok_or("no rung fits the available train bytes")? as usize;
    let mut train: Vec<u8> = Vec::with_capacity(max_r + 1024);
    // per train doc that reaches into the stream: (start, bytes inside, label, key, group, text)
    let mut tdocs: Vec<(u64, u64, u32, u128, u64, usize)> = Vec::new();
    let mut flat: Vec<usize> = Vec::new(); // doc index in `docs` per tdocs entry
    'outer: for &ui in &train_list {
        let u = units[ui];
        for (di, d) in docs.iter().enumerate().take(u.1).skip(u.0) {
            if train.len() >= max_r {
                break 'outer;
            }
            let off = train.len();
            train.extend_from_slice(&d.text);
            train.extend_from_slice(&sep);
            let inside = (train.len().min(max_r) - off).min(d.text.len());
            tdocs.push((off as u64, inside as u64, d.label, d.key, d.group, di));
            flat.push(di);
            tsv.push_str(&format!(
                "train\t{}\t{:032x}\t{:016x}\t{off}\t{inside}\t{}\t{}\n",
                d.label,
                d.key,
                d.group,
                d.text.len(),
                u8::from(inside < d.text.len())
            ));
        }
    }
    train.truncate(max_r);
    let mut files: Vec<FileRec> = Vec::new();
    for &r in &rungs {
        files.push(put_file(&dir, &rung_name(r), &train[..r as usize])?);
    }
    files.push(put_file(&dir, "heldout.bin", &held)?);
    let mut comb = train.clone();
    comb.extend_from_slice(&held);
    files.push(put_file(&dir, "combined.bin", &comb)?);
    drop(comb);
    files.push(put_file(&dir, "docs.tsv", tsv.as_bytes())?);
    // counts per rung and for the held-out file
    let mut counts: Vec<String> = Vec::new();
    counts.push(format!(
        "\"heldout\":{{\"docs\":{},\"bytes\":{},\"by_label\":{}}}",
        held_rows.len(),
        held.len(),
        labels_json(&tally(&held_rows))
    ));
    for &r in &rungs {
        let rows: Vec<(u32, u64, u64)> = tdocs
            .iter()
            .filter(|d| d.0 < r)
            .map(|d| (d.2, 1, d.1.min(r - d.0)))
            .collect();
        counts.push(format!(
            "\"train_{r}\":{{\"docs\":{},\"bytes\":{r},\"by_label\":{}}}",
            rows.len(),
            labels_json(&tally(&rows))
        ));
    }
    // disjointness: no group and no key on both sides
    let shared_groups = tdocs
        .iter()
        .filter(|d| held_groups.binary_search(&d.4).is_ok())
        .count();
    let shared_keys = tdocs
        .iter()
        .filter(|d| held_keys.binary_search(&d.3).is_ok())
        .count();
    // near duplicates
    let nd = if a.has("--neardup") {
        let tr: Vec<(u64, Vec<u8>)> = tdocs
            .iter()
            .map(|d| (d.0, docs[d.5].text[..d.1 as usize].to_vec()))
            .collect();
        let p = minhash_params(a)?;
        neardup(&tr, &held_texts, &rungs, &p).json
    } else {
        "null".to_string()
    };
    let n_train_units = train_list.len();
    let manifest = format!(
        "{{\n\"slice\":{},\n\"kind\":\"documents\",\n\"tool\":\"corpusforge slice build\",\n\"source\":{},\n\"source_shards\":[{}],\n\"separator_hex\":\"{}\",\n\"split\":{{\"unit\":{},\"order\":\"splitmix64(group ^ 0xA0761D6478BD642F) ascending; first units fill heldout, remaining units feed train; docs in a unit by content key\",\"key\":\"first 128 bits of SHA-256 of the document text\",\"max_group_frac_of_heldout\":{frac},\"heldout_bytes_requested\":{held_bytes}}},\n\"rungs_requested\":{:?},\n\"rungs_built\":{:?},\n\"rungs_skipped_not_enough_unique_bytes\":{:?},\n\"unique_train_bytes_available\":{avail},\n\"docs\":{{\"read\":{docs_read},\"exact_duplicates_dropped\":{exact_dups},\"unique\":{},\"units\":{},\"oversize_units_not_heldout_eligible\":{oversize_units},\"oversize_bytes_not_heldout_eligible\":{oversize_bytes},\"held_units\":{nheld_units},\"train_units_after_held\":{n_train_units},\"held_remainder_dropped_bytes\":{held_dropped}}},\n\"counts\":{{{}}},\n\"disjoint_check\":{{\"train_docs_whose_group_is_in_heldout\":{shared_groups},\"train_docs_whose_key_is_in_heldout\":{shared_keys}}},\n\"neardup\":{},\n\"files\":{}\n}}\n",
        json_str(name),
        source_json(a),
        shard_lines.join(","),
        hex(&sep),
        json_str(unit_name),
        rungs_req,
        rungs,
        skipped,
        docs.len(),
        units.len(),
        counts.join(","),
        nd,
        json_files(&files)
    );
    io(
        fs::write(dir.join("manifest.json"), &manifest),
        "write manifest",
    )?;
    println!("{manifest}");
    Ok(())
}

/// A byte file that already has a split: train = the first bytes (up to `--train-end`, else all but the last
/// `--held-bytes`), held-out = the rest. Rungs are prefixes of the train part.
fn cmd_fixed(a: &Args) -> R<()> {
    let dir = PathBuf::from(a.need("--out-dir")?);
    io(fs::create_dir_all(&dir), "mkdir out-dir")?;
    let name = a.need("--name")?;
    let data = io(fs::read(a.need("--data")?), "read data")?;
    let data_sha = sha_hex(&data);
    let train_end: usize = match a.get("--train-end") {
        Some(t) => t.parse::<usize>().map_err(|_| "bad --train-end")?,
        None => data.len() - a.num::<usize>("--held-bytes", 4_000_000)?,
    };
    if train_end > data.len() {
        return Err("--train-end beyond the file".into());
    }
    let rungs_req = a.list_u64("--rungs", &[1_000_000, 8_000_000, 32_000_000, 128_000_000])?;
    let rungs: Vec<u64> = rungs_req
        .iter()
        .copied()
        .filter(|&r| r as usize <= train_end)
        .collect();
    let skipped: Vec<u64> = rungs_req
        .iter()
        .copied()
        .filter(|&r| r as usize > train_end)
        .collect();
    let max_r = rungs.iter().copied().max().ok_or("no rung fits")? as usize;
    let mut files: Vec<FileRec> = Vec::new();
    for &r in &rungs {
        files.push(put_file(&dir, &rung_name(r), &data[..r as usize])?);
    }
    files.push(put_file(&dir, "heldout.bin", &data[train_end..])?);
    // combined = largest rung then held-out, so fold_scale's last-H scoring never sees a train byte
    let mut comb = data[..max_r].to_vec();
    comb.extend_from_slice(&data[train_end..]);
    files.push(put_file(&dir, "combined.bin", &comb)?);
    let size: usize = a.num("--chunk-bytes", 8192)?;
    let p = minhash_params(a)?;
    let tc: Vec<(u64, Vec<u8>)> = chunk_ranges(&data[..max_r], size)
        .into_iter()
        .map(|(s, e)| (s as u64, data[s..e].to_vec()))
        .collect();
    let hc: Vec<Vec<u8>> = chunk_ranges(&data[train_end..], size)
        .into_iter()
        .map(|(s, e)| data[train_end + s..train_end + e].to_vec())
        .collect();
    let nd = neardup(&tc, &hc, &rungs, &p).json;
    let manifest = format!(
        "{{\n\"slice\":{},\n\"kind\":\"fixed-split\",\n\"tool\":\"corpusforge slice fixed\",\n\"source\":{},\n\"source_file\":{{\"bytes\":{},\"sha256\":\"{data_sha}\"}},\n\"split\":{{\"train\":\"bytes [0, {train_end}) of the source file; each rung is its first N bytes\",\"heldout\":\"bytes [{train_end}, {}) of the source file\",\"unit\":{},\"deduplicated\":{}}},\n\"rungs_requested\":{:?},\n\"rungs_built\":{:?},\n\"rungs_skipped_not_enough_train_bytes\":{:?},\n\"train_bytes_available\":{train_end},\n\"neardup\":{},\n\"neardup_chunk_bytes\":{size},\n\"files\":{}\n}}\n",
        json_str(name),
        source_json(a),
        data.len(),
        data.len(),
        json_str(a.get("--unit").unwrap_or("byte offset")),
        a.get("--deduplicated").unwrap_or("false"),
        rungs_req,
        rungs,
        skipped,
        nd,
        json_files(&files)
    );
    io(
        fs::write(dir.join("manifest.json"), &manifest),
        "write manifest",
    )?;
    println!("{manifest}");
    Ok(())
}

// ------------------------------------------------------------------------------------------------------------
// divergence between labels

fn cmd_divergence(a: &Args) -> R<()> {
    let mut labels: Vec<u32> = Vec::new();
    let mut counts: Vec<Vec<u64>> = Vec::new();
    let mut bytes: Vec<u64> = Vec::new();
    for s in a.need("--store")?.split(',') {
        for d in read_store(Path::new(s))? {
            let ix = match labels.iter().position(|&l| l == d.label) {
                Some(i) => i,
                None => {
                    labels.push(d.label);
                    counts.push(vec![0u64; 65536]);
                    bytes.push(0);
                    labels.len() - 1
                }
            };
            for w in d.text.windows(2) {
                counts[ix][(usize::from(w[0]) << 8) | usize::from(w[1])] += 1;
            }
            bytes[ix] += d.text.len() as u64;
        }
    }
    let n = labels.len();
    let prob: Vec<Vec<f64>> = counts
        .iter()
        .map(|c| {
            let tot: f64 = c.iter().sum::<u64>() as f64 + 0.5 * 65536.0;
            c.iter().map(|&x| (x as f64 + 0.5) / tot).collect()
        })
        .collect();
    let mut pairs: Vec<(f64, u32, u32)> = Vec::new();
    println!("label bytes");
    for i in 0..n {
        println!("{} {}", labels[i], bytes[i]);
    }
    for i in 0..n {
        for j in i + 1..n {
            let mut js = 0.0f64;
            for (p, q) in prob[i].iter().zip(prob[j].iter()) {
                let m = 0.5 * (p + q);
                js += 0.5 * p * (p / m).log2() + 0.5 * q * (q / m).log2();
            }
            pairs.push((js, labels[i], labels[j]));
        }
    }
    pairs.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
    println!("JS divergence (bits, byte-bigram distribution), most different pairs first");
    let top: usize = a.num("--top", 15)?;
    for (js, x, y) in pairs.iter().take(top) {
        println!("{x:>3} {y:>3} {js:.4}");
    }
    println!("mean JS of each label to all others, most distinct first");
    let mut means: Vec<(f64, u32)> = Vec::new();
    for &l in &labels {
        let (mut s, mut c) = (0.0, 0u32);
        for (js, x, y) in &pairs {
            if *x == l || *y == l {
                s += js;
                c += 1;
            }
        }
        means.push((s / f64::from(c.max(1)), l));
    }
    means.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
    for (m, l) in means {
        println!("{l:>3} {m:.4}");
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------------------

/// Entry point for `corpusforge slice <cmd> [flags]`.
pub fn run(args: &[String]) -> Result<(), String> {
    // `--sources FILE --source-id ID` fills the source block from the pinned entry (src/catalog/apply.rs).
    let args = &crate::catalog::apply::expand_slice_args(args)?;
    let (cmd, rest) = args.split_first().ok_or(
        "usage: corpusforge slice <inspect|extract|build|fixed|neardup|divergence> [flags]",
    )?;
    let a = Args(rest.to_vec());
    MANIFEST_ONLY.store(
        a.has("--manifest-only"),
        std::sync::atomic::Ordering::Relaxed,
    );
    match cmd.as_str() {
        "inspect" => cmd_inspect(&a),
        "extract" => cmd_extract(&a),
        "build" => cmd_build(&a),
        "fixed" => cmd_fixed(&a),
        "neardup" => cmd_neardup(&a),
        "divergence" => cmd_divergence(&a),
        other => Err(format!("unknown slice command '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic pseudo-text: `n` words drawn by an LCG from a small vocabulary, seeded per document.
    fn text(seed: u64, n: usize) -> Vec<u8> {
        let vocab = [
            "alpha", "beta", "gamma", "delta", "kernel", "table", "fold", "merge", "count", "byte",
            "model", "order", "slice", "train", "held", "rung", "shard", "docs", "key", "hash",
            "rust", "mod", "fn", "let",
        ];
        let mut s = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut out = String::new();
        for i in 0..n {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            out.push_str(vocab[(s >> 33) as usize % vocab.len()]);
            out.push(if i % 9 == 8 { '\n' } else { ' ' });
        }
        out.into_bytes()
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cf_slice_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_store(path: &Path, docs: &[Doc]) {
        let mut w = BufWriter::new(File::create(path).unwrap());
        for d in docs {
            write_doc(&mut w, d).unwrap();
        }
        w.flush().unwrap();
    }

    fn mk(i: u64, repo: Option<u64>) -> Doc {
        let t = text(i, 60 + (i as usize % 40));
        let key = key_of(&t);
        Doc {
            key,
            group: repo.map_or((key >> 64) as u64, |r| group_of_str(&format!("repo{r}"))),
            label: (i % 3) as u32,
            text: t,
        }
    }

    fn build(dir: &Path, store: &Path, name: &str, extra: &[&str]) -> String {
        let mut a: Vec<String> = vec![
            "build".into(),
            "--store".into(),
            store.display().to_string(),
            "--out-dir".into(),
            dir.display().to_string(),
            "--name".into(),
            name.into(),
            "--held-bytes".into(),
            "3000".into(),
            "--rungs".into(),
            "1000,4000,9000".into(),
            "--neardup".into(),
        ];
        a.extend(extra.iter().map(|s| s.to_string()));
        run(&a).unwrap();
        fs::read_to_string(dir.join("manifest.json")).unwrap()
    }

    fn rd(d: &Path, n: &str) -> Vec<u8> {
        fs::read(d.join(n)).unwrap()
    }

    #[test]
    fn rungs_are_nested_prefixes_and_the_combined_tail_is_the_heldout() {
        let d = tmp("nested");
        let docs: Vec<Doc> = (0..400).map(|i| mk(i, None)).collect();
        write_store(&d.join("s.docs"), &docs);
        let m = build(&d.join("o"), &d.join("s.docs"), "t", &[]);
        let (t1, t4, t9) = (
            rd(&d.join("o"), "train_1000.bin"),
            rd(&d.join("o"), "train_4000.bin"),
            rd(&d.join("o"), "train_9000.bin"),
        );
        let (held, comb) = (
            rd(&d.join("o"), "heldout.bin"),
            rd(&d.join("o"), "combined.bin"),
        );
        assert_eq!(
            (t1.len(), t4.len(), t9.len(), held.len()),
            (1000, 4000, 9000, 3000)
        );
        assert_eq!(&t4[..1000], &t1[..]);
        assert_eq!(&t9[..4000], &t4[..]);
        assert_eq!(&comb[..9000], &t9[..]);
        assert_eq!(&comb[9000..], &held[..]);
        assert!(m.contains("\"train_docs_whose_key_is_in_heldout\":0"));
        assert!(m.contains(&format!("\"sha256\":\"{}\"", sha_hex(&held))));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn the_slice_is_reproducible_whatever_the_input_order() {
        let d = tmp("repro");
        let mut docs: Vec<Doc> = (0..300).map(|i| mk(i, Some(i / 7))).collect();
        write_store(&d.join("a.docs"), &docs);
        docs.reverse();
        write_store(&d.join("b.docs"), &docs);
        build(
            &d.join("oa"),
            &d.join("a.docs"),
            "t",
            &["--max-group-frac", "0"],
        );
        build(
            &d.join("ob"),
            &d.join("b.docs"),
            "t",
            &["--max-group-frac", "0"],
        );
        for f in [
            "train_1000.bin",
            "train_9000.bin",
            "heldout.bin",
            "combined.bin",
            "docs.tsv",
        ] {
            assert_eq!(rd(&d.join("oa"), f), rd(&d.join("ob"), f), "{f}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_repository_is_never_on_both_sides_and_exact_copies_collapse() {
        let d = tmp("repo");
        let mut docs: Vec<Doc> = (0..300).map(|i| mk(i, Some(i / 6))).collect();
        // the same file text in two repositories: one copy survives
        let dup = mk(5, Some(40));
        docs.push(dup);
        write_store(&d.join("s.docs"), &docs);
        let m = build(
            &d.join("o"),
            &d.join("s.docs"),
            "t",
            &["--unit", "repository", "--max-group-frac", "0"],
        );
        assert!(m.contains("\"exact_duplicates_dropped\":1"));
        assert!(m.contains("\"train_docs_whose_group_is_in_heldout\":0"));
        let tsv = String::from_utf8(rd(&d.join("o"), "docs.tsv")).unwrap();
        let mut held_groups: Vec<&str> = Vec::new();
        let mut train_groups: Vec<&str> = Vec::new();
        for l in tsv.lines().skip(1) {
            let c: Vec<&str> = l.split('\t').collect();
            if c[0] == "held" {
                held_groups.push(c[3]);
            } else {
                train_groups.push(c[3]);
            }
        }
        assert!(!held_groups.is_empty() && !train_groups.is_empty());
        assert!(held_groups.iter().all(|g| !train_groups.contains(g)));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn neardup_finds_a_lightly_edited_copy_and_not_unrelated_text() {
        let p = MinHashParams::default();
        let a = text(1, 400);
        let mut edited = a.clone();
        edited.extend_from_slice(b" one more line here\n");
        let train = vec![(0u64, a), (10_000u64, text(2, 400))];
        let held = vec![edited, text(3, 400)];
        let r = neardup(&train, &held, &[5_000, 20_000], &p).json;
        // first rung holds only train unit 0: one candidate with est Jaccard >= 0.8; the unrelated one finds nothing
        assert!(r.contains("\"rung\":5000,\"train_units\":1,\"held_with_band_candidate\":1,\"held_est_jaccard_ge_0.5\":1,\"held_est_jaccard_ge_0.8\":1"), "{r}");
    }

    #[test]
    fn chunking_covers_the_file_exactly_and_ends_on_newlines() {
        let b = text(9, 500);
        let c = chunk_ranges(&b, 100);
        assert_eq!(c.first().unwrap().0, 0);
        assert_eq!(c.last().unwrap().1, b.len());
        for w in c.windows(2) {
            assert_eq!(w[0].1, w[1].0);
            assert_eq!(b[w[0].1 - 1], b'\n');
        }
    }
}
