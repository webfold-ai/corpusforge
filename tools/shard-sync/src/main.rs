//! Reconcile verified tokshard content inventories. Results are hints, not
//! publication authority; manifests and original SHA-256 remain authoritative.
#[allow(dead_code)]
#[path = "../../../src/tokshard.rs"]
mod tokshard;
use apeiron::map::hashtrinity::crypto::sha256;
use negentropy::{Id, Negentropy, NegentropyStorageVector};
use std::{collections::BTreeSet, path::Path, time::Instant};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MAX_IDS: usize = 2_000_000;
const FRAME: u64 = 65536;
const MAX_ROUNDS: usize = 1024;
fn id(hex: &str) -> Result<[u8; 32]> {
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid canonical SHA-256".into());
    }
    let mut out = [0; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    Ok(out)
}
fn checked_manifest(dir: &Path) -> Result<tokshard::Manifest> {
    let manifest = std::fs::symlink_metadata(dir.join("manifest.json"))?;
    if !manifest.is_file() || manifest.len() > 16 * 1024 * 1024 {
        return Err("manifest bound".into());
    }
    let m = tokshard::read_manifest(dir)?;
    if m.shards.len() > MAX_IDS / 2 {
        return Err("inventory limit".into());
    }
    for s in &m.shards {
        for name in [&s.file, &s.index_file] {
            if !name.starts_with("shard-")
                || name.contains(['/', '\\'])
                || !(name.ends_with(".bin") || name.ends_with(".idx"))
            {
                return Err("shard name".into());
            }
            let meta = std::fs::symlink_metadata(dir.join(name))?;
            if !meta.is_file() || meta.len() > 64 * 1024 * 1024 {
                return Err("shard extent bound".into());
            }
        }
    }
    Ok(tokshard::verify_dir(dir)?)
}
fn inventory(dir: &Path) -> Result<BTreeSet<[u8; 32]>> {
    let m = checked_manifest(dir)?;
    if m.shards.len() > MAX_IDS / 2 {
        return Err("inventory limit".into());
    }
    let mut ids = BTreeSet::new();
    for s in m.shards {
        ids.insert(id(&s.sha256)?);
        ids.insert(id(&s.index_sha256)?);
    }
    Ok(ids)
}
fn storage(ids: &BTreeSet<[u8; 32]>) -> Result<NegentropyStorageVector> {
    if ids.len() > MAX_IDS {
        return Err("inventory limit".into());
    }
    let mut s = NegentropyStorageVector::new();
    for i in ids {
        s.insert(0, Id::from_slice(i)?)?;
    }
    s.seal()?;
    Ok(s)
}
struct Delta {
    have: Vec<Id>,
    need: Vec<Id>,
    wire: usize,
    rounds: usize,
}
fn reconcile(a: &NegentropyStorageVector, b: &NegentropyStorageVector) -> Result<Delta> {
    let mut client = Negentropy::borrowed(a, FRAME)?;
    let mut server = Negentropy::borrowed(b, FRAME)?;
    let mut query = client.initiate()?;
    let mut d = Delta {
        have: Vec::new(),
        need: Vec::new(),
        wire: 0,
        rounds: 0,
    };
    for _ in 0..MAX_ROUNDS {
        if query.len() > FRAME as usize {
            return Err("frame limit".into());
        }
        let response = server.reconcile(&query)?;
        if response.len() > FRAME as usize {
            return Err("frame limit".into());
        }
        d.wire += query.len() + response.len();
        d.rounds += 1;
        match client.reconcile_with_ids(&response, &mut d.have, &mut d.need)? {
            Some(q) => query = q,
            None => return Ok(d),
        }
    }
    Err("round limit".into())
}
fn fixture(dir: &Path, changed: bool, small: bool) -> Result<()> {
    let mut docs: Vec<String> = (0..if small { 32 } else { 64 })
        .map(|i| {
            (0..65536)
                .map(|j| char::from(b'a' + ((i + j) % 26) as u8))
                .collect()
        })
        .collect();
    if changed {
        docs[25].replace_range(0..1, "Z");
    }
    let source = docs.join("\n---CHUNK---\n");
    tokshard::write_corpus(
        dir,
        source.as_bytes(),
        "\n---CHUNK---\n",
        &tokshard::ByteTokenizer,
        if small { 262144 } else { 524288 },
    )?;
    Ok(())
}
/// Optional transport chunk plan; canonical tokshard bytes and IDs do not change.
const CHUNK_FILE_LIMIT: u64 = 64 * 1024 * 1024;
fn content_chunks(data: &[u8]) -> Vec<(usize, usize, [u8; 32])> {
    if data.is_empty() {
        return Vec::new();
    }
    fastcdc::v2020::FastCDC::new(data, 16384, 65536, 262144)
        .map(|c| (c.offset, c.length, sha256(&data[c.offset..c.offset + c.length])))
        .collect()
}
fn hex_digest(value: &[u8; 32]) -> String {
    value.iter().map(|b| format!("{b:02x}")).collect()
}
fn chunk_plan(path: &Path) -> Result<()> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > CHUNK_FILE_LIMIT {
        return Err("chunk plan input bound".into());
    }
    let mut data = Vec::new();
    file.take(CHUNK_FILE_LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > CHUNK_FILE_LIMIT || data.len() as u64 != metadata.len() {
        return Err("chunk plan extent changed".into());
    }
    let chunks = content_chunks(&data);
    // Ordered offsets are essential: reconciliation sets cannot reconstruct a file.
    let mut at = 0usize;
    for (offset, length, _) in &chunks {
        if *offset != at || *length == 0 || *length > 262144 {
            return Err("chunk plan coverage".into());
        }
        at = at.checked_add(*length).ok_or("chunk extent overflow")?;
    }
    if at != data.len() {
        return Err("chunk plan coverage".into());
    }
    println!("fastcdc-v2020-4.0.1 16384 65536 262144 {} {}", data.len(), hex_digest(&sha256(&data)));
    for (offset, length, digest) in chunks {
        println!("{offset} {length} {}", hex_digest(&digest));
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    match args.as_slice() {
        [_, cmd, dir, mode] if cmd=="bench-fixture" && mode=="--tiny" => {
            tokshard::write_corpus(Path::new(dir),b"one test document\n---CHUNK---\nsecond test document","\n---CHUNK---\n",&tokshard::ByteTokenizer,1024)?;
        }
        [_, cmd, dir] if cmd == "verify" => {
            checked_manifest(Path::new(dir))?;
            println!("verified");
        }
        [_,cmd,dir] if cmd=="bench-fixture" => fixture(Path::new(dir),false,false)?,
        [_,cmd,dir,changed] if cmd=="bench-fixture" && changed=="--changed" => fixture(Path::new(dir),true,false)?,
        [_,cmd,dir,mode] if cmd=="bench-fixture" && (mode=="--publish" || mode=="--publish-changed") => fixture(Path::new(dir),mode=="--publish-changed",true)?,
        [_, cmd, path] if cmd == "chunk-plan" => chunk_plan(Path::new(path))?,
        [_,cmd] if cmd=="bench-chunk" => {
            let mut source=Vec::with_capacity(16*1024*1024);
            for i in 0u64..(16*1024*1024/32){source.extend_from_slice(&sha256(&i.to_le_bytes()));}
            let mut changed=source.clone();changed.splice(100_000..100_000,b"inserted preamble".iter().copied());
            for mode in ["fixed","fastcdc"] {
                let split=|data:&[u8]|->Vec<(usize,[u8;32])>{
                    if mode=="fixed" {data.chunks(65536).map(|b|(b.len(),sha256(b))).collect()}
                    else {content_chunks(data).into_iter().map(|(_,len,digest)|(len,digest)).collect()}
                };
                let t=Instant::now();let a=split(&source);let b=split(&changed);let elapsed=t.elapsed();
                assert_eq!(a.iter().map(|x|x.0).sum::<usize>(),source.len());
                assert_eq!(b.iter().map(|x|x.0).sum::<usize>(),changed.len());
                let ids:BTreeSet<_>=a.iter().map(|x|x.1).collect();
                let new_bytes:usize=b.iter().filter(|x|!ids.contains(&x.1)).map(|x|x.0).sum();
                println!("{{\"mode\":\"{mode}\",\"original_bytes\":{},\"changed_bytes\":{},\"new_chunk_bytes\":{new_bytes},\"chunks\":{},\"hash_and_split_ms\":{}}}",source.len(),changed.len(),b.len(),elapsed.as_secs_f64()*1000.);
            }
        }
        [_, cmd, dir, output, executable] if cmd == "index" => {
            use std::io::Write;
            use std::process::{Command, Stdio};
            // The existing verifier authenticates source bytes before index creation.
            let ids = inventory(Path::new(dir))?;
            let mut child = Command::new(executable)
                .arg("build").arg(output).stdin(Stdio::piped()).spawn()?;
            let result = (|| -> Result<()> {
                let mut input = child.stdin.take().ok_or("missing index input")?;
                for id in ids {
                    for byte in id { write!(input, "{byte:02x}")?; }
                    writeln!(input)?;
                }
                Ok(())
            })();
            let status = child.wait()?;
            result?;
            if !status.success() { return Err("wirefold inventory build failed".into()); }
        }
        [_, cmd, a, b] if cmd == "diff" => {
            let a = inventory(Path::new(a))?;
            let b = inventory(Path::new(b))?;
            let d = reconcile(&storage(&a)?, &storage(&b)?)?;
            for x in d.have {
                println!(
                    "local-only {}",
                    x.as_bytes()
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
            }
            for x in d.need {
                println!(
                    "remote-only {}",
                    x.as_bytes()
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
            }
            eprintln!("wire_bytes={} rounds={}", d.wire, d.rounds);
        }
        [_, cmd, n, k] if cmd == "bench" => {
            let n: usize = n.parse()?;
            let k: usize = k.parse()?;
            if n > MAX_IDS || k > n {
                return Err("invalid benchmark size".into());
            }
            let t = Instant::now();
            let a: BTreeSet<_> = (0..n).map(|i| sha256(&(i as u64).to_le_bytes())).collect();
            let b: BTreeSet<_> = (k..n + k)
                .map(|i| sha256(&(i as u64).to_le_bytes()))
                .collect();
            let sa = storage(&a)?;
            let sb = storage(&b)?;
            let prep = t.elapsed();
            let t = Instant::now();
            let d = reconcile(&sa, &sb)?;
            let sync = t.elapsed();
            let have: BTreeSet<_> = d.have.iter().map(|i| *i.as_bytes()).collect();
            let need: BTreeSet<_> = d.need.iter().map(|i| *i.as_bytes()).collect();
            assert_eq!(have, a.difference(&b).copied().collect());
            assert_eq!(need, b.difference(&a).copied().collect());
            println!("{{\"ids_per_peer\":{n},\"changed_per_peer\":{k},\"full_id_bytes\":{},\"wire_bytes\":{},\"rounds\":{},\"prepare_ms\":{},\"reconcile_ms\":{}}}",64*n,d.wire,d.rounds,prep.as_secs_f64()*1000.,sync.as_secs_f64()*1000.);
        }
        _ => {
            return Err(
                "usage: shard-sync verify DIR | index DIR NEW_INDEX_DIR WIREFOLD_INVENTORY | diff LOCAL REMOTE | bench N K | bench-fixture DIR | bench-chunk | chunk-plan FILE"
                    .into(),
            )
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chunk_plan_tiles_and_reuses_after_insertion() {
        let data: Vec<u8> = (0u64..32768).flat_map(|n| sha256(&n.to_le_bytes())).collect();
        let mut changed = data.clone();
        changed.splice(100000..100000, b"inserted".iter().copied());
        let a = content_chunks(&data);
        let b = content_chunks(&changed);
        let ids: BTreeSet<_> = a.iter().map(|c| c.2).collect();
        assert!(b.iter().any(|c| ids.contains(&c.2)));
        let mut end = 0;
        for (offset, length, hash) in b {
            assert_eq!(offset, end);
            end += length;
            assert_eq!(sha256(&changed[offset..end]), hash);
        }
        assert_eq!(end, changed.len());
        assert!(content_chunks(&[]).is_empty());
    }

    #[test]
    fn exact_set_diff() {
        let a = BTreeSet::from([sha256(b"a"), sha256(b"b")]);
        let b = BTreeSet::from([sha256(b"b"), sha256(b"c")]);
        let d = reconcile(&storage(&a).unwrap(), &storage(&b).unwrap()).unwrap();
        assert_eq!(d.have, vec![Id::from_slice(&sha256(b"a")).unwrap()]);
        assert_eq!(d.need, vec![Id::from_slice(&sha256(b"c")).unwrap()]);
        let same = reconcile(&storage(&a).unwrap(), &storage(&a).unwrap()).unwrap();
        assert!(same.have.is_empty() && same.need.is_empty());
    }
}
