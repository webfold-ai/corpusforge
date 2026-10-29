//! The six derived views.
//!
//! Each row names the records it came from (`lineage`, `input_ids`, `target_ids`) and carries the split of those
//! records; a row whose records disagree on the split is a compile error, not a row. Views never drop a failed
//! artifact: a failed proof or compiler error keeps its outcome label and the role `repair data`.
//!
//! * `raw_lm`: the text of each document-like record.
//! * `linked`: spec -> implementation -> proof/test evidence, one row per implementation that has a spec.
//! * `trajectories`: a session as ordered turns. Tool results are `observation` turns, masked from loss in `mask` and
//!   never presented as model output; the tokens and the mask come from [`super::chat`].
//! * `instruction`: an instruction-like record and a completion-like child of it.
//! * `preferences`: chosen/rejected completions of one prompt, from executable outcomes or from recorded judgements.
//! * `tasks`: records that carry a verifier command, as executable task descriptions.

use super::chat::{self, Role, Seg};
use super::json::Json;
use super::record::{Artifact, Status};
use super::{push_to, split, KeyMap};
use crate::tokshard::sha256_hex;

pub const VIEW_NAMES: [&str; 6] = [
    "raw_lm",
    "linked",
    "trajectories",
    "instruction",
    "preferences",
    "tasks",
];

#[derive(Debug, Default)]
pub struct Views {
    pub raw_lm: Vec<Json>,
    pub linked: Vec<Json>,
    pub trajectories: Vec<Json>,
    pub instruction: Vec<Json>,
    pub preferences: Vec<Json>,
    pub tasks: Vec<Json>,
    /// Counts of things that did not become rows, and why.
    pub skipped: Vec<(String, i64)>,
}

impl Views {
    #[must_use]
    pub fn rows(&self, name: &str) -> &[Json] {
        match name {
            "raw_lm" => &self.raw_lm,
            "linked" => &self.linked,
            "trajectories" => &self.trajectories,
            "instruction" => &self.instruction,
            "preferences" => &self.preferences,
            "tasks" => &self.tasks,
            _ => &[],
        }
    }

    fn skip(&mut self, why: &str) {
        match self.skipped.iter_mut().find(|(k, _)| k == why) {
            Some((_, n)) => *n += 1,
            None => self.skipped.push((why.to_string(), 1)),
        }
    }
}

const INSTRUCTION_LIKE: [&str; 2] = ["instruction", "user_message"];
const COMPLETION_LIKE: [&str; 3] = ["completion", "assistant_message", "final_answer"];
const RAW_TYPES: [&str; 7] = [
    "document",
    "spec",
    "implementation",
    "proof",
    "test",
    "instruction",
    "completion",
];
/// Cap on parent-chain depth, so a malformed cycle terminates.
const MAX_DEPTH: usize = 64;

struct Ctx<'a> {
    recs: &'a [Artifact],
    by_id: KeyMap<usize>,
}

fn uniq_sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

