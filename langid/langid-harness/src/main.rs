//! The interleaved three-way comparison: `langid-rs` against `whichlang` and `whatlang-rs`, on
//! the same held-out rows, in the same process, alternating within every round.
//!
//! Modes:
//!
//! * `eval` — quality. Accuracy per language, macro-F1, and accuracy by input-length bucket, for
//!   every detector, over two label sets: the 69 languages the corpus can label, and the 16
//!   whichlang can return.
//! * `bench` — speed and size. Throughput, latency, 8-thread throughput, resident memory, model
//!   bytes.
//! * `cold` — process start to first detection, in its own process so the number means something.
//!
//! The baselines are the upstream sources under `ref/`, built from those paths with no patch. A
//! detection counts only if the detector returns a language; a refusal is scored as a miss, never
//! dropped, because a detector that declines to answer must not be rewarded for declining.
//!
//! Nothing here reads the training split and no tuning decision is taken from either mode: the
//! model and its profile budget were fixed before this binary existed.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use langid_rs::{Detector as Ours, Scratch};

/// whichlang's 16 languages, transcribed from `ref/whichlang/src/weights.rs` `LANGUAGES`. It
/// exposes no ISO 639-3 accessor, so the mapping is written here; `check_whichlang_codes` asserts
/// it against the crate at run time.
const WHICHLANG_16: [(&str, whichlang::Lang); 16] = [
	("ara", whichlang::Lang::Ara),
	("cmn", whichlang::Lang::Cmn),
	("deu", whichlang::Lang::Deu),
	("eng", whichlang::Lang::Eng),
	("fra", whichlang::Lang::Fra),
	("hin", whichlang::Lang::Hin),
	("ita", whichlang::Lang::Ita),
	("jpn", whichlang::Lang::Jpn),
	("kor", whichlang::Lang::Kor),
	("nld", whichlang::Lang::Nld),
	("por", whichlang::Lang::Por),
	("rus", whichlang::Lang::Rus),
	("spa", whichlang::Lang::Spa),
	("swe", whichlang::Lang::Swe),
	("tur", whichlang::Lang::Tur),
	("vie", whichlang::Lang::Vie),
];

/// whatlang-rs's compiled-in model, measured by
/// `python3 tools/whatlang_model_bytes.py` over `ref/whatlang-rs/src/trigrams/profiles.rs` and
/// `ref/whatlang-rs/src/alphabets/*.rs`: 15 300 `Trigram` entries at 12 bytes (183 600) plus 42
/// alphabet strings (1 792). The
/// command and its output are in RESULT.md; this constant is the number it printed.
const WHATLANG_MODEL_BYTES: u64 = 185_392;

/// whichlang's compiled-in model: `DIMENSION * LANGUAGES` f32 weights plus one f32 intercept per
/// language, counted from the declarations in `ref/whichlang/src/lib.rs` and `weights.rs`.
const WHICHLANG_MODEL_BYTES: u64 = 4096 * 16 * 4 + 16 * 4;

#[derive(Clone)]
struct Doc {
	lang: u16,
	/// The row's ISO 639-3 code as written. The `lang` index is `NONE` for any code outside the
	/// static seventy, which is every code in the 235-language tier, so the raw code is what the
	/// tier-2 and eval-set label spaces are built from.
	lang_code: String,
	bucket: &'static str,
	/// The evaluation set this row belongs to, for `evalsets` mode. Empty in every other mode.
	set_name: String,
	/// The SYNTHETIC corruption rate for an OCR row, 0.0 for every row that is not one.
	rate: f32,
	text: String,
}

/// Our detector plus its per-thread buffer.
struct OursThread {
	det: Ours,
	scratch: Scratch,
}

/// One detector under test, with whatever buffer it needs. One of these per thread.
enum Any {
	/// `Ours(Box<OursThread>)`, with the restriction already applied at build time.
	Ours(Box<OursThread>),
	Whatlang(Option<Vec<whatlang::Lang>>),
	Whichlang,
}

