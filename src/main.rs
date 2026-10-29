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
//! corpusforge aibom   [-o out]          → AI-BOM / SBOM generator
//! corpusforge pipeline <src> <out>      extract → scan → redact → corpus → aibom, end to end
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
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// extract → scan → redact → corpus → aibom, end to end.
    Pipeline { source: String, out: String },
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
        Cmd::Aibom { out } => {
            let mut a = vec!["generate_bom.py".to_string()];
            if let Some(p) = out {
                a.push("--out".into());
                a.push(p.display().to_string());
            }
            orchestrate("aibom", "python3", &a).map(|()| false)
        }
        Cmd::Pipeline { source, out } => run_pipeline(&source, &out).map(|()| false),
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
