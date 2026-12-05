//! `cargo xtask gen-fixtures`: write a fixture data dir that looks like `data/raw/`: the kaikki
//! JSONL, the OEWN XML and a manifest describing both.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use sha2::{Digest, Sha256};

use updater::{FileEntry, Manifest, Source, Sources};

/// Source ids in `data/sources.toml` (the importer's contract); the file names come from there.
const KAIKKI_ID: &str = "kaikki-raw";
const OEWN_ID: &str = "oewn";
/// A fixed timestamp keeps the generated manifest reproducible.
const FETCHED_AT_UNIX: u64 = 1_700_000_000;

#[derive(Args)]
pub struct GenFixturesArgs {
    /// Directory to write the kaikki JSONL, the OEWN XML and `manifest.toml` into (created if
    /// missing). File names are those of `data/sources.toml`.
    #[arg(long)]
    out: PathBuf,
    /// Also append this many synthetic entries (65% English, 35% Spanish).
    #[arg(long)]
    synthetic: Option<usize>,
    /// Seed for the synthetic entries.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Overwrite the files in `--out` even if it already holds a `manifest.toml` (for example
    /// the real dumps in `data/raw/`).
    #[arg(long)]
    force: bool,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 (lowercase hex) and size of a file, read in chunks.
fn digest(path: &Path) -> Result<(String, u64)> {
    let mut file = fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let (mut hasher, mut bytes, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("reading {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        bytes += n as u64;
    }
    Ok((hex(&hasher.finalize()), bytes))
}

/// Writes `path` through `<path>.tmp` and a rename, so it is never half-written; the temp file
/// is removed if `write` fails.
fn write_atomic(path: &Path, write: impl FnOnce(&Path) -> io::Result<()>) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let res = write(&tmp).and_then(|()| fs::rename(&tmp, path));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.with_context(|| format!("writing {}", path.display()))
}

fn source<'a>(sources: &'a Sources, id: &str) -> Result<&'a Source> {
    sources
        .sources
        .iter()
        .find(|s| s.id == id)
        .with_context(|| format!("source `{id}` is missing from data/sources.toml"))
}

/// A manifest entry for a generated file. The fixtures are not run through the download filter,
/// so no filter and no line counts are recorded.
fn entry(source: &Source, path: &Path) -> Result<FileEntry> {
    let (sha256, bytes) = digest(path)?;
    Ok(FileEntry {
        id: source.id.clone(),
        url: "fixture".into(),
        file: source.file.clone(),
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
    })
}

