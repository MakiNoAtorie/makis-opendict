//! One source → `<dir>/<file>`: the shared fetch path of [`crate::build_update`] and
//! `xtask fetch`.
//!
//! Everything streams: HTTP body (or a local file) → tee (cancel check, SHA-256 and byte count
//! of the upstream bytes, progress) → optional filter → `<file>.part` → fsync → rename. Nothing
//! is buffered whole: reads are at most [`CHUNK`] bytes, and the HTTP side runs on its own
//! thread behind a small bounded channel, so a stalled connection never delays a cancel.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::filter::{self, FilterStats, KAIKKI_ES_EN};
use crate::manifest::FileEntry;
use crate::{Error, Source};

/// Largest single read from the source: the cancel flag is checked at least this often.
const CHUNK: usize = 64 * 1024;
/// Bytes between two progress reports.
const REPORT_EVERY: u64 = 1 << 20;
/// How long a blocked receive waits before it checks the cancel flag again.
const POLL: Duration = Duration::from_millis(100);
/// Chunks buffered between the HTTP thread and the pipeline (16 × 64 KiB = 1 MiB).
const CHANNEL_CHUNKS: usize = 16;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Per-read stall timeout. There is deliberately no total timeout: 3 GB takes a while.
const READ_TIMEOUT: Duration = Duration::from_secs(120);

/// Progress of one [`fetch_source`] (reported at the start, every MiB, and at the end).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    /// Upstream bytes read so far (as served, before any filter).
    pub bytes_done: u64,
    /// From Content-Length (or the local file's size), if known.
    pub bytes_total: Option<u64>,
    /// Lines kept by the filter so far, for a filtered source.
    pub lines_kept: Option<u64>,
}

