//! `cargo xtask gen-fixtures`: write a fixture data dir that looks like `data/raw/`: the kaikki
//! JSONL, the OEWN XML and a manifest describing both.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Args;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::manifest::{FileEntry, Manifest};

/// The file name and source id used by `data/sources.toml` for the kaikki dump.
const KAIKKI_FILE: &str = "kaikki-es-en.jsonl.gz";
const KAIKKI_ID: &str = "kaikki-raw";
/// The same for the Open English WordNet release.
const OEWN_FILE: &str = "english-wordnet-2025.xml.gz";
const OEWN_ID: &str = "oewn";
/// A fixed timestamp keeps the generated manifest reproducible.
const FETCHED_AT_UNIX: u64 = 1_700_000_000;

#[derive(Args)]
pub struct GenFixturesArgs {
    /// Directory to write `kaikki-es-en.jsonl.gz`, `english-wordnet-2025.xml.gz` and
    /// `manifest.toml` into (created if missing).
    #[arg(long)]
    out: PathBuf,
    /// Also append this many synthetic entries (65% English, 35% Spanish).
    #[arg(long)]
    synthetic: Option<usize>,
    /// Seed for the synthetic entries.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 (lowercase hex) and size of a file.
fn digest(path: &Path) -> Result<(String, u64)> {
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok((hex(&Sha256::digest(&data)), data.len() as u64))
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
    let mut manifest = Manifest::default();
    let (sha256, bytes) = digest(&path)?;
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

    // The OEWN file is stored as downloaded (no filter), so it has no line counts.
    let oewn_path = args.out.join(OEWN_FILE);
    fixtures::wordnet::write_xml_gz(&fixtures::wordnet::oewn_corpus(), &oewn_path)
        .with_context(|| format!("writing {}", oewn_path.display()))?;
    let (sha256, bytes) = digest(&oewn_path)?;
    manifest.upsert(FileEntry {
        id: OEWN_ID.into(),
        url: "fixture".into(),
        file: OEWN_FILE.into(),
        fetched_at_unix: FETCHED_AT_UNIX,
        last_modified: None,
        upstream_sha256: sha256.clone(),
        upstream_bytes: bytes,
        sha256,
        bytes,
        filter: None,
        lines_read: None,
        lines_kept: None,
        parse_errors: None,
        translations_dropped: None,
    });
    manifest.save(&args.out.join("manifest.toml"))?;

    println!(
        "wrote {KAIKKI_FILE} ({lines_read} lines, {lines_kept} kept, {parse_errors} parse errors), {OEWN_FILE} and manifest.toml in {}",
        args.out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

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
        assert_eq!(m.files.len(), 2);
        let f = &m.files[0];
        assert_eq!(f.url, "fixture");
        assert_eq!(f.file, KAIKKI_FILE);
        assert_eq!(f.bytes, fs::metadata(dir.join(KAIKKI_FILE)).unwrap().len());
        assert_eq!(f.parse_errors, Some(1));
        // The OEWN file: gzip of the corpus, listed in the manifest like a plain download.
        let o = &m.files[1];
        assert_eq!((o.id.as_str(), o.file.as_str()), (OEWN_ID, OEWN_FILE));
        assert_eq!(o.bytes, fs::metadata(dir.join(OEWN_FILE)).unwrap().len());
        assert_eq!(o.sha256, o.upstream_sha256);
        assert_eq!(o.filter, None);
        let mut xml = String::new();
        flate2::read::GzDecoder::new(fs::File::open(dir.join(OEWN_FILE)).unwrap())
            .read_to_string(&mut xml)
            .unwrap();
        assert_eq!(xml, fixtures::wordnet::oewn_corpus());
        // Same args, same bytes.
        let before = (
            fs::read(dir.join(KAIKKI_FILE)).unwrap(),
            fs::read(dir.join(OEWN_FILE)).unwrap(),
            fs::read(dir.join("manifest.toml")).unwrap(),
        );
        run(&args).unwrap();
        assert_eq!(before.0, fs::read(dir.join(KAIKKI_FILE)).unwrap());
        assert_eq!(before.1, fs::read(dir.join(OEWN_FILE)).unwrap());
        assert_eq!(before.2, fs::read(dir.join("manifest.toml")).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }
}