pub fn run(args: &GenFixturesArgs) -> Result<()> {
    let sources = Sources::embedded();
    let kaikki = source(&sources, KAIKKI_ID)?;
    let oewn = source(&sources, OEWN_ID)?;
    let manifest_path = args.out.join("manifest.toml");
    if manifest_path.exists() && !args.force {
        bail!(
            "{} already exists: refusing to overwrite a data directory (use --force)",
            manifest_path.display()
        );
    }
    fs::create_dir_all(&args.out).with_context(|| format!("creating {}", args.out.display()))?;
    let lines = fixtures::kaikki::fixture_lines(args.synthetic.map(|n| (n, args.seed)));
    let line_count = lines.len();

    // The manifest goes last, so a crash never leaves one describing files that are not there.
    let kaikki_path = args.out.join(&kaikki.file);
    write_atomic(&kaikki_path, |tmp| {
        fixtures::kaikki::write_jsonl_gz(lines, tmp)
    })?;
    let oewn_path = args.out.join(&oewn.file);
    write_atomic(&oewn_path, |tmp| {
        fixtures::wordnet::write_xml_gz(&fixtures::wordnet::oewn_corpus(), tmp)
    })?;
    let mut manifest = Manifest::default();
    manifest.upsert(entry(kaikki, &kaikki_path)?);
    manifest.upsert(entry(oewn, &oewn_path)?);
    manifest.save(&manifest_path)?;

    println!(
        "wrote {} ({line_count} lines, unfiltered), {} and manifest.toml in {}",
        kaikki.file,
        oewn.file,
        args.out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A scratch directory removed on drop (also when a test panics).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("xtask-genfix-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn args(dir: &TempDir, force: bool) -> GenFixturesArgs {
        GenFixturesArgs {
            out: dir.0.clone(),
            synthetic: Some(20),
            seed: 3,
            force,
        }
    }

    fn names() -> (String, String) {
        let sources = Sources::embedded();
        (
            source(&sources, KAIKKI_ID).unwrap().file.clone(),
            source(&sources, OEWN_ID).unwrap().file.clone(),
        )
    }

    #[test]
    fn writes_gz_and_an_honest_manifest() {
        let tmp = TempDir::new("write");
        let dir = &tmp.0;
        let (kaikki_file, oewn_file) = names();
        run(&args(&tmp, false)).unwrap();
        let m = Manifest::load(&dir.join("manifest.toml")).unwrap();
        assert_eq!(m.files.len(), 2);
        let f = &m.files[0];
        assert_eq!(f.url, "fixture");
        assert_eq!(f.file, kaikki_file);
        assert_eq!(f.bytes, fs::metadata(dir.join(&kaikki_file)).unwrap().len());
        // The file is not run through the download filter, so the manifest does not claim it.
        assert_eq!(
            (
                f.filter.as_deref(),
                f.lines_read,
                f.lines_kept,
                f.parse_errors
            ),
            (None, None, None, None)
        );
        // The OEWN file: gzip of the corpus, listed in the manifest like a plain download.
        let o = &m.files[1];
        assert_eq!(
            (o.id.as_str(), o.file.as_str()),
            (OEWN_ID, oewn_file.as_str())
        );
        assert_eq!(o.bytes, fs::metadata(dir.join(&oewn_file)).unwrap().len());
        assert_eq!(o.sha256, o.upstream_sha256);
        let mut xml = String::new();
        flate2::read::GzDecoder::new(fs::File::open(dir.join(&oewn_file)).unwrap())
            .read_to_string(&mut xml)
            .unwrap();
        assert_eq!(xml, fixtures::wordnet::oewn_corpus());
        // No temp files are left behind.
        assert!(
            fs::read_dir(dir).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp"))
        );
        // Same args (with --force, as the manifest exists now), same bytes.
        let before = (
            fs::read(dir.join(&kaikki_file)).unwrap(),
            fs::read(dir.join(&oewn_file)).unwrap(),
            fs::read(dir.join("manifest.toml")).unwrap(),
        );
        run(&args(&tmp, true)).unwrap();
        assert_eq!(before.0, fs::read(dir.join(&kaikki_file)).unwrap());
        assert_eq!(before.1, fs::read(dir.join(&oewn_file)).unwrap());
        assert_eq!(before.2, fs::read(dir.join("manifest.toml")).unwrap());
    }

    #[test]
    fn refuses_to_overwrite_a_directory_with_a_manifest_unless_forced() {
        let tmp = TempDir::new("refuse");
        let dir = &tmp.0;
        let (kaikki_file, _) = names();
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("manifest.toml"), "# real data\n").unwrap();
        fs::write(dir.join(&kaikki_file), b"real dump").unwrap();
        let err = run(&args(&tmp, false)).unwrap_err().to_string();
        assert!(err.contains("--force"), "{err}");
        assert_eq!(fs::read(dir.join(&kaikki_file)).unwrap(), b"real dump");
        assert_eq!(
            fs::read_to_string(dir.join("manifest.toml")).unwrap(),
            "# real data\n"
        );
        run(&args(&tmp, true)).unwrap();
        assert_ne!(fs::read(dir.join(&kaikki_file)).unwrap(), b"real dump");
    }

    #[test]
    fn a_failed_write_leaves_no_temp_file() {
        let tmp = TempDir::new("atomic");
        fs::create_dir_all(&tmp.0).unwrap();
        let path = tmp.0.join("x.gz");
        let err = write_atomic(&path, |tmp| {
            fs::write(tmp, b"half")?;
            Err(io::Error::other("boom"))
        });
        assert!(err.is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 0);
    }
}
