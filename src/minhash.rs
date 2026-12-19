//! Near-duplicate detection for text chunks, modelled on Hugging Face datatrove's MinHash dedup.
//!
//! Pipeline, per chunk (all deterministic: fixed seeds, no environment randomness):
//! 1. Shingles: the words of the chunk, lowercased and split on non-alphanumeric bytes, grouped into
//!    overlapping word n-grams (`MinHashParams::shingle`). A chunk with fewer words than the shingle size
//!    is a single shingle over all its words.
//! 2. Signature: `bands * rows` independent 64-bit hash functions (a splitmix64 finalizer keyed by a fixed
//!    per-function seed); each signature slot is the minimum over the chunk's shingles. Two chunks agree on
//!    a slot with probability equal to the Jaccard similarity of their shingle sets.
//! 3. Bands: the signature is cut into `bands` runs of `rows` slots; each run is folded into one 64-bit
//!    band key. Two chunks that share any band key are candidates, so a pair with Jaccard similarity `s`
//!    becomes a candidate with probability `1 - (1 - s^rows)^bands`.
//! 4. Clustering: a union-find over chunk indices, merged whenever two chunks share a band key. Bucket
//!    lookup goes through a hashtrinity `Table<u128, usize>` keyed by `(band index, band key)` and holding
//!    the first chunk index seen in that bucket. Lookups use `get_exact`, so a 64-bit coordinate collision
//!    in the table cannot merge two unrelated buckets. Clusters are connected components, as in datatrove.
//! 5. Representatives: each cluster is identified by its lowest chunk index, so the union-find always links
//!    the larger root under the smaller one and the root is the cluster minimum.
//!
//! No std collections and no external crates. Used by `corpusforge corpus --near-dup` and by the sharded two-stage
//! commands (`neardup-keys`, `neardup-reduce`) below.

use apeiron::map::hashtrinity::Table;

/// MinHash parameters. `shingle` is the word n-gram size, `bands * rows` is the signature length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinHashParams {
    /// Word n-gram size (default 5).
    pub shingle: usize,
    /// Number of LSH bands (default 14).
    pub bands: usize,
    /// Signature slots per band (default 8).
    pub rows: usize,
}

impl Default for MinHashParams {
    fn default() -> Self {
        Self {
            shingle: 5,
            bands: 14,
            rows: 8,
        }
    }
}

const GOLDEN: u64 = 0x9e37_79b9_7f4a_7c15;
const BAND_SEED: u64 = 0x5851_f42d_4c95_7f2d;
const SHINGLE_SEED: u64 = 0x1405_7b7e_f767_814f;

/// splitmix64 finalizer: a bijective 64-bit mixer.
#[inline]
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// FNV-1a over the lowercased ASCII bytes of a word, then mixed.
#[inline]
fn word_hash(word: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in word.bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    mix(h)
}

/// Hash of one shingle (order-sensitive fold over its word hashes).
#[inline]
fn shingle_hash(words: &[u64]) -> u64 {
    words
        .iter()
        .fold(SHINGLE_SEED, |h, &w| mix(h.wrapping_add(w)))
}

/// Word hashes of the chunk, in order.
fn words_of(text: &str) -> Vec<u64> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(word_hash)
        .collect()
}

/// The chunk's shingle hashes. Empty or short chunks yield exactly one shingle.
fn shingles_of(text: &str, n: usize) -> Vec<u64> {
    let words = words_of(text);
    if words.len() < n {
        return vec![shingle_hash(&words)];
    }
    words.windows(n).map(shingle_hash).collect()
}

/// Shingle size, band count and rows, each clamped to at least 1.
#[inline]
fn norm(p: &MinHashParams) -> (usize, usize, usize) {
    (p.shingle.max(1), p.bands.max(1), p.rows.max(1))
}

/// MinHash signature of `text`: `bands * rows` values. Same text and params give the same signature.
#[must_use]
pub fn signature(text: &str, p: &MinHashParams) -> Vec<u64> {
    let (n, bands, rows) = norm(p);
    let k = bands * rows;
    let seeds: Vec<u64> = (0..k)
        .map(|i| mix(GOLDEN.wrapping_mul(i as u64 + 1)))
        .collect();
    let mut sig = vec![u64::MAX; k];
    for s in shingles_of(text, n) {
        for (slot, &seed) in sig.iter_mut().zip(seeds.iter()) {
            let h = mix(s ^ seed);
            if h < *slot {
                *slot = h;
            }
        }
    }
    sig
}

