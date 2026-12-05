//! Raw dumps -> `dict.db`. A library, so the app can run the same import in-process for an
//! update (checkpoint 7); `main.rs` is a thin CLI over it.
//!
//! # Pipeline
//! 0. **OEWN**: stream-parse `english-wordnet-2025.xml.gz` ([`oewn`]) into a compact in-memory
//!    lexicon. The English handler needs it to decide which headwords to keep. A missing file is
//!    allowed: the import runs without OEWN and records `source.oewn.status = missing`.
//! 1. **Stream** `kaikki-es-en.jsonl.gz` once (`MultiGzDecoder`, one line at a time). Each line
//!    is first parsed for its top-level `lang_code` only ([`kaikki::LangProbe`]) and handed to
//!    the language handler for that code (`es` or `en`, in [`handle_line`]). Handlers fill one
//!    shared in-memory [`store::Store`].
//! 2. **Finalize**: match English translation/synonym labels to senses, add OEWN relations and
//!    OEWN-only entries, deduplicate ([`en::finish`]); resolve form→lemma links against all
//!    headwords, following chains through form-only words up to 3 links (`Resolver` in
//!    [`store`]); assign entry ids in sorted order.
//! 3. **Write** `<out>.tmp`: bulk-load pragmas, tables and indexes, the entries with their
//!    senses, examples, translations and relations; drop those from memory; then build, sort,
//!    deduplicate and write the `forms` rows, grouped per (entry, form) into the compact
//!    `tagsets`/`taggroups`/`forms` layout (see `dict_core::schema`); `meta`, FTS `rebuild` +
//!    `optimize`, `ANALYZE`, `VACUUM`,
//!    close; then rename atomically to `out`.
//!
//! # Memory
//! Peak RSS on the 2026-10-30 dump is ~780 MB (phys footprint ~715 MB). What keeps it there:
//! entries are written and dropped before the `forms` rows are built and sorted; `forms` and
//! lemma-link text lives in a chunked string arena ([`store::StrArena`]); the entry dedupe
//! index stores hashes, not key copies; tags are interned; indexes are created before the
//! load (see [`writer::Writer::create`]).
//!
//! On any error or cancel the `.tmp` is removed and an existing `out` is untouched.
//! The result is deterministic: no timestamps or durations are written, ids follow sort order.

mod en;
mod es;
mod gloss;
mod kaikki;
mod matcher;
mod oewn;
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
    /// Parsing the OEWN XML. `lines_read` counts XML elements.
    Wordnet,
    /// Streaming the dump. `bytes_read`/`bytes_total` are compressed bytes.
    #[default]
    Reading,
    /// Resolving lemma links, sorting.
    Resolving,
    /// Inserting rows; `rows_written` counts them.
    Writing,
    /// A cancel point before the full-text index (plain indexes are created up front).
    Indexing,
    FullText,
    Analyze,
    Vacuum,
    /// Renaming `.tmp` to the final path.
    Finishing,
}

/// A progress report. Fields not relevant to the phase are 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
    /// The OEWN file is not well-formed WN-LMF XML (or its gzip stream is corrupt).
    #[error("{path}: invalid WordNet XML: {message}")]
    Xml { path: PathBuf, message: String },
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
    let wordnet = sources::source(sources::OEWN_ID);
    let oewn_path = opts.data_dir.join(&wordnet.file);
    let oewn_present = oewn_path
        .try_exists()
        .map_err(|e| Error::io(&oewn_path, e))?;
    let mut used = vec![kaikki.clone()];
    if oewn_present {
        used.push(wordnet.clone());
    }
    // Read the manifest before the long pass, so a corrupt one fails fast.
    let mut source_rows = sources::source_meta(&opts.data_dir, &used)?;
    if !oewn_present {
        source_rows.push((
            dict_core::meta_keys::source_key(&wordnet.id, "status"),
            "missing".into(),
        ));
    }

    let mut stats = ImportStats::default();
    let mut store = Store::default();
    let mut counters = Counters::new();
    let oewn = if oewn_present {
        Some(oewn::read(&oewn_path, &mut counters, progress, cancel)?)
    } else {
        None
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let path = opts.data_dir.join(&kaikki.file);
    stats.lines_read = stream_kaikki(
        &path,
        &mut store,
        oewn.as_ref(),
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
    en::finish(&mut store, oewn.as_ref(), &mut counters);
    drop(oewn);
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let model = store.finalize(&mut counters);
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }

    // Entries (and their senses, translations, relations) first, then drop them; only then
    // build and sort the `forms` rows, so the two never peak together.
    let mut w = writer::Writer::create(tmp, progress, cancel)?;
    let store::Finalized {
        entries,
        order,
        folds,
        tags,
        forms,
    } = model;
    let (mut rows, by_source) = w.insert_entries(&entries, &order, &folds, &tags)?;
    drop((entries, order, folds));
    let forms = forms.build(&mut counters);
    let tables = forms.tables(&tags);
    let form_rows = w.insert_forms(&forms, &tables, &tags)?;
    drop((forms, tables));
    // After `translations`, in table order.
    for (i, r) in form_rows.into_iter().enumerate() {
        rows.insert(4 + i, r);
    }
    stats.rows = rows.into_iter().map(|(t, n)| (t.to_owned(), n)).collect();
    for (k, n) in by_source {
        counters.insert(k.to_owned(), n);
    }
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
    oewn: Option<&oewn::Oewn>,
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
        if let Some(reason) = handle_line(&line, store, oewn, counters) {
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
fn handle_line(
    line: &[u8],
    store: &mut Store,
    oewn: Option<&oewn::Oewn>,
    counters: &mut Counters,
) -> Option<&'static str> {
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
        Some(en::LANG) => match serde_json::from_slice::<kaikki::RawEntry>(line) {
            Ok(entry) => en::handle(entry, store, oewn, counters),
            Err(_) => Some("parse_error"),
        },
        None => Some("no_lang_code"),
        Some(_) => Some("unhandled_lang"),
    }
}
