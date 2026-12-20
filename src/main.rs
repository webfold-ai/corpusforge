//! `corpusforge` — CLI wrapper over the `corpusforge` library (`src/lib.rs`): parse args, call
//! into the library, format output for a terminal / CI exit code. The actual scan/redact/extract/
//! corpus mechanics live in the library so other Rust code can call them directly without a
//! subprocess — see `src/lib.rs`'s module doc.
//!
//! ```text
//! corpusforge scan    <path>            find secrets + PII (offline); exit 2 if any found  (CI gate)
//! corpusforge redact  <in> [-o out]     replace every detected span with [ENTITY_TYPE]
//! corpusforge extract <args…>           PDF native (webfold::document → superdocuments::pdf); non-PDF → `webfold source` once W1–W7 land
//! corpusforge ontology <args…>          → the ontology tagger
//! corpusforge corpus  <in> <out> [opts] chunk (webfold::chunk_markdown) → dedup → [--near-dup] → [--quality gopher,c4,fineweb] → coreset
//! corpusforge neardup-keys <in> <prefix> --rank R --world-size W   stage 1 of sharded near-dup removal (band keys)
//! corpusforge neardup-reduce <prefix> --world-size W              stage 2: writes PREFIX.remove for `corpus --remove-list`
//! corpusforge tokenize <in> <outdir> --shard-tokens N             byte-level .bin shards + index + manifest.json, verified
//! corpusforge slice <cmd> …             (--features slice) parquet text → nested train rungs + held-out file + manifest; src/slice.rs
//! corpusforge adapt   <in> <out> --kind K --name N [opts] Auto trace JSONL → witness rows
//! corpusforge compile <records.jsonl> <outdir> [--seal]           canonical records → six views + manifest.json
//! corpusforge audit   <name> <outdir> [opts]                      gate 1: golden, tokenize, provenance, family-split, leakage, replay, truncation, synthetic, all
//! corpusforge prefs-audit <outdir> [opts]                         gate 6: SFT and preference data quality
//! corpusforge aibom   [-i in] [-o out]  → AI-BOM / SBOM generator
//! corpusforge pipeline <src> <out>      extract → scan → redact → corpus → aibom, end to end
//! corpusforge search QUERY [--source hf|kaggle|nvidia|pirateface|schemaorg|all] [--kind dataset|model] [--limit N] [--json]   catalog search (docs/CATALOG.md)
//! corpusforge show ID [--json]          one catalog record
//! corpusforge resolve ID [--revision SHA] --out sources.json   pin a Hugging Face dataset to a commit with file sha256s
//! corpusforge fetch ID --file PATH --out FILE                  verified, resumable Hugging Face file download
//! corpusforge open-url QUERY            Google Dataset Search URL for a human (no API exists; never scraped)
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use corpusforge::{orchestrate, Context, Result};

