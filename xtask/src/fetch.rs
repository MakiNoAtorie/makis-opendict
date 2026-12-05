//! `cargo xtask fetch`: download the raw data dumps (the only networked step in the project).
//!
//! Everything streams: HTTP body -> tee (SHA-256 + byte count of the upstream bytes) ->
//! optional filter -> `<file>.part` -> fsync -> rename. Nothing is buffered whole.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Args;
use sha2::{Digest, Sha256};

use crate::filter::{self, FilterStats};
use crate::manifest::{FileEntry, Manifest, Source, load_sources};

const KAIKKI_FILTER: &str = "kaikki-es-en";
const PROGRESS_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Args)]
pub struct FetchArgs {
    /// Fetch only this source id (repeatable). Default: all sources.
    #[arg(long = "only", value_name = "ID")]
    only: Vec<String>,
    /// Process this local file instead of downloading (requires exactly one --only).
    #[arg(long, value_name = "PATH")]
    input: Option<PathBuf>,
}

/// Result of processing one source.
struct Outcome {
    upstream_sha256: String,
    upstream_bytes: u64,
    sha256: String,
    bytes: u64,
    filter_stats: Option<FilterStats>,
}

pub fn run(root: &Path, args: &FetchArgs) -> Result<()> {
    let sources = load_sources(&root.join("data/sources.toml"))?.sources;

    for id in &args.only {
        if !sources.iter().any(|s| &s.id == id) {
            let known: Vec<_> = sources.iter().map(|s| s.id.as_str()).collect();
            bail!("unknown source id `{id}` (known: {})", known.join(", "));
        }
    }
    if args.input.is_some() && args.only.len() != 1 {
        bail!("--input requires exactly one --only <id>");
    }
    let selected: Vec<&Source> = sources
        .iter()
        .filter(|s| args.only.is_empty() || args.only.contains(&s.id))
        .collect();
    // Reject an unknown filter before any download starts.
    for source in &selected {
        if let Some(f) = source.filter.as_deref()
            && f != KAIKKI_FILTER
        {
            bail!("unknown filter `{f}` for source `{}`", source.id);
        }
    }

    let raw_dir = root.join("data/raw");
    fs::create_dir_all(&raw_dir).with_context(|| format!("creating {}", raw_dir.display()))?;
    let manifest_path = raw_dir.join("manifest.toml");
    // Load (and so validate) the manifest before downloading anything.
    let mut manifest = Manifest::load(&manifest_path)?;

    let mut summary = Vec::new();
    for source in selected {
        eprintln!("==> {} ({})", source.id, source.name);
        let entry = fetch_source(source, args.input.as_deref(), &raw_dir, || {
            // The stored file is about to change: drop its old entry first, so the manifest
            // never describes a file that is no longer there.
            if manifest.remove(&source.id) {
                manifest.save(&manifest_path)?;
            }
            Ok(())
        })
        .with_context(|| format!("source `{}`", source.id))?;
        // Merge into the manifest right away, so a later failure keeps earlier successes.
        manifest.upsert(entry.clone());
        manifest.save(&manifest_path)?;
        summary.push(entry);
    }

    print_summary(&summary);
    Ok(())
}

