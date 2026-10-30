//! How a resolved `sources.json` reaches the rest of corpusforge: `compile --seal --sources` fills `source`, `repository`,
//! `revision` and `licence` of loose records that name a resolved dataset (and records the step in `transformation_history`),
//! `slice ... --sources` fills the manifest's source block from the pinned entry, and `audit ... --sources` checks that compiled records
//! agree with the pins. Nothing here fetches anything.

use super::record::DatasetRecord;
use super::resolve::{find_source, pinned, read_sources};
use super::Res;
use crate::compiler::json::Json;
use crate::compiler::record::{Artifact, Step};
use std::path::Path;

/// Tool name of the history step written when a record is tied to a resolved source.
pub const RESOLVE_TOOL: &str = "corpusforge-resolve";

/// The string compiled records carry as `licence`: the SPDX id when the classifier found one, else the raw text, else `unknown`.
pub fn licence_string(r: &DatasetRecord) -> String {
    r.licence
        .spdx
        .clone()
        .or_else(|| r.licence.raw.clone())
        .unwrap_or_else(|| "unknown".into())
}

fn names(r: &DatasetRecord, s: &str) -> bool {
    s == r.id || r.id.strip_prefix("hf:") == Some(s)
}

/// The resolved entry a record names through `repository` (preferred) or `source`.
pub fn entry_for<'a>(a: &Artifact, sources: &'a [DatasetRecord]) -> Option<&'a DatasetRecord> {
    [a.repository.as_str(), a.source.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .find_map(|n| sources.iter().find(|r| names(r, n)))
}

/// Fills the empty provenance fields of a LOOSE record from the entry it names and appends the resolve step. Returns whether the
/// record named a resolved source. A `revision` the record already carries that differs from the pin is an error, not an override.
/// Call before `seal`: the artifact id covers these fields.
pub fn apply_one(a: &mut Artifact, sources: &[DatasetRecord]) -> Res<bool> {
    let Some(r) = entry_for(a, sources) else {
        return Ok(false);
    };
    let rev = r
        .revision
        .clone()
        .ok_or_else(|| format!("source {} has no pinned revision; resolve it first", r.id))?;
    if !a.revision.is_empty() && a.revision != rev {
        return Err(format!(
            "record names {} at revision {} but --sources pins {}",
            r.id, a.revision, rev
        ));
    }
    if a.source.is_empty() || names(r, &a.source) {
        a.source = r.source.clone();
    }
    a.repository = r.id.clone();
    a.revision = rev;
    if a.licence.is_empty() {
        a.licence = licence_string(r);
    }
    let h = crate::tokshard::sha256_hex(a.content.as_bytes());
    a.transformation_history.push(Step {
        tool: RESOLVE_TOOL.into(),
        version: pinned(r),
        before: h.clone(),
        after: h,
    });
    Ok(true)
}

/// The findings of `audit --sources`: records checked, records that name a resolved source, and every disagreement.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SourceCheck {
    pub checked: usize,
    pub matched: usize,
    pub problems: Vec<String>,
}

pub fn check_records(records: &[Artifact], sources: &[DatasetRecord]) -> SourceCheck {
    let mut c = SourceCheck::default();
    for a in records {
        c.checked += 1;
        let tag = a.artifact_id.chars().take(12).collect::<String>();
        match entry_for(a, sources) {
            Some(r) => {
                c.matched += 1;
                if r.revision.as_deref() != Some(a.revision.as_str()) {
                    c.problems.push(format!(
                        "{tag}: revision '{}' differs from the pin '{}' for {}",
                        a.revision,
                        r.revision.as_deref().unwrap_or("none"),
                        r.id
                    ));
                }
                if a.licence != licence_string(r) && Some(&a.licence) != r.licence.raw.as_ref() {
                    c.problems.push(format!(
                        "{tag}: licence '{}' differs from the recorded '{}' for {}",
                        a.licence,
                        licence_string(r),
                        r.id
                    ));
                }
            }
            None if a.repository.starts_with("hf:") => {
                c.problems.push(format!(
                    "{tag}: names {} which is not in --sources",
                    a.repository
                ));
            }
            None => {}
        }
    }
    c
}

