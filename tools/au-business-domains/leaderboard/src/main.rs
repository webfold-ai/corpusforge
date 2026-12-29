use au_retrievability_snapshot::{pack, InputRow, MAX_OBJECT, MAX_ROWS};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 5 {
        return Err("usage: au-retrievability-snapshot INPUT.ndjson OUT SOURCE PROFILE".into());
    }
    let mut rows = Vec::new();
    for row in BufReader::new(fs::File::open(&args[1])?).lines() {
        let row = row?;
        if row.len() > MAX_OBJECT || rows.len() >= MAX_ROWS {
            return Err("row or input cap exceeded".into());
        }
        if !row.trim().is_empty() {
            rows.push(serde_json::from_str::<InputRow>(&row)?);
        }
    }
    let (m, objects) = pack(rows, &args[3], &args[4])?;
    let out = PathBuf::from(&args[2]);
    let root = out.join("snapshots").join(&m.snapshot);
    if root.exists() {
        return Err("immutable snapshot already exists; use a fresh output directory".into());
    }
    fs::create_dir_all(&root)?;
    for (key, bytes) in objects {
        let path = root.join(&key);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    fs::write(root.join("manifest.json"), serde_json::to_vec(&m)?)?;
    // A publisher uploads and verifies every object first. Only then promote this pointer.
    fs::write(
        out.join("latest.json"),
        serde_json::to_vec(&serde_json::json!({"schema":m.schema,"snapshot":m.snapshot}))?,
    )?;
    println!("{}", serde_json::to_string(&m)?);
    Ok(())
}
