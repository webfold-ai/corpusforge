//! `corpusforge` as a library — the same scan/redact/extract/corpus mechanics `src/main.rs`'s CLI
//! wraps, callable directly by other Rust code (a benchmark harness, `autofold`'s own witness-prep
//! step, anything that wants "clean text in, governed corpus out" without shelling out to a
//! binary). `main.rs` is now a thin CLI: parse args, call into here, format the output.
//!
//! Functions return data (a [`ScanReport`], the redacted text, the chunk list, adapter rows), not
//! just an exit code — a library caller acts on the *value*, a CLI caller formats it for a
//! terminal. The two external-tool steps (`ontology`, `aibom`) stay side-effecting subprocess
//! calls via [`orchestrate`] — that's the honest shape of "not natively wired yet," not hidden
//! behind this.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pii_core::{merge_spans, Engine};

pub mod audit;
pub mod catalog;
pub mod compiler;
pub mod coreset;
pub mod minhash;
pub mod prefs;
pub mod quality;
pub mod shard;
#[cfg(feature = "slice")]
pub mod slice;
pub mod tokshard;

/// A plain `String` error — no `anyhow`. See `feedback_no_generic_rust_deps` in the assistant's
/// own memory: hashtrinity/hand-rolling covers this class of dependency, so this crate doesn't
/// pull it in. A ~15-line hand-rolled `Result` + a one-method `Context` trait (mirroring anyhow's
/// own `.context()`/`.with_context()` call shape) covers every use site.
pub type Result<T> = std::result::Result<T, String>;

pub trait Context<T> {
    fn context(self, msg: impl Into<String>) -> Result<T>;
    fn with_context(self, f: impl FnOnce() -> String) -> Result<T>;
}

impl<T, E: std::fmt::Display> Context<T> for std::result::Result<T, E> {
    fn context(self, msg: impl Into<String>) -> Result<T> {
        self.map_err(|e| format!("{}: {e}", msg.into()))
    }
    fn with_context(self, f: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|e| format!("{}: {e}", f()))
    }
}

impl<T> Context<T> for Option<T> {
    fn context(self, msg: impl Into<String>) -> Result<T> {
        self.ok_or_else(|| msg.into())
    }
    fn with_context(self, f: impl FnOnce() -> String) -> Result<T> {
        self.ok_or_else(f)
    }
}

/// Recursive directory walk — `WalkDir` was one function's worth of dependency for something
/// `std::fs::read_dir` does directly. Returns every regular file under `root` (symlinks not
/// followed, matching `walkdir`'s default).
pub fn walk_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(ft) if ft.is_dir() => walk_files(&path, out),
            Ok(ft) if ft.is_file() => out.push(path),
            _ => {}
        }
    }
}

/// Build the offline detection engine: regex + checksum + identity denylist + resonance + NER.
///
/// Uses [`Engine::from_env`] so all passes are env-toggled:
/// - `PII_REGEX` (default true)        — deterministic regex + checksum pass
/// - `PII_NER`  (default true)         — GLiNER-PII ONNX model via `gline-rs` (PERSON / ADDRESS / ORGANIZATION / DATE_OF_BIRTH)
/// - `PII_IDENTITY_FILE` / `PII_IDENTITY_TERMS` — operator-supplied identity denylist
/// - `PII_RESONANCE` (default false)   — high-entropy secret pass; opt-in because it over-emits on random tokens
///
/// The NER model is loaded once per process via [`NerEngine::from_env`]; a load failure
/// degrades gracefully to "regex only" without erroring out (the model is large — about
/// 150 MB — and operators opt into it by setting `PII_NER=1`).
///
/// CACHED. [`Engine::from_env`] calls `NerEngine::load` every time it runs, which resolves the
/// GLiNER ONNX weights from the HuggingFace cache and re-materialises the inference session —
/// seconds per call. The adapter calls [`redact`] twice per span (`text` and `label`), so an
/// uncached engine made `adapt` cost ~8 s/span (measured: 20 spans = 2m43s vs 19ms with
/// `PII_NER=0`). `Engine` is `Send + Sync`, so one process-wide instance serves every caller.
///
/// The cache is keyed on nothing — `from_env` reads the environment once, on first use. A caller
/// that mutates `PII_*` mid-process (only the test suite does this) must construct its own
/// [`Engine::from_env`] rather than expect [`offline_engine`] to pick the change up.
#[must_use]
pub fn offline_engine() -> &'static Engine {
    static ENGINE: std::sync::OnceLock<Engine> = std::sync::OnceLock::new();
    ENGINE.get_or_init(Engine::from_env)
}

/// `true` if a path looks worth scanning as text (cheap extension/size gate; binary content is
/// caught later by the UTF-8 read failing).
#[must_use]
pub fn is_textlike(p: &Path) -> bool {
    const SKIP: &[&str] = &[
        "png",
        "jpg",
        "jpeg",
        "gif",
        "webp",
        "pdf",
        "zip",
        "gz",
        "tar",
        "xz",
        "zst",
        "bin",
        "exe",
        "so",
        "dylib",
        "o",
        "a",
        "wasm",
        "mp4",
        "mov",
        "mp3",
        "parquet",
        "onnx",
        "safetensors",
        "woff",
        "woff2",
        "ttf",
        "ico",
    ];
    match p.extension().and_then(|e| e.to_str()) {
        Some(ext) => !SKIP.contains(&ext.to_ascii_lowercase().as_str()),
        None => true,
    }
}

/// One scan finding: which file, byte offset, entity type, detector confidence.
#[derive(Debug, Clone)]
pub struct Finding {
    pub file: PathBuf,
    pub start: usize,
    pub entity_type: String,
    pub score: f32,
}

/// The result of [`scan`] — a value a caller can act on, not just a pass/fail exit code.
#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub files_scanned: usize,
    pub findings: Vec<Finding>,
    pub counts_by_type: BTreeMap<String, usize>,
}

impl ScanReport {
    #[must_use]
    pub fn any_found(&self) -> bool {
        !self.findings.is_empty()
    }
}

