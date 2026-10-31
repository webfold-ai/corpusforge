//! Audit (g): truncation.
//!
//! Examples that stop short teach a model to stop short. Checks, with a count and examples for each:
//!
//! * a model-written turn whose text opens a `<tool_call>` or a ``` fence and never closes it (ends mid-tool-call);
//! * a `tool_call` whose arguments are a JSON object that does not parse or is not closed;
//! * a `tool_call` with no `tool_result` of the same `call_id` in its session, and a `tool_result` with no call;
//! * a session trajectory whose last turn is not a final answer (missing final answer);
//! * code-like records (implementation, proof, test) with unbalanced or unterminated delimiters, by the heuristic scanner
//!   in `audit::delimiter_problem`;
//! * an empty completion or answer.
//!
//! What it cannot catch: a cut at a clean boundary (the text happens to end after a full sentence or a balanced block),
//! delimiters inside raw strings, heredocs or nested comments, and prose that legitimately ends without a final answer
//! (a session recorded as abandoned would be flagged and has to be removed or relabelled upstream).

use super::{clip, delimiter_problem, segments_of, Input, Report};
use crate::compiler::json::Json;
use crate::compiler::KeyMap;

const MODEL_TYPES: [&str; 5] = [
    "assistant_message",
    "final_answer",
    "completion",
    "tool_call",
    "implementation",
];
const CODE_TYPES: [&str; 3] = ["implementation", "proof", "test"];

