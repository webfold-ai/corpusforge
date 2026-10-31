//! OPTIONAL live test: set CORPUSFORGE_LIVE=1 to run it against the real Hugging Face API (it is skipped, and passes, otherwise).
//! `CORPUSFORGE_LIVE=1 cargo test --test catalog_live -- --nocapture`

use corpusforge::catalog::hf::HuggingFace;
use corpusforge::catalog::http::Fetcher;
use corpusforge::catalog::{SearchOpts, Source};

#[test]
fn live_hf_search_finds_gvlassis_climbmix_and_pins_the_known_revision() {
    if std::env::var("CORPUSFORGE_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set CORPUSFORGE_LIVE=1 to run against the real Hugging Face API");
        return;
    }
    let fetch = Fetcher::live(None, 0.0);
    let hf = HuggingFace::new(
        fetch,
        std::env::var("HF_TOKEN").ok().filter(|t| !t.is_empty()),
    );
    let found = hf
        .search(
            "climbmix",
            &SearchOpts {
                kind: None,
                limit: 50,
            },
        )
        .unwrap();
    eprintln!(
        "search returned {} records: {:?}",
        found.len(),
        found.iter().map(|r| r.id.as_str()).collect::<Vec<_>>()
    );
    assert!(
        found.iter().any(|r| r.id == "hf:gvlassis/ClimbMix"),
        "gvlassis/ClimbMix is in the results"
    );
    // The detail at the pinned commit: `--revision` selects exactly that commit, and its sha is what the manifests record.
    let pin = "15905979e830dc1a9dc91ce2587a9c2b8fa62424";
    let r = hf.show_at("hf:gvlassis/ClimbMix", Some(pin)).unwrap();
    assert_eq!(r.revision.as_deref(), Some(pin));
    assert_eq!(r.provenance.http_status, 200);
    assert_eq!(r.provenance.response_sha256.len(), 64);
    let head = hf.show("hf:gvlassis/ClimbMix").unwrap();
    eprintln!(
        "head revision today: {}",
        head.revision.as_deref().unwrap_or("none")
    );
}