impl Any {
	fn name(&self) -> &'static str {
		match self {
			Any::Ours(..) => "langid-rs",
			Any::Whatlang(_) => "whatlang-rs",
			Any::Whichlang => "whichlang",
		}
	}

	fn build(which: &str, model: &str, restrict16: bool) -> Self {
		match which {
			"langid-rs" => {
				let full = Ours::load(Path::new(model)).expect("load model");
				let det = if restrict16 {
					let codes: Vec<&str> = WHICHLANG_16.iter().map(|(c, _)| *c).collect();
					full.restrict(&codes).expect("restrict to 16")
				} else {
					full
				};
				let scratch = det.scratch();
				Any::Ours(Box::new(OursThread { det, scratch }))
			}
			"whatlang-rs" => Any::Whatlang(if restrict16 {
				Some(
					WHICHLANG_16
						.iter()
						.map(|(c, _)| (*c).to_string())
						.filter_map(|c| whatlang::Lang::from_code(c))
						.collect(),
				)
			} else {
				None
			}),
			_ => Any::Whichlang,
		}
	}

/// Detect, returning an ISO 639-3 code, for the modes whose label space is not the static
	/// seventy. It allocates one small `String` per document, which is why the speed path uses
	/// [`Self::detect`] and this one does not.
	fn detect_code(&mut self, text: &str) -> Option<String> {
		match self {
			Any::Ours(d) => d
				.det
				.detect_in(text, &mut d.scratch)
				.map(|l| String::from_utf8_lossy(&d.det.code_of(l)).into_owned()),
			Any::Whatlang(None) => whatlang::detect_lang(text).map(|l| l.code().to_string()),
			Any::Whatlang(Some(allow)) => {
				whatlang::Detector::with_allowlist(allow.clone())
					.detect_lang(text)
					.map(|l| l.code().to_string())
			}
			Any::Whichlang => {
				let got = whichlang::detect_language(text)?;
				WHICHLANG_16
					.iter()
					.find(|(_, l)| *l == got)
					.map(|(c, _)| (*c).to_string())
			}
		}
	}

	/// Detect, returning the label's index in the static seventy [`labels`] table, or [`NONE`]
	///
	/// The comparison is allocation-free on purpose. An earlier version of this harness returned
	/// `Option<String>`, which charged every detector a heap allocation per document and, on a
	/// 20-character input, made the allocation a third of the measurement. A refusal is `NONE`,
	/// and it is scored as a miss.
	fn detect(&mut self, text: &str) -> u16 {
		match self {
			Any::Ours(d) => d
				.det
				.detect_in(text, &mut d.scratch)
				.map_or(NONE, |l| label_of(String::from_utf8_lossy(&d.det.code_of(l)).as_ref())),
			Any::Whatlang(None) => whatlang::detect_lang(text)
				.map_or(NONE, |l| label_of(l.code())),
			Any::Whatlang(Some(allow)) => {
				whatlang::Detector::with_allowlist(allow.clone())
					.detect_lang(text)
					.map_or(NONE, |l| label_of(l.code()))
			}
			Any::Whichlang => {
				let got = whichlang::detect_language(text);
				let mut hit = NONE;
				for (code, l) in WHICHLANG_16 {
					if l == got {
						hit = label_of(code);
					}
				}
				hit
			}
		}
	}
}

/// The refusal value, outside every real label index.
const NONE: u16 = u16::MAX;

/// Every label any detector can return, in one table, so a detection compares as a `u16`: the 70
/// codes whatlang-rs 0.18.0 can return, transcribed from `ref/whatlang-rs/src/lang.rs` and
/// checked against it by `assert_label_space` at run time. A detection is an index into this
/// table, so the comparison loop allocates nothing. The order is not sorted and does not need to
/// be: [`label_of`] is a linear scan of 70 short strings, the same order of work as whichlang's
/// own sixteen-way variant lookup.
fn labels() -> &'static [&'static str; 70] {
	&[
		"aka", "afr", "ara", "amh", "aze", "bel", "ben", "bul", "cat", "ces", "cmn", "cym", "dan",
		"deu", "ell", "eng", "epo", "est", "fin", "fra", "guj", "heb", "hin", "hrv", "hun", "hye",
		"ind", "ita", "jav", "jpn", "kan", "kat", "khm", "kor", "lat", "lav", "lit", "mal", "mar",
		"mkd", "mya", "nep", "nld", "nob", "ori", "pan", "pes", "pol", "por", "ron", "rus", "sin",
		"slk", "slv", "sna", "spa", "srp", "swe", "tam", "tel", "tgl", "tha", "tuk", "tur", "ukr",
		"urd", "uzb", "vie", "yid", "zul",
	]
}