impl Ctx<'_> {
    fn idx(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    /// Ids of the parentless (or dangling-parent) ancestors of `i`, itself included when it is one.
    fn roots(&self, i: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![(i, 0usize)];
        while let Some((k, d)) = stack.pop() {
            let r = &self.recs[k];
            let mut has = false;
            if d < MAX_DEPTH {
                for p in &r.parent_artifacts {
                    if let Some(j) = self.idx(p) {
                        stack.push((j, d + 1));
                        has = true;
                    }
                }
            }
            if !has {
                out.push(r.artifact_id.clone());
            }
        }
        uniq_sorted(out)
    }

    /// The lineage object and the common split of `ids`.
    fn lineage(&self, ids: &[usize]) -> Result<(Json, String), String> {
        let split = self.recs[ids[0]].split.clone();
        let mut roots = Vec::new();
        let mut sources = Vec::new();
        let mut licences = Vec::new();
        let mut toolchains = Vec::new();
        let mut hist_recs: Vec<&Artifact> = Vec::new();
        for &i in ids {
            let r = &self.recs[i];
            if r.split != split {
                return Err(format!(
                    "records {} and {} are in different splits ({} / {}) but feed one row",
                    self.recs[ids[0]].artifact_id, r.artifact_id, split, r.split
                ));
            }
            roots.extend(self.roots(i));
            sources.push(format!("{}|{}|{}", r.source, r.repository, r.revision));
            licences.push(r.licence.clone());
            if !r.toolchain_digest.is_empty() {
                toolchains.push(r.toolchain_digest.clone());
            }
            hist_recs.push(r);
        }
        let l = Json::obj()
            .with(
                "artifact_ids",
                Json::Arr(
                    ids.iter()
                        .map(|&i| Json::s(&self.recs[i].artifact_id))
                        .collect(),
                ),
            )
            .with("root_ids", Json::strs(&uniq_sorted(roots)))
            .with("sources", Json::strs(&uniq_sorted(sources)))
            .with("licences", Json::strs(&uniq_sorted(licences)))
            .with("toolchain_digests", Json::strs(&uniq_sorted(toolchains)))
            .with(
                "history_hash",
                Json::s(&history_hash(hist_recs.iter().copied())),
            );
        Ok((l, split))
    }

    fn id(&self, i: usize) -> &str {
        &self.recs[i].artifact_id
    }

    /// A row skeleton: view name, row id, split, lineage, input and target ids.
    fn row(&self, view: &str, inputs: &[usize], targets: &[usize]) -> Result<Json, String> {
        let all: Vec<usize> = inputs.iter().chain(targets).copied().collect();
        let (lin, split) = self.lineage(&all)?;
        let key: Vec<&str> = all.iter().map(|&i| self.id(i)).collect();
        Ok(Json::obj()
            .with("view", Json::s(view))
            .with(
                "row_id",
                Json::s(&sha256_hex(format!("{view}|{}", key.join(",")).as_bytes())),
            )
            .with("split", Json::s(&split))
            .with("lineage", lin)
            .with(
                "input_ids",
                Json::Arr(inputs.iter().map(|&i| Json::s(self.id(i))).collect()),
            )
            .with(
                "target_ids",
                Json::Arr(targets.iter().map(|&i| Json::s(self.id(i))).collect()),
            ))
    }

    /// Nearest ancestor-or-self of one of `types`, by breadth over parents.
    fn ancestor_of_type(&self, i: usize, types: &[&str]) -> Option<usize> {
        let mut frontier = vec![i];
        for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for &k in &frontier {
                for p in &self.recs[k].parent_artifacts {
                    if let Some(j) = self.idx(p) {
                        if types.contains(&self.recs[j].artifact_type.as_str()) {
                            return Some(j);
                        }
                        next.push(j);
                    }
                }
            }
            if next.is_empty() {
                return None;
            }
            frontier = next;
        }
        None
    }
}

fn history_json(r: &Artifact) -> Json {
    r.to_json()
        .get("transformation_history")
        .cloned()
        .unwrap_or(Json::Null)
}

/// The `history_hash` of a lineage: SHA-256 over each record's id and canonical transformation history, in order.
/// The provenance audit recomputes it from `records.jsonl`.
pub fn history_hash<'a>(recs: impl Iterator<Item = &'a Artifact>) -> String {
    let mut s = String::new();
    for r in recs {
        s.push_str(&r.artifact_id);
        s.push_str(&history_json(r).canonical());
    }
    sha256_hex(s.as_bytes())
}

fn text_hash(s: &str) -> String {
    sha256_hex(s.as_bytes())
}

fn role_of_record(r: &Artifact) -> Option<Role> {
    match r.artifact_type.as_str() {
        "system_message" => Some(Role::System),
        "user_message" => Some(Role::User),
        "assistant_message" | "final_answer" | "tool_call" => Some(Role::Assistant),
        "tool_result" => Some(Role::Observation),
        _ => None,
    }
}

/// Build all six views. Refuses duplicate ids and any split-inheritance violation, so a view can never mix splits.
pub fn compile_views(recs: &[Artifact]) -> Result<Views, String> {
    let mut by_id: KeyMap<usize> = KeyMap::new();
    for (i, r) in recs.iter().enumerate() {
        if by_id.get(&r.artifact_id).is_some() {
            return Err(format!("duplicate artifact_id {}", r.artifact_id));
        }
        by_id.put(&r.artifact_id, i);
    }
    let bad = split::check_inheritance(recs);
    if let Some(v) = bad.first() {
        return Err(format!(
            "split inheritance violated ({} place(s)); first: {} {} {}",
            bad.len(),
            v.kind,
            v.a,
            v.detail
        ));
    }
    let cx = Ctx { recs, by_id };
    let mut v = Views::default();
    raw_lm(&cx, &mut v)?;
    linked(&cx, &mut v)?;
    trajectories(&cx, &mut v)?;
    let pairs = instruction(&cx, &mut v)?;
    preferences(&cx, &pairs, &mut v)?;
    tasks(&cx, &mut v)?;
    Ok(v)
}

