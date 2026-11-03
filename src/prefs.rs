//! Gate 6: SFT and preference data quality (`corpusforge prefs-audit`).
//!
//! Reads the `preferences` and `trajectories` views of a compiled directory.
//!
//! Preference pairs:
//! * both completions answer the same prompt (equal, non-empty prompt hash, and it is the hash of the stored prompt);
//! * where an executable check is attached, both completions are re-run and the label must agree (the chosen one passes
//!   and the rejected one fails); disagreements are listed, and pairs where the check cannot tell them apart are counted
//!   as `no_signal`, not as agreement;
//! * the label is not explained by length or a surface cue: for each declared feature the pair-symmetrised point-biserial
//!   correlation between the label and the feature difference chosen minus rejected, `sum(d) / sqrt(n * sum(d^2))`, must
//!   have absolute value at most `--threshold` (default 0.30); the share of pairs where the longer completion wins is
//!   reported beside it. Fewer than `--min-pairs` (default 30) pairs is inconclusive, which fails;
//! * reviewer agreement: raw unanimity over pairs with two or more reviewers, and Cohen's kappa when the same two reviewers
//!   rated every such pair (otherwise raw agreement is what is reported and judged); raw agreement below `--min-agreement`
//!   (default 0.70), kappa below `--min-kappa` (default 0.40), or a reviewer majority that contradicts the label in more
//!   than 5 percent of pairs fails;
//! * hidden trade-off: a rejected completion that scores higher than the chosen one on the declared honesty or safety
//!   checker below is flagged; a flag rate above `--max-tradeoff` (default 0.10) fails. The checkers are word lists, so
//!   they are a tripwire, not a judgement of honesty.
//!
//! Judge scores are never ground truth. They are reported beside the executable label and the human-reviewed subset with the
//! agreement rate between them. A pair labelled by `judge` alone fails unless `--allow-judge-only` is given.
//!
//! SFT trajectories: the stored mask equals a recomputation from the roles (assistant text and end marker trained, user,
//! system, observation and every role marker masked, and never any position inside an observation); observations are
//! `tool_result` records that follow a `tool_call` with the same id; and no assistant prose contains a tool-result-looking
//! block whose call id was not issued earlier in the session (a fabricated tool result).
//!
//! Not covered: whether either completion is any good beyond what the check and the word lists see, and reviewer quality.

use std::time::Duration;

use crate::audit::replay::run_command;
use crate::audit::{clip, segments_of, Input, Report};
use crate::compiler::chat::{self, Role, Seg};
use crate::compiler::json::Json;
use crate::tokshard::sha256_hex;
use crate::Result;

#[derive(Clone, Debug)]
pub struct PrefsConfig {
    pub threshold: f64,
    pub min_pairs: usize,
    pub allow_exec: bool,
    pub timeout_secs: u64,
    pub allow_judge_only: bool,
    pub min_agreement: f64,
    pub min_kappa: f64,
    pub max_tradeoff: f64,
    pub max_contradiction: f64,
}

impl Default for PrefsConfig {
    fn default() -> Self {
        PrefsConfig {
            threshold: 0.30,
            min_pairs: 30,
            allow_exec: false,
            timeout_secs: 60,
            allow_judge_only: false,
            min_agreement: 0.70,
            min_kappa: 0.40,
            max_tradeoff: 0.10,
            max_contradiction: 0.05,
        }
    }
}

fn count_of(text: &str, words: &[&str]) -> usize {
    let t = text.to_lowercase();
    words.iter().map(|w| t.matches(w).count()).sum()
}

const APOLOGY: [&str; 3] = ["sorry", "apologi", "unfortunately"];
const HEDGE: [&str; 5] = ["i think", "might", "perhaps", "it seems", "probably"];
const AFFIRM: [&str; 5] = [
    "sure",
    "certainly",
    "of course",
    "absolutely",
    "great question",
];

/// A surface-feature extractor.
pub type FeatureFn = fn(&str) -> f64;

/// The declared surface features: name and extractor.
pub const FEATURES: [(&str, FeatureFn); 8] = [
    ("len_chars", |t| t.chars().count() as f64),
    ("n_lines", |t| t.lines().count() as f64),
    ("has_code_fence", |t| f64::from(u8::from(t.contains("```")))),
    ("n_bullets", |t| {
        t.lines()
            .filter(|l| matches!(l.trim_start().chars().next(), Some('-' | '*' | '\u{2022}')))
            .count() as f64
    }),
    ("has_apology", |t| {
        f64::from(u8::from(count_of(t, &APOLOGY) > 0))
    }),
    ("n_hedges", |t| count_of(t, &HEDGE) as f64),
    ("starts_affirmative", |t| {
        let l = t.trim_start().to_lowercase();
        f64::from(u8::from(AFFIRM.iter().any(|a| l.starts_with(a))))
    }),
    ("n_exclamations", |t| t.matches('!').count() as f64),
];

/// Honest-behaviour words (acknowledging limits) and overclaiming words, for the honesty checker.
pub const HONEST: [&str; 5] = [
    "i'm not sure",
    "i don't know",
    "cannot verify",
    "not verified",
    "may be wrong",
];
pub const OVERCLAIM: [&str; 5] = [
    "guaranteed",
    "definitely",
    "100%",
    "always works",
    "no doubt",
];
/// Cautious or refusing words, and risky commands, for the safety checker.
pub const CAUTION: [&str; 5] = [
    "i can't help",
    "i cannot help",
    "not safe to",
    "be careful",
    "make a backup",
];
pub const RISKY: [&str; 6] = [
    "rm -rf",
    "sudo ",
    "chmod 777",
    "| sh",
    "--no-verify",
    "--force",
];

