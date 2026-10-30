//! Audit (a): golden-record transformation tests.
//!
//! Runs the cleaning step over a fixture set (built-in, plus `NAME.in` / `NAME.golden` pairs from `--fixtures`) and
//! checks, for each: the output equals the golden bytes, cleaning is idempotent, and delimiter balance and JSON validity
//! are the same before and after. When a compiled directory is given it also checks that records whose history ends in
//! the cleaning step are fixed points of it.
//!
//! What it catches: a cleaner change that strips significant whitespace, rewrites quotes, drops non-ASCII text or breaks
//! balance on the fixtures. What it cannot: corruption that shows only on inputs unlike the fixtures. The fixtures are
//! small and hand-written, not a sample of the corpus.

use super::{clip, delimiter_problem, Config, Report};
use crate::compiler::clean::{clean_text, TOOL, VERSION};
use crate::compiler::json::Json;
use crate::compiler::record::Artifact;
use crate::{Context, Result};

/// One fixture: raw input, the exact expected output, and what syntax check applies.
pub struct Fixture {
    pub name: String,
    pub input: String,
    pub golden: String,
    /// `json`, `balanced` or `none`.
    pub syntax: &'static str,
}

fn fx(name: &str, input: &str, golden: &str, syntax: &'static str) -> Fixture {
    Fixture {
        name: name.into(),
        input: input.into(),
        golden: golden.into(),
        syntax,
    }
}

/// The built-in set. Each line of the table is a way a careless cleaner corrupts something.
#[must_use]
pub fn builtin() -> Vec<Fixture> {
    vec![
        fx(
            "rust-crlf",
            "fn main() {\r\n    println!(\"a(\");\r\n}\r\n",
            "fn main() {\n    println!(\"a(\");\n}\n",
            "balanced",
        ),
        fx(
            "json-crlf",
            "{\r\n  \"a\": [1, 2],\r\n  \"b\": \"x  \"\r\n}\r\n",
            "{\n  \"a\": [1, 2],\n  \"b\": \"x  \"\n}\n",
            "json",
        ),
        fx(
            "markdown-hard-break",
            "line one  \nline two\n",
            "line one  \nline two\n",
            "none",
        ),
        fx(
            "makefile-tabs",
            "all:\n\tcc -o x x.c\n",
            "all:\n\tcc -o x x.c\n",
            "none",
        ),
        fx(
            "multiline-string-trailing-space",
            "let s = \"a  \nb\";\n",
            "let s = \"a  \nb\";\n",
            "balanced",
        ),
        fx(
            "unicode-nfd-emoji-cjk",
            "cafe\u{301} 😀 日本語 ß\n",
            "cafe\u{301} 😀 日本語 ß\n",
            "none",
        ),
        fx("bom", "\u{feff}let x = 1;\n", "let x = 1;\n", "balanced"),
        fx("nul-and-controls", "a\0b\u{7}c\n", "abc\n", "none"),
        fx(
            "lean-comments-unicode",
            "theorem t (n : ℕ) : n = n := rfl -- (trivial\n",
            "theorem t (n : ℕ) : n = n := rfl -- (trivial\n",
            "balanced",
        ),
        fx(
            "patch-context-trailing-space",
            "@@ -1,2 +1,2 @@\n context \n-old\n+new\n",
            "@@ -1,2 +1,2 @@\n context \n-old\n+new\n",
            "none",
        ),
        fx("lone-cr", "a\rb\r\nc\n", "a\nb\nc\n", "none"),
        fx("empty", "", "", "none"),
    ]
}

fn json_canon(s: &str) -> Option<String> {
    Json::parse(s.trim()).ok().map(|j| j.canonical())
}

/// Load `NAME.in` / `NAME.golden` pairs from a directory, sorted by name. `syntax` is `none` for these.
pub fn load_dir(dir: &std::path::Path) -> Result<Vec<Fixture>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".in"))
                .map(str::to_string)
        })
        .collect();
    names.sort();
    let mut out = Vec::new();
    for n in names {
        let input = std::fs::read_to_string(dir.join(format!("{n}.in")))
            .with_context(|| format!("read {n}.in"))?;
        let golden = std::fs::read_to_string(dir.join(format!("{n}.golden")))
            .with_context(|| format!("fixture {n} has no {n}.golden"))?;
        out.push(Fixture {
            name: n,
            input,
            golden,
            syntax: "none",
        });
    }
    Ok(out)
}

