//! The canonical artifact record.
//!
//! Every training example in every view is derived from records of this shape, and carries the ids of the records it
//! came from. The id is the SHA-256 of the record's canonical JSON with `artifact_id` and `split` left out: the id is
//! the identity of the content and its lineage, and the split is a label computed later from the family, so assigning
//! a split must not change an id that other records already name as a parent.
//!
//! Text fields that are empty mean "not recorded" and an audit may fail on that; `Option` fields are null when absent.
//! The licence/access string is recorded and never interpreted here.

use super::json::Json;
use crate::tokshard::sha256_hex;

/// Schema number written into every record.
pub const SCHEMA: i64 = 1;

/// Splits a record can land in.
pub const SPLITS: [&str; 3] = ["train", "validation", "test"];

/// What a record is. The first group is raw material, the second a task/spec chain, the third a session.
pub const TYPES: [&str; 13] = [
    "document",
    "spec",
    "implementation",
    "proof",
    "test",
    "instruction",
    "completion",
    "system_message",
    "user_message",
    "assistant_message",
    "tool_call",
    "tool_result",
    "final_answer",
];

/// Extra types that carry structured content (a JSON preference judgement, an executable task).
pub const EXTRA_TYPES: [&str; 2] = ["preference", "task"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Verified,
    /// Kept as repair data, never dropped.
    Failed,
    Unknown,
}

impl Status {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Status::Verified => "verified",
            Status::Failed => "failed-as-repair-data",
            Status::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Result<Status, String> {
        match s {
            "verified" => Ok(Status::Verified),
            "failed-as-repair-data" => Ok(Status::Failed),
            "unknown" => Ok(Status::Unknown),
            _ => Err(format!(
                "verification status `{s}` is not verified / failed-as-repair-data / unknown"
            )),
        }
    }
}

/// What was claimed about the artifact and with what check. `verifier_command` is run by the replay audit with the
/// artifact content in `$ARTIFACT_PATH`; a verified claim without one is unreplayable.
#[derive(Clone, Debug, PartialEq)]
pub struct Verification {
    pub status: Status,
    pub verifier_command: Option<String>,
    /// Pinned verifier setting (tool version, flags, seed), free text, hashed into the id.
    pub verifier_setting: String,
    /// SHA-256 of the spec the verifier checked against, hex, empty if none.
    pub spec_hash: String,
}

impl Verification {
    #[must_use]
    pub fn unknown() -> Verification {
        Verification {
            status: Status::Unknown,
            verifier_command: None,
            verifier_setting: String::new(),
            spec_hash: String::new(),
        }
    }
}

/// One transformation: the tool, its version, and the content hash before and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub tool: String,
    pub version: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Artifact {
    pub artifact_id: String,
    pub artifact_type: String,
    pub source: String,
    pub repository: String,
    pub revision: String,
    pub licence: String,
    pub duplicate_family: String,
    pub project_family: String,
    pub task_id: String,
    pub session_id: String,
    /// Seconds since the epoch; ordering inside a session and the temporal audit use it.
    pub timestamp: i64,
    pub parent_artifacts: Vec<String>,
    pub toolchain_digest: String,
    pub verification: Verification,
    pub quality_labels: Vec<String>,
    pub split: String,
    pub raw_content_hash: String,
    pub transformation_history: Vec<Step>,
    pub content: String,
    /// Ties a `tool_call` to its `tool_result`.
    pub call_id: Option<String>,
    /// Outcome label of a check or tool run (`compile_error`, `proof_failed`, `ok`, ...).
    pub outcome: Option<String>,
    /// Set when a teacher model generated the content.
    pub teacher: Option<String>,
}

impl Artifact {
    /// A record with every optional piece empty; callers fill what they know.
    #[must_use]
    pub fn new(artifact_type: &str, content: &str) -> Artifact {
        Artifact {
            artifact_id: String::new(),
            artifact_type: artifact_type.to_string(),
            source: String::new(),
            repository: String::new(),
            revision: String::new(),
            licence: String::new(),
            duplicate_family: String::new(),
            project_family: String::new(),
            task_id: String::new(),
            session_id: String::new(),
            timestamp: 0,
            parent_artifacts: Vec::new(),
            toolchain_digest: String::new(),
            verification: Verification::unknown(),
            quality_labels: Vec::new(),
            split: String::new(),
            raw_content_hash: sha256_hex(content.as_bytes()),
            transformation_history: Vec::new(),
            content: content.to_string(),
            call_id: None,
            outcome: None,
            teacher: None,
        }
    }

    /// Apply a transformation to the content and record the step. `before` is the hash of the current content, so a
    /// history built only through this method always chains.
    pub fn transform(&mut self, tool: &str, version: &str, f: impl FnOnce(&str) -> String) {
        let before = sha256_hex(self.content.as_bytes());
        let new = f(&self.content);
        let after = sha256_hex(new.as_bytes());
        self.content = new;
        self.transformation_history.push(Step {
            tool: tool.to_string(),
            version: version.to_string(),
            before,
            after,
        });
    }

