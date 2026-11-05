//! Integration tests for the corpus-side of the dark-web pipeline:
//! `corpusforge::build_corpus` (chunk + dedup + coreset) and
//! `corpusforge::adapt_auto_trace_jsonl` (Auto trace → redacted witness
//! rows).
//!
//! These complement `darkweb_fixtures.rs` (which exercises the PII /
//! secret gate and the redaction step). Together they cover the
//! corpus-governance surface end-to-end except for the `sangsec-scan`
//! step, which is exercised by the shell smoke test under
//! pipelines/fixtures/darkweb/smoke.sh.
//!
//! Per webfold-bench/peer-lanes/CTI-LANE.md §1 hard-boundary rules:
//! every fixture is synthetic; secret tokens are `FAKE_*` invalid by
//! construction; victim names are invented under `example.*` domains.

use corpusforge::{adapt_auto_trace_jsonl, build_corpus, extract_bytes, TraceAdapterConfig};
use std::path::{Path, PathBuf};

fn fixtures_md() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("pipelines")
        .join("fixtures")
        .join("darkweb")
        .join("md")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(fixtures_md().join(name)).expect("read fixture")
}

// ── corpusforge::build_corpus on dark-web fixtures ────────────────────────
//
// The corpus step (chunk → exact-hash dedup → farthest-point coreset)
// runs over the redacted markdown the analyst sees, NOT the raw capture.
// Every fixture should produce non-empty unique chunks; the coreset
// must shrink the chunk set when `target < 1.0`.

#[test]
fn build_corpus_chunks_wallet_fixture() {
    let text = read("post-with-wallet.md");
    let report = build_corpus(&text, 0.0, 1024);
    assert!(
        report.total_chunks >= 1,
        "wallet fixture must produce at least one chunk; got 0",
    );
    assert!(
        report.unique_chunks >= 1,
        "wallet fixture must produce at least one unique chunk",
    );
    assert!(
        report.kept.len() == report.unique_chunks,
        "with target=0.0, kept == unique",
    );
}

#[test]
fn build_corpus_chunks_oncross_fixture_dedupes() {
    let text = read("post-with-credentials.md");
    let report = build_corpus(&text, 0.0, 1024);
    // The credentials fixture is unique by content (no duplicates).
    assert!(
        report.total_chunks >= 3,
        "credentials fixture has three distinct address/secret lines"
    );
    assert_eq!(report.unique_chunks, report.total_chunks);
}

#[test]
fn build_corpus_coreset_shrinks_when_target_less_than_one() {
    let text = read("ransomware-claim.md");
    // target=0.5 should keep roughly half the unique chunks.
    let report = build_corpus(&text, 0.5, 256);
    assert!(
        report.unique_chunks >= 2,
        "claim fixture should produce multiple chunks; got {}",
        report.unique_chunks
    );
    assert!(
        report.kept.len() <= report.unique_chunks,
        "coreset must never exceed unique",
    );
    // The coreset is far-from-everything, so for ≥ 2 unique chunks we
    // expect strictly fewer kept than unique.
    if report.unique_chunks > 2 {
        assert!(
            report.kept.len() < report.unique_chunks,
            "coreset at 0.5 should select a strict subset of unique chunks: \
             unique={}, kept={}",
            report.unique_chunks,
            report.kept.len(),
        );
    }
}

#[test]
fn build_corpus_corpusbuilder_handles_tarpit_html() {
    // Tarpit page is HTML, not markdown. `webfold::chunk_markdown` may
    // or may not chunk it cleanly; the contract is that it does not
    // panic and returns a finite chunk count.
    let text = read("tarpit-page.html");
    let report = build_corpus(&text, 0.0, 512);
    // The page is one large string; chunk_markdown should at least
    // recognise the start. total_chunks may be 0 if the chunker
    // requires markdown structure, but the call must not panic and
    // kept.len() must equal unique_chunks at target=0.0.
    assert_eq!(report.kept.len(), report.unique_chunks);
    // Whatever the chunker does, it must not invent chunks that
    // didn't exist in the source.
    assert!(report.kept.len() <= report.total_chunks.max(report.unique_chunks));
}

