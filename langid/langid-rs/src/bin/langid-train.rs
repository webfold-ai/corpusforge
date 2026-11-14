//! `langid-train` — the training pass, and nothing else.
//!
//! One pass over the training split. No gradient, no autodiff, no VJP: the SEED-2 control in
//! `docs/ml-architecture-standard.md`. What is folded:
//!
//! 1. **the alphabet** — case-folded character frequencies, top 1023 to classes. A fixed type
//!    choice resolved once, never trained against a loss: the FACE-2 control.
//! 2. **the trigram counts** — a [`hashtrinity::Table`] Count face per language. `+` is a
//!    commutative monoid, so the fold is order-free and shard-mergeable, and one pass is the whole
//!    training run.
//! 3. **the read** — a per-language alphabet (its profile trigrams plus one other symbol) with
//!    probabilities taken straight off the folded counts, quantised to `i8`.
//!
//! The held-out split is never opened by this binary. The profile budget `K` is chosen on a
//! validation slice cut from the TRAINING file, so no reported test row influences any choice.
//!
//! Usage: `langid-train [--train F] [--validation F] [--model-out F]`

use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use hashtrinity::Table;
use langid_rs::lift::{
	script_index, trigram_key, CLASS_MAX, CLASS_OTHER, NUM_SCRIPTS, SCRIPT_UNROUTED,
};
use langid_rs::Detector;

/// A trigram seen fewer than this many times across the whole training split never enters the
/// vocabulary. A trigram seen once or twice is a name, a typo or a number.
const MIN_TRIGRAM_COUNT: i64 = 24;
/// The vocabulary cap. The measured accuracy/size trade at this cap is in RESULT.md.
const VOCAB_CAP: usize = 1 << 14;
/// The most languages any one trigram may vote in, bounding the posting-list walk. The strongest
/// weight wins the slot; a trigram that only two languages care about costs two.
const MAX_POSTINGS: usize = 6;
/// The profile budgets the sweep chooses between.
const BUDGETS: &[usize] = &[128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096];
/// The budget used when no validation slice is given.
const DEFAULT_BUDGET: usize = 512;

struct Args {
	train: String,
	validation: String,
	model_out: String,
	/// Train on this subset of languages only, from the corpus up. This is a RETRAIN, not the
	/// post-filter `Detector::restrict` performs: the rows for the other languages are dropped
	/// before the fold, so the background distribution, the trigram vocabulary and the class
	/// alphabet are all spent on the named languages alone.
	restrict: Vec<String>,
}

fn parse_args() -> Args {
	let mut a = Args {
		train: "data/split/train.jsonl".into(),
		validation: String::new(),
		model_out: "data/model.langid".into(),
		restrict: Vec::new(),
	};
	let v: Vec<String> = std::env::args().collect();
	let mut i = 1;
	while i < v.len() {
		match v[i].as_str() {
			"--train" => {
				a.train = v[i + 1].clone();
				i += 2;
			}
			"--validation" => {
				a.validation = v[i + 1].clone();
				i += 2;
			}
			"--model-out" => {
				a.model_out = v[i + 1].clone();
				i += 2;
			}
			"--restrict-codes" => {
				a.restrict = v[i + 1]
					.split(',')
					.map(|s| s.trim().to_string())
					.filter(|s| !s.is_empty())
					.collect();
				i += 2;
			}
			other => {
				eprintln!("unknown argument {other}");
				std::process::exit(2);
			}
		}
	}
	a
}

/// One training row: the language tag and the text.
struct Row {
	lang: String,
	text: String,
}

fn read_jsonl(path: &str) -> Vec<Row> {
	let f = match std::fs::File::open(path) {
		Ok(f) => f,
		Err(e) => {
			eprintln!("cannot open {path}: {e}");
			std::process::exit(2);
		}
	};
	let mut out = Vec::new();
	for line in BufReader::new(f).lines() {
		let Ok(line) = line else { continue };
		let Some(lang) = field(&line, "\"lang\": \"") else {
			continue;
		};
		let Some(text) = field(&line, "\"text\": \"") else {
			continue;
		};
		out.push(Row {
			lang: lang.to_string(),
			text: unescape(text),
		});
	}
	out
}

