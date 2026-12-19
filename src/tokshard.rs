//! Tokenized shard writer and verifying reader.
//!
//! Layout of an output directory:
//! * `shard-NNNNN.bin`: the token ids of whole documents back to back, little-endian `u16` (or `u32` when the
//!   tokenizer's ids exceed 65535).
//! * `shard-NNNNN.idx`: the document-boundary index, `docs + 1` little-endian `u64` token offsets (the first is 0,
//!   the last is the shard's token count); document `k` is tokens `idx[k]..idx[k + 1]`.
//! * `manifest.json`: tokenizer id and vocabulary size, dtype, source SHA-256 and byte count, totals, and per shard
//!   the file names, token and document counts and the SHA-256 of the `.bin` and `.idx` files. It is written last
//!   (after the shards are renamed into place), so a manifest always describes complete shards.
//!
//! Documents are never split across shards: a shard closes when the next document would push it past
//! `shard_tokens`, so a single document longer than `shard_tokens` becomes a shard of its own. Empty documents
//! (no tokens) are skipped. There is no end-of-document token (the byte tokenizer's 256 ids are all bytes); the
//! boundary lives in the index.
//!
//! The reader recomputes SHA-256 of a file before it returns any of its content, so a flipped byte in a `.bin` or
//! `.idx` is an error, not silently wrong training data. The JSON is written and parsed here (flat, no serde).

use apeiron::map::hashtrinity::crypto::sha256;
use std::path::{Path, PathBuf};

/// Tokenizer id recorded for [`ByteTokenizer`].
pub const BYTE_TOKENIZER_ID: &str = "byte-256-v1";
/// Manifest `format` value.
pub const FORMAT: &str = "corpusforge-tokshard-v1";

/// Text to token ids.
pub trait Tokenizer {
    /// Stable identifier recorded in the manifest.
    fn id(&self) -> String;
    /// Ids are in `0..vocab_size`.
    fn vocab_size(&self) -> u32;
    fn encode(&self, text: &str) -> Vec<u32>;
}

/// One token per UTF-8 byte; vocabulary 256.
#[derive(Clone, Copy, Debug, Default)]
pub struct ByteTokenizer;

impl Tokenizer for ByteTokenizer {
    fn id(&self) -> String {
        BYTE_TOKENIZER_ID.to_string()
    }
    fn vocab_size(&self) -> u32 {
        256
    }
    fn encode(&self, text: &str) -> Vec<u32> {
        text.bytes().map(u32::from).collect()
    }
}

impl ByteTokenizer {
    /// Inverse of `encode`. Errors on an id above 255.
    pub fn decode(&self, ids: &[u32]) -> Result<Vec<u8>, String> {
        ids.iter()
            .map(|&i| u8::try_from(i).map_err(|_| format!("token id {i} is not a byte")))
            .collect()
    }
}

/// Width of a stored token id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dtype {
    U16,
    U32,
}

impl Dtype {
    /// `U16` when every id `< vocab_size` fits in 16 bits, else `U32`.
    #[must_use]
    pub fn for_vocab(vocab_size: u32) -> Dtype {
        if vocab_size <= 65_536 {
            Dtype::U16
        } else {
            Dtype::U32
        }
    }
    #[must_use]
    pub fn width(self) -> usize {
        match self {
            Dtype::U16 => 2,
            Dtype::U32 => 4,
        }
    }
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Dtype::U16 => "u16",
            Dtype::U32 => "u32",
        }
    }
    fn parse(s: &str) -> Result<Dtype, String> {
        match s {
            "u16" => Ok(Dtype::U16),
            "u32" => Ok(Dtype::U32),
            o => Err(format!("unknown dtype {o:?}")),
        }
    }
}

/// One shard's manifest entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShardInfo {
    pub file: String,
    pub index_file: String,
    pub tokens: u64,
    pub docs: u64,
    pub sha256: String,
    pub index_sha256: String,
}

/// The manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub tokenizer: String,
    pub vocab_size: u32,
    pub dtype: Dtype,
    pub source_sha256: String,
    pub source_bytes: u64,
    pub total_tokens: u64,
    pub total_docs: u64,
    pub shards: Vec<ShardInfo>,
}

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = sha256(bytes);
    let mut s = String::with_capacity(64);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename to {}: {e}", path.display()))
}

