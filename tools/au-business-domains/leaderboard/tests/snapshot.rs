use au_retrievability_snapshot::*;
use serde_json::json;
fn row(host: &str, n: Option<u8>) -> InputRow {
    InputRow {
        host: host.into(),
        corpus_source: false,
        audit: n.map(|v| Audit {
            profile: "p".into(),
            observed_at: "2026-12-29T00:00:00Z".into(),
            receipt_sha256: "a".repeat(64),
            retrievability: v,
            seo: v,
            accessibility: v,
        }),
    }
}
#[test]
fn stable_and_unranked() {
    let a = vec![
        row("z.com.au", Some(80)),
        row("a.com.au", Some(80)),
        row("unknown.au", None),
    ];
    let (m, o) = pack(a.clone(), "receipt", "p").unwrap();
    let (n, _) = pack(a.into_iter().rev().collect(), "receipt", "p").unwrap();
    assert_eq!(m.snapshot, n.snapshot);
    assert_eq!(m.ranked, 2);
    let v = resolve(&m, &Query::Leaderboard { page: 1 }, Some(&o[&rank_rel(1)])).unwrap();
    assert_eq!(v["data"]["items"][0]["host"], "a.com.au");
    let q = Query::Domain {
        host: "unknown.au".into(),
    };
    let v = resolve(&m, &q, Some(&o[&host_rel("unknown.au", m.shard_width)])).unwrap();
    assert_eq!(v["data"]["state"], "observed_unranked");
    assert_eq!(v["data"]["result"]["rank"], json!(null));
    assert!(resolve(&m, &q, Some(b"[]")).is_err());
}
#[test]
fn reject_bad() {
    assert!(pack(vec![row("a.com.au.evil", None)], "s", "p").is_err());
    assert!(pack(vec![row("a.au", None), row("A.au", None)], "s", "p").is_err());
    assert!(pack(vec![row("a.au", Some(101))], "s", "p").is_err());
    assert!(pack(vec![row("a.au", Some(10))], "s", "other").is_err());
}
#[test]
fn empty_rank_is_not_failure() {
    let (m, _) = pack(vec![row("a.au", None)], "s", "p").unwrap();
    assert_eq!(
        resolve(&m, &Query::Leaderboard { page: 1 }, None).unwrap()["data"]["items"],
        json!([])
    );
    assert!(plan(&m, &Query::Leaderboard { page: 2 }).is_err());
}
#[test]
fn paginated_and_sharded() {
    let (m, o) = pack(
        (0..2200)
            .map(|n| row(&format!("site{n}.au"), Some(50)))
            .collect(),
        "s",
        "p",
    )
    .unwrap();
    assert_eq!(m.shard_width, 1);
    assert_eq!(m.rank_pages, 22);
    let q2 = Query::Leaderboard { page: 11 };
    let k2 = plan(&m, &q2).unwrap().unwrap();
    assert_eq!(k2, rank_rel(2));
    assert_eq!(
        resolve(&m, &q2, Some(&o[&k2])).unwrap()["data"]["items"][0]["rank"],
        1001
    );
    let q = Query::Domain {
        host: "site1050.au".into(),
    };
    let key = plan(&m, &q).unwrap().unwrap();
    assert_eq!(
        resolve(&m, &q, Some(&o[&key])).unwrap()["data"]["state"],
        "ranked"
    );
}

#[test]
fn explicit_corpus_coverage() {
    let mut r = row("example.org", None);
    assert!(pack(vec![r.clone()], "s", "p").is_err());
    r.corpus_source = true;
    let (m, o) = pack(vec![r, row("test.au", None)], "s", "p").unwrap();
    assert_eq!(m.corpus_hosts, 1);
    assert_eq!(m.au_hosts, Some(1));
    let q = Query::Domain {
        host: "example.org".into(),
    };
    let k = plan(&m, &q).unwrap().unwrap();
    assert_eq!(
        resolve(&m, &q, Some(&o[&k])).unwrap()["data"]["state"],
        "observed_unranked"
    );
    assert!(canonical_host("127.0.0.1").is_none());
}

#[test]
fn namespace_cohorts_are_exact_and_bounded() {
    let (m, o) = pack(
        vec![
            row("abc.tas.gov.au", None),
            row("x.tas.edu.au", None),
            row("nottas.gov.au", None),
            row("tas.gov.au", None),
            row("example.com.au", None),
        ],
        "source",
        "p",
    )
    .unwrap();
    assert_eq!(m.cohorts["gov.au"], 3);
    assert_eq!(m.cohorts["tas.gov.au"], 2);
    assert_eq!(m.cohorts["edu.au"], 1);
    let q = Query::Cohort {
        cohort: "tas.gov.au".into(),
        page: 1,
    };
    let k = plan(&m, &q).unwrap().unwrap();
    assert_eq!(
        resolve(&m, &q, Some(&o[&k])).unwrap()["data"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(plan(
        &m,
        &Query::Cohort {
            cohort: "../foo".into(),
            page: 1
        }
    )
    .is_err());
    assert!(plan(
        &m,
        &Query::Cohort {
            cohort: "tas.gov.au".into(),
            page: 2
        }
    )
    .is_err());
}

#[test]
fn audit_delta_preserves_inventory_and_refuses_unknown_stale_or_mixed() {
    let mut base = vec![row("a.com.au", None), row("b.com.au", None)];
    base[0].corpus_source = true;
    let d = row("a.com.au", Some(80));
    overlay_audit_delta(&mut base, vec![d.clone()], "p").unwrap();
    assert!(base[0].corpus_source);
    assert_eq!(base[0].audit, d.audit);
    assert_eq!(base[1].audit, None);
    overlay_audit_delta(&mut base, vec![d.clone()], "p").unwrap();
    let before = base.clone();
    assert!(overlay_audit_delta(&mut base, vec![row("c.com.au", Some(90))], "p").is_err());
    assert!(overlay_audit_delta(&mut base, vec![row("a.com.au", Some(90))], "p").is_err());
    assert!(overlay_audit_delta(&mut base, vec![d.clone(), d.clone()], "p").is_err());
    assert!(overlay_audit_delta(&mut base, vec![d], "other").is_err());
    let mut stale = row("a.com.au", Some(60));
    stale.audit.as_mut().unwrap().observed_at = "2000-01-01T00:00:00Z".into();
    assert!(overlay_audit_delta(&mut base, vec![stale], "p").is_err());
    assert_eq!(base, before);
}
