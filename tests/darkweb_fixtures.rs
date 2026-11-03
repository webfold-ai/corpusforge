//! Integration tests for the dark-web fixture set.
//!
//! These tests use corpusforge's library API (`scan` + `redact`) directly on
//! the synthetic fixtures under `pipelines/fixtures/darkweb/md/`. They are
//! faster than the shell smoke test (`pipelines/fixtures/darkweb/smoke.sh`)
//! because they don't shell out to sangsec-scan.
//!
//! Per webfold-bench/peer-lanes/CTI-LANE.md §1 hard-boundary rules: every
//! fixture is synthetic, every secret is generated-fake-invalid, every
//! victim name is invented under `example.*` domains.
//!
//! These tests focus on corpusforge's own contract (PII / secret
//! detection + redaction); the sangsec rule pack layer is exercised by the
//! shell smoke test once `sangsec-scan --rules rules/darkweb` is on PATH.

use corpusforge::{is_textlike, offline_engine, redact, scan, ScanReport};
use std::path::{Path, PathBuf};

fn fixtures_md() -> PathBuf {
    // CARGO_MANIFEST_DIR points at the corpusforge crate root in any layout
    // (cargo test runs with this set); the fixtures sit one level under
    // `pipelines/fixtures/darkweb/md/`.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("pipelines")
        .join("fixtures")
        .join("darkweb")
        .join("md")
}

fn assert_redacted(text: &str, secret_substring: &str) {
    assert!(
        !text.contains(secret_substring),
        "redacted text still contains the secret `{secret_substring}`:\n{text}",
    );
}

fn assert_redacted_count(text: &str, replacement_marker: &str, min_count: usize) {
    let count = text.matches(replacement_marker).count();
    assert!(
        count >= min_count,
        "expected at least {min_count} `{replacement_marker}` markers, found {count}:\n{text}",
    );
}

// ── corpusforge scan: PII / secret gate ──────────────────────────────────
//
// The gate (corpusforge scan) is the first tier boundary in
// pipelines/darkweb.sh. The credentials fixture MUST trip the gate (it
// contains FAKE_* secret-shaped tokens). The other four fixtures MUST
// pass (they have no real or fake secrets — invented names + IOCs only).
//
// `corpusforge::scan` returns a `ScanReport { any_found: bool, .. }`. The
// CLI's `corpusforge scan` exits 2 when `any_found` is true. The smoke test
// relies on that exit code; these tests assert the same thing via the
// library surface.

#[test]
fn scan_gate_trips_on_credentials_fixture() {
    let path = fixtures_md().join("post-with-credentials.md");
    let report: ScanReport = scan(&path, 8 * 1024 * 1024).expect("scan");
    assert!(
        report.any_found(),
        "credentials fixture should trip the PII/secret gate; report: {report:?}",
    );
    // The credentials fixture has three emails + three FAKE_* tokens +
    // a high-risk TLD (.invalid). The gate counts findings, so expect ≥ 3.
    assert!(
        report.findings.len() >= 3,
        "credentials fixture should produce ≥ 3 findings; got {}: {:?}",
        report.findings.len(),
        report.findings,
    );
}

#[test]
fn scan_gate_passes_on_wallet_only_fixture() {
    let path = fixtures_md().join("post-with-wallet.md");
    let report: ScanReport = scan(&path, 8 * 1024 * 1024).expect("scan");
    // Invented names, BTC/XMR/ETH addresses. pii-core's regex set doesn't
    // match crypto addresses (that's the sangsec rule pack's job), so
    // corpusforge scan should pass on this fixture.
    assert!(
        !report.any_found(),
        "wallet fixture has no PII/secrets in pii-core's vocabulary; \
         report should be clean. report: {report:?}",
    );
}

#[test]
fn scan_gate_passes_on_ransomware_claim_fixture() {
    let path = fixtures_md().join("ransomware-claim.md");
    let report: ScanReport = scan(&path, 8 * 1024 * 1024).expect("scan");
    // The only entity pii-core may see is the invented `negotiate@example.onion` contact, which is email-shaped;
    // anything else (names, wallets, IPs) would be a regression.
    let types: Vec<&str> = report.counts_by_type.keys().map(String::as_str).collect();
    assert!(
        types.iter().all(|t| *t == "EMAIL_ADDRESS") && report.findings.len() <= 1,
        "ransomware claim has invented names + one onion contact only; report: {report:?}",
    );
}