fn raw_lm(cx: &Ctx, v: &mut Views) -> Result<(), String> {
    for (i, r) in cx.recs.iter().enumerate() {
        if !RAW_TYPES.contains(&r.artifact_type.as_str()) {
            continue;
        }
        let row = cx
            .row("raw_lm", &[], &[i])?
            .with("text", Json::s(&r.content))
            .with("artifact_type", Json::s(&r.artifact_type))
            .with("role", Json::s(r.role()))
            .with("outcome", Json::opt_s(&r.outcome));
        v.raw_lm.push(row);
    }
    Ok(())
}

fn linked(cx: &Ctx, v: &mut Views) -> Result<(), String> {
    let mut evidence: KeyMap<Vec<usize>> = KeyMap::new();
    for (i, r) in cx.recs.iter().enumerate() {
        if r.artifact_type == "proof" || r.artifact_type == "test" {
            for p in &r.parent_artifacts {
                if let Some(j) = cx.idx(p) {
                    if cx.recs[j].artifact_type == "implementation" {
                        push_to(&mut evidence, p, i);
                    }
                }
            }
        }
    }
    for (i, r) in cx.recs.iter().enumerate() {
        if r.artifact_type != "implementation" {
            continue;
        }
        let Some(s) = cx.ancestor_of_type(i, &["spec"]) else {
            v.skip("implementation without a spec ancestor");
            continue;
        };
        let ev: Vec<usize> = evidence.get(&r.artifact_id).cloned().unwrap_or_default();
        let mut targets = vec![i];
        targets.extend(&ev);
        let mut outcomes: Vec<String> = Vec::new();
        let mut repair = r.verification.status == Status::Failed;
        for &k in std::iter::once(&i).chain(ev.iter()) {
            let e = &cx.recs[k];
            if e.verification.status == Status::Failed {
                repair = true;
                outcomes.push(e.outcome.clone().unwrap_or_else(|| "failed".into()));
            }
        }
        let role = if repair {
            "repair data"
        } else if !ev.is_empty()
            && ev
                .iter()
                .all(|&k| cx.recs[k].verification.status == Status::Verified)
        {
            "verified"
        } else {
            "unverified"
        };
        let ev_json: Vec<Json> = ev
            .iter()
            .map(|&k| {
                let e = &cx.recs[k];
                Json::obj()
                    .with("artifact_id", Json::s(&e.artifact_id))
                    .with("artifact_type", Json::s(&e.artifact_type))
                    .with("text", Json::s(&e.content))
                    .with("role", Json::s(e.role()))
                    .with("status", Json::s(e.verification.status.name()))
                    .with("outcome", Json::opt_s(&e.outcome))
            })
            .collect();
        let row = cx
            .row("linked", &[s], &targets)?
            .with("task_id", Json::s(&r.task_id))
            .with(
                "spec",
                Json::obj()
                    .with("artifact_id", Json::s(cx.id(s)))
                    .with("text", Json::s(&cx.recs[s].content)),
            )
            .with(
                "implementation",
                Json::obj()
                    .with("artifact_id", Json::s(&r.artifact_id))
                    .with("text", Json::s(&r.content))
                    .with("role", Json::s(r.role()))
                    .with("outcome", Json::opt_s(&r.outcome)),
            )
            .with("evidence", Json::Arr(ev_json))
            .with("role", Json::s(role))
            .with("outcomes", Json::strs(&uniq_sorted(outcomes)));
        v.linked.push(row);
    }
    Ok(())
}