/// Find secrets + PII in a file or directory tree (offline, no network). Returns every finding —
/// a caller decides what "found anything" means for their own purposes (a CI gate, a redact
/// trigger, a dashboard count), rather than this function baking in one policy.
pub fn scan(path: &Path, max_bytes: usize) -> Result<ScanReport> {
    let engine = offline_engine();
    let mut report = ScanReport::default();
    let entries: Vec<PathBuf> = if path.is_dir() {
        let mut all = Vec::new();
        walk_files(path, &mut all);
        all.retain(|p| is_textlike(p));
        all
    } else {
        vec![path.to_path_buf()]
    };
    for f in &entries {
        let Ok(meta) = std::fs::metadata(f) else {
            continue;
        };
        if meta.len() as usize > max_bytes {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        }; // non-UTF-8 => skip (binary)
        report.files_scanned += 1;
        let resp = engine.redact(&text); // detection only; redacted_text unused here
        for fnd in &resp.findings {
            *report
                .counts_by_type
                .entry(fnd.entity_type.clone())
                .or_default() += 1;
            report.findings.push(Finding {
                file: f.clone(),
                start: fnd.start,
                entity_type: fnd.entity_type.clone(),
                score: fnd.score,
            });
        }
    }
    Ok(report)
}

/// The result of [`redact`]: the redacted text plus how many spans were replaced.
pub struct RedactResult {
    pub redacted_text: String,
    pub spans_replaced: usize,
}

/// Redact a text: every detected span → `[ENTITY_TYPE]`.
#[must_use]
pub fn redact(text: &str) -> RedactResult {
    let resp = offline_engine().redact(text);
    let merged = merge_spans(
        resp.findings
            .iter()
            .map(|f| pii_core::Span::owned(f.entity_type.clone(), f.start, f.end, f.score))
            .collect(),
        text.len(),
    );
    RedactResult {
        redacted_text: resp.redacted_text,
        spans_replaced: merged.len(),
    }
}

/// Orchestrate an external tool; clear error if it isn't found. The honest, side-effecting escape
/// hatch for the steps not yet natively wired (`ontology`, `aibom`, non-PDF `extract`).
pub fn orchestrate(what: &str, program: &str, args: &[String]) -> Result<()> {
    eprintln!("corpusforge {what}: exec {program} {}", args.join(" "));
    let status = std::process::Command::new(program)
        .args(args)
        .status()
        .with_context(|| {
            format!("{what}: failed to run `{program}` — is it installed / on PATH?")
        })?;
    if !status.success() {
        return Err(format!("{what}: `{program}` exited with {status}"));
    }
    Ok(())
}

/// PDF → markdown, natively via `superdocuments::pdf::extract_markdown` (the Ptyktos conversion
/// substrate; replaces the dead `pdffold` dep). Pure: bytes in, markdown string out, no
/// subprocess. This calls superdocuments directly because `webfold::document::convert_bytes`
/// (webfold 8b164d6) covers the Office/ODF/EPUB/RTF/CSV formats only and answers `pdf` with
/// "unsupported document extension".
pub fn extract_pdf(bytes: &[u8]) -> Result<String> {
    superdocuments::pdf::extract_markdown(bytes)
        .with_context(|| format!("superdocuments pdf convert ({} bytes)", bytes.len()))
}

/// Generic document → markdown via the Ptyktos superdocuments substrate. `extension` is
/// the file extension without the leading dot (`pdf`, `docx`, `xlsx`, `xlsb`, `pptx`, `odt`,
/// `ods`, `odp`, `epub`, `rtf`, `csv`, `html`). Empty pages + malformed formats fall back to
/// Poppler + Tesseract OCR (`extract_file_with_ocr`) inside `convert_bytes` when the
/// in-process parser returns empty.
pub fn extract_bytes(extension: &str, bytes: &[u8]) -> Result<String> {
    if extension.eq_ignore_ascii_case("pdf") {
        return extract_pdf(bytes);
    }
    webfold::document::convert_bytes(extension, bytes).with_context(|| {
        format!(
            "superdocuments convert ({extension}, {} bytes)",
            bytes.len()
        )
    })
}

/// Extract → text: native for PDF / Office / HTML via [`webfold::document::convert_bytes`]
/// (which delegates to `superdocuments::pdf`, `super.docx`, `super.xlsx`, etc.). Shells out
/// to `extract4llm` only as a fallback for formats not in the superdocuments registry
/// (HF datasets, AU-open-data, etc.) — a real, honestly-named gap, not hidden behind this
/// refactor. CLI-shaped (reads `args[0]` / writes `args[1]`) — library callers with bytes in
/// hand should use [`extract_bytes`] directly.
pub fn extract(args: &[String]) -> Result<()> {
    let source = args.first().context("extract needs a source path/URL")?;
    let out = args.get(1);
    let path = std::path::Path::new(source);
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if matches!(
        extension.to_ascii_lowercase().as_str(),
        "pdf"
            | "docx"
            | "docm"
            | "pptx"
            | "xlsx"
            | "xlsb"
            | "xls"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
            | "rtf"
            | "csv"
            | "html"
    ) {
        let bytes = std::fs::read(source).with_context(|| format!("read {source}"))?;
        let md = extract_bytes(extension, &bytes).with_context(|| source.clone())?;
        match out {
            Some(p) => std::fs::write(p, &md).with_context(|| format!("write {p}"))?,
            None => print!("{md}"),
        }
        eprintln!(
            "corpusforge extract: {source} -> {} bytes markdown (native, superdocuments/{} via webfold)",
            md.len(),
            extension,
        );
        Ok(())
    } else {
        orchestrate("extract", "extract4llm", args)
    }
}

/// Farthest-point (max-min diversity) coreset selection over `guardfold`'s Jaccard sketch: start
/// from the first chunk, repeatedly add whichever remaining chunk maximizes its MINIMUM distance
/// to everything already selected — a classic, honest coreset algorithm, not a fabricated ML step.
/// The minimum distance of every candidate is maintained incrementally ([`coreset::farthest_point`]), so the cost
/// is `O(keep * n)` sketch distances, not `O(keep^2 * n)`; the selected list is identical to the old recomputing
/// loop (a test keeps that loop as an oracle). Still a limit on huge corpora: all sketches are held in memory and
/// the pass is linear in `keep * n`. Returns the SELECTED INDICES into `chunks`.
#[must_use]
pub fn coreset_select(chunks: &[String], keep: usize) -> Vec<usize> {
    if chunks.len() <= keep || keep == 0 {
        return (0..chunks.len()).collect();
    }
    let sketches: Vec<guardfold::guard::Sketch> = chunks
        .iter()
        .map(|c| guardfold::guard::Sketch::of(c))
        .collect();
    coreset::farthest_point(chunks.len(), keep, |i, j| {
        guardfold::guard::jaccard_distance(&sketches[i], &sketches[j])
    })
}