/// One 64-bit key per band. `sig` must come from [`signature`] with the same `p`.
///
/// # Panics
/// If `sig.len() != bands * rows` (after clamping both to at least 1).
#[must_use]
pub fn band_keys(sig: &[u64], p: &MinHashParams) -> Vec<u64> {
    let (_, bands, rows) = norm(p);
    assert_eq!(
        sig.len(),
        bands * rows,
        "signature length must be bands * rows"
    );
    (0..bands)
        .map(|b| {
            sig[b * rows..(b + 1) * rows]
                .iter()
                .fold(mix(BAND_SEED ^ b as u64), |h, &x| mix(h ^ x))
        })
        .collect()
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    if ra != rb {
        let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
        parent[hi] = lo;
    }
}

/// For each chunk, the index of its cluster representative: the lowest index among chunks in its cluster.
/// Chunks that share at least one LSH band are merged (transitively). Empty input gives an empty result.
#[must_use]
pub fn cluster(chunks: &[&str], p: &MinHashParams) -> Vec<usize> {
    let n = chunks.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut first: Table<u128, usize> = Table::new();
    for (i, text) in chunks.iter().enumerate() {
        let keys = band_keys(&signature(text, p), p);
        for (b, key) in keys.into_iter().enumerate() {
            let bucket = ((b as u128) << 64) | u128::from(key);
            match first.get_exact(&bucket) {
                Some(&j) => union(&mut parent, i, j),
                None => first.put(bucket, i),
            }
        }
    }
    (0..n).map(|i| find(&mut parent, i)).collect()
}

/// The cluster representatives of `chunks` (see [`cluster`]), in input order. Each near-duplicate group
/// contributes its lowest-indexed member once.
#[must_use]
pub fn dedup_near<'a>(chunks: &[&'a str], p: &MinHashParams) -> Vec<&'a str> {
    cluster(chunks, p)
        .into_iter()
        .enumerate()
        .filter(|&(i, rep)| i == rep)
        .map(|(i, _)| chunks[i])
        .collect()
}

/// Chunk indices that near-duplicate removal drops (every chunk that is not its cluster's lowest index), ascending.
#[must_use]
pub fn near_dup_removals(chunks: &[&str], p: &MinHashParams) -> Vec<usize> {
    cluster(chunks, p)
        .into_iter()
        .enumerate()
        .filter(|&(i, rep)| i != rep)
        .map(|(i, _)| i)
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------
// Sharded two-stage form
//
// Stage 1 (`write_band_keys`): rank `r` of `w` handles the chunks whose index `i` has `i % w == r` (indices are
// positions in the same trimmed, non-empty chunk list on every rank, so every rank agrees). It computes each
// chunk's band keys and writes one fixed-size record per (chunk, band) to `PREFIX.keys.RRRRR-of-WWWWW`, then a
// `.done` marker. Ranks never talk and the work divides by `w`.
//
// Stage 2 (`reduce_band_keys`): reads all `w` key files, unions chunks that share a (band, key) bucket, and writes
// the removal list `PREFIX.remove` (one chunk index per line, ascending): every chunk that is not the lowest
// index of its cluster. Cluster membership does not depend on the order records are read, and the representative
// is always the minimum index, so the list equals [`near_dup_removals`] on the whole input.
//
// The reduce holds one `u128 -> usize` table entry per distinct bucket and a union-find over all chunks in memory,
// so stage 2 is a single process whose memory grows with the number of chunks times bands.

/// One (chunk, band) record of stage 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BandRecord {
    pub index: u64,
    pub band: u64,
    pub key: u64,
}

const RECORD_BYTES: usize = 24;

/// Records of the chunks owned by `rank` of `world` (by `index % world`).
#[must_use]
pub fn band_records(
    chunks: &[&str],
    p: &MinHashParams,
    rank: usize,
    world: usize,
) -> Vec<BandRecord> {
    let world = world.max(1);
    let mut out = Vec::new();
    for (i, text) in chunks.iter().enumerate() {
        if i % world != rank {
            continue;
        }
        for (b, key) in band_keys(&signature(text, p), p).into_iter().enumerate() {
            out.push(BandRecord {
                index: i as u64,
                band: b as u64,
                key,
            });
        }
    }
    out
}