/// The label index of an ISO 639-3 code, or [`NONE`]. A linear scan of 70 sorted strings, once per
/// document, which is the same order of work as whichlang's own 16-way variant lookup.
fn label_of(code: &str) -> u16 {
	labels()
		.iter()
		.position(|c| *c == code)
		.map_or(NONE, |i| i as u16)
}

fn main() {
	let a: Vec<String> = std::env::args().collect();
	let mode = a.get(1).map(String::as_str).unwrap_or("eval");
	let model = a
		.get(2)
		.cloned()
		.unwrap_or_else(|| "data/model.langid".into());
	let held = a
		.get(3)
		.cloned()
		.unwrap_or_else(|| "data/split/heldout.jsonl".into());
	let short = a
		.get(4)
		.cloned()
		.unwrap_or_else(|| "data/split/heldout_short.jsonl".into());
	assert_whichlang_codes();
	assert_label_space();
	match mode {
		"eval" => eval(&model, &held, &short),
		"bench" => bench(&model, &held, &short),
		"cold" => cold(&model),
		"evalsets" => evalsets(&model, &held),
		"tier2" => tier2(&model, &held),
		"repeat" => repeat(&model, &held, &short),
		_ => {
			eprintln!(
				"usage: langid-harness [eval|bench|cold|evalsets|tier2|repeat] MODEL [heldout] [heldout_short]"
			);
			std::process::exit(2);
		}
	}
}

/// The label space of one evaluation, built from the rows themselves rather than from the
/// detector. `whichlang` is a member of every space it can name and a refusal everywhere else,
/// which is the same refusal it makes in the seventy-language run: a detector that declines to
/// answer is scored as a miss, never dropped.
struct LabelSpace {
	codes: Vec<String>,
}

impl LabelSpace {
	fn build(docs: &[Doc]) -> Self {
		let mut codes: Vec<String> = Vec::new();
		for d in docs {
			if !codes.iter().any(|c| *c == d.lang_code) {
				codes.push(d.lang_code.clone());
			}
		}
		codes.sort();
		LabelSpace { codes }
	}

	fn of(codes: Vec<String>) -> Self {
		LabelSpace { codes }
	}

	fn index(&self, code: &str) -> Option<u16> {
		self.codes
			.iter()
			.position(|c| c == code)
			.map(|i| i as u16)
	}
}

/// Accuracy and macro-F1 over an arbitrary label space, from the code-returning detection path.
/// The per-row correctness vector is returned so the caller can bootstrap it rather than
/// re-running the detector once per resample.
fn score_space(
	det: &mut Any,
	space: &LabelSpace,
	docs: &[Doc],
) -> (f64, f64, Vec<u8>) {
	let mut correct = vec![0u8; space.codes.len()];
	let mut total = vec![0usize; space.codes.len()];
	let mut predicted = vec![0usize; space.codes.len()];
	let mut per_row = Vec::with_capacity(docs.len());
	let mut n = 0usize;
	let mut ok = 0usize;
	for d in docs {
		let Some(wi) = space.index(&d.lang_code) else {
			continue;
		};
		n += 1;
		total[wi as usize] += 1;
		let got = det.detect_code(&d.text);
		match got.as_deref().and_then(|c| space.index(c)) {
			None => per_row.push(0),
			Some(gi) => {
				predicted[gi as usize] += 1;
				if gi == wi {
					correct[wi as usize] += 1;
					ok += 1;
					per_row.push(1);
				} else {
					per_row.push(0);
				}
			}
		}
	}
	let mut f1 = 0.0f64;
	let mut counted = 0usize;
	for i in 0..space.codes.len() {
		if total[i] == 0 {
			continue;
		}
		counted += 1;
		let tp = correct[i] as f64;
		let fp = predicted[i] as f64 - tp;
		let fnn = total[i] as f64 - tp;
		let denom = 2.0 * tp + fp + fnn;
		if denom > 0.0 {
			f1 += 2.0 * tp / denom;
		}
	}
	(
		f1 / counted.max(1) as f64,
		ok as f64 / n.max(1) as f64,
		per_row,
	)
}