/// The previous implementation (recomputes every candidate's minimum over all selected items each round), kept as
/// the oracle for the equivalence test.
#[cfg(test)]
fn coreset_select_oracle(chunks: &[String], keep: usize) -> Vec<usize> {
    if chunks.len() <= keep || keep == 0 {
        return (0..chunks.len()).collect();
    }
    let sketches: Vec<guardfold::guard::Sketch> = chunks
        .iter()
        .map(|c| guardfold::guard::Sketch::of(c))
        .collect();
    let mut selected = vec![0usize];
    let mut in_selected = vec![false; chunks.len()];
    in_selected[0] = true;
    while selected.len() < keep {
        let mut best_idx = None;
        let mut best_dist = -1.0f64;
        for i in 0..chunks.len() {
            if in_selected[i] {
                continue;
            }
            let min_dist = selected
                .iter()
                .map(|&j| guardfold::guard::jaccard_distance(&sketches[i], &sketches[j]))
                .fold(f64::INFINITY, f64::min);
            if min_dist > best_dist {
                best_dist = min_dist;
                best_idx = Some(i);
            }
        }
        let Some(idx) = best_idx else { break };
        in_selected[idx] = true;
        selected.push(idx);
    }
    selected
}

/// The dedup ledger for one corpus: presence + first-seen order.
///
/// `apeiron::map::hashtrinity::FreqMap` IS the count face (`HashTrinityCore.lean` `count_two`: inserting `1`
/// twice at a key counts to `2`; `merge_BU = (· + ·)`). Membership is therefore `count > 0`,
/// not "search the list" — one group-probe control word, O(1), regardless of how many chunks
/// have been folded in before. `Vec::contains` on the kept texts was O(n) per chunk, so the
/// dedup pass was O(n²) and re-touched every prior chunk on every arrival — exactly the
/// re-scan `streaming_law` (`Collapse.lean`: "the update reads ONLY the flaw; the rest,
/// certified once, is never re-touched") exists to license away.
///
/// `Vec<String>` is kept alongside because `FreqMap` is the NB face: it stores only the fold,
/// never the key (`freq.rs`: "FreqMap carries frequencies, not keys"). The Vec is the ordered
/// materialization callers need for coreset selection and the output report; the FreqMap is
/// the O(1) membership test. Order is preserved because `streaming_order_free` gives
/// order-freedom of the KEY, not of the materialized row order the report returns.
pub struct DedupLedger {
    seen: apeiron::map::hashtrinity::FreqMap<String, i64>,
    ordered: Vec<String>,
}

impl DedupLedger {
    /// `cap` is a sizing hint (chunk-count estimate); growth is handled internally.
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            seen: apeiron::map::hashtrinity::FreqMap::with_capacity(cap.max(16)),
            ordered: Vec::with_capacity(cap.min(1 << 20)),
        }
    }

    /// Fold one chunk in. Returns `true` if it was new (and is now kept).
    ///
    /// This is `foldKey c (rest ++ flaw) = foldKey c rest + foldKey c flaw` — the step reads
    /// only `flaw`; `rest` is a certified running state.
    pub fn fold(&mut self, chunk: &str) -> bool {
        self.seen.add(&chunk.to_string(), 1);
        let is_new = matches!(self.seen.get(&chunk.to_string()), Some(&n) if n == 1);
        if is_new {
            self.ordered.push(chunk.to_string());
        }
        is_new
    }

    /// How many times `chunk` has been folded in (1 if kept once).
    #[must_use]
    pub fn count(&self, chunk: &str) -> i64 {
        self.seen.get(&chunk.to_string()).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.ordered.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }

    #[must_use]
    pub fn ordered(&self) -> &[String] {
        &self.ordered
    }

    /// Consume the ledger, yielding the kept chunks in first-seen order. Moves the strings out
    /// instead of cloning them — the ledger is the only owner, and the caller usually wants to
    /// take most of them anyway.
    #[must_use]
    pub fn into_ordered(self) -> Vec<String> {
        self.ordered
    }
}

/// The result of [`build_corpus`]: every stage's count, plus the final chunk texts — a caller
/// (a training pipeline, `autofold`'s own witness prep) consumes `.kept` directly.
pub struct CorpusReport {
    pub total_chunks: usize,
    /// Owned first occurrences after exact dedup.
    pub unique_chunks: usize,
    pub kept: Vec<String>,
    /// What this task saw: chunks offered, owned by its partition, and first occurrences.
    pub stats: shard::DedupStats,
    /// Unique chunks dropped as near-duplicates (0 unless near-dup was requested).
    pub near_dup_removed: usize,
    /// Chunks rejected by the quality filters.
    pub quality_rejected: usize,
    /// `("filter:reason", count)` for every reject reason seen, in first-seen order.
    pub quality_reasons: Vec<(String, usize)>,
}

/// How near-duplicate removal is done.
#[derive(Clone, Debug, Default)]
pub enum NearDup {
    /// Exact dedup only.
    #[default]
    Off,
    /// MinHash-cluster the exact-dedup survivors in this process and keep each cluster's lowest-index chunk.
    /// Needs a single task (`ShardPlan::SINGLE`): near-duplicates do not share a content hash, so they do not meet on
    /// one rank. For ranks use the two-stage form ([`minhash::write_band_keys`], [`minhash::reduce_band_keys`]).
    Local(minhash::MinHashParams),
    /// Drop the chunks whose index (position in [`chunk_texts`]) is in this list, as written by
    /// [`minhash::reduce_band_keys`].
    RemoveList(Vec<usize>),
}

/// Everything [`build_corpus_opts`] can do.
#[derive(Clone, Debug)]
pub struct CorpusOptions {
    /// Fraction of the surviving chunks to keep by coreset (`0.0` or `>= 1.0`: keep all).
    pub target: f64,
    pub chunk_bytes: usize,
    pub plan: shard::ShardPlan,
    pub near_dup: NearDup,
    pub quality: quality::QualitySet,
}

impl Default for CorpusOptions {
    fn default() -> Self {
        Self {
            target: 0.0,
            chunk_bytes: 1000,
            plan: shard::ShardPlan::SINGLE,
            near_dup: NearDup::Off,
            quality: quality::QualitySet::default(),
        }
    }
}

/// [`build_corpus_sharded`] for a single task (the whole corpus).
#[must_use]
pub fn build_corpus(text: &str, target: f64, chunk_bytes: usize) -> CorpusReport {
    build_corpus_sharded(text, target, chunk_bytes, shard::ShardPlan::SINGLE)
}

/// The chunks of `text` as the corpus stages see them: `webfold::chunk_markdown` pieces, trimmed, empty ones dropped.
/// A chunk's index here is its global index for removal lists, identical on every rank.
#[must_use]
pub fn chunk_texts(text: &str, chunk_bytes: usize) -> Vec<String> {
    let seed = webfold::chunk_markdown(text, chunk_bytes);
    let mut pieces: Vec<String> = Vec::new();
    let mut i = 0;
    while let Some(chunk) = seed.chunk(i) {
        let t = chunk.as_str(text).trim();
        if !t.is_empty() {
            pieces.push(t.to_string());
        }
        i += 1;
    }
    pieces
}