#[must_use]
pub fn encode_records(recs: &[BandRecord]) -> Vec<u8> {
    let mut v = Vec::with_capacity(recs.len() * RECORD_BYTES);
    for r in recs {
        v.extend_from_slice(&r.index.to_le_bytes());
        v.extend_from_slice(&r.band.to_le_bytes());
        v.extend_from_slice(&r.key.to_le_bytes());
    }
    v
}

pub fn decode_records(bytes: &[u8]) -> Result<Vec<BandRecord>, String> {
    if !bytes.len().is_multiple_of(RECORD_BYTES) {
        return Err(format!(
            "key file length {} is not a multiple of {RECORD_BYTES}",
            bytes.len()
        ));
    }
    let u = |s: &[u8]| u64::from_le_bytes(s.try_into().unwrap_or([0; 8]));
    Ok(bytes
        .chunks_exact(RECORD_BYTES)
        .map(|c| BandRecord {
            index: u(&c[0..8]),
            band: u(&c[8..16]),
            key: u(&c[16..24]),
        })
        .collect())
}

/// Removal list from the records of all ranks over `n` chunks, ascending. Errors on an index `>= n`.
pub fn reduce_records(n: usize, recs: &[BandRecord]) -> Result<Vec<usize>, String> {
    let mut parent: Vec<usize> = (0..n).collect();
    let mut first: Table<u128, usize> = Table::new();
    for r in recs {
        let i = usize::try_from(r.index).unwrap_or(usize::MAX);
        if i >= n {
            return Err(format!("record for chunk {} but only {n} chunks", r.index));
        }
        let bucket = (u128::from(r.band) << 64) | u128::from(r.key);
        match first.get_exact(&bucket) {
            Some(&j) => union(&mut parent, i, j),
            None => first.put(bucket, i),
        }
    }
    Ok((0..n).filter(|&i| find(&mut parent, i) != i).collect())
}

fn suffixed(prefix: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut s = prefix.as_os_str().to_os_string();
    s.push(suffix);
    std::path::PathBuf::from(s)
}

/// `PREFIX.keys.RRRRR-of-WWWWW`.
#[must_use]
pub fn keys_path(prefix: &std::path::Path, rank: usize, world: usize) -> std::path::PathBuf {
    suffixed(prefix, &format!(".keys.{rank:05}-of-{world:05}"))
}

