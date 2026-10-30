//! `resolve` -> `compile --seal --sources` -> `audit --sources`: a record that names a resolved dataset gets its pinned source,
//! revision and licence and a `corpusforge-resolve` history step; the audit catches a record that disagrees with the pin.

use corpusforge::catalog::apply::{check_records, RESOLVE_TOOL};
use corpusforge::catalog::hf::HuggingFace;
use corpusforge::catalog::http::{FakeClock, Fetcher, FixtureHttp, RateLimiter};
use corpusforge::catalog::resolve::{read_sources, write_source};
use corpusforge::catalog::DatasetRecord;
use corpusforge::compiler::build::{compile, CompileOptions};
use std::rc::Rc;

const PIN: &str = "15905979e830dc1a9dc91ce2587a9c2b8fa62424";

fn fx(name: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/catalog")
            .join(name),
    )
    .unwrap()
}

/// `resolve` against the recorded responses.
fn resolved() -> DatasetRecord {
    let h = Rc::new(
        FixtureHttp::new()
            .route(
                "https://huggingface.co/api/datasets/gvlassis/ClimbMix?blobs=true",
                200,
                &fx("hf_dataset_detail.json"),
            )
            .route(
                "https://huggingface.co/api/datasets/gvlassis/ClimbMix/tree/",
                200,
                &fx("hf_tree_cluster1.json"),
            ),
    );
    let f = Rc::new(Fetcher::new(
        Box::new(h),
        Box::new(FakeClock::new(1_793_330_075.0)),
        RateLimiter::new(0.0),
        None,
    ));
    HuggingFace::new(f, None)
        .resolve("hf:gvlassis/ClimbMix", None)
        .unwrap()
}

const LOOSE: &str = "{\"artifact_type\":\"document\",\"content\":\"alpha\",\"repository\":\"gvlassis/ClimbMix\"}\n{\"artifact_type\":\"document\",\"content\":\"beta\",\"repository\":\"hf:gvlassis/ClimbMix\"}\n{\"artifact_type\":\"document\",\"content\":\"gamma\"}\n";

fn opts(sources: Vec<DatasetRecord>) -> CompileOptions {
    CompileOptions {
        seal: true,
        sources,
        ..CompileOptions::default()
    }
}

#[test]
fn compile_copies_source_revision_licence_and_records_a_history_step() {
    let c = compile(LOOSE, &opts(vec![resolved()])).unwrap();
    let r = &c.records[0];
    assert_eq!(
        (
            r.source.as_str(),
            r.repository.as_str(),
            r.revision.as_str()
        ),
        ("huggingface", "hf:gvlassis/ClimbMix", PIN)
    );
    assert_eq!(
        r.licence, "unknown",
        "the hub records no licence for this dataset; it is not invented"
    );
    let tools: Vec<&str> = r
        .transformation_history
        .iter()
        .map(|s| s.tool.as_str())
        .collect();
    assert_eq!(tools, vec!["corpusforge-ingest", RESOLVE_TOOL]);
    assert_eq!(
        r.transformation_history[1].version,
        format!("gvlassis/ClimbMix@{PIN}")
    );
    assert!(r.id_ok(), "the id covers the filled fields");
    assert_eq!(c.records[1].revision, PIN);
    assert_eq!(
        c.records[2].revision, "",
        "a record that names no resolved source is left alone"
    );
    let srcs = c.manifest.get("sources").and_then(|j| j.as_arr()).unwrap();
    assert_eq!(srcs.len(), 1);
    assert_eq!(srcs[0].str_at("revision"), Some(PIN));
    assert_eq!(srcs[0].str_at("content_hash").unwrap().len(), 64);
}

#[test]
fn without_sources_the_manifest_has_no_sources_key() {
    let c = compile(LOOSE, &opts(Vec::new())).unwrap();
    assert!(c.manifest.get("sources").is_none());
    assert_eq!(c.records[0].revision, "");
}

#[test]
fn sources_need_seal_and_a_matching_record() {
    let e = compile(
        LOOSE,
        &CompileOptions {
            seal: false,
            sources: vec![resolved()],
            ..CompileOptions::default()
        },
    )
    .unwrap_err();
    assert!(e.contains("--seal"), "{e}");
    let none = "{\"artifact_type\":\"document\",\"content\":\"x\"}\n";
    assert!(compile(none, &opts(vec![resolved()]))
        .unwrap_err()
        .contains("no record names a resolved source"));
    let conflict = "{\"artifact_type\":\"document\",\"content\":\"x\",\"repository\":\"hf:gvlassis/ClimbMix\",\"revision\":\"deadbeef\"}\n";
    assert!(compile(conflict, &opts(vec![resolved()]))
        .unwrap_err()
        .contains("pins"));
}

#[test]
fn audit_check_passes_a_compiled_run_and_flags_a_tampered_pin() {
    let src = resolved();
    let c = compile(LOOSE, &opts(vec![src.clone()])).unwrap();
    let ok = check_records(&c.records, std::slice::from_ref(&src));
    assert_eq!(
        (ok.checked, ok.matched, ok.problems.len()),
        (3, 2, 0),
        "{:?}",
        ok.problems
    );
    let mut moved = src.clone();
    moved.revision = Some("0".repeat(40));
    let bad = check_records(&c.records, &[moved]);
    assert_eq!(bad.problems.len(), 2);
    assert!(bad.problems[0].contains("differs from the pin"));
}

#[test]
fn sources_json_survives_a_write_and_read() {
    let dir = std::env::temp_dir().join(format!("cfcat-int-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("sources.json");
    let r = resolved();
    write_source(&p, &r).unwrap();
    let back = read_sources(&p).unwrap();
    assert_eq!(back, vec![r.clone()]);
    assert_eq!(back[0].content_hash(), r.content_hash());
    assert!(r.files.iter().any(|f| f.sha256.is_some()));
    let _ = std::fs::remove_dir_all(dir);
}
