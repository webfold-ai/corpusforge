//! Compile a records file into a directory: `records.jsonl`, `views/*.jsonl`, `manifest.json`.
//!
//! The manifest names the input hash, the record count and hash, the split configuration and per-split counts, the
//! tokenizer id and hash, every toolchain digest seen, and each view's row count and hash. `data_manifest_hash` is the
//! SHA-256 of the manifest's canonical JSON without that field; it is the value a checkpoint's lineage entry records as
//! its data manifest hash.

use std::path::Path;

use super::chat;
use super::json::Json;
use super::record::{read_records, Artifact, Status, Step, Verification, SPLITS};
use super::split::{assign_splits, SplitConfig};
use super::views::{compile_views, Views, VIEW_NAMES};
use crate::tokshard::sha256_hex;
use crate::{Context, Result};

pub const FORMAT: &str = "corpusforge-compiled-v1";
/// Tool name recorded by `--seal` ingest steps.
pub const INGEST_TOOL: &str = "corpusforge-ingest";

#[derive(Clone, Debug)]
pub struct CompileOptions {
    pub split: SplitConfig,
    /// Input is loose JSONL (partial objects); fill defaults, record an ingest step, compute ids.
    pub seal: bool,
    /// Commit of the code that produced this data, recorded verbatim (empty if unknown).
    pub commit: String,
    /// Resolved sources (`corpusforge resolve`, `--sources`): loose records that name one get its pinned source, revision and
    /// licence and a `corpusforge-resolve` history step. Needs `seal`.
    pub sources: Vec<crate::catalog::DatasetRecord>,
}

