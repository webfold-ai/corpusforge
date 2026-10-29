//! Audit (c): provenance completeness.
//!
//! A training example needs a resolvable source and a transformation history that explains its bytes. For every record:
//! its id matches its content; `source` is set; the origin resolves (the record names source, repository and revision, or
//! some ancestor does); parents exist; the history is non-empty, names a tool and version at every step, starts at
//! `raw_content_hash`, chains (each `before` is the previous `after`), and ends at the hash of the stored content. For
//! every view row: each lineage id is a record, the row's split is that record's split, and the row's `history_hash`
//! recomputes from the records.
//!
//! What it catches: examples that arrived without an origin, content edited after the history was written, and views
//! detached from `records.jsonl`. What it cannot: a source string that is wrong, or a history that was fabricated
//! consistently. "Resolvable" means named, not fetched: no network access is made.

use super::{clip, Input, Report};
use crate::compiler::json::Json;
use crate::compiler::views::{history_hash, VIEW_NAMES};
use crate::compiler::KeyMap;
use crate::tokshard::sha256_hex;

const MAX_DEPTH: usize = 64;

pub fn audit(inp: &Input) -> Report {
    let mut r = Report::new("provenance");
    let idx = inp.index();
    let recs = &inp.records;
    let (mut bad_id, mut no_source, mut unresolved, mut bad_history, mut dangling, mut no_history) =
        (0, 0, 0, 0, 0, 0);
    let own_origin = |i: usize| {
        let a = &recs[i];
        !a.source.is_empty() && !a.repository.is_empty() && !a.revision.is_empty()
    };
    for (i, a) in recs.iter().enumerate() {
        let tag = clip(&a.artifact_id);
        if !a.id_ok() {
            bad_id += 1;
            r.example(format!(
                "{tag}: artifact_id does not match the record content"
            ));
        }
        for p in &a.parent_artifacts {
            if idx.get(p).is_none() {
                dangling += 1;
                r.example(format!("{tag}: parent {} is not in the corpus", clip(p)));
            }
        }
        // resolvable: own origin, or any ancestor with one
        let mut resolved = own_origin(i);
        let mut frontier = vec![i];
        for _ in 0..MAX_DEPTH {
            if resolved || frontier.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for &k in &frontier {
                for p in &recs[k].parent_artifacts {
                    if let Some(&j) = idx.get(p) {
                        resolved |= own_origin(j);
                        next.push(j);
                    }
                }
            }
            frontier = next;
        }
        if !resolved {
            if a.source.is_empty() {
                no_source += 1;
            }
            unresolved += 1;
            r.example(format!(
                "{tag}: source/repository/revision does not resolve, here or in any ancestor"
            ));
        }
        let h = &a.transformation_history;
        if h.is_empty() {
            no_history += 1;
            r.example(format!("{tag}: no transformation history"));
        } else {
            let mut ok = h[0].before == a.raw_content_hash
                && h[h.len() - 1].after == sha256_hex(a.content.as_bytes());
            ok &= h.windows(2).all(|w| w[0].after == w[1].before);
            ok &= h
                .iter()
                .all(|s| !s.tool.is_empty() && !s.version.is_empty());
            if !ok {
                bad_history += 1;
                r.example(format!("{tag}: transformation history does not chain from raw_content_hash to the stored content"));
            }
        }
    }
    // views
    let (mut rows, mut row_missing, mut row_split, mut row_hist) = (0, 0, 0, 0);
    let mut by_id: KeyMap<usize> = KeyMap::new();
    for (i, a) in recs.iter().enumerate() {
        by_id.put(&a.artifact_id, i);
    }
    for name in VIEW_NAMES {
        for row in inp.views.rows(name) {
            rows += 1;
            let lin = row.get("lineage");
            let ids: Vec<&str> = lin
                .and_then(|l| l.get("artifact_ids"))
                .and_then(Json::as_arr)
                .map_or(Vec::new(), |a| a.iter().filter_map(Json::as_str).collect());
            if ids.is_empty() {
                row_missing += 1;
                r.example(format!("{name} row has no lineage artifact_ids"));
                continue;
            }
            let mut members = Vec::new();
            for id in &ids {
                match by_id.get(id) {
                    Some(&i) => members.push(&recs[i]),
                    None => {
                        row_missing += 1;
                        r.example(format!(
                            "{name} row cites {} which is not in records.jsonl",
                            clip(id)
                        ));
                    }
                }
            }
            if members.len() != ids.len() {
                continue;
            }
            let want = row.str_at("split").unwrap_or("");
            if members.iter().any(|m| m.split != want) {
                row_split += 1;
                r.example(format!(
                    "{name} row split `{want}` differs from a member record"
                ));
            }
            let have = lin.and_then(|l| l.str_at("history_hash")).unwrap_or("");
            if have != history_hash(members.iter().copied()) {
                row_hist += 1;
                r.example(format!(
                    "{name} row history_hash does not recompute from records.jsonl"
                ));
            }
        }
    }
    r.count("records", recs.len());
    r.count("id_mismatch", bad_id);
    r.count("no_source_and_no_resolvable_ancestor", no_source);
    r.count("origin_unresolved", unresolved);
    r.count("dangling_parents", dangling);
    r.count("no_history", no_history);
    r.count("history_broken", bad_history);
    r.count("view_rows", rows);
    r.count("view_rows_missing_lineage", row_missing);
    r.count("view_rows_wrong_split", row_split);
    r.count("view_rows_bad_history_hash", row_hist);
    let total = bad_id
        + no_source
        + unresolved
        + dangling
        + no_history
        + bad_history
        + row_missing
        + row_split
        + row_hist;
    if total > 0 {
        r.fail("some training examples lack a resolvable source or a consistent transformation history");
    }
    if recs.is_empty() {
        r.fail("no records: an empty corpus proves nothing");
    }
    r.note("`resolvable` means source, repository and revision are named (here or on an ancestor); nothing was fetched");
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::clean_input;

    #[test]
    fn a_complete_corpus_passes() {
        let r = audit(&clean_input());
        assert!(r.passed, "{:?}", r.examples);
        assert_eq!(r.get("records"), 8 * 12);
    }

    #[test]
    fn missing_source_history_or_an_edited_content_fails() {
        let mut inp = clean_input();
        inp.records[0].source.clear();
        inp.records[0].repository.clear();
        inp.records[1].transformation_history.clear();
        inp.records[2].content.push('x'); // edited after the history was written; id also stale
        let r = audit(&inp);
        assert!(!r.passed);
        assert!(r.get("no_source_and_no_resolvable_ancestor") >= 1);
        assert_eq!(r.get("no_history"), 1);
        assert!(r.get("history_broken") >= 1);
        assert!(r.get("id_mismatch") >= 1);
    }

    #[test]
    fn a_descendant_resolves_through_its_parent_but_not_when_the_whole_chain_lacks_an_origin() {
        let mut inp = clean_input();
        // the completion (instruction's child) loses its own origin: resolves via the instruction
        let c = inp
            .records
            .iter()
            .position(|a| a.artifact_type == "completion")
            .unwrap();
        inp.records[c].repository.clear();
        inp.records[c].seal();
        assert_eq!(audit(&inp).get("origin_unresolved"), 0);
        let p = inp
            .records
            .iter()
            .position(|a| a.artifact_id == inp.records[c].parent_artifacts[0])
            .unwrap();
        inp.records[p].revision.clear();
        assert!(audit(&inp).get("origin_unresolved") >= 1);
    }

    #[test]
    fn a_view_row_detached_from_the_records_fails() {
        let mut inp = clean_input();
        if let Json::Obj(o) = &mut inp.views.instruction[0] {
            let lin = o.iter_mut().find(|(k, _)| k == "lineage").unwrap();
            if let Json::Obj(l) = &mut lin.1 {
                let ids = l.iter_mut().find(|(k, _)| k == "artifact_ids").unwrap();
                ids.1 = Json::Arr(vec![Json::s("deadbeef")]);
            }
        }
        if let Json::Obj(o) = &mut inp.views.raw_lm[0] {
            o.iter_mut().find(|(k, _)| k == "split").unwrap().1 = Json::s("nowhere");
        }
        let r = audit(&inp);
        assert!(!r.passed);
        assert_eq!(r.get("view_rows_missing_lineage"), 1);
        assert_eq!(r.get("view_rows_wrong_split"), 1);
    }
}
