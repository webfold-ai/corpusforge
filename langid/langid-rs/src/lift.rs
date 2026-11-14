//! The character trigram lift: codepoint to class, three classes to a key, the key to a dense
//! index. Everything here is a fixed type choice, not a trained layer, which is the FACE-2 control
//! in `docs/ml-architecture-standard.md`; nothing in this module learns anything.
//!
//! The case fold is baked into the class table at training time, so detection never calls
//! `to_lowercase` on the hot path, and the Han block collapses to a single class, which is what
//! keeps 1024 classes enough for seventy languages.

/// Bits per class in a trigram key. 10 bits is 1023 trained classes plus the class-zero "other".
pub const CLASS_BITS: u32 = 10;
/// The largest representable class id.
pub const CLASS_MAX: u16 = (1 << CLASS_BITS) - 1;

/// The class every codepoint outside the trained alphabet maps to. It is a real class: a trigram of
/// three unknowns carries the "this text uses characters we were not trained on" signal, which is
/// exactly the signal that separates a language we have never seen from one we have.
pub const CLASS_OTHER: u16 = 0;

/// The codepoint block the class table covers. Anything at or above this is [`CLASS_OTHER`]; all
/// 70 languages' training text is inside the BMP, and the non-BMP exception is recorded in
/// RESULT.md rather than papered over with a wider table.
pub const BMP_END: u32 = 0x1_0000;

/// A three-character window folded into one `u32` key: `a << 20 | b << 10 | c`.
///
/// The key is 30 bits, so the apeiron table routes it by `key * PHI` and takes the top `bits` as the
/// home slot. The address is not the key, so the table is a `CoordMap` with a fold; the profile is
/// built from the same arithmetic the detector probes with, so a key that is in the model is found
/// by the same fold that put it there.
#[inline(always)]
pub const fn trigram_key(a: u16, b: u16, c: u16) -> u32 {
	((a as u32) << (2 * CLASS_BITS)) | ((b as u32) << CLASS_BITS) | (c as u32)
}

/// The class of one `char`, in one load. Out-of-BMP and unmapped both read [`CLASS_OTHER`].
#[inline(always)]
pub fn class_of(classes: &[u16; BMP_END as usize], ch: char) -> u16 {
	let cp = ch as u32;
	if cp >= BMP_END {
		return CLASS_OTHER;
	}
	classes[cp as usize]
}

/// The writing system a codepoint belongs to, as an index into a per-script candidate list.
///
/// The routing is a hard cut, not a soft feature: whichlang and whatlang-rs both do it, so a
/// detector that does not is not comparable to them. The indices come from a fixed table, not from
/// a sort of the training data, so they are the same on every run.
pub fn script_index(cp: u32) -> u16 {
	match cp {
		0x0041..=0x005A | 0x0061..=0x007A | 0x00AA | 0x00BA | 0x00C0..=0x00FF | 0x0100..=0x024F
		| 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF => 0, // Latin
		0x0370..=0x03FF | 0x1F00..=0x1FFF => 1,                       // Greek
		0x0400..=0x052F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => 2,       // Cyrillic
		0x0530..=0x058F | 0xFB13..=0xFB17 => 3,                       // Armenian
		0x0590..=0x05FF | 0xFB1D..=0xFB4F => 4,                       // Hebrew
		0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF
		| 0xFE70..=0xFEFF => 5,                                         // Arabic
		0x0900..=0x097F | 0xA8E0..=0xA8FF => 6,                       // Devanagari
		0x0980..=0x09FF => 7,                                          // Bengali
		0x0A00..=0x0A7F => 8,                                          // Gurmukhi
		0x0A80..=0x0AFF => 9,                                          // Gujarati
		0x0B00..=0x0B7F => 10,                                         // Oriya
		0x0B80..=0x0BFF => 11,                                         // Tamil
		0x0C00..=0x0C7F => 12,                                         // Telugu
		0x0C80..=0x0CFF => 13,                                         // Kannada
		0x0D00..=0x0D7F => 14,                                         // Malayalam
		0x0D80..=0x0DFF => 15,                                         // Sinhala
		0x0E00..=0x0E7F => 16,                                         // Thai
		0x0E80..=0x0EFF => 17,                                         // Lao
		0x0F00..=0x0FFF => 18,                                         // Tibetan
		0x1000..=0x109F => 19,                                         // Myanmar
		0x1780..=0x17FF => 20,                                         // Khmer
		0x10A0..=0x10FF | 0x2D00..=0x2D2F | 0x1E900..=0x1E95F => 21,   // Georgian
		0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7AF => 22, // Hangul
		0x3040..=0x309F | 0x30A0..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => 23, // CJK, one group
		0x2000..=0x206F | 0x3000..=0x303F | 0xFE10..=0xFE1F | 0xFF01..=0xFF20 => 24, // Common punctuation
		_ => 25,                                                        // digits, symbols, everything else
	}
}

/// The number of distinct script indices [`script_index`] can return.
pub const NUM_SCRIPTS: usize = 26;

/// The script index for punctuation, digits and symbols. Every language writes them, so this one
/// never routes a document anywhere.
///
/// Han, Hiragana and Katakana are ONE routing group, not three. Japanese and Mandarin are
/// separated by the trigram lift over the kana, exactly as whatlang-rs separates them by its kana
/// ratio; routing them apart instead makes every Japanese document that happens to be mostly kanji
/// route to the Mandarin group, and the model then refuses it. That is a measured failure, not a
/// hypothetical: routing them apart gave Japanese 0.40 accuracy with 168 refusals in 304 rows.
pub const SCRIPT_UNROUTED: u16 = 24;
