//! Audit (h): synthetic-data lineage.
//!
//! A record is teacher-generated if it has a `teacher` field, the quality label `synthetic`, or a source starting with
//! `synthetic`. Each must carry a non-empty teacher id. Each is then checked against a named list of benchmark item
//! hashes (`--benchmarks FILE`, one entry per line, `name<TAB>sha256` or a bare sha256, `#` comments): the SHA-256 of
//! the normalised text (lowercased, whitespace collapsed, trimmed; see [`bench_hash`]) of the record, and of each of its
//! paragraphs of 40 or more characters, must not be on the list.
//!
//! Fail closed: synthetic examples with no benchmark list, or an empty one, fail. What it cannot catch: a benchmark item
//! that the teacher paraphrased, a list that omits the benchmark, or contamination of the teacher itself.

use super::{clip, Config, Input, Report};
use crate::compiler::KeyMap;
use crate::tokshard::sha256_hex;

const MIN_PARAGRAPH: usize = 40;

/// SHA-256 of the normalised text; the hash to put on a benchmark list for an item.
#[must_use]
pub fn bench_hash(text: &str) -> String {
    let norm = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    sha256_hex(norm.as_bytes())
}

/// A parsed benchmark list.
pub struct Benchmarks {
    map: KeyMap<String>,
    pub items: usize,
    pub names: Vec<String>,
}

impl Benchmarks {
    pub fn parse(text: &str) -> Result<Benchmarks, String> {
        let mut map = KeyMap::new();
        let mut items = 0;
        let mut names: Vec<String> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, hash) = match line.split_once('\t') {
                Some((a, b)) => (a.trim(), b.trim()),
                None => ("unnamed", line),
            };
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!(
                    "benchmark list line {}: `{}` is not a sha256",
                    n + 1,
                    clip(hash)
                ));
            }
            map.put(&hash.to_lowercase(), name.to_string());
            items += 1;
            if !names.iter().any(|x| x == name) {
                names.push(name.to_string());
            }
        }
        Ok(Benchmarks { map, items, names })
    }

    #[must_use]
    pub fn hit(&self, hash: &str) -> Option<&String> {
        self.map.get(hash)
    }
}

fn is_synthetic(a: &crate::compiler::record::Artifact) -> bool {
    a.teacher.is_some()
        || a.quality_labels.iter().any(|l| l == "synthetic")
        || a.source.starts_with("synthetic")
}

