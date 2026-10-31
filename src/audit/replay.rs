//! Audit (f): verification replay.
//!
//! A recorded `verified` or `failed-as-repair-data` outcome with a pinned verifier command is re-run for a sample and
//! compared: exit status 0 must agree with `verified`, non-zero with `failed-as-repair-data`. The sample is the first
//! `--sample` claims ordered by SHA-256 of seed and id, so it is deterministic and not chosen by file order. A `verified`
//! claim with no recorded command is `unreplayable`: it is counted over the whole corpus, listed, and never counted as a
//! pass; more than `--max-unreplayable` (default 0) fails the audit. `unknown` records are not claims and are not run.
//! A recorded `spec_hash` must equal the SHA-256 of a spec, instruction or task ancestor, else the pinned spec is not the
//! one in the lineage.
//!
//! Commands run with `sh -c`, in a fresh temporary directory, with the artifact content in the file named by
//! `$ARTIFACT_PATH`, a cleared environment (only PATH and HOME), stdin and output discarded, and `--timeout` seconds. That
//! is a convenience, not a sandbox: a command from the data can still touch the machine, so replay refuses to run unless
//! `--allow-exec` is given, and without it any claim that needs a run fails the audit.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{clip, Config, Input, Report};
use crate::compiler::record::Status;
use crate::tokshard::sha256_hex;

