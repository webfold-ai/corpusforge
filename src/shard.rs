//! Exact dedup that holds hashes instead of text, and rank/world-size sharding with completion markers.
//!
//! Replaces `Vec::contains` over the full text of every unique chunk (quadratic, and memory proportional to the
//! corpus). Here a chunk is identified by the first 128 bits of its SHA-256, held in a hashtrinity `Table<u128, bool>`
//! (the set face, no std collections). hashtrinity's plain read and insert identify a key by its 64-bit coordinate, so two
//! different chunks are confused only if their 128-bit keys also share that 64-bit coordinate: probability about n^2 / 2^65 over n
//! unique chunks (about 3e-4 at 1e8, 3e-2 at 1e9), and the effect is that one unique chunk is dropped. Dedup is therefore
//! exact up to that bound, not exact by construction.
//!
//! Sharding follows datatrove's task model (a task is `rank` of `world_size`, a finished task leaves a marker so a
//! rerun skips it) with one difference: a rank owns the chunks whose *content key* falls in its partition, not a slice of
//! the input. Every copy of a chunk therefore lands on the same rank, so per-rank dedup is globally exact and the
//! ranks never need to talk. The cost is that each rank reads the whole input and keeps `1/world_size` of it.
//!
//! Output order inside a rank is input order of first occurrences, so a run is deterministic and the union of all
//! ranks' outputs is the same set a single-rank run keeps.

use apeiron::map::hashtrinity::Table;
use std::path::{Path, PathBuf};

/// First 128 bits of SHA-256 of the chunk text, big-endian.
#[must_use]
pub fn content_key(text: &str) -> u128 {
    let d = apeiron::map::hashtrinity::crypto::sha256(text.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    u128::from_be_bytes(b)
}

/// Which task this process is. `rank < world_size`, `world_size >= 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShardPlan {
    pub rank: usize,
    pub world_size: usize,
}

impl ShardPlan {
    pub const SINGLE: ShardPlan = ShardPlan {
        rank: 0,
        world_size: 1,
    };

    pub fn new(rank: usize, world_size: usize) -> Result<Self, String> {
        if world_size == 0 {
            return Err("--world-size must be at least 1".into());
        }
        if rank >= world_size {
            return Err(format!(
                "--rank {rank} must be below --world-size {world_size}"
            ));
        }
        Ok(ShardPlan { rank, world_size })
    }

    /// Whether this rank owns the chunk with `key`.
    #[must_use]
    pub fn owns(&self, key: u128) -> bool {
        (key % self.world_size as u128) as usize == self.rank
    }

    #[must_use]
    pub fn is_single(&self) -> bool {
        self.world_size == 1
    }
}

/// Seen-set of content keys.
pub struct Seen {
    set: Table<u128, bool>,
}

impl Default for Seen {
    fn default() -> Self {
        Self::new()
    }
}

impl Seen {
    #[must_use]
    pub fn new() -> Self {
        Seen { set: Table::new() }
    }

    /// True the first time `key` is offered, false for every later offer.
    pub fn first_time(&mut self, key: u128) -> bool {
        if self.set.has(&key) {
            false
        } else {
            self.set.mark(key);
            true
        }
    }
}

/// What one rank saw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DedupStats {
    /// Non-empty chunks offered to this rank (all of them, owned or not).
    pub offered: usize,
    /// Chunks this rank owns by content key.
    pub owned: usize,
    /// Owned chunks that were first occurrences and so kept.
    pub unique: usize,
}

/// Trim, drop empties, keep the first occurrence of each text among the chunks this rank owns, in input order.
pub fn dedup_chunks<'a>(
    chunks: impl IntoIterator<Item = &'a str>,
    plan: ShardPlan,
) -> (Vec<String>, DedupStats) {
    let mut seen = Seen::new();
    let mut kept = Vec::new();
    let mut st = DedupStats::default();
    for raw in chunks {
        let c = raw.trim();
        if c.is_empty() {
            continue;
        }
        st.offered += 1;
        let key = content_key(c);
        if !plan.owns(key) {
            continue;
        }
        st.owned += 1;
        if seen.first_time(key) {
            st.unique += 1;
            kept.push(c.to_string());
        }
    }
    (kept, st)
}

/// `out` for a single task; `out.00003-of-00016` for rank 3 of 16.
#[must_use]
pub fn shard_path(out: &Path, plan: ShardPlan) -> PathBuf {
    if plan.is_single() {
        return out.to_path_buf();
    }
    let mut s = out.as_os_str().to_os_string();
    s.push(format!(".{:05}-of-{:05}", plan.rank, plan.world_size));
    PathBuf::from(s)
}