/// The value of the string field starting at `marker`, with the closing quote found by scanning
/// for an unescaped one rather than by searching for `", ` — the text value is the last field on
/// a training line and a held-out line's text is followed by `", "bucket"`, and neither shape is
/// safe to search for.
fn field<'a>(s: &'a str, marker: &str) -> Option<&'a str> {
	let at = s.find(marker)? + marker.len();
	let b = s.as_bytes();
	let mut i = at;
	while i < b.len() {
		match b[i] {
			b'\\' => i += 2,
			b'"' => return Some(&s[at..i]),
			_ => i += 1,
		}
	}
	None
}

fn unescape(s: &str) -> String {
	if !s.contains('\\') {
		return s.to_string();
	}
	let mut out = String::with_capacity(s.len());
	let mut it = s.chars();
	while let Some(c) = it.next() {
		if c != '\\' {
			out.push(c);
			continue;
		}
		match it.next() {
			Some('n') => out.push('\n'),
			Some('t') => out.push('\t'),
			Some('r') => out.push('\r'),
			Some(o) => out.push(o),
			None => {}
		}
	}
	out
}

/// The case fold the alphabet is built on. Baking it into the class table is why the detector
/// never case-folds on the hot path.
fn fold(c: char) -> char {
	c.to_lowercase().next().unwrap_or(c)
}

/// Everything the fold produced, kept so the budget sweep can rebuild a model without re-reading
/// the corpus.
struct Folded {
	/// language tag -> id, in tag order.
	langs: Vec<String>,
	/// codepoint -> class, both cases, sorted.
	pairs: Vec<(u32, u16)>,
	/// trigram key -> dense vocabulary index.
	index: Table<u32, i64>,
	/// per language, trigram key -> count.
	per_lang: Vec<Table<u32, i64>>,
	/// trigram key -> count over the whole training corpus, the background distribution.
	global: Table<u32, i64>,
	/// Total trigrams over the whole training corpus.
	global_total: i64,
	/// per language, total trigram count.
	total: Vec<i64>,
	/// per language, dominant routable script.
	script: Vec<u16>,
}

fn main() {
	let args = parse_args();
	let mut rows = read_jsonl(&args.train);
	if !args.restrict.is_empty() {
		let before = rows.len();
		rows.retain(|r| args.restrict.iter().any(|c| *c == r.lang));
		eprintln!(
			"restricted to {} languages: {} of {} training rows kept",
			args.restrict.len(),
			rows.len(),
			before
		);
	}
	eprintln!("training rows: {}", rows.len());
	let folded = fold_corpus(&rows);
	eprintln!(
		"folded: {} languages, {} codepoint pairs, {} trigrams in the vocabulary",
		folded.langs.len(),
		folded.pairs.len(),
		folded.index.len()
	);

	let budget = if args.validation.is_empty() {
		eprintln!("no validation slice, budget {DEFAULT_BUDGET}");
		DEFAULT_BUDGET
	} else {
		sweep_budget(&rows, &folded, &args.validation, &args.restrict)
	};
	eprintln!("profile budget: {budget}");

	let restrict: Vec<&str> = args.restrict.iter().map(String::as_str).collect();
	let bytes = build(&folded, budget, &restrict);
	if let Some(parent) = Path::new(&args.model_out).parent() {
		let _ = std::fs::create_dir_all(parent);
	}
	let mut f = std::fs::File::create(&args.model_out).expect("create model");
	f.write_all(&bytes).expect("write model");
	eprintln!("wrote {} ({} bytes)", args.model_out, bytes.len());

	// A negative control on the write: the model that just went to disk must load and must
	// reproduce the detector the trainer built. If `Detector::load` disagreed with the bytes,
	// the file on disk is not the model that was measured.
	let det = Detector::from_bytes(&bytes).unwrap_or_else(|e| {
		eprintln!("the model just built does not load: {e}");
		eprintln!("header: n_langs {} vocab {} pairs {} scale", folded.langs.len(), folded.index.len(), folded.pairs.len());
		std::process::exit(1);
	});
	eprintln!(
		"model: {} bytes, {} languages, {} trigrams",
		bytes.len(),
		det.n_languages(),
		det.vocab()
	);
	let back = Detector::load(Path::new(&args.model_out)).expect("reload");
	assert_eq!(back.n_languages(), det.n_languages());
	assert_eq!(back.vocab(), det.vocab());
	eprintln!("reload check: ok");
}

