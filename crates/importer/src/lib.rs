//! Raw dumps -> `dict.db`. A library, so the app can run the same import in-process for an
//! update (checkpoint 7); `main.rs` is a thin CLI over it.
//!
//! # Pipeline
//! 1. **Stream** `kaikki-es-en.jsonl.gz` once (`MultiGzDecoder`, one line at a time). Each line
//!    is first parsed for its top-level `lang_code` only ([`kaikki::LangProbe`]) and handed to
//!    the language handler for that code (checkpoint 1: `es`; checkpoint 2 adds `en` beside it
//!    in [`handle_line`]). Handlers fill one shared in-memory [`store::Store`].
//! 2. **Finalize**: resolve form→lemma links against all headwords, assign entry ids in sorted
//!    order, sort and deduplicate `forms`.
//! 3. **Write** `<out>.tmp`: bulk-load pragmas, tables, rows, `meta`, indexes, FTS
//!    `rebuild` + `optimize`, `ANALYZE`, `VACUUM`, close; then rename atomically to `out`.
//!
//! On any error or cancel the `.tmp` is removed and an existing `out` is untouched.
//! The result is deterministic: no timestamps or durations are written, ids follow sort order.

mod es;
mod gloss;
mod kaikki;
pub mod sample;
pub mod sources;
mod store;
mod writer;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::bufread::MultiGzDecoder;

use crate::store::{Counters, Store, bump};

/// Lines between cancel checks / progress reports while streaming.
const LINE_CHUNK: u64 = 10_000;

/// What to import and where to write it.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// Holds `kaikki-es-en.jsonl.gz`, and optionally `manifest.toml` and the OEWN file.
    pub data_dir: PathBuf,
    /// The final `dict.db` path. Written via `<out>.tmp` and an atomic rename.
    pub out: PathBuf,
}

/// The import phase a [`Progress`] report belongs to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    /// Streaming the dump. `bytes_read`/`bytes_total` are compressed bytes.
    #[default]
    Reading,
    /// Resolving lemma links, sorting.
    Resolving,
    /// Inserting rows; `rows_written` counts them.
    Writing,
    Indexing,
    FullText,
    Analyze,
    Vacuum,
    /// Renaming `.tmp` to the final path.
    Finishing,
}

/// A progress report. Fields not relevant to the phase are 0.
#[derive(Debug, Clone, Copy, Default)]
pub struct Progress {
    pub phase: Phase,
    pub lines_read: u64,
    pub bytes_read: u64,
    pub bytes_total: u64,
    pub rows_written: u64,
}

/// Import errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The cancel flag was set. Nothing was changed.
    #[error("import cancelled")]
    Cancelled,
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    /// Reading/decompressing the dump failed (e.g. a corrupt gzip stream).
    #[error("reading {path} near line {line}: {source}")]
    Read {
        path: PathBuf,
        line: u64,
        source: io::Error,
    },
    #[error("{path}: invalid manifest: {message}")]
    Manifest { path: PathBuf, message: String },
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Core(#[from] dict_core::Error),
}

impl Error {
    pub(crate) fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

/// What an import did. Also written to `meta` (see [`ImportStats::meta_rows`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportStats {
    /// Lines read from the kaikki file (including skipped ones).
    pub lines_read: u64,
    /// Rows per table, in table order.
    pub rows: Vec<(String, u64)>,
    /// Lines that produced nothing, by reason (`empty_line`, `parse_error`,
    /// `unhandled_lang`, `es.no_usable_senses`, ...).
    pub skipped: BTreeMap<String, u64>,
    /// Finer counters: junk forms by reason, link resolution, merged duplicates, ...
    pub counters: BTreeMap<String, u64>,
}

impl ImportStats {
    /// Rows for `meta`: `stats.lines_read`, `stats.<table>`, `stats.skipped.<reason>`,
    /// `stats.<counter>`.
    pub fn meta_rows(&self) -> Vec<(String, String)> {
        use dict_core::meta_keys::stat_key;
        let mut out = vec![(stat_key("lines_read"), self.lines_read.to_string())];
        for (t, n) in &self.rows {
            out.push((stat_key(t), n.to_string()));
        }
        for (r, n) in &self.skipped {
            out.push((stat_key(&format!("skipped.{r}")), n.to_string()));
        }
        for (k, n) in &self.counters {
            out.push((stat_key(k), n.to_string()));
        }
        out
    }

    /// Row count of `table`, 0 if unknown.
    pub fn rows_of(&self, table: &str) -> u64 {
        self.rows
            .iter()
            .find(|(t, _)| t == table)
            .map_or(0, |(_, n)| *n)
    }
}

/// `<out>.tmp`.
pub fn tmp_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