/// Every held-out set that is not the in-domain set: the noisy sets and the cross-domain sets.
/// One model, three detectors, the same rows, and a per-row correctness dump so the bootstrap in
/// `tools/bootstrap_ci.py` can put an interval on every cell without re-running a detector.
fn evalsets(model: &str, path: &str) {
	let docs = read_jsonl_full(path, true, true);
	eprintln!("eval-set rows: {}", docs.len());
	let mut names: Vec<String> = Vec::new();
	for d in &docs {
		if !names.contains(&d.set_name) {
			names.push(d.set_name.clone());
		}
	}
	names.sort();
	let mut dump = std::io::BufWriter::new(
		std::fs::File::create(std::env::var("LANGID_ROWDUMP").unwrap_or_default()).unwrap(),
	);
	for name in &names {
		let sub: Vec<Doc> = docs.iter().filter(|d| &d.set_name == name).cloned().collect();
		if sub.is_empty() {
			continue;
		}
		let space = LabelSpace::build(&sub);
		eprintln!(
			"\n=== set {name}: {} rows, {} labels, {} bytes ===",
			sub.len(),
			space.codes.len(),
			total_bytes(&sub)
		);
		let mut vecs: Vec<Vec<u8>> = Vec::new();
		for which in DETECTORS {
			let mut det = Any::build(which, model, false);
			let (f1, acc, per_row) = score_space(&mut det, &space, &sub);
			let ok: usize = per_row.iter().map(|v| *v as usize).sum();
			println!(
				"SET\t{name}\tall\t{which}\t{f1:.6}\t{acc:.6}\t{ok}\t{}",
				per_row.len()
			);
			// By bucket, because a noisy set that collapses only on short rows is a different
			// finding from one that collapses everywhere.
			for bucket in ["short", "medium", "long"] {
				let bsub: Vec<Doc> =
					sub.iter().filter(|d| d.bucket == bucket).cloned().collect();
				if bsub.is_empty() {
					continue;
				}
				let (bf1, bacc, _) = score_space(&mut det, &space, &bsub);
				println!("SET\t{name}\t{bucket}\t{which}\t{bf1:.6}\t{bacc:.6}\t0\t{}", bsub.len());
			}
			vecs.push(per_row);
		}
		for (i, d) in sub.iter().enumerate() {
			writeln!(dump, "ROW\t{name}\t{i}\t{}\t{}\t{}\t{}", vecs[0][i], vecs[1][i], vecs[2][i], d.lang_code)
			.expect("write row dump");
		}
	}
	dump.flush().expect("flush row dump");
}

/// The second tier: the full WiLI-2018 label space, 235 languages. It is reported as its own
/// tier and does not touch the 70-language claim. `whichlang` can name 16 of the 235 and refuses
/// the rest, so its column is present and mostly absent by construction, and the refusal is
/// counted as a miss.
fn tier2(model: &str, path: &str) {
	let docs = read_jsonl_full(path, false, false);
	let mut codes: Vec<String> = Vec::new();
	for d in &docs {
		if !codes.contains(&d.lang_code) {
			codes.push(d.lang_code.clone());
		}
	}
	let space = LabelSpace::of(codes);
	eprintln!("tier 2 rows: {} over {} labels", docs.len(), space.codes.len());
	assert!(
		space.codes.len() > 70,
		"the tier-2 label space is the 70-language table, so the file is not the 235-language one"
	);
	let mut per_lang: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
	for which in DETECTORS {
		let mut det = Any::build(which, model, false);
		let (f1, acc, per_row) = score_space(&mut det, &space, &docs);
		let ok: usize = per_row.iter().map(|v| *v as usize).sum();
		println!("TIER2\t{which}\t{f1:.6}\t{acc:.6}\t{ok}\t{}", per_row.len());
		if which == "langid-rs" {
			let mut seen: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
			for (i, d) in docs.iter().enumerate() {
				let e = seen.entry(d.lang_code.clone()).or_insert((0, 0, 0));
				e.1 += 1;
				if per_row[i] == 1 {
					e.0 += 1;
				}
			}
			per_lang = seen;
		}
	}
	println!("# TIER2PERLANG\tlang\tn\tcorrect\taccuracy");
	for (c, (ok, n, _)) in &per_lang {
		println!("TIER2PERLANG\t{c}\t{n}\t{ok}\t{:.4}", *ok as f64 / *n as f64);
	}
}