fn encode_ids(ids: &[u32], dtype: Dtype, out: &mut Vec<u8>) {
    for &i in ids {
        match dtype {
            Dtype::U16 => out.extend_from_slice(&(i as u16).to_le_bytes()),
            Dtype::U32 => out.extend_from_slice(&i.to_le_bytes()),
        }
    }
}

/// Write already-tokenized documents. `source_sha256`/`source_bytes` describe whatever the documents came from.
pub fn write_token_docs(
    dir: &Path,
    docs: &[Vec<u32>],
    tokenizer_id: &str,
    vocab_size: u32,
    shard_tokens: usize,
    source_sha256: &str,
    source_bytes: u64,
) -> Result<Manifest, String> {
    if shard_tokens == 0 {
        return Err("--shard-tokens must be at least 1".into());
    }
    let dtype = Dtype::for_vocab(vocab_size);
    for d in docs {
        if let Some(&m) = d.iter().max() {
            if m >= vocab_size {
                return Err(format!(
                    "token id {m} is outside the vocabulary of {vocab_size}"
                ));
            }
        }
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;

    // group whole documents into shards
    let mut groups: Vec<Vec<&Vec<u32>>> = Vec::new();
    let mut cur: Vec<&Vec<u32>> = Vec::new();
    let mut cur_tokens = 0usize;
    for d in docs.iter().filter(|d| !d.is_empty()) {
        if !cur.is_empty() && cur_tokens + d.len() > shard_tokens {
            groups.push(std::mem::take(&mut cur));
            cur_tokens = 0;
        }
        cur_tokens += d.len();
        cur.push(d);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }

    let mut shards = Vec::new();
    let (mut total_tokens, mut total_docs) = (0u64, 0u64);
    for (n, g) in groups.iter().enumerate() {
        let mut bin = Vec::new();
        let mut idx: Vec<u8> = 0u64.to_le_bytes().to_vec();
        let mut off = 0u64;
        for d in g {
            encode_ids(d, dtype, &mut bin);
            off += d.len() as u64;
            idx.extend_from_slice(&off.to_le_bytes());
        }
        let file = format!("shard-{n:05}.bin");
        let index_file = format!("shard-{n:05}.idx");
        write_atomic(&dir.join(&file), &bin)?;
        write_atomic(&dir.join(&index_file), &idx)?;
        total_tokens += off;
        total_docs += g.len() as u64;
        shards.push(ShardInfo {
            file,
            index_file,
            tokens: off,
            docs: g.len() as u64,
            sha256: sha256_hex(&bin),
            index_sha256: sha256_hex(&idx),
        });
    }
    let m = Manifest {
        tokenizer: tokenizer_id.to_string(),
        vocab_size,
        dtype,
        source_sha256: source_sha256.to_string(),
        source_bytes,
        total_tokens,
        total_docs,
        shards,
    };
    write_atomic(&dir.join("manifest.json"), m.to_json().as_bytes())?;
    Ok(m)
}

/// Split `source` (UTF-8) into documents on `delimiter` (the whole file is one document if the delimiter is empty
/// or absent), tokenize each, and write shards plus manifest under `dir`.
pub fn write_corpus(
    dir: &Path,
    source: &[u8],
    delimiter: &str,
    tok: &dyn Tokenizer,
    shard_tokens: usize,
) -> Result<Manifest, String> {
    let text = std::str::from_utf8(source).map_err(|e| format!("input is not UTF-8: {e}"))?;
    let docs: Vec<Vec<u32>> = if delimiter.is_empty() {
        vec![tok.encode(text)]
    } else {
        text.split(delimiter).map(|d| tok.encode(d)).collect()
    };
    write_token_docs(
        dir,
        &docs,
        &tok.id(),
        tok.vocab_size(),
        shard_tokens,
        &sha256_hex(source),
        source.len() as u64,
    )
}

// ---------------------------------------------------------------------------------------------------------------
// JSON (just enough for the manifest)

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[derive(Debug, Clone)]
enum Json {
    Str(String),
    Num(u64),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> Result<(), String> {
        self.ws();
        if self.b.get(self.i) == Some(&c) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("expected {:?} at byte {}", c as char, self.i))
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.eat(b'"')?;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = *self.b.get(self.i).ok_or("unterminated string")?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self.b.get(self.i).ok_or("bad escape")?;
                    self.i += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let h = self.b.get(self.i..self.i + 4).ok_or("bad \\u escape")?;
                            let h = std::str::from_utf8(h).map_err(|_| "bad \\u escape")?;
                            let v = u32::from_str_radix(h, 16).map_err(|_| "bad \\u escape")?;
                            let ch = char::from_u32(v).ok_or("bad \\u escape")?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            self.i += 4;
                        }
                        _ => return Err("unknown escape".into()),
                    }
                }
                c => out.push(c),
            }
        }
        String::from_utf8(out).map_err(|_| "string is not UTF-8".to_string())
    }
    fn value(&mut self) -> Result<Json, String> {
        self.ws();
        match self.b.get(self.i) {
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b'[') => {
                self.i += 1;
                let mut v = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(Json::Arr(v));
                }
                loop {
                    v.push(self.value()?);
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(Json::Arr(v));
                        }
                        _ => return Err("expected , or ] in array".into()),
                    }
                }
            }
            Some(b'{') => {
                self.i += 1;
                let mut v = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(Json::Obj(v));
                }
                loop {
                    let k = self.string()?;
                    self.eat(b':')?;
                    v.push((k, self.value()?));
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(Json::Obj(v));
                        }
                        _ => return Err("expected , or } in object".into()),
                    }
                }
            }
            Some(c) if c.is_ascii_digit() => {
                let s = self.i;
                while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                    self.i += 1;
                }
                std::str::from_utf8(&self.b[s..self.i])
                    .unwrap_or("")
                    .parse::<u64>()
                    .map(Json::Num)
                    .map_err(|e| format!("bad number: {e}"))
            }
            _ => Err(format!("unexpected input at byte {}", self.i)),
        }
    }
}