/// Fetch one source into `<raw_dir>/<file>` via `<file>.part`. `before_replace` runs after the
/// `.part` is complete and fsynced, right before it is renamed over the stored file.
fn fetch_source(
    source: &Source,
    input: Option<&Path>,
    raw_dir: &Path,
    before_replace: impl FnOnce() -> Result<()>,
) -> Result<FileEntry> {
    let final_path = raw_dir.join(&source.file);
    let part_path = raw_dir.join(format!("{}.part", source.file));

    let (outcome, url, last_modified) = match input {
        Some(path) => {
            let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
            let total = file.metadata().ok().map(|m| m.len());
            eprintln!("    processing local file {}", path.display());
            let outcome = process_to_part(file, total, source, &part_path);
            (outcome, path.display().to_string(), None)
        }
        None => {
            eprintln!("    downloading {}", source.url);
            let response = http_get(&source.url)?;
            let last_modified = response
                .headers()
                .get("last-modified")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let total = response
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            // Unlimited body size: `BodyWithConfig` defaults to u64::MAX (the 10 MB cap only
            // applies to the convenience read methods).
            let reader = response
                .into_body()
                .into_with_config()
                .limit(u64::MAX)
                .reader();
            let outcome = process_to_part(reader, total, source, &part_path);
            (outcome, source.url.clone(), last_modified)
        }
    };

    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            let _ = fs::remove_file(&part_path);
            return Err(e);
        }
    };
    if let Err(e) = before_replace() {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(e).with_context(|| format!("renaming to {}", final_path.display()));
    }

    let stats = outcome.filter_stats;
    Ok(FileEntry {
        id: source.id.clone(),
        url,
        file: source.file.clone(),
        fetched_at_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        last_modified,
        upstream_sha256: outcome.upstream_sha256,
        upstream_bytes: outcome.upstream_bytes,
        sha256: outcome.sha256,
        bytes: outcome.bytes,
        filter: source.filter.clone(),
        lines_read: stats.map(|s| s.lines_read),
        lines_kept: stats.map(|s| s.lines_kept),
        parse_errors: stats.map(|s| s.parse_errors),
        translations_dropped: stats.map(|s| s.translations_dropped),
    })
}

fn http_get(url: &str) -> Result<ureq::http::Response<ureq::Body>> {
    // ureq 3 defaults to no global/per-call/body timeouts, which is what a multi-GB download
    // needs. We only add a per-read stall timeout (restarts on every read) and a connect
    // timeout. The `gzip` cargo feature is off (see root Cargo.toml) and we ask for
    // `identity`, so the body is never transparently decoded and we hash the raw bytes.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(120)))
        .accept_encoding("identity")
        .user_agent(concat!("makis-opendict-xtask/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    agent.get(url).call().with_context(|| format!("GET {url}"))
}

/// Run the pipeline into `part_path`, fsync it, and return the outcome. On error the caller
/// deletes the `.part`.
fn process_to_part(
    reader: impl Read,
    total: Option<u64>,
    source: &Source,
    part_path: &Path,
) -> Result<Outcome> {
    let file =
        File::create(part_path).with_context(|| format!("creating {}", part_path.display()))?;
    let writer = HashWriter::new(BufWriter::with_capacity(1 << 20, file));
    let kept = Cell::new(None);
    let mut tee_state = TeeState::new(total, &kept);
    let (stored, filter_stats) = {
        let tee = Tee {
            inner: reader,
            state: &mut tee_state,
        };
        let mut input = BufReader::with_capacity(1 << 20, tee);
        let result = match source.filter.as_deref() {
            None => copy_through(&mut input, writer),
            Some(KAIKKI_FILTER) => filter_through(&mut input, writer, &kept),
            Some(other) => bail!("unknown filter `{other}` for source `{}`", source.id),
        }?;
        // Drain whatever the decoder/filter did not consume (e.g. trailing gzip padding) so the
        // upstream hash and size cover every byte of the response.
        io::copy(&mut input, &mut io::sink()).context("reading rest of response")?;
        result
    };
    tee_state.finish_line();

    let (buf, sha256, bytes) = stored.finish();
    let file = buf.into_inner().map_err(|e| e.into_error())?;
    file.sync_all().context("fsync")?;

    if let Some(total) = total
        && total != tee_state.bytes
    {
        bail!(
            "received {} bytes but the server announced {total}",
            tee_state.bytes
        );
    }
    Ok(Outcome {
        upstream_sha256: hex(&tee_state.hasher.finalize_reset()),
        upstream_bytes: tee_state.bytes,
        sha256,
        bytes,
        filter_stats,
    })
}

/// No filter: straight copy of the upstream bytes.
fn copy_through<W: Write>(
    input: &mut impl BufRead,
    mut writer: HashWriter<W>,
) -> Result<(HashWriter<W>, Option<FilterStats>)> {
    io::copy(input, &mut writer).context("copying body")?;
    Ok((writer, None))
}

/// `kaikki-es-en`: gunzip -> keep es/en entries, Spanish translations only -> gzip.
fn filter_through<W: Write>(
    input: &mut impl BufRead,
    writer: HashWriter<W>,
    kept: &Cell<Option<u64>>,
) -> Result<(HashWriter<W>, Option<FilterStats>)> {
    let (stats, writer) = filter::filter_gz(input, writer, |s| kept.set(Some(s.lines_kept)))
        .context("filtering kaikki dump")?;
    Ok((writer, Some(stats)))
}

/// Upstream-side state: SHA-256, byte count and progress reporting.
struct TeeState<'a> {
    hasher: Sha256,
    bytes: u64,
    total: Option<u64>,
    kept: &'a Cell<Option<u64>>,
    started: Instant,
    last_print: Instant,
    printed_any: bool,
}

impl<'a> TeeState<'a> {
    fn new(total: Option<u64>, kept: &'a Cell<Option<u64>>) -> Self {
        let now = Instant::now();
        Self {
            hasher: Sha256::new(),
            bytes: 0,
            total,
            kept,
            started: now,
            last_print: now,
            printed_any: false,
        }
    }

    fn maybe_print(&mut self) {
        if self.last_print.elapsed() < PROGRESS_INTERVAL {
            return;
        }
        self.last_print = Instant::now();
        self.printed_any = true;
        let mb = self.bytes as f64 / 1e6;
        let rate = mb / self.started.elapsed().as_secs_f64().max(1e-9);
        let of = self
            .total
            .map_or(String::new(), |t| format!(" of {:.0} MB", t as f64 / 1e6));
        let kept = self
            .kept
            .get()
            .map_or(String::new(), |k| format!(", {k} lines kept"));
        eprintln!("    {mb:.0} MB{of} downloaded, {rate:.1} MB/s{kept}");
    }

    fn finish_line(&self) {
        let mb = self.bytes as f64 / 1e6;
        let rate = mb / self.started.elapsed().as_secs_f64().max(1e-9);
        eprintln!(
            "    done: {mb:.1} MB in {:.0}s ({rate:.1} MB/s)",
            self.started.elapsed().as_secs_f64()
        );
    }
}

/// Reader that feeds every byte it passes on into the [`TeeState`].
struct Tee<'a, 'b, R> {
    inner: R,
    state: &'a mut TeeState<'b>,
}

impl<R: Read> Read for Tee<'_, '_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.state.hasher.update(&buf[..n]);
        self.state.bytes += n as u64;
        self.state.maybe_print();
        Ok(n)
    }
}

