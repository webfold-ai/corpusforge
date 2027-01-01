use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
pub const SCHEMA: &str = "webfold.au-retrievability.v1";
pub const PAGE: usize = 100;
pub const RANK_BLOCK: usize = 1000;
pub const MAX_OBJECT: usize = 2 * 1024 * 1024;
pub const MAX_ROWS: usize = 5_000_000;
pub fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
pub fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn canonical_host(s: &str) -> Option<String> {
    let h = s.strip_suffix('.').unwrap_or(s).to_ascii_lowercase();
    if h.len() > 253
        || !h.contains('.')
        || !h
            .rsplit('.')
            .next()
            .is_some_and(|t| t.bytes().any(|b| b.is_ascii_alphabetic()))
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".localhost")
        || h.split('.').any(|l| {
            l.is_empty()
                || l.len() > 63
                || l.starts_with('-')
                || l.ends_with('-')
                || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some(h)
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audit {
    pub profile: String,
    pub observed_at: String,
    pub receipt_sha256: String,
    pub retrievability: u8,
    pub seo: u8,
    pub accessibility: u8,
}
impl Audit {
    fn valid(&self, profile: &str) -> bool {
        // UTC timestamp, no mixed profiles, no unbounded or unverified score.
        self.profile == profile
            && valid_digest(&self.receipt_sha256)
            && self.observed_at.len() == 20
            && self
                .observed_at
                .as_bytes()
                .iter()
                .enumerate()
                .all(|(i, b)| match i {
                    4 | 7 => *b == b'-',
                    10 => *b == b'T',
                    13 | 16 => *b == b':',
                    19 => *b == b'Z',
                    _ => b.is_ascii_digit(),
                })
            && [self.retrievability, self.seo, self.accessibility]
                .iter()
                .all(|v| *v <= 100)
    }
    pub fn score_bps(&self) -> u32 {
        (u32::from(self.retrievability) + u32::from(self.seo) + u32::from(self.accessibility)) * 100
            / 3
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputRow {
    pub host: String,
    #[serde(default)]
    pub audit: Option<Audit>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub corpus_source: bool,
}
/// Overlay only already observed hosts with receipt-backed audit rows emitted
/// by the qualified native producer. No new hosts, no cross-profile or stale
/// overwrites, no inferred corpus membership. Replaying the same delta is safe.
pub fn overlay_audit_delta(rows: &mut [InputRow], delta: Vec<InputRow>, profile: &str) -> Result<(), String> {
    let mut audits = BTreeMap::new();
    for row in delta {
        let exact = canonical_host(&row.host).ok_or("invalid delta hostname")?;
        if exact != row.host || row.corpus_source {
            return Err("delta cannot change inventory identity or membership".into());
        }
        let a = row.audit.ok_or("delta missing audit")?;
        if !a.valid(profile) || audits.insert(exact, a).is_some() {
            return Err("invalid, mixed-profile or repeated audit delta".into());
        }
    }
    // Validate without mutating; a failure cannot leave a partially applied delta.
    let mut changes = Vec::with_capacity(audits.len());
    for (i,row) in rows.iter().enumerate() {
        let host = canonical_host(&row.host).ok_or("invalid inventory hostname")?;
        if row.audit.as_ref().is_some_and(|a| !a.valid(profile)) {
            return Err("inventory audit belongs to another profile".into());
        }
        let Some(next) = audits.remove(&host) else { continue; };
        if let Some(previous) = &row.audit {
            if next.observed_at < previous.observed_at
                || (next.observed_at == previous.observed_at && &next != previous) {
                return Err("stale or conflicting receipt".into());
            }
        }
        changes.push((i,next));
    }
    if !audits.is_empty() { return Err("audit for unobserved host".into()); }
    for (i,a) in changes { rows[i].audit = Some(a); }
    Ok(())
}

fn is_false(v: &bool) -> bool {
    !*v
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub host: String,
    pub audit: Option<Audit>,
    pub rank: Option<usize>,
    pub score_bps: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub corpus_source: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: String,
    pub snapshot: String,
    pub source: String,
    pub profile: String,
    pub discovered: usize,
    pub ranked: usize,
    pub page_size: usize,
    pub rank_pages: usize,
    pub shard_width: usize,
    pub objects: BTreeMap<String, String>,
    #[serde(default)]
    pub corpus_hosts: usize,
    #[serde(default)]
    pub au_hosts: Option<usize>,
    #[serde(default)]
    pub cohorts: BTreeMap<String, usize>,
}
pub fn object_key(snapshot: &str, rel: &str) -> String {
    format!("snapshots/{snapshot}/{rel}")
}
fn shard(host: &str, width: usize) -> String {
    if width == 0 {
        "all".into()
    } else {
        sha(host.as_bytes())[..width].into()
    }
}
pub fn host_rel(host: &str, width: usize) -> String {
    format!("hosts/{}.json", shard(host, width))
}
pub fn rank_rel(page: usize) -> String {
    format!("rank/{page:06}.json")
}
// DNS namespace cohorts (not an assertion about an entity’s actual location or sector).
pub const COHORTS: &[&str] = &[
    "gov.au",
    "edu.au",
    "tas.gov.au",
    "tas.edu.au",
    "nsw.gov.au",
    "nsw.edu.au",
    "vic.gov.au",
    "vic.edu.au",
    "qld.gov.au",
    "qld.edu.au",
    "sa.gov.au",
    "sa.edu.au",
    "wa.gov.au",
    "wa.edu.au",
    "nt.gov.au",
    "nt.edu.au",
    "act.gov.au",
    "act.edu.au",
    "tas.au",
];
pub fn in_cohort(host: &str, suffix: &str) -> bool {
    host == suffix
        || host
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.'))
}
pub fn cohort_rel(cohort: &str, block: usize) -> String {
    format!("cohort/{cohort}/{block:06}.json")
}
pub fn pack(
    input: Vec<InputRow>,
    source: &str,
    profile: &str,
) -> Result<(Manifest, BTreeMap<String, Vec<u8>>), String> {
    if input.len() > MAX_ROWS
        || source.is_empty()
        || source.len() > 512
        || profile.is_empty()
        || profile.len() > 100
        || source.chars().any(char::is_control)
        || profile.chars().any(char::is_control)
    {
        return Err("invalid snapshot metadata or row cap".into());
    }
    let mut rows = BTreeMap::new();
    for item in input {
        let host = canonical_host(&item.host).ok_or("invalid public hostname")?;
        if !host.ends_with(".au") && !item.corpus_source {
            return Err("non-AU host requires approved corpus provenance".into());
        }
        if let Some(a) = &item.audit {
            if !a.valid(profile) {
                return Err("invalid/mixed audit profile or receipt".into());
            }
        }
        if rows
            .insert(
                host.clone(),
                Row {
                    host,
                    audit: item.audit,
                    rank: None,
                    score_bps: None,
                    corpus_source: item.corpus_source,
                },
            )
            .is_some()
        {
            return Err("duplicate host; resolve capture selection upstream".into());
        }
    }
    // All scores are approved receipt-backed observations from a single profile, not guesses.
    let mut rank: Vec<(String, u32)> = rows
        .values()
        .filter_map(|r| r.audit.as_ref().map(|a| (r.host.clone(), a.score_bps())))
        .collect();
    rank.sort_by(|(ha, sa), (hb, sb)| sb.cmp(sa).then_with(|| ha.cmp(hb)));
    for (i, (h, score)) in rank.iter().enumerate() {
        let row = rows.get_mut(h).unwrap();
        row.rank = Some(i + 1);
        row.score_bps = Some(*score);
    }
    let mut identity = Sha256::new();
    identity.update(SCHEMA);
    identity.update(b"namespace-cohorts-v1");
    identity.update(serde_json::to_vec(&(source, profile)).map_err(|e| e.to_string())?);
    for row in rows.values() {
        identity.update(serde_json::to_vec(row).map_err(|e| e.to_string())?);
    }
    let snapshot: String = identity
        .finalize()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect();
    let width = match rows.len() {
        0..=2000 => 0,
        2001..=8_000 => 1,
        8001..=50_000 => 2,
        _ => 3,
    };
    let mut shards: BTreeMap<String, Vec<&Row>> = BTreeMap::new();
    for row in rows.values() {
        shards
            .entry(host_rel(&row.host, width))
            .or_default()
            .push(row);
    }
    let mut objects = BTreeMap::new();
    for (key, items) in shards {
        objects.insert(key, serde_json::to_vec(&items).map_err(|e| e.to_string())?);
    }
    for (i, chunk) in rank.chunks(RANK_BLOCK).enumerate() {
        let items: Vec<&Row> = chunk.iter().map(|(h, _)| &rows[h]).collect();
        objects.insert(
            rank_rel(i + 1),
            serde_json::to_vec(&items).map_err(|e| e.to_string())?,
        );
    }
    let mut cohorts = BTreeMap::new();
    for &suffix in COHORTS {
        let items: Vec<&Row> = rows
            .values()
            .filter(|r| in_cohort(&r.host, suffix))
            .collect();
        cohorts.insert(suffix.to_owned(), items.len());
        for (i, chunk) in items.chunks(RANK_BLOCK).enumerate() {
            objects.insert(
                cohort_rel(suffix, i + 1),
                serde_json::to_vec(chunk).map_err(|e| e.to_string())?,
            );
        }
    }
    if objects.values().any(|v| v.len() > MAX_OBJECT) {
        return Err("object exceeds 2 MiB; reduce row width or shard".into());
    }
    let manifest = Manifest {
        schema: SCHEMA.into(),
        snapshot,
        source: source.into(),
        profile: profile.into(),
        discovered: rows.len(),
        ranked: rank.len(),
        page_size: PAGE,
        rank_pages: rank.len().div_ceil(PAGE),
        shard_width: width,
        objects: objects.iter().map(|(k, v)| (k.clone(), sha(v))).collect(),
        corpus_hosts: rows.values().filter(|r| r.corpus_source).count(),
        au_hosts: Some(rows.keys().filter(|h| h.ends_with(".au")).count()),
        cohorts,
    };
    if serde_json::to_vec(&manifest)
        .map_err(|e| e.to_string())?
        .len()
        > MAX_OBJECT
    {
        return Err("manifest exceeds 2 MiB".into());
    }
    Ok((manifest, objects))
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    Status,
    Leaderboard { page: usize },
    Domain { host: String },
    Cohort { cohort: String, page: usize },
}
pub fn plan(m: &Manifest, query: &Query) -> Result<Option<String>, String> {
    if m.schema != SCHEMA
        || !valid_digest(&m.snapshot)
        || m.shard_width > 4
        || m.page_size != PAGE
        || m.rank_pages != m.ranked.div_ceil(PAGE)
        || m.ranked > m.discovered
        || m.discovered > MAX_ROWS
        || m.corpus_hosts > m.discovered
        || m.au_hosts.is_some_and(|n| n > m.discovered)
        || m.cohorts
            .iter()
            .any(|(c, n)| !COHORTS.contains(&c.as_str()) || *n > m.discovered)
    {
        return Err("invalid manifest".into());
    }
    let key = match query {
        Query::Status => return Ok(None),
        Query::Leaderboard { page } => {
            if *page == 0 || *page > m.rank_pages.max(1) {
                return Err("page out of range".into());
            }
            rank_rel((*page - 1) / (RANK_BLOCK / PAGE) + 1)
        }
        Query::Cohort { cohort, page } => {
            if !COHORTS.contains(&cohort.as_str()) {
                return Err("unknown namespace cohort".into());
            }
            let count = *m
                .cohorts
                .get(cohort)
                .ok_or("cohort index not built for this snapshot")?;
            if *page == 0 || *page > count.div_ceil(PAGE).max(1) {
                return Err("page out of range".into());
            }
            if count == 0 {
                return Ok(None);
            }
            cohort_rel(cohort, (*page - 1) / (RANK_BLOCK / PAGE) + 1)
        }
        Query::Domain { host } => host_rel(
            &canonical_host(host).ok_or("invalid public hostname")?,
            m.shard_width,
        ),
    };
    match m.objects.get(&key) {
        Some(d) if valid_digest(d) => Ok(Some(key)),
        Some(_) => Err("invalid object digest".into()),
        None if matches!(query, Query::Leaderboard { .. }) && m.ranked > 0 => {
            Err("missing rank block".into())
        }
        None if matches!(query, Query::Cohort { .. }) => Err("missing cohort block".into()),
        None => Ok(None),
    }
}
pub fn resolve(m: &Manifest, query: &Query, object: Option<&[u8]>) -> Result<Value, String> {
    let key = plan(m, query)?;
    let rows: Vec<Row> = match (key, object) {
        (Some(k), Some(bytes)) if bytes.len() <= MAX_OBJECT && sha(bytes) == m.objects[&k] => {
            serde_json::from_slice(bytes).map_err(|_| "invalid shard schema")?
        }
        (None, None) => Vec::new(),
        _ => return Err("missing or corrupt snapshot object".into()),
    };
    let data = match query {
        Query::Status => {
            json!({"coverage":"source inventory or corpus export; not registry completeness","discovered":m.discovered,"au_hosts":m.au_hosts.unwrap_or(m.discovered),"corpus_hosts":m.corpus_hosts,"ranked":m.ranked,"page_size":PAGE,"rank_pages":m.rank_pages,"cohorts":m.cohorts,"method":"equal mean of three comparable receipt-backed scores, descending; ties exact host ascending"})
        }
        Query::Leaderboard { page } => {
            let start = (*page - 1) % (RANK_BLOCK / PAGE) * PAGE;
            let items: Vec<_> = rows.into_iter().skip(start).take(PAGE).collect();
            json!({"page":page,"rank_pages":m.rank_pages,"discovered":m.discovered,"ranked":m.ranked,"au_hosts":m.au_hosts.unwrap_or(m.discovered),"corpus_hosts":m.corpus_hosts,"items":items})
        }
        Query::Cohort { cohort, page } => {
            let start = (*page - 1) % (RANK_BLOCK / PAGE) * PAGE;
            let count = m.cohorts[cohort];
            let items: Vec<_> = rows.into_iter().skip(start).take(PAGE).collect();
            json!({"cohort":cohort,"page":page,"pages":count.div_ceil(PAGE),"discovered":count,"items":items,"basis":"DNS namespace, not location or sector certification"})
        }
        Query::Domain { host } => {
            let h = canonical_host(host).ok_or("invalid public hostname")?;
            let found = rows.into_iter().find(|r| r.host == h);
            let state = match &found {
                None => "not_observed_in_snapshot",
                Some(r) if r.audit.is_none() => "observed_unranked",
                Some(_) => "ranked",
            };
            json!({"host":h,"state":state,"result":found})
        }
    };
    Ok(
        json!({"schema":SCHEMA,"snapshot":m.snapshot,"source":m.source,"profile":m.profile,"data":data}),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bridge {
    manifest: Manifest,
    query: Query,
    #[serde(default)]
    object: Option<String>,
    phase: String,
}
pub fn bridge(input: &[u8]) -> Vec<u8> {
    let result = (|| -> Result<Value, String> {
        let request: Bridge = serde_json::from_slice(input).map_err(|_| "invalid request")?;
        match request.phase.as_str() {
            "plan" => Ok(
                json!({"key":plan(&request.manifest,&request.query)?.map(|k|object_key(&request.manifest.snapshot,&k))}),
            ),
            "resolve" => resolve(
                &request.manifest,
                &request.query,
                request.object.as_deref().map(str::as_bytes),
            ),
            _ => Err("invalid phase".into()),
        }
    })();
    serde_json::to_vec(&match result {
        Ok(v) => json!({"ok":true,"value":v}),
        Err(e) => json!({"ok":false,"error":e}),
    })
    .unwrap()
}
#[cfg(target_arch = "wasm32")]
mod abi {
    // Tiny worker ABI: JavaScript owns the R2 I/O; native Rust owns validation, key selection, digest and query.
    #[no_mangle]
    pub extern "C" fn allocate(len: usize) -> *mut u8 {
        let mut v = vec![0u8; len].into_boxed_slice();
        let p = v.as_mut_ptr();
        std::mem::forget(v);
        p
    }
    #[no_mangle]
    pub unsafe extern "C" fn deallocate(ptr: *mut u8, len: usize) {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
    }
    #[no_mangle]
    pub unsafe extern "C" fn call(ptr: *const u8, len: usize) -> u64 {
        let input = std::slice::from_raw_parts(ptr, len);
        let mut out = super::bridge(input).into_boxed_slice();
        let n = out.len();
        let p = out.as_mut_ptr();
        std::mem::forget(out);
        ((n as u64) << 32) | (p as u64)
    }
}