fn field<'a>(o: &'a [(String, Json)], k: &str) -> Result<&'a Json, String> {
    o.iter()
        .find(|(n, _)| n == k)
        .map(|(_, v)| v)
        .ok_or_else(|| format!("manifest is missing {k:?}"))
}
fn f_str(o: &[(String, Json)], k: &str) -> Result<String, String> {
    match field(o, k)? {
        Json::Str(s) => Ok(s.clone()),
        _ => Err(format!("manifest field {k:?} is not a string")),
    }
}
fn f_num(o: &[(String, Json)], k: &str) -> Result<u64, String> {
    match field(o, k)? {
        Json::Num(n) => Ok(*n),
        _ => Err(format!("manifest field {k:?} is not a number")),
    }
}

impl Manifest {
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut s = String::new();
        s.push_str("{\n");
        s.push_str(&format!("  \"format\": {},\n", esc(FORMAT)));
        s.push_str(&format!("  \"tokenizer\": {},\n", esc(&self.tokenizer)));
        s.push_str(&format!("  \"vocab_size\": {},\n", self.vocab_size));
        s.push_str(&format!("  \"dtype\": {},\n", esc(self.dtype.name())));
        s.push_str("  \"byte_order\": \"little\",\n");
        s.push_str(&format!(
            "  \"source_sha256\": {},\n",
            esc(&self.source_sha256)
        ));
        s.push_str(&format!("  \"source_bytes\": {},\n", self.source_bytes));
        s.push_str(&format!("  \"total_tokens\": {},\n", self.total_tokens));
        s.push_str(&format!("  \"total_docs\": {},\n", self.total_docs));
        s.push_str("  \"shards\": [");
        for (i, sh) in self.shards.iter().enumerate() {
            s.push_str(if i == 0 { "\n" } else { ",\n" });
            s.push_str(&format!(
                "    {{\"file\": {}, \"index_file\": {}, \"tokens\": {}, \"docs\": {}, \"sha256\": {}, \"index_sha256\": {}}}",
                esc(&sh.file),
                esc(&sh.index_file),
                sh.tokens,
                sh.docs,
                esc(&sh.sha256),
                esc(&sh.index_sha256)
            ));
        }
        s.push_str(if self.shards.is_empty() {
            "]\n}\n"
        } else {
            "\n  ]\n}\n"
        });
        s
    }

    pub fn from_json(text: &str) -> Result<Manifest, String> {
        let mut p = P {
            b: text.as_bytes(),
            i: 0,
        };
        let Json::Obj(o) = p.value()? else {
            return Err("manifest is not a JSON object".into());
        };
        p.ws();
        if p.i != p.b.len() {
            return Err("trailing data after manifest".into());
        }
        if f_str(&o, "format")? != FORMAT {
            return Err(format!("unsupported manifest format (want {FORMAT})"));
        }
        let Json::Arr(arr) = field(&o, "shards")? else {
            return Err("manifest field \"shards\" is not an array".into());
        };
        let mut shards = Vec::new();
        for a in arr {
            let Json::Obj(so) = a else {
                return Err("shard entry is not an object".into());
            };
            shards.push(ShardInfo {
                file: f_str(so, "file")?,
                index_file: f_str(so, "index_file")?,
                tokens: f_num(so, "tokens")?,
                docs: f_num(so, "docs")?,
                sha256: f_str(so, "sha256")?,
                index_sha256: f_str(so, "index_sha256")?,
            });
        }
        Ok(Manifest {
            tokenizer: f_str(&o, "tokenizer")?,
            vocab_size: u32::try_from(f_num(&o, "vocab_size")?)
                .map_err(|_| "vocab_size too large")?,
            dtype: Dtype::parse(&f_str(&o, "dtype")?)?,
            source_sha256: f_str(&o, "source_sha256")?,
            source_bytes: f_num(&o, "source_bytes")?,
            total_tokens: f_num(&o, "total_tokens")?,
            total_docs: f_num(&o, "total_docs")?,
            shards,
        })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// reader

/// One loaded, verified shard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shard {
    pub tokens: Vec<u32>,
    /// `docs + 1` offsets into `tokens`.
    pub offsets: Vec<u64>,
}

