# Data compiler

`corpusforge compile RECORDS OUTDIR` turns canonical artifact records into six derived views that all carry their lineage and
the same split, plus a manifest whose hash identifies the data. The audits in [AUDITS.md](AUDITS.md) read that directory.

```text
corpusforge compile records.jsonl out/ [--ratios 90:5:5] [--seed S] [--commit SHA] [--seal]
out/records.jsonl          the records, with splits assigned, one canonical JSON object per line
out/views/raw_lm.jsonl     linked.jsonl  trajectories.jsonl  instruction.jsonl  preferences.jsonl  tasks.jsonl
out/manifest.json          hashes, counts, split config, tokenizer, toolchain digests, data_manifest_hash
out/lineage.json           the candidate lineage entries: data_manifest_sha256, tokenizer_sha256, commit, toolchain_digest
```

Code: `src/compiler/` (`record`, `split`, `views`, `chat`, `clean`, `build`, `json`). Library entry points are
`compiler::build::compile` and `compiler::views::compile_views`.

## The canonical record

One JSON object per line, canonical form (keys sorted by byte order, no whitespace, a single string-escape form, integers as
integers; `src/compiler/json.rs`). The reader is strict: unknown fields, duplicate keys and missing fields are errors.
There is no serde; the id is a content hash.

| field | meaning |
| --- | --- |
| `schema` | `1` |
| `artifact_id` | SHA-256 hex of the canonical record **without** `artifact_id` and `split` |
| `artifact_type` | `document spec implementation proof test instruction completion system_message user_message assistant_message tool_call tool_result final_answer preference task` |
| `source`, `repository`, `revision` | where it came from; free text, recorded not interpreted |
| `licence` | licence/access classification as a string. Recorded and never interpreted |
| `duplicate_family`, `project_family` | family labels the split is a function of |
| `task_id`, `session_id` | a task and the session that worked on it |
| `timestamp` | integer seconds; orders turns in a session and feeds the temporal audit |
| `parent_artifacts` | ids of the records this one was derived from or answers |
| `toolchain_digest` | digest of the toolchain/environment that produced or checked it |
| `verification` | `{status: verified / failed-as-repair-data / unknown, verifier_command, verifier_setting, spec_hash}` |
| `quality_labels` | strings |
| `split` | `train` / `validation` / `test`, assigned by the compiler |
| `raw_content_hash` | SHA-256 of the content as first received |
| `transformation_history` | steps `{tool, version, before, after}` (hashes of the content before and after) |
| `content` | the text |
| `call_id`, `outcome`, `teacher` | optional: ties a tool call to its result; outcome label of a run; teacher model id |

The id deliberately leaves out `split`: a split is a label computed later from the family, and assigning it must not change an
id that other records already name as a parent. Everything else, including the history and the pinned verifier setting, is in the id.

A history built through `Artifact::transform` always chains: `raw_content_hash` is the first `before`, each `after` is the next
`before`, and the last `after` is the hash of `content`. The cleaning step (`compiler::clean`) removes a byte-order mark, turns CR and
CRLF into LF, and drops C0 controls other than tab and newline. It does not strip trailing whitespace, collapse blank lines or
normalise Unicode; each of those changes the meaning of some language.

`--seal` accepts loose input instead: objects with `artifact_type` and `content` and any of the other fields (`parent_artifacts`
entries may be `#N`, the 0-based line of an earlier record). Defaults are filled, the history gets one `corpusforge-ingest` step (a true
statement: the content was ingested as given), and ids are computed. Without `--seal`, records must already carry matching ids.

## Splits