pub fn audit(inp: &Input) -> Report {
    let mut r = Report::new("truncation");
    let (mut open_tag, mut bad_args, mut empty, mut unbalanced) = (0, 0, 0, 0);
    for a in &inp.records {
        let tag = format!("{} {}", a.artifact_type, clip(&a.artifact_id));
        let t = &a.content;
        if MODEL_TYPES.contains(&a.artifact_type.as_str()) {
            if t.matches("<tool_call>").count() > t.matches("</tool_call>").count() {
                open_tag += 1;
                r.example(format!("{tag}: ends inside an unclosed <tool_call>"));
            }
            if t.matches("```").count() % 2 == 1 {
                open_tag += 1;
                r.example(format!("{tag}: ends inside an unclosed ``` fence"));
            }
        }
        if matches!(
            a.artifact_type.as_str(),
            "completion" | "final_answer" | "assistant_message"
        ) && t.trim().is_empty()
        {
            empty += 1;
            r.example(format!("{tag}: empty"));
        }
        if a.artifact_type == "tool_call" && t.trim_start().starts_with('{') {
            match Json::parse(t.trim()) {
                Ok(Json::Obj(_)) => {}
                _ => {
                    bad_args += 1;
                    r.example(format!(
                        "{tag}: arguments are not a complete JSON object: `{}`",
                        clip(t)
                    ));
                }
            }
        }
        if CODE_TYPES.contains(&a.artifact_type.as_str()) {
            if let Some(why) = delimiter_problem(t) {
                unbalanced += 1;
                r.example(format!("{tag}: {why}"));
            }
        }
    }
    // calls and results per session
    let (mut orphan_calls, mut orphan_results, mut no_final) = (0, 0, 0);
    let mut rows = 0;
    for row in &inp.views.trajectories {
        rows += 1;
        let sid = clip(row.str_at("session_id").unwrap_or("?"));
        let segs = match segments_of(row) {
            Ok(s) => s,
            Err(e) => {
                r.fail(&format!("trajectory {sid}: {e}"));
                continue;
            }
        };
        let mut calls: KeyMap<bool> = KeyMap::new();
        let mut results: KeyMap<bool> = KeyMap::new();
        for s in &segs {
            if let Some(c) = s.call_id {
                match s.artifact_type {
                    "tool_call" => calls.put(c, true),
                    "tool_result" => results.put(c, true),
                    _ => {}
                }
            }
        }
        for s in &segs {
            match (s.artifact_type, s.call_id) {
                ("tool_call", c) if c.is_none_or(|c| results.get(c).is_none()) => {
                    orphan_calls += 1;
                    r.example(format!(
                        "trajectory {sid}: tool_call {} has no tool_result",
                        clip(s.artifact_id)
                    ));
                }
                ("tool_result", c) if c.is_none_or(|c| calls.get(c).is_none()) => {
                    orphan_results += 1;
                    r.example(format!(
                        "trajectory {sid}: tool_result {} has no tool_call",
                        clip(s.artifact_id)
                    ));
                }
                _ => {}
            }
        }
        if segs
            .last()
            .is_none_or(|s| s.artifact_type != "final_answer")
        {
            no_final += 1;
            r.example(format!(
                "trajectory {sid}: does not end in a final answer (last turn is {})",
                segs.last().map_or("absent", |s| s.artifact_type)
            ));
        }
    }
    r.count("records", inp.records.len());
    r.count("trajectory_rows", rows);
    r.count("unclosed_tool_call_or_fence", open_tag);
    r.count("bad_tool_arguments", bad_args);
    r.count("orphan_tool_calls", orphan_calls);
    r.count("orphan_tool_results", orphan_results);
    r.count("missing_final_answer", no_final);
    r.count("unbalanced_delimiters", unbalanced);
    r.count("empty_completions", empty);
    if open_tag + bad_args + orphan_calls + orphan_results + no_final + unbalanced + empty > 0 {
        r.fail("truncated or malformed examples");
    }
    r.note("a cut at a clean boundary is not detectable; delimiter scan is a heuristic");
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::{clean_input, input_of};
    use crate::compiler::views::fixtures::{base, corpus, prose};

    #[test]
    fn complete_examples_pass() {
        let r = audit(&clean_input());
        assert!(r.passed, "{:?}", r.examples);
        assert_eq!(r.get("trajectory_rows"), 8);
    }

    #[test]
    fn a_session_cut_mid_tool_call_or_without_a_final_answer_fails() {
        let mut recs = corpus(2);
        let u = base(
            "user_message",
            &format!("go {}", prose(1)),
            "tr",
            "projT",
            "sT",
            1,
            &[],
        );
        let mut call = base(
            "tool_call",
            "{\"cmd\":\"cargo bui",
            "tr",
            "projT",
            "sT",
            2,
            &[&u],
        );
        call.call_id = Some("c9".into());
        call.seal();
        recs.extend([u, call]);
        let r = audit(&input_of(&recs));
        assert!(!r.passed);
        assert_eq!(r.get("bad_tool_arguments"), 1);
        assert_eq!(r.get("orphan_tool_calls"), 1);
        assert_eq!(r.get("missing_final_answer"), 1);
    }

    #[test]
    fn unbalanced_delimiters_unclosed_tags_fences_and_empty_answers_fail() {
        let mut recs = corpus(1);
        recs.push(base(
            "implementation",
            "fn broken() {\n    let x = (1 + 2;\n",
            "ub",
            "projU",
            "",
            1,
            &[],
        ));
        recs.push(base(
            "assistant_message",
            "Here is the call <tool_call>{\"a\":1}",
            "ub",
            "projU",
            "",
            2,
            &[],
        ));
        recs.push(base(
            "final_answer",
            "```rust\nfn f() {}\n",
            "ub",
            "projU",
            "",
            3,
            &[],
        ));
        recs.push(base("completion", "  \n", "ub", "projU", "", 4, &[]));
        let r = audit(&input_of(&recs));
        assert!(!r.passed);
        assert_eq!(r.get("unbalanced_delimiters"), 1);
        assert_eq!(r.get("unclosed_tool_call_or_fence"), 2);
        assert_eq!(r.get("empty_completions"), 1);
    }

    #[test]
    fn a_result_without_its_call_fails() {
        let mut recs = corpus(1);
        let u = base(
            "user_message",
            &format!("go {}", prose(2)),
            "or",
            "projO",
            "sO",
            1,
            &[],
        );
        let mut obs = base("tool_result", "output", "or", "projO", "sO", 2, &[&u]);
        obs.call_id = Some("ghost".into());
        obs.seal();
        let fin = base(
            "final_answer",
            &format!("done {}", prose(3)),
            "or",
            "projO",
            "sO",
            3,
            &[&obs],
        );
        recs.extend([u, obs, fin]);
        assert_eq!(audit(&input_of(&recs)).get("orphan_tool_results"), 1);
    }
}