    /// Json body. `with_id` and `with_split` are off when computing the id.
    fn body(&self, with_id: bool, with_split: bool) -> Json {
        let mut o = Json::obj()
            .with("schema", Json::Int(SCHEMA))
            .with("artifact_type", Json::s(&self.artifact_type))
            .with("source", Json::s(&self.source))
            .with("repository", Json::s(&self.repository))
            .with("revision", Json::s(&self.revision))
            .with("licence", Json::s(&self.licence))
            .with("duplicate_family", Json::s(&self.duplicate_family))
            .with("project_family", Json::s(&self.project_family))
            .with("task_id", Json::s(&self.task_id))
            .with("session_id", Json::s(&self.session_id))
            .with("timestamp", Json::Int(self.timestamp))
            .with("parent_artifacts", Json::strs(&self.parent_artifacts))
            .with("toolchain_digest", Json::s(&self.toolchain_digest))
            .with(
                "verification",
                Json::obj()
                    .with("status", Json::s(self.verification.status.name()))
                    .with(
                        "verifier_command",
                        Json::opt_s(&self.verification.verifier_command),
                    )
                    .with(
                        "verifier_setting",
                        Json::s(&self.verification.verifier_setting),
                    )
                    .with("spec_hash", Json::s(&self.verification.spec_hash)),
            )
            .with("quality_labels", Json::strs(&self.quality_labels))
            .with("raw_content_hash", Json::s(&self.raw_content_hash))
            .with(
                "transformation_history",
                Json::Arr(
                    self.transformation_history
                        .iter()
                        .map(|s| {
                            Json::obj()
                                .with("tool", Json::s(&s.tool))
                                .with("version", Json::s(&s.version))
                                .with("before", Json::s(&s.before))
                                .with("after", Json::s(&s.after))
                        })
                        .collect(),
                ),
            )
            .with("content", Json::s(&self.content))
            .with("call_id", Json::opt_s(&self.call_id))
            .with("outcome", Json::opt_s(&self.outcome))
            .with("teacher", Json::opt_s(&self.teacher));
        if with_id {
            o = o.with("artifact_id", Json::s(&self.artifact_id));
        }
        if with_split {
            o = o.with("split", Json::s(&self.split));
        }
        o
    }

    /// The id this record should carry.
    #[must_use]
    pub fn compute_id(&self) -> String {
        sha256_hex(self.body(false, false).canonical().as_bytes())
    }

    /// Set `artifact_id` from the content.
    pub fn seal(&mut self) {
        self.artifact_id = self.compute_id();
    }

    #[must_use]
    pub fn id_ok(&self) -> bool {
        self.artifact_id == self.compute_id()
    }

    #[must_use]
    pub fn to_json(&self) -> Json {
        self.body(true, true)
    }

    /// One canonical line.
    #[must_use]
    pub fn to_line(&self) -> String {
        self.to_json().canonical()
    }

