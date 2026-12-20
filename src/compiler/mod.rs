//! The data compiler: canonical artifact records in, six derived views and a data manifest out.
//!
//! * [`record`]: the canonical record, its content-hash id and canonical JSON.
//! * [`split`]: split assignment as a function of the family, and the inheritance check.
//! * [`views`]: raw LM text, linked spec/implementation/proof records, observation-masked trajectories,
//!   instruction/completion, preference pairs, executable task descriptions. Every row carries its lineage and the same
//!   split as the records it came from.
//! * [`chat`]: the byte tokenizer with chat framing and the loss mask the trajectory view stores.
//! * [`clean`]: the one cleaning step, small enough not to corrupt syntax.
//! * [`build`]: reads a records file, assigns splits, writes the views and `manifest.json` (whose hash is what a
//!   checkpoint's lineage entry names).
//!
//! No std maps: lookups by string go through [`KeyMap`], a hashtrinity `Table<u128, V>` keyed by the first 128 bits of
//! the string's SHA-256 (the same key `shard::Seen` uses, with the same 64-bit-coordinate caveat: about n^2 / 2^65 over
//! n distinct keys, far below any corpus this runs on).

pub mod build;
pub mod chat;
pub mod clean;
pub mod json;
pub mod record;
pub mod split;
pub mod views;

use apeiron::map::hashtrinity::Table;

/// String-keyed map over a hashtrinity table. Reads confirm the full 128-bit key.
pub struct KeyMap<V> {
    t: Table<u128, V>,
}

impl<V> Default for KeyMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> KeyMap<V> {
    #[must_use]
    pub fn new() -> Self {
        KeyMap { t: Table::new() }
    }

    pub fn put(&mut self, k: &str, v: V) {
        self.t.put(crate::shard::content_key(k), v);
    }

    #[must_use]
    pub fn get(&self, k: &str) -> Option<&V> {
        self.t.get_exact(&crate::shard::content_key(k))
    }

    pub fn get_mut(&mut self, k: &str) -> Option<&mut V> {
        self.t.get_mut(&crate::shard::content_key(k))
    }
}

/// Append `v` to the list under `k`.
pub fn push_to<T>(m: &mut KeyMap<Vec<T>>, k: &str, v: T) {
    match m.get_mut(k) {
        Some(l) => l.push(v),
        None => m.put(k, vec![v]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_puts_gets_and_appends() {
        let mut m: KeyMap<usize> = KeyMap::new();
        m.put("a", 1);
        m.put("b", 2);
        assert_eq!(m.get("a"), Some(&1));
        assert_eq!(m.get("c"), None);
        let mut l: KeyMap<Vec<u8>> = KeyMap::new();
        push_to(&mut l, "k", 1);
        push_to(&mut l, "k", 2);
        assert_eq!(l.get("k"), Some(&vec![1, 2]));
    }
}