/// The streaming half of exact dedup, split out so a caller holding a chunk iterator
/// (a file read in pieces, a shard, a corpus assembled from many sources) gets the same
/// O(1)-per-chunk dedup ([`DedupLedger`]) without materializing the source document first.
/// Single task, no near-dup, no quality filters (use [`build_corpus_opts`] for those).
///
/// `len` is the chunk-count hint used only for ledger sizing; `chunks` yields them in order.
#[must_use]
pub fn build_corpus_from<F>(len: usize, target: f64, chunks: F) -> CorpusReport
where
    F: Fn(usize) -> Option<String>,
{
    let mut ledger = DedupLedger::with_capacity(len);
    let mut total_chunks = 0usize;
    let mut nonempty = 0usize;
    let mut i = 0usize;
    while let Some(c) = chunks(i) {
        total_chunks += 1;
        let c = c.trim().to_string();
        if !c.is_empty() {
            nonempty += 1;
            ledger.fold(&c);
        }
        i += 1;
    }
    let mut unique = ledger.into_ordered();
    let unique_len = unique.len();

    let final_idx = if target <= 0.0 || target >= 1.0 {
        (0..unique_len).collect()
    } else {
        let keep = ((unique_len as f64) * target).ceil() as usize;
        coreset_select(&unique, keep.max(1))
    };

    CorpusReport {
        total_chunks,
        unique_chunks: unique_len,
        stats: shard::DedupStats {
            offered: nonempty,
            owned: nonempty,
            unique: unique_len,
        },
        near_dup_removed: 0,
        quality_rejected: 0,
        quality_reasons: Vec::new(),
        // move each kept chunk out instead of cloning the corpus twice on the way to the report.
        kept: final_idx
            .into_iter()
            .map(|i| std::mem::take(&mut unique[i]))
            .collect(),
    }
}

/// Chunk (via `webfold::chunk_markdown`) → hash-set dedup ([`shard`]) → farthest-point coreset (via `guardfold`'s
/// Jaccard sketch). `plan` selects the chunks this task owns by content key, so duplicates always land on the same
/// task and per-task dedup is globally exact; `ShardPlan::SINGLE` keeps everything. Pure: takes text, returns the
/// chunk list, no file I/O. `target` is the fraction of this task's UNIQUE chunks to keep after dedup (`0.0` or
/// `>=1.0` = dedup only). `total_chunks` counts every chunk the chunker produced, owned or not.
#[must_use]
pub fn build_corpus_sharded(
    text: &str,
    target: f64,
    chunk_bytes: usize,
    plan: shard::ShardPlan,
) -> CorpusReport {
    let opts = CorpusOptions {
        target,
        chunk_bytes,
        plan,
        ..CorpusOptions::default()
    };
    // Off needs no validation, so this cannot fail.
    build_corpus_opts(text, &opts).unwrap_or_else(|e| unreachable!("{e}"))
}

/// The whole corpus pipeline, in this order: chunk → exact dedup (owned chunks) → near-dup removal → quality
/// filters → coreset. Dedup runs before quality so that the single-process and sharded near-dup forms see the same
/// indices and keep the same chunks; a quality-rejected cluster representative is therefore not replaced by a later
/// member of its cluster.
pub fn build_corpus_opts(
    text: &str,
    opts: &CorpusOptions,
) -> std::result::Result<CorpusReport, String> {
    let pieces = chunk_texts(text, opts.chunk_bytes);
    // total_chunks historically counts every chunker piece, including empty ones
    let total_chunks = {
        let seed = webfold::chunk_markdown(text, opts.chunk_bytes);
        let mut n = 0;
        while seed.chunk(n).is_some() {
            n += 1;
        }
        n
    };
    let remove: Option<Vec<bool>> = match &opts.near_dup {
        NearDup::RemoveList(list) => {
            let mut flags = vec![false; pieces.len()];
            for &i in list {
                *flags.get_mut(i).ok_or_else(|| {
                    format!(
                        "removal list names chunk {i} but this input has {} chunks (different input or --chunk-bytes?)",
                        pieces.len()
                    )
                })? = true;
            }
            Some(flags)
        }
        NearDup::Local(_) if !opts.plan.is_single() => {
            return Err("--near-dup with --world-size > 1 needs the two-stage form: run `neardup-keys` on every rank, `neardup-reduce` once, then `corpus --remove-list`".into());
        }
        _ => None,
    };

    // exact dedup over the chunks this task owns; remember each survivor's global index
    let mut seen = shard::Seen::new();
    let mut stats = shard::DedupStats::default();
    let mut unique: Vec<(usize, &str)> = Vec::new();
    for (gi, c) in pieces.iter().enumerate() {
        stats.offered += 1;
        let key = shard::content_key(c);
        if !opts.plan.owns(key) {
            continue;
        }
        stats.owned += 1;
        if seen.first_time(key) {
            stats.unique += 1;
            unique.push((gi, c.as_str()));
        }
    }
    let unique_chunks = unique.len();

    // near-duplicate removal
    let mut after_nd: Vec<&str> = Vec::new();
    match (&opts.near_dup, remove) {
        (NearDup::Local(p), _) => {
            let texts: Vec<&str> = unique.iter().map(|&(_, t)| t).collect();
            let reps = minhash::cluster(&texts, p);
            for (k, rep) in reps.into_iter().enumerate() {
                if rep == k {
                    after_nd.push(texts[k]);
                }
            }
        }
        (NearDup::RemoveList(_), Some(flags)) => {
            for &(gi, t) in &unique {
                if !flags[gi] {
                    after_nd.push(t);
                }
            }
        }
        _ => after_nd.extend(unique.iter().map(|&(_, t)| t)),
    }
    let near_dup_removed = unique_chunks - after_nd.len();

    // quality filters
    let mut survivors: Vec<String> = Vec::new();
    let mut quality_reasons: Vec<(String, usize)> = Vec::new();
    let mut quality_rejected = 0;
    for t in after_nd {
        if opts.quality.is_empty() {
            survivors.push(t.to_string());
            continue;
        }
        match opts.quality.apply(t) {
            Ok(kept) => survivors.push(kept),
            Err((f, r)) => {
                quality_rejected += 1;
                let key = format!("{f}:{r}");
                match quality_reasons.iter_mut().find(|(k, _)| *k == key) {
                    Some(e) => e.1 += 1,
                    None => quality_reasons.push((key, 1)),
                }
            }
        }
    }

    let final_idx: Vec<usize> = if opts.target <= 0.0 || opts.target >= 1.0 {
        (0..survivors.len()).collect()
    } else {
        let keep = ((survivors.len() as f64) * opts.target).ceil() as usize;
        coreset_select(&survivors, keep.max(1))
    };

    Ok(CorpusReport {
        total_chunks,
        unique_chunks,
        stats,
        near_dup_removed,
        quality_rejected,
        quality_reasons,
        kept: final_idx
            .into_iter()
            .map(|i| survivors[i].clone())
            .collect(),
    })
}

