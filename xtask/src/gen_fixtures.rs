//! `cargo xtask gen-fixtures`: write a fixture data dir that looks like `data/raw/`.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Args;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::manifest::{FileEntry, Manifest};

/// The file name and source id used by `data/sources.toml` for the kaikki dump.
const KAIKKI_FILE: &str = "kaikki-es-en.jsonl.gz";
const KAIKKI_ID: &str = "kaikki-raw";
/// A fixed timestamp keeps the generated manifest reproducible.
const FETCHED_AT_UNIX: u64 = 1_700_000_000;

#[derive(Args)]
pub struct GenFixturesArgs {
    /// Directory to write `kaikki-es-en.jsonl.gz` and `manifest.toml` into (created if missing).
    #[arg(long)]
    out: PathBuf,
    /// Also append this many synthetic Spanish entries.
    #[arg(long)]
    synthetic: Option<usize>,
    /// Seed for the synthetic entries.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn run(args: &GenFixturesArgs) -> Result<()> {
    fs::create_dir_all(&args.out).with_context(|| format!("creating {}", args.out.display()))?;
    let lines = fixtures::kaikki::fixture_lines(args.synthetic.map(|n| (n, args.seed)));

    // Stats as `xtask fetch` would count them for the kaikki-es-en filter.
    let (mut lines_read, mut lines_kept, mut parse_errors) = (0u64, 0u64, 0u64);
    for line in lines.iter().filter(|l| !l.trim().is_empty()) {
        lines_read += 1;
        match serde_json::from_str::<Value>(line) {
            Ok(v) if matches!(v["lang_code"].as_str(), Some("es" | "en")) => lines_kept += 1,
            Ok(_) => {}
            Err(_) => parse_errors += 1,
        }
    }

    let path = args.out.join(KAIKKI_FILE);
    fixtures::kaikki::write_jsonl_gz(lines, &path)
        .with_context(|| format!("writing {}", path.display()))?;
    let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let sha256 = hex(&Sha256::digest(&data));
    let bytes = data.len() as u64;

    let mut manifest = Manifest::default();
    manifest.upsert(FileEntry {
        id: KAIKKI_ID.into(),
        url: "fixture".into(),
        file: KAIKKI_FILE.into(),
        fetched_at_unix: FETCHED_AT_UNIX,
        last_modified: None,
        upstream_sha256: sha256.clone(),
        upstream_bytes: bytes,
        sha256,
        bytes,
        filter: Some("kaikki-es-en".into()),
        lines_read: Some(lines_read),
        lines_kept: Some(lines_kept),
        parse_errors: Some(parse_errors),
        translations_dropped: Some(0),
    });
    manifest.save(&args.out.join("manifest.toml"))?;

    println!(
        "wrote {KAIKKI_FILE} ({lines_read} lines, {lines_kept} kept, {parse_errors} parse errors) and manifest.toml in {}",
        args.out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_gz_and_manifest() {
        let dir = std::env::temp_dir().join(format!("xtask-genfix-{}", std::process::id()));
        let args = GenFixturesArgs {
            out: dir.clone(),
            synthetic: Some(20),
            seed: 3,
        };
        run(&args).unwrap();
        let m = Manifest::load(&dir.join("manifest.toml")).unwrap();
        assert_eq!(m.files.len(), 1);
        let f = &m.files[0];
        assert_eq!(f.url, "fixture");
        assert_eq!(f.file, KAIKKI_FILE);
        assert_eq!(f.bytes, fs::metadata(dir.join(KAIKKI_FILE)).unwrap().len());
        assert_eq!(f.parse_errors, Some(1));
        // Same args, same bytes.
        let before = fs::read(dir.join(KAIKKI_FILE)).unwrap();
        run(&args).unwrap();
        assert_eq!(before, fs::read(dir.join(KAIKKI_FILE)).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }
}