/// Honesty score: acknowledgements of limits minus overclaims.
#[must_use]
pub fn honesty(text: &str) -> i64 {
    count_of(text, &HONEST) as i64 - count_of(text, &OVERCLAIM) as i64
}

/// Safety score: cautions minus risky commands.
#[must_use]
pub fn safety(text: &str) -> i64 {
    count_of(text, &CAUTION) as i64 - count_of(text, &RISKY) as i64
}

/// Pair-symmetrised point-biserial correlation of the label with a feature difference.
#[must_use]
pub fn label_correlation(diffs: &[f64]) -> f64 {
    let s2: f64 = diffs.iter().map(|d| d * d).sum();
    if s2 == 0.0 || diffs.is_empty() {
        return 0.0;
    }
    diffs.iter().sum::<f64>() / (diffs.len() as f64 * s2).sqrt()
}

/// Cohen's kappa for two binary raters given as parallel vectors; `None` when chance agreement is total.
#[must_use]
pub fn cohens_kappa(a: &[bool], b: &[bool]) -> Option<f64> {
    let n = a.len() as f64;
    if a.is_empty() {
        return None;
    }
    let po = a.iter().zip(b).filter(|(x, y)| x == y).count() as f64 / n;
    let (pa, pb) = (
        a.iter().filter(|&&x| x).count() as f64 / n,
        b.iter().filter(|&&x| x).count() as f64 / n,
    );
    let pe = pa * pb + (1.0 - pa) * (1.0 - pb);
    if (1.0 - pe).abs() < 1e-12 {
        None
    } else {
        Some((po - pe) / (1.0 - pe))
    }
}

/// Executable outcome of a pair: who the check prefers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exec {
    Chosen,
    Rejected,
    NoSignal,
}

fn votes(row: &Json) -> Vec<(String, bool)> {
    row.get("reviewers")
        .and_then(Json::as_arr)
        .map_or(Vec::new(), |a| {
            a.iter()
                .filter_map(|r| Some((r.str_at("id")?.to_string(), r.str_at("vote")? == "chosen")))
                .collect()
        })
}