/// Adapter settings for Auto-style trace JSONL → modelfold-style witness rows.
#[derive(Clone, Debug)]
pub struct TraceAdapterConfig {
    /// Span kind to select, e.g. `tool_call`, `model_call`, or `branch`.
    pub kind: String,
    /// Span name to select inside that kind, e.g. `route`.
    pub name: String,
    /// Optional top-level field to read from the span input object. If omitted, the whole input
    /// value becomes the witness text.
    pub input_field: Option<String>,
    /// Fraction of non-divergent rows to keep after exact grouping. `0.0` or `>=1.0` keeps all.
    pub coreset_target: f64,
}

/// One training row: the exact shape `modelfold::auto::Witness` needs (`text`, `class`) plus
/// provenance and the human-readable label that produced the class id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrainingRow {
    pub text: String,
    pub class: usize,
    pub label: String,
    pub kind: String,
    pub name: String,
    pub trace_id: String,
}

/// Result of adapting one or more trace files.
#[derive(Clone, Debug, Default)]
pub struct TraceAdapterReport {
    pub traces_seen: usize,
    pub spans_seen: usize,
    pub selected_spans: usize,
    pub skipped_errors: usize,
    pub skipped_missing_input: usize,
    pub skipped_missing_output: usize,
    pub divergent_inputs: usize,
    pub class_labels: Vec<String>,
    pub rows: Vec<TrainingRow>,
}

#[derive(Clone, Debug)]
struct Observation {
    text: String,
    label: String,
    trace_id: String,
}

/// Adapt a single Auto JSONL trace string into governed training rows. This is intentionally
/// schema-narrow: it reads only the stable top-level wire fields from `auto-trace` v0 (`t`,
/// `trace_id`, `kind`, `name`, `input`, `output`, `error`) and treats unknown extra fields as
/// irrelevant, so it can ingest traces without depending on Auto's full serde model.
pub fn adapt_auto_trace_jsonl(
    content: &str,
    cfg: &TraceAdapterConfig,
) -> Result<TraceAdapterReport> {
    let mut report = TraceAdapterReport::default();
    let mut observations = Vec::new();
    collect_auto_trace_observations(content, cfg, &mut report, &mut observations)?;
    finish_trace_adapter_report(cfg, report, observations)
}

/// Adapt every textlike file under `path` (or the file itself) as Auto JSONL trace input.
pub fn adapt_auto_trace_path(
    path: &Path,
    cfg: &TraceAdapterConfig,
    max_bytes: usize,
) -> Result<TraceAdapterReport> {
    let mut entries = if path.is_dir() {
        let mut all = Vec::new();
        walk_files(path, &mut all);
        all.retain(|p| is_textlike(p));
        all
    } else {
        vec![path.to_path_buf()]
    };
    entries.sort();

    let mut report = TraceAdapterReport::default();
    let mut observations = Vec::new();
    for entry in entries {
        let Ok(meta) = std::fs::metadata(&entry) else {
            continue;
        };
        if meta.len() as usize > max_bytes {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&entry) else {
            continue;
        };
        collect_auto_trace_observations(&content, cfg, &mut report, &mut observations)
            .with_context(|| format!("adapt {}", entry.display()))?;
    }
    finish_trace_adapter_report(cfg, report, observations)
}

