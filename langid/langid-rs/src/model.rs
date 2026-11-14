//! The detector: an apeiron-table trigram index, an inverted trigram-to-language posting list, and
//! a closed-form log-probability read.
//!
//! # Where the apeiron table does the work (re-exported by wirefold)
//!
//! | structure | face | why that face and not another |
//! |---|---|---|
//! | trigram key -> dense index | [`wirefold::CoordMap`] | 30-bit coordinate keys resolved exactly, with no key column: the key regenerates from the address, so the slot stores 8 bytes of coordinate and 4 of value and nothing else |
//! | per-document trigram counts | [`Dense`] (local, 3 methods over a `Vec<i32>`) | the index *is* the address, so a count is one load and one add with no probe at all; apeiron does not expose a dense array, so this is the smallest adapter |
//! | training-time trigram counts | [`wirefold::Table`] Count face | `add` over an iterator, and the merge is `+`, so the per-language folds are order-free and shard-mergeable |
//!
//! No `std::collections` map or set appears in this crate. The per-document score row is a `Vec`
//! because it is a dense array indexed by language id, not a keyed lookup.

use std::path::Path;

use wirefold::CoordMap;

/// A direct-addressed count array: the index is the address. Local because apeiron's table module has no
/// dense face at the pinned revision; this is exactly the three operations the scratch buffer uses
/// (`zeros`, `get`, `add`) over a `Vec<i32>`.
struct Dense<T>(Vec<T>);

impl Dense<i32> {
	#[inline]
	fn zeros(n: usize) -> Self {
		Self(vec![0; n])
	}
	#[inline(always)]
	fn get(&self, i: usize) -> i32 {
		self.0[i]
	}
	#[inline(always)]
	fn add(&mut self, i: usize, v: i32) {
		self.0[i] += v;
	}
}

use crate::lift::{
	class_of, script_index, trigram_key, BMP_END, CLASS_OTHER, NUM_SCRIPTS, SCRIPT_UNROUTED,
};

/// One language's contribution to the score.
///
/// `bias` is a per-language constant read straight off the training fold, and `w_other` is
/// reserved and always zero: the detector's read is a background-subtracted lift, and a trigram
/// the model never saw has a lift of exactly zero, so there is nothing for an "other" symbol to
/// carry. The field is kept so the file layout does not shift when a term is added.
#[derive(Debug, Clone)]
pub struct Language {
	/// ISO 639-3, three lowercase bytes.
	pub code: [u8; 3],
	/// The writing system this language's training text is predominantly in. Routing uses it.
	pub script: u16,
	/// A constant added to every score for this language.
	pub bias: f32,
	/// Total trigrams counted in this language's training text.
	pub total_trigrams: u64,
	/// Reserved, always zero on write. See the type doc.
	pub w_other: f32,
}

/// The trained detector. `Sync` and cheap to share: every per-document buffer lives in
/// [`Scratch`], not here, so N threads share one detector and N scratch buffers.
pub struct Detector {
	/// Codepoint to class, one `u16` per BMP codepoint. Built at load from the model's class rows,
	/// which is why the model file is kilobytes rather than the 128 KB the expanded table costs.
	classes: Box<[u16; BMP_END as usize]>,
	/// Trigram key -> dense trigram index. A miss is not an error: a trigram the model never saw
	/// does not vote, and every language's other-symbol term absorbs it.
	index: CoordMap<u64, u32>,
	/// The vocabulary keys, in index order. Kept so [`Detector::restrict`] can rebuild the index
	/// for a candidate subset; it is also the model's largest single row.
	keys: Vec<u32>,
	/// The writing system of each class, as an index into `script_hist`. A class is one
	/// case-folded character, so it has exactly one writing system, and reading it from a 1 KB
	/// table replaces a 28-arm range match per character. `perf` on the long bucket put
	/// `script_index` at 1.8% of the whole process as an out-of-line call before this table.
	class_script: Box<[u8; 1024]>,
	/// in L1 for the whole run, and it answers "this trigram is definitely not in the model"
	/// without touching the 393 KB index. At 16 384 keys in 65 536 bits about 22% of absent
	/// trigrams survive to the index, so the index is read about a quarter as often.
	///
	/// This is the first level of a quotient filter, kept as a plain bitmap because the level that
	/// matters here is the one that avoids the miss. It never produces a false negative, so
	/// correctness does not depend on it: a false positive costs one wasted index probe.
	filter: Vec<u64>,
	/// CSR posting list over trigram index: entries `offsets[t]..offsets[t + 1]`.
	offsets: Vec<u32>,
	/// The postings, `langs` and `weights` in step. Weights are `i8` against a per-model scale: only
	/// the argmax is ever read, and 8 bits of a log-probability is finer than the gap that decides
	/// a 70-way argmax.
	langs: Vec<u16>,
	weights: Vec<i8>,
	/// The scale the `i8` weights are read against.
	weight_scale: f32,
	/// Every language the model knows, in id order.
	languages: Vec<Language>,
	/// `code -> language id`: three bytes per language, searched linearly over at most 70 rows.
	codes: Vec<u8>,
	/// Per-script candidate lists: script index -> language ids.
	groups: Vec<Vec<u16>>,
	/// The number of trigrams in the vocabulary.
	vocab: usize,
	/// Model bytes as loaded, for the size column.
	pub model_bytes: usize,
}

