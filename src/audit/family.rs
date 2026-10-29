//! Audit (d): duplicate-family split audit.
//!
//! Splits are assigned from family labels, but labels come from upstream and can be wrong; this audit looks at the text.
//! MinHash signatures (the same `minhash` module as near-duplicate removal, default 5-word shingles, 14 bands x 8 rows)
//! give candidate pairs that share a band bucket; a pair in different splits whose estimated Jaccard similarity (the
//! share of equal signature slots) is at least `min_similarity` (default 0.8) fails. The report gives the number of such
//! pairs and the closest pair. It also reruns the inheritance check, so a family, session, task or parent/child link that
//! straddles splits fails here too.
//!
//! Tool calls, tool results and system messages are left out: they are boilerplate that legitimately repeats across
//! splits, and the `corpus` stage is where to dedup them. Text shorter than 20 characters is skipped as too short to
//! compare. What it cannot catch: near-duplicates below the threshold or that LSH misses (about 7 percent of pairs at 0.8
//! with 14x8), paraphrases, and translations.

use super::{clip, Config, Input, Report};
use crate::compiler::split::check_inheritance;
use crate::minhash::{band_keys, signature, MinHashParams};

const SKIP_TYPES: [&str; 3] = ["tool_call", "tool_result", "system_message"];
const MIN_CHARS: usize = 20;
/// A bucket larger than this is not expanded pairwise (it is reported as capped, which fails closed).
const MAX_BUCKET: usize = 2000;