#[derive(Parser)]
#[command(
    name = "corpusforge",
    version,
    about = "Unified corpus-governance CLI (extract → scan/redact → ontology → corpus → AIBOM)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Find secrets + PII in a file or directory tree (offline). Exit 2 if any finding.
    Scan {
        /// File or directory to scan.
        path: PathBuf,
        /// Only print a per-entity-type summary, not every finding.
        #[arg(long)]
        quiet: bool,
        /// Max bytes to read per file (skip larger). Default 8 MiB.
        #[arg(long, default_value_t = 8 * 1024 * 1024)]
        max_bytes: usize,
    },
    /// Redact a file (or stdin with `-`): every detected span → `[ENTITY_TYPE]`.
    Redact {
        /// Input file, or `-` for stdin.
        input: String,
        /// Output file (default stdout).
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Extract documents → text. PDF goes native (`webfold::document::convert_bytes` →
    /// `superdocuments::pdf` under the hood — the Ptyktos conversion substrate); non-PDF falls
    /// through to the new `webfold source` dispatch once the W1–W7 migration lands. Until then
    /// it shells out to the `extract4llm` CLI for non-PDF sources (honestly named, not hidden).
    Extract { args: Vec<String> },
    /// Tag chunks against the ontology (passes args through to the ontology tool).
    Ontology { args: Vec<String> },
    /// Chunk → dedup → coreset a redacted corpus, natively: `webfold::chunk_markdown` (the
    /// canonical Ptyktos boundary-respecting chunk reader) for chunking, exact-hash dedup, then
    /// `guardfold`'s Jaccard sketch for a farthest-point (max-min diversity) coreset selection.
    Corpus {
        /// Input file.
        input: String,
        /// Output file.
        out: String,
        /// Coreset fraction of unique chunks to keep (0 = dedup only).
        #[arg(long, default_value = "0.0")]
        target: String,
        /// This task's rank (0-based). With --world-size, the task keeps only the chunks whose content hash falls in
        /// its partition, so duplicates meet on one task and the union of all ranks equals a single run.
        #[arg(long, default_value_t = 0)]
        rank: usize,
        /// Number of tasks. Output goes to OUT.NNNNN-of-NNNNN with an OUT.NNNNN-of-NNNNN.done marker; a finished
        /// task is skipped on rerun.
        #[arg(long, default_value_t = 1)]
        world_size: usize,
        /// Chunk size in bytes for `webfold::chunk_markdown`. Quality filters run per chunk, so raise this to judge
        /// document-sized pieces.
        #[arg(long, default_value_t = 1000)]
        chunk_bytes: usize,
        /// After exact dedup, drop near-duplicate chunks (MinHash, keeps the lowest-index chunk of each cluster).
        /// Single task only; with --world-size use `neardup-keys` / `neardup-reduce` and `--remove-list`.
        #[arg(long)]
        near_dup: bool,
        /// Removal list written by `neardup-reduce` (chunk indices to drop). Works with --rank/--world-size.
        #[arg(long)]
        remove_list: Option<PathBuf>,
        /// MinHash word n-gram size.
        #[arg(long, default_value_t = 5)]
        shingle: usize,
        /// MinHash LSH bands.
        #[arg(long, default_value_t = 14)]
        bands: usize,
        /// MinHash rows per band.
        #[arg(long, default_value_t = 8)]
        rows: usize,
        /// Quality filters, comma separated and applied in order: gopher, gopher-rep, c4, fineweb (or all).
        #[arg(long, default_value = "")]
        quality: String,
    },
    /// Stage 1 of sharded near-duplicate removal: this rank writes MinHash band keys for its chunks
    /// (chunk index % world-size == rank) to PREFIX.keys.RRRRR-of-WWWWW.
    NeardupKeys {
        /// Input file (the same file and --chunk-bytes on every rank).
        input: String,
        /// Output prefix shared by all ranks.
        prefix: PathBuf,
        #[arg(long, default_value_t = 0)]
        rank: usize,
        #[arg(long, default_value_t = 1)]
        world_size: usize,
        #[arg(long, default_value_t = 1000)]
        chunk_bytes: usize,
        #[arg(long, default_value_t = 5)]
        shingle: usize,
        #[arg(long, default_value_t = 14)]
        bands: usize,
        #[arg(long, default_value_t = 8)]
        rows: usize,
    },
    /// Stage 2: read every rank's band keys and write PREFIX.remove, the chunk indices to drop.
    NeardupReduce {
        prefix: PathBuf,
        #[arg(long)]
        world_size: usize,
    },
    /// Tokenize a corpus file (documents separated by the corpus output delimiter) with the byte-level tokenizer
    /// into OUT/shard-NNNNN.bin + .idx and OUT/manifest.json, then verify what was written.
    Tokenize {
        input: PathBuf,
        /// Output directory.
        out: PathBuf,
        /// Target tokens per shard (documents are not split).
        #[arg(long, default_value_t = 1_000_000)]
        shard_tokens: usize,
        /// Document delimiter in the input (default: the `corpus` output separator).
        #[arg(long, default_value = "\n---CHUNK---\n")]
        delimiter: String,
    },
    /// Verify a tokenized shard directory (sha256 of every file, index, totals).
    TokenizeVerify { dir: PathBuf },
    /// Auto trace JSONL → governed witness rows for modelfold/autofold training. Selects one
    /// span kind/name, optionally reads one top-level input field, redacts text/output labels,
    /// drops divergent repeated inputs, assigns stable class ids, and writes JSONL rows containing
    /// `text` + `class` plus provenance.
    Adapt {
        /// Auto JSONL trace file, or a directory of trace files.
        input: PathBuf,
        /// Output JSONL file.
        out: PathBuf,
        /// Span kind to select, e.g. `tool_call`, `model_call`, or `branch`.
        #[arg(long)]
        kind: String,
        /// Span name to select inside that kind.
        #[arg(long)]
        name: String,
        /// Optional top-level input object field to use as witness text.
        #[arg(long)]
        input_field: Option<String>,
        /// Coreset fraction of non-divergent rows to keep (0 = keep all).
        #[arg(long, default_value = "0.0")]
        target: String,
        /// Max bytes to read per trace file (skip larger). Default 64 MiB.
        #[arg(long, default_value_t = 64 * 1024 * 1024)]
        max_bytes: usize,
    },
    /// Generate the AI-BOM / SBOM for the pipeline.
    Aibom {
        /// The dataset or directory the BOM describes (passed to the generator as `--input`).
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Compile canonical artifact records (JSONL) into six derived views that share lineage and one split per family,
    /// plus manifest.json (its data_manifest_hash is what a checkpoint lineage entry records). See docs/COMPILER.md.
    Compile {
        /// Records file (canonical records; with --seal, loose objects with artifact_type and content).
        input: PathBuf,
        /// Output directory: records.jsonl, views/*.jsonl, manifest.json.
        out: PathBuf,
        /// Split seed.
        #[arg(long, default_value = "corpusforge-split-v1")]
        seed: String,
        /// TRAIN:VALIDATION:TEST integer weights.
        #[arg(long, default_value = "90:5:5")]
        ratios: String,
        /// Input is loose JSONL: fill defaults, record an ingest step, compute ids (parents may be `#N` line indices).
        #[arg(long)]
        seal: bool,
        /// Commit of the code that produced the data, recorded in the manifest.
        #[arg(long, default_value = "")]
        commit: String,
        /// Resolved sources (from `corpusforge resolve`): loose records (--seal) whose `repository` names one get its pinned
        /// source, revision and licence plus a `corpusforge-resolve` history step; the manifest lists the sources.
        #[arg(long)]
        sources: Option<PathBuf>,
    },
    /// Gate 1 data-quality audits over a compiled directory: prints PASS/FAIL and writes a JSON report; exit 2 on FAIL.
    Audit {
        #[command(subcommand)]
        which: AuditCmd,
    },
    /// Gate 6: SFT and preference data quality over a compiled directory; prints PASS/FAIL, writes audit-prefs.json; exit 2 on FAIL.
    PrefsAudit {
        dir: PathBuf,
        /// Report path (default DIR/audit-prefs.json).
        #[arg(long)]
        report: Option<PathBuf>,
        /// Largest allowed absolute label/feature correlation.
        #[arg(long, default_value_t = 0.30)]
        threshold: f64,
        /// Fewer pairs than this is inconclusive, which fails.
        #[arg(long, default_value_t = 30)]
        min_pairs: usize,
        /// Re-run attached executable checks (they execute shell from the data).
        #[arg(long)]
        allow_exec: bool,
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        /// Accept pairs labelled by a judge model alone.
        #[arg(long)]
        allow_judge_only: bool,
        #[arg(long, default_value_t = 0.70)]
        min_agreement: f64,
        #[arg(long, default_value_t = 0.40)]
        min_kappa: f64,
        #[arg(long, default_value_t = 0.10)]
        max_tradeoff: f64,
    },
    /// extract → scan → redact → corpus → aibom, end to end.
    Pipeline { source: String, out: String },
    /// Search dataset and model catalogs (Hugging Face, Kaggle, NVIDIA, pirateface.co, schema.org JSON-LD); see `search --help`.
    #[command(disable_help_flag = true)]
    Search {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Show one catalog record by id (hf:owner/name, kaggle:owner/slug, ngc:org/team/name, pirateface:owner/name).
    #[command(disable_help_flag = true)]
    Show {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Pin a Hugging Face dataset or model to a commit with every file's size and sha256, into sources.json (read by compile, slice and audit with --sources).
    #[command(disable_help_flag = true)]
    Resolve {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Download one Hugging Face file, resumable, verified against the hub's LFS sha256; refuses gated repos without HF_TOKEN.
    #[command(disable_help_flag = true)]
    Fetch {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the Google Dataset Search URL for a query, for a human to open. Google Dataset Search has no API and is never scraped.
    #[command(disable_help_flag = true)]
    OpenUrl {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// Options shared by every `audit` subcommand (each uses the ones it needs).
#[derive(clap::Args)]
struct AuditArgs {
    /// Compiled directory (from `compile`). Optional only for `golden`, which then runs its fixtures alone.
    dir: Option<PathBuf>,
    /// Report path (default DIR/audit-NAME.json).
    #[arg(long)]
    report: Option<PathBuf>,
    /// replay: claims re-run (0 = all).
    #[arg(long, default_value_t = 50)]
    sample: usize,
    /// replay: sampling seed.
    #[arg(long, default_value = "corpusforge-audit-v1")]
    seed: String,
    /// replay: permit running recorded verifier commands (they execute shell from the data).
    #[arg(long)]
    allow_exec: bool,
    /// replay: seconds per command.
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// replay: verified claims without a command that are tolerated.
    #[arg(long, default_value_t = 0)]
    max_unreplayable: usize,
    /// family-split: estimated Jaccard at or above which a cross-split pair fails.
    #[arg(long, default_value_t = 0.8)]
    min_similarity: f64,
    /// leakage: word n-gram size.
    #[arg(long, default_value_t = 8)]
    ngram: usize,
    /// leakage: containment fraction at or above which a solution counts as leaked.
    #[arg(long, default_value_t = 0.8)]
    containment: f64,
    /// synthetic: benchmark item hash list (`name<TAB>sha256` per line).
    #[arg(long)]
    benchmarks: Option<PathBuf>,
    /// golden: directory of NAME.in / NAME.golden pairs added to the built-in fixtures.
    #[arg(long)]
    fixtures: Option<PathBuf>,
    /// Resolved sources (from `corpusforge resolve`): also check that records naming one carry its pinned revision and licence,
    /// and that no `hf:` repository is missing from the file. Writes DIR/audit-sources.json.
    #[arg(long)]
    sources: Option<PathBuf>,
}

#[derive(Subcommand)]
enum AuditCmd {
    /// Cleaning does not corrupt syntax (fixture round trip).
    Golden(AuditArgs),
    /// bytes -> tokens -> bytes, Unicode, special-token ambiguity.
    Tokenize(AuditArgs),
    /// Every training example has a resolvable source and a consistent transformation history.
    Provenance(AuditArgs),
    /// No near-duplicate or family across train/validation/test.
    FamilySplit(AuditArgs),
    /// A task input holds neither its own final answer nor a later artifact of the session.
    Leakage(AuditArgs),
    /// Re-run recorded verification for a sample; no command means unreplayable.
    Replay(AuditArgs),
    /// Examples cut mid-tool-call, without a final answer, or with unbalanced delimiters.
    Truncation(AuditArgs),
    /// Teacher-generated examples name the teacher and are checked against benchmark hashes.
    Synthetic(AuditArgs),
    /// Run all of the above; writes one report per audit and audit-all.json.
    All(AuditArgs),
}

fn run_audit_cmd(which: AuditCmd) -> Result<bool> {
    let (name, a) = match which {
        AuditCmd::Golden(a) => ("golden", a),
        AuditCmd::Tokenize(a) => ("tokenize", a),
        AuditCmd::Provenance(a) => ("provenance", a),
        AuditCmd::FamilySplit(a) => ("family-split", a),
        AuditCmd::Leakage(a) => ("leakage", a),
        AuditCmd::Replay(a) => ("replay", a),
        AuditCmd::Truncation(a) => ("truncation", a),
        AuditCmd::Synthetic(a) => ("synthetic", a),
        AuditCmd::All(a) => ("all", a),
    };
    let sources_file = a.sources.clone();
    let cfg = corpusforge::audit::Config {
        sample: a.sample,
        seed: a.seed,
        allow_exec: a.allow_exec,
        timeout_secs: a.timeout,
        max_unreplayable: a.max_unreplayable,
        min_similarity: a.min_similarity,
        ngram: a.ngram,
        containment: a.containment,
        benchmarks: a.benchmarks,
        fixtures: a.fixtures,
    };
    let dir = match (&a.dir, name) {
        (Some(d), _) => d.clone(),
        (None, "golden") => PathBuf::from("."),
        (None, _) => return Err(format!("audit {name} needs a compiled directory")),
    };
    // true means "found a problem": the shared exit-2 CI gate
    let problem = corpusforge::audit::run_named(name, &dir, a.report.as_deref(), &cfg)
        .map(|passed| !passed)?;
    match sources_file {
        Some(p) => run_sources_audit(&dir, &p).map(|bad| bad || problem),
        None => Ok(problem),
    }
}

/// `audit --sources`: records that name a resolved dataset agree with its pin; true means a problem was found.
fn run_sources_audit(dir: &std::path::Path, sources: &std::path::Path) -> Result<bool> {
    let pins = corpusforge::catalog::resolve::read_sources(sources)?;
    let input = corpusforge::audit::Input::load(dir)?;
    let c = corpusforge::catalog::apply::check_records(&input.records, &pins);
    let mut r = corpusforge::audit::Report::new("sources");
    r.count("records_checked", c.checked);
    r.count("records_naming_a_resolved_source", c.matched);
    r.count("problems", c.problems.len());
    for p in c.problems.iter().take(10) {
        r.example(p.clone());
    }
    if c.matched == 0 {
        r.fail("no record names a source in --sources");
    }
    if !c.problems.is_empty() {
        r.fail("records disagree with the pinned sources");
    }
    r.note("checks revision and licence strings against sources.json; nothing was fetched");
    r.print();
    std::fs::write(
        dir.join("audit-sources.json"),
        format!("{}\n", r.to_json().canonical()),
    )
    .context("write audit-sources.json")?;
    Ok(c.matched == 0 || !c.problems.is_empty())
}

fn run_scan(path: &std::path::Path, quiet: bool, max_bytes: usize) -> Result<bool> {
    let report = corpusforge::scan(path, max_bytes)?;
    if !quiet {
        for f in &report.findings {
            println!(
                "{}:{} {} (score {:.2})",
                f.file.display(),
                f.start,
                f.entity_type,
                f.score
            );
        }
    }
    eprintln!(
        "corpusforge scan: {} file(s), {} finding(s) {:?}",
        report.files_scanned,
        report.findings.len(),
        report.counts_by_type
    );
    Ok(report.any_found())
}

fn run_redact(input: &str, out: Option<PathBuf>) -> Result<()> {
    use std::io::{Read as _, Write as _};
    let text = if input == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .context("read stdin")?;
        s
    } else {
        std::fs::read_to_string(input).with_context(|| format!("read {input}"))?
    };
    let result = corpusforge::redact(&text);
    eprintln!(
        "corpusforge redact: {} span(s) replaced",
        result.spans_replaced
    );
    match out {
        Some(p) => std::fs::write(&p, result.redacted_text)
            .with_context(|| format!("write {}", p.display()))?,
        None => std::io::stdout()
            .write_all(result.redacted_text.as_bytes())
            .context("write stdout")?,
    }
    Ok(())
}

/// Everything `corpus` takes beyond the two paths.
struct CorpusArgs {
    target: f64,
    plan: corpusforge::shard::ShardPlan,
    chunk_bytes: usize,
    near_dup: Option<corpusforge::minhash::MinHashParams>,
    remove_list: Option<PathBuf>,
    quality: corpusforge::quality::QualitySet,
}

impl CorpusArgs {
    fn plain(target: f64, plan: corpusforge::shard::ShardPlan) -> Self {
        CorpusArgs {
            target,
            plan,
            chunk_bytes: 1000,
            near_dup: None,
            remove_list: None,
            quality: corpusforge::quality::QualitySet::default(),
        }
    }
}

fn run_corpus(input: &str, out: &str, a: CorpusArgs) -> Result<()> {
    use corpusforge::shard;
    let plan = a.plan;
    let shard_out = shard::shard_path(std::path::Path::new(out), plan);
    if shard::is_done(&shard_out) {
        eprintln!(
            "corpusforge corpus: rank {} of {} already done ({}), skipping",
            plan.rank,
            plan.world_size,
            shard_out.display()
        );
        return Ok(());
    }
    let text = std::fs::read_to_string(input).with_context(|| format!("read {input}"))?;
    let near_dup = match (a.near_dup, a.remove_list) {
        (Some(_), Some(_)) => {
            return Err(
                "--near-dup and --remove-list are two ways to do the same step; pass one".into(),
            )
        }
        (Some(p), None) => corpusforge::NearDup::Local(p),
        (None, Some(path)) => {
            corpusforge::NearDup::RemoveList(corpusforge::minhash::read_removals(&path)?)
        }
        (None, None) => corpusforge::NearDup::Off,
    };
    let opts = corpusforge::CorpusOptions {
        target: a.target,
        chunk_bytes: a.chunk_bytes,
        plan,
        near_dup,
        quality: a.quality,
    };
    let report = corpusforge::build_corpus_opts(&text, &opts)?;
    let mut out_text = String::new();
    for chunk in &report.kept {
        out_text.push_str(chunk);
        out_text.push_str("\n---CHUNK---\n");
    }
    shard::write_shard(&shard_out, &out_text, report.stats)
        .with_context(|| format!("write {}", shard_out.display()))?;
    let after_nd = report.unique_chunks - report.near_dup_removed;
    eprintln!(
        "corpusforge corpus: {} chunks -> {} unique (dedup) -> {} after near-dup ({} removed) -> {} after quality ({} rejected) -> {} kept (coreset, target {})",
        report.total_chunks,
        report.unique_chunks,
        after_nd,
        report.near_dup_removed,
        after_nd - report.quality_rejected,
        report.quality_rejected,
        report.kept.len(),
        a.target
    );
    for (reason, n) in &report.quality_reasons {
        eprintln!("corpusforge corpus: quality reject {reason}: {n}");
    }
    Ok(())
}

fn minhash_params(
    shingle: usize,
    bands: usize,
    rows: usize,
) -> corpusforge::minhash::MinHashParams {
    corpusforge::minhash::MinHashParams {
        shingle,
        bands,
        rows,
    }
}

fn run_neardup_keys(
    input: &str,
    prefix: &std::path::Path,
    plan: corpusforge::shard::ShardPlan,
    chunk_bytes: usize,
    p: corpusforge::minhash::MinHashParams,
) -> Result<()> {
    if corpusforge::minhash::keys_done(prefix, plan.rank, plan.world_size) {
        eprintln!(
            "corpusforge neardup-keys: rank {} of {} already done, skipping",
            plan.rank, plan.world_size
        );
        return Ok(());
    }
    let text = std::fs::read_to_string(input).with_context(|| format!("read {input}"))?;
    let chunks = corpusforge::chunk_texts(&text, chunk_bytes);
    let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
    let n = corpusforge::minhash::write_band_keys(prefix, &refs, &p, plan.rank, plan.world_size)?;
    eprintln!(
        "corpusforge neardup-keys: rank {} of {}: {} chunks in the input, {} band records written to {}",
        plan.rank,
        plan.world_size,
        chunks.len(),
        n,
        corpusforge::minhash::keys_path(prefix, plan.rank, plan.world_size).display()
    );
    Ok(())
}

fn run_neardup_reduce(prefix: &std::path::Path, world_size: usize) -> Result<()> {
    let (n, removals) = corpusforge::minhash::reduce_band_keys(prefix, world_size)?;
    eprintln!(
        "corpusforge neardup-reduce: {} chunks, {} near-duplicates to remove, list at {}",
        n,
        removals.len(),
        corpusforge::minhash::remove_path(prefix).display()
    );
    Ok(())
}

fn run_tokenize(
    input: &std::path::Path,
    out: &std::path::Path,
    shard_tokens: usize,
    delimiter: &str,
) -> Result<()> {
    let bytes = std::fs::read(input).with_context(|| format!("read {}", input.display()))?;
    let m = corpusforge::tokshard::write_corpus(
        out,
        &bytes,
        delimiter,
        &corpusforge::tokshard::ByteTokenizer,
        shard_tokens,
    )?;
    // read back through the verifying reader
    let v = corpusforge::tokshard::verify_dir(out)?;
    corpusforge::tokshard::verify_source(&v, &bytes)?;
    eprintln!(
        "corpusforge tokenize: {} documents, {} tokens ({}) in {} shard(s) under {}; verified, source sha256 {}",
        m.total_docs,
        m.total_tokens,
        m.dtype.name(),
        m.shards.len(),
        out.display(),
        m.source_sha256
    );
    Ok(())
}

fn run_tokenize_verify(dir: &std::path::Path) -> Result<()> {
    let m = corpusforge::tokshard::verify_dir(dir)?;
    eprintln!(
        "corpusforge tokenize-verify: ok, {} documents, {} tokens, {} shard(s), tokenizer {}",
        m.total_docs,
        m.total_tokens,
        m.shards.len(),
        m.tokenizer
    );
    Ok(())
}

fn run_adapt(
    input: &std::path::Path,
    out: &std::path::Path,
    kind: String,
    name: String,
    input_field: Option<String>,
    target: f64,
    max_bytes: usize,
) -> Result<()> {
    let cfg = corpusforge::TraceAdapterConfig {
        kind,
        name,
        input_field,
        coreset_target: target,
    };
    let report = corpusforge::adapt_auto_trace_path(input, &cfg, max_bytes)?;
    let jsonl = corpusforge::training_rows_jsonl(&report.rows);
    std::fs::write(out, jsonl).with_context(|| format!("write {}", out.display()))?;
    eprintln!(
        "corpusforge adapt: {} trace(s), {} span(s), {} selected, {} row(s), {} divergent input(s), classes {:?}",
        report.traces_seen,
        report.spans_seen,
        report.selected_spans,
        report.rows.len(),
        report.divergent_inputs,
        report.class_labels
    );
    if report.skipped_errors > 0
        || report.skipped_missing_input > 0
        || report.skipped_missing_output > 0
    {
        eprintln!(
            "corpusforge adapt: skipped {} errored, {} missing input, {} missing output",
            report.skipped_errors, report.skipped_missing_input, report.skipped_missing_output
        );
    }
    Ok(())
}

fn pipeline_sidecar(out: &str, suffix: &str) -> String {
    format!("{out}.{suffix}")
}

fn run_pipeline(source: &str, out: &str) -> Result<()> {
    let extracted = pipeline_sidecar(out, "extracted.txt");
    let redacted = pipeline_sidecar(out, "redacted.txt");
    let aibom = pipeline_sidecar(out, "aibom.json");

    corpusforge::extract(&[source.to_string(), extracted.clone()])?;
    let found = run_scan(std::path::Path::new(&extracted), true, 8 * 1024 * 1024)?;
    run_redact(&extracted, Some(PathBuf::from(&redacted)))?;
    run_corpus(
        &redacted,
        out,
        CorpusArgs::plain(0.0, corpusforge::shard::ShardPlan::SINGLE),
    )?;
    orchestrate(
        "aibom",
        "python3",
        &["generate_bom.py".into(), "--out".into(), aibom.clone()],
    )?;

    eprintln!(
        "corpusforge pipeline: extracted {extracted}, redacted {redacted}, corpus {out}, aibom {aibom}{}",
        if found { " (sensitive spans were redacted)" } else { "" }
    );
    Ok(())
}

/// The generator argv: the script, the subject it describes, and where the BOM goes.
fn aibom_args(input: Option<&std::path::Path>, out: Option<&std::path::Path>) -> Vec<String> {
    let mut a = vec!["generate_bom.py".to_string()];
    if let Some(i) = input {
        a.push("--input".into());
        a.push(i.display().to_string());
    }
    if let Some(p) = out {
        a.push("--out".into());
        a.push(p.display().to_string());
    }
    a
}

fn main() -> ExitCode {
    // `slice` takes its own flags, so it is dispatched before clap sees the arguments.
    if std::env::args().nth(1).as_deref() == Some("slice") {
        #[cfg(feature = "slice")]
        {
            let args: Vec<String> = std::env::args().skip(2).collect();
            return match corpusforge::slice::run(&args) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("corpusforge slice: {e}");
                    ExitCode::from(1)
                }
            };
        }
        #[cfg(not(feature = "slice"))]
        {
            eprintln!("corpusforge slice: this binary was built without `--features slice`");
            return ExitCode::from(1);
        }
    }
    let cli = Cli::parse();
    let res: Result<bool> = (|| match cli.cmd {
        Cmd::Scan {
            path,
            quiet,
            max_bytes,
        } => run_scan(&path, quiet, max_bytes),
        Cmd::Redact { input, out } => run_redact(&input, out).map(|()| false),
        Cmd::Extract { args } => corpusforge::extract(&args).map(|()| false),
        Cmd::Ontology { args } => {
            orchestrate("ontology", "ontology-runtime", &args).map(|()| false)
        }
        Cmd::Corpus {
            input,
            out,
            target,
            rank,
            world_size,
            chunk_bytes,
            near_dup,
            remove_list,
            shingle,
            bands,
            rows,
            quality,
        } => {
            let target: f64 = target
                .parse()
                .with_context(|| format!("--target {target} is not a number"))?;
            let plan = corpusforge::shard::ShardPlan::new(rank, world_size)?;
            let args = CorpusArgs {
                target,
                plan,
                chunk_bytes,
                near_dup: near_dup.then(|| minhash_params(shingle, bands, rows)),
                remove_list,
                quality: corpusforge::quality::QualitySet::parse(&quality)?,
            };
            run_corpus(&input, &out, args).map(|()| false)
        }
        Cmd::NeardupKeys {
            input,
            prefix,
            rank,
            world_size,
            chunk_bytes,
            shingle,
            bands,
            rows,
        } => {
            let plan = corpusforge::shard::ShardPlan::new(rank, world_size)?;
            let p = minhash_params(shingle, bands, rows);
            run_neardup_keys(&input, &prefix, plan, chunk_bytes, p).map(|()| false)
        }
        Cmd::NeardupReduce { prefix, world_size } => {
            run_neardup_reduce(&prefix, world_size).map(|()| false)
        }
        Cmd::Tokenize {
            input,
            out,
            shard_tokens,
            delimiter,
        } => run_tokenize(&input, &out, shard_tokens, &delimiter).map(|()| false),
        Cmd::TokenizeVerify { dir } => run_tokenize_verify(&dir).map(|()| false),
        Cmd::Adapt {
            input,
            out,
            kind,
            name,
            input_field,
            target,
            max_bytes,
        } => {
            let target: f64 = target
                .parse()
                .with_context(|| format!("--target {target} is not a number"))?;
            run_adapt(&input, &out, kind, name, input_field, target, max_bytes).map(|()| false)
        }
        Cmd::Aibom { input, out } => {
            let a = aibom_args(input.as_deref(), out.as_deref());
            orchestrate("aibom", "python3", &a).map(|()| false)
        }
        Cmd::Compile {
            input,
            out,
            seed,
            ratios,
            seal,
            commit,
            sources,
        } => {
            let opts = corpusforge::compiler::build::CompileOptions {
                split: corpusforge::compiler::split::SplitConfig::parse_weights(&seed, &ratios)?,
                seal,
                commit,
                sources: match sources {
                    Some(p) => corpusforge::catalog::resolve::read_sources(&p)?,
                    None => Vec::new(),
                },
            };
            corpusforge::compiler::build::run(&input, &out, &opts).map(|()| false)
        }
        Cmd::Audit { which } => run_audit_cmd(which),
        Cmd::PrefsAudit {
            dir,
            report,
            threshold,
            min_pairs,
            allow_exec,
            timeout,
            allow_judge_only,
            min_agreement,
            min_kappa,
            max_tradeoff,
        } => {
            let cfg = corpusforge::prefs::PrefsConfig {
                threshold,
                min_pairs,
                allow_exec,
                timeout_secs: timeout,
                allow_judge_only,
                min_agreement,
                min_kappa,
                max_tradeoff,
                ..corpusforge::prefs::PrefsConfig::default()
            };
            corpusforge::prefs::run(&dir, report.as_deref(), &cfg).map(|passed| !passed)
        }
        Cmd::Pipeline { source, out } => run_pipeline(&source, &out).map(|()| false),
        Cmd::Search { args } => corpusforge::catalog::cli::run("search", &args).map(|()| false),
        Cmd::Show { args } => corpusforge::catalog::cli::run("show", &args).map(|()| false),
        Cmd::Resolve { args } => corpusforge::catalog::cli::run("resolve", &args).map(|()| false),
        Cmd::Fetch { args } => corpusforge::catalog::cli::run("fetch", &args).map(|()| false),
        Cmd::OpenUrl { args } => corpusforge::catalog::cli::run("open-url", &args).map(|()| false),
    })();
    match res {
        Ok(found_secrets) => {
            if found_secrets {
                ExitCode::from(2) // CI gate: secrets/PII present
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod aibom_tests {
    use super::aibom_args;
    use std::path::Path;

    #[test]
    fn the_generator_argv_names_its_input_and_output() {
        assert_eq!(
            aibom_args(
                Some(Path::new("/d/input.csv")),
                Some(Path::new("/d/bom.json"))
            ),
            [
                "generate_bom.py",
                "--input",
                "/d/input.csv",
                "--out",
                "/d/bom.json"
            ]
        );
        assert_eq!(aibom_args(None, None), ["generate_bom.py"]);
    }
}