fn trajectories(cx: &Ctx, v: &mut Views) -> Result<(), String> {
    let mut sessions: KeyMap<usize> = KeyMap::new();
    let mut order: Vec<Vec<usize>> = Vec::new();
    for (i, r) in cx.recs.iter().enumerate() {
        if role_of_record(r).is_none() {
            continue;
        }
        if r.session_id.is_empty() {
            v.skip("session message without a session_id");
            continue;
        }
        match sessions.get(&r.session_id) {
            Some(&k) => order[k].push(i),
            None => {
                sessions.put(&r.session_id, order.len());
                order.push(vec![i]);
            }
        }
    }
    for mut ids in order {
        ids.sort_by_key(|&i| (cx.recs[i].timestamp, i));
        let mut segs = Vec::new();
        let mut seg_json = Vec::new();
        let mut repair = false;
        let mut outcomes = Vec::new();
        for &i in &ids {
            let r = &cx.recs[i];
            let role = role_of_record(r).unwrap_or(Role::User);
            let seg = Seg {
                role,
                text: r.content.clone(),
            };
            if r.verification.status == Status::Failed {
                repair = true;
                outcomes.push(r.outcome.clone().unwrap_or_else(|| "failed".into()));
            }
            seg_json.push(
                Json::obj()
                    .with("role", Json::s(role.name()))
                    .with("artifact_id", Json::s(&r.artifact_id))
                    .with("artifact_type", Json::s(&r.artifact_type))
                    .with("timestamp", Json::Int(r.timestamp))
                    .with("text", Json::s(&r.content))
                    .with("call_id", Json::opt_s(&r.call_id))
                    .with("outcome", Json::opt_s(&r.outcome))
                    .with("record_role", Json::s(r.role()))
                    .with("n_tokens", Json::Int(chat::seg_len(&seg) as i64))
                    .with("trained", Json::Bool(role.trained())),
            );
            segs.push(seg);
        }
        let (toks, mask) = chat::encode_segments(&segs);
        let inputs: Vec<usize> = ids
            .iter()
            .copied()
            .filter(|&i| role_of_record(&cx.recs[i]) != Some(Role::Assistant))
            .collect();
        let targets: Vec<usize> = ids
            .iter()
            .copied()
            .filter(|&i| role_of_record(&cx.recs[i]) == Some(Role::Assistant))
            .collect();
        let first = &cx.recs[ids[0]];
        let row = cx
            .row("trajectories", &inputs, &targets)?
            .with("session_id", Json::s(&first.session_id))
            .with("task_id", Json::s(&first.task_id))
            .with(
                "role",
                Json::s(if repair { "repair data" } else { "trajectory" }),
            )
            .with("outcomes", Json::strs(&uniq_sorted(outcomes)))
            .with("tokenizer", Json::s(chat::CHAT_TOKENIZER_ID))
            .with("segments", Json::Arr(seg_json))
            .with(
                "tokens",
                Json::Arr(toks.iter().map(|&t| Json::Int(i64::from(t))).collect()),
            )
            .with(
                "mask",
                Json::Arr(mask.iter().map(|&m| Json::Int(i64::from(m))).collect()),
            );
        v.trajectories.push(row);
    }
    Ok(())
}

/// Instruction/completion rows; returns the (instruction, completion) index pairs for the preference view.
fn instruction(cx: &Ctx, v: &mut Views) -> Result<Vec<(usize, usize)>, String> {
    let mut pairs = Vec::new();
    for (i, r) in cx.recs.iter().enumerate() {
        if !COMPLETION_LIKE.contains(&r.artifact_type.as_str()) {
            continue;
        }
        for p in &r.parent_artifacts {
            let Some(j) = cx.idx(p) else { continue };
            if !INSTRUCTION_LIKE.contains(&cx.recs[j].artifact_type.as_str()) {
                continue;
            }
            pairs.push((j, i));
            let row = cx
                .row("instruction", &[j], &[i])?
                .with("prompt", Json::s(&cx.recs[j].content))
                .with("completion", Json::s(&r.content))
                .with("prompt_hash", Json::s(&text_hash(&cx.recs[j].content)))
                .with("completion_hash", Json::s(&text_hash(&r.content)))
                .with("role", Json::s(r.role()))
                .with("outcome", Json::opt_s(&r.outcome));
            v.instruction.push(row);
        }
    }
    Ok(pairs)
}

fn prompt_hash_of(cx: &Ctx, completion: usize) -> (String, String) {
    for p in &cx.recs[completion].parent_artifacts {
        if let Some(j) = cx.idx(p) {
            if INSTRUCTION_LIKE.contains(&cx.recs[j].artifact_type.as_str()) {
                return (text_hash(&cx.recs[j].content), cx.recs[j].content.clone());
            }
        }
    }
    (String::new(), String::new())
}