impl Default for CompileOptions {
    fn default() -> Self {
        CompileOptions {
            split: SplitConfig::default(),
            seal: false,
            commit: String::new(),
            sources: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct Compiled {
    pub records: Vec<Artifact>,
    pub views: Views,
    pub manifest: Json,
    pub data_manifest_hash: String,
}

fn opt_str(j: &Json, k: &str) -> Result<Option<String>> {
    match j.get(k) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Str(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("field `{k}` must be a string")),
    }
}

/// Read loose JSONL: `artifact_type` and `content` are required, everything else defaults. `parent_artifacts` entries
/// are artifact ids or `#N`, the 0-based index of an earlier line. The raw hash is the hash of the content as given and
/// the history gets one ingest step, which is a true statement about what this tool did.
pub fn seal_loose(text: &str, version: &str) -> Result<Vec<Artifact>> {
    seal_loose_with(text, version, &[])
}

/// [`seal_loose`] that also ties records naming a resolved source to its pinned revision and licence (before the id is computed).
pub fn seal_loose_with(
    text: &str,
    version: &str,
    sources: &[crate::catalog::DatasetRecord],
) -> Result<Vec<Artifact>> {
    let mut out: Vec<Artifact> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let ctx = |e: String| format!("line {}: {e}", n + 1);
        let j = Json::parse(line).map_err(ctx)?;
        let Json::Obj(fields) = &j else {
            return Err(ctx("a record is a JSON object".into()));
        };
        const KEYS: [&str; 16] = [
            "artifact_type",
            "content",
            "source",
            "repository",
            "revision",
            "licence",
            "duplicate_family",
            "project_family",
            "task_id",
            "session_id",
            "timestamp",
            "parent_artifacts",
            "toolchain_digest",
            "verification",
            "quality_labels",
            "call_id",
        ];
        for (k, _) in fields {
            if !KEYS.contains(&k.as_str()) && k != "outcome" && k != "teacher" {
                return Err(ctx(format!("unknown field `{k}`")));
            }
        }
        let ty = j
            .str_at("artifact_type")
            .ok_or_else(|| ctx("artifact_type is required".into()))?;
        let content = j
            .str_at("content")
            .ok_or_else(|| ctx("content is required".into()))?;
        let mut a = Artifact::new(ty, content);
        let s = |k: &str| j.str_at(k).unwrap_or("").to_string();
        a.source = s("source");
        a.repository = s("repository");
        a.revision = s("revision");
        a.licence = s("licence");
        a.duplicate_family = s("duplicate_family");
        a.project_family = s("project_family");
        a.task_id = s("task_id");
        a.session_id = s("session_id");
        a.toolchain_digest = s("toolchain_digest");
        a.timestamp = j.get("timestamp").and_then(Json::as_i64).unwrap_or(0);
        a.call_id = opt_str(&j, "call_id").map_err(ctx)?;
        a.outcome = opt_str(&j, "outcome").map_err(ctx)?;
        a.teacher = opt_str(&j, "teacher").map_err(ctx)?;
        if let Some(l) = j.get("quality_labels").and_then(Json::as_arr) {
            a.quality_labels = l
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
        }
        for p in j
            .get("parent_artifacts")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
        {
            let p = p
                .as_str()
                .ok_or_else(|| ctx("parent_artifacts holds a non-string".into()))?;
            if let Some(k) = p.strip_prefix('#') {
                let k: usize = k
                    .parse()
                    .map_err(|_| ctx(format!("bad parent reference `{p}`")))?;
                let parent = out
                    .get(k)
                    .ok_or_else(|| ctx(format!("parent `{p}` is not an earlier record")))?;
                a.parent_artifacts.push(parent.artifact_id.clone());
            } else {
                a.parent_artifacts.push(p.to_string());
            }
        }
        if let Some(v) = j.get("verification") {
            a.verification = Verification {
                status: Status::parse(v.str_at("status").unwrap_or("unknown")).map_err(ctx)?,
                verifier_command: v.str_at("verifier_command").map(str::to_string),
                verifier_setting: v.str_at("verifier_setting").unwrap_or("").to_string(),
                spec_hash: v.str_at("spec_hash").unwrap_or("").to_string(),
            };
        }
        let h = sha256_hex(content.as_bytes());
        a.transformation_history.push(Step {
            tool: INGEST_TOOL.into(),
            version: version.into(),
            before: h.clone(),
            after: h,
        });
        crate::catalog::apply::apply_one(&mut a, sources).map_err(ctx)?;
        a.seal();
        out.push(a);
    }
    Ok(out)
}

fn count_by_split(recs: &[Artifact]) -> Json {
    let mut o = Json::obj();
    for s in SPLITS {
        o = o.with(
            s,
            Json::Int(recs.iter().filter(|r| r.split == s).count() as i64),
        );
    }
    o
}

/// Records text in, compiled data out. Records are checked (ids match content, unique, known types) and given splits.
pub fn compile(input: &str, opts: &CompileOptions) -> Result<Compiled> {
    if !opts.sources.is_empty() && !opts.seal {
        return Err("--sources fills loose records: use it with --seal".into());
    }
    let mut records = if opts.seal {
        seal_loose_with(input, env!("CARGO_PKG_VERSION"), &opts.sources)?
    } else {
        read_records(input)?
    };
    if !opts.sources.is_empty()
        && !records.iter().any(|r| {
            r.transformation_history
                .iter()
                .any(|s| s.tool == crate::catalog::apply::RESOLVE_TOOL)
        })
    {
        return Err("--sources given but no record names a resolved source (set `repository` to e.g. hf:owner/name)".into());
    }
    for r in &records {
        if !r.id_ok() {
            return Err(format!(
                "record {} does not match its content hash (expected {})",
                r.artifact_id,
                r.compute_id()
            ));
        }
        if !r.type_known() {
            return Err(format!(
                "record {}: unknown artifact_type `{}`",
                r.artifact_id, r.artifact_type
            ));
        }
    }
    assign_splits(&mut records, &opts.split);
    let views = compile_views(&records)?;
    let rec_text: String = records
        .iter()
        .map(|r| format!("{}\n", r.to_line()))
        .collect();
    let mut toolchains: Vec<String> = records
        .iter()
        .map(|r| r.toolchain_digest.clone())
        .filter(|t| !t.is_empty())
        .collect();
    toolchains.sort();
    toolchains.dedup();
    let mut vj = Json::obj();
    for name in VIEW_NAMES {
        let body = view_text(views.rows(name));
        vj = vj.with(
            name,
            Json::obj()
                .with("file", Json::s(&format!("views/{name}.jsonl")))
                .with("rows", Json::Int(views.rows(name).len() as i64))
                .with("sha256", Json::s(&sha256_hex(body.as_bytes()))),
        );
    }
    let mut skipped = Json::obj();
    for (k, n) in &views.skipped {
        skipped = skipped.with(k, Json::Int(*n));
    }
    let manifest = Json::obj()
        .with("format", Json::s(FORMAT))
        .with("compiler_version", Json::s(env!("CARGO_PKG_VERSION")))
        .with("commit", Json::s(&opts.commit))
        .with("input_sha256", Json::s(&sha256_hex(input.as_bytes())))
        .with(
            "records",
            Json::obj()
                .with("file", Json::s("records.jsonl"))
                .with("count", Json::Int(records.len() as i64))
                .with("sha256", Json::s(&sha256_hex(rec_text.as_bytes()))),
        )
        .with(
            "split",
            Json::obj()
                .with("seed", Json::s(&opts.split.seed))
                .with(
                    "weights",
                    Json::Arr(
                        opts.split
                            .weights
                            .iter()
                            .map(|&w| Json::Int(i64::from(w)))
                            .collect(),
                    ),
                )
                .with("records", count_by_split(&records)),
        )
        .with(
            "tokenizer",
            Json::obj()
                .with("id", Json::s(chat::CHAT_TOKENIZER_ID))
                .with("sha256", Json::s(&chat::tokenizer_hash())),
        )
        .with("toolchain_digests", Json::strs(&toolchains))
        .with("views", vj)
        .with("skipped", skipped);
    // Only when sources were given, so manifests of runs without them keep their hash.
    let manifest = if opts.sources.is_empty() {
        manifest
    } else {
        manifest.with(
            "sources",
            crate::catalog::apply::manifest_sources(&opts.sources),
        )
    };
    let data_manifest_hash = sha256_hex(manifest.canonical().as_bytes());
    let manifest = manifest.with("data_manifest_hash", Json::s(&data_manifest_hash));
    Ok(Compiled {
        records,
        views,
        manifest,
        data_manifest_hash,
    })
}

#[must_use]
pub fn view_text(rows: &[Json]) -> String {
    rows.iter()
        .map(|r| format!("{}\n", r.canonical()))
        .collect()
}

/// Write `out/records.jsonl`, `out/views/NAME.jsonl`, `out/manifest.json`.
pub fn write(out: &Path, c: &Compiled) -> Result<()> {
    std::fs::create_dir_all(out.join("views"))
        .with_context(|| format!("create {}", out.display()))?;
    let rec_text: String = c
        .records
        .iter()
        .map(|r| format!("{}\n", r.to_line()))
        .collect();
    std::fs::write(out.join("records.jsonl"), rec_text).context("write records.jsonl")?;
    for name in VIEW_NAMES {
        std::fs::write(
            out.join("views").join(format!("{name}.jsonl")),
            view_text(c.views.rows(name)),
        )
        .with_context(|| format!("write view {name}"))?;
    }
    std::fs::write(
        out.join("lineage.json"),
        format!("{}\n", lineage_json(c).canonical()),
    )
    .context("write lineage.json")?;
    std::fs::write(
        out.join("manifest.json"),
        format!("{}\n", c.manifest.canonical()),
    )
    .context("write manifest.json")
}

/// The lineage entries a promotion candidate names: `data_manifest_sha256`, `tokenizer_sha256`, `commit` (as given to
/// `--commit`; the promotion gate wants 40 hex) and `toolchain_digest` (the single digest if the records agree on one,
/// else null, with all of them under `toolchain_digests`). Written beside the manifest, not inside it, because it
/// contains the manifest's own hash.
#[must_use]
pub fn lineage_json(c: &Compiled) -> Json {
    let digests: Vec<String> = match c.manifest.get("toolchain_digests").and_then(Json::as_arr) {
        Some(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        None => Vec::new(),
    };
    Json::obj()
        .with("data_manifest_sha256", Json::s(&c.data_manifest_hash))
        .with("tokenizer_sha256", Json::s(&chat::tokenizer_hash()))
        .with("commit", Json::s(c.manifest.str_at("commit").unwrap_or("")))
        .with(
            "toolchain_digest",
            if digests.len() == 1 {
                Json::s(&digests[0])
            } else {
                Json::Null
            },
        )
        .with("toolchain_digests", Json::strs(&digests))
}

/// The `compile` subcommand body.
pub fn run(input: &Path, out: &Path, opts: &CompileOptions) -> Result<()> {
    let text =
        std::fs::read_to_string(input).with_context(|| format!("read {}", input.display()))?;
    let c = compile(&text, opts)?;
    write(out, &c)?;
    eprintln!(
        "corpusforge compile: {} records -> {} raw_lm, {} linked, {} trajectories, {} instruction, {} preferences, {} tasks; splits {}; data manifest hash {}",
        c.records.len(),
        c.views.raw_lm.len(),
        c.views.linked.len(),
        c.views.trajectories.len(),
        c.views.instruction.len(),
        c.views.preferences.len(),
        c.views.tasks.len(),
        c.manifest.get("split").and_then(|s| s.get("records")).map(Json::canonical).unwrap_or_default(),
        c.data_manifest_hash
    );
    for (k, n) in &c.views.skipped {
        eprintln!("corpusforge compile: skipped {n}: {k}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::views::fixtures::corpus;
    use super::*;

    fn text(recs: &[Artifact]) -> String {
        recs.iter().map(|r| format!("{}\n", r.to_line())).collect()
    }

    #[test]
    fn compile_is_deterministic_and_manifest_hash_covers_the_views() {
        let input = text(&corpus(6));
        let a = compile(&input, &CompileOptions::default()).unwrap();
        let b = compile(&input, &CompileOptions::default()).unwrap();
        assert_eq!(a.data_manifest_hash, b.data_manifest_hash);
        let mut other = CompileOptions::default();
        other.split = SplitConfig::parse_weights("another-seed", "1:1:1").unwrap();
        assert_ne!(
            compile(&input, &other).unwrap().data_manifest_hash,
            a.data_manifest_hash
        );
        assert_eq!(
            a.manifest.str_at("data_manifest_hash"),
            Some(a.data_manifest_hash.as_str())
        );
        assert_eq!(
            a.manifest.get("tokenizer").unwrap().str_at("sha256"),
            Some(chat::tokenizer_hash().as_str())
        );
    }

    #[test]
    fn tampered_content_or_unknown_type_is_refused() {
        let mut recs = corpus(2);
        recs[0].content.push('!');
        assert!(compile(&text(&recs), &CompileOptions::default())
            .unwrap_err()
            .contains("content hash"));
        let mut recs = corpus(2);
        recs[0].artifact_type = "blob".into();
        recs[0].seal();
        assert!(compile(&text(&recs), &CompileOptions::default())
            .unwrap_err()
            .contains("unknown artifact_type"));
    }

    #[test]
    fn loose_input_is_sealed_with_an_ingest_step_and_hash_parent_references() {
        let loose = "{\"artifact_type\":\"instruction\",\"content\":\"Say hi\",\"project_family\":\"p\",\"source\":\"s\",\"repository\":\"r\",\"revision\":\"v\"}\n\
                     {\"artifact_type\":\"completion\",\"content\":\"hi\",\"project_family\":\"p\",\"parent_artifacts\":[\"#0\"]}\n";
        let c = compile(
            loose,
            &CompileOptions {
                seal: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert_eq!(c.records.len(), 2);
        assert_eq!(
            c.records[1].parent_artifacts,
            vec![c.records[0].artifact_id.clone()]
        );
        assert_eq!(c.records[0].transformation_history[0].tool, INGEST_TOOL);
        assert_eq!(c.views.instruction.len(), 1);
        assert!(seal_loose(
            "{\"artifact_type\":\"document\",\"content\":\"x\",\"parent_artifacts\":[\"#3\"]}",
            "1"
        )
        .is_err());
        assert!(seal_loose(
            "{\"artifact_type\":\"document\",\"content\":\"x\",\"bogus\":1}",
            "1"
        )
        .is_err());
    }

    #[test]
    fn writes_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("cf_compile_{}", std::process::id()));
        let c = compile(&text(&corpus(3)), &CompileOptions::default()).unwrap();
        write(&dir, &c).unwrap();
        let back =
            read_records(&std::fs::read_to_string(dir.join("records.jsonl")).unwrap()).unwrap();
        assert_eq!(back, c.records);
        assert!(dir.join("views/preferences.jsonl").exists());
        let lin = Json::parse(
            std::fs::read_to_string(dir.join("lineage.json"))
                .unwrap()
                .trim(),
        )
        .unwrap();
        assert_eq!(
            lin.str_at("data_manifest_sha256"),
            Some(c.data_manifest_hash.as_str())
        );
        assert_eq!(lin.str_at("toolchain_digest"), Some("tc-1"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
