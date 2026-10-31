//! Data-quality gate 1: lineage, provenance, split and leakage audits over a compiled directory.
//!
//! Each audit is a function from the loaded [`Input`] to a [`Report`]; the subcommand prints `PASS` or `FAIL` with the
//! counts and a few examples and writes the report as JSON with `all_passed`, `audit_version` and the hashes of the
//! inputs it read. Audits fail closed: a missing or tampered input, an unparsable line, a hash that does not match the
//! manifest, or a check that could not run is a FAIL, never a skipped PASS.
//!
//! * [`golden`]: cleaning does not corrupt syntax (fixture round trip).
//! * [`tokenize`]: bytes -> tokens -> bytes, Unicode, special-token ambiguity.
//! * [`provenance`]: every example resolves to a source and a consistent transformation history.
//! * [`family`]: no near-duplicate across train/validation/test (MinHash), no family straddling splits.
//! * [`leakage`]: a task's input holds neither its own final answer nor a later artifact of its session.
//! * [`replay`]: recorded verification outcomes re-run for a sample; no command means `unreplayable`, never a pass.
//! * [`truncation`]: examples cut mid-tool-call, without a final answer, or with unbalanced delimiters.
//! * [`synthetic`]: teacher-generated examples name the teacher and are checked against benchmark item hashes.

pub mod family;
pub mod golden;
pub mod leakage;
pub mod provenance;
pub mod replay;
pub mod synthetic;
pub mod tokenize;
pub mod truncation;

use std::path::{Path, PathBuf};

use crate::compiler::build::view_text;
use crate::compiler::json::Json;
use crate::compiler::record::{read_records, Artifact};
use crate::compiler::views::{Views, VIEW_NAMES};
use crate::tokshard::sha256_hex;
use crate::{Context, Result};

pub const AUDIT_VERSION: &str = "1";
/// Names accepted by [`run_named`], in the order `all` runs them.
pub const NAMES: [&str; 8] = [
    "golden",
    "tokenize",
    "provenance",
    "family-split",
    "leakage",
    "replay",
    "truncation",
    "synthetic",
];
/// Examples kept per report.
const MAX_EXAMPLES: usize = 10;

/// Knobs shared by the audits. Defaults are the stated thresholds in `docs/AUDITS.md`.
#[derive(Clone, Debug)]
pub struct Config {
    /// Replay at most this many claims (0 = all).
    pub sample: usize,
    pub seed: String,
    /// Permit running recorded verifier commands (they execute arbitrary shell from the data).
    pub allow_exec: bool,
    pub timeout_secs: u64,
    /// Replay: allowed number of verified claims without a command.
    pub max_unreplayable: usize,
    /// Family audit: estimated Jaccard at or above which a cross-split pair fails.
    pub min_similarity: f64,
    /// Leakage audit: word n-gram size and the containment fraction at or above which a solution counts as leaked.
    pub ngram: usize,
    pub containment: f64,
    /// Synthetic audit: file of benchmark item hashes (`name<TAB>sha256` or bare sha256 per line).
    pub benchmarks: Option<PathBuf>,
    /// Golden audit: directory of `NAME.in` / `NAME.golden` pairs added to the built-in set.
    pub fixtures: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            sample: 50,
            seed: "corpusforge-audit-v1".into(),
            allow_exec: false,
            timeout_secs: 60,
            max_unreplayable: 0,
            min_similarity: 0.8,
            ngram: 8,
            containment: 0.8,
            benchmarks: None,
            fixtures: None,
        }
    }
}

/// What an audit found.
#[derive(Clone, Debug)]
pub struct Report {
    pub name: String,
    pub passed: bool,
    pub counts: Vec<(String, i64)>,
    pub metrics: Vec<(String, f64)>,
    pub examples: Vec<String>,
    pub notes: Vec<String>,
    pub inputs: Vec<(String, String)>,
}

impl Report {
    #[must_use]
    pub fn new(name: &str) -> Report {
        Report {
            name: name.to_string(),
            passed: true,
            counts: Vec::new(),
            metrics: Vec::new(),
            examples: Vec::new(),
            notes: Vec::new(),
            inputs: Vec::new(),
        }
    }

    pub fn count(&mut self, k: &str, v: usize) {
        self.counts.push((k.to_string(), v as i64));
    }

