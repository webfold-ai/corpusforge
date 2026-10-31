//! Split assignment and the inheritance rule.
//!
//! A split is a function of the family, never of the individual record. Records are grouped by union-find over
//! shared `duplicate_family`, shared `project_family`, shared `session_id`, shared `task_id`, and parent links, so a
//! near-duplicate family, the project it came from, a session, a task and every descendant of an artifact end up in one
//! group. The group's key is its smallest family label (the project family if a member has one, else the duplicate
//! family, else the record's own id), and the split is a hash bucket of that key under the configured seed. Because the
//! key is a property of the group, every descendant of an artifact lands in the split of its root.
//!
//! [`check_inheritance`] is the independent check: it does not look at how splits were assigned, only at whether any
//! parent/child pair, shared-family pair, shared-session pair or shared-task pair straddles two splits.

use super::record::{Artifact, SPLITS};
use super::KeyMap;
use crate::tokshard::sha256_hex;

/// Seed and integer weights for train / validation / test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitConfig {
    pub seed: String,
    pub weights: [u32; 3],
}

impl Default for SplitConfig {
    fn default() -> Self {
        SplitConfig {
            seed: "corpusforge-split-v1".into(),
            weights: [90, 5, 5],
        }
    }
}

impl SplitConfig {
    /// `"90:5:5"`.
    pub fn parse_weights(seed: &str, text: &str) -> Result<SplitConfig, String> {
        let parts: Vec<&str> = text.split(':').collect();
        if parts.len() != 3 {
            return Err(format!("--ratios `{text}` must be TRAIN:VALIDATION:TEST"));
        }
        let mut w = [0u32; 3];
        for (i, p) in parts.iter().enumerate() {
            w[i] = p
                .trim()
                .parse()
                .map_err(|_| format!("--ratios `{text}`: `{p}` is not an integer"))?;
        }
        if w.iter().sum::<u32>() == 0 {
            return Err("--ratios must not all be zero".into());
        }
        Ok(SplitConfig {
            seed: seed.to_string(),
            weights: w,
        })
    }

    /// The split for a group key.
    #[must_use]
    pub fn bucket(&self, key: &str) -> &'static str {
        let d = sha256_hex(format!("{}\u{0}{}", self.seed, key).as_bytes());
        let v = u64::from_str_radix(&d[..16], 16).unwrap_or(0);
        let total: u64 = self.weights.iter().map(|&x| u64::from(x)).sum();
        let mut r = v % total;
        for (i, &w) in self.weights.iter().enumerate() {
            if r < u64::from(w) {
                return SPLITS[i];
            }
            r -= u64::from(w);
        }
        SPLITS[0]
    }
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    if ra != rb {
        let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
        parent[hi] = lo;
    }
}

/// Union `i` with the first record seen under `label` (a tagged string key).
fn link(first: &mut KeyMap<usize>, parent: &mut [usize], label: &str, i: usize) {
    match first.get(label) {
        Some(&j) => union(parent, i, j),
        None => first.put(label, i),
    }
}

/// For each record the lowest index in its group.
#[must_use]
pub fn groups(records: &[Artifact]) -> Vec<usize> {
    let n = records.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut by_id: KeyMap<usize> = KeyMap::new();
    for (i, r) in records.iter().enumerate() {
        by_id.put(&r.artifact_id, i);
    }
    let mut first: KeyMap<usize> = KeyMap::new();
    for (i, r) in records.iter().enumerate() {
        for (tag, v) in [
            ("dup", &r.duplicate_family),
            ("proj", &r.project_family),
            ("sess", &r.session_id),
            ("task", &r.task_id),
        ] {
            if !v.is_empty() {
                link(&mut first, &mut parent, &format!("{tag}\u{0}{v}"), i);
            }
        }
        for p in &r.parent_artifacts {
            if let Some(&j) = by_id.get(p) {
                union(&mut parent, i, j);
            }
        }
    }
    (0..n).map(|i| find(&mut parent, i)).collect()
}