fn collect_auto_trace_observations(
    content: &str,
    cfg: &TraceAdapterConfig,
    report: &mut TraceAdapterReport,
    observations: &mut Vec<Observation>,
) -> Result<()> {
    let mut current_trace_id = String::new();
    for (idx, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let fields = top_level_json_fields(line).with_context(|| format!("line {}", idx + 1))?;
        let Some(tag_raw) = fields.get("t") else {
            continue;
        };
        let tag = json_value_text(tag_raw)?;
        match tag.as_str() {
            "trace" => {
                report.traces_seen += 1;
                current_trace_id = fields
                    .get("trace_id")
                    .map(|v| json_value_text(v))
                    .transpose()?
                    .unwrap_or_default();
            }
            "span" => {
                report.spans_seen += 1;
                let kind = fields
                    .get("kind")
                    .map(|v| json_value_text(v))
                    .transpose()?
                    .unwrap_or_default();
                let name = fields
                    .get("name")
                    .map(|v| json_value_text(v))
                    .transpose()?
                    .unwrap_or_default();
                if kind != cfg.kind || name != cfg.name {
                    continue;
                }
                report.selected_spans += 1;
                if fields.get("error").is_some_and(|v| !json_is_null(v)) {
                    report.skipped_errors += 1;
                    continue;
                }
                let Some(input_raw) = fields.get("input") else {
                    report.skipped_missing_input += 1;
                    continue;
                };
                let Some(output_raw) = fields.get("output") else {
                    report.skipped_missing_output += 1;
                    continue;
                };
                if json_is_null(output_raw) {
                    report.skipped_missing_output += 1;
                    continue;
                }
                let text_raw = match &cfg.input_field {
                    Some(field) => match json_object_field(input_raw, field)? {
                        Some(v) => v,
                        None => {
                            report.skipped_missing_input += 1;
                            continue;
                        }
                    },
                    None => input_raw.clone(),
                };
                let text = redact(&json_value_text(&text_raw)?).redacted_text;
                let label = redact(&json_value_text(output_raw)?).redacted_text;
                observations.push(Observation {
                    text,
                    label,
                    trace_id: current_trace_id.clone(),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

fn finish_trace_adapter_report(
    cfg: &TraceAdapterConfig,
    mut report: TraceAdapterReport,
    observations: Vec<Observation>,
) -> Result<TraceAdapterReport> {
    let mut by_text: BTreeMap<String, Vec<Observation>> = BTreeMap::new();
    for obs in observations {
        by_text.entry(obs.text.clone()).or_default().push(obs);
    }

    for (text, obs) in by_text {
        let mut labels: Vec<&str> = Vec::new();
        for o in &obs {
            if !labels.contains(&o.label.as_str()) {
                labels.push(&o.label);
            }
        }
        if labels.len() != 1 {
            report.divergent_inputs += 1;
            continue;
        }
        let label = obs[0].label.clone();
        let class = match report.class_labels.iter().position(|l| l == &label) {
            Some(idx) => idx,
            None => {
                report.class_labels.push(label.clone());
                report.class_labels.len() - 1
            }
        };
        report.rows.push(TrainingRow {
            text,
            class,
            label,
            kind: cfg.kind.clone(),
            name: cfg.name.clone(),
            trace_id: obs[0].trace_id.clone(),
        });
    }

    if cfg.coreset_target > 0.0 && cfg.coreset_target < 1.0 && report.rows.len() > 1 {
        let texts: Vec<String> = report.rows.iter().map(|r| r.text.clone()).collect();
        let keep = ((texts.len() as f64) * cfg.coreset_target).ceil() as usize;
        let selected = coreset_select(&texts, keep.max(1));
        report.rows = selected
            .into_iter()
            .map(|idx| report.rows[idx].clone())
            .collect();
    }

    Ok(report)
}

/// Serialize adapter rows as JSONL. The row is deliberately plain: downstream code can read
/// `text` and `class` directly as a `modelfold::auto::Witness`, while retaining provenance.
#[must_use]
pub fn training_rows_jsonl(rows: &[TrainingRow]) -> String {
    let mut out = String::new();
    for row in rows {
        out.push_str("{\"text\":\"");
        out.push_str(&json_escape(&row.text));
        out.push_str("\",\"class\":");
        out.push_str(&row.class.to_string());
        out.push_str(",\"label\":\"");
        out.push_str(&json_escape(&row.label));
        out.push_str("\",\"kind\":\"");
        out.push_str(&json_escape(&row.kind));
        out.push_str("\",\"name\":\"");
        out.push_str(&json_escape(&row.name));
        out.push_str("\",\"trace_id\":\"");
        out.push_str(&json_escape(&row.trace_id));
        out.push_str("\"}\n");
    }
    out
}

fn top_level_json_fields(s: &str) -> Result<BTreeMap<String, String>> {
    let bytes = s.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return Err("expected JSON object".into());
    }
    i += 1;
    let mut fields = BTreeMap::new();
    loop {
        i = skip_ws(bytes, i);
        match bytes.get(i) {
            Some(b'}') => return Ok(fields),
            Some(b'"') => {}
            Some(_) => return Err("expected JSON object key".into()),
            None => return Err("unterminated JSON object".into()),
        }
        let (key, next) = parse_json_string(s, i)?;
        i = skip_ws(bytes, next);
        if bytes.get(i) != Some(&b':') {
            return Err(format!("expected ':' after key {key:?}"));
        }
        i = skip_ws(bytes, i + 1);
        let value_start = i;
        i = skip_json_value(bytes, i)?;
        fields.insert(key, s[value_start..i].trim().to_string());
        i = skip_ws(bytes, i);
        match bytes.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => return Ok(fields),
            Some(_) => return Err("expected ',' or '}' after JSON value".into()),
            None => return Err("unterminated JSON object".into()),
        }
    }
}

fn json_object_field(raw: &str, key: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return Ok(None);
    }
    Ok(top_level_json_fields(trimmed)?.remove(key))
}

fn json_value_text(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') {
        parse_json_string(trimmed, 0).map(|(s, _)| s)
    } else {
        Ok(trimmed.to_string())
    }
}

fn json_is_null(raw: &str) -> bool {
    raw.trim() == "null"
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while matches!(bytes.get(i), Some(b' ' | b'\n' | b'\r' | b'\t')) {
        i += 1;
    }
    i
}

fn skip_json_value(bytes: &[u8], i: usize) -> Result<usize> {
    match bytes.get(i) {
        Some(b'"') => skip_json_string(bytes, i),
        Some(b'{') => skip_json_compound(bytes, i, b'{', b'}'),
        Some(b'[') => skip_json_compound(bytes, i, b'[', b']'),
        Some(_) => {
            let mut end = i;
            while !matches!(bytes.get(end), None | Some(b',' | b'}' | b']')) {
                end += 1;
            }
            Ok(end)
        }
        None => Err("expected JSON value".into()),
    }
}

fn skip_json_string(bytes: &[u8], mut i: usize) -> Result<usize> {
    if bytes.get(i) != Some(&b'"') {
        return Err("expected JSON string".into());
    }
    i += 1;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\\' => i += 2,
            b'"' => return Ok(i + 1),
            _ => i += 1,
        }
    }
    Err("unterminated JSON string".into())
}

fn skip_json_compound(bytes: &[u8], mut i: usize, open: u8, close: u8) -> Result<usize> {
    if bytes.get(i) != Some(&open) {
        return Err("expected JSON compound".into());
    }
    let mut depth = 0usize;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'"' => i = skip_json_string(bytes, i)?,
            b if b == open => {
                depth += 1;
                i += 1;
            }
            b if b == close => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => i += 1,
        }
    }
    Err("unterminated JSON compound".into())
}