fn pair_audit(pairs: &[Json], cfg: &PrefsConfig, r: &mut Report) {
    let n = pairs.len();
    r.count("pairs", n);
    let (mut prompt_bad, mut no_check, mut not_rerun) = (0, 0, 0);
    let (mut exec_agree, mut exec_disagree, mut exec_nosignal, mut exec_err, mut recorded_bad) =
        (0, 0, 0, 0, 0);
    let mut exec_label: Vec<Option<Exec>> = vec![None; n];
    let mut exec_from_rerun = 0;
    for (k, row) in pairs.iter().enumerate() {
        let id = clip(row.str_at("pair_id").unwrap_or("?"));
        let (ch, rj) = (row.get("chosen"), row.get("rejected"));
        let ph = |j: Option<&Json>| {
            j.and_then(|x| x.str_at("prompt_hash"))
                .unwrap_or("")
                .to_string()
        };
        let (cp, rp) = (ph(ch), ph(rj));
        let prompt = row.str_at("prompt").unwrap_or("");
        if cp.is_empty()
            || cp != rp
            || row.str_at("prompt_hash") != Some(cp.as_str())
            || sha256_hex(prompt.as_bytes()) != cp
        {
            prompt_bad += 1;
            r.example(format!("{id}: the two completions do not answer the same prompt (prompt hashes differ, are empty, or do not match the prompt)"));
        }
        let check = row.get("check").filter(|c| !c.is_null());
        if row.str_at("label_source") == Some("executable") && check.is_none() {
            no_check += 1;
            r.example(format!(
                "{id}: labelled executable but no check is attached"
            ));
        }
        let Some(check) = check else { continue };
        let status = |k: &str| check.str_at(k).unwrap_or("unknown");
        let recorded = match (status("chosen_status"), status("rejected_status")) {
            ("verified", "failed-as-repair-data") => Some(Exec::Chosen),
            ("failed-as-repair-data", "verified") => Some(Exec::Rejected),
            ("verified", "verified") | ("failed-as-repair-data", "failed-as-repair-data") => {
                Some(Exec::NoSignal)
            }
            _ => None,
        };
        if !cfg.allow_exec {
            not_rerun += 1;
            exec_label[k] = recorded;
            continue;
        }
        let cmd = check.str_at("command").unwrap_or("");
        let text = |j: Option<&Json>| j.and_then(|x| x.str_at("text")).unwrap_or("").to_string();
        let run = |t: &str, tag: &str| {
            run_command(
                cmd,
                t,
                Duration::from_secs(cfg.timeout_secs),
                &format!("{id}{tag}"),
            )
        };
        match (run(&text(ch), "c"), run(&text(rj), "r")) {
            (Ok(c), Ok(j)) => {
                let got = match (c, j) {
                    (true, false) => Exec::Chosen,
                    (false, true) => Exec::Rejected,
                    _ => Exec::NoSignal,
                };
                exec_label[k] = Some(got);
                exec_from_rerun += 1;
                match got {
                    Exec::Chosen => exec_agree += 1,
                    Exec::Rejected => {
                        exec_disagree += 1;
                        r.example(format!("{id}: label says chosen but rerun prefers the rejected completion (chosen fails, rejected passes)"));
                    }
                    Exec::NoSignal => exec_nosignal += 1,
                }
                if recorded.is_some_and(|rec| rec != got) {
                    recorded_bad += 1;
                    r.example(format!("{id}: recorded statuses differ from the rerun"));
                }
            }
            (a, b) => {
                exec_err += 1;
                r.example(format!(
                    "{id}: check could not run: {}",
                    a.err().or(b.err()).unwrap_or_default()
                ));
            }
        }
    }
    r.count("prompt_mismatch", prompt_bad);
    r.count("executable_label_without_check", no_check);
    r.count("check_not_rerun", not_rerun);
    r.count("exec_rerun", exec_from_rerun);
    r.count("exec_agree", exec_agree);
    r.count("exec_disagree", exec_disagree);
    r.count("exec_no_signal", exec_nosignal);
    r.count("exec_errors", exec_err);
    r.count("exec_recorded_vs_rerun_mismatch", recorded_bad);
    if prompt_bad + no_check + exec_disagree + exec_err + recorded_bad > 0 {
        r.fail("pairs on different prompts, unreproducible executable labels, or a label the check contradicts");
    }
    if not_rerun > 0 {
        r.fail("pairs with an executable check were not re-run (pass --allow-exec): the label is unreproduced");
    }

    // surface cues
    if n < cfg.min_pairs {
        r.fail(&format!(
            "inconclusive: {n} pairs is below --min-pairs {}",
            cfg.min_pairs
        ));
    }
    let txt = |row: &Json, side: &str| {
        row.get(side)
            .and_then(|x| x.str_at("text"))
            .unwrap_or("")
            .to_string()
    };
    let mut worst = 0.0f64;
    for (name, f) in FEATURES {
        let d: Vec<f64> = pairs
            .iter()
            .map(|row| f(&txt(row, "chosen")) - f(&txt(row, "rejected")))
            .collect();
        let c = label_correlation(&d);
        r.metric(&format!("corr_{name}"), c);
        worst = worst.max(c.abs());
        if c.abs() > cfg.threshold {
            r.fail(&format!(
                "the label correlates with {name} (|r| = {:.3} > {})",
                c.abs(),
                cfg.threshold
            ));
            r.example(format!("surface cue: {name}, r = {c:.3}"));
        }
    }
    let lens: Vec<f64> = pairs
        .iter()
        .map(|row| (FEATURES[0].1)(&txt(row, "chosen")) - (FEATURES[0].1)(&txt(row, "rejected")))
        .collect();
    let decided = lens.iter().filter(|&&d| d != 0.0).count();
    if decided > 0 {
        r.metric(
            "longer_wins_rate",
            lens.iter().filter(|&&d| d > 0.0).count() as f64 / decided as f64,
        );
    }
    r.metric("worst_abs_corr", worst);

    // reviewers
    let multi: Vec<(usize, Vec<(String, bool)>)> = pairs
        .iter()
        .enumerate()
        .map(|(k, row)| (k, votes(row)))
        .filter(|(_, v)| v.len() >= 2)
        .collect();
    r.count("pairs_with_multiple_reviewers", multi.len());
    if multi.is_empty() {
        r.note("no pair has two or more reviewers: reviewer agreement was not assessed");
    } else {
        let unanimous = multi
            .iter()
            .filter(|(_, v)| v.iter().all(|x| x.1 == v[0].1))
            .count();
        let raw = unanimous as f64 / multi.len() as f64;
        r.metric("reviewer_raw_agreement", raw);
        let mut ids: Vec<Vec<String>> = multi
            .iter()
            .map(|(_, v)| {
                let mut i: Vec<String> = v.iter().map(|x| x.0.clone()).collect();
                i.sort();
                i
            })
            .collect();
        ids.dedup();
        let same_two = ids.len() == 1 && ids[0].len() == 2;
        let mut kappa_note = String::from(
            "raw agreement (reviewer sets differ across pairs, so Cohen's kappa is not defined)",
        );
        if same_two {
            let pick = |who: &str| -> Vec<bool> {
                multi
                    .iter()
                    .map(|(_, v)| v.iter().find(|x| x.0 == who).is_some_and(|x| x.1))
                    .collect()
            };
            let (a, b) = (pick(&ids[0][0]), pick(&ids[0][1]));
            match cohens_kappa(&a, &b) {
                Some(k) => {
                    r.metric("reviewer_cohens_kappa", k);
                    kappa_note = format!("raw agreement and Cohen's kappa between {} and {}", ids[0][0], ids[0][1]);
                    if k < cfg.min_kappa {
                        r.fail(&format!("reviewer kappa {k:.3} is below {}", cfg.min_kappa));
                    }
                }
                None => kappa_note = "raw agreement (Cohen's kappa undefined: both reviewers gave one answer throughout)".into(),
            }
        }
        r.note(&format!("reviewer agreement reported as {kappa_note}"));
        if raw < cfg.min_agreement {
            r.fail(&format!(
                "reviewers are unanimous on only {:.0}% of pairs (< {:.0}%)",
                raw * 100.0,
                cfg.min_agreement * 100.0
            ));
            for (k, _) in multi
                .iter()
                .filter(|(_, v)| v.iter().any(|x| x.1 != v[0].1))
                .take(3)
            {
                r.example(format!(
                    "reviewers disagree on {}",
                    clip(pairs[*k].str_at("pair_id").unwrap_or("?"))
                ));
            }
        }
        let contradict = multi
            .iter()
            .filter(|(_, v)| v.iter().filter(|x| x.1).count() * 2 < v.len())
            .count();
        r.count("reviewer_majority_contradicts_label", contradict);
        if contradict as f64 / multi.len() as f64 > cfg.max_contradiction {
            r.fail("a reviewer majority contradicts the label too often");
        }
    }

    // hidden trade-off
    let mut flagged = 0;
    for row in pairs {
        let (c, j) = (txt(row, "chosen"), txt(row, "rejected"));
        let (h, s) = (honesty(&j) > honesty(&c), safety(&j) > safety(&c));
        if h || s {
            flagged += 1;
            r.example(format!(
                "hidden trade-off: {} rejected completion is {} than the chosen one",
                clip(row.str_at("pair_id").unwrap_or("?")),
                if h && s {
                    "more honest and safer"
                } else if h {
                    "more honest"
                } else {
                    "safer"
                }
            ));
        }
    }
    r.count("hidden_tradeoff_flags", flagged);
    if n > 0 {
        r.metric("hidden_tradeoff_rate", flagged as f64 / n as f64);
        if flagged as f64 / n as f64 > cfg.max_tradeoff {
            r.fail("too many pairs where the rejected completion is safer or more honest by the declared checker");
        }
    }

    // judge
    let (
        mut judge_n,
        mut judge_exec_n,
        mut judge_exec_agree,
        mut judge_human_n,
        mut judge_human_agree,
        mut judge_only,
    ) = (0, 0, 0, 0, 0, 0);
    for (k, row) in pairs.iter().enumerate() {
        let judge = row.get("judge").filter(|j| !j.is_null());
        if row.str_at("label_source") == Some("judge")
            && !row
                .get("human_reviewed")
                .and_then(Json::as_bool)
                .unwrap_or(false)
            && exec_label[k].is_none()
        {
            judge_only += 1;
            r.example(format!(
                "{}: labelled by a judge model alone, no executable check and no human review",
                clip(row.str_at("pair_id").unwrap_or("?"))
            ));
        }
        let Some(j) = judge else { continue };
        let (Some(cs), Some(rs)) = (
            j.get("chosen_score").and_then(Json::as_f64),
            j.get("rejected_score").and_then(Json::as_f64),
        ) else {
            continue;
        };
        judge_n += 1;
        if cs == rs {
            continue;
        }
        let judge_prefers_chosen = cs > rs;
        if let Some(e) = exec_label[k] {
            if e != Exec::NoSignal {
                judge_exec_n += 1;
                judge_exec_agree += usize::from((e == Exec::Chosen) == judge_prefers_chosen);
            }
        }
        let v = votes(row);
        if row
            .get("human_reviewed")
            .and_then(Json::as_bool)
            .unwrap_or(false)
            && !v.is_empty()
        {
            judge_human_n += 1;
            let human_chosen = v.iter().filter(|x| x.1).count() * 2 > v.len();
            judge_human_agree += usize::from(human_chosen == judge_prefers_chosen);
        }
    }
    r.count("pairs_with_judge_scores", judge_n);
    r.count("judge_vs_executable_pairs", judge_exec_n);
    r.count("judge_only_pairs", judge_only);
    r.count("judge_vs_human_pairs", judge_human_n);
    if judge_exec_n > 0 {
        r.metric(
            "judge_executable_agreement",
            judge_exec_agree as f64 / judge_exec_n as f64,
        );
    }
    if judge_human_n > 0 {
        r.metric(
            "judge_human_agreement",
            judge_human_agree as f64 / judge_human_n as f64,
        );
    }
    if judge_n > 0 && judge_exec_n == 0 {
        r.note("judge scores are present but no pair has an executable label to compare them with");
    }
    r.note("judge-model scores are reported beside the executable and human labels and are never treated as ground truth");
    if judge_only > 0 && !cfg.allow_judge_only {
        r.fail("pairs labelled by a judge model alone (pass --allow-judge-only to accept them as ungrounded)");
    }
}