/// Runs a full import. See the crate docs for the pipeline and the failure invariants.
///
/// `progress` is called regularly (every few thousand lines/rows and at each phase change);
/// `cancel` is polled at the same points and makes the import return [`Error::Cancelled`].
pub fn import(
    opts: &ImportOptions,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<ImportStats, Error> {
    let tmp = tmp_path(&opts.out);
    remove_if_exists(&tmp)?;
    let mut guard = TmpGuard(Some(tmp.clone()));
    let stats = run(opts, &tmp, progress, cancel)?;
    progress(Progress {
        phase: Phase::Finishing,
        ..Progress::default()
    });
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    std::fs::rename(&tmp, &opts.out).map_err(|e| Error::io(&opts.out, e))?;
    guard.0 = None;
    Ok(stats)
}

/// Removes the `.tmp` file on every early return (error or cancel).
struct TmpGuard(Option<PathBuf>);

impl Drop for TmpGuard {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn remove_if_exists(p: &Path) -> Result<(), Error> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(Error::io(p, e)),
        _ => Ok(()),
    }
}

fn run(
    opts: &ImportOptions,
    tmp: &Path,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<ImportStats, Error> {
    let kaikki = sources::source(sources::KAIKKI_ID);
    let used = vec![kaikki.clone()];
    // Read the manifest before the long pass, so a corrupt one fails fast.
    let source_rows = sources::source_meta(&opts.data_dir, &used)?;

    let mut stats = ImportStats::default();
    let mut store = Store::default();
    let mut counters = Counters::new();
    let path = opts.data_dir.join(&kaikki.file);
    stats.lines_read = stream_kaikki(
        &path,
        &mut store,
        &mut stats.skipped,
        &mut counters,
        progress,
        cancel,
    )?;

    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    progress(Progress {
        phase: Phase::Resolving,
        lines_read: stats.lines_read,
        ..Progress::default()
    });
    let model = store.finalize(&mut counters);
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }

    let mut w = writer::Writer::create(tmp, progress, cancel)?;
    let rows = w.insert(&model)?;
    drop(model);
    stats.rows = rows.into_iter().map(|(t, n)| (t.to_owned(), n)).collect();
    stats.counters = counters;
    let mut meta = stats.meta_rows();
    meta.extend(source_rows);
    w.insert_meta(&meta)?;
    w.finish()?;
    Ok(stats)
}

/// Counts bytes read from the compressed file, for progress.
struct Counting<R> {
    inner: R,
    n: u64,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n += k as u64;
        Ok(k)
    }
}

/// Streams the kaikki file line by line into the handlers. Returns the number of lines read.
fn stream_kaikki(
    path: &Path,
    store: &mut Store,
    skipped: &mut BTreeMap<String, u64>,
    counters: &mut Counters,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<u64, Error> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let bytes_total = file.metadata().map(|m| m.len()).unwrap_or(0);
    let counting = Counting { inner: file, n: 0 };
    let gz = MultiGzDecoder::new(BufReader::with_capacity(1 << 16, counting));
    let mut reader = BufReader::with_capacity(1 << 20, gz);
    let mut line: Vec<u8> = Vec::with_capacity(1 << 16);
    let mut n = 0u64;
    let report = |n: u64, reader: &BufReader<MultiGzDecoder<BufReader<Counting<File>>>>| Progress {
        phase: Phase::Reading,
        lines_read: n,
        bytes_read: reader.get_ref().get_ref().get_ref().n,
        bytes_total,
        rows_written: 0,
    };
    progress(report(0, &reader));
    loop {
        line.clear();
        let k = reader
            .read_until(b'\n', &mut line)
            .map_err(|source| Error::Read {
                path: path.to_owned(),
                line: n + 1,
                source,
            })?;
        if k == 0 {
            break;
        }
        n += 1;
        if let Some(reason) = handle_line(&line, store, counters) {
            bump(skipped, reason);
        }
        if n.is_multiple_of(LINE_CHUNK) {
            progress(report(n, &reader));
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
        }
    }
    progress(report(n, &reader));
    Ok(n)
}

/// Dispatches one line to its language handler. Returns why it was skipped, if it was.
fn handle_line(line: &[u8], store: &mut Store, counters: &mut Counters) -> Option<&'static str> {
    let line = line.trim_ascii();
    if line.is_empty() {
        return Some("empty_line");
    }
    let Ok(probe) = serde_json::from_slice::<kaikki::LangProbe>(line) else {
        return Some("parse_error");
    };
    match probe.lang_code.as_deref() {
        Some(es::LANG) => match serde_json::from_slice::<kaikki::RawEntry>(line) {
            Ok(entry) => es::handle(entry, store, counters),
            Err(_) => Some("parse_error"),
        },
        // Checkpoint 2: `Some("en") => en::handle(...)`.
        None => Some("no_lang_code"),
        Some(_) => Some("unhandled_lang"),
    }
}
