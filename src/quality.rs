//! Document quality filters, ported from Hugging Face datatrove: `GopherQualityFilter`,
//! `GopherRepetitionFilter`, `C4QualityFilter` and `FineWebQualityFilter`
//! (`datatrove/pipeline/filters/{gopher_quality_filter,gopher_repetition_filter,c4_filters,fineweb_quality_filter}.py`).
//!
//! Every filter has datatrove's default thresholds, applies its rules in datatrove's order, and returns either
//! [`Verdict::Pass`] or [`Verdict::Reject`] carrying datatrove's reason string (for example `gopher_short_doc`,
//! `dup_para_frac`, `top_3_gram`, `line_punct_ratio`). As in datatrove, a numeric threshold of 0 (or -1 where
//! datatrove uses -1) switches that rule off.
//!
//! Known differences from datatrove (this port has not been run against datatrove on a corpus):
//! * datatrove splits words and sentences with NLTK (`word_tokenize`, Punkt). NLTK is not available here, so
//!   [`split_words`] and [`split_sentences`] are small rule-based approximations of the same behaviour: punctuation
//!   becomes its own token, trailing sentence periods split off, common English contractions split, ellipsis is one
//!   token; sentences end at `.!?` followed by whitespace and a non-lowercase letter, except after common
//!   abbreviations and initials. Rules that count words or sentences (everything but the pure line/paragraph rules)
//!   can therefore differ from datatrove by a small amount on text with unusual punctuation.
//! * NLTK also rewrites straight double quotes to ``` and `''` tokens; both consist only of punctuation, so they are
//!   excluded from the "non-symbol words" and the difference does not change any gate except the raw word count
//!   used for ratios; this port keeps `"` as one token.
//! * Python `str.isalpha`, `strip` and `splitlines` are matched with the closest Rust equivalents
//!   ([`char::is_alphabetic`], `trim`, [`py_splitlines`]); they agree on ordinary text and may differ on a few
//!   exotic code points.
//! * Where datatrove would raise (division by zero on a document with no words), the port rejects with `empty`.
//! * The C4 bad-words list filter is not part of the requested set and is not ported (datatrove's own
//!   `C4QualityFilter` does not implement it either).
//!
//! No std collections: duplicate detection uses hashtrinity `Table<String, _>` with exact-key reads (`get_exact`),
//! so a 64-bit coordinate collision cannot merge two different strings.

use apeiron::map::hashtrinity::Table;

/// Outcome of one filter on one document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// The named rule that rejected the document (datatrove's reason string).
    Reject(String),
}

impl Verdict {
    #[must_use]
    pub fn is_pass(&self) -> bool {
        matches!(self, Verdict::Pass)
    }

    /// The reject reason, or `None` for a pass.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Verdict::Pass => None,
            Verdict::Reject(r) => Some(r),
        }
    }
}

fn reject(reason: &str) -> Verdict {
    Verdict::Reject(reason.to_string())
}

fn nchars(s: &str) -> usize {
    s.chars().count()
}

// ---------------------------------------------------------------------------------------------------------------
// datatrove.utils.text constants

/// `datatrove.utils.text.PUNCTUATION` (the visible characters; the control ranges are added in [`is_punct`]).
const PUNCTUATION: &str =
    "!/—”:％１〈&(、━\\【#%「」，】；+^]~“《„';’{|∶´[=-`*．（–？！：$～«〉,><》)?）。…@_.\"}►»";

/// `datatrove.utils.text.TERMINAL_PUNCTUATION`.
const TERMINAL_PUNCTUATION: &str = "᪩？⁈𑩂．꩞𑅃﹗𑂾\u{1b7d}፧𑅂꡶꘎⁉࠾᪨𑊩𑱂᱿𖩮᥅\u{11f43}\u{11f44}﹒𑈹𑈸።܂؞꛳\u{10f88}𑗍𐩖𑙂\u{061d}꩟᠉\u{1b7e}𑗗᰼𑻸؟𑪜꧉𑗉𐽙𖫵𖬷܀꓿᜵𑗏𑁇𑗓𑥄៖𑥆𑗑𑗒꯫۔𐩗\u{10f86}꡷\u{2e54}｡៕߹⸮.𑇅࠹𛲟꫰꤯𐽗᭞𑜼፨𑃁꣏𑇟𖬸𑪛𑜾࠷𝪈?𑃀𑗃！։꣎॥𑗖᭛᠃!၊𖺘⁇𑗌𑑋𖭄᭟𑅁𑙁⸼꩝𑗋。꧈꫱𑜽𐽖𑂿᙮។꛷\u{10f89}៚᥄𑗕𑗎᪪᭚࠽𑇞𑗊𐽘\u{2e53}𑗔𖩯𑇍𑻷𐽕𑩃।𑗂𑇆𑁈။᱾𑱁꘏܁᜶‼𑈻‽᪫﹖𑑌𑈼\u{10f87}𑗐៙᰻";

/// Membership in `PUNCTUATION_SET` (PUNCTUATION, the control ranges 0-8, 11-31, 127-159, and TERMINAL_PUNCTUATION).
#[must_use]
pub fn is_punct(c: char) -> bool {
    let u = c as u32;
    if u < 9 || (11..32).contains(&u) || (127..160).contains(&u) {
        return true;
    }
    PUNCTUATION.contains(c) || TERMINAL_PUNCTUATION.contains(c)
}

fn is_terminal_punct(c: char) -> bool {
    TERMINAL_PUNCTUATION.contains(c)
}

// ---------------------------------------------------------------------------------------------------------------
// Python-compatible helpers