    pub fn metric(&mut self, k: &str, v: f64) {
        self.metrics.push((k.to_string(), v));
    }

    /// Keeps the first few; the count is the number found, not the number kept.
    pub fn example(&mut self, s: String) {
        if self.examples.len() < MAX_EXAMPLES {
            self.examples.push(s);
        }
    }

    pub fn note(&mut self, s: &str) {
        self.notes.push(s.to_string());
    }

    /// Record a failure reason (and fail).
    pub fn fail(&mut self, why: &str) {
        self.passed = false;
        self.notes.push(format!("FAIL: {why}"));
    }

    /// A report for an audit that could not run.
    #[must_use]
    pub fn failed_to_run(name: &str, why: &str) -> Report {
        let mut r = Report::new(name);
        r.fail(&format!("could not run: {why}"));
        r
    }

    #[must_use]
    pub fn get(&self, k: &str) -> i64 {
        self.counts
            .iter()
            .find(|(x, _)| x == k)
            .map_or(0, |(_, v)| *v)
    }

    #[must_use]
    pub fn to_json(&self) -> Json {
        let mut counts = Json::obj();
        for (k, v) in &self.counts {
            counts = counts.with(k, Json::Int(*v));
        }
        let mut metrics = Json::obj();
        for (k, v) in &self.metrics {
            metrics = metrics.with(k, Json::Num(*v));
        }
        let mut inputs = Json::obj();
        for (k, v) in &self.inputs {
            inputs = inputs.with(k, Json::s(v));
        }
        Json::obj()
            .with("audit", Json::s(&self.name))
            .with("audit_version", Json::s(AUDIT_VERSION))
            .with("all_passed", Json::Bool(self.passed))
            .with("counts", counts)
            .with("metrics", metrics)
            .with("examples", Json::strs(&self.examples))
            .with("notes", Json::strs(&self.notes))
            .with("input_hashes", inputs)
    }

    /// `PASS name: k=v ...` then examples and notes.
    pub fn print(&self) {
        let mut line = format!(
            "{} {}:",
            if self.passed { "PASS" } else { "FAIL" },
            self.name
        );
        for (k, v) in &self.counts {
            line.push_str(&format!(" {k}={v}"));
        }
        for (k, v) in &self.metrics {
            line.push_str(&format!(" {k}={v:.4}"));
        }
        println!("{line}");
        for e in &self.examples {
            println!("  example: {e}");
        }
        for n in &self.notes {
            println!("  note: {n}");
        }
    }
}

/// A compiled directory, loaded and checked against its manifest.
#[derive(Debug)]
pub struct Input {
    pub dir: PathBuf,
    pub records: Vec<Artifact>,
    pub views: Views,
    pub manifest: Json,
    /// `(file, sha256)` of everything read.
    pub hashes: Vec<(String, String)>,
}

fn parse_rows(text: &str, name: &str) -> Result<Vec<Json>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        out.push(Json::parse(line).with_context(|| format!("view {name} line {}", n + 1))?);
    }
    Ok(out)
}