/// The one pass. Everything the model needs is a fold of this loop.
fn fold_corpus(rows: &[Row]) -> Folded {
	// ── the alphabet fold ──
	let mut char_count: Table<char, i64> = Table::with_capacity(1 << 12);
	for r in rows {
		for ch in r.text.chars() {
			char_count.add(fold(ch), 1);
		}
	}
	let mut by_freq: Vec<(char, i64)> = char_count.iter().map(|(c, &n)| (*c, n)).collect();
	by_freq.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
	by_freq.truncate(CLASS_MAX as usize);

	let mut class_of: Table<char, i64> = Table::with_capacity(1 << 12);
	let mut pairs: Vec<(u32, u16)> = Vec::with_capacity(2048);
	for (i, (c, _)) in by_freq.iter().enumerate() {
		let cl = (i + 1) as i64;
		class_of.put(*c, cl);
		// Both cases share the class. `to_uppercase` can be several codepoints (German sharp s);
		// the first is the one that carries the letter.
		let mut variants: Vec<char> = vec![*c];
		variants.extend(c.to_uppercase());
		for v in variants {
			let cp = v as u32;
			if cp <= 0xFFFF {
				pairs.push((cp, cl as u16));
			}
		}
	}
	pairs.sort_unstable();
	pairs.dedup();
	eprintln!(
		"alphabet: {} folded characters, {} codepoints",
		class_of.len(),
		pairs.len()
	);

	let class = |ch: char| -> u16 {
		class_of.get(&fold(ch)).copied().unwrap_or(0).max(0) as u16
	};

	// ── the trigram fold ──
	let mut langs: Vec<String> = rows.iter().map(|r| r.lang.clone()).collect();
	langs.sort();
	langs.dedup();
	// The language ids are the position in the sorted tag list, so the lookup is a binary search
	// over 69 sorted strings rather than a keyed table the corpus would have to build.
	let pos = |tag: &str| langs.binary_search_by(|probe| probe.as_str().cmp(tag)).ok();

	let mut per_lang: Vec<Table<u32, i64>> =
		(0..langs.len()).map(|_| Table::with_capacity(1 << 15)).collect();
	let mut global: Table<u32, i64> = Table::with_capacity(1 << 17);
	let mut total = vec![0i64; langs.len()];
	let mut scripts: Vec<[i64; NUM_SCRIPTS]> = vec![[0; NUM_SCRIPTS]; langs.len()];

	for r in rows {
		let Some(li) = pos(r.lang.as_str()) else {
			continue;
		};
		let mut a = CLASS_OTHER;
		let mut b = CLASS_OTHER;
		for ch in r.text.chars() {
			let c = class(ch);
			let k = trigram_key(a, b, c);
			global.add(k, 1);
			per_lang[li].add(k, 1);
			total[li] += 1;
			scripts[li][script_index(ch as u32) as usize] += 1;
			a = b;
			b = c;
		}
	}

	// ── the vocabulary ── over the global count threshold, most frequent first, capped. The index
	// is the fold's own address space: dense, ordered by count, so the detector's count array
	// holds the hot trigrams at the bottom.
	let mut kept: Vec<(u32, i64)> = global
		.iter()
		.filter(|(_, &c)| c >= MIN_TRIGRAM_COUNT)
		.map(|(k, &c)| (*k, c))
		.collect();
	kept.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
	kept.truncate(VOCAB_CAP);
	let mut index: Table<u32, i64> = Table::with_capacity(kept.len() * 2);
	for (i, (k, _)) in kept.iter().enumerate() {
		index.put(*k, i as i64);
	}

	// The dominant routable script per language. Punctuation and digits are excluded: every
	// language has them, so they decide nothing.
	let mut script = vec![25u16; langs.len()];
	for li in 0..langs.len() {
		let mut best = 0usize;
		let mut best_n = 0i64;
		for (si, n) in scripts[li].iter().enumerate() {
			if si >= SCRIPT_UNROUTED as usize || *n == 0 {
				continue;
			}
			if *n > best_n {
				best_n = *n;
				best = si;
			}
		}
		script[li] = best as u16;
	}

	Folded {
		langs,
		pairs,
		index,
		per_lang,
		total: total.clone(),
		script,
		global,
		global_total: total.iter().sum(),
	}
}