/// The family label a record offers as a group key.
fn label_of(r: &Artifact) -> &str {
    if !r.project_family.is_empty() {
        &r.project_family
    } else if !r.duplicate_family.is_empty() {
        &r.duplicate_family
    } else {
        &r.artifact_id
    }
}

/// The key of each record's group: the smallest label among its members.
#[must_use]
pub fn group_keys(records: &[Artifact]) -> Vec<String> {
    let g = groups(records);
    let mut best: Vec<Option<&str>> = vec![None; records.len()];
    for (i, r) in records.iter().enumerate() {
        let l = label_of(r);
        let slot = &mut best[g[i]];
        if slot.is_none_or(|b| l < b) {
            *slot = Some(l);
        }
    }
    (0..records.len())
        .map(|i| best[g[i]].unwrap_or("").to_string())
        .collect()
}

/// Set `split` on every record from its group key.
pub fn assign_splits(records: &mut [Artifact], cfg: &SplitConfig) {
    let keys = group_keys(records);
    for (r, k) in records.iter_mut().zip(keys) {
        r.split = cfg.bucket(&k).to_string();
    }
}

/// One place where the inheritance rule fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// `parent-child`, `family`, `session`, `task`, or `split-name`.
    pub kind: &'static str,
    pub a: String,
    pub b: String,
    pub detail: String,
}