fn check_json(cx: &Ctx, chosen: usize, rejected: usize) -> Json {
    let (c, r) = (&cx.recs[chosen], &cx.recs[rejected]);
    // the command may sit on either completion or on the instruction (the task) they answer
    let prompt_cmd = c
        .parent_artifacts
        .iter()
        .filter_map(|p| cx.idx(p))
        .find_map(|j| cx.recs[j].verification.verifier_command.as_ref());
    let Some(cmd) = c
        .verification
        .verifier_command
        .as_ref()
        .or(r.verification.verifier_command.as_ref())
        .or(prompt_cmd)
    else {
        return Json::Null;
    };
    Json::obj()
        .with("command", Json::s(cmd))
        .with("setting", Json::s(&c.verification.verifier_setting))
        .with("chosen_status", Json::s(c.verification.status.name()))
        .with("rejected_status", Json::s(r.verification.status.name()))
        .with("chosen_outcome", Json::opt_s(&c.outcome))
        .with("rejected_outcome", Json::opt_s(&r.outcome))
}

#[allow(clippy::too_many_arguments)]
fn pref_row(
    cx: &Ctx,
    chosen: usize,
    rejected: usize,
    label_source: &str,
    reviewers: Json,
    judge: Json,
    human: bool,
    extra_parent: Option<usize>,
) -> Result<Json, String> {
    let (ch, cp) = prompt_hash_of(cx, chosen);
    let (rh, _) = prompt_hash_of(cx, rejected);
    let mut inputs: Vec<usize> = cx.recs[chosen]
        .parent_artifacts
        .iter()
        .filter_map(|p| cx.idx(p))
        .filter(|&j| INSTRUCTION_LIKE.contains(&cx.recs[j].artifact_type.as_str()))
        .collect();
    inputs.extend(extra_parent);
    let mut targets = vec![chosen, rejected];
    targets.dedup();
    Ok(cx
        .row("preferences", &inputs, &targets)?
        .with(
            "pair_id",
            Json::s(&sha256_hex(
                format!("{}|{}", cx.id(chosen), cx.id(rejected)).as_bytes(),
            )),
        )
        .with("prompt", Json::s(&cp))
        .with("prompt_hash", Json::s(&ch))
        .with(
            "chosen",
            Json::obj()
                .with("artifact_id", Json::s(cx.id(chosen)))
                .with("text", Json::s(&cx.recs[chosen].content))
                .with("prompt_hash", Json::s(&ch)),
        )
        .with(
            "rejected",
            Json::obj()
                .with("artifact_id", Json::s(cx.id(rejected)))
                .with("text", Json::s(&cx.recs[rejected].content))
                .with("prompt_hash", Json::s(&rh)),
        )
        .with("label_source", Json::s(label_source))
        .with("check", check_json(cx, chosen, rejected))
        .with("reviewers", reviewers)
        .with("judge", judge)
        .with("human_reviewed", Json::Bool(human)))
}

fn preferences(cx: &Ctx, pairs: &[(usize, usize)], v: &mut Views) -> Result<(), String> {
    // Executable pairs: a verified and a failed completion of the same instruction.
    let mut by_prompt: KeyMap<Vec<usize>> = KeyMap::new();
    let mut prompts: Vec<usize> = Vec::new();
    for &(j, i) in pairs {
        if by_prompt.get(cx.id(j)).is_none() {
            prompts.push(j);
        }
        push_to(&mut by_prompt, cx.id(j), i);
    }
    for j in prompts {
        let comps = by_prompt.get(cx.id(j)).cloned().unwrap_or_default();
        let good: Vec<usize> = comps
            .iter()
            .copied()
            .filter(|&c| cx.recs[c].verification.status == Status::Verified)
            .collect();
        let bad: Vec<usize> = comps
            .iter()
            .copied()
            .filter(|&c| cx.recs[c].verification.status == Status::Failed)
            .collect();
        for &g in &good {
            for &b in bad.iter().take(16) {
                v.preferences.push(pref_row(
                    cx,
                    g,
                    b,
                    "executable",
                    Json::Arr(vec![]),
                    Json::Null,
                    false,
                    None,
                )?);
            }
        }
    }
    // Recorded judgements: a `preference` record whose content is JSON naming the two completions.
    for (i, r) in cx.recs.iter().enumerate() {
        if r.artifact_type != "preference" {
            continue;
        }
        let j = Json::parse(&r.content)
            .map_err(|e| format!("preference record {}: {e}", r.artifact_id))?;
        let find = |k: &str| -> Result<usize, String> {
            let id = j
                .str_at(k)
                .ok_or_else(|| format!("preference record {} lacks `{k}`", r.artifact_id))?;
            if !r.parent_artifacts.iter().any(|p| p == id) {
                return Err(format!(
                    "preference record {}: `{k}` {id} is not among its parent_artifacts",
                    r.artifact_id
                ));
            }
            cx.idx(id).ok_or_else(|| {
                format!(
                    "preference record {}: `{k}` {id} is not in the corpus",
                    r.artifact_id
                )
            })
        };
        let (c, rj) = (find("chosen_id")?, find("rejected_id")?);
        let label_source = j
            .str_at("label_source")
            .ok_or_else(|| format!("preference record {} lacks label_source", r.artifact_id))?;
        if !["executable", "human", "judge"].contains(&label_source) {
            return Err(format!(
                "preference record {}: label_source `{label_source}` is not executable/human/judge",
                r.artifact_id
            ));
        }
        let reviewers = j.get("reviewers").cloned().unwrap_or(Json::Arr(vec![]));
        let judge = j.get("judge").cloned().unwrap_or(Json::Null);
        let human = j
            .get("human_reviewed")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        v.preferences.push(pref_row(
            cx,
            c,
            rj,
            label_source,
            reviewers,
            judge,
            human,
            Some(i),
        )?);
    }
    Ok(())
}

