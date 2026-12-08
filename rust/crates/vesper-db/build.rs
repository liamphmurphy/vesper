//! Embeds server/migrations/*.sql (the goose migrations the Go server also
//! embeds) as a sorted `&[EmbeddedMigration]` in `$OUT_DIR/migrations.rs`.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let dir = manifest.join("../../../server/migrations").canonicalize()?;
    println!("cargo:rerun-if-changed={}", dir.display());

    // Version -> (file name, absolute path). goose's NumericComponent: the
    // digits before the first '_' must parse as an int64 > 0.
    let mut found: BTreeMap<i64, (String, PathBuf)> = BTreeMap::new();
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("sql") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("migration file name is not UTF-8")?
            .to_owned();
        println!("cargo:rerun-if-changed={}", path.display());
        let (prefix, _) = name
            .split_once('_')
            .ok_or_else(|| format!("{name}: no filename separator '_' found"))?;
        let version: i64 = prefix
            .parse()
            .map_err(|e| format!("{name}: failed to parse version: {e}"))?;
        if version < 1 {
            return Err(format!("{name}: migration version must be greater than zero").into());
        }
        if let Some((prev, _)) = found.insert(version, (name.clone(), path)) {
            return Err(format!("version {version} is used by both {prev} and {name}").into());
        }
    }

    let mut out = String::from("&[\n");
    for (version, (name, path)) in &found {
        let path = path.to_str().ok_or("migration path is not UTF-8")?;
        writeln!(
            out,
            "    EmbeddedMigration {{ version: {version}, name: {name:?}, sql: include_str!({path:?}) }},"
        )?;
    }
    out.push(']');
    let out_dir = PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(out_dir.join("migrations.rs"), out)?;
    Ok(())
}