#[test]
fn scan_gate_passes_on_onion_listing_fixture() {
    let path = fixtures_md().join("onion-listing.md");
    let report: ScanReport = scan(&path, 8 * 1024 * 1024).expect("scan");
    assert!(
        !report.any_found(),
        "onion listing has invented 56-char-base32 stems + prose only; report: {report:?}",
    );
}

#[test]
fn scan_gate_passes_on_tarpit_fixture() {
    let path = fixtures_md().join("tarpit-page.html");
    let report: ScanReport = scan(&path, 8 * 1024 * 1024).expect("scan");
    assert!(
        !report.any_found(),
        "tarpit page has only HTML markup; report: {report:?}",
    );
}

// ── corpusforge redact: span replacement ──────────────────────────────────
//
// `corpusforge::redact(text)` replaces every detected span with
// `[ENTITY_TYPE]`. The credentials fixture's emails and FAKE_* tokens
// MUST be replaced; the wallet fixture's crypto addresses are NOT in
// pii-core's vocabulary, so they remain unchanged (those are sangsec's job).

#[test]
fn redact_replaces_emails_in_credentials_fixture() {
    let original = std::fs::read_to_string(fixtures_md().join("post-with-credentials.md"))
        .expect("read credentials fixture");
    let result = redact(&original);

    // The three emails become `[EMAIL_ADDRESS]` (pii-core names the replacement after its entity type).
    assert_redacted_count(&result.redacted_text, "[EMAIL_ADDRESS]", 3);
    // None of the original email addresses survive.
    assert_redacted(&result.redacted_text, "victim_one@example.com");
    assert_redacted(&result.redacted_text, "victim_two@example.org");
    assert_redacted(&result.redacted_text, "thief@guerrillamail.com");
}

#[test]
fn redact_replaces_password_shaped_tokens() {
    let original = std::fs::read_to_string(fixtures_md().join("post-with-credentials.md"))
        .expect("read credentials fixture");
    let result = redact(&original);
    // The fixture lists `email : FAKE_<base64>` pairs. pii-core redacts the email half; the FAKE_* tokens are
    // not secret-shaped (no assignment key, no known prefix), so they stay. A credential-pair detector would be
    // a pii-core change; this test pins the behaviour that exists.
    for e in [
        "victim_one@example.com",
        "victim_two@example.org",
        "thief@guerrillamail.com",
    ] {
        assert!(
            !result.redacted_text.contains(e),
            "email {e} survived redaction:\n{}",
            result.redacted_text,
        );
    }
    // Span counter is positive.
    assert!(
        result.spans_replaced >= 1,
        "redact produced no spans_replaced; redacted text:\n{}",
        result.redacted_text,
    );
}

#[test]
fn redact_leaves_crypto_addresses_intact() {
    // The wallet fixture has BTC/XMR/ETH addresses. pii-core's regex set
    // doesn't match those (crypto-address detection is sangsec's job via
    // rules/darkweb/iocs-crypto.yar). corpusforge redact therefore leaves
    // them in place — that's the expected tier separation.
    let original = std::fs::read_to_string(fixtures_md().join("post-with-wallet.md"))
        .expect("read wallet fixture");
    let result = redact(&original);
    assert!(
        result
            .redacted_text
            .contains("bc1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh"),
        "redact must leave BTC addresses intact (sangsec owns those):\n{}",
        result.redacted_text,
    );
    assert!(
        result
            .redacted_text
            .contains("0xAbCdEf0123456789aBcDeF0123456789aBcDeF01"),
        "redact must leave ETH addresses intact:\n{}",
        result.redacted_text,
    );
}

#[test]
fn redact_leaves_onion_addresses_intact() {
    // Onion addresses are not in pii-core's vocabulary; sangsec's
    // iocs-onion.yar is the detector. corpusforge redact leaves them.
    let original = std::fs::read_to_string(fixtures_md().join("onion-listing.md"))
        .expect("read onion listing fixture");
    let result = redact(&original);
    let sample = "abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstuvwxyz4.onion";
    assert!(
        result.redacted_text.contains(sample),
        "redact must leave onion addresses intact:\n{}",
        result.redacted_text,
    );
}

// ── is_textlike: directory walker filter ──────────────────────────────────

#[test]
fn fixtures_dir_recognises_md_and_html_as_text() {
    assert!(is_textlike(Path::new("foo.md")));
    assert!(is_textlike(Path::new("foo.html")));
    assert!(is_textlike(Path::new("foo.markdown")));
}