/// The per-document buffer. One per thread. Reusing it across documents is what removes the
/// per-document allocation that dominates the baselines' short-input path.
pub struct Scratch {
	/// One count cell per vocabulary trigram. The address is the index, so a count is one load and
	/// one add with no probe at all. `i32` because the Count face's merge is `+` and the reset is
	/// the same merge with the negation — no second structure and no `clear` that does not exist.
	counts: Dense<i32>,
	/// The indices this document touched, so the reset costs the document's distinct trigrams
	/// rather than the whole vocabulary.
	touched: Vec<u32>,
	/// Per-script character counts, for routing.
	script_hist: [u32; NUM_SCRIPTS],
	/// Per-language score accumulators.
	scores: Vec<f32>,
	/// Is this language in the routed group? A mask rather than a membership test, because the
	/// posting walk is the hot loop and a linear scan of the group inside it is 20x the work.
	in_group: Vec<bool>,
}

impl Scratch {
	/// A scratch sized for a detector with `vocab` trigrams and `langs` languages.
	#[must_use]
	pub fn new(vocab: usize, langs: usize) -> Self {
		Scratch {
			counts: Dense::zeros(vocab.max(1)),
			touched: Vec::with_capacity(1024),
			script_hist: [0; NUM_SCRIPTS],
			scores: vec![0.0; langs],
			in_group: vec![false; langs],
		}
	}
}

impl Detector {
	/// The number of trigrams in the vocabulary.
	#[must_use]
	pub fn vocab(&self) -> usize {
		self.vocab
	}

	/// The number of languages this detector can return.
	#[must_use]
	pub fn n_languages(&self) -> usize {
		self.languages.len()
	}

	/// The languages this detector knows.
	#[must_use]
	pub fn languages(&self) -> &[Language] {
		&self.languages
	}

	/// A scratch buffer for this detector.
	#[must_use]
	pub fn scratch(&self) -> Scratch {
		Scratch::new(self.vocab, self.languages.len())
	}

	/// The language id for an ISO 639-3 code, if this detector knows it.
	#[must_use]
	pub fn id_of(&self, code: &str) -> Option<u16> {
		let b = code.as_bytes();
		if b.len() != 3 {
			return None;
		}
		self.codes
			.chunks_exact(3)
			.position(|c| c == b)
			.map(|i| i as u16)
	}

	/// The ISO 639-3 code of a language id.
	#[must_use]
	pub fn code_of(&self, id: u16) -> [u8; 3] {
		self.languages[id as usize].code
	}

	/// Detect with a freshly allocated buffer. Convenient, and allocation-bound; the benchmark
	/// path is [`Self::detect_in`] with a reused [`Scratch`].
	#[must_use]
	pub fn detect(&self, text: &str) -> Option<u16> {
		let mut s = self.scratch();
		self.detect_in(text, &mut s)
	}