/// The marker a finished task leaves beside its output.
#[must_use]
pub fn done_marker(shard: &Path) -> PathBuf {
    let mut s = shard.as_os_str().to_os_string();
    s.push(".done");
    PathBuf::from(s)
}

#[must_use]
pub fn is_done(shard: &Path) -> bool {
    done_marker(shard).exists()
}

/// Write the shard to a temporary name, rename it into place, then write the marker with the stats. A crash at any point
/// leaves no marker, so the rerun redoes the task; a marker therefore always means a complete file.
pub fn write_shard(shard: &Path, body: &str, stats: DedupStats) -> std::io::Result<()> {
    let mut tmp = shard.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, shard)?;
    std::fs::write(
        done_marker(shard),
        format!(
            "{{\"offered\":{},\"owned\":{},\"unique\":{}}}\n",
            stats.offered, stats.owned, stats.unique
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus(n: usize, dup_every: usize) -> Vec<String> {
        (0..n)
            .map(|i| {
                format!(
                    "chunk body number {}",
                    if dup_every > 0 && i % dup_every == 0 {
                        0
                    } else {
                        i
                    }
                )
            })
            .collect()
    }

    #[test]
    fn keeps_first_occurrence_in_input_order_and_trims() {
        let v = ["  a ", "b", "", "a", "c", "b"];
        let (kept, st) = dedup_chunks(v, ShardPlan::SINGLE);
        assert_eq!(kept, ["a", "b", "c"]);
        assert_eq!(
            st,
            DedupStats {
                offered: 5,
                owned: 5,
                unique: 3
            }
        );
    }

    #[test]
    fn union_of_ranks_equals_single_rank_set_and_ranks_are_disjoint() {
        let data = corpus(500, 7);
        let (single, _) = dedup_chunks(data.iter().map(String::as_str), ShardPlan::SINGLE);
        for world in [2usize, 3, 8] {
            let mut union: Vec<String> = Vec::new();
            let mut total_unique = 0;
            for rank in 0..world {
                let plan = ShardPlan::new(rank, world).unwrap();
                let (k, st) = dedup_chunks(data.iter().map(String::as_str), plan);
                total_unique += st.unique;
                union.extend(k);
            }
            assert_eq!(total_unique, single.len(), "world {world}");
            let mut a = union.clone();
            a.sort();
            let mut b = single.clone();
            b.sort();
            assert_eq!(a, b, "world {world}: same set as one rank");
            a.dedup();
            assert_eq!(
                a.len(),
                union.len(),
                "world {world}: a chunk was kept by two ranks"
            );
        }
    }

    #[test]
    fn plan_validation() {
        assert!(ShardPlan::new(0, 0).is_err());
        assert!(ShardPlan::new(4, 4).is_err());
        assert!(ShardPlan::new(3, 4).is_ok());
    }

    #[test]
    fn shard_paths_and_markers() {
        let out = Path::new("/x/out.txt");
        assert_eq!(shard_path(out, ShardPlan::SINGLE), out);
        assert_eq!(
            shard_path(out, ShardPlan::new(3, 16).unwrap()),
            Path::new("/x/out.txt.00003-of-00016")
        );
        assert_eq!(done_marker(Path::new("/x/o.0")), Path::new("/x/o.0.done"));
    }

    #[test]
    fn marker_appears_only_after_a_complete_write_and_a_rerun_can_skip() {
        let dir = std::env::temp_dir().join(format!("cf_shard_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shard = shard_path(&dir.join("o.txt"), ShardPlan::new(1, 2).unwrap());
        assert!(!is_done(&shard));
        write_shard(
            &shard,
            "a\n",
            DedupStats {
                offered: 2,
                owned: 1,
                unique: 1,
            },
        )
        .unwrap();
        assert!(is_done(&shard));
        assert_eq!(std::fs::read_to_string(&shard).unwrap(), "a\n");
        assert!(std::fs::read_to_string(done_marker(&shard))
            .unwrap()
            .contains("\"unique\":1"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dedup_is_not_quadratic() {
        let data: Vec<String> = (0..200_000).map(|i| format!("unique chunk {i}")).collect();
        let t = std::time::Instant::now();
        let (kept, _) = dedup_chunks(data.iter().map(String::as_str), ShardPlan::SINGLE);
        assert_eq!(kept.len(), 200_000);
        assert!(t.elapsed().as_secs() < 20, "took {:?}", t.elapsed());
    }
}