/// `PREFIX.remove`.
#[must_use]
pub fn remove_path(prefix: &std::path::Path) -> std::path::PathBuf {
    suffixed(prefix, ".remove")
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = suffixed(path, ".tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
}

fn marker_text(n: usize, records: usize, p: &MinHashParams) -> String {
    let (s, b, r) = norm(p);
    format!("{{\"chunks\":{n},\"records\":{records},\"shingle\":{s},\"bands\":{b},\"rows\":{r}}}\n")
}

/// Whether rank `rank`'s stage-1 output is complete.
#[must_use]
pub fn keys_done(prefix: &std::path::Path, rank: usize, world: usize) -> bool {
    suffixed(&keys_path(prefix, rank, world), ".done").exists()
}

/// Stage 1 for one rank: write its key file, then the marker (so a marker means a complete file). Returns the
/// number of records written.
pub fn write_band_keys(
    prefix: &std::path::Path,
    chunks: &[&str],
    p: &MinHashParams,
    rank: usize,
    world: usize,
) -> Result<usize, String> {
    if world == 0 || rank >= world {
        return Err(format!(
            "rank {rank} must be below world size {world} (at least 1)"
        ));
    }
    let recs = band_records(chunks, p, rank, world);
    let path = keys_path(prefix, rank, world);
    write_atomic(&path, &encode_records(&recs))?;
    write_atomic(
        &suffixed(&path, ".done"),
        marker_text(chunks.len(), recs.len(), p).as_bytes(),
    )?;
    Ok(recs.len())
}

fn marker_field(text: &str, key: &str) -> Option<usize> {
    let pat = format!("\"{key}\":");
    let at = text.find(&pat)? + pat.len();
    let digits: String = text[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Stage 2: read every rank's key file (all markers must exist and agree on the chunk count and parameters),
/// write `PREFIX.remove`, and return `(chunk count, removal list)`.
pub fn reduce_band_keys(
    prefix: &std::path::Path,
    world: usize,
) -> Result<(usize, Vec<usize>), String> {
    if world == 0 {
        return Err("world size must be at least 1".into());
    }
    let mut n: Option<usize> = None;
    let mut params: Option<[usize; 3]> = None;
    let mut recs = Vec::new();
    for rank in 0..world {
        let path = keys_path(prefix, rank, world);
        let mpath = suffixed(&path, ".done");
        let m = std::fs::read_to_string(&mpath).map_err(|_| {
            format!(
                "rank {rank} of {world} has not finished stage 1 (no {})",
                mpath.display()
            )
        })?;
        let get =
            |k: &str| marker_field(&m, k).ok_or_else(|| format!("{}: bad marker", mpath.display()));
        let (cn, cr) = (get("chunks")?, get("records")?);
        let cp = [get("shingle")?, get("bands")?, get("rows")?];
        if *n.get_or_insert(cn) != cn {
            return Err(format!(
                "rank {rank} saw {cn} chunks, other ranks saw {}",
                n.unwrap_or(0)
            ));
        }
        if *params.get_or_insert(cp) != cp {
            return Err(format!(
                "rank {rank} used different MinHash parameters than rank 0"
            ));
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut r = decode_records(&bytes)?;
        if r.len() != cr {
            return Err(format!(
                "{}: {} records but the marker says {cr}",
                path.display(),
                r.len()
            ));
        }
        recs.append(&mut r);
    }
    let n = n.unwrap_or(0);
    let removals = reduce_records(n, &recs)?;
    let mut text = String::new();
    for i in &removals {
        text.push_str(&i.to_string());
        text.push('\n');
    }
    write_atomic(&remove_path(prefix), text.as_bytes())?;
    Ok((n, removals))
}

/// Read a removal list (one index per line; blank lines ignored).
pub fn read_removals(path: &std::path::Path) -> Result<Vec<usize>, String> {
    let t = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    t.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            l.trim()
                .parse::<usize>()
                .map_err(|e| format!("bad index {l:?}: {e}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic pseudo-random words from a fixed LCG seed, so tests need no environment randomness.
    fn lcg_words(seed: u64, n: usize) -> Vec<String> {
        let mut s = seed.wrapping_mul(0x2545_f491_4f6c_dd1d).wrapping_add(1);
        (0..n)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                format!("w{:x}", s >> 40)
            })
            .collect()
    }

    fn text_of(words: &[String]) -> String {
        words.join(" ")
    }

    #[test]
    fn identical_texts_cluster_together() {
        let t = text_of(&lcg_words(7, 120));
        let other = text_of(&lcg_words(99, 120));
        let chunks = [t.as_str(), other.as_str(), t.as_str()];
        let p = MinHashParams::default();
        let reps = cluster(&chunks, &p);
        assert_eq!(reps[0], reps[2]);
        assert_ne!(reps[0], reps[1]);
    }

    #[test]
    fn one_changed_word_clusters_with_original() {
        let base = lcg_words(11, 200);
        let mut changed = base.clone();
        changed[100] = "zzchangedzz".to_string();
        let (a, b) = (text_of(&base), text_of(&changed));
        let chunks = [a.as_str(), b.as_str()];
        let p = MinHashParams::default();
        assert_eq!(cluster(&chunks, &p), vec![0, 0]);
        assert_eq!(dedup_near(&chunks, &p), vec![a.as_str()]);
    }

    #[test]
    fn unrelated_texts_do_not_cluster() {
        let a = text_of(&lcg_words(21, 200));
        let b = text_of(&lcg_words(22, 200));
        let chunks = [a.as_str(), b.as_str()];
        assert_eq!(cluster(&chunks, &MinHashParams::default()), vec![0, 1]);
    }

    #[test]
    fn deterministic_across_calls() {
        let docs: Vec<String> = (0..50)
            .map(|i| text_of(&lcg_words(i / 3, 60 + (i as usize % 5))))
            .collect();
        let chunks: Vec<&str> = docs.iter().map(String::as_str).collect();
        let p = MinHashParams::default();
        assert_eq!(signature(chunks[0], &p), signature(chunks[0], &p));
        assert_eq!(cluster(&chunks, &p), cluster(&chunks, &p));
        assert_eq!(dedup_near(&chunks, &p), dedup_near(&chunks, &p));
    }

    #[test]
    fn representatives_are_lowest_index() {
        let x = text_of(&lcg_words(31, 150));
        let y = text_of(&lcg_words(32, 150));
        // Chunk 0 is unrelated; chunks 1 and 3 are copies of x; chunk 2 is y; chunk 4 is a copy of y.
        let chunks = [y.as_str(), x.as_str(), y.as_str(), x.as_str(), y.as_str()];
        let p = MinHashParams::default();
        assert_eq!(cluster(&chunks, &p), vec![0, 1, 0, 1, 0]);
        assert_eq!(dedup_near(&chunks, &p), vec![y.as_str(), x.as_str()]);
    }

    #[test]
    fn short_chunks_are_single_shingles() {
        let p = MinHashParams::default();
        let s = signature("two words", &p);
        assert_eq!(s.len(), p.bands * p.rows);
        assert_eq!(signature("", &p).len(), p.bands * p.rows);
        assert_eq!(cluster(&["two words", "two words", ""], &p), vec![0, 0, 2]);
    }

    #[test]
    fn empty_slice_returns_empty() {
        let p = MinHashParams::default();
        assert!(cluster(&[], &p).is_empty());
        assert!(dedup_near(&[], &p).is_empty());
    }

    #[test]
    fn clustering_20k_chunks_is_fast() {
        let docs: Vec<String> = (0..20_000u64)
            .map(|i| text_of(&lcg_words(1000 + i, 12)))
            .collect();
        let chunks: Vec<&str> = docs.iter().map(String::as_str).collect();
        let p = MinHashParams::default();
        let start = std::time::Instant::now();
        let reps = cluster(&chunks, &p);
        let elapsed = start.elapsed();
        assert_eq!(reps.len(), chunks.len());
        // The 20 s budget is a release-mode requirement; debug builds are far slower and only report.
        if cfg!(debug_assertions) {
            eprintln!("debug build: clustered 20k chunks in {elapsed:?} (budget asserted in release only)");
        } else {
            assert!(elapsed.as_secs_f64() < 20.0, "clustering took {elapsed:?}");
        }
    }

    /// 60 chunks: families of exact copies, near copies (one changed word) and unrelated chunks, interleaved.
    fn staged_corpus() -> Vec<String> {
        let mut docs = Vec::new();
        for i in 0..60u64 {
            let fam = i % 7;
            let mut w = lcg_words(500 + fam, 90);
            match i % 3 {
                0 => {}
                1 => w[(i as usize) % 80 + 5] = format!("edit{i}"),
                _ => w = lcg_words(900 + i, 90),
            }
            docs.push(text_of(&w));
        }
        docs
    }

    fn tmp_prefix(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("cf_mh_{tag}_{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d.join("nd")
    }

    #[test]
    fn near_dup_removals_are_the_non_representatives() {
        let docs = staged_corpus();
        let chunks: Vec<&str> = docs.iter().map(String::as_str).collect();
        let p = MinHashParams::default();
        let reps = cluster(&chunks, &p);
        let rem = near_dup_removals(&chunks, &p);
        assert!(!rem.is_empty() && rem.len() < chunks.len());
        assert!(rem.windows(2).all(|w| w[0] < w[1]));
        for (i, &rep) in reps.iter().enumerate() {
            assert_eq!(rem.contains(&i), rep != i);
        }
    }

    #[test]
    fn staged_in_memory_equals_single_process_for_any_world_size() {
        let docs = staged_corpus();
        let chunks: Vec<&str> = docs.iter().map(String::as_str).collect();
        let p = MinHashParams::default();
        let want = near_dup_removals(&chunks, &p);
        for world in [1usize, 2, 3, 5, 7, 64] {
            let mut recs = Vec::new();
            for rank in 0..world {
                let r = band_records(&chunks, &p, rank, world);
                // ranks own disjoint chunks
                assert!(r.iter().all(|x| x.index as usize % world == rank));
                recs.extend(decode_records(&encode_records(&r)).unwrap());
            }
            assert_eq!(recs.len(), chunks.len() * p.bands, "world {world}");
            assert_eq!(
                reduce_records(chunks.len(), &recs).unwrap(),
                want,
                "world {world}"
            );
            // the order records arrive in does not matter
            recs.reverse();
            assert_eq!(
                reduce_records(chunks.len(), &recs).unwrap(),
                want,
                "world {world} reversed"
            );
        }
    }

    #[test]
    fn staged_through_files_equals_single_process_and_checks_its_inputs() {
        let docs = staged_corpus();
        let chunks: Vec<&str> = docs.iter().map(String::as_str).collect();
        let p = MinHashParams::default();
        let want = near_dup_removals(&chunks, &p);
        let prefix = tmp_prefix("files");
        let world = 3;
        for rank in 0..world {
            assert!(!keys_done(&prefix, rank, world));
            if rank == 2 {
                // a reduce before every rank is done must fail, naming the missing rank
                let e = reduce_band_keys(&prefix, world).unwrap_err();
                assert!(e.contains("rank 2 of 3 has not finished"), "{e}");
            }
            let n = write_band_keys(&prefix, &chunks, &p, rank, world).unwrap();
            assert!(n > 0);
            assert!(keys_done(&prefix, rank, world));
        }
        let (n, got) = reduce_band_keys(&prefix, world).unwrap();
        assert_eq!((n, &got), (chunks.len(), &want));
        assert_eq!(read_removals(&remove_path(&prefix)).unwrap(), want);

        // a truncated key file is caught
        let kp = keys_path(&prefix, 1, world);
        let b = std::fs::read(&kp).unwrap();
        std::fs::write(&kp, &b[..b.len() - 24]).unwrap();
        assert!(reduce_band_keys(&prefix, world)
            .unwrap_err()
            .contains("records but the marker says"));
        std::fs::write(&kp, &b[..b.len() - 1]).unwrap();
        assert!(reduce_band_keys(&prefix, world).is_err());
        std::fs::write(&kp, &b).unwrap();
        assert!(reduce_band_keys(&prefix, world).is_ok());

        // ranks that disagree on the number of chunks are refused
        write_band_keys(&prefix, &chunks[..50], &p, 0, world).unwrap();
        assert!(reduce_band_keys(&prefix, world)
            .unwrap_err()
            .contains("chunks"));
        // bad rank
        assert!(write_band_keys(&prefix, &chunks, &p, 3, 3).is_err());
        assert!(write_band_keys(&prefix, &chunks, &p, 0, 0).is_err());
        assert!(reduce_records(
            2,
            &[BandRecord {
                index: 5,
                band: 0,
                key: 0
            }]
        )
        .is_err());
        std::fs::remove_dir_all(prefix.parent().unwrap()).ok();
    }

    #[test]
    fn exact_dedup_then_near_dup_keeps_the_same_chunks_as_near_dup_alone() {
        // The sharded form clusters every chunk (exact copies included); the single-process CLI form clusters only the
        // exact-dedup survivors. Exact copies share every band, so the kept sets must coincide.
        let docs = staged_corpus();
        let all: Vec<&str> = docs.iter().map(String::as_str).collect();
        let p = MinHashParams::default();
        let removed: Vec<usize> = near_dup_removals(&all, &p);
        let kept_alone: Vec<usize> = (0..all.len()).filter(|i| !removed.contains(i)).collect();
        // exact dedup (first occurrence), then near-dup over the survivors
        let mut first: Vec<usize> = Vec::new();
        for i in 0..all.len() {
            if !first.iter().any(|&j| all[j] == all[i]) {
                first.push(i);
            }
        }
        assert!(first.len() < all.len(), "the corpus has exact copies");
        let uniq: Vec<&str> = first.iter().map(|&i| all[i]).collect();
        let kept_chain: Vec<usize> = cluster(&uniq, &p)
            .into_iter()
            .enumerate()
            .filter(|&(k, rep)| k == rep)
            .map(|(k, _)| first[k])
            .collect();
        assert_eq!(kept_chain, kept_alone);
    }
}