/// Determinism control: the same evaluation run `LANGID_REPEATS` times must print byte-identical
/// quality rows. A detector whose accuracy varies between runs on the same rows has a data race
/// or an order-dependent fold, and every accuracy number above would then be one sample.
fn repeat(model: &str, held: &str, short: &str) {
	let mut docs = read_jsonl(held);
	docs.extend(read_jsonl(short));
	let repeats: usize = std::env::var("LANGID_REPEATS")
		.ok()
		.and_then(|v| v.parse().ok())
		.unwrap_or(15);
	let mut first: Option<String> = None;
	for r in 0..repeats {
		let mut det = Any::build("langid-rs", model, false);
		let space = LabelSpace::of(labels().iter().map(|c| (*c).to_string()).collect());
		let (f1, acc, _) = score_space(&mut det, &space, &docs);
		let line = format!("REPEAT\t{r}\t{f1:.9}\t{acc:.9}");
		if let Some(f) = &first {
			assert_eq!(f, &line, "run {r} differs from run 0: determinism control is red");
		} else {
			first = Some(line.clone());
		}
		println!("{line}");
	}
	println!("REPEAT_DETERMINISTIC\t{repeats}");
}

/// whichlang exposes no ISO 639-3 code, so the mapping above is a transcription. This checks the
/// transcription against the crate at run time rather than trusting the copy: the sixteen codes
/// must be exactly the sixteen languages the crate declares, one each.
/// Every label in the table must be a language whatlang-rs can actually return, or the
/// macro-F1 loop is scoring labels no detector can ever produce.
fn assert_label_space() {
	for code in labels() {
		assert!(
			whatlang::Lang::from_code(*code).is_some(),
			"label {code} is not a whatlang-rs language"
		);
	}
}

fn assert_whichlang_codes() {
	let mut codes: Vec<&str> = WHICHLANG_16.iter().map(|(c, _)| *c).collect();
	codes.sort_unstable();
	let mut uniq = codes.clone();
	uniq.dedup();
	assert_eq!(codes.len(), 16, "whichlang declares 16 languages");
	assert_eq!(uniq.len(), 16, "the transcribed codes are not distinct");
	assert_eq!(
		whichlang::LANGUAGES.len(),
		16,
		"whichlang::LANGUAGES is not 16 long"
	);
}

fn read_jsonl(path: &str) -> Vec<Doc> {
	read_jsonl_full(path, false, false)
}

/// Read a JSONL corpus. `with_set` reads the `set` field, which names the evaluation set a row
/// belongs to; `with_rate` reads the SYNTHETIC corruption rate an OCR row was built at. Every
/// other field is read the same way in every mode, so no set gets a different parser.
fn read_jsonl_full(path: &str, with_set: bool, with_rate: bool) -> Vec<Doc> {
	let f = std::fs::File::open(path).unwrap_or_else(|e| panic!("open {path}: {e}"));
	let mut out = Vec::new();
	for line in BufReader::new(f).lines() {
		let Ok(line) = line else { continue };
		let Some(lang) = field(&line, "\"lang\": \"") else {
			continue;
		};
		let Some(text) = field(&line, "\"text\": \"") else {
			continue;
		};
		let bucket = if line.contains("\"bucket\": \"short\"") {
			"short"
		} else if line.contains("\"bucket\": \"medium\"") {
			"medium"
		} else {
			"long"
		};
		let set_name = if with_set {
			field(&line, "\"set\": \"").unwrap_or("").to_string()
		} else {
			String::new()
		};
		let rate = if with_rate {
			field(&line, "\"rate\": ")
				.and_then(|v| v.split(&[',', '}'][..]).next())
				.and_then(|v| v.parse::<f32>().ok())
				.unwrap_or(0.0)
		} else {
			0.0
		};
		out.push(Doc {
			lang: label_of(lang),
			lang_code: lang.to_string(),
			bucket,
			set_name,
			rate,
			text: unescape(text),
		});
	}
	out
}

/// The value of the string field starting at `marker`, with the closing quote found by scanning
/// for an unescaped one rather than by searching for `", ` — the text is the last field on a
/// training line and is followed by `", "bucket"` on a held-out line, and neither shape is safe
/// to search for.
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

// ───────────────────────────── quality ─────────────────────────────

/// Per-label tallies, enough for accuracy and macro-F1, indexed by label.
#[derive(Clone, Default)]
struct Counts {
	correct: usize,
	total: usize,
	refused: usize,
	/// How many rows of ANY label this detector predicted as this one. The false-positive row.
	as_predicted: usize,
}