impl Input {
    /// Read `dir/manifest.json`, `records.jsonl` and every view, and refuse anything whose hash differs from the
    /// manifest or whose `data_manifest_hash` is not the hash of the rest of the manifest.
    pub fn load(dir: &Path) -> Result<Input> {
        let read = |rel: &str| {
            std::fs::read_to_string(dir.join(rel))
                .with_context(|| format!("read {}", dir.join(rel).display()))
        };
        let mtext = read("manifest.json")?;
        let manifest = Json::parse(mtext.trim()).context("manifest.json")?;
        let mut hashes = vec![("manifest.json".to_string(), sha256_hex(mtext.as_bytes()))];
        let claimed = manifest
            .str_at("data_manifest_hash")
            .ok_or("manifest has no data_manifest_hash")?
            .to_string();
        let mut body = manifest.clone();
        if let Json::Obj(o) = &mut body {
            o.retain(|(k, _)| k != "data_manifest_hash");
        }
        if sha256_hex(body.canonical().as_bytes()) != claimed {
            return Err(
                "manifest.json does not hash to its data_manifest_hash (edited after compile)"
                    .into(),
            );
        }
        let rtext = read("records.jsonl")?;
        let rsha = sha256_hex(rtext.as_bytes());
        if manifest.get("records").and_then(|r| r.str_at("sha256")) != Some(rsha.as_str()) {
            return Err("records.jsonl does not match the hash in manifest.json".into());
        }
        hashes.push(("records.jsonl".into(), rsha));
        let records = read_records(&rtext)?;
        let mut views = Views::default();
        for name in VIEW_NAMES {
            let rel = format!("views/{name}.jsonl");
            let text = read(&rel)?;
            let sha = sha256_hex(text.as_bytes());
            let want = manifest
                .get("views")
                .and_then(|v| v.get(name))
                .and_then(|v| v.str_at("sha256"));
            if want != Some(sha.as_str()) {
                return Err(format!("{rel} does not match the hash in manifest.json"));
            }
            hashes.push((rel, sha));
            let rows = parse_rows(&text, name)?;
            match name {
                "raw_lm" => views.raw_lm = rows,
                "linked" => views.linked = rows,
                "trajectories" => views.trajectories = rows,
                "instruction" => views.instruction = rows,
                "preferences" => views.preferences = rows,
                _ => views.tasks = rows,
            }
        }
        hashes.push(("data_manifest_hash".into(), claimed));
        Ok(Input {
            dir: dir.to_path_buf(),
            records,
            views,
            manifest,
            hashes,
        })
    }

    /// An in-memory input for tests and library callers: no files, hashes of the serialised content.
    pub fn from_compiled(c: &crate::compiler::build::Compiled) -> Input {
        let mut hashes = vec![(
            "records.jsonl".to_string(),
            sha256_hex(
                c.records
                    .iter()
                    .map(|r| format!("{}\n", r.to_line()))
                    .collect::<String>()
                    .as_bytes(),
            ),
        )];
        for name in VIEW_NAMES {
            hashes.push((
                format!("views/{name}.jsonl"),
                sha256_hex(view_text(c.views.rows(name)).as_bytes()),
            ));
        }
        hashes.push(("data_manifest_hash".into(), c.data_manifest_hash.clone()));
        Input {
            dir: PathBuf::new(),
            records: c.records.clone(),
            views: Views {
                raw_lm: c.views.raw_lm.clone(),
                linked: c.views.linked.clone(),
                trajectories: c.views.trajectories.clone(),
                instruction: c.views.instruction.clone(),
                preferences: c.views.preferences.clone(),
                tasks: c.views.tasks.clone(),
                skipped: c.views.skipped.clone(),
            },
            manifest: c.manifest.clone(),
            hashes,
        }
    }

    /// Index of the record with `id`, by linear scan over a lookup built once by the caller when it matters.
    #[must_use]
    pub fn index(&self) -> crate::compiler::KeyMap<usize> {
        let mut m = crate::compiler::KeyMap::new();
        for (i, r) in self.records.iter().enumerate() {
            m.put(&r.artifact_id, i);
        }
        m
    }

    fn stamp(&self, r: &mut Report) {
        r.inputs = self.hashes.clone();
    }
}

/// The text of a trajectory row's segments: `(role, artifact_id, artifact_type, timestamp, text, call_id)`.
pub struct SegView<'a> {
    pub role: &'a str,
    pub artifact_id: &'a str,
    pub artifact_type: &'a str,
    pub timestamp: i64,
    pub text: &'a str,
    pub call_id: Option<&'a str>,
}

/// Segments of a trajectory row; `Err` if the row is malformed.
pub fn segments_of(row: &Json) -> Result<Vec<SegView<'_>>> {
    let arr = row
        .get("segments")
        .and_then(Json::as_arr)
        .ok_or("trajectory row without segments")?;
    arr.iter()
        .map(|s| {
            Ok(SegView {
                role: s.str_at("role").ok_or("segment without role")?,
                artifact_id: s
                    .str_at("artifact_id")
                    .ok_or("segment without artifact_id")?,
                artifact_type: s
                    .str_at("artifact_type")
                    .ok_or("segment without artifact_type")?,
                timestamp: s
                    .get("timestamp")
                    .and_then(Json::as_i64)
                    .ok_or("segment without timestamp")?,
                text: s.str_at("text").ok_or("segment without text")?,
                call_id: s.str_at("call_id"),
            })
        })
        .collect()
}