fn tasks(cx: &Ctx, v: &mut Views) -> Result<(), String> {
    for (i, r) in cx.recs.iter().enumerate() {
        if !["instruction", "spec", "task"].contains(&r.artifact_type.as_str()) {
            continue;
        }
        let Some(cmd) = &r.verification.verifier_command else {
            v.skip("task-like record without a verifier command");
            continue;
        };
        let row = cx
            .row("tasks", &[], &[i])?
            .with("task_id", Json::s(&r.task_id))
            .with("description", Json::s(&r.content))
            .with("verifier_command", Json::s(cmd))
            .with(
                "verifier_setting",
                Json::s(&r.verification.verifier_setting),
            )
            .with("spec_hash", Json::s(&r.verification.spec_hash))
            .with("toolchain_digest", Json::s(&r.toolchain_digest))
            .with("role", Json::s(r.role()));
        v.tasks.push(row);
    }
    Ok(())
}

/// Fixture builders shared by the compiler and audit tests.
#[cfg(test)]
pub mod fixtures {
    use super::super::record::{Artifact, Status};
    use super::super::split::{assign_splits, SplitConfig};

    pub fn sealed(mut a: Artifact) -> Artifact {
        a.seal();
        a
    }

    /// A record with provenance filled in the way a clean ingest would.
    pub fn base(
        t: &str,
        content: &str,
        dup: &str,
        proj: &str,
        sess: &str,
        ts: i64,
        parents: &[&Artifact],
    ) -> Artifact {
        let mut a = Artifact::new(t, content);
        a.source = "github".into();
        a.repository = format!("org/{proj}");
        a.revision = "abc1234".into();
        a.licence = "MIT".into();
        a.duplicate_family = dup.into();
        a.project_family = proj.into();
        a.session_id = sess.into();
        a.task_id = if sess.is_empty() {
            String::new()
        } else {
            format!("task-{sess}")
        };
        a.timestamp = ts;
        a.toolchain_digest = "tc-1".into();
        a.parent_artifacts = parents.iter().map(|p| p.artifact_id.clone()).collect();
        a.transform("corpusforge-clean", "1", |s| s.to_string());
        a.seal();
        a
    }

