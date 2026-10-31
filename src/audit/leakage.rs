//! Audit (e): temporal and task leakage.
//!
//! A task's input must not contain its own final fix, nor any artifact of the same session that came later. Checks:
//!
//! * parent ordering: a parent's timestamp is not after its child's;
//! * per session: no non-assistant record (user, system, tool result) is later than the session's final answer or
//!   descends from it;
//! * per instruction and linked row: the target is not an ancestor of the input, the input is not later than the target,
//!   and the target's word n-grams (default 8) are not contained in the input at the configured fraction (default 0.8);
//! * per trajectory: turns are in timestamp order, nothing follows the final answer, and the final answer's n-grams do not
//!   appear first in a user, system or tool-result turn (if the assistant wrote them earlier and a tool echoed them back,
//!   that is not leakage).
//!
//! What it cannot catch: leakage through paraphrase, through content in another session, or through a timestamp that is
//! wrong. Targets shorter than the n-gram size are compared as whole normalised strings only when 12 characters or more;
//! shorter ones are counted as `too_short` and not judged.

use super::{clip, segments_of, Config, Input, Report};
use crate::compiler::json::Json;
use crate::compiler::KeyMap;

const MIN_WHOLE_CHARS: usize = 12;
const MAX_DEPTH: usize = 64;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn fnv(ws: &[String]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for w in ws {
        for b in w.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn ngrams(text: &str, n: usize) -> Vec<u64> {
    let w = words(text);
    let mut v: Vec<u64> = w.windows(n).map(fnv).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Fraction of `solution`'s n-grams found in `input`; `None` if the solution is too short to judge.
#[must_use]
pub fn containment(solution: &str, input: &str, n: usize) -> Option<f64> {
    let n = n.max(1);
    let sw = words(solution);
    if sw.len() < n {
        let s = sw.join(" ");
        if s.chars().count() < MIN_WHOLE_CHARS {
            return None;
        }
        return Some(if words(input).join(" ").contains(&s) {
            1.0
        } else {
            0.0
        });
    }
    let sol = ngrams(solution, n);
    let inp = ngrams(input, n);
    let hit = sol.iter().filter(|g| inp.binary_search(g).is_ok()).count();
    Some(hit as f64 / sol.len() as f64)
}

pub fn audit(inp: &Input, cfg: &Config) -> Report {
    let mut r = Report::new("leakage");
    let recs = &inp.records;
    let idx = inp.index();
    let (
        mut inversions,
        mut late_inputs,
        mut descendant_inputs,
        mut contained,
        mut too_short,
        mut judged,
    ) = (0, 0, 0, 0, 0, 0);
    let mut unordered = 0;
    let is_ancestor = |anc: usize, of: usize| -> bool {
        let mut frontier = vec![of];
        for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for &k in &frontier {
                for p in &recs[k].parent_artifacts {
                    if let Some(&j) = idx.get(p) {
                        if j == anc {
                            return true;
                        }
                        next.push(j);
                    }
                }
            }
            if next.is_empty() {
                return false;
            }
            frontier = next;
        }
        false
    };
    for a in recs {
        for p in &a.parent_artifacts {
            if let Some(&j) = idx.get(p) {
                if recs[j].timestamp > a.timestamp {
                    inversions += 1;
                    r.example(format!(
                        "parent {} (t={}) is later than child {} (t={})",
                        clip(p),
                        recs[j].timestamp,
                        clip(&a.artifact_id),
                        a.timestamp
                    ));
                }
            }
        }
    }
    // sessions: records by session, with the final answer
    let mut by_sess: KeyMap<Vec<usize>> = KeyMap::new();
    let mut sess_order: Vec<&str> = Vec::new();
    for (i, a) in recs.iter().enumerate() {
        if a.session_id.is_empty() {
            continue;
        }
        if by_sess.get(&a.session_id).is_none() {
            sess_order.push(&a.session_id);
        }
        crate::compiler::push_to(&mut by_sess, &a.session_id, i);
    }
    let mut sessions = 0;
    for s in sess_order {
        let members = by_sess.get(s).cloned().unwrap_or_default();
        let Some(&fin) = members
            .iter()
            .filter(|&&i| recs[i].artifact_type == "final_answer")
            .max_by_key(|&&i| recs[i].timestamp)
        else {
            continue;
        };
        sessions += 1;
        for &i in &members {
            let a = &recs[i];
            if i == fin
                || a.artifact_type == "final_answer"
                || matches!(a.artifact_type.as_str(), "assistant_message" | "tool_call")
            {
                continue;
            }
            if a.timestamp > recs[fin].timestamp {
                late_inputs += 1;
                r.example(format!(
                    "session {}: {} {} is later than the final answer",
                    clip(s),
                    a.artifact_type,
                    clip(&a.artifact_id)
                ));
            } else if is_ancestor(fin, i) {
                descendant_inputs += 1;
                r.example(format!(
                    "session {}: {} {} descends from the final answer",
                    clip(s),
                    a.artifact_type,
                    clip(&a.artifact_id)
                ));
            }
        }
    }
    // pair-shaped views
    let mut check_pair = |input_i: usize, target_i: usize, what: &str, r: &mut Report| {
        judged += 1;
        let (inp_r, tgt) = (&recs[input_i], &recs[target_i]);
        if is_ancestor(target_i, input_i) {
            descendant_inputs += 1;
            r.example(format!(
                "{what}: target {} is an ancestor of its own input {}",
                clip(&tgt.artifact_id),
                clip(&inp_r.artifact_id)
            ));
        }
        if inp_r.timestamp > tgt.timestamp {
            late_inputs += 1;
            r.example(format!(
                "{what}: input {} (t={}) is later than target {} (t={})",
                clip(&inp_r.artifact_id),
                inp_r.timestamp,
                clip(&tgt.artifact_id),
                tgt.timestamp
            ));
        }
        match containment(&tgt.content, &inp_r.content, cfg.ngram) {
            None => too_short += 1,
            Some(c) if c >= cfg.containment => {
                contained += 1;
                r.example(format!(
                    "{what}: {:.0}% of target {} is inside its input: `{}`",
                    c * 100.0,
                    clip(&tgt.artifact_id),
                    clip(&tgt.content)
                ));
            }
            Some(_) => {}
        }
    };
    for view in ["instruction", "linked"] {
        for row in inp.views.rows(view) {
            let ids = |k: &str| -> Vec<usize> {
                row.get(k).and_then(Json::as_arr).map_or(Vec::new(), |a| {
                    a.iter()
                        .filter_map(Json::as_str)
                        .filter_map(|id| idx.get(id).copied())
                        .collect()
                })
            };
            for &i in &ids("input_ids") {
                for &t in &ids("target_ids") {
                    check_pair(i, t, view, &mut r);
                }
            }
        }
    }
    // trajectories
    let mut rows = 0;
    for row in &inp.views.trajectories {
        rows += 1;
        let tag = format!(
            "trajectory {}",
            clip(row.str_at("session_id").unwrap_or("?"))
        );
        let segs = match segments_of(row) {
            Ok(s) => s,
            Err(e) => {
                r.fail(&format!("{tag}: {e}"));
                continue;
            }
        };
        if segs.windows(2).any(|w| w[1].timestamp < w[0].timestamp) {
            unordered += 1;
            r.example(format!("{tag}: turns are not in timestamp order"));
        }
        let Some(fin) = segs.iter().rposition(|s| s.artifact_type == "final_answer") else {
            continue;
        };
        if fin + 1 < segs.len() {
            late_inputs += 1;
            r.example(format!(
                "{tag}: {} turn(s) follow the final answer",
                segs.len() - 1 - fin
            ));
        }
        let answer = segs[fin].text;
        let mut authored = false;
        for s in &segs[..fin] {
            let c = containment(answer, s.text, cfg.ngram);
            let hit = c.is_some_and(|c| c >= cfg.containment);
            if s.role == "assistant" {
                authored |= hit;
            } else if hit && !authored {
                contained += 1;
                r.example(format!("{tag}: the final answer already appears in a {} turn before the assistant wrote it", s.role));
            }
        }
        if containment(answer, "", cfg.ngram).is_none() {
            too_short += 1;
        }
    }
    r.count("records", recs.len());
    r.count("sessions_with_final_answer", sessions);
    r.count("pairs_judged", judged);
    r.count("trajectory_rows", rows);
    r.count("parent_after_child", inversions);
    r.count("input_later_than_target", late_inputs);
    r.count("input_descends_from_target", descendant_inputs);
    r.count("target_contained_in_input", contained);
    r.count("trajectories_out_of_order", unordered);
    r.count("too_short_to_judge", too_short);
    if inversions + late_inputs + descendant_inputs + contained + unordered > 0 {
        r.fail("a task input holds its own solution or a later artifact");
    }
    r.note(&format!(
        "n-gram size {}, containment threshold {}; paraphrased leakage is not detected",
        cfg.ngram, cfg.containment
    ));
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::{clean_input, input_of};
    use crate::compiler::views::fixtures::{base, corpus, prose};

    #[test]
    fn containment_is_the_fraction_of_solution_ngrams_present() {
        let sol = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
        assert_eq!(
            containment(sol, &format!("intro {sol} outro"), 4),
            Some(1.0)
        );
        assert_eq!(
            containment(sol, "nothing relevant here at all", 4),
            Some(0.0)
        );
        let half = "alpha beta gamma delta epsilon zeta";
        let c = containment(sol, half, 4).unwrap();
        assert!(c > 0.4 && c < 0.6, "{c}");
        assert_eq!(containment("ok", "ok", 8), None);
        assert_eq!(
            containment("a longer short answer", "see a longer short answer here", 8),
            Some(1.0)
        );
    }

    #[test]
    fn a_clean_corpus_has_no_leakage() {
        let r = audit(&clean_input(), &Config::default());
        assert!(r.passed, "{:?}", r.examples);
        assert!(r.get("pairs_judged") > 0 && r.get("sessions_with_final_answer") == 8);
    }

    #[test]
    fn a_prompt_that_contains_its_own_solution_fails() {
        let mut recs = corpus(4);
        let answer = format!("fn leaked() -> u32 {{ 42 }} // {}", prose(9001));
        let instr = base(
            "instruction",
            &format!("Implement this. Reference: {answer}"),
            "lkI",
            "projL",
            "",
            10,
            &[],
        );
        let comp = base("completion", &answer, "lkI", "projL", "", 11, &[&instr]);
        recs.extend([instr, comp]);
        let r = audit(&input_of(&recs), &Config::default());
        assert!(!r.passed);
        assert!(r.get("target_contained_in_input") >= 1);
    }

    #[test]
    fn a_later_artifact_of_the_session_in_the_input_fails() {
        let mut recs = corpus(3);
        // a user message stamped after the final answer, in the same session
        let late = base(
            "user_message",
            &format!("one more thing {}", prose(5)),
            "sdup0",
            "proj0",
            "sess0",
            99_999,
            &[],
        );
        recs.push(late);
        let r = audit(&input_of(&recs), &Config::default());
        assert!(!r.passed);
        assert!(r.get("input_later_than_target") >= 1, "{:?}", r.counts);
    }

    #[test]
    fn a_parent_stamped_after_its_child_fails_and_a_tool_echo_of_the_models_own_text_does_not() {
        let mut inp = clean_input();
        let (p, c) = inp
            .records
            .iter()
            .enumerate()
            .find_map(|(c, a)| {
                a.parent_artifacts
                    .first()
                    .and_then(|p| inp.records.iter().position(|x| &x.artifact_id == p))
                    .map(|p| (p, c))
            })
            .unwrap();
        inp.records[p].timestamp = inp.records[c].timestamp + 5;
        assert!(audit(&inp, &Config::default()).get("parent_after_child") >= 1);
        // the model writes the answer in a tool call, the tool echoes it, the final answer repeats it: not a leak
        let text = format!("patched: {}", prose(31337));
        let u = base(
            "user_message",
            &format!("please patch {}", prose(1)),
            "e",
            "projQ",
            "sQ",
            1,
            &[],
        );
        let call = base(
            "tool_call",
            &format!("{{\"write\":\"{text}\"}}"),
            "e",
            "projQ",
            "sQ",
            2,
            &[&u],
        );
        let obs = base(
            "tool_result",
            &format!("wrote: {text}"),
            "e",
            "projQ",
            "sQ",
            3,
            &[&call],
        );
        let fin = base("final_answer", &text, "e", "projQ", "sQ", 4, &[&obs]);
        let inp2 = input_of(&[u, call, obs, fin]);
        let r = audit(&inp2, &Config::default());
        assert!(r.passed, "{:?}", r.examples);
    }
}