pub fn audit(inp: &Input, cfg: &Config) -> Report {
    let mut r = Report::new("family-split");
    let p = MinHashParams::default();
    let items: Vec<usize> = (0..inp.records.len())
        .filter(|&i| {
            !SKIP_TYPES.contains(&inp.records[i].artifact_type.as_str())
                && inp.records[i].content.trim().chars().count() >= MIN_CHARS
        })
        .collect();
    let sigs: Vec<Vec<u64>> = items
        .iter()
        .map(|&i| signature(&inp.records[i].content, &p))
        .collect();
    // (band, key, item) sorted: a bucket is a run of equal (band, key)
    let mut ent: Vec<(usize, u64, usize)> = Vec::with_capacity(items.len() * p.bands);
    for (n, s) in sigs.iter().enumerate() {
        for (b, k) in band_keys(s, &p).into_iter().enumerate() {
            ent.push((b, k, n));
        }
    }
    ent.sort_unstable();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut capped = 0usize;
    let mut s = 0;
    while s < ent.len() {
        let mut e = s;
        while e < ent.len() && ent[e].0 == ent[s].0 && ent[e].1 == ent[s].1 {
            e += 1;
        }
        let bucket = &ent[s..e];
        if bucket.len() > MAX_BUCKET {
            capped += 1;
        } else {
            for (x, a) in bucket.iter().enumerate() {
                for b in &bucket[x + 1..] {
                    if inp.records[items[a.2]].split != inp.records[items[b.2]].split {
                        pairs.push((a.2.min(b.2), a.2.max(b.2)));
                    }
                }
            }
        }
        s = e;
    }
    pairs.sort_unstable();
    pairs.dedup();
    let mut cross = 0usize;
    let mut best: Option<(f64, usize, usize)> = None;
    for &(a, b) in &pairs {
        let same = sigs[a].iter().zip(&sigs[b]).filter(|(x, y)| x == y).count();
        let sim = same as f64 / sigs[a].len() as f64;
        if best.is_none_or(|(bs, _, _)| sim > bs) {
            best = Some((sim, a, b));
        }
        if sim >= cfg.min_similarity {
            cross += 1;
            let (ra, rb) = (&inp.records[items[a]], &inp.records[items[b]]);
            r.example(format!(
                "{:.2}: {} ({}) ~ {} ({}) `{}`",
                sim,
                clip(&ra.artifact_id),
                ra.split,
                clip(&rb.artifact_id),
                rb.split,
                clip(&ra.content)
            ));
        }
    }
    let viol = check_inheritance(&inp.records);
    for v in viol.iter().take(5) {
        r.example(format!(
            "{}: {} / {}: {}",
            v.kind,
            clip(&v.a),
            clip(&v.b),
            v.detail
        ));
    }
    r.count("records_compared", items.len());
    r.count("candidate_cross_split_pairs", pairs.len());
    r.count("near_duplicate_pairs_across_splits", cross);
    r.count("inheritance_violations", viol.len());
    r.count("capped_buckets", capped);
    if let Some((sim, a, b)) = best {
        r.metric("closest_cross_split_similarity", sim);
        let (ra, rb) = (&inp.records[items[a]], &inp.records[items[b]]);
        r.note(&format!(
            "closest cross-split pair: {} ({}) and {} ({}), estimated similarity {:.3}",
            ra.artifact_id, ra.split, rb.artifact_id, rb.split, sim
        ));
    } else {
        r.note("no cross-split pair shares a band bucket");
    }
    if cross > 0 {
        r.fail(&format!(
            "{cross} near-duplicate pair(s) across splits at similarity >= {}",
            cfg.min_similarity
        ));
    }
    if !viol.is_empty() {
        r.fail("a family, session, task or parent/child link straddles splits");
    }
    if capped > 0 {
        r.fail("a band bucket was too large to compare pairwise; dedup before splitting");
    }
    r.note("LSH at 14x8 misses some pairs near the threshold; paraphrases and translations are not detected");
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::{clean_input, input_of};
    use crate::compiler::views::fixtures::{base, corpus, prose};

    #[test]
    fn a_clean_split_passes_and_reports_the_closest_pair() {
        let r = audit(&clean_input(), &Config::default());
        assert!(r.passed, "{:?} {:?}", r.examples, r.notes);
        assert_eq!(r.get("near_duplicate_pairs_across_splits"), 0);
    }

    #[test]
    fn a_near_duplicate_under_a_different_family_across_splits_fails() {
        let mut recs = corpus(10);
        let text = prose(777);
        // same text (one word changed), unrelated family labels and projects
        let a = base("document", &text, "famX", "projX", "", 1, &[]);
        let b = base(
            "document",
            &text.replacen("amber", "azure", 1),
            "famY",
            "projY",
            "",
            1,
            &[],
        );
        recs.extend([a, b]);
        // force the two into different splits by trying seeds until the labels land apart
        let mut inp = input_of(&recs);
        let n = inp.records.len();
        let other = if inp.records[n - 2].split == "train" {
            "test"
        } else {
            "train"
        };
        inp.records[n - 1].split = other.into();
        let r = audit(&inp, &Config::default());
        assert!(!r.passed);
        assert!(
            r.get("near_duplicate_pairs_across_splits") >= 1,
            "{:?}",
            r.counts
        );
        assert!(r
            .metrics
            .iter()
            .any(|(k, v)| k == "closest_cross_split_similarity" && *v >= 0.8));
    }

    #[test]
    fn exact_duplicates_across_splits_are_caught_even_when_the_inheritance_rule_holds() {
        let mut recs = corpus(6);
        let t = prose(4242);
        recs.push(base("document", &t, "famA", "projA", "", 1, &[]));
        recs.push(base("document", &t, "famB", "projB", "", 2, &[]));
        let mut inp = input_of(&recs);
        let n = inp.records.len();
        inp.records[n - 2].split = "train".into();
        inp.records[n - 1].split = "validation".into();
        let r = audit(&inp, &Config::default());
        assert!(!r.passed);
        assert!(r
            .metrics
            .iter()
            .any(|(k, v)| k == "closest_cross_split_similarity" && (*v - 1.0).abs() < 1e-9));
    }

    #[test]
    fn a_family_straddling_two_splits_fails_the_inheritance_part() {
        let mut inp = clean_input();
        let j = inp
            .records
            .iter()
            .position(|a| {
                a.duplicate_family == inp.records[0].duplicate_family
                    && a.artifact_id != inp.records[0].artifact_id
            })
            .unwrap();
        inp.records[j].split = if inp.records[0].split == "train" {
            "test"
        } else {
            "train"
        }
        .into();
        let r = audit(&inp, &Config::default());
        assert!(!r.passed);
        assert!(r.get("inheritance_violations") >= 1);
    }
}