/// First unbalanced or unterminated delimiter in code-like text, as a description. Skips double-quoted strings,
/// `//` and `--` line comments, `/* */` block comments and Rust-style char literals; an apostrophe that is not a char
/// literal (a lifetime, a contraction) is ignored. A heuristic: it cannot see raw strings, heredocs or nested comments.
pub fn delimiter_problem(text: &str) -> Option<String> {
    let c: Vec<char> = text.chars().collect();
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '"' => {
                let start = i;
                i += 1;
                loop {
                    match c.get(i) {
                        None => {
                            return Some(format!("unterminated string starting at char {start}"))
                        }
                        Some('\\') => i += 2,
                        Some('"') => break,
                        Some(_) => i += 1,
                    }
                }
            }
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '-' if c.get(i + 1) == Some(&'-') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                let start = i;
                i += 2;
                while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                    i += 1;
                }
                if i + 1 >= c.len() {
                    return Some(format!(
                        "unterminated block comment starting at char {start}"
                    ));
                }
                i += 2;
                continue;
            }
            '\'' => {
                if c.get(i + 1) != Some(&'\\') && c.get(i + 2) == Some(&'\'') {
                    i += 3;
                    continue;
                }
                if c.get(i + 1) == Some(&'\\') && c.get(i + 3) == Some(&'\'') {
                    i += 4;
                    continue;
                }
            }
            '(' | '[' | '{' => stack.push((c[i], i)),
            ')' | ']' | '}' => {
                let want = match c[i] {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                match stack.pop() {
                    Some((o, _)) if o == want => {}
                    Some((o, at)) => {
                        return Some(format!(
                            "`{}` at char {i} closes `{o}` opened at char {at}",
                            c[i]
                        ))
                    }
                    None => return Some(format!("`{}` at char {i} has no opener", c[i])),
                }
            }
            _ => {}
        }
        i += 1;
    }
    stack
        .pop()
        .map(|(o, at)| format!("`{o}` opened at char {at} is never closed"))
}

/// Shorten text for an example line.
#[must_use]
pub fn clip(s: &str) -> String {
    let one: String = s.chars().map(|c| if c == '\n' { ' ' } else { c }).collect();
    if one.chars().count() > 70 {
        format!("{}...", one.chars().take(70).collect::<String>())
    } else {
        one
    }
}

/// Run the named audit over the compiled directory `dir`.
pub fn run_audit(name: &str, input: &Result<Input>, cfg: &Config) -> Report {
    if name == "golden" {
        // The golden audit needs no compiled data; when it is there, the data is checked too.
        return match input {
            Ok(i) => {
                let mut r = golden::audit(Some(&i.records), cfg);
                i.stamp(&mut r);
                r
            }
            Err(_) => golden::audit(None, cfg),
        };
    }
    let inp = match input {
        Ok(i) => i,
        Err(e) => return Report::failed_to_run(name, e),
    };
    let mut r = match name {
        "tokenize" => tokenize::audit(inp),
        "provenance" => provenance::audit(inp),
        "family-split" => family::audit(inp, cfg),
        "leakage" => leakage::audit(inp, cfg),
        "replay" => replay::audit(inp, cfg),
        "truncation" => truncation::audit(inp),
        "synthetic" => synthetic::audit(inp, cfg),
        other => return Report::failed_to_run(other, "unknown audit"),
    };
    inp.stamp(&mut r);
    r
}

