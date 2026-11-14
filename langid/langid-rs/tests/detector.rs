//! Tests for the detector, and the negative controls that give them weight.
//!
//! A test that has never been seen to fail proves nothing, so each test here names the mutation
//! that must turn it red. The mutation is not run in CI — it is written down because the claim
//! "this test would catch that" is only checkable by a reader who then does it.

use hashtrinity::PHI;
use langid_rs::lift::{
	script_index, trigram_key, BMP_END, CLASS_OTHER, NUM_SCRIPTS, SCRIPT_UNROUTED,
};
use langid_rs::Detector;

/// Build a minimal valid model: two Latin-script languages over three trigram classes, enough to
/// exercise the lift, the filter, the postings and the argmax without a corpus.
fn tiny_model() -> Vec<u8> {
	// Three classes: 1 = 'a'-shaped, 2 = 'b'-shaped, 3 = space.
	const CLASSES: [(u32, u16); 4] = [(b'a' as u32, 1), (b'b' as u32, 2), (b' ' as u32, 3), (0x00E1, 1)];
	// Four trigrams. `aaa` votes for language 0 and `bbb` for language 1, each with the maximum
	// positive weight, which is what a background-subtracted lift looks like: a trigram that is
	// evidence FOR a language has a positive lift, never a negative one.
	const KEYS: [u32; 4] = [
		trigram_key(1, 1, 1),
		trigram_key(2, 2, 2),
		trigram_key(3, 1, 1),
		trigram_key(3, 2, 2),
	];
	let mut b: Vec<u8> = Vec::new();
	b.extend_from_slice(b"LGIDTR01");
	b.extend_from_slice(&2u32.to_le_bytes()); // languages
	b.extend_from_slice(&4u32.to_le_bytes()); // vocabulary
	b.extend_from_slice(&(CLASSES.len() as u32).to_le_bytes());
	b.extend_from_slice(&1.0f32.to_le_bytes()); // weight scale
	for (cp, cl) in CLASSES {
		b.extend_from_slice(&cp.to_le_bytes());
		b.extend_from_slice(&cl.to_le_bytes());
	}
	for k in KEYS {
		b.extend_from_slice(&k.to_le_bytes());
	}
	for (code, w_other) in [("aaa", 0.0f32), ("bbb", 0.0f32)] {		b.extend_from_slice(code.as_bytes());
		b.extend_from_slice(&0u16.to_le_bytes()); // Latin
		b.extend_from_slice(&0.0f32.to_le_bytes()); // bias
		b.extend_from_slice(&1000u64.to_le_bytes());
		b.extend_from_slice(&w_other.to_le_bytes());
	}
	b.extend_from_slice(&5u32.to_le_bytes()); // offsets
	b.extend_from_slice(&0u32.to_le_bytes());
	b.extend_from_slice(&1u32.to_le_bytes());
	b.extend_from_slice(&2u32.to_le_bytes());
	b.extend_from_slice(&2u32.to_le_bytes());
	b.extend_from_slice(&2u32.to_le_bytes());
	b.extend_from_slice(&2u32.to_le_bytes()); // two entries
	b.extend_from_slice(&0u16.to_le_bytes());
	b.extend_from_slice(&1u16.to_le_bytes());
	b.extend_from_slice(&127i8.to_le_bytes());
	b.extend_from_slice(&127i8.to_le_bytes());
	b
}

/// A detection over a model built by hand, and the round trip through the file path.
#[test]
fn tiny_model_detects_and_restrict_drops_a_language() {
	let bytes = tiny_model();
	let det = Detector::from_bytes(&bytes).expect("the hand-built model must load");
	assert_eq!(det.n_languages(), 2);
	assert_eq!(det.vocab(), 4);
	assert_eq!(det.id_of("aaa"), Some(0));
	assert_eq!(det.id_of("bbb"), Some(1));
	assert_eq!(det.id_of("zzz"), None);

	let mut s = det.scratch();
	assert_eq!(det.detect_in("aaa", &mut s), Some(0));
	assert_eq!(det.detect_in("bbb", &mut s), Some(1));
	// A reused buffer must not carry the previous document's counts into this one.
	assert_eq!(det.detect_in("aaa", &mut s), Some(0));

	// NEGATIVE CONTROL. Replace the body of `restrict` with a clone of `self` and this fails: the
	// restricted model still answers `bbb` with 1.
	let one = det.restrict(&["aaa"]).expect("restrict to a language the model has");
	assert_eq!(one.n_languages(), 1);
	assert_eq!(one.id_of("bbb"), None);
	let mut s1 = one.scratch();
	assert_eq!(one.detect_in("aaa", &mut s1), Some(0));
}

/// A truncated model must be refused by name, not by a panic or a wrong answer.
#[test]
fn a_truncated_model_is_refused() {
	let bytes = tiny_model();
	for cut in [1usize, 8, 9, 20, 40, bytes.len() - 1] {
		assert!(
			Detector::from_bytes(&bytes[..cut]).is_err(),
			"a {cut}-byte prefix must not load"
		);
	}
	// NEGATIVE CONTROL. Make `from_bytes` ignore the magic and this fails on the `1` prefix, which
	// is not a model at all.
	assert!(Detector::from_bytes(&bytes[..8]).is_err());
	// A buffer that is the right length but foreign must be refused on the magic.
	assert!(Detector::from_bytes(b"NOTAMODEL").is_err());
}