/// Rewrites `slice` arguments: with `--sources FILE --source-id ID`, `--source-rev`, `--licence` and `--gated` come from the pinned
/// entry and `--catalog-hash` records its content hash. A flag given by hand that disagrees with the pin is an error.
pub fn expand_slice_args(args: &[String]) -> Res<Vec<String>> {
    let get = |n: &str| {
        args.iter()
            .position(|a| a == n)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let Some(file) = get("--sources") else {
        return Ok(args.to_vec());
    };
    let id = get("--source-id")
        .ok_or("--sources needs --source-id ID (which resolved entry this slice comes from)")?;
    let all = read_sources(Path::new(&file))?;
    let r = find_source(&all, &id)?;
    let rev = r
        .revision
        .clone()
        .ok_or_else(|| format!("{} has no pinned revision in {file}", r.id))?;
    let gated = if r.access.gated.is_gated() {
        "true"
    } else {
        "false"
    };
    let want = [
        ("--source-rev", rev),
        ("--licence", licence_string(r)),
        ("--gated", gated.to_string()),
    ];
    let mut out = args.to_vec();
    for (flag, v) in want {
        match get(flag) {
            Some(have) if have != v => {
                return Err(format!(
                    "{flag} {have} disagrees with {file}, which pins {v} for {}",
                    r.id
                ))
            }
            Some(_) => {}
            None => {
                out.push(flag.to_string());
                out.push(v);
            }
        }
    }
    out.push("--catalog-hash".into());
    out.push(r.content_hash());
    Ok(out)
}

/// The sources recorded in a compile manifest: pinned id and the record's content hash, in the order given.
pub fn manifest_sources(sources: &[DatasetRecord]) -> Json {
    Json::Arr(
        sources
            .iter()
            .map(|r| {
                Json::obj()
                    .with("id", Json::s(&r.id))
                    .with("revision", Json::opt_s(&r.revision))
                    .with("content_hash", Json::Str(r.content_hash()))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::record::{classify_licence, Kind};

    fn src() -> DatasetRecord {
        let mut r = DatasetRecord::new(
            "huggingface",
            "hf:gvlassis/ClimbMix",
            Kind::Dataset,
            "ClimbMix",
            "u",
        );
        r.revision = Some("15905979e830dc1a9dc91ce2587a9c2b8fa62424".into());
        r.licence = classify_licence(Some("mit"));
        r
    }

    #[test]
    fn apply_fills_empty_fields_and_adds_one_step_and_refuses_a_conflicting_revision() {
        let mut a = Artifact::new("document", "text");
        a.repository = "gvlassis/ClimbMix".into();
        assert!(apply_one(&mut a, &[src()]).unwrap());
        assert_eq!(
            (a.source.as_str(), a.repository.as_str(), a.licence.as_str()),
            ("huggingface", "hf:gvlassis/ClimbMix", "MIT")
        );
        assert_eq!(a.revision, "15905979e830dc1a9dc91ce2587a9c2b8fa62424");
        assert_eq!(a.transformation_history.len(), 1);
        assert_eq!(a.transformation_history[0].tool, RESOLVE_TOOL);
        assert_eq!(
            a.transformation_history[0].version,
            "gvlassis/ClimbMix@15905979e830dc1a9dc91ce2587a9c2b8fa62424"
        );
        let mut b = Artifact::new("document", "text");
        b.repository = "hf:gvlassis/ClimbMix".into();
        b.revision = "deadbeef".into();
        assert!(apply_one(&mut b, &[src()]).unwrap_err().contains("pins"));
        let mut c = Artifact::new("document", "text");
        c.repository = "other/thing".into();
        assert!(!apply_one(&mut c, &[src()]).unwrap());
        assert!(c.transformation_history.is_empty());
        // a licence the record already carries is kept
        let mut d = Artifact::new("document", "t");
        d.source = "hf:gvlassis/ClimbMix".into();
        d.licence = "my-own".into();
        apply_one(&mut d, &[src()]).unwrap();
        assert_eq!(
            (d.licence.as_str(), d.source.as_str()),
            ("my-own", "huggingface")
        );
    }

    #[test]
    fn check_reports_disagreements() {
        let mut ok = Artifact::new("document", "a");
        ok.repository = "hf:gvlassis/ClimbMix".into();
        apply_one(&mut ok, &[src()]).unwrap();
        let mut bad_rev = ok.clone();
        bad_rev.revision = "x".into();
        let mut unknown = Artifact::new("document", "b");
        unknown.repository = "hf:nobody/nothing".into();
        let other = Artifact::new("document", "c");
        let c = check_records(&[ok, bad_rev, unknown, other], &[src()]);
        assert_eq!(
            (c.checked, c.matched, c.problems.len()),
            (4, 2, 2),
            "{:?}",
            c.problems
        );
    }

    #[test]
    fn slice_args_are_filled_and_conflicts_refused() {
        let dir = std::env::temp_dir().join(format!("cfcat-apply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("sources.json");
        crate::catalog::resolve::write_source(&p, &src()).unwrap();
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let base = v(&[
            "build",
            "--sources",
            p.to_str().unwrap(),
            "--source-id",
            "gvlassis/ClimbMix",
        ]);
        let out = expand_slice_args(&base).unwrap();
        let get = |n: &str| out.iter().position(|a| a == n).map(|i| out[i + 1].clone());
        assert_eq!(
            get("--source-rev").as_deref(),
            Some("15905979e830dc1a9dc91ce2587a9c2b8fa62424")
        );
        assert_eq!(get("--licence").as_deref(), Some("MIT"));
        assert_eq!(get("--gated").as_deref(), Some("false"));
        assert_eq!(get("--catalog-hash").unwrap().len(), 64);
        let mut conflict = base.clone();
        conflict.extend(v(&["--source-rev", "abc"]));
        assert!(expand_slice_args(&conflict)
            .unwrap_err()
            .contains("disagrees"));
        let mut same = base.clone();
        same.extend(v(&["--licence", "MIT"]));
        assert!(expand_slice_args(&same).is_ok());
        assert!(expand_slice_args(&v(&["build", "--sources", p.to_str().unwrap()])).is_err());
        assert_eq!(
            expand_slice_args(&v(&["build", "--x", "1"])).unwrap(),
            v(&["build", "--x", "1"])
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
