//! Raw dumps -> `dict.db`. A library, so the app can run the same import in-process for an
//! update (checkpoint 7); `main.rs` is a thin CLI over it.
//!
//! # Pipeline
//! 0. **OEWN**: stream-parse `english-wordnet-2025.xml.gz` ([`oewn`]) into a compact in-memory
//!    lexicon. The English handler needs it to decide which headwords to keep. A missing file is
//!    allowed: the import runs without OEWN and records `source.oewn.status = missing`. Then
//!    the **Moby Thesaurus** ([`moby`], same progress phase), also optional
//!    (`source.moby.status = missing`); a file cut off mid-line is [`Error::Moby`].
//! 1. **Stream** `kaikki-es-en.jsonl.gz` once (`MultiGzDecoder`, one line at a time). Each line
//!    is first parsed for its top-level `lang_code` only ([`kaikki::LangProbe`]) and handed to
//!    the language handler for that code (`es` or `en`, in [`handle_line`]). Handlers fill one
//!    shared in-memory [`store::Store`].
//! 2. **Finalize**: match English translation/relation labels to senses, add OEWN relations
//!    and OEWN-only entries, attach the Moby terms to OEWN senses, order and deduplicate the
//!    relations ([`en::finish`], [`relations`]); resolve form→lemma links against all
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
//! There is no hard limit (SPEC "Architecture"); the peak is measured and recorded. On the
//! 2026-10-30 dump with OEWN 2025 and the Moby Thesaurus it is ~950 MB max RSS (phys footprint
//! ~830 MB), measured after the CP8 quality round (2026-12-08; the whole import took ~30 s on
//! an Apple-silicon Mac). What keeps it there: entries are written and dropped before the `forms` rows are built and
//! sorted; `forms` and lemma-link text lives in a chunked string arena ([`store::StrArena`]);
//! the entry dedupe index stores hashes, not key copies; tags are interned; relation rows are
//! 16 bytes with interned terms and labels ([`store::Interner`], arena-backed) and are appended
//! with exact reservations; WordNet is dropped as soon as the Moby terms are attached, Moby as
//! soon as the relations are ordered;
//! indexes are created before the load (see [`writer::Writer::create`]).
//!
//! On any error or cancel the `.tmp` is removed and an existing `out` is untouched. An import
//! that produced no entries at all, or none for a language the dump has lines for (an empty
//! gzip, every line failing to parse, a changed field), is [`Error::EmptyInput`], never a
//! silently empty dictionary. The finished `.tmp` is fsynced before the rename, and on Unix the
//! directory after it, so a power cut cannot leave `out` pointing at unwritten pages.
//! The result is deterministic: no durations are written and ids follow sort order. The one
//! timestamp, `meta.built_at` (Unix seconds), is `SOURCE_DATE_EPOCH`, else the wall clock,
//! unless [`ImportOptions::built_at`] fixes it.

mod en;
mod es;
mod gloss;
mod kaikki;
mod matcher;
mod moby;
mod oewn;
mod offensive;
mod relations;
pub mod sample;
pub mod sources;
mod store;
mod terms;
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
    /// Holds `kaikki-es-en.jsonl.gz`, and optionally `manifest.toml`, the OEWN file and the
    /// Moby Thesaurus.
    pub data_dir: PathBuf,
    /// The final `dict.db` path. Written via `<out>.tmp` and an atomic rename.
    pub out: PathBuf,
    /// `meta.built_at` (Unix seconds). `None`: `SOURCE_DATE_EPOCH` if set, else the wall
    /// clock. Set it to make two imports byte-identical.
    pub built_at: Option<u64>,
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
    /// The Moby Thesaurus file is unusable: truncated (its last line has no newline), empty,
    /// or not UTF-8.
    #[error("{path}: invalid Moby Thesaurus file at line {line}: {message}")]
    Moby {
        path: PathBuf,
        line: u64,
        message: String,
    },
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Core(#[from] dict_core::Error),
    /// The dump produced no entries at all (`lang: None`), or none for a language it has
    /// `lines` for. Nothing was changed.
    #[error(
        "{path}: no {} entries could be imported from {lines} lines",
        lang.unwrap_or("dictionary")
    )]
    EmptyInput {
        path: PathBuf,
        lang: Option<&'static str>,
        lines: u64,
    },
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
    // The writer runs without journal or fsync: flush the pages to disk before the rename
    // makes them `out`, or a power cut could leave `out` zero-length or garbage.
    sync_file(&tmp)?;
    std::fs::rename(&tmp, &opts.out).map_err(|e| Error::io(&opts.out, e))?;
    guard.0 = None;
    sync_parent_dir(&opts.out);
    Ok(stats)
}

