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
//! No std collections and no external crates. Not yet wired into the CLI.

use hashtrinity::Table;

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
}