    /// Strict read: every field must be present with the right type, unknown fields are an error.
    pub fn from_json(j: &Json) -> Result<Artifact, String> {
        let Json::Obj(fields) = j else {
            return Err("a record is a JSON object".into());
        };
        const KEYS: [&str; 23] = [
            "schema",
            "artifact_id",
            "artifact_type",
            "source",
            "repository",
            "revision",
            "licence",
            "duplicate_family",
            "project_family",
            "task_id",
            "session_id",
            "timestamp",
            "parent_artifacts",
            "toolchain_digest",
            "verification",
            "quality_labels",
            "split",
            "raw_content_hash",
            "transformation_history",
            "content",
            "call_id",
            "outcome",
            "teacher",
        ];
        for (k, _) in fields {
            if !KEYS.contains(&k.as_str()) {
                return Err(format!("unknown field `{k}`"));
            }
        }
        let st = |k: &str| -> Result<String, String> {
            j.get(k)
                .ok_or_else(|| format!("missing field `{k}`"))?
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("field `{k}` must be a string"))
        };
        let opt = |k: &str| -> Result<Option<String>, String> {
            match j.get(k) {
                None | Some(Json::Null) => Ok(None),
                Some(Json::Str(s)) => Ok(Some(s.clone())),
                Some(_) => Err(format!("field `{k}` must be a string or null")),
            }
        };
        let list = |v: &Json, k: &str| -> Result<Vec<String>, String> {
            v.as_arr()
                .ok_or_else(|| format!("field `{k}` must be an array"))?
                .iter()
                .map(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("`{k}` holds a non-string"))
                })
                .collect()
        };
        if j.get("schema").and_then(Json::as_i64) != Some(SCHEMA) {
            return Err(format!("schema must be {SCHEMA}"));
        }
        let v = j
            .get("verification")
            .ok_or("missing field `verification`")?;
        let verification = Verification {
            status: Status::parse(v.str_at("status").ok_or("verification.status missing")?)?,
            verifier_command: match v.get("verifier_command") {
                None | Some(Json::Null) => None,
                Some(Json::Str(s)) => Some(s.clone()),
                Some(_) => {
                    return Err("verification.verifier_command must be a string or null".into())
                }
            },
            verifier_setting: v
                .str_at("verifier_setting")
                .ok_or("verification.verifier_setting missing")?
                .to_string(),
            spec_hash: v
                .str_at("spec_hash")
                .ok_or("verification.spec_hash missing")?
                .to_string(),
        };
        let mut history = Vec::new();
        for s in j
            .get("transformation_history")
            .and_then(Json::as_arr)
            .ok_or("transformation_history must be an array")?
        {
            let g = |k: &str| {
                s.str_at(k)
                    .map(str::to_string)
                    .ok_or_else(|| format!("history step lacks `{k}`"))
            };
            history.push(Step {
                tool: g("tool")?,
                version: g("version")?,
                before: g("before")?,
                after: g("after")?,
            });
        }
        Ok(Artifact {
            artifact_id: st("artifact_id")?,
            artifact_type: st("artifact_type")?,
            source: st("source")?,
            repository: st("repository")?,
            revision: st("revision")?,
            licence: st("licence")?,
            duplicate_family: st("duplicate_family")?,
            project_family: st("project_family")?,
            task_id: st("task_id")?,
            session_id: st("session_id")?,
            timestamp: j
                .get("timestamp")
                .and_then(Json::as_i64)
                .ok_or("timestamp must be an integer")?,
            parent_artifacts: list(
                j.get("parent_artifacts")
                    .ok_or("missing field `parent_artifacts`")?,
                "parent_artifacts",
            )?,
            toolchain_digest: st("toolchain_digest")?,
            verification,
            quality_labels: list(
                j.get("quality_labels")
                    .ok_or("missing field `quality_labels`")?,
                "quality_labels",
            )?,
            split: st("split")?,
            raw_content_hash: st("raw_content_hash")?,
            transformation_history: history,
            content: st("content")?,
            call_id: opt("call_id")?,
            outcome: opt("outcome")?,
            teacher: opt("teacher")?,
        })
    }

    pub fn from_line(line: &str) -> Result<Artifact, String> {
        Artifact::from_json(&Json::parse(line)?)
    }

    /// The role this record plays in training data. A failed proof or compiler error is repair data with its outcome
    /// label, not a discarded row.
    #[must_use]
    pub fn role(&self) -> &'static str {
        match self.verification.status {
            Status::Failed => "repair data",
            Status::Verified => "verified",
            Status::Unknown => "unverified",
        }
    }

    /// Whether the type is one this schema knows.
    #[must_use]
    pub fn type_known(&self) -> bool {
        TYPES.contains(&self.artifact_type.as_str())
            || EXTRA_TYPES.contains(&self.artifact_type.as_str())
    }
}

/// Read a JSONL body into records, naming the line of the first bad one.
pub fn read_records(text: &str) -> Result<Vec<Artifact>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        out.push(Artifact::from_line(line).map_err(|e| format!("record line {}: {e}", n + 1))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_ignores_split_and_id_but_covers_everything_else() {
        let mut a = Artifact::new("document", "fn main() {}\n");
        a.source = "s".into();
        a.seal();
        let id = a.artifact_id.clone();
        a.split = "test".into();
        assert!(a.id_ok(), "a split label must not change the id");
        a.content.push('x');
        assert!(!a.id_ok());
        a.content.pop();
        a.quality_labels.push("q".into());
        assert!(!a.id_ok(), "labels are covered");
        a.quality_labels.clear();
        assert_eq!(a.compute_id(), id);
    }

    #[test]
    fn line_round_trip_and_strict_read() {
        let mut a = Artifact::new("tool_call", "{\"cmd\":\"ls\"}");
        a.call_id = Some("c1".into());
        a.verification.status = Status::Failed;
        a.transform("t", "1", |s| s.to_uppercase());
        a.seal();
        let line = a.to_line();
        assert_eq!(Artifact::from_line(&line).unwrap(), a);
        let extra = line.replacen('{', "{\"zz\":1,", 1);
        assert!(Artifact::from_line(&extra)
            .unwrap_err()
            .contains("unknown field"));
        assert!(Artifact::from_line("{}").is_err());
    }

    #[test]
    fn transform_chains_hashes_and_failed_status_is_repair_data() {
        let mut a = Artifact::new("proof", "a\r\nb");
        let raw = a.raw_content_hash.clone();
        a.transform("x", "1", |s| s.replace('\r', ""));
        a.transform("y", "2", |s| format!("{s}\n"));
        let h = &a.transformation_history;
        assert_eq!(h[0].before, raw);
        assert_eq!(h[0].after, h[1].before);
        assert_eq!(h[1].after, sha256_hex(a.content.as_bytes()));
        a.verification.status = Status::Failed;
        assert_eq!(a.role(), "repair data");
    }
}