A split is a function of the family, never of the individual record. Records are grouped by union-find over: shared
`duplicate_family`, shared `project_family`, shared `session_id`, shared `task_id`, and parent links. Each group's key is its smallest
family label (project family if a member has one, else duplicate family, else the record's own id); the split is a SHA-256 bucket of
`seed NUL key` under the integer weights (`--ratios`, default `90:5:5`).

Inheritance rule, enforced in code (`compiler::split`, tests there): every descendant of an artifact, every row of every view, and every
pair derived from a session lands in the split of its root, because parent links, sessions and tasks are in the group. `check_inheritance`
is the independent check (no parent/child, family, session or task pair may straddle splits); `compile_views` refuses to run if it
finds one, and a view row whose records disagree on the split is an error, not a row.

The split follows the labels. If two near-duplicate texts carry different family labels they can be split apart; audit
`family-split` is the check for that, and upstream is where to fix the labels.

## The six views

Every row has `view`, `row_id`, `split`, `lineage`, `input_ids`, `target_ids`. `lineage` is
`{artifact_ids, root_ids, sources, licences, toolchain_digests, history_hash}`; `history_hash` is a hash over each member record's id and
canonical history, recomputed by the provenance audit.

1. **raw_lm**: the text of document-like records (document, spec, implementation, proof, test, instruction, completion) with `role` and `outcome`.
2. **linked**: one row per implementation that has a spec ancestor: spec, implementation, and the proof/test records that name the implementation as a parent.
3. **trajectories**: one row per `session_id`, turns ordered by timestamp. Each segment is `system`, `user`, `assistant` or `observation`. A
   `tool_result` is an `observation`: labelled so, **masked from loss** in the row's `mask` array, and never presented as model output. The row
   also stores `tokens` (the `chat-byte-v1` tokenizer: bytes 0-255 plus role/end markers 256-260) and `mask` (1 on assistant text and the
   assistant end marker only; the mask is a function of roles, so changing a tool token cannot change it).
4. **instruction**: an instruction-like record (`instruction`, `user_message`) with a completion-like child (`completion`, `assistant_message`, `final_answer`).
5. **preferences**: chosen/rejected completions of one prompt. Either executable (a verified and a failed completion of the same instruction;
   up to 16 rejected per chosen) or from a `preference` record whose content is JSON `{chosen_id, rejected_id, label_source, reviewers, judge, human_reviewed}`
   with both ids among its parents. Rows carry per-side prompt hashes and, when a verifier command exists, a `check`.
6. **tasks**: instruction, spec or task records that carry a verifier command, as executable task descriptions.

A failed proof or compiler error is not dropped. Its record keeps `outcome` and the role **`repair data`** (`Artifact::role()`), which
shows up in every view that includes it (`raw_lm.role`, `linked.role`/`outcomes`, `trajectories.role`/`outcomes`, instruction `role`).
Items that did not become a row are counted in `manifest.skipped` (for example, implementations with no spec).

## Manifest and lineage

`manifest.json` holds the input hash, record count and hash, split seed/weights/per-split record counts, the tokenizer id and hash,
every toolchain digest seen, the compiler version, the `--commit` value (recorded verbatim, empty if not given), and each view's file, row
count and SHA-256. `data_manifest_hash` is the SHA-256 of the manifest's canonical JSON without that field. It is the value to record as
a checkpoint's data manifest hash; the tokenizer hash and the toolchain digests are in the same file for the other lineage entries.
Loading in the audits re-verifies every hash, so an edited view or manifest fails closed.

`lineage.json` (written beside the manifest, since it contains the manifest's hash) carries the names the promotion controller's `lineage`
gate reads from a candidate (`docs/PROMOTION.md` in webtrainer-harness): `data_manifest_sha256`, `tokenizer_sha256`, `commit`, and
`toolchain_digest` (the single digest if all records agree on one, else null with all of them under `toolchain_digests`). `commit` is whatever
`--commit` was given; the promotion gate wants 40 hex characters, so pass the full SHA. Copy the values into `cand.json`; nothing here writes
that file.

## Not done

* No ingestion from real corpora: records come from whatever produces them. `--seal` only wraps loose JSONL.
* Family labels are taken as given; the compiler does not compute near-duplicate families (the audit checks them).
* `cleaning` is a library step (`compiler::clean::clean_record`), not a flag of `compile`.
* The tokenizer is a byte tokenizer with chat framing, not a learned one.
* Not run against a real corpus; see [AUDITS.md](AUDITS.md) for what was run.