	/// Detect into a caller-owned buffer. The whole cost of one document.
	///
	/// Returns `None` when the text routes to no candidate — a script no language in the model
	/// writes in. That is the same refusal whatlang-rs makes rather than a guess, and it is
	/// counted as a miss by the evaluator rather than dropped.
	pub fn detect_in(&self, text: &str, s: &mut Scratch) -> Option<u16> {
		// The reset touches only what the previous document wrote, and it is the Count face's own
		// merge with the negation rather than a memsets of the whole vocabulary.
		for i in 0..s.touched.len() {
			let t = s.touched[i];
			let n = s.counts.get(t as usize);
			if n != 0 {
				s.counts.add(t as usize, -n);
			}
		}
		s.touched.clear();
		s.script_hist = [0; NUM_SCRIPTS];
		for v in s.scores.iter_mut() {
			*v = 0.0;
		}
		for v in s.in_group.iter_mut() {
			*v = false;
		}

		// ── the lift ── pad with CLASS_OTHER at both ends so a leading and a trailing character
		// each get a trigram, then walk the text once. The loop is over BYTES with an ASCII fast
		// path: for the Latin, Cyrillic, Greek, Arabic, Hebrew, Indic and Thai text that is most
		// of the corpus a UTF-8 decode per character is pure overhead, and removing it is the
		// difference between one table read and one state machine per character.
		let classes: &[u16; BMP_END as usize] = &self.classes;
		let bytes = text.as_bytes();
		let mut a = CLASS_OTHER;
		let mut b = CLASS_OTHER;
		let mut i = 0;
		while i < bytes.len() {
			let byte = bytes[i];
			let (c, cp) = if byte < 0x80 {
				i += 1;
				(classes[byte as usize], byte as u32)
			} else {
				let ch = text[i..].chars().next().unwrap_or('\u{0}');
				i += ch.len_utf8();
				(class_of(classes, ch), ch as u32)
			};
			// The codepoint is the fallback writing-system key for a character the alphabet does not know.
			let key = trigram_key(a, b, c) as u64;
			// The L1 filter first, the 393 KB index second. The order is the whole point: the
			// filter is 8 KB and always resident, the index is not. The window is the top
			// FILTER_BITS of the same `key * PHI` the index reads, so the two never disagree.
			let w = (key.wrapping_mul(wirefold::PHI) >> (64 - FILTER_BITS)) as usize;
			if self.filter[w >> 6] >> (w & 63) & 1 == 1 {
				if let Some(&t) = self.index.get(&key) {
					if s.counts.get(t as usize) == 0 {
						s.touched.push(t);
					}
					s.counts.add(t as usize, 1i32);
				}
			}
			// The writing system. For a character the alphabet knows, the class carries it and this
			// is one load from a 1 KB table. For a character it does not know there is no class to
			// ask, so the codepoint is asked directly: an unmapped codepoint still has a writing
			// system, and routing it to the unrouted bucket instead throws away the only signal a
			// document written in a script the model under-covers has. Measured cost of getting
			// this wrong: macro-F1 0.907 -> 0.884 on the 69-language held-out set.
			let sc = if c != CLASS_OTHER {
				self.class_script[c as usize]
			} else {
				script_index(cp) as u8
			};
			s.script_hist[sc as usize] += 1;
			a = b;
			b = c;
		}

		// ── routing ── the dominant *routable* script. Everything from `SCRIPT_UNROUTED` up is
		// punctuation, digits, symbols and the "unknown" bucket: every language writes them, so
		// counting them would route a punctuation-heavy text nowhere.
		let mut best_script = SCRIPT_UNROUTED;
		let mut best_n = 0u32;
		for (i, n) in s.script_hist.iter().enumerate() {
			if i >= SCRIPT_UNROUTED as usize || *n == 0 {
				continue;
			}
			if *n > best_n {
				best_n = *n;
				best_script = i as u16;
			}
		}
		if best_script == SCRIPT_UNROUTED {
			return None;
		}
		let group = &self.groups[best_script as usize];
		if group.is_empty() {
			return None;
		}
		for &l in group {
			s.in_group[l as usize] = true;
		}

		// ── the read ── for every trigram the document actually contains, add each language's
		// lift: `log p(t | L) - log p(t)`, the log of how much more the trigram is this
		// language's than the corpus average. A trigram with no postings has a lift of zero, which
		// is the right answer: it carries no evidence for anyone.
		//
		// The loop is over the document's trigrams, not over the model's profiles, so a
		// 20-character document costs about twenty posting-list walks and a long document costs no
		// more than its distinct trigram count, however long the text is.
		for &t in &s.touched {
			let cf = s.counts.get(t as usize) as f32;
			let (lo, hi) = (self.offsets[t as usize] as usize, self.offsets[t as usize + 1] as usize);
			for k in lo..hi {
				let lang = self.langs[k];
				if !s.in_group[lang as usize] {
					continue;
				}
				s.scores[lang as usize] += (self.weights[k] as f32) * cf;
			}
		}
		for v in s.scores.iter_mut() {
			*v *= self.weight_scale;
		}

		let mut best: Option<(f32, u16)> = None;
		for &lang in group {
			let score = s.scores[lang as usize] + self.languages[lang as usize].bias;
			match best {
				None => best = Some((score, lang)),
				Some((b, _)) if score > b => best = Some((score, lang)),
				_ => {}
			}
		}
		best.map(|(_, l)| l)
	}