impl Shard {
    #[must_use]
    pub fn docs(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }
    /// Tokens of document `k`.
    #[must_use]
    pub fn doc(&self, k: usize) -> &[u32] {
        &self.tokens[self.offsets[k] as usize..self.offsets[k + 1] as usize]
    }
}

/// A shard file name must be a plain file name in the manifest's directory.
fn plain_name(n: &str) -> Result<(), String> {
    if n.is_empty() || n.contains('/') || n.contains('\\') || n == ".." || n == "." {
        return Err(format!("manifest file name {n:?} is not a plain file name"));
    }
    Ok(())
}

/// Read `manifest.json` from `dir` (no shard is touched).
pub fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    let p = dir.join("manifest.json");
    let t = std::fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
    Manifest::from_json(&t)
}

fn read_checked(dir: &Path, name: &str, want_sha: &str) -> Result<Vec<u8>, String> {
    plain_name(name)?;
    let p = dir.join(name);
    let b = std::fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
    let got = sha256_hex(&b);
    if got != want_sha {
        return Err(format!(
            "{name}: sha256 mismatch (manifest {want_sha}, file {got})"
        ));
    }
    Ok(b)
}

/// Load shard `i`, verifying the SHA-256 of both files, the byte length against the token count, and the index.
pub fn load_shard(dir: &Path, m: &Manifest, i: usize) -> Result<Shard, String> {
    let info = m.shards.get(i).ok_or_else(|| format!("no shard {i}"))?;
    let bin = read_checked(dir, &info.file, &info.sha256)?;
    let idx = read_checked(dir, &info.index_file, &info.index_sha256)?;
    let w = m.dtype.width();
    if bin.len() as u64 != info.tokens * w as u64 {
        return Err(format!(
            "{}: {} bytes but the manifest says {} tokens of {} bytes",
            info.file,
            bin.len(),
            info.tokens,
            w
        ));
    }
    if idx.len() as u64 != (info.docs + 1) * 8 {
        return Err(format!(
            "{}: wrong length for {} documents",
            info.index_file, info.docs
        ));
    }
    let offsets: Vec<u64> = idx
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap_or([0; 8])))
        .collect();
    if offsets.first() != Some(&0)
        || offsets.last() != Some(&info.tokens)
        || offsets.windows(2).any(|p| p[0] > p[1])
    {
        return Err(format!(
            "{}: boundary index is inconsistent",
            info.index_file
        ));
    }
    let tokens: Vec<u32> = match m.dtype {
        Dtype::U16 => bin
            .chunks_exact(2)
            .map(|c| u32::from(u16::from_le_bytes([c[0], c[1]])))
            .collect(),
        Dtype::U32 => bin
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    };
    if let Some(&bad) = tokens.iter().find(|&&t| t >= m.vocab_size) {
        return Err(format!(
            "{}: token id {bad} outside vocabulary {}",
            info.file, m.vocab_size
        ));
    }
    Ok(Shard { tokens, offsets })
}