/// Every pair that the rule says must share a split but does not. Empty means the rule holds.
#[must_use]
pub fn check_inheritance(records: &[Artifact]) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut by_id: KeyMap<usize> = KeyMap::new();
    for (i, r) in records.iter().enumerate() {
        by_id.put(&r.artifact_id, i);
        if !SPLITS.contains(&r.split.as_str()) {
            out.push(Violation {
                kind: "split-name",
                a: r.artifact_id.clone(),
                b: String::new(),
                detail: format!("split `{}` is not one of train/validation/test", r.split),
            });
        }
    }
    let mut first: KeyMap<usize> = KeyMap::new();
    for (i, r) in records.iter().enumerate() {
        for p in &r.parent_artifacts {
            if let Some(&j) = by_id.get(p) {
                if records[j].split != r.split {
                    out.push(Violation {
                        kind: "parent-child",
                        a: p.clone(),
                        b: r.artifact_id.clone(),
                        detail: format!("parent in {}, child in {}", records[j].split, r.split),
                    });
                }
            }
        }
        for (tag, kind, v) in [
            ("dup", "family", &r.duplicate_family),
            ("proj", "family", &r.project_family),
            ("sess", "session", &r.session_id),
            ("task", "task", &r.task_id),
        ] {
            if v.is_empty() {
                continue;
            }
            let label = format!("{tag}\u{0}{v}");
            match first.get(&label) {
                Some(&j) => {
                    if records[j].split != r.split {
                        out.push(Violation {
                            kind,
                            a: records[j].artifact_id.clone(),
                            b: r.artifact_id.clone(),
                            detail: format!(
                                "{tag} `{v}` is in {} and in {}",
                                records[j].split, r.split
                            ),
                        });
                    }
                }
                None => first.put(&label, i),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(
        t: &str,
        content: &str,
        dup: &str,
        proj: &str,
        sess: &str,
        parents: &[&Artifact],
    ) -> Artifact {
        let mut a = Artifact::new(t, content);
        a.duplicate_family = dup.into();
        a.project_family = proj.into();
        a.session_id = sess.into();
        a.parent_artifacts = parents.iter().map(|p| p.artifact_id.clone()).collect();
        a.seal();
        a
    }

    /// Many independent families, some with descendants.
    fn corpus() -> Vec<Artifact> {
        let mut v = Vec::new();
        for i in 0..200 {
            let root = rec(
                "document",
                &format!("root {i}"),
                &format!("d{i}"),
                &format!("p{}", i / 3),
                "",
                &[],
            );
            let spec = rec(
                "spec",
                &format!("spec {i}"),
                "",
                "",
                &format!("s{i}"),
                &[&root],
            );
            let imp = rec(
                "implementation",
                &format!("impl {i}"),
                &format!("d{i}"),
                "",
                "",
                &[&spec],
            );
            v.extend([root, spec, imp]);
        }
        v
    }

    #[test]
    fn every_descendant_lands_in_the_split_of_its_root() {
        let mut v = corpus();
        assign_splits(&mut v, &SplitConfig::default());
        assert!(check_inheritance(&v).is_empty());
        for i in (0..v.len()).step_by(3) {
            assert_eq!(v[i].split, v[i + 1].split);
            assert_eq!(v[i].split, v[i + 2].split);
        }
        // all three splits are in use at 90:5:5 over 67 groups with a different seed mix
        let cfg = SplitConfig::parse_weights("t", "1:1:1").unwrap();
        assign_splits(&mut v, &cfg);
        for s in SPLITS {
            assert!(v.iter().any(|r| r.split == s), "no record in {s}");
        }
        assert!(check_inheritance(&v).is_empty());
    }

    #[test]
    fn split_depends_on_the_family_not_the_record() {
        let mut v = corpus();
        // two unrelated records that share only a duplicate family (different content, ids, sessions)
        let x = rec("document", "alpha", "shared-fam", "", "sx", &[]);
        let y = rec("document", "beta", "shared-fam", "", "sy", &[]);
        v.extend([x, y]);
        let cfg = SplitConfig::parse_weights("seed-b", "1:1:1").unwrap();
        assign_splits(&mut v, &cfg);
        let n = v.len();
        assert_eq!(v[n - 2].split, v[n - 1].split);
        // a family spanning two project labels pulls both projects into one group
        let mut w = vec![
            rec("document", "a", "fam", "projA", "", &[]),
            rec("document", "b", "fam", "projB", "", &[]),
            rec("document", "c", "", "projB", "", &[]),
        ];
        assign_splits(&mut w, &cfg);
        assert!(w.iter().all(|r| r.split == w[0].split));
    }

    #[test]
    fn a_hand_broken_split_is_reported_for_each_kind_of_link() {
        let mut v = corpus();
        assign_splits(&mut v, &SplitConfig::default());
        let other = |s: &str| if s == "train" { "test" } else { "train" }.to_string();
        let s = other(&v[2].split);
        v[2].split = s; // the implementation, child of the spec
        let bad = check_inheritance(&v);
        assert!(bad.iter().any(|x| x.kind == "parent-child"), "{bad:?}");
        let mut w = corpus();
        assign_splits(&mut w, &SplitConfig::default());
        let s = other(&w[1].split);
        w[1].split = s; // the spec: its session s0 is shared with nobody, so only the parent link catches it
        assert!(check_inheritance(&w)
            .iter()
            .any(|x| x.kind == "parent-child"));
        let mut z = vec![
            rec("user_message", "q", "", "", "S", &[]),
            rec("assistant_message", "a", "", "", "S", &[]),
        ];
        z[0].split = "train".into();
        z[1].split = "test".into();
        assert!(check_inheritance(&z).iter().any(|x| x.kind == "session"));
        z[0].session_id.clear();
        z[1].session_id.clear();
        z[0].duplicate_family = "F".into();
        z[1].duplicate_family = "F".into();
        assert!(check_inheritance(&z).iter().any(|x| x.kind == "family"));
        z[0].split = "dev".into();
        assert!(check_inheritance(&z).iter().any(|x| x.kind == "split-name"));
    }

    #[test]
    fn weights_parse_and_bucket_is_deterministic() {
        assert!(SplitConfig::parse_weights("s", "1:2").is_err());
        assert!(SplitConfig::parse_weights("s", "0:0:0").is_err());
        let c = SplitConfig::parse_weights("s", "0:0:1").unwrap();
        assert_eq!(c.bucket("anything"), "test");
        let d = SplitConfig::default();
        assert_eq!(d.bucket("k"), d.bucket("k"));
    }
}
