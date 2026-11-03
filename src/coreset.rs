//! Farthest-point (max-min diversity) coreset selection with an incrementally maintained distance array.
//!
//! The textbook loop recomputes, every round, each candidate's minimum distance to *all* selected items:
//! `O(keep^2 * n)` distance evaluations. Only the newest selected item can lower a candidate's minimum, so this
//! module keeps `min_dist[i]` and folds in one new distance per candidate per round: `O(keep * n)` evaluations
//! and `O(n)` extra memory.
//!
//! The result is identical, not merely similar: `f64::min` is exact and order-independent, so `min_dist[i]` holds
//! the same value the full recomputation would produce, and the arg-max scan (ascending index, strict `>`, so the
//! lowest index wins ties) is unchanged. The tests keep the old quadratic-in-`keep` loop as an oracle and compare
//! the selected index lists on random inputs, including inputs with many exact distance ties.

/// Select `keep` indices out of `0..n` by farthest-point traversal, starting from index 0. `dist(i, j)` is the
/// distance of candidate `i` to selected item `j` (argument order matters only if `dist` is asymmetric).
/// Returns `0..n` when `n <= keep` or `keep == 0`. The returned list is in selection order.
pub fn farthest_point(n: usize, keep: usize, dist: impl Fn(usize, usize) -> f64) -> Vec<usize> {
    if n <= keep || keep == 0 {
        return (0..n).collect();
    }
    let mut selected = Vec::with_capacity(keep);
    selected.push(0usize);
    let mut in_selected = vec![false; n];
    in_selected[0] = true;
    let mut min_dist: Vec<f64> = (0..n).map(|i| dist(i, 0)).collect();
    while selected.len() < keep {
        let mut best_idx = None;
        let mut best_dist = -1.0f64;
        for (i, &taken) in in_selected.iter().enumerate() {
            if taken {
                continue;
            }
            if min_dist[i] > best_dist {
                best_dist = min_dist[i];
                best_idx = Some(i);
            }
        }
        let Some(idx) = best_idx else { break };
        in_selected[idx] = true;
        selected.push(idx);
        for i in 0..n {
            if !in_selected[i] {
                min_dist[i] = min_dist[i].min(dist(i, idx));
            }
        }
    }
    selected
}

/// The previous implementation: every round recomputes each candidate's minimum over all selected items.
#[cfg(test)]
pub fn farthest_point_oracle(
    n: usize,
    keep: usize,
    dist: impl Fn(usize, usize) -> f64,
) -> Vec<usize> {
    if n <= keep || keep == 0 {
        return (0..n).collect();
    }
    let mut selected = vec![0usize];
    let mut in_selected = vec![false; n];
    in_selected[0] = true;
    while selected.len() < keep {
        let mut best_idx = None;
        let mut best_dist = -1.0f64;
        for (i, &taken) in in_selected.iter().enumerate() {
            if taken {
                continue;
            }
            let min_dist = selected
                .iter()
                .map(|&j| dist(i, j))
                .fold(f64::INFINITY, f64::min);
            if min_dist > best_dist {
                best_dist = min_dist;
                best_idx = Some(i);
            }
        }
        let Some(idx) = best_idx else { break };
        in_selected[idx] = true;
        selected.push(idx);
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    /// Random "sketches": `slots` values drawn from an alphabet of `alpha` symbols; distance is the fraction of
    /// differing slots (a Jaccard-sketch distance). A small alphabet and few slots force many exact ties.
    fn sketches(seed: u64, n: usize, slots: usize, alpha: u64) -> Vec<Vec<u64>> {
        let mut r = Lcg(seed.wrapping_mul(0x9e37_79b9).wrapping_add(7));
        (0..n)
            .map(|_| (0..slots).map(|_| r.next() % alpha).collect())
            .collect()
    }

    fn hamming(a: &[u64], b: &[u64]) -> f64 {
        a.iter().zip(b).filter(|(x, y)| x != y).count() as f64 / a.len() as f64
    }

    #[test]
    fn matches_the_oracle_on_random_sketches() {
        let mut cases = 0;
        for seed in 0..40u64 {
            for &(n, slots, alpha) in &[
                (1usize, 4usize, 3u64),
                (2, 4, 3),
                (17, 8, 2),
                (60, 16, 4),
                (120, 32, 1000),
                (90, 3, 2),
            ] {
                let sk = sketches(seed, n, slots, alpha);
                for keep in [0, 1, 2, 3, n / 3, n / 2, n.saturating_sub(1), n, n + 5] {
                    let d = |i: usize, j: usize| hamming(&sk[i], &sk[j]);
                    assert_eq!(
                        farthest_point(n, keep, d),
                        farthest_point_oracle(n, keep, d),
                        "seed {seed} n {n} slots {slots} alpha {alpha} keep {keep}"
                    );
                    cases += 1;
                }
            }
        }
        assert!(cases > 2000);
    }

    #[test]
    fn matches_the_oracle_with_an_asymmetric_distance() {
        for seed in 0..30u64 {
            let sk = sketches(seed + 500, 50, 6, 3);
            // asymmetric: weights the first argument's slots by position
            let d = |i: usize, j: usize| {
                sk[i]
                    .iter()
                    .zip(&sk[j])
                    .enumerate()
                    .map(|(p, (x, y))| if x != y { (p + 1) as f64 } else { 0.0 })
                    .sum::<f64>()
                    + sk[i][0] as f64 * 0.5
            };
            for keep in [2, 7, 25, 49] {
                assert_eq!(
                    farthest_point(50, keep, d),
                    farthest_point_oracle(50, keep, d)
                );
            }
        }
    }

    #[test]
    fn identical_items_tie_to_the_lowest_index() {
        let d = |_: usize, _: usize| 0.0;
        assert_eq!(farthest_point(6, 4, d), vec![0, 1, 2, 3]);
        assert_eq!(farthest_point(6, 4, d), farthest_point_oracle(6, 4, d));
    }

    #[test]
    fn trivial_cases() {
        let d = |_: usize, _: usize| 1.0;
        assert!(farthest_point(0, 3, d).is_empty());
        assert_eq!(farthest_point(5, 0, d), vec![0, 1, 2, 3, 4]);
        assert_eq!(farthest_point(5, 5, d), vec![0, 1, 2, 3, 4]);
        assert_eq!(farthest_point(5, 9, d), vec![0, 1, 2, 3, 4]);
        assert_eq!(farthest_point(5, 1, d), vec![0]);
    }

    #[test]
    fn evaluation_counts_are_linear_in_keep() {
        let n = 400usize;
        let keep = 100usize;
        let sk = sketches(1, n, 16, 50);
        let new_calls = Cell::new(0usize);
        let a = farthest_point(n, keep, |i, j| {
            new_calls.set(new_calls.get() + 1);
            hamming(&sk[i], &sk[j])
        });
        let old_calls = Cell::new(0usize);
        let b = farthest_point_oracle(n, keep, |i, j| {
            old_calls.set(old_calls.get() + 1);
            hamming(&sk[i], &sk[j])
        });
        assert_eq!(a, b);
        // new: n + (keep-1) * (n - selected) at most; old: sum over rounds of (n - r) * r
        assert!(new_calls.get() <= n * keep, "new {}", new_calls.get());
        assert!(
            old_calls.get() > 10 * new_calls.get() / 3,
            "old {} new {}",
            old_calls.get(),
            new_calls.get()
        );
        eprintln!(
            "distance evaluations at n={n} keep={keep}: new {} old {}",
            new_calls.get(),
            old_calls.get()
        );
    }
}