/// Verify every shard and the manifest totals. Returns the manifest.
pub fn verify_dir(dir: &Path) -> Result<Manifest, String> {
    let m = read_manifest(dir)?;
    let (mut t, mut d) = (0u64, 0u64);
    for i in 0..m.shards.len() {
        let s = load_shard(dir, &m, i)?;
        t += s.tokens.len() as u64;
        d += s.docs() as u64;
    }
    if t != m.total_tokens || d != m.total_docs {
        return Err(format!(
            "totals disagree: shards hold {t} tokens / {d} docs, manifest says {} / {}",
            m.total_tokens, m.total_docs
        ));
    }
    Ok(m)
}

/// Check that `source` is the file the shards were made from.
pub fn verify_source(m: &Manifest, source: &[u8]) -> Result<(), String> {
    let got = sha256_hex(source);
    if got != m.source_sha256 || source.len() as u64 != m.source_bytes {
        return Err(format!(
            "source does not match the manifest (sha256 {got}, {} bytes)",
            source.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cf_tok_{tag}_{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        d
    }

    const DELIM: &str = "\n---CHUNK---\n";

    fn sample() -> String {
        let docs = [
            "first doc, with ünïcode",
            "second",
            "",
            "third document is a bit longer than the rest",
            "4",
        ];
        let mut s = String::new();
        for d in docs {
            s.push_str(d);
            s.push_str(DELIM);
        }
        s
    }

    #[test]
    fn sha256_hex_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn round_trip_bytes_documents_and_manifest() {
        let dir = tmp("rt");
        let src = sample();
        let m = write_corpus(&dir, src.as_bytes(), DELIM, &ByteTokenizer, 30).unwrap();
        assert_eq!(m.dtype, Dtype::U16);
        assert_eq!(m.tokenizer, "byte-256-v1");
        assert_eq!(m.total_docs, 4, "the empty document is skipped");
        assert!(m.shards.len() >= 2, "30-token shards split these documents");
        // documents are never split, and only an over-long document may exceed the shard size
        for s in &m.shards {
            assert!(s.tokens <= 30 || s.docs == 1, "{s:?}");
        }
        let back = read_manifest(&dir).unwrap();
        assert_eq!(back, m);
        let verified = verify_dir(&dir).unwrap();
        assert_eq!(verified.total_tokens, m.total_tokens);
        verify_source(&m, src.as_bytes()).unwrap();
        assert!(verify_source(&m, b"other").is_err());

        let mut got: Vec<Vec<u8>> = Vec::new();
        for i in 0..m.shards.len() {
            let sh = load_shard(&dir, &m, i).unwrap();
            for k in 0..sh.docs() {
                got.push(ByteTokenizer.decode(sh.doc(k)).unwrap());
            }
        }
        let want: Vec<Vec<u8>> = src
            .split(DELIM)
            .filter(|d| !d.is_empty())
            .map(|d| d.as_bytes().to_vec())
            .collect();
        assert_eq!(got, want);
        let total: usize = want.iter().map(Vec::len).sum();
        assert_eq!(m.total_tokens as usize, total);
        // raw bytes on disk are little-endian u16
        let raw = std::fs::read(dir.join(&m.shards[0].file)).unwrap();
        assert_eq!(raw[0], src.as_bytes()[0]);
        assert_eq!(raw[1], 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn one_big_document_gets_its_own_shard_and_no_delimiter_means_one_document() {
        let dir = tmp("big");
        let m = write_corpus(&dir, "x".repeat(100).as_bytes(), "", &ByteTokenizer, 10).unwrap();
        assert_eq!((m.shards.len(), m.total_docs, m.total_tokens), (1, 1, 100));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flipped_byte_in_a_shard_is_caught() {
        let dir = tmp("flip");
        let m = write_corpus(&dir, sample().as_bytes(), DELIM, &ByteTokenizer, 30).unwrap();
        let p = dir.join(&m.shards[0].file);
        let mut b = std::fs::read(&p).unwrap();
        b[3] ^= 0x01;
        std::fs::write(&p, &b).unwrap();
        let e = verify_dir(&dir).unwrap_err();
        assert!(e.contains("sha256 mismatch"), "{e}");
        assert!(load_shard(&dir, &m, 0).is_err());
        // the untouched shards still load
        assert!(load_shard(&dir, &m, 1).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flipped_byte_in_an_index_or_a_changed_manifest_is_caught() {
        let dir = tmp("flip2");
        let m = write_corpus(&dir, sample().as_bytes(), DELIM, &ByteTokenizer, 30).unwrap();
        let p = dir.join(&m.shards[0].index_file);
        let mut b = std::fs::read(&p).unwrap();
        b[8] ^= 0x04;
        std::fs::write(&p, &b).unwrap();
        assert!(verify_dir(&dir).unwrap_err().contains("sha256 mismatch"));
        b[8] ^= 0x04;
        std::fs::write(&p, &b).unwrap();
        verify_dir(&dir).unwrap();

        // lying about the token count
        let mut lie = m.clone();
        lie.shards[0].tokens += 1;
        assert!(load_shard(&dir, &lie, 0).is_err());
        let mut lie = m.clone();
        lie.total_tokens += 1;
        std::fs::write(dir.join("manifest.json"), lie.to_json()).unwrap();
        assert!(verify_dir(&dir).unwrap_err().contains("totals disagree"));
        // a manifest naming a path outside the directory is refused
        let mut esc_m = m.clone();
        esc_m.shards[0].file = "../evil.bin".into();
        assert!(load_shard(&dir, &esc_m, 0)
            .unwrap_err()
            .contains("plain file name"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncated_shard_is_caught() {
        let dir = tmp("trunc");
        let m = write_corpus(&dir, sample().as_bytes(), DELIM, &ByteTokenizer, 30).unwrap();
        let p = dir.join(&m.shards[0].file);
        let b = std::fs::read(&p).unwrap();
        std::fs::write(&p, &b[..b.len() - 2]).unwrap();
        assert!(verify_dir(&dir).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn large_vocabulary_uses_u32() {
        let dir = tmp("u32");
        let docs = vec![vec![1u32, 70_000, 65_535, 65_536], vec![99_999, 0]];
        let m = write_token_docs(&dir, &docs, "toy-100k", 100_000, 4, "srcsha", 7).unwrap();
        assert_eq!(m.dtype, Dtype::U32);
        assert_eq!(m.shards.len(), 2);
        let raw = std::fs::read(dir.join(&m.shards[0].file)).unwrap();
        assert_eq!(raw.len(), 16);
        assert_eq!(&raw[4..8], &70_000u32.to_le_bytes());
        let s0 = load_shard(&dir, &m, 0).unwrap();
        assert_eq!(s0.doc(0), &docs[0][..]);
        assert_eq!(load_shard(&dir, &m, 1).unwrap().doc(0), &docs[1][..]);
        // 65536 ids still fit u16; 65537 do not
        assert_eq!(Dtype::for_vocab(65_536), Dtype::U16);
        assert_eq!(Dtype::for_vocab(65_537), Dtype::U32);
        // an id outside the vocabulary is refused at write time
        assert!(write_token_docs(&dir, &[vec![5]], "t", 5, 10, "s", 0).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn manifest_json_round_trips_with_awkward_strings() {
        let m = Manifest {
            tokenizer: "tok \"quoted\" \\ back\nline é".into(),
            vocab_size: 256,
            dtype: Dtype::U16,
            source_sha256: "ab".into(),
            source_bytes: 12,
            total_tokens: 0,
            total_docs: 0,
            shards: vec![],
        };
        assert_eq!(Manifest::from_json(&m.to_json()).unwrap(), m);
        assert!(Manifest::from_json("{}").is_err());
        assert!(Manifest::from_json("[]").is_err());
        assert!(Manifest::from_json(&(m.to_json() + "x")).is_err());
        assert!(write_token_docs(&tmp("zero"), &[], "t", 256, 0, "s", 0).is_err());
    }

    #[test]
    fn empty_input_writes_an_empty_verified_manifest() {
        let dir = tmp("empty");
        let m = write_corpus(&dir, b"", DELIM, &ByteTokenizer, 10).unwrap();
        assert!(m.shards.is_empty());
        verify_dir(&dir).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }
}