/// The subcommand body: run `name` (or `all`), print, write `report` (default `dir/audit-NAME.json`). Returns whether
/// everything passed.
pub fn run_named(name: &str, dir: &Path, report: Option<&Path>, cfg: &Config) -> Result<bool> {
    let input = Input::load(dir);
    let names: Vec<&str> = if name == "all" {
        NAMES.to_vec()
    } else {
        vec![name]
    };
    if name != "all" && !NAMES.contains(&name) {
        return Err(format!(
            "unknown audit `{name}` (one of {} or all)",
            NAMES.join(", ")
        ));
    }
    let mut all = true;
    let mut combined = Vec::new();
    for n in names {
        let r = run_audit(n, &input, cfg);
        r.print();
        all &= r.passed;
        if name != "all" {
            let path =
                report.map_or_else(|| dir.join(format!("audit-{n}.json")), Path::to_path_buf);
            std::fs::write(&path, format!("{}\n", r.to_json().canonical()))
                .with_context(|| format!("write {}", path.display()))?;
        } else {
            let path = dir.join(format!("audit-{n}.json"));
            std::fs::write(&path, format!("{}\n", r.to_json().canonical()))
                .with_context(|| format!("write {}", path.display()))?;
        }
        combined.push(r.to_json());
    }
    if name == "all" {
        let path = report.map_or_else(|| dir.join("audit-all.json"), Path::to_path_buf);
        let j = Json::obj()
            .with("audit", Json::s("all"))
            .with("audit_version", Json::s(AUDIT_VERSION))
            .with("all_passed", Json::Bool(all))
            .with("reports", Json::Arr(combined));
        std::fs::write(&path, format!("{}\n", j.canonical()))
            .with_context(|| format!("write {}", path.display()))?;
    }
    println!("{} audit {}", if all { "PASS" } else { "FAIL" }, name);
    Ok(all)
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::compiler::build::{compile, CompileOptions};
    use crate::compiler::views::fixtures::corpus;

    pub fn input_of(recs: &[Artifact]) -> Input {
        let text: String = recs.iter().map(|r| format!("{}\n", r.to_line())).collect();
        Input::from_compiled(&compile(&text, &CompileOptions::default()).unwrap())
    }

    pub fn clean_input() -> Input {
        input_of(&corpus(8))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiter_scanner_handles_strings_comments_and_char_literals() {
        assert_eq!(
            delimiter_problem(
                "fn f(a: &str) -> char { if a == \"}\" { '(' } else { '\\'' } } // )\n"
            ),
            None
        );
        assert_eq!(
            delimiter_problem("theorem t : a = b := by simp -- (\n"),
            None
        );
        assert!(delimiter_problem("fn f() { let x = (1, 2;\n}")
            .unwrap()
            .contains("closes"));
        assert!(delimiter_problem("fn f() {")
            .unwrap()
            .contains("never closed"));
        assert!(delimiter_problem("let s = \"abc")
            .unwrap()
            .contains("unterminated string"));
        assert!(delimiter_problem("}").unwrap().contains("no opener"));
        assert!(delimiter_problem("/* x").unwrap().contains("block comment"));
        assert_eq!(
            delimiter_problem("fn f<'a>(x: &'a str) -> &'a str { x }"),
            None
        );
    }

    #[test]
    fn report_json_has_the_gate_fields_and_failure_to_load_is_a_fail() {
        let mut r = Report::new("x");
        r.count("n", 3);
        let j = r.to_json();
        assert_eq!(j.get("all_passed").and_then(Json::as_bool), Some(true));
        assert_eq!(j.str_at("audit_version"), Some(AUDIT_VERSION));
        let bad = Report::failed_to_run("provenance", "nope");
        assert!(!bad.passed);
        let missing: Result<Input> = Input::load(Path::new("/nonexistent/cf"));
        assert!(!run_audit("provenance", &missing, &Config::default()).passed);
        assert!(!run_audit("leakage", &missing, &Config::default()).passed);
    }

    #[test]
    fn load_refuses_a_tampered_compiled_directory() {
        use crate::compiler::build::{compile, write, CompileOptions};
        use crate::compiler::views::fixtures::corpus;
        let dir = std::env::temp_dir().join(format!("cf_audit_load_{}", std::process::id()));
        let text: String = corpus(3)
            .iter()
            .map(|r| format!("{}\n", r.to_line()))
            .collect();
        let c = compile(&text, &CompileOptions::default()).unwrap();
        write(&dir, &c).unwrap();
        assert!(Input::load(&dir).is_ok());
        let p = dir.join("views/instruction.jsonl");
        let body = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, body.replacen("Write solve", "Write SOLVE", 1)).unwrap();
        assert!(Input::load(&dir)
            .unwrap_err()
            .contains("does not match the hash"));
        std::fs::write(&p, body).unwrap();
        let m = std::fs::read_to_string(dir.join("manifest.json")).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            m.replace("\"commit\":\"\"", "\"commit\":\"x\""),
        )
        .unwrap();
        assert!(Input::load(&dir)
            .unwrap_err()
            .contains("data_manifest_hash"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