/// Fetches one source into `<dir>/<file>` via `<dir>/<file>.part` and returns its manifest
/// entry. With `input`, that local file is processed instead of downloading `source.url`.
///
/// `before_replace` runs after the `.part` is complete and fsynced, right before it is renamed
/// over `<dir>/<file>`. On any error or cancel (including a failing hook) the `.part` is
/// removed and an existing `<dir>/<file>` is untouched.
pub fn fetch_source(
    source: &Source,
    input: Option<&Path>,
    dir: &Path,
    progress: &mut dyn FnMut(DownloadProgress),
    cancel: &AtomicBool,
    before_replace: impl FnOnce() -> Result<(), Error>,
) -> Result<FileEntry, Error> {
    if let Some(f) = source.filter.as_deref()
        && f != KAIKKI_ES_EN
    {
        return Err(Error::Sources(format!(
            "unknown filter `{f}` for source `{}`",
            source.id
        )));
    }
    let final_path = dir.join(&source.file);
    let part_path = dir.join(format!("{}.part", source.file));
    let mut part = RemoveOnDrop(Some(part_path.clone()));

    let (outcome, url, last_modified) = match input {
        Some(path) => {
            let file = File::open(path).map_err(|e| Error::io(path, e))?;
            let total = file.metadata().ok().map(|m| m.len());
            let origin = Origin::File(path);
            let outcome =
                process_to_part(file, total, source, &part_path, &origin, progress, cancel)?;
            (outcome, path.display().to_string(), None)
        }
        None => {
            let (head, reader) = http_get(&source.url, cancel)?;
            let origin = Origin::Url(&source.url);
            let outcome = process_to_part(
                reader, head.total, source, &part_path, &origin, progress, cancel,
            )?;
            (outcome, source.url.clone(), head.last_modified)
        }
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    before_replace()?;
    fs::rename(&part_path, &final_path).map_err(|e| Error::io(&final_path, e))?;
    part.0 = None;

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

/// Deletes the file on drop unless disarmed (`.0 = None`).
struct RemoveOnDrop(Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

/// Where the upstream bytes come from (for error messages).
enum Origin<'a> {
    Url(&'a str),
    File(&'a Path),
}

impl Origin<'_> {
    fn label(&self) -> String {
        match self {
            Origin::Url(u) => (*u).to_owned(),
            Origin::File(p) => p.display().to_string(),
        }
    }
}

/// Result of processing one source.
struct Outcome {
    upstream_sha256: String,
    upstream_bytes: u64,
    sha256: String,
    bytes: u64,
    filter_stats: Option<FilterStats>,
}

// ---------------------------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------------------------

/// What the response headers said.
struct Head {
    total: Option<u64>,
    last_modified: Option<String>,
}

/// HTTP thread → pipeline.
enum Msg {
    Head(Head),
    Status(u16),
    CallError(String),
    Data(Vec<u8>),
    Eof,
    Fail(io::Error),
}

fn agent() -> ureq::Agent {
    // ureq 3 defaults to no global/per-call/body timeouts, which is what a multi-GB download
    // needs. We only add a per-read stall timeout (restarts on every read) and a connect
    // timeout. Redirects are followed (GitHub release assets redirect; ureq's default is 10).
    // The `gzip` cargo feature is off (see root Cargo.toml) and we ask for `identity`, so the
    // body is never transparently decoded and we hash the raw upstream bytes.
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .accept_encoding("identity")
        .user_agent(concat!("makis-opendict/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Starts the request on a helper thread and waits (polling `cancel`) for the headers.
fn http_get<'a>(url: &str, cancel: &'a AtomicBool) -> Result<(Head, ChannelReader<'a>), Error> {
    let network = |message: String| Error::Network {
        url: url.to_owned(),
        message,
    };
    let (tx, rx) = mpsc::sync_channel(CHANNEL_CHUNKS);
    let owned = url.to_owned();
    thread::Builder::new()
        .name("updater-http".into())
        .spawn(move || http_thread(&owned, &tx))
        .map_err(|e| network(e.to_string()))?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            // Dropping `rx` stops the thread at its next send.
            return Err(Error::Cancelled);
        }
        match rx.recv_timeout(POLL) {
            Ok(Msg::Head(head)) => {
                let reader = ChannelReader {
                    rx,
                    buf: Vec::new(),
                    pos: 0,
                    done: false,
                    cancel,
                };
                return Ok((head, reader));
            }
            Ok(Msg::Status(status)) => {
                return Err(Error::Http {
                    url: url.to_owned(),
                    status,
                });
            }
            Ok(Msg::CallError(message)) => return Err(network(message)),
            Ok(_) => {
                return Err(network(
                    "unexpected message from the download thread".into(),
                ));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(network("the download thread stopped".into()));
            }
        }
    }
}

/// Runs the request and pumps the body into `tx` in [`CHUNK`]-sized pieces. Stops as soon as
/// the receiver is gone (cancel, or an error on the pipeline side).
fn http_thread(url: &str, tx: &SyncSender<Msg>) {
    let response = match agent().get(url).call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(status)) => {
            let _ = tx.send(Msg::Status(status));
            return;
        }
        Err(e) => {
            let _ = tx.send(Msg::CallError(e.to_string()));
            return;
        }
    };
    let status = response.status();
    if !status.is_success() {
        let _ = tx.send(Msg::Status(status.as_u16()));
        return;
    }
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let head = Head {
        total: header("content-length").and_then(|v| v.parse::<u64>().ok()),
        last_modified: header("last-modified"),
    };
    if tx.send(Msg::Head(head)).is_err() {
        return;
    }
    // Unlimited body size: `BodyWithConfig` defaults to u64::MAX (the 10 MB cap only applies
    // to the convenience read methods).
    let mut reader = response
        .into_body()
        .into_with_config()
        .limit(u64::MAX)
        .reader();
    loop {
        let mut buf = vec![0; CHUNK];
        match reader.read(&mut buf) {
            Ok(0) => {
                let _ = tx.send(Msg::Eof);
                return;
            }
            Ok(n) => {
                buf.truncate(n);
                if tx.send(Msg::Data(buf)).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                let _ = tx.send(Msg::Fail(e));
                return;
            }
        }
    }
}

/// The pipeline side of the HTTP thread's channel. Blocks in short slices so it notices a
/// cancel within [`POLL`] even if the server stalls.
struct ChannelReader<'a> {
    rx: Receiver<Msg>,
    buf: Vec<u8>,
    pos: usize,
    done: bool,
    cancel: &'a AtomicBool,
}