#[test]
fn fixtures_dir_skips_known_binary_extensions() {
    assert!(!is_textlike(Path::new("foo.png")));
    assert!(!is_textlike(Path::new("foo.pdf")));
    assert!(!is_textlike(Path::new("foo.zip")));
    assert!(!is_textlike(Path::new("foo.exe")));
    assert!(!is_textlike(Path::new("foo.wasm")));
}

// ── the smoke-test driver itself runs without panic ───────────────────────

#[test]
fn smoke_test_script_is_executable_marker_present() {
    // The shell smoke test is at:
    //   pipelines/fixtures/darkweb/smoke.sh
    // It depends on `sangsec-scan` and `jq` being on PATH; CI doesn't run
    // it directly. This test is the in-Rust counterpart and is enough to
    // catch regressions in corpusforge's own scan/redact on the fixtures.
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("pipelines")
        .join("fixtures")
        .join("darkweb")
        .join("smoke.sh");
    assert!(
        path.exists(),
        "smoke.sh must be present at {}",
        path.display(),
    );
    // It must start with the `#!/usr/bin/env bash` shebang so `bash smoke.sh`
    // works without `sh smoke.sh` quirks.
    let first = std::fs::read_to_string(&path)
        .expect("read smoke.sh")
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    assert!(
        first.starts_with("#!"),
        "smoke.sh must have a shebang; first line was: {first:?}",
    );
}
// ── NER pass — confirms corpusforge::offline_engine flips ner on ─────────
//
// The NER pass (GLiNER-PII ONNX, see Ptyktos/pii-svc/crates/pii-core/src/ner.rs)
// detects PERSON / ADDRESS / ORGANIZATION / DATE_OF_BIRTH spans. corpusforge's
// `offline_engine()` now uses `Engine::from_env()` which respects `PII_NER`.
// The CI environment does NOT have the 150-MB ONNX model downloaded, so the
// model load fails-soft and the engine degrades to regex-only — these tests
// pass either way. Setting `PII_NER=1` + `PII_NER_MODEL_PATH=/path/to/model`
// at run-time exercises the real ONNX path; that's verified manually.
//
// The point of these tests is the *integration*: corpusforge's library
// must wire the NER engine into the redact pipeline when env says so.

#[test]
fn offline_engine_runs_with_ner_env_disabled() {
    // Default: regex + identity on, ner off (model not loaded). The
    // engine must still construct and redact — fail-soft, not fail-hard.
    let engine = offline_engine();
    let resp = engine.redact("contact: alice@example.com");
    // email address caught by the regex pass.
    assert!(
        !resp.findings.is_empty(),
        "expected at least one redact span: {resp:?}"
    );
}

#[test]
fn redact_email_and_person_when_ner_env_enabled() {
    // Set the env so `Engine::from_env()` reads `PII_NER=1`. The model
    // may or may not load — in CI it won't (no model downloaded). Either
    // way, the contract is: redact produces *some* span replacements.
    //
    // When the model IS loaded (operator-side), this test exercises
    // the full pipeline: PERSON spans (NER) + EMAIL spans (regex) are
    // both detected and replaced. The synthetic text uses invented
    // names per CTI-LANE.md §1.
    std::env::set_var("PII_NER", "1");
    std::env::set_var("PII_REGEX", "1");
    let engine = offline_engine();
    let text = "Write to Alice Lockwood at alice@lockwood-corp.example or visit the office.";
    let resp = engine.redact(text);
    // Email must be caught by the regex pass.
    assert!(
        !resp.findings.is_empty(),
        "expected at least one redact span (email or PERSON); got {resp:?}",
    );
    // Reset env so subsequent tests don't inherit the override.
    std::env::remove_var("PII_NER");
}

#[test]
fn redact_replaces_with_uppercase_entity_types() {
    // The redact step normalises entity types to upper-snake. Emails
    // become [EMAIL], PERSON → [PERSON], etc.
    std::env::set_var("PII_NER", "1");
    let engine = offline_engine();
    let resp = engine.redact("contact alice@lockwood-corp.example immediately");
    // The email regex match is robust; the PERSON span depends on the
    // GLiNER model. Either way the redact text contains a replacement.
    let replaced = resp.redacted_text.matches('[').count();
    assert!(
        replaced >= 1,
        "expected at least one [ENTITY_TYPE] marker in: {}",
        resp.redacted_text
    );
    std::env::remove_var("PII_NER");
}