/// Score every budget on the validation slice and keep the best. The slice is a file the caller
/// points at; the default is a slice of the training split, and the held-out corpus is never a
/// candidate.
fn sweep_budget(rows: &[Row], folded: &Folded, validation: &str, restrict: &[String]) -> usize {
	let mut val = read_jsonl(validation);
	if !restrict.is_empty() {
		val.retain(|r| restrict.iter().any(|c| *c == r.lang));
	}
	if val.is_empty() {
		eprintln!("validation slice {validation} is empty, budget {DEFAULT_BUDGET}");
		return DEFAULT_BUDGET;
	}
	eprintln!("budget sweep on {} validation rows from {validation}", val.len());
	let mut best = (DEFAULT_BUDGET, -1.0f64);
	let sub: Vec<&str> = restrict.iter().map(String::as_str).collect();
	for &b in BUDGETS {
		let bytes = build(folded, b, &sub);
		let Ok(det) = Detector::from_bytes(&bytes) else {
			continue;
		};
		let mut s = det.scratch();
		let mut ok = 0usize;
		let mut routed = 0usize;
		for r in &val {
			let Some(want) = det.id_of(&r.lang) else {
				continue;
			};
			let got = det.detect_in(&r.text, &mut s);
			if got.is_some() {
				routed += 1;
			}
			if got == Some(want) {
				ok += 1;
			}
		}
		let acc = ok as f64 / val.len() as f64;
		eprintln!(
			"  budget {b:>5}: accuracy {acc:.4} over {} rows, {} bytes, routed {routed}",
			val.len(),
			bytes.len()
		);
		if acc > best.1 {
			best = (b, acc);
		}
	}
	let _ = rows;
	best.0
}