fn parse_json_string(s: &str, start: usize) -> Result<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return Err("expected JSON string".into());
    }
    let mut out = String::new();
    let mut i = start + 1;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'"' => return Ok((out, i + 1)),
            b'\\' => {
                i += 1;
                let Some(&esc) = bytes.get(i) else {
                    return Err("unterminated JSON escape".into());
                };
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex_start = i + 1;
                        let hex_end = hex_start + 4;
                        if hex_end > bytes.len() {
                            return Err("short JSON unicode escape".into());
                        }
                        let code = u16::from_str_radix(&s[hex_start..hex_end], 16)
                            .map_err(|e| format!("bad JSON unicode escape: {e}"))?;
                        if let Some(ch) = char::from_u32(u32::from(code)) {
                            out.push(ch);
                        }
                        i = hex_end - 1;
                    }
                    _ => return Err(format!("bad JSON escape: {}", esc as char)),
                }
                i += 1;
            }
            _ => {
                let ch = s[i..].chars().next().expect("valid char at byte index");
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    Err("unterminated JSON string".into())
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_ledger_is_a_count_face_and_streams() {
        // The count face: fold the same chunk N times, it is NEW exactly once and counts to N.
        // (HashTrinityCore.lean `count_two` — insertWith merge_BU counts; `streaming_exact` —
        // each fold reads only the new flaw, the rest is a certified running state.)
        let mut led = DedupLedger::with_capacity(4);
        assert!(led.fold("alpha"));
        assert!(!led.fold("alpha"));
        assert!(!led.fold("alpha"));
        assert_eq!(led.count("alpha"), 3);
        assert!(led.fold("beta"));
        assert_eq!(led.len(), 2);
        assert_eq!(
            led.ordered(),
            ["alpha", "beta"],
            "first-seen order preserved"
        );
        assert_eq!(led.count("never-seen"), 0);
    }

    #[test]
    fn build_corpus_matches_linear_dedup_semantics() {
        // Same texts, mixed repeats and whitespace, must yield exactly the distinct set in
        // first-seen order — the property the O(n^2) Vec::contains happened to give.
        let text = "Alpha one.\n\nAlpha one.\n\nBeta two.\n\n   \n\nGamma three.\n\nBeta two.\n\n";
        let report = build_corpus(text, 0.0, 12);
        let kept = &report.kept;
        assert!(kept.iter().any(|c| c.contains("Alpha one.")));
        assert!(kept.iter().any(|c| c.contains("Beta two.")));
        assert!(kept.iter().any(|c| c.contains("Gamma three.")));
        // one row per DISTINCT chunk, never more
        assert!(report.unique_chunks <= report.total_chunks);
        let first_of = |s: &str| kept.iter().position(|c| c.contains(s)).unwrap();
        assert!(
            first_of("Alpha one.") < first_of("Beta two."),
            "order = first seen"
        );
        assert!(first_of("Beta two.") < first_of("Gamma three."));
        // no whitespace-only rows survive
        assert!(kept.iter().all(|c| !c.trim().is_empty()));
    }

    #[test]
    fn build_corpus_scales_linearly_not_quadratically() {
        // The regression guard for the streaming law: all-distinct chunks is the worst case for
        // a membership search. A linear fold must stay ~linear; O(n^2) blows up. Generous
        // ceiling so this is a smoke test, not a flaky microbenchmark.
        let text: String = (0..6_000)
            .map(|i| format!("distinct chunk number {i} carrying unique payload words. "))
            .collect();
        let t = std::time::Instant::now();
        let report = build_corpus(&text, 0.0, 64);
        let elapsed = t.elapsed();
        assert!(
            report.unique_chunks > 1_000,
            "expected many distinct chunks"
        );
        // 6000 all-distinct chunks under Vec::contains took seconds; the fold does it in ms.
        assert!(
            elapsed.as_millis() < 1_500,
            "dedup took {elapsed:?} for {} chunks — did it regress to a membership search?",
            report.total_chunks
        );
    }

    #[test]
    fn build_corpus_dedups_exact_repeats() {
        let text = "Alpha sentence one.\nAlpha sentence one.\nBeta sentence two.\n";
        let report = build_corpus(text, 0.0, 15);
        assert!(report.unique_chunks <= report.total_chunks);
        assert!(!report.kept.is_empty());
    }

    #[test]
    fn build_corpus_coreset_respects_target_fraction() {
        let text = (0..20)
            .map(|i| format!("This is distinct sentence number {i} in the corpus body text."))
            .collect::<Vec<_>>()
            .join(" ");
        let report = build_corpus(&text, 0.3, 60);
        assert!(report.kept.len() <= report.unique_chunks);
        if report.unique_chunks > 3 {
            assert!(
                report.kept.len() < report.unique_chunks,
                "target 0.3 should actually shrink a multi-chunk corpus"
            );
        }
    }

    #[test]
    fn scan_reports_no_findings_on_clean_text() {
        let dir = std::env::temp_dir().join(format!("corpusforge_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clean.txt");
        std::fs::write(&file, "Nothing sensitive here, just ordinary text.").unwrap();
        let report = scan(&file, 8 * 1024 * 1024).unwrap();
        assert_eq!(report.files_scanned, 1);
        assert!(!report.any_found());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn adapts_auto_trace_spans_to_training_rows() {
        let trace = r#"{"v":0,"t":"trace","trace_id":"00000000000000000000000000000001","task":"router","started_at_ms":1,"sdk":"test"}
{"v":0,"t":"span","trace_id":"00000000000000000000000000000001","span_id":1,"seq":1,"kind":"tool_call","name":"route","input":{"prompt":"refund my invoice"},"output":"billing","error":null,"started_at_ms":1,"duration_ms":2}
{"v":0,"t":"span","trace_id":"00000000000000000000000000000001","span_id":2,"seq":2,"kind":"tool_call","name":"route","input":{"prompt":"save crashes"},"output":"bug","error":null,"started_at_ms":1,"duration_ms":2}
"#;
        let cfg = TraceAdapterConfig {
            kind: "tool_call".into(),
            name: "route".into(),
            input_field: Some("prompt".into()),
            coreset_target: 0.0,
        };
        let report = adapt_auto_trace_jsonl(trace, &cfg).unwrap();
        assert_eq!(report.traces_seen, 1);
        assert_eq!(report.selected_spans, 2);
        assert_eq!(
            report.class_labels,
            vec!["billing".to_string(), "bug".to_string()]
        );
        assert_eq!(report.rows.len(), 2);
        assert!(report
            .rows
            .iter()
            .any(|r| r.text == "refund my invoice" && r.class == 0));
        assert!(training_rows_jsonl(&report.rows)
            .contains("\"trace_id\":\"00000000000000000000000000000001\""));
    }

    #[test]
    fn adapter_drops_divergent_inputs() {
        let trace = r#"{"v":0,"t":"trace","trace_id":"00000000000000000000000000000002","task":"router","started_at_ms":1,"sdk":"test"}
{"v":0,"t":"span","trace_id":"00000000000000000000000000000002","span_id":1,"seq":1,"kind":"tool_call","name":"route","input":"same text","output":"billing","error":null,"started_at_ms":1,"duration_ms":2}
{"v":0,"t":"span","trace_id":"00000000000000000000000000000002","span_id":2,"seq":2,"kind":"tool_call","name":"route","input":"same text","output":"bug","error":null,"started_at_ms":1,"duration_ms":2}
"#;
        let cfg = TraceAdapterConfig {
            kind: "tool_call".into(),
            name: "route".into(),
            input_field: None,
            coreset_target: 0.0,
        };
        let report = adapt_auto_trace_jsonl(trace, &cfg).unwrap();
        assert_eq!(report.divergent_inputs, 1);
        assert!(report.rows.is_empty());
    }

    fn lcg_text(seed: u64, words: usize) -> String {
        let mut s = seed.wrapping_mul(0x2545_f491_4f6c_dd1d).wrapping_add(1);
        (0..words)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                format!("w{:x}", s >> 40)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn coreset_select_matches_the_old_implementation_on_random_chunks() {
        for seed in 0..12u64 {
            let chunks: Vec<String> = (0..70u64)
                .map(|i| lcg_text(seed * 1000 + i % 23, 8 + (i as usize % 9)))
                .collect();
            for keep in [0, 1, 2, 5, 17, 35, 69, 70, 90] {
                assert_eq!(
                    coreset_select(&chunks, keep),
                    coreset_select_oracle(&chunks, keep),
                    "seed {seed} keep {keep}"
                );
            }
        }
    }

    /// A corpus of paragraphs, each of which fills one chunk: distinct, exact copies, and one-word edits.
    fn near_dup_corpus() -> (String, usize) {
        let mut paras: Vec<String> = Vec::new();
        for i in 0..24u64 {
            let fam = i % 6;
            let mut words: Vec<String> = lcg_text(40 + fam, 120)
                .split(' ')
                .map(String::from)
                .collect();
            match i % 3 {
                0 => {}
                1 => words[(i as usize) % 100 + 3] = format!("edit{i}"),
                _ => {
                    words = lcg_text(700 + i, 120)
                        .split(' ')
                        .map(String::from)
                        .collect()
                }
            }
            paras.push(words.join(" "));
        }
        (paras.join("\n\n"), 900)
    }

    #[test]
    fn near_dup_local_drops_near_copies_and_keeps_lowest_index() {
        let (text, cb) = near_dup_corpus();
        let plain = CorpusOptions {
            chunk_bytes: cb,
            ..CorpusOptions::default()
        };
        let base = build_corpus_opts(&text, &plain).unwrap();
        let nd = CorpusOptions {
            near_dup: NearDup::Local(minhash::MinHashParams::default()),
            ..plain.clone()
        };
        let r = build_corpus_opts(&text, &nd).unwrap();
        assert!(base.unique_chunks > 4);
        assert!(r.near_dup_removed > 0, "{} unique", r.unique_chunks);
        assert_eq!(r.kept.len(), base.unique_chunks - r.near_dup_removed);
        // every kept chunk is one of the exact-dedup survivors, in input order
        let mut at = 0;
        for k in &r.kept {
            at += base.kept[at..]
                .iter()
                .position(|b| b == k)
                .expect("kept is a subsequence");
            at += 1;
        }
        // the first chunk is always kept
        assert_eq!(r.kept[0], base.kept[0]);
    }

    #[test]
    fn two_stage_near_dup_matches_single_process_for_every_world_size() {
        let (text, cb) = near_dup_corpus();
        let chunks = chunk_texts(&text, cb);
        let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
        let p = minhash::MinHashParams::default();
        let single = build_corpus_opts(
            &text,
            &CorpusOptions {
                chunk_bytes: cb,
                near_dup: NearDup::Local(p),
                ..CorpusOptions::default()
            },
        )
        .unwrap();
        for world in [1usize, 2, 3, 4] {
            let dir = std::env::temp_dir().join(format!("cf_nd2_{world}_{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            let prefix = dir.join("nd");
            for rank in 0..world {
                minhash::write_band_keys(&prefix, &refs, &p, rank, world).unwrap();
            }
            let (_, removals) = minhash::reduce_band_keys(&prefix, world).unwrap();
            // each rank applies the list to the chunks it owns by content key
            let mut union: Vec<String> = Vec::new();
            for rank in 0..world {
                let r = build_corpus_opts(
                    &text,
                    &CorpusOptions {
                        chunk_bytes: cb,
                        plan: shard::ShardPlan::new(rank, world).unwrap(),
                        near_dup: NearDup::RemoveList(removals.clone()),
                        ..CorpusOptions::default()
                    },
                )
                .unwrap();
                union.extend(r.kept);
            }
            let mut a = union.clone();
            a.sort();
            let mut b = single.kept.clone();
            b.sort();
            assert_eq!(
                a, b,
                "world {world}: union of ranks equals the single-process near-dup result"
            );
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn near_dup_local_refuses_multiple_ranks_and_bad_removal_lists() {
        let (text, cb) = near_dup_corpus();
        let e = build_corpus_opts(
            &text,
            &CorpusOptions {
                chunk_bytes: cb,
                plan: shard::ShardPlan::new(0, 2).unwrap(),
                near_dup: NearDup::Local(minhash::MinHashParams::default()),
                ..CorpusOptions::default()
            },
        );
        assert!(e.is_err_and(|m| m.contains("two-stage")));
        let e = build_corpus_opts(
            &text,
            &CorpusOptions {
                chunk_bytes: cb,
                near_dup: NearDup::RemoveList(vec![9999]),
                ..CorpusOptions::default()
            },
        );
        assert!(e.is_err_and(|m| m.contains("removal list names chunk 9999")));
    }

    #[test]
    fn quality_filters_apply_after_dedup_and_are_counted() {
        let good = "The old lighthouse keeper climbed the spiral stairs every evening to light the lamp. \
                    Fishermen returning from the cold northern waters watched for that steady beam of light. \
                    A storm had been gathering over the horizon since early morning, and the wind was rising. \
                    Nobody in the village could remember a winter that had begun with such heavy rain. \
                    She wrote her name in the visitors book and asked whether the tower was open to guests. \
                    Children from the school collected shells along the beach and sorted them by colour.";
        let junk = "#a ".repeat(200);
        let text = format!("{good}\n\n{junk}\n\n{good}\n\n{junk}x");
        let q = quality::QualitySet::parse("gopher,c4,fineweb").unwrap();
        let opts = CorpusOptions {
            chunk_bytes: 600,
            quality: q.clone(),
            ..CorpusOptions::default()
        };
        let r = build_corpus_opts(&text, &opts).unwrap();
        // expected: exact-dedup the chunks, then every chunk the filters reject is counted
        let chunks = chunk_texts(&text, 600);
        let mut uniq: Vec<&String> = Vec::new();
        for c in &chunks {
            if !uniq.contains(&c) {
                uniq.push(c);
            }
        }
        let want_rejected = uniq.iter().filter(|c| q.apply(c).is_err()).count();
        assert_eq!(r.unique_chunks, uniq.len());
        assert_eq!(r.quality_rejected, want_rejected);
        assert!(want_rejected >= 1, "the junk chunks must be rejected");
        assert_eq!(r.kept.len(), uniq.len() - want_rejected);
        assert_eq!(
            r.quality_reasons.iter().map(|(_, n)| n).sum::<usize>(),
            want_rejected
        );
        assert!(r
            .quality_reasons
            .iter()
            .any(|(k, _)| k.starts_with("gopher:")));
        let off = build_corpus_opts(
            &text,
            &CorpusOptions {
                chunk_bytes: 600,
                ..CorpusOptions::default()
            },
        )
        .unwrap();
        assert_eq!(off.quality_rejected, 0);
        assert_eq!(off.kept.len(), uniq.len());
    }
}
