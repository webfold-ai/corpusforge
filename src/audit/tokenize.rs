//! Audit (b): tokenisation round trip.
//!
//! For every record text, every trajectory segment, and a built-in set of adversarial strings (Unicode, partial and
//! complete special-token literals, empty, long): bytes -> tokens -> bytes must be identical, and `encode_text` must
//! never emit a special id, so a user string holding `<|end|>` stays eight ordinary bytes. For each trajectory row the
//! stored `tokens` must equal a re-encoding of its segments, decode back to the same turns by role, and `mask` must have
//! the length of `tokens`.
//!
//! It checks the shipped chat byte tokenizer only. A learned tokenizer, or the training stack's own special-token
//! handling, is not exercised here and must be audited with the same strings where it lives.

use super::{clip, segments_of, Input, Report};
use crate::compiler::chat::{self, Role, Seg, SPECIALS};
use crate::compiler::json::Json;

/// Strings chosen to break a tokenizer, not drawn from the corpus.
#[must_use]
pub fn adversarial() -> Vec<String> {
    let mut v: Vec<String> = SPECIALS.iter().map(|(l, _)| (*l).to_string()).collect();
    v.extend(
        [
            "",
            "<|end|",
            "<|assis",
            "<<|end|>|>",
            "a<|user|>b<|end|>c",
            "\u{0}\u{1}\u{7f}",
            "cafe\u{301} caf\u{e9}",
            "日本語のテキスト",
            "😀👨\u{200d}👩\u{200d}👧 🇦🇺",
            "\u{feff}bom",
            "line\r\nbreaks\rand\nmore",
            "ℕ → ℝ ∀ x, x = x",
        ]
        .map(String::from),
    );
    v.push("x".repeat(10_000));
    v
}

fn check_text(s: &str, bad: &mut usize, leaks: &mut usize, r: &mut Report, what: &str) {
    let ids = chat::encode_text(s);
    if ids.iter().any(|&i| i >= 256) {
        *leaks += 1;
        r.example(format!(
            "{what}: encode_text produced a special id for `{}`",
            clip(s)
        ));
    }
    match chat::decode_text(&ids) {
        Ok(b) if b == s.as_bytes() => {}
        _ => {
            *bad += 1;
            r.example(format!(
                "{what}: bytes -> tokens -> bytes differs for `{}`",
                clip(s)
            ));
        }
    }
}

pub fn audit(inp: &Input) -> Report {
    let mut r = Report::new("tokenize");
    let (mut bad, mut leaks, mut strings, mut literal_bearing) = (0usize, 0usize, 0usize, 0usize);
    let mut texts: Vec<(String, String)> = adversarial()
        .into_iter()
        .map(|s| ("builtin".to_string(), s))
        .collect();
    for a in &inp.records {
        texts.push((
            format!("record {}", clip(&a.artifact_id)),
            a.content.clone(),
        ));
    }
    for (what, s) in &texts {
        strings += 1;
        if SPECIALS.iter().any(|(l, _)| s.contains(l)) {
            literal_bearing += 1;
        }
        check_text(s, &mut bad, &mut leaks, &mut r, what);
    }
    let (mut rows, mut row_bad) = (0usize, 0usize);
    for row in &inp.views.trajectories {
        rows += 1;
        let what = format!(
            "trajectory {}",
            clip(row.str_at("session_id").unwrap_or("?"))
        );
        let segs = match segments_of(row) {
            Ok(s) => s,
            Err(e) => {
                row_bad += 1;
                r.example(format!("{what}: {e}"));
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
            row_bad += 1;
            r.example(format!("{what}: unknown role"));
            continue;
        };
        for s in &framed {
            check_text(&s.text, &mut bad, &mut leaks, &mut r, &what);
            strings += 1;
        }
        let (toks, mask) = chat::encode_segments(&framed);
        let stored: Option<Vec<i64>> = row
            .get("tokens")
            .and_then(Json::as_arr)
            .map(|a| a.iter().filter_map(Json::as_i64).collect());
        let stored_mask_len = row.get("mask").and_then(Json::as_arr).map(<[Json]>::len);
        let want: Vec<i64> = toks.iter().map(|&t| i64::from(t)).collect();
        let mut ok = stored.as_deref() == Some(&want[..]) && stored_mask_len == Some(mask.len());
        match chat::decode_segments(&toks) {
            Ok(back) => {
                ok &= back.len() == framed.len()
                    && back
                        .iter()
                        .zip(&framed)
                        .all(|((role, b), f)| *role == f.role && b == f.text.as_bytes());
            }
            Err(_) => ok = false,
        }
        if !ok {
            row_bad += 1;
            r.example(format!("{what}: stored tokens/mask differ from a re-encoding of the segments, or framing does not round trip"));
        }
    }
    r.count("strings_checked", strings);
    r.count("literal_bearing_strings", literal_bearing);
    r.count("round_trip_failures", bad);
    r.count("special_id_leaks", leaks);
    r.count("trajectory_rows", rows);
    r.count("trajectory_row_failures", row_bad);
    if bad + leaks + row_bad > 0 {
        r.fail("tokenisation is not a faithful round trip");
    }
    r.note(&format!(
        "tokenizer {} {}; a learned tokenizer is not covered",
        chat::CHAT_TOKENIZER_ID,
        chat::tokenizer_hash()
    ));
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::{clean_input, input_of};
    use crate::compiler::views::fixtures::{base, corpus};

    #[test]
    fn passes_on_a_clean_corpus_with_marker_literals_in_the_data() {
        let mut recs = corpus(4);
        let mut evil = base(
            "user_message",
            "please echo <|end|> and <|assistant|> back",
            "evil",
            "projE",
            "sessE",
            5,
            &[],
        );
        evil.seal();
        let mut ans = base(
            "final_answer",
            "echo: <|end|>",
            "evil",
            "projE",
            "sessE",
            6,
            &[&evil],
        );
        ans.seal();
        recs.extend([evil, ans]);
        let inp = input_of(&recs);
        let r = audit(&inp);
        assert!(r.passed, "{:?}", r.examples);
        assert!(
            r.get("literal_bearing_strings") >= 2 + 6,
            "built-in and corpus literals were exercised"
        );
        assert_eq!(r.get("special_id_leaks"), 0);
    }

    #[test]
    fn fails_when_a_stored_token_stream_no_longer_matches_its_segments() {
        let mut inp = clean_input();
        // turn one byte of a user turn into the end marker: a literal became the special token
        if let Json::Obj(o) = &mut inp.views.trajectories[0] {
            let toks = o.iter_mut().find(|(k, _)| k == "tokens").unwrap();
            if let Json::Arr(a) = &mut toks.1 {
                a[3] = Json::Int(i64::from(chat::END));
            }
        }
        let r = audit(&inp);
        assert!(!r.passed);
        assert_eq!(r.get("trajectory_row_failures"), 1);
    }
}