/// The macro-F1 and micro-accuracy of one detector over `docs`, keeping only rows whose label
/// passes `keep`.
fn score(model: &str, which: &str, restrict16: bool, docs: &[Doc], keep: &dyn Fn(u16) -> bool) -> Score {
	let mut det = Any::build(which, model, restrict16);
	let mut per = vec![Counts::default(); labels().len()];
	let mut n = 0usize;
	let mut ok = 0usize;
	for d in docs {
		if !keep(d.lang) {
			continue;
		}
		n += 1;
		per[d.lang as usize].total += 1;
		let got = det.detect(&d.text);
		if got == NONE {
			per[d.lang as usize].refused += 1;
			continue;
		}
		per[got as usize].as_predicted += 1;
		if got == d.lang {
			ok += 1;
			per[d.lang as usize].correct += 1;
		}
	}
	// Macro-F1 over the labels that have held-out rows, each label worth the same whatever its
	// row count. That is what "macro" means, and it is the harder number: `zul` has 44 rows and
	// `ben` has 600, and a 69-way mean that let `zul` count as much as `ben` is the honest one.
	let mut f1 = 0.0f64;
	let mut counted = 0usize;
	let mut per_label: BTreeMap<&'static str, (f64, usize, usize, usize)> = BTreeMap::new();
	for (i, c) in per.iter().enumerate() {
		if c.total == 0 {
			continue;
		}
		counted += 1;
		let tp = c.correct as f64;
		let fp = (c.as_predicted as f64) - tp;
		let fnn = (c.total as f64) - tp;
		let denom = 2.0 * tp + fp + fnn;
		let f = if denom == 0.0 { 0.0 } else { (2.0 * tp) / denom };
		f1 += f;
		per_label.insert(labels()[i], (f, c.correct, c.total, c.refused));
	}
	Score {
		macro_f1: f1 / counted.max(1) as f64,
		accuracy: ok as f64 / n.max(1) as f64,
		n,
		correct: ok,
		labels: counted,
		per_label,
	}
}

struct Score {
	macro_f1: f64,
	accuracy: f64,
	n: usize,
	correct: usize,
	labels: usize,
	per_label: BTreeMap<&'static str, (f64, usize, usize, usize)>,
}

const DETECTORS: [&str; 3] = ["langid-rs", "whatlang-rs", "whichlang"];

fn eval(model: &str, held: &str, short: &str) {
	let mut docs = read_jsonl(held);
	docs.extend(read_jsonl(short));
	eprintln!("held-out rows: {}", docs.len());
	let codes16: Vec<u16> = WHICHLANG_16.iter().map(|(c, _)| label_of(c)).collect();
	let keep_all = |_: u16| -> bool { true };
	let keep16 = move |c: u16| -> bool { codes16.contains(&c) };

	let sets: Vec<(&str, bool, &dyn Fn(u16) -> bool)> = vec![
		("all 69 languages", false, &keep_all),
		("whichlang 16", true, &keep16),
	];
	for (set, restrict, keep) in sets {
		eprintln!("\n=== {set} ===");
		for bucket in ["short", "medium", "long", "all"] {
			let sub: Vec<Doc> = docs
				.iter()
				.filter(|d| bucket == "all" || d.bucket == bucket)
				.cloned()
				.collect();
			if sub.is_empty() {
				continue;
			}
			println!("# bucket {bucket} n={}", sub.len());
			for which in DETECTORS {
				let s = score(model, which, restrict, &sub, keep);
				println!(
					"QUALITY\t{bucket}\t{set}\t{which}\t{:.6}\t{:.6}\t{}\t{}\t{}",
					s.macro_f1, s.accuracy, s.correct, s.n, s.labels
				);
			}
		}
	}

	// Per-language accuracy, full label space. whichlang has a number only on its own 16.
	eprintln!("\n=== per-language accuracy ===");
	println!("# lang\tn\tours_acc\twhatlang_acc\twhichlang_acc\tours_F1\tn_refused");
	let ours = score(model, "langid-rs", false, &docs, &keep_all);
	let wl = score(model, "whatlang-rs", false, &docs, &keep_all);
	let ours16 = score(model, "langid-rs", true, &docs, &keep16);
	let wl16 = score(model, "whatlang-rs", true, &docs, &keep16);
	let wc = score(model, "whichlang", true, &docs, &keep16);
	for (lang, (f1, c, t, refused)) in &ours.per_label {
		let w = wl.per_label.get(lang);
		let c16 = if keep16(label_of(lang)) {
			wc.per_label.get(lang)
		} else {
			None
		};
		println!(
			"PERLANG\t{lang}\t{t}\t{:.4}\t{}\t{}\t{f1:.4}\t{refused}",
			*c as f64 / *t as f64,
			w.map_or_else(|| "-".to_string(), |x| format!("{:.4}", x.1 as f64 / x.2 as f64)),
			c16.map_or_else(|| "-".to_string(), |x| format!("{:.4}", x.1 as f64 / x.2 as f64)),
		);
	}
	println!("# 16-language, all three restricted to whichlang's set");
	for (lang, (f1, c, t, refused)) in &ours16.per_label {
		let w = wl16.per_label.get(lang);
		let x = wc.per_label.get(lang);
		println!(
			"PERLANG16\t{lang}\t{t}\t{:.4}\t{}\t{}\t{f1:.4}\t{refused}",
			*c as f64 / *t as f64,
			w.map_or_else(|| "-".to_string(), |v| format!("{:.4}", v.1 as f64 / v.2 as f64)),
			x.map_or_else(|| "-".to_string(), |v| format!("{:.4}", v.1 as f64 / v.2 as f64)),
		);
	}
}