pub fn audit(inp: &Input, cfg: &Config) -> Report {
    let mut r = Report::new("synthetic");
    let synth: Vec<usize> = (0..inp.records.len())
        .filter(|&i| is_synthetic(&inp.records[i]))
        .collect();
    let mut no_teacher = 0;
    for &i in &synth {
        let a = &inp.records[i];
        if a.teacher.as_deref().is_none_or(|t| t.trim().is_empty()) {
            no_teacher += 1;
            r.example(format!(
                "{} {} is synthetic but names no teacher",
                a.artifact_type,
                clip(&a.artifact_id)
            ));
        }
    }
    r.count("records", inp.records.len());
    r.count("synthetic_records", synth.len());
    r.count("missing_teacher_id", no_teacher);
    let mut contaminated = 0;
    let mut checked = 0;
    let bench = match (&cfg.benchmarks, synth.is_empty()) {
        (None, true) => {
            r.note("no synthetic records, so no benchmark list was needed");
            None
        }
        (None, false) => {
            r.fail("synthetic records exist but no benchmark list was named (--benchmarks): contamination was not checked");
            None
        }
        (Some(p), _) => match std::fs::read_to_string(p)
            .map_err(|e| format!("read {}: {e}", p.display()))
            .and_then(|t| {
                r.inputs
                    .push(("benchmarks".into(), sha256_hex(t.as_bytes())));
                Benchmarks::parse(&t)
            }) {
            Ok(b) if b.items == 0 && !synth.is_empty() => {
                r.fail("the benchmark list is empty");
                Some(b)
            }
            Ok(b) => Some(b),
            Err(e) => {
                r.fail(&format!("benchmark list: {e}"));
                None
            }
        },
    };
    if let Some(b) = &bench {
        r.count("benchmark_items", b.items);
        r.note(&format!(
            "benchmarks named: {}",
            if b.names.is_empty() {
                "none".to_string()
            } else {
                b.names.join(", ")
            }
        ));
        for &i in &synth {
            let a = &inp.records[i];
            checked += 1;
            let mut hits: Vec<(String, String)> = Vec::new();
            if let Some(n) = b.hit(&bench_hash(&a.content)) {
                hits.push((n.clone(), "whole text".into()));
            }
            for para in a
                .content
                .split("\n\n")
                .filter(|p| p.trim().chars().count() >= MIN_PARAGRAPH)
            {
                if let Some(n) = b.hit(&bench_hash(para)) {
                    hits.push((n.clone(), format!("paragraph `{}`", clip(para))));
                }
            }
            if !hits.is_empty() {
                contaminated += 1;
                r.example(format!(
                    "{} {} matches benchmark {} ({})",
                    a.artifact_type,
                    clip(&a.artifact_id),
                    hits[0].0,
                    hits[0].1
                ));
            }
        }
    }
    r.count("checked_against_benchmarks", checked);
    r.count("contaminated", contaminated);
    if no_teacher > 0 {
        r.fail("teacher-generated examples without a teacher id");
    }
    if contaminated > 0 {
        r.fail("synthetic examples match benchmark items");
    }
    r.note("paraphrased benchmark items and lists that omit a benchmark are not detected");
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::{clean_input, input_of};
    use crate::compiler::views::fixtures::{base, corpus, prose};

    fn list_file(tag: &str, body: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("cf_bench_{}_{tag}", std::process::id()));
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn a_corpus_without_synthetic_records_passes_without_a_list() {
        let r = audit(&clean_input(), &Config::default());
        assert!(r.passed);
        assert_eq!(r.get("synthetic_records"), 0);
    }

    #[test]
    fn teacher_tagged_clean_examples_pass_with_a_list() {
        let mut recs = corpus(2);
        let mut s = base(
            "completion",
            &format!("a fresh synthetic answer {}", prose(8)),
            "sy",
            "projS",
            "",
            1,
            &[],
        );
        s.teacher = Some("teacher-model-v3".into());
        s.seal();
        recs.push(s);
        let p = list_file(
            "ok",
            &format!(
                "# comment\nmmlu\t{}\n",
                bench_hash("some benchmark question about ferns")
            ),
        );
        let r = audit(
            &input_of(&recs),
            &Config {
                benchmarks: Some(p.clone()),
                ..Config::default()
            },
        );
        assert!(r.passed, "{:?}", r.notes);
        assert_eq!(r.get("checked_against_benchmarks"), 1);
        std::fs::remove_file(p).ok();
    }

    #[test]
    fn a_missing_teacher_a_contaminated_example_and_a_missing_list_each_fail() {
        let q = "What is the capital of Australia? Answer with one city name only.";
        let mut recs = corpus(2);
        let mut leaked = base(
            "instruction",
            &format!("  {}\n", q.to_uppercase()),
            "sy2",
            "projS2",
            "",
            1,
            &[],
        );
        leaked.teacher = Some("t1".into());
        leaked.seal();
        let mut anon = base(
            "completion",
            &format!("synthetic with no teacher {}", prose(3)),
            "sy2",
            "projS2",
            "",
            2,
            &[],
        );
        anon.quality_labels = vec!["synthetic".into()];
        anon.seal();
        recs.extend([leaked, anon]);
        let inp = input_of(&recs);
        let p = list_file("bad", &format!("geoqa\t{}\n", bench_hash(q)));
        let r = audit(
            &inp,
            &Config {
                benchmarks: Some(p.clone()),
                ..Config::default()
            },
        );
        assert!(!r.passed);
        assert_eq!(
            r.get("contaminated"),
            1,
            "normalisation makes case and spacing irrelevant"
        );
        assert_eq!(r.get("missing_teacher_id"), 1);
        let none = audit(&inp, &Config::default());
        assert!(!none.passed && none.notes.iter().any(|n| n.contains("no benchmark list")));
        let empty = list_file("empty", "# nothing\n");
        assert!(
            !audit(
                &inp,
                &Config {
                    benchmarks: Some(empty.clone()),
                    ..Config::default()
                }
            )
            .passed
        );
        let malformed = list_file("mal", "geoqa\tnot-a-hash\n");
        assert!(
            !audit(
                &inp,
                &Config {
                    benchmarks: Some(malformed.clone()),
                    ..Config::default()
                }
            )
            .passed
        );
        for f in [p, empty, malformed] {
            std::fs::remove_file(f).ok();
        }
    }
}