/// Run `command` on `content`; `Ok(true)` if it exits 0.
pub fn run_command(
    command: &str,
    content: &str,
    timeout: Duration,
    tag: &str,
) -> Result<bool, String> {
    // unique per call: audits and tests run commands from several threads of one process
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "cf_replay_{}_{n}_{}",
        std::process::id(),
        sha256_hex(tag.as_bytes())
            .chars()
            .take(12)
            .collect::<String>()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| format!("temp dir: {e}"))?;
    let result = (|| {
        let file = dir.join("artifact.txt");
        std::fs::write(&file, content).map_err(|e| format!("write artifact: {e}"))?;
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&dir)
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into()),
            )
            .env("HOME", &dir)
            .env("ARTIFACT_PATH", &file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn sh: {e}"))?;
        let start = Instant::now();
        loop {
            match child.try_wait().map_err(|e| format!("wait: {e}"))? {
                Some(st) => return Ok(st.success()),
                None if start.elapsed() > timeout => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

pub fn audit(inp: &Input, cfg: &Config) -> Report {
    let mut r = Report::new("replay");
    let recs = &inp.records;
    let idx = inp.index();
    let (mut verified, mut failed, mut unreplayable) = (0, 0, 0);
    let mut claims: Vec<(String, usize)> = Vec::new();
    for (i, a) in recs.iter().enumerate() {
        match a.verification.status {
            Status::Verified => {
                verified += 1;
                if a.verification.verifier_command.is_none() {
                    unreplayable += 1;
                    r.example(format!(
                        "unreplayable: {} is `verified` with no verifier command",
                        clip(&a.artifact_id)
                    ));
                    continue;
                }
            }
            Status::Failed => {
                failed += 1;
                if a.verification.verifier_command.is_none() {
                    continue;
                }
            }
            Status::Unknown => continue,
        }
        claims.push((
            sha256_hex(format!("{}\u{0}{}", cfg.seed, a.artifact_id).as_bytes()),
            i,
        ));
    }
    claims.sort();
    let take = if cfg.sample == 0 {
        claims.len()
    } else {
        cfg.sample.min(claims.len())
    };
    let sample = &claims[..take];
    let (mut agree, mut mismatch, mut errors) = (0, 0, 0);
    if !sample.is_empty() && !cfg.allow_exec {
        r.fail("replay needs to run recorded verifier commands; pass --allow-exec to permit it (they execute shell from the data)");
    } else {
        for (_, i) in sample {
            let a = &recs[*i];
            let cmd = a.verification.verifier_command.as_deref().unwrap_or("");
            match run_command(
                cmd,
                &a.content,
                Duration::from_secs(cfg.timeout_secs),
                &a.artifact_id,
            ) {
                Ok(pass) => {
                    let claimed = a.verification.status == Status::Verified;
                    if pass == claimed {
                        agree += 1;
                    } else {
                        mismatch += 1;
                        r.example(format!(
                            "mismatch: {} recorded {} but the command {}",
                            clip(&a.artifact_id),
                            a.verification.status.name(),
                            if pass { "passed" } else { "failed" }
                        ));
                    }
                }
                Err(e) => {
                    errors += 1;
                    r.example(format!("could not replay {}: {e}", clip(&a.artifact_id)));
                }
            }
        }
    }
    // pinned spec hash must belong to an ancestor spec
    let (mut spec_checked, mut spec_bad) = (0, 0);
    for a in recs {
        if a.verification.spec_hash.is_empty() {
            continue;
        }
        spec_checked += 1;
        let mut frontier = vec![a.artifact_id.clone()];
        let mut found = false;
        for _ in 0..64 {
            let mut next = Vec::new();
            for id in &frontier {
                if let Some(&k) = idx.get(id) {
                    for p in &recs[k].parent_artifacts {
                        if let Some(&j) = idx.get(p) {
                            if matches!(
                                recs[j].artifact_type.as_str(),
                                "spec" | "instruction" | "task"
                            ) && sha256_hex(recs[j].content.as_bytes())
                                == a.verification.spec_hash
                            {
                                found = true;
                            }
                            next.push(recs[j].artifact_id.clone());
                        }
                    }
                }
            }
            if found || next.is_empty() {
                break;
            }
            frontier = next;
        }
        if !found {
            spec_bad += 1;
            r.example(format!(
                "{}: spec_hash {} matches no spec/instruction/task ancestor",
                clip(&a.artifact_id),
                clip(&a.verification.spec_hash)
            ));
        }
    }
    r.count("verified_claims", verified);
    r.count("failed_claims", failed);
    r.count("unreplayable", unreplayable);
    r.count("sampled", sample.len());
    r.count("replay_agree", agree);
    r.count("replay_mismatch", mismatch);
    r.count("replay_errors", errors);
    r.count("spec_hash_checked", spec_checked);
    r.count("spec_hash_unresolved", spec_bad);
    if mismatch + errors + spec_bad > 0 {
        r.fail("a recorded verification outcome did not reproduce, or a pinned spec is not in the lineage");
    }
    if unreplayable > cfg.max_unreplayable {
        r.fail(&format!("{unreplayable} verified claim(s) have no verifier command and are unreplayable (allowed {})", cfg.max_unreplayable));
    }
    r.note("unreplayable claims are never counted as passes; replay is not sandboxed");
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::testing::{clean_input, input_of};
    use crate::compiler::views::fixtures::{base, corpus, sealed};

    fn exec() -> Config {
        Config {
            allow_exec: true,
            sample: 0,
            ..Config::default()
        }
    }

    #[test]
    fn recorded_outcomes_that_reproduce_pass() {
        let r = audit(&clean_input(), &exec());
        assert!(r.passed, "{:?}", r.examples);
        assert!(
            r.get("replay_agree") >= 8,
            "every fixture proof carries a command that is replayed"
        );
        assert_eq!(r.get("replay_mismatch"), 0);
    }

    #[test]
    fn without_allow_exec_the_audit_fails_closed() {
        let r = audit(
            &clean_input(),
            &Config {
                allow_exec: false,
                ..Config::default()
            },
        );
        assert!(!r.passed);
        assert_eq!(r.get("replay_agree"), 0);
    }

    #[test]
    fn a_recorded_pass_that_fails_on_replay_and_a_recorded_fail_that_passes_are_mismatches() {
        let mut recs = corpus(3);
        let mut liar = base("proof", "", "lie", "projLie", "", 1, &[]);
        liar.verification.status = Status::Verified;
        liar.verification.verifier_command = Some("test -s \"$ARTIFACT_PATH\"".into()); // empty content: command fails
        let mut flip = base("proof", "nonempty", "lie", "projLie", "", 2, &[]);
        flip.verification.status = Status::Failed;
        flip.verification.verifier_command = Some("test -s \"$ARTIFACT_PATH\"".into()); // passes, but claimed failed
        recs.extend([sealed(liar), sealed(flip)]);
        let r = audit(&input_of(&recs), &exec());
        assert!(!r.passed);
        assert_eq!(r.get("replay_mismatch"), 2);
    }

    #[test]
    fn verified_without_a_command_is_unreplayable_counted_and_fails_by_default() {
        let mut recs = corpus(2);
        let mut v = base("proof", "qed", "nc", "projNC", "", 1, &[]);
        v.verification.status = Status::Verified;
        recs.push(sealed(v));
        let inp = input_of(&recs);
        let r = audit(&inp, &exec());
        assert_eq!(r.get("unreplayable"), 1);
        assert!(!r.passed);
        assert!(r.examples.iter().any(|e| e.starts_with("unreplayable")));
        let lax = Config {
            max_unreplayable: 1,
            ..exec()
        };
        let r2 = audit(&inp, &lax);
        assert!(r2.passed, "{:?}", r2.notes);
        assert_eq!(
            r2.get("unreplayable"),
            1,
            "still counted, never turned into a pass"
        );
        assert_eq!(r2.get("verified_claims"), 5);
    }

    #[test]
    fn a_spec_hash_not_in_the_lineage_fails_and_a_timeout_is_an_error() {
        let mut inp = clean_input();
        let p = inp
            .records
            .iter()
            .position(|a| a.artifact_type == "proof" && a.verification.status == Status::Verified)
            .unwrap();
        inp.records[p].verification.spec_hash = "00".repeat(32);
        let r = audit(&inp, &exec());
        assert_eq!(r.get("spec_hash_unresolved"), 1);
        assert!(run_command("sleep 5", "x", Duration::from_millis(100), "t").is_err());
        assert_eq!(
            run_command("exit 3", "x", Duration::from_secs(5), "t2"),
            Ok(false)
        );
        assert_eq!(
            run_command(
                "grep -q hello \"$ARTIFACT_PATH\"",
                "say hello",
                Duration::from_secs(5),
                "t3"
            ),
            Ok(true)
        );
    }

    #[test]
    fn the_spec_hash_of_a_real_ancestor_passes() {
        let mut recs = corpus(2);
        let spec = recs
            .iter()
            .find(|a| a.artifact_type == "spec")
            .unwrap()
            .clone();
        let h = sha256_hex(spec.content.as_bytes());
        let imp_i = recs
            .iter()
            .position(|a| {
                a.parent_artifacts == vec![spec.artifact_id.clone()]
                    && a.artifact_type == "implementation"
                    && a.verification.status == Status::Unknown
            })
            .unwrap();
        let imp_id = recs[imp_i].artifact_id.clone();
        let proof_i = recs
            .iter()
            .position(|a| a.artifact_type == "proof" && a.parent_artifacts == vec![imp_id.clone()])
            .unwrap();
        recs[proof_i].verification.spec_hash = h;
        recs[proof_i].seal();
        let r = audit(&input_of(&recs), &exec());
        assert_eq!(r.get("spec_hash_checked"), 1);
        assert_eq!(r.get("spec_hash_unresolved"), 0, "{:?}", r.examples);
    }
}