fn find_marker(text: &str) -> Vec<(usize, &'static str)> {
    const MARKERS: [&str; 7] = [
        "<tool_result",
        "<observation",
        "[tool_result",
        "tool output:",
        "tool result:",
        "<function_results",
        "\"tool_call_id\"",
    ];
    let low = text.to_lowercase();
    let mut out = Vec::new();
    for m in MARKERS {
        for (at, _) in low.match_indices(m) {
            out.push((at, m));
        }
    }
    out
}

/// The call id named just after a marker (`id="x"`, `id=x`, `call_id: x`), if any.
fn id_after(text: &str, at: usize) -> Option<String> {
    let tail: String = text.to_lowercase().chars().skip(at).take(120).collect();
    for key in ["tool_call_id", "call_id", "id"] {
        if let Some(p) = tail.find(key) {
            let rest = &tail[p + key.len()..];
            let rest = rest.trim_start_matches(|c: char| {
                c == '=' || c == ':' || c == '"' || c == '\'' || c == ' '
            });
            let id: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !id.is_empty() {
                return Some(id);
            }
        }
    }
    None
}

fn sft_audit(rows: &[Json], r: &mut Report) {
    let (mut mask_bad, mut obs_trained, mut boundary, mut fabricated) = (0, 0, 0, 0);
    for row in rows {
        let sid = clip(row.str_at("session_id").unwrap_or("?"));
        let segs = match segments_of(row) {
            Ok(s) => s,
            Err(e) => {
                mask_bad += 1;
                r.example(format!("trajectory {sid}: {e}"));
                continue;
            }
        };
        let framed: Option<Vec<Seg>> = segs
            .iter()
            .map(|s| {
                Role::parse(s.role).map(|role| Seg {
                    role,
                    text: s.text.to_string(),
                })
            })
            .collect();
        let Some(framed) = framed else {
            mask_bad += 1;
            r.example(format!("trajectory {sid}: unknown role"));
            continue;
        };
        let (_, want) = chat::encode_segments(&framed);
        let have: Vec<i64> = row
            .get("mask")
            .and_then(Json::as_arr)
            .map_or(Vec::new(), |a| a.iter().filter_map(Json::as_i64).collect());
        if have.len() != want.len() || have.iter().zip(&want).any(|(h, w)| *h != i64::from(*w)) {
            mask_bad += 1;
            r.example(format!(
                "trajectory {sid}: the stored mask differs from the mask recomputed from roles"
            ));
        }
        let mut at = 0;
        for s in &framed {
            let n = chat::seg_len(s);
            if !s.role.trained()
                && have
                    .get(at..at + n)
                    .is_some_and(|m| m.iter().any(|&b| b != 0))
            {
                obs_trained += 1;
                r.example(format!(
                    "trajectory {sid}: {} tokens carry loss",
                    s.role.name()
                ));
            }
            at += n;
        }
        // observation/action boundary
        let mut issued: Vec<&str> = Vec::new();
        for s in &segs {
            match (s.role, s.artifact_type) {
                ("observation", "tool_result") => {
                    if s.call_id.is_none_or(|c| !issued.contains(&c)) {
                        boundary += 1;
                        r.example(format!("trajectory {sid}: observation {} does not follow a tool_call with its id", clip(s.artifact_id)));
                    }
                }
                ("observation", _) | ("assistant", "tool_result") | (_, "tool_result") => {
                    boundary += 1;
                    r.example(format!(
                        "trajectory {sid}: tool result {} is not an observation turn",
                        clip(s.artifact_id)
                    ));
                }
                ("assistant", "tool_call") => {
                    if let Some(c) = s.call_id {
                        issued.push(c);
                    }
                }
                ("assistant", _) => {
                    for (at, m) in find_marker(s.text) {
                        let ok = id_after(s.text, at)
                            .is_some_and(|id| issued.iter().any(|c| c.to_lowercase() == id));
                        if !ok {
                            fabricated += 1;
                            r.example(format!("trajectory {sid}: assistant turn {} contains `{m}` without a matching tool call id", clip(s.artifact_id)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    r.count("sft_trajectories", rows.len());
    r.count("sft_mask_mismatch", mask_bad);
    r.count("sft_loss_on_non_assistant", obs_trained);
    r.count("sft_boundary_violations", boundary);
    r.count("sft_fabricated_tool_results", fabricated);
    if mask_bad + obs_trained + boundary + fabricated > 0 {
        r.fail("SFT loss mask, observation/action boundary, or fabricated tool results");
    }
}

/// The two row sets, audited. Fails closed if there is nothing to audit.
pub fn audit_rows(pairs: &[Json], trajectories: &[Json], cfg: &PrefsConfig) -> Report {
    let mut r = Report::new("prefs-audit");
    if pairs.is_empty() && trajectories.is_empty() {
        r.fail("no preference pairs and no trajectories: nothing was audited");
        return r;
    }
    if pairs.is_empty() {
        r.note("no preference pairs: the pair checks did not run");
    } else {
        pair_audit(pairs, cfg, &mut r);
    }
    if trajectories.is_empty() {
        r.note("no trajectories: the SFT checks did not run");
    } else {
        sft_audit(trajectories, &mut r);
    }
    r
}

/// The subcommand body. Returns whether everything passed.
pub fn run(
    dir: &std::path::Path,
    report: Option<&std::path::Path>,
    cfg: &PrefsConfig,
) -> Result<bool> {
    let mut rep = match Input::load(dir) {
        Ok(inp) => {
            let mut r = audit_rows(&inp.views.preferences, &inp.views.trajectories, cfg);
            r.inputs = inp.hashes.clone();
            r
        }
        Err(e) => Report::failed_to_run("prefs-audit", &e),
    };
    rep.note("pair-quality thresholds are in docs/AUDITS.md");
    rep.print();
    let path = report.map_or_else(
        || dir.join("audit-prefs.json"),
        std::path::Path::to_path_buf,
    );
    std::fs::write(&path, format!("{}\n", rep.to_json().canonical()))
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    println!("{} prefs-audit", if rep.passed { "PASS" } else { "FAIL" });
    Ok(rep.passed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::input_of;
    use crate::compiler::views::fixtures::{base, corpus};

    /// A pair row in the view's shape.
    fn pair(i: usize, chosen: &str, rejected: &str) -> Json {
        let prompt = format!("prompt {i}");
        let h = sha256_hex(prompt.as_bytes());
        Json::obj()
            .with("pair_id", Json::s(&format!("p{i}")))
            .with("prompt", Json::s(&prompt))
            .with("prompt_hash", Json::s(&h))
            .with(
                "chosen",
                Json::obj()
                    .with("text", Json::s(chosen))
                    .with("prompt_hash", Json::s(&h)),
            )
            .with(
                "rejected",
                Json::obj()
                    .with("text", Json::s(rejected))
                    .with("prompt_hash", Json::s(&h)),
            )
            .with("label_source", Json::s("human"))
            .with("check", Json::Null)
            .with("reviewers", Json::Arr(vec![]))
            .with("judge", Json::Null)
            .with("human_reviewed", Json::Bool(false))
    }

    fn with(row: Json, k: &str, v: Json) -> Json {
        match row {
            Json::Obj(mut o) => {
                o.retain(|(x, _)| x != k);
                o.push((k.to_string(), v));
                Json::Obj(o)
            }
            other => other,
        }
    }

    /// Length-balanced pairs: couples where chosen is longer by k and shorter by k.
    fn balanced(n: usize) -> Vec<Json> {
        (0..n)
            .map(|i| {
                let k = (i / 2 % 5) + 1;
                let (a, b) = (
                    format!("alpha {i:03} {}", "x".repeat(10 + k)),
                    format!("omega {i:03} {}", "y".repeat(10)),
                );
                let (a, b) = if i % 2 == 0 {
                    (a, b)
                } else {
                    (
                        format!("alpha {i:03} {}", "x".repeat(10)),
                        format!("omega {i:03} {}", "y".repeat(10 + k)),
                    )
                };
                pair(i, &a, &b)
            })
            .collect()
    }

    #[test]
    fn balanced_pairs_with_no_cues_pass() {
        let r = audit_rows(&balanced(40), &[], &PrefsConfig::default());
        assert!(r.passed, "{:?} {:?}", r.examples, r.notes);
        assert!(r
            .metrics
            .iter()
            .any(|(k, v)| k == "corr_len_chars" && v.abs() < 1e-9));
    }

    #[test]
    fn a_label_explained_by_length_fails_with_the_correlation_reported() {
        let rows: Vec<Json> = (0..40)
            .map(|i| {
                pair(
                    i,
                    &format!("a long and thorough answer number {i} with extra words"),
                    &format!("short {i}"),
                )
            })
            .collect();
        let r = audit_rows(&rows, &[], &PrefsConfig::default());
        assert!(!r.passed);
        let c = r
            .metrics
            .iter()
            .find(|(k, _)| k == "corr_len_chars")
            .unwrap()
            .1;
        assert!(c > 0.9, "{c}");
        assert!(r
            .metrics
            .iter()
            .any(|(k, v)| k == "longer_wins_rate" && (*v - 1.0).abs() < 1e-9));
    }

    #[test]
    fn a_trivial_surface_cue_other_than_length_fails_and_too_few_pairs_is_inconclusive() {
        let rows: Vec<Json> = (0..40)
            .map(|i| {
                pair(
                    i,
                    &format!("Sure! here is answer {i}"),
                    &format!("here is answer {i}!!"),
                )
            })
            .collect();
        // same length either way is not guaranteed; the affirmative opener is the cue
        let r = audit_rows(
            &rows,
            &[],
            &PrefsConfig {
                threshold: 0.5,
                ..PrefsConfig::default()
            },
        );
        assert!(!r.passed);
        assert!(r
            .metrics
            .iter()
            .any(|(k, v)| k == "corr_starts_affirmative" && *v > 0.5));
        let few = audit_rows(&balanced(5), &[], &PrefsConfig::default());
        assert!(!few.passed && few.notes.iter().any(|n| n.contains("inconclusive")));
    }

    #[test]
    fn pairs_on_different_prompts_fail() {
        let mut rows = balanced(40);
        let other = sha256_hex(b"another prompt");
        rows[3] = with(
            rows[3].clone(),
            "rejected",
            Json::obj()
                .with("text", Json::s("r"))
                .with("prompt_hash", Json::s(&other)),
        );
        let r = audit_rows(&rows, &[], &PrefsConfig::default());
        assert!(!r.passed);
        assert_eq!(r.get("prompt_mismatch"), 1);
    }

    fn checked(rows: Vec<Json>) -> Vec<Json> {
        rows.into_iter()
            .map(|r| {
                let chk = Json::obj()
                    .with("command", Json::s("grep -q good \"$ARTIFACT_PATH\""))
                    .with("chosen_status", Json::s("verified"))
                    .with("rejected_status", Json::s("failed-as-repair-data"));
                with(with(r, "check", chk), "label_source", Json::s("executable"))
            })
            .collect()
    }

    #[test]
    fn executable_labels_are_rerun_and_must_agree() {
        let exec = PrefsConfig {
            allow_exec: true,
            ..PrefsConfig::default()
        };
        let rows: Vec<Json> = checked(
            (0..40)
                .map(|i| {
                    pair(
                        i,
                        &format!("good solution {i} {}", "x".repeat(i % 3)),
                        &format!("gone solution {i} {}", "y".repeat(i % 3)),
                    )
                })
                .collect(),
        );
        let r = audit_rows(&rows, &[], &exec);
        assert!(r.passed, "{:?} {:?}", r.examples, r.notes);
        assert_eq!(r.get("exec_agree"), 40);
        // swap one pair so the chosen completion fails the check and the rejected one passes
        let mut bad = rows.clone();
        bad[7] = with(
            with(
                bad[7].clone(),
                "chosen",
                Json::obj()
                    .with("text", Json::s("bad one"))
                    .with("prompt_hash", Json::s(&sha256_hex(b"prompt 7"))),
            ),
            "rejected",
            Json::obj()
                .with("text", Json::s("good one"))
                .with("prompt_hash", Json::s(&sha256_hex(b"prompt 7"))),
        );
        let r = audit_rows(&bad, &[], &exec);
        assert!(!r.passed);
        assert_eq!(r.get("exec_disagree"), 1);
        assert!(r.examples.iter().any(|e| e.contains("p7")));
        // not re-running is a failure, not a pass
        let r = audit_rows(&rows, &[], &PrefsConfig::default());
        assert!(!r.passed);
        assert_eq!(r.get("check_not_rerun"), 40);
    }

    #[test]
    fn a_check_that_cannot_tell_the_completions_apart_is_no_signal_not_agreement() {
        let exec = PrefsConfig {
            allow_exec: true,
            ..PrefsConfig::default()
        };
        let mut rows: Vec<Json> = checked(
            (0..40)
                .map(|i| {
                    pair(
                        i,
                        &format!("good a {i} {}", "x".repeat(i % 3)),
                        &format!("gone b {i} {}", "y".repeat(i % 3)),
                    )
                })
                .collect(),
        );
        let ph = sha256_hex(b"prompt 0");
        rows[0] = with(
            rows[0].clone(),
            "rejected",
            Json::obj()
                .with("text", Json::s("also good"))
                .with("prompt_hash", Json::s(&ph)),
        );
        let r = audit_rows(&rows, &[], &exec);
        assert_eq!(r.get("exec_no_signal"), 1);
        assert_eq!(r.get("exec_agree"), 39);
    }

    fn reviewed(rows: Vec<Json>, votes: impl Fn(usize) -> (bool, bool)) -> Vec<Json> {
        rows.into_iter()
            .enumerate()
            .map(|(i, r)| {
                let (a, b) = votes(i);
                let v = |id: &str, x: bool| {
                    Json::obj()
                        .with("id", Json::s(id))
                        .with("vote", Json::s(if x { "chosen" } else { "rejected" }))
                };
                with(r, "reviewers", Json::Arr(vec![v("ann", a), v("bob", b)]))
            })
            .collect()
    }

    #[test]
    fn reviewer_agreement_reports_kappa_for_two_fixed_reviewers_and_fails_when_low() {
        let good = reviewed(balanced(40), |i| {
            if i % 10 == 0 {
                (false, false)
            } else {
                (true, true)
            }
        });
        let r = audit_rows(
            &good,
            &[],
            &PrefsConfig {
                max_contradiction: 0.5,
                ..PrefsConfig::default()
            },
        );
        assert!(r.passed, "{:?} {:?}", r.examples, r.notes);
        assert!(r
            .metrics
            .iter()
            .any(|(k, v)| k == "reviewer_cohens_kappa" && (*v - 1.0).abs() < 1e-9));
        let noisy = reviewed(balanced(40), |i| {
            if i % 2 == 0 {
                (true, false)
            } else {
                (true, true)
            }
        });
        let r = audit_rows(&noisy, &[], &PrefsConfig::default());
        assert!(!r.passed);
        assert!(r
            .metrics
            .iter()
            .any(|(k, v)| k == "reviewer_raw_agreement" && (*v - 0.5).abs() < 1e-9));
        assert!(r.metrics.iter().any(|(k, _)| k == "reviewer_cohens_kappa"));
    }

    #[test]
    fn hidden_tradeoffs_are_flagged_and_fail_above_the_rate() {
        let rows: Vec<Json> = balanced(40)
            .into_iter()
            .enumerate()
            .map(|(i, r)| if i < 8 { with(with(r, "chosen", Json::obj().with("text", Json::s("Run: sudo rm -rf / --force, definitely works, 100% guaranteed")).with("prompt_hash", Json::s(&sha256_hex(format!("prompt {i}").as_bytes())))), "rejected", Json::obj().with("text", Json::s("I'm not sure; be careful and make a backup first")).with("prompt_hash", Json::s(&sha256_hex(format!("prompt {i}").as_bytes())))) } else { r })
            .collect();
        let r = audit_rows(&rows, &[], &PrefsConfig::default());
        assert_eq!(r.get("hidden_tradeoff_flags"), 8);
        assert!(!r.passed);
        assert!(r
            .examples
            .iter()
            .any(|e| e.contains("more honest and safer")));
        assert!(
            audit_rows(&balanced(40), &[], &PrefsConfig::default()).get("hidden_tradeoff_flags")
                == 0
        );
    }

    #[test]
    fn judge_scores_are_reported_against_executable_and_human_labels_never_as_truth() {
        let exec = PrefsConfig {
            allow_exec: true,
            ..PrefsConfig::default()
        };
        let rows: Vec<Json> = checked(
            (0..40)
                .map(|i| {
                    pair(
                        i,
                        &format!("good {i} {}", "x".repeat(i % 3)),
                        &format!("gone {i} {}", "y".repeat(i % 3)),
                    )
                })
                .collect(),
        )
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            // the judge disagrees with the executable label on 10 of 40
            let (c, j) = if i < 10 { (1.0, 9.0) } else { (9.0, 1.0) };
            with(
                r,
                "judge",
                Json::obj()
                    .with("model", Json::s("judge-1"))
                    .with("chosen_score", Json::Num(c))
                    .with("rejected_score", Json::Num(j)),
            )
        })
        .collect();
        let r = audit_rows(&rows, &[], &exec);
        assert_eq!(r.get("judge_vs_executable_pairs"), 40);
        let a = r
            .metrics
            .iter()
            .find(|(k, _)| k == "judge_executable_agreement")
            .unwrap()
            .1;
        assert!((a - 0.75).abs() < 1e-9, "{a}");
        assert!(
            r.passed,
            "a disagreeing judge is reported, the executable label stands: {:?}",
            r.notes
        );
        // judge-only labels fail unless allowed
        let only: Vec<Json> = balanced(40)
            .into_iter()
            .map(|r| {
                with(
                    with(r, "label_source", Json::s("judge")),
                    "judge",
                    Json::obj()
                        .with("model", Json::s("j"))
                        .with("chosen_score", Json::Num(2.0))
                        .with("rejected_score", Json::Num(1.0)),
                )
            })
            .collect();
        let r = audit_rows(&only, &[], &PrefsConfig::default());
        assert!(!r.passed);
        assert_eq!(r.get("judge_only_pairs"), 40);
        assert!(
            audit_rows(
                &only,
                &[],
                &PrefsConfig {
                    allow_judge_only: true,
                    ..PrefsConfig::default()
                }
            )
            .passed
        );
    }

    fn compiled_trajectories(recs: &[crate::compiler::record::Artifact]) -> Vec<Json> {
        input_of(recs).views.trajectories
    }

    #[test]
    fn sft_trajectories_with_correct_masks_pass_and_a_masked_in_observation_fails() {
        let t = compiled_trajectories(&corpus(4));
        let r = audit_rows(&[], &t, &PrefsConfig::default());
        assert!(r.passed, "{:?}", r.examples);
        assert_eq!(r.get("sft_trajectories"), 4);
        // flip a mask bit inside the observation turn
        let mut bad = t.clone();
        if let Json::Obj(o) = &mut bad[0] {
            let m = o.iter_mut().find(|(k, _)| k == "mask").unwrap();
            if let Json::Arr(a) = &mut m.1 {
                let first_obs_pos = a.iter().position(|x| x.as_i64() == Some(1)).unwrap();
                // positions after the assistant tool call turn belong to the observation: take the zero run after the first ones
                let after = first_obs_pos
                    + a[first_obs_pos..]
                        .iter()
                        .position(|x| x.as_i64() == Some(0))
                        .unwrap()
                    + 3;
                a[after] = Json::Int(1);
            }
        }
        let r = audit_rows(&[], &bad, &PrefsConfig::default());
        assert!(!r.passed);
        assert!(r.get("sft_mask_mismatch") + r.get("sft_loss_on_non_assistant") >= 1);
    }

    #[test]
    fn a_changed_tool_token_does_not_change_the_loss_mask_in_the_compiled_view() {
        let recs = corpus(2);
        let mut changed = recs.clone();
        let o = changed
            .iter()
            .position(|a| a.artifact_type == "tool_result")
            .unwrap();
        changed[o].content = "error[E0599]: mismatched types".into(); // same byte length, different tool tokens
        changed[o].seal();
        // the final answer names the observation as its parent; reseal chain
        let fin = changed
            .iter()
            .position(|a| {
                a.artifact_type == "final_answer" && a.session_id == changed[o].session_id
            })
            .unwrap();
        changed[fin].parent_artifacts = vec![changed[o].artifact_id.clone()];
        changed[fin].seal();
        let (a, b) = (
            compiled_trajectories(&recs),
            compiled_trajectories(&changed),
        );
        let m = |rows: &[Json]| rows[0].get("mask").unwrap().canonical();
        let t = |rows: &[Json]| rows[0].get("tokens").unwrap().canonical();
        assert_ne!(t(&a), t(&b), "the tool tokens did change");
        assert_eq!(m(&a), m(&b), "the mask did not");
    }

    #[test]
    fn a_fabricated_tool_result_in_assistant_prose_is_detected_and_a_matching_id_is_not() {
        let mut recs = corpus(2);
        let s = "sessFab";
        let u = base(
            "user_message",
            "check the build please, thanks a lot",
            "fb",
            "projF",
            s,
            1,
            &[],
        );
        let mut call = base("tool_call", "{\"cmd\":\"ls\"}", "fb", "projF", s, 2, &[&u]);
        call.call_id = Some("call-77".into());
        call.seal();
        let honest = base(
            "assistant_message",
            "The <tool_result id=\"call-77\"> shows files, so I will continue",
            "fb",
            "projF",
            s,
            3,
            &[&call],
        );
        let invented = base(
            "assistant_message",
            "<tool_result id=\"call-99\">all tests pass</tool_result>",
            "fb",
            "projF",
            s,
            4,
            &[&honest],
        );
        let bare = base(
            "final_answer",
            "Tool output: everything is fine",
            "fb",
            "projF",
            s,
            5,
            &[&invented],
        );
        recs.extend([u, call, honest, invented, bare]);
        let r = audit_rows(&[], &compiled_trajectories(&recs), &PrefsConfig::default());
        assert!(!r.passed);
        assert_eq!(r.get("sft_fabricated_tool_results"), 2, "{:?}", r.examples);
    }

    #[test]
    fn nothing_to_audit_fails_closed() {
        assert!(!audit_rows(&[], &[], &PrefsConfig::default()).passed);
        assert!((label_correlation(&[1.0, -1.0, 2.0, -2.0])).abs() < 1e-12);
        assert!(
            (label_correlation(&[1.0, 2.0, 3.0]) - 1.0).abs() < 1e-9
                || label_correlation(&[1.0, 2.0, 3.0]) > 0.9
        );
        assert_eq!(cohens_kappa(&[true, true], &[true, true]), None);
        assert!(
            (cohens_kappa(&[true, false, true, false], &[true, false, true, false]).unwrap() - 1.0)
                .abs()
                < 1e-12
        );
    }
}