	/// Restrict the detector to a subset of its languages, rebuilding the postings.
	///
	/// This is the 16-language comparison: the same trained model and the same held-out rows,
	/// scored over exactly the languages whichlang can return. Nothing is retrained, so the
	/// comparison isolates the candidate set rather than the model.
	#[must_use]
	pub fn restrict(&self, codes: &[&str]) -> Option<Detector> {
		let mut ids: Vec<u16> = codes.iter().filter_map(|c| self.id_of(c)).collect();
		if ids.is_empty() {
			return None;
		}
		ids.sort_unstable();
		ids.dedup();

		let keep: Vec<bool> = {
			let mut k = vec![false; self.languages.len()];
			for &i in &ids {
				k[i as usize] = true;
			}
			k
		};
		let mut remap = vec![u16::MAX; self.languages.len()];
		let mut languages = Vec::with_capacity(ids.len());
		for (new, &old) in ids.iter().enumerate() {
			remap[old as usize] = new as u16;
			languages.push(self.languages[old as usize].clone());
		}

		let mut offsets = Vec::with_capacity(self.vocab + 1);
		let mut langs = Vec::new();
		let mut weights = Vec::new();
		offsets.push(0u32);
		for t in 0..self.vocab {
			for k in self.offsets[t] as usize..self.offsets[t + 1] as usize {
				if keep[self.langs[k] as usize] {
					langs.push(remap[self.langs[k] as usize]);
					weights.push(self.weights[k]);
				}
			}
			offsets.push(langs.len() as u32);
		}

		let mut index = CoordMap::coordinate_with_capacity(self.vocab.max(8));
		for (t, k) in self.keys.iter().enumerate() {
			index.put(*k as u64, t as u32);
		}
		let filter = build_filter(&self.keys);

		let mut groups: Vec<Vec<u16>> = vec![Vec::new(); NUM_SCRIPTS];
		for (i, l) in languages.iter().enumerate() {
			groups[l.script as usize].push(i as u16);
		}
		let mut codes_flat: Vec<u8> = Vec::with_capacity(languages.len() * 3);
		for l in &languages {
			codes_flat.extend_from_slice(&l.code);
		}
		Some(Detector {
			classes: self.classes.clone(),
			index,
			filter,
			class_script: self.class_script.clone(),
			keys: self.keys.clone(),
			offsets,
			langs,
			weights,
			weight_scale: self.weight_scale,
			languages,
			codes: codes_flat,
			groups,
			vocab: self.vocab,
			model_bytes: self.model_bytes,
		})
	}

	/// Load a model written by the `langid-train` binary.
	///
	/// # Errors
	/// The io error if the file cannot be read, or a message naming what did not match if the
	/// buffer is not a model this build understands.
	pub fn load(path: &Path) -> Result<Self, String> {
		let raw = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
		Self::from_bytes(&raw)
	}