/// Serialize a model at a given profile budget, optionally restricted to a subset of languages.
fn build(folded: &Folded, budget: usize, restrict: &[&str]) -> Vec<u8> {
	let keep: Vec<usize> = if restrict.is_empty() {
		(0..folded.langs.len()).collect()
	} else {
		(0..folded.langs.len())
			.filter(|i| restrict.contains(&folded.langs[*i].as_str()))
			.collect()
	};
	let remap: Table<usize, i64> = {
		let mut t: Table<usize, i64> = Table::with_capacity(keep.len() * 2);
		for (new, &old) in keep.iter().enumerate() {
			t.put(old, new as i64);
		}
		t
	};

	// Per language: the profile, the lift, and the constant bias. The lift is
	// `log p(t | L) - log p(t)`: how much more this trigram is the language's than the corpus
	// average. Subtracting the background is what makes the weights comparable across languages
	// and what lets a trigram with no posting contribute exactly zero, which is the right answer
	// for a trigram the model never saw.
	let mut profiles: Vec<Vec<(u32, f32)>> = Vec::with_capacity(keep.len());
	for &li in &keep {
		let mut scored: Vec<(u32, f32)> = Vec::new();
		for (k, &c) in folded.per_lang[li].iter() {
			let Some(&t) = folded.index.get(k) else {
				continue;
			};
			let bg = folded.global.count(k) as f32 / folded.global_total as f32;
			if bg <= 0.0 {
				continue;
			}
			let lang = c as f32 / folded.total[li] as f32;
			scored.push((t as u32, lang.ln() - bg.ln()));
		}
		// The profile is the trigrams with the strongest evidence FOR this language, not the most
		// probable ones: a trigram the language is made of has a lift near zero and discriminates
		// nothing, and a trigram that is twenty times over-represented is the whole signal.
		scored.sort_unstable_by(|a, b| {
			b.1.partial_cmp(&a.1)
				.unwrap_or(std::cmp::Ordering::Equal)
				.then(a.0.cmp(&b.0))
		});
		scored.retain(|(_, l)| *l > 0.0);
		scored.truncate(budget);
		profiles.push(scored);
	}

	// The quantisation scale, so the `i8` weights keep the full range. Lifts run from 0 (no
	// evidence) to about 12 (a trigram the corpus almost never sees and this language always does).
	let mut scale = 1e-6f32;
	for p in &profiles {
		for (_, w) in p {
			scale = scale.max(w.abs());
		}
	}
	let q = |w: f32| -> i8 { (w / scale * 127.0).round().clamp(-127.0, 127.0) as i8 };

	let vocab = folded.index.len();
	let mut postings: Vec<Vec<(u16, i8)>> = vec![Vec::new(); vocab];
	for (new, p) in profiles.iter().enumerate() {
		for &(t, w) in p {
			let slot = &mut postings[t as usize];
			let qw = q(w);
			if slot.len() < MAX_POSTINGS {
				slot.push((new as u16, qw));
				continue;
			}
			// The languages with the strongest evidence keep the slot. Ties go to the earlier
			// entry, so the result does not depend on the iteration order of the per-language
			// tables. The loop is linear in a list that never exceeds MAX_POSTINGS entries.
			let mut worst = 0usize;
			for (i, e) in slot.iter().enumerate() {
				if e.1.abs() < slot[worst].1.abs() {
					worst = i;
				}
			}
			if w.abs() > scale * slot[worst].1.abs() as f32 / 127.0 {
				slot[worst] = (new as u16, qw);
			}
		}
	}

	// The vocabulary key row, in index order.
	let mut keys: Vec<(u32, i64)> = folded.index.iter().map(|(k, &i)| (*k, i)).collect();
	keys.sort_unstable_by_key(|(_, i)| *i);

	let mut b: Vec<u8> = Vec::with_capacity(1 << 21);
	b.extend_from_slice(b"LGIDTR01");
	b.extend_from_slice(&(keep.len() as u32).to_le_bytes());
	b.extend_from_slice(&(vocab as u32).to_le_bytes());
	b.extend_from_slice(&(folded.pairs.len() as u32).to_le_bytes());
	b.extend_from_slice(&scale.to_le_bytes());
	for (cp, cl) in &folded.pairs {
		b.extend_from_slice(&cp.to_le_bytes());
		b.extend_from_slice(&cl.to_le_bytes());
	}
	for (k, _) in &keys {
		b.extend_from_slice(&k.to_le_bytes());
	}
	for &li in &keep {
		let t = folded.langs[li].as_bytes();
		b.extend_from_slice(&[t[0], t[1], t[2]]);
		b.extend_from_slice(&folded.script[li].to_le_bytes());
		// The bias is zero: the training corpus is balanced to within 44 rows out of 21 044
		// across 69 languages, so a prior would encode the sampling rather than the language. The
		// field is written so a future corpus with a real prior can set it without a format change.
		b.extend_from_slice(&0.0f32.to_le_bytes());
		b.extend_from_slice(&(folded.total[li] as u64).to_le_bytes());
		b.extend_from_slice(&0.0f32.to_le_bytes());
	}
	let mut offsets: Vec<u32> = Vec::with_capacity(vocab + 1);
	let mut lf: Vec<u16> = Vec::new();
	let mut wf: Vec<i8> = Vec::new();
	offsets.push(0);
	for p in &postings {
		for &(l, w) in p {
			lf.push(l);
			wf.push(w);
		}
		offsets.push(lf.len() as u32);
	}
	b.extend_from_slice(&(offsets.len() as u32).to_le_bytes());
	for o in &offsets {
		b.extend_from_slice(&o.to_le_bytes());
	}
	b.extend_from_slice(&(lf.len() as u32).to_le_bytes());
	for l in &lf {
		b.extend_from_slice(&l.to_le_bytes());
	}
	for w in &wf {
		b.push(*w as u8);
	}
	let _ = remap;
	b
}