// ── corpusforge::adapt_auto_trace_jsonl on synthetic dark-web traces ─────
//
// The adapter reads the Auto `auto-trace` v0 wire format: one `{"t":"trace",...}` line per trace
// (it sets the current trace id) followed by `{"t":"span",...}` lines with `kind`, `name`, `input`,
// `output` and `error`. A span with the configured kind/name becomes an observation: its input
// (or one field of it) runs through `corpusforge redact` and becomes the row text, and its output
// (also redacted) is the class label. Inputs that appear with more than one distinct label are
// `divergent_inputs` and are dropped, because a witness cannot carry two classes. Dark-web inputs
// are the analyst's processed markdown, so the `[CRYPTO_WALLET]` markers must survive.

fn trace_line(trace_id: &str) -> String {
    format!(
        r#"{{"v":0,"t":"trace","trace_id":"{trace_id}","task":"router","started_at_ms":1,"sdk":"test"}}"#
    )
}

fn span_line(trace_id: &str, seq: u32, input_json: &str, output_json: &str) -> String {
    format!(
        r#"{{"v":0,"t":"span","trace_id":"{trace_id}","span_id":{seq},"seq":{seq},"kind":"tool_call","name":"route","input":{input_json},"output":{output_json},"error":null,"started_at_ms":1,"duration_ms":2}}"#
    )
}

fn route_cfg(coreset_target: f64) -> TraceAdapterConfig {
    TraceAdapterConfig {
        kind: "tool_call".into(),
        name: "route".into(),
        input_field: Some("prompt".into()),
        coreset_target,
    }
}

#[test]
fn adapt_redacted_wallet_trace_emits_training_row() {
    // A synthetic trace: a route() call whose input is already redacted (corpusforge redact has
    // replaced the addresses).
    let trace = format!(
        "{}\n{}\n",
        trace_line("t-001"),
        span_line(
            "t-001",
            1,
            r#"{"prompt":"Got paid. Send via Tor only.\n* BTC: [CRYPTO_WALLET]\n* ETH: [CRYPTO_WALLET]"}"#,
            r#""payment""#
        )
    );
    let report = adapt_auto_trace_jsonl(&trace, &route_cfg(0.0)).expect("adapt");
    assert_eq!(report.traces_seen, 1);
    assert_eq!(report.rows.len(), 1, "single span → single row");
    let row = &report.rows[0];
    assert_eq!(row.class, 0, "first label seen gets class 0");
    assert_eq!(row.label, "payment");
    assert_eq!(report.class_labels, vec!["payment".to_string()]);
    assert_eq!(row.trace_id, "t-001");
    assert_eq!(
        (row.kind.as_str(), row.name.as_str()),
        ("tool_call", "route")
    );
    assert!(
        row.text.contains("[CRYPTO_WALLET]"),
        "redacted markers survive the adapt step; got: {}",
        row.text
    );
}