impl Read for ChannelReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos < self.buf.len() {
                let n = out.len().min(self.buf.len() - self.pos);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if self.done {
                return Ok(0);
            }
            if self.cancel.load(Ordering::Relaxed) {
                return Err(io::Error::other("cancelled"));
            }
            match self.rx.recv_timeout(POLL) {
                Ok(Msg::Data(data)) => {
                    self.buf = data;
                    self.pos = 0;
                }
                Ok(Msg::Eof) => self.done = true,
                Ok(Msg::Fail(e)) => return Err(e),
                Ok(_) => {
                    return Err(io::Error::other(
                        "unexpected message from the download thread",
                    ));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the download thread stopped",
                    ));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Pipeline
// ---------------------------------------------------------------------------------------------

/// Run the pipeline into `part_path`, fsync it, and return the outcome. The caller deletes
/// the `.part` on error.
fn process_to_part(
    reader: impl Read,
    total: Option<u64>,
    source: &Source,
    part_path: &Path,
    origin: &Origin<'_>,
    progress: &mut dyn FnMut(DownloadProgress),
    cancel: &AtomicBool,
) -> Result<Outcome, Error> {
    let file = File::create(part_path).map_err(|e| Error::io(part_path, e))?;
    let write_failed = Cell::new(false);
    let writer = HashWriter::new(BufWriter::with_capacity(1 << 20, file), &write_failed);
    let kept = Cell::new(None);
    let mut state = TeeState {
        hasher: Sha256::new(),
        bytes: 0,
        total,
        kept: &kept,
        progress,
        cancel,
        last_report: 0,
        source_error: None,
    };
    state.report();

    let result = (|| -> io::Result<_> {
        let tee = Tee {
            inner: reader,
            state: &mut state,
        };
        let mut input = BufReader::with_capacity(CHUNK, tee);
        let result = match source.filter.as_deref() {
            Some(KAIKKI_ES_EN) => filter_through(&mut input, writer, &kept)?,
            // `fetch_source` rejected every other filter.
            _ => copy_through(&mut input, writer)?,
        };
        // Drain whatever the decoder/filter did not consume (e.g. trailing gzip padding) so the
        // upstream hash and size cover every byte of the response.
        io::copy(&mut input, &mut io::sink())?;
        Ok(result)
    })();
    let (stored, filter_stats) = match result {
        Ok(r) => r,
        Err(e) => return Err(classify(e, &state, write_failed.get(), origin, part_path)),
    };

    let (buf, sha256, bytes) = stored.finish();
    let file = buf
        .into_inner()
        .map_err(|e| Error::io(part_path, e.into_error()))?;
    file.sync_all().map_err(|e| Error::io(part_path, e))?;
    drop(file);
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    if let Some(total) = total
        && total != state.bytes
    {
        return Err(Error::Truncated {
            url: origin.label(),
            message: format!(
                "received {} bytes but the server announced {total}",
                state.bytes
            ),
        });
    }
    state.report();
    Ok(Outcome {
        upstream_sha256: hex(&state.hasher.finalize_reset()),
        upstream_bytes: state.bytes,
        sha256,
        bytes,
        filter_stats,
    })
}

/// Turns a pipeline I/O error into the [`Error`] the user sees, by where it came from.
fn classify(
    err: io::Error,
    state: &TeeState<'_, '_>,
    write_failed: bool,
    origin: &Origin<'_>,
    part_path: &Path,
) -> Error {
    if state.cancel.load(Ordering::Relaxed) {
        return Error::Cancelled;
    }
    if let Some((kind, message)) = &state.source_error {
        return match origin {
            Origin::File(path) => Error::Io {
                path: path.to_path_buf(),
                source: io::Error::new(*kind, message.clone()),
            },
            Origin::Url(url) => {
                let short = state.total.is_some_and(|t| state.bytes < t);
                let closed = matches!(
                    kind,
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::BrokenPipe
                );
                if short || closed {
                    Error::Truncated {
                        url: (*url).to_owned(),
                        message: message.clone(),
                    }
                } else {
                    Error::Network {
                        url: (*url).to_owned(),
                        message: message.clone(),
                    }
                }
            }
        };
    }
    if write_failed {
        return Error::io(part_path, err);
    }
    // Neither the source nor the disk: the decoder or filter rejected the data (a gzip
    // stream without its trailer, corrupt deflate data, ...).
    Error::Truncated {
        url: origin.label(),
        message: format!("corrupt or incomplete data: {err}"),
    }
}

/// No filter: straight copy of the upstream bytes.
fn copy_through<'w, W: Write>(
    input: &mut impl BufRead,
    mut writer: HashWriter<'w, W>,
) -> io::Result<(HashWriter<'w, W>, Option<FilterStats>)> {
    io::copy(input, &mut writer)?;
    Ok((writer, None))
}