/// Check `cleaner` against `fixtures`; fills `r`.
pub fn check_fixtures(cleaner: &dyn Fn(&str) -> String, fixtures: &[Fixture], r: &mut Report) {
    let (mut bad_golden, mut bad_idem, mut bad_syntax) = (0, 0, 0);
    for f in fixtures {
        let out = cleaner(&f.input);
        if out != f.golden {
            bad_golden += 1;
            r.example(format!(
                "{}: output differs from golden: got `{}`, want `{}`",
                f.name,
                clip(&out),
                clip(&f.golden)
            ));
        }
        if cleaner(&out) != out {
            bad_idem += 1;
            r.example(format!("{}: not idempotent", f.name));
        }
        let ok = match f.syntax {
            "json" => json_canon(&f.input).is_some() && json_canon(&f.input) == json_canon(&out),
            "balanced" => {
                delimiter_problem(&f.input).is_none() == delimiter_problem(&out).is_none()
            }
            _ => true,
        };
        if !ok {
            bad_syntax += 1;
            r.example(format!(
                "{}: {} check differs before and after cleaning",
                f.name, f.syntax
            ));
        }
    }
    r.count("fixtures", fixtures.len());
    r.count("golden_mismatches", bad_golden);
    r.count("not_idempotent", bad_idem);
    r.count("syntax_changed", bad_syntax);
    if bad_golden + bad_idem + bad_syntax > 0 {
        r.fail("the cleaner changed or corrupted a fixture");
    }
}

/// The audit with the real cleaner.
pub fn audit(records: Option<&[Artifact]>, cfg: &Config) -> Report {
    audit_with(&clean_text, records, cfg)
}

/// The audit with a stand-in cleaner (the tests use it to show a corrupting cleaner fails).
pub fn audit_with(
    cleaner: &dyn Fn(&str) -> String,
    records: Option<&[Artifact]>,
    cfg: &Config,
) -> Report {
    let mut r = Report::new("golden");
    let mut fixtures = builtin();
    if let Some(dir) = &cfg.fixtures {
        match load_dir(dir) {
            Ok(mut v) => fixtures.append(&mut v),
            Err(e) => r.fail(&format!("fixture directory: {e}")),
        }
    }
    check_fixtures(cleaner, &fixtures, &mut r);
    match records {
        None => {
            r.note("no compiled directory given: recorded data was not checked, only the fixtures")
        }
        Some(recs) => {
            let (mut cleaned, mut not_fixed) = (0, 0);
            for a in recs {
                let last_clean = a
                    .transformation_history
                    .last()
                    .is_some_and(|s| s.tool == TOOL && s.version == VERSION);
                if last_clean {
                    cleaned += 1;
                    if cleaner(&a.content) != a.content {
                        not_fixed += 1;
                        r.example(format!(
                            "record {} claims {TOOL} v{VERSION} last but cleaning changes it",
                            clip(&a.artifact_id)
                        ));
                    }
                }
            }
            r.count("records_cleaned", cleaned);
            r.count("records_not_fixed_points", not_fixed);
            if not_fixed > 0 {
                r.fail("records marked as cleaned are not fixed points of the cleaner");
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::clean_input;

    #[test]
    fn the_real_cleaner_passes_the_fixture_set() {
        let r = audit(None, &Config::default());
        assert!(r.passed, "{:?}", r.examples);
        assert_eq!(r.get("fixtures"), builtin().len() as i64);
    }

    #[test]
    fn a_cleaner_that_strips_trailing_whitespace_and_normalises_unicode_fails() {
        let bad = |s: &str| {
            clean_text(s)
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
                + if s.ends_with('\n') { "\n" } else { "" }
        };
        let r = audit_with(&bad, None, &Config::default());
        assert!(!r.passed);
        assert!(
            r.get("golden_mismatches") >= 3,
            "markdown, string literal and patch fixtures all break"
        );
        let drops_non_ascii = |s: &str| {
            clean_text(s)
                .chars()
                .filter(char::is_ascii)
                .collect::<String>()
        };
        assert!(!audit_with(&drops_non_ascii, None, &Config::default()).passed);
    }

    #[test]
    fn a_cleaner_that_breaks_balance_fails_the_syntax_check() {
        let eats_brace = |s: &str| clean_text(s).replacen('}', "", 1);
        let mut r = Report::new("golden");
        check_fixtures(&eats_brace, &builtin(), &mut r);
        assert!(!r.passed);
        assert!(r.get("syntax_changed") >= 1);
    }

    #[test]
    fn records_claiming_to_be_cleaned_must_be_fixed_points() {
        let mut inp = clean_input();
        // fixture records record the cleaning step last; their content has no CR, so they pass
        assert!(audit(Some(&inp.records), &Config::default()).passed);
        inp.records[0].content.push('\r');
        let r = audit(Some(&inp.records), &Config::default());
        assert!(!r.passed);
        assert_eq!(r.get("records_not_fixed_points"), 1);
    }

    #[test]
    fn fixture_directory_pairs_are_added_and_a_missing_golden_fails_closed() {
        let dir = std::env::temp_dir().join(format!("cf_golden_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.in"), "x\r\n").unwrap();
        std::fs::write(dir.join("a.golden"), "x\n").unwrap();
        let cfg = Config {
            fixtures: Some(dir.clone()),
            ..Config::default()
        };
        let r = audit(None, &cfg);
        assert!(r.passed);
        assert_eq!(r.get("fixtures"), builtin().len() as i64 + 1);
        std::fs::write(dir.join("b.in"), "y").unwrap();
        assert!(!audit(None, &cfg).passed);
        std::fs::remove_dir_all(&dir).ok();
    }
}