/// Writer that hashes and counts what it passes on (the stored file's bytes).
struct HashWriter<W> {
    inner: W,
    hasher: Sha256,
    bytes: u64,
}

impl<W: Write> HashWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    fn finish(self) -> (W, String, u64) {
        (self.inner, hex(&self.hasher.finalize()), self.bytes)
    }
}

impl<W: Write> Write for HashWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn print_summary(entries: &[FileEntry]) {
    eprintln!();
    eprintln!(
        "{:<14} {:>14} {:>14} {:>12}",
        "source", "upstream", "stored", "lines kept"
    );
    for e in entries {
        eprintln!(
            "{:<14} {:>14} {:>14} {:>12}",
            e.id,
            human(e.upstream_bytes),
            human(e.bytes),
            e.lines_kept.map_or("-".to_owned(), |k| k.to_string())
        );
    }
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn source(file: &str, filter: Option<&str>) -> Source {
        Source {
            id: "t".into(),
            name: "t".into(),
            url: "http://invalid.invalid/".into(),
            file: file.into(),
            filter: filter.map(str::to_owned),
            license: "x".into(),
            homepage: "x".into(),
            attribution: "x".into(),
            used_for: vec![],
        }
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xtask-fetch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sha_hex(data: &[u8]) -> String {
        hex(&Sha256::digest(data))
    }

    #[test]
    fn hex_is_lowercase() {
        assert_eq!(hex(&[0x00, 0xab, 0xff]), "00abff");
    }

    #[test]
    fn plain_copy_hashes_both_sides() {
        let dir = tmp_dir("plain");
        let data = b"hello world".repeat(1000);
        let src = dir.join("in.bin");
        fs::write(&src, &data).unwrap();
        let entry = fetch_source(&source("out.bin", None), Some(&src), &dir, || Ok(())).unwrap();
        assert_eq!(fs::read(dir.join("out.bin")).unwrap(), data);
        assert!(!dir.join("out.bin.part").exists());
        assert_eq!(entry.upstream_sha256, sha_hex(&data));
        assert_eq!(entry.sha256, entry.upstream_sha256);
        assert_eq!(entry.bytes, data.len() as u64);
        assert_eq!(entry.upstream_bytes, data.len() as u64);
        assert!(entry.lines_kept.is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn filtered_local_input() {
        let dir = tmp_dir("filtered");
        let jsonl = concat!(
            "{\"lang_code\":\"es\",\"word\":\"a\",\"translations\":[{\"code\":\"en\"}]}\n",
            "{\"lang_code\":\"fr\",\"word\":\"b\"}\n",
        );
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(jsonl.as_bytes()).unwrap();
        let gz = enc.finish().unwrap();
        let src = dir.join("in.gz");
        fs::write(&src, &gz).unwrap();

        let entry = fetch_source(
            &source("out.gz", Some("kaikki-es-en")),
            Some(&src),
            &dir,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(entry.upstream_sha256, sha_hex(&gz));
        assert_eq!(entry.upstream_bytes, gz.len() as u64);
        let stored = fs::read(dir.join("out.gz")).unwrap();
        assert_eq!(entry.sha256, sha_hex(&stored));
        assert_eq!(entry.bytes, stored.len() as u64);
        assert_eq!(entry.lines_read, Some(2));
        assert_eq!(entry.lines_kept, Some(1));
        assert_eq!(entry.parse_errors, Some(0));
        assert_eq!(entry.translations_dropped, Some(1));
        let mut text = String::new();
        flate2::read::MultiGzDecoder::new(&stored[..])
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "{\"lang_code\":\"es\",\"word\":\"a\"}\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failure_removes_part_file() {
        let dir = tmp_dir("fail");
        let src = dir.join("in.gz");
        fs::write(&src, b"this is not gzip data").unwrap();
        let err = fetch_source(
            &source("out.gz", Some("kaikki-es-en")),
            Some(&src),
            &dir,
            || Ok(()),
        );
        assert!(err.is_err());
        assert!(!dir.join("out.gz.part").exists());
        assert!(!dir.join("out.gz").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn truncated_gzip_fails_and_keeps_old_file() {
        let dir = tmp_dir("trunc");
        let jsonl = "{\"lang_code\":\"es\",\"word\":\"a\"}\n".repeat(2000);
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(jsonl.as_bytes()).unwrap();
        let gz = enc.finish().unwrap();
        let src = dir.join("in.gz");
        // Cut off the end: the deflate stream and the CRC trailer are incomplete.
        fs::write(&src, &gz[..gz.len() - 20]).unwrap();
        fs::write(dir.join("out.gz"), b"old").unwrap();
        let mut hook_ran = false;
        let res = fetch_source(
            &source("out.gz", Some("kaikki-es-en")),
            Some(&src),
            &dir,
            || {
                hook_ran = true;
                Ok(())
            },
        );
        assert!(res.is_err());
        assert!(!hook_ran);
        assert!(!dir.join("out.gz.part").exists());
        assert_eq!(fs::read(dir.join("out.gz")).unwrap(), b"old");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failing_hook_keeps_old_file() {
        let dir = tmp_dir("hook");
        let src = dir.join("in.bin");
        fs::write(&src, b"new").unwrap();
        fs::write(dir.join("out.bin"), b"old").unwrap();
        let res = fetch_source(&source("out.bin", None), Some(&src), &dir, || {
            anyhow::bail!("manifest write failed")
        });
        assert!(res.is_err());
        assert!(!dir.join("out.bin.part").exists());
        assert_eq!(fs::read(dir.join("out.bin")).unwrap(), b"old");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unknown_filter_is_an_error() {
        let dir = tmp_dir("unk");
        let src = dir.join("in");
        fs::write(&src, b"x").unwrap();
        assert!(fetch_source(&source("o", Some("nope")), Some(&src), &dir, || Ok(())).is_err());
        assert!(!dir.join("o.part").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human(999), "999.0 B");
        assert_eq!(human(2_900_000_000), "2.9 GB");
    }
}