/// `kaikki-es-en`: gunzip -> keep es/en entries, Spanish translations only -> gzip.
fn filter_through<'w, W: Write>(
    input: &mut impl BufRead,
    writer: HashWriter<'w, W>,
    kept: &Cell<Option<u64>>,
) -> io::Result<(HashWriter<'w, W>, Option<FilterStats>)> {
    let (stats, writer) = filter::filter_gz(input, writer, |s| kept.set(Some(s.lines_kept)))?;
    Ok((writer, Some(stats)))
}

/// Upstream-side state: cancel flag, SHA-256, byte count, progress, and the source's error.
struct TeeState<'a, 'p> {
    hasher: Sha256,
    bytes: u64,
    total: Option<u64>,
    kept: &'a Cell<Option<u64>>,
    progress: &'p mut dyn FnMut(DownloadProgress),
    cancel: &'a AtomicBool,
    last_report: u64,
    /// Set when reading the source failed (as opposed to decoding or writing).
    source_error: Option<(io::ErrorKind, String)>,
}

impl TeeState<'_, '_> {
    fn report(&mut self) {
        self.last_report = self.bytes;
        (self.progress)(DownloadProgress {
            bytes_done: self.bytes,
            bytes_total: self.total,
            lines_kept: self.kept.get(),
        });
    }
}

/// Reader that checks the cancel flag and feeds every byte it passes on into the
/// [`TeeState`]. Reads at most [`CHUNK`] bytes at a time.
struct Tee<'s, 'a, 'p, R> {
    inner: R,
    state: &'s mut TeeState<'a, 'p>,
}

impl<R: Read> Read for Tee<'_, '_, '_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.state.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        let len = buf.len().min(CHUNK);
        match self.inner.read(&mut buf[..len]) {
            Ok(n) => {
                self.state.hasher.update(&buf[..n]);
                self.state.bytes += n as u64;
                if self.state.bytes - self.state.last_report >= REPORT_EVERY {
                    self.state.report();
                }
                Ok(n)
            }
            Err(e) => {
                if e.kind() != io::ErrorKind::Interrupted {
                    self.state.source_error = Some((e.kind(), e.to_string()));
                }
                Err(e)
            }
        }
    }
}

/// Writer that hashes and counts what it passes on (the stored file's bytes), and records
/// whether writing failed.
struct HashWriter<'f, W> {
    inner: W,
    hasher: Sha256,
    bytes: u64,
    failed: &'f Cell<bool>,
}

impl<'f, W: Write> HashWriter<'f, W> {
    fn new(inner: W, failed: &'f Cell<bool>) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
            failed,
        }
    }

    fn finish(self) -> (W, String, u64) {
        (self.inner, hex(&self.hasher.finalize()), self.bytes)
    }
}

impl<W: Write> Write for HashWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self
            .inner
            .write(buf)
            .inspect_err(|_| self.failed.set(true))?;
        self.hasher.update(&buf[..n]);
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush().inspect_err(|_| self.failed.set(true))
    }
}