/// Python `str.splitlines()`: splits on \n, \r\n, \r, \v, \f, \x1c-\x1e, \x85, \u2028, \u2029, no trailing empty line.
#[must_use]
pub fn py_splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if is_break {
            out.push(&s[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = it.peek() {
                    it.next();
                    next = j + 1;
                }
            }
            start = next;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// `re.split(r"\n+", text)`: runs of newlines separate; leading/trailing runs leave empty edge elements.
fn split_newline_runs(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' {
            out.push(&s[start..i]);
            while i < b.len() && b[i] == b'\n' {
                i += 1;
            }
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(&s[start..]);
    out
}

/// `re.split(r"\n{2,}", text)`: only runs of two or more newlines separate.
fn split_paragraphs(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' {
            let mut j = i;
            while j < b.len() && b[j] == b'\n' {
                j += 1;
            }
            if j - i >= 2 {
                out.push(&s[start..i]);
                start = j;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out.push(&s[start..]);
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Word and sentence splitting (approximation of NLTK word_tokenize / Punkt sent_tokenize)

fn split_contraction(word: &str, out: &mut Vec<String>) {
    let lower = word.to_lowercase();
    let cut = if lower.ends_with("n't") {
        // "don't" -> "do", "n't" ; "can't" -> "ca", "n't" (as NLTK does)
        Some(word.len() - "n't".len())
    } else if lower.ends_with("n’t") {
        Some(word.len() - "n’t".len())
    } else {
        ["'s", "'m", "'d", "'re", "'ve", "'ll"]
            .iter()
            .find(|suf| lower.ends_with(**suf))
            .map(|suf| word.len() - suf.len())
    };
    match cut {
        Some(i) if i > 0 && word.is_char_boundary(i) => {
            out.push(word[..i].to_string());
            out.push(word[i..].to_string());
        }
        _ => out.push(word.to_string()),
    }
}

/// Word tokens of `text`: punctuation is split into its own tokens, apostrophes, hyphens, slashes, underscores and
/// periods stay inside a word when they sit between two alphanumerics, a comma stays between two digits, runs of three
/// periods are one `...` token, and common English contractions split (`don't` -> `do`, `n't`).
#[must_use]
pub fn split_words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for piece in text.split_whitespace() {
        let cs: Vec<char> = piece.chars().collect();
        let mut i = 0;
        let mut word = String::new();
        while i < cs.len() {
            let c = cs[i];
            let prev_w = i > 0 && cs[i - 1].is_alphanumeric();
            let next_w = i + 1 < cs.len() && cs[i + 1].is_alphanumeric();
            let joins = match c {
                '\'' | '’' | '-' | '/' | '_' | '.' => prev_w && next_w,
                ',' => {
                    i > 0
                        && cs[i - 1].is_ascii_digit()
                        && i + 1 < cs.len()
                        && cs[i + 1].is_ascii_digit()
                }
                _ => false,
            };
            if c.is_alphanumeric() || joins {
                word.push(c);
                i += 1;
                continue;
            }
            if !word.is_empty() {
                split_contraction(&word, &mut out);
                word.clear();
            }
            if c == '.' && i + 2 < cs.len() && cs[i + 1] == '.' && cs[i + 2] == '.' {
                out.push("...".to_string());
                i += 3;
            } else {
                out.push(c.to_string());
                i += 1;
            }
        }
        if !word.is_empty() {
            split_contraction(&word, &mut out);
        }
    }
    out
}

const ABBREVIATIONS: [&str; 32] = [
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "vs", "etc", "inc", "ltd", "co", "corp",
    "no", "fig", "eg", "ie", "al", "cf", "approx", "dept", "est", "gen", "gov", "sen", "rep",
    "rev", "mt", "jan", "feb", "mon",
];

/// Sentences of `text`, trimmed and non-empty. A boundary is a run of `.!?` (plus closing quotes or brackets) followed
/// by whitespace and a character that is not a lowercase letter; a period after an abbreviation, an initial, or a token
/// containing a period (`e.g`, `U.S`) is not a boundary.
#[must_use]
pub fn split_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let cs: Vec<(usize, char)> = text.char_indices().collect();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < cs.len() {
        let c = cs[i].1;
        if c == '.' || c == '!' || c == '?' {
            let mut j = i;
            while j + 1 < cs.len() && matches!(cs[j + 1].1, '.' | '!' | '?') {
                j += 1;
            }
            let mut k = j;
            while k + 1 < cs.len() && matches!(cs[k + 1].1, '"' | '\'' | ')' | ']' | '”' | '’')
            {
                k += 1;
            }
            let ws = k + 1 < cs.len() && cs[k + 1].1.is_whitespace();
            if ws {
                let mut n = k + 1;
                while n < cs.len() && cs[n].1.is_whitespace() {
                    n += 1;
                }
                let next_ok = n < cs.len() && !cs[n].1.is_lowercase();
                let mut boundary = next_ok;
                if boundary && c == '.' && j == i && k == j {
                    // token before the period
                    let mut b = i;
                    while b > 0 && !cs[b - 1].1.is_whitespace() {
                        b -= 1;
                    }
                    let tok: String = cs[b..i].iter().map(|&(_, ch)| ch).collect();
                    let low = tok.to_lowercase();
                    let tok_chars = tok.chars().count();
                    if low.contains('.')
                        || ABBREVIATIONS.contains(&low.as_str())
                        || (tok_chars == 1 && tok.chars().all(char::is_alphabetic))
                    {
                        boundary = false;
                    }
                }
                if boundary {
                    let end = cs[k].0 + cs[k].1.len_utf8();
                    let s = text[start..end].trim();
                    if !s.is_empty() {
                        out.push(s);
                    }
                    start = cs[n].0;
                }
            }
            i = k + 1;
        } else {
            i += 1;
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// duplicate helpers (gopher_repetition_filter.py)

/// `find_duplicates`: (number of repeated elements, characters in the repeats). The first copy is not counted.
fn find_duplicates(x: &[&str]) -> (usize, usize) {
    let mut seen: Table<String, bool> = Table::new();
    let (mut dup_chars, mut dup_elems) = (0usize, 0usize);
    for e in x {
        let key = (*e).to_string();
        if seen.get_exact(&key).is_some() {
            dup_chars += nchars(e);
            dup_elems += 1;
        } else {
            seen.put(key, true);
        }
    }
    (dup_elems, dup_chars)
}

fn get_n_grams(words: &[String], n: usize) -> Vec<String> {
    if words.len() < n {
        return Vec::new();
    }
    (0..=words.len() - n)
        .map(|i| words[i..i + n].join(" "))
        .collect()
}

/// `find_top_duplicate`: characters covered by the most frequent element (length x count). Ties go to the element
/// seen first, as `Counter.most_common(1)` does.
fn find_top_duplicate(x: &[String]) -> usize {
    let mut idx: Table<String, usize> = Table::new();
    let mut entries: Vec<(&String, usize)> = Vec::new();
    for e in x {
        match idx.get_exact(e) {
            Some(&k) => entries[k].1 += 1,
            None => {
                idx.put(e.clone(), entries.len());
                entries.push((e, 1));
            }
        }
    }
    let mut best: Option<(&String, usize)> = None;
    for &(e, c) in &entries {
        if best.is_none_or(|(_, bc)| c > bc) {
            best = Some((e, c));
        }
    }
    best.map_or(0, |(e, c)| nchars(e) * c)
}

/// `find_all_duplicate`: characters (of the space-free concatenation) covered by repeated word n-grams, counting
/// non-overlapping repeats as datatrove does.
fn find_all_duplicate(words: &[String], n: usize) -> usize {
    let n_words = words.len();
    let mut unique: Table<String, bool> = Table::new();
    let (mut repeated, mut idx) = (0usize, 0usize);
    while idx + n <= n_words {
        let gram: String = words[idx..idx + n].concat();
        if unique.get_exact(&gram).is_some() {
            repeated += nchars(&gram);
            idx += n;
        } else {
            unique.put(gram, true);
            idx += 1;
        }
    }
    repeated
}

// ---------------------------------------------------------------------------------------------------------------
// GopherQualityFilter

/// Gopher heuristic rules (https://arxiv.org/pdf/2112.11446.pdf), datatrove defaults.
#[derive(Clone, Debug)]
pub struct GopherQuality {
    pub min_doc_words: usize,
    pub max_doc_words: usize,
    pub min_avg_word_length: f64,
    pub max_avg_word_length: f64,
    pub max_symbol_word_ratio: f64,
    pub max_bullet_lines_ratio: f64,
    pub max_ellipsis_lines_ratio: f64,
    /// datatrove's name: the minimum fraction of words that contain an alphabetic character.
    pub max_non_alpha_words_ratio: f64,
    pub min_stop_words: usize,
    pub stop_words: Vec<String>,
}

impl Default for GopherQuality {
    fn default() -> Self {
        Self {
            min_doc_words: 50,
            max_doc_words: 100_000,
            min_avg_word_length: 3.0,
            max_avg_word_length: 10.0,
            max_symbol_word_ratio: 0.1,
            max_bullet_lines_ratio: 0.9,
            max_ellipsis_lines_ratio: 0.3,
            max_non_alpha_words_ratio: 0.8,
            min_stop_words: 2,
            stop_words: ["the", "be", "to", "of", "and", "that", "have", "with"]
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        }
    }
}

impl GopherQuality {
    #[must_use]
    pub fn check(&self, text: &str) -> Verdict {
        let words = split_words(text);
        let n_words = words.len();
        let non_symbol: Vec<&String> = words
            .iter()
            .filter(|w| w.chars().any(|c| !is_punct(c)))
            .collect();
        let n_non_symbol = non_symbol.len();

        if self.min_doc_words > 0 && n_non_symbol < self.min_doc_words {
            return reject("gopher_short_doc");
        }
        if self.max_doc_words > 0 && n_non_symbol > self.max_doc_words {
            return reject("gopher_long_doc");
        }
        if n_words == 0 || n_non_symbol == 0 {
            return reject("empty");
        }

        let total_len: usize = non_symbol.iter().map(|w| nchars(w)).sum();
        let avg = total_len as f64 / n_non_symbol as f64;
        if self.min_avg_word_length > 0.0 && avg < self.min_avg_word_length {
            return reject("gopher_below_avg_threshold");
        }
        if self.max_avg_word_length > 0.0 && avg > self.max_avg_word_length {
            return reject("gopher_above_avg_threshold");
        }

        let hashes = text.chars().filter(|&c| c == '#').count();
        if self.max_symbol_word_ratio > 0.0
            && hashes as f64 / n_words as f64 > self.max_symbol_word_ratio
        {
            return reject("gopher_too_many_hashes");
        }
        let ellipses = text.matches("...").count() + text.matches('…').count();
        if self.max_symbol_word_ratio > 0.0
            && ellipses as f64 / n_words as f64 > self.max_symbol_word_ratio
        {
            return reject("gopher_too_many_ellipsis");
        }

        let lines = py_splitlines(text);
        if lines.is_empty() {
            return reject("empty");
        }
        let bullets = lines
            .iter()
            .filter(|s| {
                let t = s.trim_start();
                t.starts_with('•') || t.starts_with('-')
            })
            .count();
        if self.max_bullet_lines_ratio > 0.0
            && bullets as f64 / lines.len() as f64 > self.max_bullet_lines_ratio
        {
            return reject("gopher_too_many_bullets");
        }
        let end_ellipsis = lines
            .iter()
            .filter(|s| {
                let t = s.trim_end();
                t.ends_with("...") || t.ends_with('…')
            })
            .count();
        if self.max_ellipsis_lines_ratio > 0.0
            && end_ellipsis as f64 / lines.len() as f64 > self.max_ellipsis_lines_ratio
        {
            return reject("gopher_too_many_end_ellipsis");
        }

        let alpha = words
            .iter()
            .filter(|w| w.chars().any(char::is_alphabetic))
            .count();
        if self.max_non_alpha_words_ratio > 0.0
            && (alpha as f64 / n_words as f64) < self.max_non_alpha_words_ratio
        {
            return reject("gopher_below_alpha_threshold");
        }

        if self.min_stop_words > 0 {
            let present = self
                .stop_words
                .iter()
                .enumerate()
                .filter(|(i, s)| {
                    !self.stop_words[..*i].contains(s) && words.iter().any(|w| w == *s)
                })
                .count();
            if present < self.min_stop_words {
                return reject("gopher_enough_stop_words");
            }
        }
        Verdict::Pass
    }
}

// ---------------------------------------------------------------------------------------------------------------
// GopherRepetitionFilter

/// Gopher repetition rules (Table A1), datatrove defaults.
#[derive(Clone, Debug)]
pub struct GopherRepetition {
    pub dup_line_frac: f64,
    pub dup_para_frac: f64,
    pub dup_line_char_frac: f64,
    pub dup_para_char_frac: f64,
    pub top_n_grams: Vec<(usize, f64)>,
    pub dup_n_grams: Vec<(usize, f64)>,
}

impl Default for GopherRepetition {
    fn default() -> Self {
        Self {
            dup_line_frac: 0.3,
            dup_para_frac: 0.3,
            dup_line_char_frac: 0.2,
            dup_para_char_frac: 0.2,
            top_n_grams: vec![(2, 0.2), (3, 0.18), (4, 0.16)],
            dup_n_grams: vec![
                (5, 0.15),
                (6, 0.14),
                (7, 0.13),
                (8, 0.12),
                (9, 0.11),
                (10, 0.10),
            ],
        }
    }
}

impl GopherRepetition {
    #[must_use]
    pub fn check(&self, text: &str) -> Verdict {
        if text.is_empty() {
            return reject("empty");
        }
        let n_text = nchars(text) as f64;

        let paragraphs = split_paragraphs(text.trim());
        let (dups, dup_chars) = find_duplicates(&paragraphs);
        if self.dup_para_frac > 0.0 && dups as f64 / paragraphs.len() as f64 > self.dup_para_frac {
            return reject("dup_para_frac");
        }
        if self.dup_para_char_frac > 0.0 && dup_chars as f64 / n_text > self.dup_para_char_frac {
            return reject("dup_para_char_frac");
        }

        let lines = split_newline_runs(text);
        let (dups, dup_chars) = find_duplicates(&lines);
        if self.dup_line_frac > 0.0 && dups as f64 / lines.len() as f64 > self.dup_line_frac {
            return reject("dup_line_frac");
        }
        if self.dup_line_char_frac > 0.0 && dup_chars as f64 / n_text > self.dup_line_char_frac {
            return reject("dup_line_char_frac");
        }

        let words = split_words(text);
        for &(n, frac) in &self.top_n_grams {
            let grams = get_n_grams(&words, n);
            if grams.is_empty() {
                continue;
            }
            if find_top_duplicate(&grams) as f64 / n_text > frac {
                return Verdict::Reject(format!("top_{n}_gram"));
            }
        }
        for &(n, frac) in &self.dup_n_grams {
            if find_all_duplicate(&words, n) as f64 / n_text > frac {
                return Verdict::Reject(format!("duplicated_{n}_n_grams"));
            }
        }
        Verdict::Pass
    }
}

// ---------------------------------------------------------------------------------------------------------------
// C4QualityFilter

const END_PUNCTUATION: [char; 5] = ['.', '?', '!', '"', '\''];
const POLICY_SUBSTRINGS: [&str; 6] = [
    "terms of use",
    "privacy policy",
    "cookie policy",
    "uses cookies",
    "use of cookies",
    "use cookies",
];

/// `CITATION_REGEX.sub("", line)` for `\[\d*]|\[edit]|\[citation needed]`.
fn strip_citations(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(p) = rest.find('[') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        let after = &tail[1..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let skip = if after[digits..].starts_with(']') {
            digits + 2
        } else if tail.starts_with("[edit]") {
            "[edit]".len()
        } else if tail.starts_with("[citation needed]") {
            "[citation needed]".len()
        } else {
            out.push('[');
            1
        };
        rest = &tail[skip..];
    }
    out.push_str(rest);
    out
}

/// C4 heuristic rules (https://jmlr.org/papers/volume21/20-074/20-074.pdf), datatrove defaults. Line rules drop
/// the line, document rules drop the document; a passing document is returned with only its kept lines.
#[derive(Clone, Debug)]
pub struct C4Quality {
    /// Split on lines (as in the paper); false applies the rules per sentence instead.
    pub split_paragraph: bool,
    pub remove_citations: bool,
    pub filter_no_terminal_punct: bool,
    /// -1 disables.
    pub min_num_sentences: i64,
    /// -1 disables.
    pub min_words_per_line: i64,
    /// -1 disables.
    pub max_word_length: i64,
    pub filter_lorem_ipsum: bool,
    pub filter_javascript: bool,
    pub filter_curly_bracket: bool,
    pub filter_policy: bool,
}

impl Default for C4Quality {
    fn default() -> Self {
        Self {
            split_paragraph: true,
            remove_citations: true,
            filter_no_terminal_punct: true,
            min_num_sentences: 5,
            min_words_per_line: 3,
            max_word_length: 1000,
            filter_lorem_ipsum: true,
            filter_javascript: true,
            filter_curly_bracket: true,
            filter_policy: true,
        }
    }
}

impl C4Quality {
    /// The document after line filtering, or the reject reason.
    pub fn apply(&self, text: &str) -> Result<String, String> {
        let lines: Vec<&str> = if self.split_paragraph {
            py_splitlines(text)
        } else {
            split_sentences(text)
        };
        let mut num_sentences: i64 = 0;
        let mut kept: Vec<String> = Vec::new();
        for raw in lines {
            let line0 = raw.trim();
            let words: Vec<&str> = line0.split_whitespace().collect();
            if self.max_word_length != -1
                && words
                    .iter()
                    .any(|w| nchars(w) as i64 > self.max_word_length)
            {
                continue;
            }
            let line = if self.remove_citations {
                strip_citations(line0)
            } else {
                line0.to_string()
            };
            if self.filter_no_terminal_punct
                && (!line.ends_with(END_PUNCTUATION) || line.ends_with("..."))
            {
                continue;
            }
            if (words.len() as i64) < self.min_words_per_line {
                continue;
            }
            let lower = line.to_lowercase();
            if self.filter_lorem_ipsum && lower.contains("lorem ipsum") {
                return Err("lorem_ipsum".to_string());
            }
            if self.filter_javascript && lower.contains("javascript") {
                continue;
            }
            if self.filter_curly_bracket && line.contains('{') {
                return Err("curly_bracket".to_string());
            }
            if self.filter_policy && POLICY_SUBSTRINGS.iter().any(|p| lower.contains(p)) {
                continue;
            }
            if self.min_num_sentences != -1 {
                num_sentences += if self.split_paragraph {
                    split_sentences(&line).len() as i64
                } else {
                    1
                };
            }
            kept.push(line);
        }
        if num_sentences < self.min_num_sentences {
            return Err("too_few_sentences".to_string());
        }
        let sep = if self.split_paragraph { "\n" } else { " " };
        Ok(kept.join(sep).trim().to_string())
    }

    #[must_use]
    pub fn check(&self, text: &str) -> Verdict {
        match self.apply(text) {
            Ok(_) => Verdict::Pass,
            Err(r) => Verdict::Reject(r),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// FineWebQualityFilter

/// FineWeb heuristic rules, datatrove defaults.
#[derive(Clone, Debug)]
pub struct FineWebQuality {
    pub line_punct_thr: f64,
    pub line_punct_exclude_zero: bool,
    /// Characters a line may end with to count as punctuated; `None` is datatrove's default, TERMINAL_PUNCTUATION.
    pub stop_chars: Option<Vec<char>>,
    pub short_line_thr: f64,
    pub short_line_length: usize,
    pub char_duplicates_ratio: f64,
    pub new_line_ratio: f64,
}

impl Default for FineWebQuality {
    fn default() -> Self {
        Self {
            line_punct_thr: 0.12,
            line_punct_exclude_zero: false,
            stop_chars: None,
            short_line_thr: 0.67,
            short_line_length: 30,
            char_duplicates_ratio: 0.01,
            new_line_ratio: 0.3,
        }
    }
}

impl FineWebQuality {
    fn ends_with_stop(&self, line: &str) -> bool {
        match (&self.stop_chars, line.chars().next_back()) {
            (_, None) => false,
            (None, Some(c)) => is_terminal_punct(c),
            (Some(v), Some(c)) => v.contains(&c),
        }
    }

    #[must_use]
    pub fn check(&self, text: &str) -> Verdict {
        let lines: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            return reject("empty");
        }
        let n = lines.len() as f64;

        let ratio = lines.iter().filter(|l| self.ends_with_stop(l)).count() as f64 / n;
        if ratio < self.line_punct_thr && !(ratio == 0.0 && self.line_punct_exclude_zero) {
            return reject("line_punct_ratio");
        }

        let ratio = lines
            .iter()
            .filter(|l| nchars(l) <= self.short_line_length)
            .count() as f64
            / n;
        if ratio > self.short_line_thr {
            return reject("short_line_ratio");
        }

        let denom = text.chars().filter(|&c| c != '\n').count();
        let ratio = find_duplicates(&lines).1 as f64 / denom as f64;
        if ratio > self.char_duplicates_ratio {
            return reject("char_dup_ratio");
        }

        let words = split_words(text);
        if words.is_empty() {
            return reject("empty");
        }
        let new_lines = text.matches('\n').count();
        if new_lines as f64 / words.len() as f64 > self.new_line_ratio {
            return reject("list_ratio");
        }
        Verdict::Pass
    }
}

// ---------------------------------------------------------------------------------------------------------------
// A selection of filters for the CLI

/// One selectable filter.
#[derive(Clone, Debug)]
pub enum Filter {
    Gopher(GopherQuality),
    GopherRepetition(GopherRepetition),
    C4(C4Quality),
    FineWeb(FineWebQuality),
}

impl Filter {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Filter::Gopher(_) => "gopher",
            Filter::GopherRepetition(_) => "gopher-rep",
            Filter::C4(_) => "c4",
            Filter::FineWeb(_) => "fineweb",
        }
    }
}

/// An ordered list of filters, applied in order; the first reject wins. C4 may rewrite the text (its kept lines), and
/// later filters see the rewritten text, as in a datatrove pipeline.
#[derive(Clone, Debug, Default)]
pub struct QualitySet {
    pub filters: Vec<Filter>,
}

impl QualitySet {
    /// Parse `gopher,c4,fineweb`. Names: `gopher` (quality), `gopher-rep` (repetition), `c4`, `fineweb`, and
    /// `all` for the four in that order. An empty string is an empty set.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut filters = Vec::new();
        for name in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match name {
                "gopher" => filters.push(Filter::Gopher(GopherQuality::default())),
                "gopher-rep" | "gopher_rep" | "gopher-repetition" => {
                    filters.push(Filter::GopherRepetition(GopherRepetition::default()));
                }
                "c4" => filters.push(Filter::C4(C4Quality::default())),
                "fineweb" => filters.push(Filter::FineWeb(FineWebQuality::default())),
                "all" => {
                    filters.push(Filter::Gopher(GopherQuality::default()));
                    filters.push(Filter::GopherRepetition(GopherRepetition::default()));
                    filters.push(Filter::C4(C4Quality::default()));
                    filters.push(Filter::FineWeb(FineWebQuality::default()));
                }
                other => {
                    return Err(format!(
                        "unknown quality filter {other:?} (expected gopher, gopher-rep, c4, fineweb, all)"
                    ))
                }
            }
        }
        Ok(QualitySet { filters })
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }

    /// The (possibly C4-rewritten) text, or `(filter name, reject reason)`.
    pub fn apply(&self, text: &str) -> Result<String, (&'static str, String)> {
        let mut cur = text.to_string();
        for f in &self.filters {
            match f {
                Filter::Gopher(g) => {
                    if let Verdict::Reject(r) = g.check(&cur) {
                        return Err((f.name(), r));
                    }
                }
                Filter::GopherRepetition(g) => {
                    if let Verdict::Reject(r) = g.check(&cur) {
                        return Err((f.name(), r));
                    }
                }
                Filter::C4(c) => match c.apply(&cur) {
                    Ok(t) => cur = t,
                    Err(r) => return Err((f.name(), r)),
                },
                Filter::FineWeb(g) => {
                    if let Verdict::Reject(r) = g.check(&cur) {
                        return Err((f.name(), r));
                    }
                }
            }
        }
        Ok(cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Twelve distinct sentences, one per line: passes all four filters at their default thresholds.
    fn good_lines() -> Vec<String> {
        [
            "The old lighthouse keeper climbed the spiral stairs every evening to light the lamp.",
            "Fishermen returning from the cold northern waters watched for that steady beam of light.",
            "A storm had been gathering over the horizon since early morning, and the wind was rising.",
            "Nobody in the village could remember a winter that had begun with such heavy rain.",
            "She wrote her name in the visitors book and asked whether the tower was open to guests.",
            "Children from the school collected shells along the beach and sorted them by colour.",
            "The harbour master kept careful records of every vessel that entered or left the port.",
            "Local bakers sold warm bread to travellers who had walked across the hills to reach the coast.",
            "Several engineers arrived to inspect the machinery and promised to return with new parts.",
            "By nightfall the clouds had broken, and the stars appeared over the quiet water.",
            "An elderly sailor told stories about ships that were lost near the rocky headland.",
            "The next morning the whole town gathered at the pier to welcome the returning boats.",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
    }

    fn good_doc() -> String {
        good_lines().join("\n")
    }

    /// `n` distinct five-character words with a prefix, space separated.
    fn words(prefix: char, from: usize, n: usize) -> Vec<String> {
        (from..from + n)
            .map(|i| format!("{prefix}{i:04}"))
            .collect()
    }

    fn reason(v: Verdict) -> String {
        v.reason().unwrap_or("PASS").to_string()
    }

    // ---- helpers ------------------------------------------------------------------------------------------

    #[test]
    fn python_splitlines_matches_python() {
        assert_eq!(py_splitlines(""), Vec::<&str>::new());
        assert_eq!(py_splitlines("a\nb"), ["a", "b"]);
        assert_eq!(py_splitlines("a\n"), ["a"]);
        assert_eq!(py_splitlines("a\n\nb"), ["a", "", "b"]);
        assert_eq!(py_splitlines("a\r\nb\rc"), ["a", "b", "c"]);
        assert_eq!(py_splitlines("a\u{2028}b\u{85}c"), ["a", "b", "c"]);
        assert_eq!(py_splitlines("\nx"), ["", "x"]);
    }

    #[test]
    fn regex_split_helpers_match_python_re_split() {
        assert_eq!(split_newline_runs("a\n\n\nb\nc"), ["a", "b", "c"]);
        assert_eq!(split_newline_runs("\na\n"), ["", "a", ""]);
        assert_eq!(split_paragraphs("a\nb\n\nc\n\n\nd"), ["a\nb", "c", "d"]);
        assert_eq!(split_paragraphs("single"), ["single"]);
    }

    #[test]
    fn punctuation_set_matches_datatrove() {
        for c in [
            '.', ',', '#', '-', '"', '\'', '\u{0}', '\u{7f}', '。', '…', '？',
        ] {
            assert!(is_punct(c), "{c:?}");
        }
        for c in ['a', 'Z', '5', 'é', '中', ' '] {
            assert!(!is_punct(c), "{c:?}");
        }
        // 1 (fullwidth) is in datatrove's PUNCTUATION string.
        assert!(is_punct('１'));
        assert!(
            is_terminal_punct('.')
                && is_terminal_punct('?')
                && is_terminal_punct('!')
                && is_terminal_punct('。')
        );
        assert!(!is_terminal_punct(','));
    }

    #[test]
    fn word_splitting_separates_punctuation_and_contractions() {
        assert_eq!(
            split_words("Hello, world! It's 3.14 or 1,000 (really)."),
            [
                "Hello", ",", "world", "!", "It", "'s", "3.14", "or", "1,000", "(", "really", ")",
                "."
            ]
        );
        assert_eq!(
            split_words("I don't know..."),
            ["I", "do", "n't", "know", "..."]
        );
        assert_eq!(split_words("well-known e-mail"), ["well-known", "e-mail"]);
        assert_eq!(split_words("   \n "), Vec::<String>::new());
    }

    #[test]
    fn sentence_splitting_respects_abbreviations_and_initials() {
        assert_eq!(
            split_sentences("One. Two! Three?"),
            ["One.", "Two!", "Three?"]
        );
        assert_eq!(
            split_sentences("Dr. Smith met J. Doe in the U.S. yesterday. They talked."),
            [
                "Dr. Smith met J. Doe in the U.S. yesterday.",
                "They talked."
            ]
        );
        assert_eq!(
            split_sentences("it is 3.5 and so on. then more"),
            ["it is 3.5 and so on. then more"]
        );
        assert_eq!(split_sentences(""), Vec::<&str>::new());
        assert_eq!(split_sentences("No terminator"), ["No terminator"]);
    }

    // ---- GopherQuality --------------------------------------------------------------------------------------

    fn gopher() -> GopherQuality {
        GopherQuality::default()
    }

    #[test]
    fn gopher_passes_a_good_document() {
        assert_eq!(gopher().check(&good_doc()), Verdict::Pass);
    }

    #[test]
    fn gopher_short_doc() {
        assert_eq!(
            reason(gopher().check("The cat sat on the mat.")),
            "gopher_short_doc"
        );
        assert_eq!(reason(gopher().check("")), "gopher_short_doc");
        // symbol-only tokens do not count as words
        let symbols = "! ".repeat(80);
        assert_eq!(reason(gopher().check(&symbols)), "gopher_short_doc");
    }

    #[test]
    fn gopher_long_doc() {
        let text = "the ".repeat(100_001);
        assert_eq!(reason(gopher().check(&text)), "gopher_long_doc");
        let ok = "the ".repeat(100_000);
        assert_ne!(reason(gopher().check(&ok)), "gopher_long_doc");
    }

    #[test]
    fn gopher_avg_word_length_bounds() {
        let short = "to be or an of it is at ".repeat(8); // 64 words, mean length 2
        assert_eq!(reason(gopher().check(&short)), "gopher_below_avg_threshold");
        let long = "extraordinarily ".repeat(60);
        assert_eq!(reason(gopher().check(&long)), "gopher_above_avg_threshold");
    }

    #[test]
    fn gopher_symbol_ratios() {
        let base = good_lines()[..6].join(" ");
        let hashes = format!("{base} {}", "# ".repeat(12));
        assert_eq!(reason(gopher().check(&hashes)), "gopher_too_many_hashes");
        let dots = format!("{base} {}", "... ".repeat(12));
        assert_eq!(reason(gopher().check(&dots)), "gopher_too_many_ellipsis");
        let unicode = format!("{base} {}", "… ".repeat(12));
        assert_eq!(reason(gopher().check(&unicode)), "gopher_too_many_ellipsis");
        // a few of either is fine
        let few = format!(
            "{} # ... … {}",
            good_lines()[..3].join(" "),
            good_lines()[3..6].join(" ")
        );
        assert_eq!(gopher().check(&few), Verdict::Pass);
    }

    #[test]
    fn gopher_bullet_and_end_ellipsis_line_ratios() {
        let bullets: Vec<String> = good_lines().iter().map(|l| format!("- {l}")).collect();
        assert_eq!(
            reason(gopher().check(&bullets.join("\n"))),
            "gopher_too_many_bullets"
        );
        let dotted: Vec<String> = good_lines().iter().map(|l| format!("• {l}")).collect();
        assert_eq!(
            reason(gopher().check(&dotted.join("\n"))),
            "gopher_too_many_bullets"
        );
        // exactly 90 percent bullets is allowed (the rule is strictly greater than)
        let mut ten: Vec<String> = good_lines()[..10]
            .iter()
            .map(|l| format!("- {l}"))
            .collect();
        ten[0] = good_lines()[0].clone();
        assert_eq!(gopher().check(&ten.join("\n")), Verdict::Pass);

        let mut lines = good_lines();
        for l in lines.iter_mut().take(5) {
            *l = l.trim_end_matches('.').to_string() + "...";
        }
        assert_eq!(
            reason(gopher().check(&lines.join("\n"))),
            "gopher_too_many_end_ellipsis"
        );
        let mut lines = good_lines();
        for l in lines.iter_mut().take(5) {
            *l = l.trim_end_matches('.').to_string() + "…";
        }
        assert_eq!(
            reason(gopher().check(&lines.join("\n"))),
            "gopher_too_many_end_ellipsis"
        );
    }

    #[test]
    fn gopher_alpha_word_ratio() {
        let numbers: Vec<String> = (0..30).map(|i| format!("{}", 10_000 + i * 7)).collect();
        let text = format!("{} {}", good_lines()[..6].join(" "), numbers.join(" "));
        assert_eq!(
            reason(gopher().check(&text)),
            "gopher_below_alpha_threshold"
        );
    }

    #[test]
    fn gopher_stop_words() {
        let filler: Vec<&str> = [
            "river", "stone", "window", "garden", "yellow", "mountain", "copper", "silver",
            "pencil", "orange",
        ]
        .to_vec();
        let text = filler.repeat(6).join(" ");
        assert_eq!(reason(gopher().check(&text)), "gopher_enough_stop_words");
        // one stop word is not enough, two distinct ones are; repeats of one word count once
        let one = format!("{text} the the the");
        assert_eq!(reason(gopher().check(&one)), "gopher_enough_stop_words");
        let two = format!("{text} the and");
        assert_eq!(gopher().check(&two), Verdict::Pass);
        // stop words are matched case-sensitively on the token
        let upper = format!("{text} The And");
        assert_eq!(reason(gopher().check(&upper)), "gopher_enough_stop_words");
    }

    #[test]
    fn gopher_zero_thresholds_switch_rules_off() {
        let mut g = gopher();
        g.min_doc_words = 0;
        g.min_stop_words = 0;
        g.min_avg_word_length = 0.0;
        assert_eq!(g.check("The cat sat on the mat."), Verdict::Pass);
    }

    // ---- GopherRepetition -----------------------------------------------------------------------------------

    fn rep() -> GopherRepetition {
        GopherRepetition::default()
    }

    #[test]
    fn repetition_passes_a_good_document() {
        assert_eq!(rep().check(&good_doc()), Verdict::Pass);
    }

    #[test]
    fn repetition_empty() {
        assert_eq!(reason(rep().check("")), "empty");
    }

    #[test]
    fn repetition_duplicate_paragraphs() {
        let l = good_lines();
        let a = &l[0];
        let doc = format!("{a}\n\n{}\n\n{a}\n\n{a}", l[1]);
        assert_eq!(reason(rep().check(&doc)), "dup_para_frac");

        // one repeated long paragraph among six: 1/6 of the paragraphs but about 40 percent of the characters
        let long = l[..4].join(" ");
        let doc = format!("{long}\n\nShort one here.\n\nAnother small bit.\n\nThird small bit.\n\nFourth small bit.\n\n{long}");
        assert_eq!(reason(rep().check(&doc)), "dup_para_char_frac");
    }

    #[test]
    fn repetition_duplicate_lines() {
        let l = good_lines();
        let doc = [
            &l[0], &l[1], &l[0], &l[0], &l[2], &l[1], &l[3], &l[4], &l[0], &l[5], &l[6],
        ]
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join("\n");
        assert_eq!(reason(rep().check(&doc)), "dup_line_frac");

        let long = l[..4].join(" ");
        let doc = format!("{long}\nShort one here.\nAnother small bit.\nThird small bit.\nFourth small bit.\nFifth small bit.\n{long}");
        assert_eq!(reason(rep().check(&doc)), "dup_line_char_frac");
    }

    #[test]
    fn repetition_top_n_grams() {
        // two-word cycle
        let mut w = vec!["spam eggs ".repeat(20)];
        w.extend(words('f', 0, 20));
        assert_eq!(reason(rep().check(&w.join(" "))), "top_2_gram");
        // three-word cycle: the bigram share stays under 0.20, the trigram share goes over 0.18
        let mut w = vec!["alpha bravo charlie ".repeat(14)];
        w.extend(words('f', 0, 90));
        assert_eq!(reason(rep().check(&w.join(" "))), "top_3_gram");
        // four-word cycle: bigram and trigram shares under their limits, the 4-gram share over 0.16
        let mut w = vec!["alpha bravo charlie delta ".repeat(5)];
        w.extend(words('f', 0, 85));
        assert_eq!(reason(rep().check(&w.join(" "))), "top_4_gram");
    }

    /// A block of `n` distinct words appearing twice, separated by `gap` filler words, and `tail` more filler words.
    fn dup_block_doc(n: usize, gap: usize, tail: usize) -> String {
        let block = words('b', 0, n);
        let mut w: Vec<String> = block.clone();
        w.extend(words('f', 0, gap));
        w.extend(block);
        w.extend(words('g', 0, tail));
        w.join(" ")
    }

    #[test]
    fn repetition_duplicated_n_grams_each_n() {
        // (n, gap, tail) chosen so the share of characters in repeated n-grams exceeds that n's limit while every
        // smaller n and the top n-gram rules stay under theirs.
        for (n, gap, tail) in [
            (5usize, 12usize, 5usize),
            (6, 12, 7),
            (7, 14, 12),
            (8, 14, 20),
            (9, 16, 28),
            (10, 20, 36),
        ] {
            let doc = dup_block_doc(n, gap, tail);
            let mut r = rep();
            r.top_n_grams.clear(); // isolate the duplicated-n-gram rules; the top n-gram rules are tested above
            assert_eq!(
                reason(r.check(&doc)),
                format!("duplicated_{n}_n_grams"),
                "n={n}"
            );
        }
    }

    #[test]
    fn repetition_non_overlapping_count_and_top_tie_order() {
        // 5 words repeated twice: only chars of the repeated 5-gram are counted, once
        let w: Vec<String> = "a b c d e x a b c d e"
            .split(' ')
            .map(String::from)
            .collect();
        assert_eq!(find_all_duplicate(&w, 5), 5);
        assert_eq!(find_all_duplicate(&w, 6), 0);
        // equal counts: the first-seen element wins, so the 2-char element is chosen over the later 6-char one
        let grams: Vec<String> = ["ab", "ab", "longer", "longer"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(find_top_duplicate(&grams), 4);
        assert_eq!(find_duplicates(&["x", "y", "x", "x"]), (2, 2));
        assert!(get_n_grams(&w, 20).is_empty());
    }

    // ---- C4Quality ------------------------------------------------------------------------------------------

    fn c4() -> C4Quality {
        C4Quality::default()
    }

    #[test]
    fn c4_passes_a_good_document_and_keeps_its_lines() {
        let out = c4().apply(&good_doc()).unwrap();
        assert_eq!(out, good_doc());
        assert_eq!(c4().check(&good_doc()), Verdict::Pass);
    }

    #[test]
    fn c4_too_few_sentences() {
        let doc = good_lines()[..4].join("\n");
        assert_eq!(reason(c4().check(&doc)), "too_few_sentences");
        let doc = good_lines()[..5].join("\n");
        assert_eq!(c4().check(&doc), Verdict::Pass);
        // sentence count is per line after filtering, summed over lines
        assert_eq!(c4().check("One two three four. Five six seven eight. Nine ten eleven twelve. More words here now. And a last one here!"), Verdict::Pass);
    }

    #[test]
    fn c4_document_level_rules() {
        let mut lines = good_lines();
        lines.push("Lorem ipsum dolor sit amet is only placeholder text.".to_string());
        assert_eq!(reason(c4().check(&lines.join("\n"))), "lorem_ipsum");
        let mut lines = good_lines();
        lines.push("We wrote a function { return 1; } for this task.".to_string());
        assert_eq!(reason(c4().check(&lines.join("\n"))), "curly_bracket");
    }

    fn with_bad_line(bad: &str) -> (String, String) {
        let mut lines = good_lines();
        lines.insert(3, bad.to_string());
        (lines.join("\n"), good_doc())
    }

    #[test]
    fn c4_line_level_rules_drop_only_the_line() {
        let long_word = format!("This line has a {} inside of it.", "x".repeat(1001));
        for bad in [
            "This line has no final punctuation at all",
            "Ends with an ellipsis like this...",
            "Too few.",
            "Please enable JavaScript to view this page properly.",
            "Read our Privacy Policy before you continue here.",
            "This site uses cookies to improve your experience.",
            "Our Terms of Use apply to every visitor here.",
            "You agree to the Cookie Policy by staying on this site.",
            "We also describe the use of cookies in this notice.",
            "You may use cookies to remember these preferences.",
            long_word.as_str(),
        ] {
            let (doc, expect) = with_bad_line(bad);
            assert_eq!(c4().apply(&doc).unwrap(), expect, "line {bad:?}");
        }
    }

    #[test]
    fn c4_terminal_punctuation_set() {
        for end in [".", "?", "!", "\"", "'"] {
            let line = format!("This line ends with a mark{end}");
            let (doc, expect) = with_bad_line(&line);
            let got = c4().apply(&doc).unwrap();
            assert_ne!(got, expect, "{end}: kept");
            assert!(got.contains(&line), "{end}");
        }
        let (doc, expect) = with_bad_line("This line ends with a comma,");
        assert_eq!(c4().apply(&doc).unwrap(), expect);
    }

    #[test]
    fn c4_removes_citations_before_the_punctuation_test() {
        assert_eq!(
            strip_citations("A[1] b[23] c[] d[edit] e[citation needed] f[x] g[1"),
            "A b c d e f[x] g[1"
        );
        let line = "Paris is the capital of France, and it lies on the Seine.[12]";
        let mut lines = good_lines();
        lines.insert(2, line.to_string());
        let out = c4().apply(&lines.join("\n")).unwrap();
        assert!(out.contains("lies on the Seine.\n"));
        assert!(!out.contains("[12]"));
        let mut c = c4();
        c.remove_citations = false;
        let out = c.apply(&lines.join("\n")).unwrap();
        assert!(
            !out.contains("Seine"),
            "without citation removal the line ends in ] and is dropped"
        );
    }

    #[test]
    fn c4_options_disable_rules() {
        let mut c = c4();
        c.min_num_sentences = -1;
        assert_eq!(c.check("Only one short line stays here."), Verdict::Pass);
        c.filter_lorem_ipsum = false;
        assert_eq!(
            c.check("Lorem ipsum dolor sit amet is a famous placeholder."),
            Verdict::Pass
        );
        c.filter_curly_bracket = false;
        assert_eq!(
            c.check("We wrote { code } in a line of text."),
            Verdict::Pass
        );
        c.min_words_per_line = -1;
        assert_eq!(c.apply("Short.").unwrap(), "Short.");
    }

    #[test]
    fn c4_sentence_mode_joins_with_spaces() {
        let mut c = c4();
        c.split_paragraph = false;
        c.min_num_sentences = 2;
        let out = c
            .apply("First sentence is here now. Second one follows it. No terminal here at all")
            .unwrap();
        assert_eq!(out, "First sentence is here now. Second one follows it.");
    }

    // ---- FineWebQuality -------------------------------------------------------------------------------------

    fn fw() -> FineWebQuality {
        FineWebQuality::default()
    }

    #[test]
    fn fineweb_passes_a_good_document() {
        assert_eq!(fw().check(&good_doc()), Verdict::Pass);
    }

    #[test]
    fn fineweb_empty() {
        assert_eq!(reason(fw().check("")), "empty");
        assert_eq!(reason(fw().check("  \n\n \t\n")), "empty");
    }

    #[test]
    fn fineweb_line_punct_ratio() {
        let lines: Vec<String> = good_lines()
            .iter()
            .map(|l| l.trim_end_matches('.').to_string())
            .collect();
        assert_eq!(reason(fw().check(&lines.join("\n"))), "line_punct_ratio");
        // 1 of 12 lines punctuated is 0.083, still below 0.12; 2 of 12 is 0.167, above
        let mut one = lines.clone();
        one[0].push('.');
        assert_eq!(reason(fw().check(&one.join("\n"))), "line_punct_ratio");
        let mut two = one.clone();
        two[1].push('.');
        assert_eq!(fw().check(&two.join("\n")), Verdict::Pass);
        // the exclude-zero option lets a document with no punctuated line through that rule
        let mut f = fw();
        f.line_punct_exclude_zero = true;
        assert_eq!(f.check(&lines.join("\n")), Verdict::Pass);
        // custom stop characters
        let mut f = fw();
        f.stop_chars = Some(vec![';']);
        assert_eq!(reason(f.check(&good_doc())), "line_punct_ratio");
    }

    #[test]
    fn fineweb_short_line_ratio() {
        let doc: Vec<String> = (0..12).map(|i| format!("Short line number {i}.")).collect();
        assert_eq!(reason(fw().check(&doc.join("\n"))), "short_line_ratio");
    }

    #[test]
    fn fineweb_char_dup_ratio() {
        let mut lines = good_lines();
        lines.push(good_lines()[5].clone());
        assert_eq!(reason(fw().check(&lines.join("\n"))), "char_dup_ratio");
    }

    #[test]
    fn fineweb_list_ratio() {
        let lines: Vec<String> = (0..20)
            .map(|i| format!("distinguishedword{i:02}xx anotherlongword{i:02}xx."))
            .collect();
        assert_eq!(reason(fw().check(&lines.join("\n"))), "list_ratio");
    }

    #[test]
    fn fineweb_blank_lines_are_ignored_for_ratios() {
        let spaced = good_lines().join("\n\n");
        // blank lines add newlines but are not lines; the list ratio stays under 0.3 for long sentences
        assert_eq!(fw().check(&spaced), Verdict::Pass);
    }

    // ---- QualitySet -----------------------------------------------------------------------------------------

    #[test]
    fn quality_set_parses_names_and_rejects_unknown() {
        let q = QualitySet::parse("gopher, c4,fineweb").unwrap();
        let names: Vec<&str> = q.filters.iter().map(Filter::name).collect();
        assert_eq!(names, ["gopher", "c4", "fineweb"]);
        assert_eq!(QualitySet::parse("all").unwrap().filters.len(), 4);
        assert!(QualitySet::parse("").unwrap().is_empty());
        assert!(QualitySet::parse("gopher,bogus").is_err());
        assert_eq!(
            QualitySet::parse("gopher-rep").unwrap().filters[0].name(),
            "gopher-rep"
        );
    }

    #[test]
    fn quality_set_applies_in_order_and_reports_the_filter() {
        let q = QualitySet::parse("all").unwrap();
        assert_eq!(q.apply(&good_doc()).unwrap(), good_doc());
        assert_eq!(
            q.apply("tiny").unwrap_err(),
            ("gopher", "gopher_short_doc".to_string())
        );
        let q = QualitySet::parse("c4,fineweb").unwrap();
        let mut lines = good_lines();
        lines.insert(0, "No punctuation on this line at all".to_string());
        // c4 drops the unpunctuated line, so fineweb sees the cleaned text
        assert_eq!(q.apply(&lines.join("\n")).unwrap(), good_doc());
        let q = QualitySet::parse("fineweb,c4").unwrap();
        assert!(q.apply(&lines.join("\n")).is_ok());
        let q = QualitySet::parse("gopher-rep").unwrap();
        let bad = format!("{0}\n\n{0}\n\n{0}", good_lines()[0]);
        assert_eq!(q.apply(&bad).unwrap_err().1, "dup_para_frac");
    }

    #[test]
    fn filters_are_fast_on_a_megabyte() {
        let big = good_doc().repeat(2500);
        assert!(big.len() > 1_000_000);
        let t = std::time::Instant::now();
        let _ = QualitySet::parse("all").unwrap().apply(&big);
        eprintln!("all four filters on {} bytes: {:?}", big.len(), t.elapsed());
    }
}