/// `fsync` of a finished file. Opened for writing: Windows' `FlushFileBuffers` needs write
/// access.
fn sync_file(path: &Path) -> Result<(), Error> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| Error::io(path, e))
}

/// Makes a rename into `path`'s directory durable (Unix; Windows has no directory fsync and
/// NTFS journals the rename). Best effort: the rename already happened, so a failure here is
/// not an import error.
fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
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
    let thesaurus = sources::source(sources::MOBY_ID);
    let oewn_path = opts.data_dir.join(&wordnet.file);
    let oewn_present = oewn_path
        .try_exists()
        .map_err(|e| Error::io(&oewn_path, e))?;
    let moby_path = opts.data_dir.join(&thesaurus.file);
    let moby_present = moby_path
        .try_exists()
        .map_err(|e| Error::io(&moby_path, e))?;
    let mut used = vec![kaikki.clone()];
    if oewn_present {
        used.push(wordnet.clone());
    }
    if moby_present {
        used.push(thesaurus.clone());
    }
    // Read the manifest before the long pass, so a corrupt one fails fast.
    let mut source_rows = sources::source_meta(&opts.data_dir, &used)?;
    for (present, s) in [(oewn_present, &wordnet), (moby_present, &thesaurus)] {
        if !present {
            source_rows.push((
                dict_core::meta_keys::source_key(&s.id, "status"),
                "missing".into(),
            ));
        }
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
    let moby = if moby_present {
        Some(moby::read(&moby_path, &mut counters, progress, cancel)?)
    } else {
        None
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let path = opts.data_dir.join(&kaikki.file);
    let lang_lines;
    (stats.lines_read, lang_lines) = stream_kaikki(
        &path,
        &mut store,
        Lexicons {
            oewn: oewn.as_ref(),
            moby: moby.as_ref(),
        },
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
    en::finish(&mut store, oewn, moby, &mut counters);
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let model = store.finalize(&mut counters);
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    check_not_empty(&path, stats.lines_read, &lang_lines, &model)?;

    // Entries (and their senses, translations, relations) first, then drop them; only then
    // build and sort the `forms` rows, so the two never peak together.
    let mut w = writer::Writer::create(tmp, progress, cancel)?;
    let store::Finalized {
        entries,
        order,
        folds,
        tags,
        rel_terms,
        rel_labels,
        forms,
    } = model;
    let (mut rows, by_source) =
        w.insert_entries(&entries, &order, &folds, &tags, (&rel_terms, &rel_labels))?;
    drop((entries, order, folds, rel_terms, rel_labels));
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
        counters.insert(k, n);
    }
    stats.counters = counters;
    let mut meta = stats.meta_rows();
    meta.extend(source_rows);
    if let Some(t) = opts.built_at {
        meta.push(("built_at".to_owned(), t.to_string()));
    }
    w.insert_meta(&meta)?;
    w.finish()?;
    Ok(stats)
}

/// Lines of the dump per handled language (by their top-level `lang_code`).
#[derive(Debug, Default)]
struct LangLines {
    es: u64,
    en: u64,
}

/// [`Error::EmptyInput`] if nothing at all is left to write, or a language that has lines in
/// the dump produced no entry (e.g. every one of them failed to parse).
fn check_not_empty(
    path: &Path,
    lines_read: u64,
    lang_lines: &LangLines,
    model: &store::Finalized,
) -> Result<(), Error> {
    let written = |lang: &str| {
        model
            .order
            .iter()
            .filter(|&&i| model.entries[i as usize].lang == lang)
            .count()
    };
    let empty = |lang, lines| Error::EmptyInput {
        path: path.to_owned(),
        lang,
        lines,
    };
    if model.order.is_empty() {
        return Err(empty(None, lines_read));
    }
    for (lang, lines) in [(es::LANG, lang_lines.es), (en::LANG, lang_lines.en)] {
        if lines > 0 && written(lang) == 0 {
            return Err(empty(Some(lang), lines));
        }
    }
    Ok(())
}

/// The optional word lists read before the dump, which the English handler consults.
#[derive(Clone, Copy)]
struct Lexicons<'a> {
    oewn: Option<&'a oewn::Oewn>,
    moby: Option<&'a moby::Moby>,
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

/// Streams the kaikki file line by line into the handlers. Returns the number of lines read,
/// in all and per language.
fn stream_kaikki(
    path: &Path,
    store: &mut Store,
    lex: Lexicons<'_>,
    skipped: &mut BTreeMap<String, u64>,
    counters: &mut Counters,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<(u64, LangLines), Error> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let bytes_total = file.metadata().map(|m| m.len()).unwrap_or(0);
    let counting = Counting { inner: file, n: 0 };
    let gz = MultiGzDecoder::new(BufReader::with_capacity(1 << 16, counting));
    let mut reader = BufReader::with_capacity(1 << 20, gz);
    let mut line: Vec<u8> = Vec::with_capacity(1 << 16);
    let mut n = 0u64;
    let mut lang_lines = LangLines::default();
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
        if let Some(reason) = handle_line(&line, store, lex, counters, &mut lang_lines) {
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
    Ok((n, lang_lines))
}

/// Dispatches one line to its language handler. Returns why it was skipped, if it was.
fn handle_line(
    line: &[u8],
    store: &mut Store,
    lex: Lexicons<'_>,
    counters: &mut Counters,
    lang_lines: &mut LangLines,
) -> Option<&'static str> {
    let line = line.trim_ascii();
    if line.is_empty() {
        return Some("empty_line");
    }
    let Ok(probe) = serde_json::from_slice::<kaikki::LangProbe>(line) else {
        return Some("parse_error");
    };
    match probe.lang_code.as_deref() {
        Some(es::LANG) => {
            lang_lines.es += 1;
            match serde_json::from_slice::<kaikki::RawEntry>(line) {
                Ok(entry) => es::handle(entry, store, counters),
                Err(_) => Some("parse_error"),
            }
        }
        Some(en::LANG) => {
            lang_lines.en += 1;
            match serde_json::from_slice::<kaikki::RawEntry>(line) {
                Ok(entry) => en::handle(entry, store, lex.oewn, lex.moby, counters),
                Err(_) => Some("parse_error"),
            }
        }
        None => Some("no_lang_code"),
        Some(_) => Some("unhandled_lang"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch data dir, removed on drop (also when the test panics).
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let d =
                std::env::temp_dir().join(format!("importer-unit-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }

        fn opts(&self) -> ImportOptions {
            ImportOptions {
                data_dir: self.0.clone(),
                out: self.0.join("dict.db"),
                built_at: None,
            }
        }

        fn write_kaikki(&self, lines: Vec<String>) {
            let path = self.0.join(sources::source(sources::KAIKKI_ID).file);
            fixtures::kaikki::write_jsonl_gz(lines, &path).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run(dir: &Dir) -> Result<ImportStats, Error> {
        import(&dir.opts(), &mut |_| {}, &AtomicBool::new(false))
    }

    fn assert_untouched(dir: &Dir) {
        let o = dir.opts();
        assert_eq!(std::fs::read(&o.out).unwrap(), b"old");
        assert!(!tmp_path(&o.out).exists(), "tmp left behind");
    }

    #[test]
    fn empty_dump_is_an_error_and_keeps_old_db() {
        let dir = Dir::new("empty");
        dir.write_kaikki(Vec::new());
        std::fs::write(dir.opts().out, b"old").unwrap();
        let r = run(&dir);
        assert!(
            matches!(
                r,
                Err(Error::EmptyInput {
                    lang: None,
                    lines: 0,
                    ..
                })
            ),
            "{r:?}"
        );
        assert_untouched(&dir);
    }

    #[test]
    fn unparsable_lines_only_is_an_error() {
        let dir = Dir::new("unparsable");
        dir.write_kaikki(vec!["{not json".into(), "[1, 2]".into()]);
        std::fs::write(dir.opts().out, b"old").unwrap();
        let r = run(&dir);
        assert!(
            matches!(
                r,
                Err(Error::EmptyInput {
                    lang: None,
                    lines: 2,
                    ..
                })
            ),
            "{r:?}"
        );
        assert_untouched(&dir);
    }

    #[test]
    fn a_language_with_lines_but_no_entries_is_an_error() {
        let dir = Dir::new("no-es");
        // English entries come from WordNet; the Spanish line has the language code but a
        // shape the parser rejects, so it yields nothing.
        let oewn = dir.0.join(sources::source(sources::OEWN_ID).file);
        fixtures::wordnet::write_xml_gz(&fixtures::wordnet::oewn_corpus(), &oewn).unwrap();
        dir.write_kaikki(vec![
            r#"{"lang_code": "es", "word": "perro", "senses": "not a list"}"#.into(),
        ]);
        std::fs::write(dir.opts().out, b"old").unwrap();
        let r = run(&dir);
        match r {
            Err(
                e @ Error::EmptyInput {
                    lang: Some("es"),
                    lines: 1,
                    ..
                },
            ) => assert!(e.to_string().contains("no es entries"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert_untouched(&dir);
    }
}