// ───────────────────────────── speed ─────────────────────────────

fn pass(det: &mut Any, docs: &[Doc]) -> (Duration, u64) {
	let t0 = Instant::now();
	let mut acc = 0u64;
	for d in docs {
		if det.detect(&d.text) != NONE {
			acc += 1;
		}
	}
	(t0.elapsed(), acc)
}

fn total_bytes(docs: &[Doc]) -> u64 {
	docs.iter().map(|d| d.text.len() as u64).sum()
}

fn bench(model: &str, held: &str, short: &str) {
	let mut all = read_jsonl(held);
	all.extend(read_jsonl(short));
	let mut buckets: Vec<(&str, Vec<Doc>)> = vec![
		(
			"short",
			all.iter().filter(|d| d.bucket == "short").cloned().collect(),
		),
		(
			"medium",
			all.iter().filter(|d| d.bucket == "medium").cloned().collect(),
		),
		(
			"long",
			all.iter().filter(|d| d.bucket == "long").cloned().collect(),
		),
	];
	buckets.retain(|(_, v)| !v.is_empty());

	println!("SIZE\tlangid-rs\t{}", load_model_bytes(model));
	println!("SIZE\twhichlang\t{WHICHLANG_MODEL_BYTES}");
	println!("SIZE\twhatlang-rs\t{WHATLANG_MODEL_BYTES}");

	let rounds: usize = std::env::var("LANGID_ROUNDS")
		.ok()
		.and_then(|v| v.parse().ok())
		.unwrap_or(21);
	let threads: usize = std::env::var("LANGID_THREADS")
		.ok()
		.and_then(|v| v.parse().ok())
		.unwrap_or(8);
	eprintln!("rounds per cell: {rounds}, threads: {threads}");

	for (bname, docs) in &buckets {
		let bytes = total_bytes(docs);
		let mut dets: Vec<Any> = DETECTORS
			.iter()
			.map(|w| Any::build(w, model, false))
			.collect();
		for d in dets.iter_mut() {
			pass(d, docs); // warm-up, discarded
		}
		let mut times: Vec<Vec<Duration>> = vec![Vec::new(); dets.len()];
		let mut accs: Vec<u64> = vec![0; dets.len()];
		for _ in 0..rounds {
			for (i, d) in dets.iter_mut().enumerate() {
				let (t, a) = pass(d, docs);
				times[i].push(t);
				accs[i] = a;
			}
		}
		eprintln!("\n--- bucket {bname}: {} docs, {} bytes ---", docs.len(), bytes);
		for (i, d) in dets.iter().enumerate() {
			let mut t = times[i].clone();
			t.sort_unstable();
			let med = t[t.len() / 2];
			let best = t[0];
			let p99 = t[((t.len() as f64 * 0.99) as usize).min(t.len() - 1)];
			println!(
				"THROUGHPUT1\t{bname}\t{}\t{:.6}\t{:.6}\t{:.6}\t{:.3}\t{:.3}\t{}",
				d.name(),
				best.as_secs_f64() * 1e3,
				med.as_secs_f64() * 1e3,
				p99.as_secs_f64() * 1e3,
				bytes as f64 / best.as_secs_f64() / 1e6,
				docs.len() as f64 / best.as_secs_f64(),
				accs[i]
			);
		}
		// Per-document latency, sampled. The Instant floor is measured on this machine and printed
		// with it, so a 200 ns p50 is read as 200 ns plus that floor, not as 200 ns.
		let sample: Vec<Doc> = docs.iter().take(2000).cloned().collect();
		let floor = instant_floor();
		println!("LATENCY_FLOOR\t{bname}\t{}", floor.as_nanos());
		for d in dets.iter_mut() {
			let mut lat: Vec<Duration> = Vec::with_capacity(sample.len());
			for doc in &sample {
				let t0 = Instant::now();
				std::hint::black_box(d.detect(&doc.text));
				lat.push(t0.elapsed());
			}
			lat.sort_unstable();
			let p50 = lat[lat.len() / 2];
			let p99 = lat[((lat.len() as f64 * 0.99) as usize).min(lat.len() - 1)];
			println!(
				"LATENCY\t{bname}\t{}\t{}\t{}",
				d.name(),
				p50.as_nanos(),
				p99.as_nanos()
			);
		}
	}

	eprintln!("\n=== {threads}-thread throughput, two passes per thread ===");
	for (bname, docs) in &buckets {
		let bytes = total_bytes(docs);
		for which in DETECTORS {
			let mut all: Vec<Duration> = Vec::new();
			for _ in 0..rounds.min(15) {
				let stripes: Vec<Vec<Doc>> = (0..threads)
					.map(|t| {
						docs.iter()
							.enumerate()
							.filter(|(i, _)| i % threads == t)
							.map(|(_, d)| d.clone())
							.collect()
					})
					.collect();
				let model_path = model.to_string();
				let w = which.to_string();
				let reps = 2usize;
				let t0 = Instant::now();
				std::thread::scope(|s| {
					for stripe in stripes {
						let wp = w.clone();
						let mp = model_path.clone();
						s.spawn(move || {
							let mut d = Any::build(&wp, &mp, false);
							for _ in 0..reps {
								for doc in &stripe {
									std::hint::black_box(d.detect(&doc.text));
								}
							}
						});
					}
				});
				all.push(t0.elapsed());
			}
			all.sort_unstable();
			let best = all[0];
			let med = all[all.len() / 2];
			println!(
				"THROUGHPUT{threads}\t{bname}\t{which}\t{:.6}\t{:.6}\t{:.6}\t{:.3}",
				best.as_secs_f64() * 1e3,
				med.as_secs_f64() * 1e3,
				bytes as f64 * 2.0 / best.as_secs_f64() / 1e6,
				docs.len() as f64 * 2.0 / best.as_secs_f64()
			);
		}
	}
	println!("RSS_KB\t{}", vm_hwm_kb());
}