	/// Parse a model from bytes.
	///
	/// # Errors
	/// A message naming what did not match, on a truncated or foreign buffer.
	pub fn from_bytes(raw: &[u8]) -> Result<Self, String> {
		let mut r = Reader {
			b: raw,
			at: 0,
		};
		if r.take(8)? != b"LGIDTR01" {
			return Err("bad magic, not a langid-rs model".into());
		}
		let n_langs = r.u32()? as usize;
		let vocab = r.u32()? as usize;
		let n_classes = r.u32()? as usize;
		let weight_scale = r.f32()?;

		let mut classes: Box<[u16; BMP_END as usize]> =
			vec![CLASS_OTHER; BMP_END as usize].into_boxed_slice().try_into().map_err(|_| {
				"internal: the class table is not the BMP length".to_string()
			})?;
		let mut class_script = Box::new([SCRIPT_UNROUTED as u8; 1024]);
		for _ in 0..n_classes {
			let cp = r.u32()?;
			let cl = r.u16()?;
			if (cl as usize) < 1024 {
				// A class is one case-folded character, so every codepoint carrying it shares its
				// writing system; writing the last one is the same answer as the first.
				class_script[cl as usize] = script_index(cp) as u8;
			}
			if cp < BMP_END {
				classes[cp as usize] = cl;
			}
		}

		let mut keys = Vec::with_capacity(vocab);
		for _ in 0..vocab {
			keys.push(r.u32()?);
		}

		let mut languages = Vec::with_capacity(n_langs);
		for _ in 0..n_langs {
			let code = [r.u8()?, r.u8()?, r.u8()?];
			let script = r.u16()?;
			let bias = r.f32()?;
			let total = r.u64()?;
			let w_other = r.f32()?;
			languages.push(Language {
				code,
				script,
				bias,
				w_other,
				total_trigrams: total,
			});
		}

		let n_offsets = r.u32()? as usize;
		if n_offsets != vocab + 1 {
			return Err(format!("offset row {n_offsets}, expected {}", vocab + 1));
		}
		let mut offsets = Vec::with_capacity(n_offsets);
		for _ in 0..n_offsets {
			offsets.push(r.u32()?);
		}
		let n_entries = r.u32()? as usize;
		let mut langs = Vec::with_capacity(n_entries);
		for _ in 0..n_entries {
			langs.push(r.u16()?);
		}
		let mut weights = Vec::with_capacity(n_entries);
		for _ in 0..n_entries {
			weights.push(r.i8()?);
		}

		let mut index = CoordMap::coordinate_with_capacity(vocab.max(8));
		for (t, k) in keys.iter().enumerate() {
			index.put(*k as u64, t as u32);
		}
		let filter = build_filter(&keys);

		let mut groups: Vec<Vec<u16>> = vec![Vec::new(); NUM_SCRIPTS];
		for (i, l) in languages.iter().enumerate() {
			groups[l.script as usize].push(i as u16);
		}
		let mut codes: Vec<u8> = Vec::with_capacity(n_langs * 3);
		for l in &languages {
			codes.extend_from_slice(&l.code);
		}

		Ok(Detector {
			classes,
			index,
			filter,
			class_script,
			keys,
			offsets,
			langs,
			weights,
			weight_scale,
			languages,
			codes,
			groups,
			vocab,
			model_bytes: raw.len(),
		})
	}
}

/// The 8 KB L1 membership filter over a trigram key: one bit per 16 bits of the fold.
fn build_filter(keys: &[u32]) -> Vec<u64> {
	let mut f = vec![0u64; (1 << FILTER_BITS) / 64];
	for k in keys {
		let w = ((*k as u64).wrapping_mul(wirefold::PHI) >> (64 - FILTER_BITS)) as usize;
		f[w >> 6] |= 1u64 << (w & 63);
	}
	f
}

/// How many bits of the fold address the L1 membership filter. Sixteen bits is a 65536-bit
/// filter, 8 KB, and it is a top-bit window rather than a mask so it agrees with the `CoordMap`
/// probe on the same `key * PHI` product.
///
/// It was six bits once, which is a real bug the test `the_filter_fold_matches_the_index_fold`
/// caught: 16 384 keys into 64 slots saturates every one of them, so the filter answered "maybe"
/// to every trigram and did its work for nothing.
pub const FILTER_BITS: u32 = 16;

struct Reader<'a> {
	b: &'a [u8],
	at: usize,
}

impl Reader<'_> {
	fn take(&mut self, n: usize) -> Result<&[u8], String> {
		if self.at + n > self.b.len() {
			return Err(format!("model truncated at byte {}", self.at));
		}
		let s = &self.b[self.at..self.at + n];
		self.at += n;
		Ok(s)
	}
	fn u8(&mut self) -> Result<u8, String> {
		Ok(self.take(1)?[0])
	}
	fn u16(&mut self) -> Result<u16, String> {
		let s = self.take(2)?;
		Ok(u16::from_le_bytes([s[0], s[1]]))
	}
	fn u32(&mut self) -> Result<u32, String> {
		let s = self.take(4)?;
		Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
	}
	fn i8(&mut self) -> Result<i8, String> {
		Ok(self.take(1)?[0] as i8)
	}
	fn u64(&mut self) -> Result<u64, String> {
		let s = self.take(8)?;
		Ok(u64::from_le_bytes([
			s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
		]))
	}
	fn f32(&mut self) -> Result<f32, String> {
		Ok(f32::from_bits(self.u32()?))
	}
}