    /// Distinct prose, so near-duplicate checks do not fire on the fixture itself.
    pub fn prose(seed: usize) -> String {
        let words = [
            "amber", "bridge", "cobalt", "delta", "ember", "forge", "garnet", "harbor", "indigo",
            "jasper", "kelp", "lumen",
        ];
        let mut s = String::new();
        let mut x = seed.wrapping_mul(2654435761).wrapping_add(12345);
        for _ in 0..40 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            s.push_str(words[(x >> 33) as usize % words.len()]);
            s.push(' ');
        }
        format!("{s}#{seed}")
    }

    /// A compact corpus: `n` task families, each with a spec, a failed and a verified implementation with proofs, an
    /// instruction with a verified and a failed completion, and a tool-using session that ends in a final answer.
    /// Splits assigned.
    pub fn corpus(n: usize) -> Vec<Artifact> {
        let mut v = Vec::new();
        for i in 0..n {
            let p = format!("proj{i}");
            let t0 = 1_000 * i as i64;
            let spec = base(
                "spec",
                &format!("Specification {i}: {}", prose(i)),
                &format!("dup{i}"),
                &p,
                "",
                t0,
                &[],
            );
            let mut bad_impl = base(
                "implementation",
                &format!("fn solve_{i}() {{ todo!() }}\n"),
                &format!("dup{i}"),
                &p,
                "",
                t0 + 1,
                &[&spec],
            );
            bad_impl.verification.status = Status::Failed;
            bad_impl.outcome = Some("compile_error".into());
            let bad_impl = sealed(bad_impl);
            let good_impl = base(
                "implementation",
                &format!("fn solve_{i}() -> u32 {{ {i} }}\n"),
                &format!("dup{i}"),
                &p,
                "",
                t0 + 2,
                &[&spec],
            );
            let mut proof = base(
                "proof",
                &format!("theorem t{i} : solve_{i} = {i} := rfl\n"),
                &format!("dup{i}"),
                &p,
                "",
                t0 + 3,
                &[&good_impl],
            );
            proof.verification.status = Status::Verified;
            proof.verification.verifier_command = Some("test -s \"$ARTIFACT_PATH\"".into());
            proof.verification.verifier_setting = "lean-4.30".into();
            let proof = sealed(proof);
            let mut bad_proof = base(
                "proof",
                &format!("theorem t{i} : solve_{i} = 0 := by simp\n"),
                &format!("dup{i}"),
                &p,
                "",
                t0 + 4,
                &[&bad_impl],
            );
            bad_proof.verification.status = Status::Failed;
            bad_proof.outcome = Some("proof_failed".into());
            let bad_proof = sealed(bad_proof);
            let mut instr = base(
                "instruction",
                &format!("Write solve_{i}. {}", prose(1000 + i)),
                &format!("idup{i}"),
                &p,
                "",
                t0 + 5,
                &[],
            );
            instr.verification.verifier_command = Some("test -s \"$ARTIFACT_PATH\"".into());
            let instr = sealed(instr);
            let mut good_c = base(
                "completion",
                &format!("fn solve_{i}() -> u32 {{ {i} }}\n"),
                &format!("idup{i}"),
                &p,
                "",
                t0 + 6,
                &[&instr],
            );
            good_c.verification.status = Status::Verified;
            good_c.verification.verifier_command = Some("test -s \"$ARTIFACT_PATH\"".into());
            let good_c = sealed(good_c);
            let mut bad_c = base(
                "completion",
                &format!("fn solve_{i}() -> u32 {{ 0 }} // wrong\n"),
                &format!("idup{i}"),
                &p,
                "",
                t0 + 7,
                &[&instr],
            );
            bad_c.verification.status = Status::Failed;
            bad_c.outcome = Some("wrong_answer".into());
            let bad_c = sealed(bad_c);
            let s = format!("sess{i}");
            let user = base(
                "user_message",
                &format!("Please fix the build. {}", prose(2000 + i)),
                &format!("sdup{i}"),
                &p,
                &s,
                t0 + 10,
                &[],
            );
            let mut call = base(
                "tool_call",
                "{\"cmd\":\"cargo build\"}",
                &format!("sdup{i}"),
                &p,
                &s,
                t0 + 11,
                &[&user],
            );
            call.call_id = Some(format!("call-{i}"));
            let call = sealed(call);
            let mut obs = base(
                "tool_result",
                "error[E0308]: mismatched types",
                &format!("sdup{i}"),
                &p,
                &s,
                t0 + 12,
                &[&call],
            );
            obs.call_id = Some(format!("call-{i}"));
            obs.verification.status = Status::Failed;
            obs.outcome = Some("compile_error".into());
            let obs = sealed(obs);
            let fin = base(
                "final_answer",
                &format!(
                    "Changed the return type to u32 in solve_{i}. {}",
                    prose(3000 + i)
                ),
                &format!("sdup{i}"),
                &p,
                &s,
                t0 + 13,
                &[&obs],
            );
            v.extend([
                spec, bad_impl, good_impl, proof, bad_proof, instr, good_c, bad_c, user, call, obs,
                fin,
            ]);
        }
        assign_splits(
            &mut v,
            &SplitConfig::parse_weights("fixture", "2:1:1").unwrap(),
        );
        v
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn all_six_views_carry_lineage_and_one_split_per_row() {
        let recs = corpus(12);
        let v = compile_views(&recs).unwrap();
        for name in VIEW_NAMES {
            let rows = v.rows(name);
            assert!(!rows.is_empty(), "{name} is empty");
            for r in rows {
                let ids = r
                    .get("lineage")
                    .unwrap()
                    .get("artifact_ids")
                    .unwrap()
                    .as_arr()
                    .unwrap();
                assert!(!ids.is_empty(), "{name}: no lineage");
                let want = r.str_at("split").unwrap();
                for id in ids {
                    let rec = recs
                        .iter()
                        .find(|x| x.artifact_id == id.as_str().unwrap())
                        .unwrap();
                    assert_eq!(
                        rec.split, want,
                        "{name}: row split differs from a member record"
                    );
                }
                assert!(!r
                    .get("lineage")
                    .unwrap()
                    .get("root_ids")
                    .unwrap()
                    .as_arr()
                    .unwrap()
                    .is_empty());
                assert_eq!(r.str_at("view"), Some(name));
            }
        }
        assert_eq!(v.raw_lm.len(), 12 * 8);
        assert_eq!(v.linked.len(), 24);
        assert_eq!(v.trajectories.len(), 12);
        assert_eq!(v.instruction.len(), 24);
        assert_eq!(v.preferences.len(), 12);
        assert_eq!(v.tasks.len(), 12);
    }

    #[test]
    fn failed_artifacts_are_kept_as_repair_data_with_their_outcome() {
        let recs = corpus(3);
        let v = compile_views(&recs).unwrap();
        let repair: Vec<&Json> = v
            .linked
            .iter()
            .filter(|r| r.str_at("role") == Some("repair data"))
            .collect();
        assert_eq!(repair.len(), 3, "the failed implementation's row is kept");
        assert!(repair.iter().all(|r| r
            .get("outcomes")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .any(|o| o.as_str() == Some("compile_error") || o.as_str() == Some("proof_failed"))));
        assert!(v
            .raw_lm
            .iter()
            .any(|r| r.str_at("role") == Some("repair data")
                && r.str_at("outcome") == Some("proof_failed")));
        let t = &v.trajectories[0];
        assert_eq!(t.str_at("role"), Some("repair data"));
        assert_eq!(
            t.get("outcomes").unwrap().as_arr().unwrap()[0].as_str(),
            Some("compile_error")
        );
    }

    #[test]
    fn trajectory_observations_are_masked_and_labelled_observation() {
        let recs = corpus(2);
        let v = compile_views(&recs).unwrap();
        let t = &v.trajectories[0];
        let segs = t.get("segments").unwrap().as_arr().unwrap();
        let roles: Vec<&str> = segs.iter().map(|s| s.str_at("role").unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "observation", "assistant"]);
        let mask: Vec<i64> = t
            .get("mask")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .map(|m| m.as_i64().unwrap())
            .collect();
        let mut at = 0;
        for s in segs {
            let n = s.get("n_tokens").unwrap().as_i64().unwrap() as usize;
            let want = i64::from(s.str_at("role") == Some("assistant"));
            // the role marker is never trained; the text and end marker are, for assistant turns only
            assert_eq!(mask[at], 0);
            assert!(
                mask[at + 1..at + n].iter().all(|&m| m == want),
                "segment {:?}",
                s.str_at("role")
            );
            at += n;
        }
        assert_eq!(at, mask.len());
        // the observation is a target of nothing: it is an input id
        let inputs = t.get("input_ids").unwrap().as_arr().unwrap();
        assert!(inputs.iter().any(|i| recs.iter().any(
            |r| r.artifact_type == "tool_result" && Some(r.artifact_id.as_str()) == i.as_str()
        )));
    }

    #[test]
    fn preference_pairs_come_from_verified_vs_failed_completions_of_one_prompt() {
        let recs = corpus(2);
        let v = compile_views(&recs).unwrap();
        let p = &v.preferences[0];
        assert_eq!(p.str_at("label_source"), Some("executable"));
        assert_eq!(
            p.get("chosen").unwrap().str_at("prompt_hash"),
            p.get("rejected").unwrap().str_at("prompt_hash")
        );
        assert!(!p.get("check").unwrap().is_null());
    }

    #[test]
    fn a_split_violation_stops_compilation() {
        let mut recs = corpus(2);
        let s = if recs[1].split == "train" {
            "test"
        } else {
            "train"
        };
        recs[1].split = s.into();
        assert!(compile_views(&recs).unwrap_err().contains("inheritance"));
        let mut dup = corpus(1);
        dup.push(dup[0].clone());
        assert!(compile_views(&dup)
            .unwrap_err()
            .contains("duplicate artifact_id"));
    }
}