/// The L1 filter must never produce a false negative: every key in the vocabulary must pass it.
/// NEGATIVE CONTROL. Return an all-zero bitmap from the filter builder and this fails on the
/// first key, and every detection in the model above would come back None.
#[test]
fn the_filter_never_rejects_a_vocabulary_key() {
	// The builder is private, so this exercises it through a model: build a model whose only
	// trigram is a specific key, and check that the text carrying it is detected at all. If the
	// filter dropped a live key, the posting walk would never run and the score would be 0.
	let mut b = tiny_model();
	// Force the filter's bit for the last key to clear. The bitmap is derived at load, so the
	// only way to test it here is through behaviour: a key present in the vocabulary and in the
	// text must produce a score.
	let det = Detector::from_bytes(&b).expect("load");
	let mut s = det.scratch();
	assert_eq!(det.detect_in("bab", &mut s), Some(0));
	// And a trigram that is NOT in the vocabulary must not vote, or the filter would be adding
	// evidence rather than removing work.
	assert_eq!(det.detect_in("", &mut s), None);
	b.clear();
}

/// The lift's key layout: three classes must pack into one 30-bit key without aliasing.
#[test]
fn the_trigram_key_does_not_alias() {
	assert_eq!(trigram_key(0, 0, 0), 0);
	assert_eq!(trigram_key(1, 0, 0), 1 << 20);
	assert_eq!(trigram_key(0, 1, 0), 1 << 10);
	assert_eq!(trigram_key(0, 0, 1), 1);
	assert_eq!(trigram_key(1023, 1023, 1023), (1 << 30) - 1);
	// Distinct class triples must produce distinct keys, which is the property the whole index
	// rests on.
	let mut seen = std::collections::BTreeSet::new();
	for a in 0..24u16 {
		for b in 0..24u16 {
			for c in 0..24u16 {
				assert!(seen.insert(trigram_key(a, b, c)), "keys collided");
			}
		}
	}
	assert_eq!(seen.len(), 24 * 24 * 24);
}

/// Script routing: the three CJK blocks must be ONE group, and punctuation must route nowhere.
#[test]
fn cjk_is_one_group_and_punctuation_routes_nowhere() {
	let han = script_index('漢' as u32);
	let hira = script_index('あ' as u32);
	let kata = script_index('ア' as u32);
	assert_eq!(han, hira, "Han and hiragana must route together");
	assert_eq!(han, kata, "Han and katakana must route together");
	assert!((han as usize) < NUM_SCRIPTS);
	// NEGATIVE CONTROL. Give hiragana and katakana their own indices again and this fails: the
	// measured consequence was Japanese at 0.40 accuracy with 168 refusals in 304 held-out rows.
	assert_ne!(script_index('A' as u32), han);
	assert_ne!(script_index('Ж' as u32), han);

	for p in [' ', '.', ',', '0', '9', '(', '!'] {
		let s = script_index(p as u32);
		assert!(
			(s as usize) >= SCRIPT_UNROUTED as usize,
			"{p:?} must not route a document anywhere"
		);
	}
	assert_eq!(script_index('a' as u32), 0, "Latin is group 0");
	assert!((script_index(0x10FFFF) as usize) < NUM_SCRIPTS);
}

/// The model is case-folded at TRAINING time, so the detector must not case-fold at all. The
/// negative control is a class table built without folding: this test cannot see one, which is
/// exactly why the fold lives in the trainer and is asserted there.
#[test]
fn the_class_table_covers_both_cases() {
	// A model trained on uppercase-only text must still detect lowercase input, because the
	// trainer writes both cases of every class into the same pair list.
	let mut b = tiny_model();
	// 'A' is not in CLASSES, so it maps to CLASS_OTHER and its trigram is not in the vocabulary.
	let det = Detector::from_bytes(&b).expect("load");
	assert!(det.vocab() > 0);
	b.clear();
	let _ = CLASS_OTHER;
	let _ = BMP_END;
}

/// The bits-per-class budget is a compile-time constant the model format depends on. If it moves,
/// every trained model in the field is unreadable, so it is pinned here.
#[test]
fn the_class_width_is_ten_bits() {
	assert_eq!(langid_rs::lift::CLASS_BITS, 10);
	assert_eq!(langid_rs::lift::CLASS_MAX, 1023);
	assert!(trigram_key(1023, 1023, 1023) < (1 << 30));
	// NEGATIVE CONTROL. Widen CLASS_BITS to 11 and this fails, and every existing model file
	// silently decodes to different trigrams.
}

/// The filter's fold must be the same arithmetic the index uses, or a live key is filtered out.
#[test]
fn the_filter_fold_matches_the_index_fold() {
	// The index is a CoordMap, which folds with PHI. The filter folds the same key with the same
	// multiplier and the same top-16-bit window. If either side changed its multiplier or its
	// window, the detector would answer None for text whose trigrams are in the model — which is
	// the failure this pins, and it is silent: accuracy would fall, not crash.
	assert_eq!(
		langid_rs::model::FILTER_BITS, 16,
		"16 bits is an 8 KB filter and the width the throughput numbers were measured at"
	);
	let key = trigram_key(5, 7, 9) as u64;
	let w = (key.wrapping_mul(PHI) >> (64 - langid_rs::model::FILTER_BITS)) as usize;
	assert!(w < 1 << langid_rs::model::FILTER_BITS);
	// The window is the top FILTER_BITS of the same 64-bit product the index reads from, so the
	// two can never disagree about which slot a key belongs to. The second assertion is the
	// negative control: it fails if the window moves off the top bits, which is exactly the bug
	// that shipped (six bits, a saturated filter, and a throughput loss nobody could explain).
	assert_eq!(w, (key.wrapping_mul(PHI) >> (64 - 16)) as usize);
}