/// Lowercase hex.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sources;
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
        let d = std::env::temp_dir().join(format!("updater-fetch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// [`fetch_source`] without progress or cancel.
    fn fetch(
        source: &Source,
        input: Option<&Path>,
        dir: &Path,
        hook: impl FnOnce() -> Result<(), Error>,
    ) -> Result<FileEntry, Error> {
        fetch_source(
            source,
            input,
            dir,
            &mut |_| {},
            &AtomicBool::new(false),
            hook,
        )
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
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
        let entry = fetch(&source("out.bin", None), Some(&src), &dir, || Ok(())).unwrap();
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
        let gz = gzip(jsonl.as_bytes());
        let src = dir.join("in.gz");
        fs::write(&src, &gz).unwrap();

        let entry = fetch(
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
        let err = fetch(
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
        let gz = gzip(jsonl.as_bytes());
        let src = dir.join("in.gz");
        // Cut off the end: the deflate stream and the CRC trailer are incomplete.
        fs::write(&src, &gz[..gz.len() - 20]).unwrap();
        fs::write(dir.join("out.gz"), b"old").unwrap();
        let mut hook_ran = false;
        let res = fetch(
            &source("out.gz", Some("kaikki-es-en")),
            Some(&src),
            &dir,
            || {
                hook_ran = true;
                Ok(())
            },
        );
        assert!(matches!(res, Err(Error::Truncated { .. })), "{res:?}");
        assert!(!hook_ran);
        assert!(!dir.join("out.gz.part").exists());
        assert_eq!(fs::read(dir.join("out.gz")).unwrap(), b"old");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gzip_without_trailer_is_truncated() {
        let dir = tmp_dir("trailer");
        let gz = gzip(&b"{\"lang_code\":\"es\",\"word\":\"a\"}\n".repeat(100));
        let src = dir.join("in.gz");
        // Only the 8-byte trailer (CRC32 + size) is missing.
        fs::write(&src, &gz[..gz.len() - 8]).unwrap();
        let err = fetch(
            &source("out.gz", Some("kaikki-es-en")),
            Some(&src),
            &dir,
            || Ok(()),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Truncated { .. }), "{err}");
        assert!(!dir.join("out.gz.part").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failing_hook_keeps_old_file() {
        let dir = tmp_dir("hook");
        let src = dir.join("in.bin");
        fs::write(&src, b"new").unwrap();
        fs::write(dir.join("out.bin"), b"old").unwrap();
        let res = fetch(&source("out.bin", None), Some(&src), &dir, || {
            Err(Error::Sources("manifest write failed".into()))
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
        let res = fetch(&source("o", Some("nope")), Some(&src), &dir, || Ok(()));
        assert!(matches!(res, Err(Error::Sources(_))), "{res:?}");
        assert!(!dir.join("o.part").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_input_is_an_io_error() {
        let dir = tmp_dir("missing");
        let res = fetch(&source("o", None), Some(&dir.join("nope")), &dir, || Ok(()));
        assert!(matches!(res, Err(Error::Io { .. })), "{res:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_removes_part_file() {
        let dir = tmp_dir("cancel");
        let src = dir.join("in.bin");
        fs::write(&src, vec![7u8; 3 * CHUNK]).unwrap();
        let cancel = AtomicBool::new(false);
        let mut reports = 0;
        let err = fetch_source(
            &source("out.bin", None),
            Some(&src),
            &dir,
            &mut |_| {
                reports += 1;
                cancel.store(true, Ordering::Relaxed);
            },
            &cancel,
            || Ok(()),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err}");
        assert_eq!(reports, 1);
        assert!(!dir.join("out.bin.part").exists());
        assert!(!dir.join("out.bin").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn progress_is_reported_per_mib_and_at_the_end() {
        let dir = tmp_dir("progress");
        let src = dir.join("in.bin");
        let size = 3 * REPORT_EVERY + 5;
        fs::write(&src, vec![1u8; size as usize]).unwrap();
        let mut seen = Vec::new();
        fetch_source(
            &source("out.bin", None),
            Some(&src),
            &dir,
            &mut |p| seen.push(p.bytes_done),
            &AtomicBool::new(false),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(seen.first(), Some(&0));
        assert_eq!(seen.last(), Some(&size));
        assert!(seen.windows(2).all(|w| w[0] <= w[1]));
        assert!(seen.len() >= 4, "{seen:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn embedded_sources_use_the_importer_file_names() {
        let sources = Sources::embedded();
        for id in [importer::sources::KAIKKI_ID, importer::sources::OEWN_ID] {
            let ours = sources.sources.iter().find(|s| s.id == id).unwrap();
            assert_eq!(ours.file, importer::sources::source(id).file);
        }
    }
}