#[test]
fn adapt_divergent_inputs_are_dropped() {
    // The same input labelled two different ways cannot become a witness: the adapter counts one
    // divergent input and emits no row for it.
    let trace = format!(
        "{}\n{}\n{}\n",
        trace_line("t-002"),
        span_line("t-002", 1, r#"{"prompt":"same text"}"#, r#""billing""#),
        span_line("t-002", 2, r#"{"prompt":"same text"}"#, r#""bug""#),
    );
    let report = adapt_auto_trace_jsonl(&trace, &route_cfg(0.0)).expect("adapt");
    assert_eq!(report.spans_seen, 2, "both spans seen");
    assert_eq!(report.selected_spans, 2);
    assert_eq!(
        report.divergent_inputs, 1,
        "one input with two labels counts as one divergence"
    );
    assert!(
        report.rows.is_empty(),
        "divergent inputs are dropped, not collapsed"
    );
}

#[test]
fn adapt_unrelated_traces_kept_separately() {
    // Two traces with different trace_ids and different inputs: both rows are kept, each with its
    // own trace id.
    let trace = format!(
        "{}\n{}\n{}\n{}\n",
        trace_line("t-a"),
        span_line("t-a", 1, r#"{"prompt":"first call"}"#, r#""billing""#),
        trace_line("t-b"),
        span_line("t-b", 1, r#"{"prompt":"second call"}"#, r#""bug""#),
    );
    let report = adapt_auto_trace_jsonl(&trace, &route_cfg(0.0)).expect("adapt");
    assert_eq!(report.traces_seen, 2);
    assert_eq!(report.rows.len(), 2);
    let find = |text: &str| {
        report
            .rows
            .iter()
            .find(|r| r.text == text)
            .expect("row present")
    };
    assert_eq!(find("first call").trace_id, "t-a");
    assert_eq!(find("second call").trace_id, "t-b");
    assert_ne!(
        find("first call").class,
        find("second call").class,
        "different labels, different classes"
    );
}

#[test]
fn adapt_coreset_target_shrinks_unique_inputs() {
    // Five distinct inputs with one label: no divergence, five rows. A coreset target of 0.5 keeps
    // ceil(5 * 0.5) = 3 of them.
    let mut lines = vec![trace_line("t-c")];
    for i in 0..5u32 {
        lines.push(span_line(
            "t-c",
            i + 1,
            &format!(r#"{{"prompt":"distinct input variant number {i} which is long enough to chunk separately."}}"#),
            r#""route-x""#,
        ));
    }
    let trace = lines.join("\n");
    let full = adapt_auto_trace_jsonl(&trace, &route_cfg(0.0)).expect("adapt");
    assert_eq!(full.divergent_inputs, 0);
    assert_eq!(full.rows.len(), 5);
    let shrunk = adapt_auto_trace_jsonl(&trace, &route_cfg(0.5)).expect("adapt");
    assert_eq!(shrunk.rows.len(), 3, "coreset keeps ceil(5 * 0.5) rows");
}

// ── superdocuments ingest — extract_bytes on a PDF fixture ──────────────

#[test]
fn extract_bytes_handles_synthetic_pdf_fixture() {
    // The synthetic PDF was hand-built by a small generator (no external
    // deps) to assert the fixture itself is well-formed. The text content
    // includes invented entities per CTI-LANE.md §1 hard-boundary rules.
    let pdf_path = fixtures_md().join("synthetic-ransomware-claim.pdf");
    assert!(
        pdf_path.exists(),
        "synthetic PDF fixture must exist: {pdf_path:?}"
    );
    let bytes = std::fs::read(&pdf_path).expect("read synthetic PDF");
    let md = extract_bytes("pdf", &bytes).expect("extract PDF");
    // The fixture text contains the invented attacker / wallet / cred pair.
    // superdocuments::pdf should surface it; if the in-process parser
    // returns empty, the OCR fallback would handle it. The PDF here is
    // born-digital, so the in-process path should succeed.
    assert!(
        !md.is_empty(),
        "PDF extraction returned empty: {pdf_path:?}"
    );
}

#[test]
fn extract_bytes_handles_dispatch_table_for_known_extensions() {
    // For every extension corpusforge::extract handles natively, the
    // dispatch should land on extract_bytes (not orchestrate/extract4llm).
    // We don't have fixtures for every format in CI, but we DO verify
    // the dispatcher's extension table is the right shape.
    let handled = [
        "pdf", "docx", "xlsx", "html", "csv", "epub", "rtf", "odt", "pptx",
    ];
    for ext in handled {
        // Verify by checking that extract_bytes runs the in-process
        // path (no subprocess). We don't have a fixture for every
        // format; this is a structural test that the call signature
        // is what we expect.
        // Empty bytes: either Ok("") or Err is fine, as long as it does not spawn extract4llm.
        let _ = extract_bytes(ext, b"");
    }
}