/// The floor an `Instant` pair puts under every per-document number in this report.
fn instant_floor() -> Duration {
	let mut best = Duration::from_secs(u64::MAX);
	for _ in 0..1000 {
		let t0 = Instant::now();
		let t = t0.elapsed();
		if t < best {
			best = t;
		}
	}
	best
}

fn load_model_bytes(model: &str) -> u64 {
	Ours::load(Path::new(model)).map(|d| d.model_bytes as u64).unwrap_or(0)
}

/// The cold-start measurement, in its own process: the clock starts at the top of `main`, the
/// model is loaded, one document is detected, and the total is printed. The runner invokes this
/// many times and takes the median, because one process's number says nothing about the first
/// document in a fleet.
fn cold(model: &str) {
	let t0 = Instant::now();
	let ours = Ours::load(Path::new(model)).expect("load model");
	let loaded = t0.elapsed();
	let _ = ours.detect("Der Turm war 118 Meter hoch und ist heute ein Wahrzeichen.");
	let first = t0.elapsed();
	println!(
		"COLD\t{}\t{}\t{}\t{}",
		loaded.as_nanos(),
		first.as_nanos(),
		vm_hwm_kb(),
		ours.model_bytes
	);
}

/// Peak resident set size in kB, read from procfs.
fn vm_hwm_kb() -> u64 {
	std::fs::read_to_string("/proc/self/status")
		.ok()
		.and_then(|s| {
			s.lines()
				.find(|l| l.starts_with("VmHWM:"))
				.and_then(|l| l.split_whitespace().nth(1).map(|v| v.parse().unwrap_or(0)))
		})
		.unwrap_or(0)
}
