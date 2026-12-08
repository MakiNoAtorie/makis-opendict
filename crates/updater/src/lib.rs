//! Downloading and rebuilding `dict.db` (checkpoint 7). **The only crate that goes online.**
//!
//! **Contract module**: the public items here are fixed before parallel work. One agent moves
//! the download and filter code from `xtask` into this crate and fills in the bodies; another
//! wires [`build_update`] and [`swap_in`] into the app.
//!
//! # Pipeline ([`build_update`])
//! For every source in [`Sources`] (the small unfiltered ones first, the big filtered dump last,
//! see [`download_order`]), stream: HTTP body → SHA-256 tee → (kaikki: gunzip →
//! `kaikki-es-en` filter → gzip) → `<work_dir>/<file>.part` → rename. The unfiltered dump is
//! never written to disk. Then write `<work_dir>/manifest.toml` (provenance, read by the
//! importer), run [`importer::import`] with `out = staging`, check the new DB (it opens, and
//! has Spanish and English entries and translations in both directions) and delete the work
//! dir's files. The live `dict.db` is never touched: [`swap_in`] does that, after the caller
//! has closed it, so it only ever sees a checked staging DB.
//!
//! # Failure invariants
//! - On any error or cancel, `staging`, `<staging>.tmp` and every file this run created in
//!   `work_dir` are removed. The live `dict.db` is untouched.
//! - Leftovers of an earlier run that was killed (`staging`, `<staging>.tmp`, the `.part`
//!   files, downloads and `manifest.toml` in `work_dir`) are removed at the start.
//! - Cancel is polled at least every ~64 KiB of download and at every importer progress call;
//!   a cancelled run returns [`Error::Cancelled`] promptly (within about a second).
//! - A truncated download (connection closed early, Content-Length mismatch, gzip without its
//!   trailer) is an error, never a silently smaller dictionary. So is a filtered download that
//!   kept no lines, an import without entries, and a new DB that fails the check above.
//! - One build per data dir at a time: `<data dir>/update.lock` is held for the whole run and
//!   while a finished staging file waits for [`swap_in`] (see `lock.rs`). If another window
//!   holds it, [`build_update`] returns [`Error::Busy`] and deletes nothing.
//! - Nothing is renamed into place unsynced: the importer fsyncs the staging DB, [`swap_in`]
//!   fsyncs it again and (on Unix) the directory after the rename.
//! - Peak memory: download and filter stream in constant memory; the import is the peak
//!   (SPEC: no hard limit; the import's peak RSS is recorded).

mod download;
mod filter;
mod lock;
mod manifest;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub use download::{DownloadProgress, fetch_source};
pub use filter::FilterStats;
pub use manifest::{FileEntry, Manifest};

/// `data/sources.toml`, embedded so the app can update without the repo.
pub const SOURCES_TOML: &str = include_str!("../../../data/sources.toml");

/// Rough numbers for the confirmation dialog (SPEC: "shows the download size and the expected
/// time"). Download size of all sources together (the raw kaikki dump ~2.9 GB, OEWN 11 MB,
/// Moby 25 MB), and the free disk space an update needs at its peak.
///
/// The peak is the VACUUM at the end of the import. On disk by then (measured on the
/// 2026-10-30 dump, checkpoint 8, final DB 477 MB): the downloads in the work dir (kaikki
/// filtered 428 MB + OEWN 11 MB + Moby 25 MB = 464 MB), the staging DB `<staging>.tmp` before
/// the VACUUM (528 MB) and VACUUM's temporary copy (`temp_store = FILE`, about the compacted
/// size, 477 MB, in the system temp dir, which may be the same volume). That is ~1.5 GB;
/// 2 GB leaves headroom for a larger dump next month. The live `dict.db` (~477 MB) is already
/// on disk and is replaced by the swap, so it is not part of the free space needed.
pub const APPROX_DOWNLOAD_BYTES: u64 = 3_100_000_000;
pub const APPROX_DISK_NEEDED_BYTES: u64 = 2_000_000_000;

/// The parsed `sources.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    pub sources: Vec<Source>,
}

/// One `[[source]]` of `sources.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub url: String,
    pub file: String,
    /// `Some("kaikki-es-en")` or `None`.
    pub filter: Option<String>,
    pub license: String,
    pub homepage: String,
    pub attribution: String,
    pub used_for: Vec<String>,
}

impl Sources {
    /// Parses `sources.toml` text (unknown fields and unknown filters are errors).
    pub fn parse(text: &str) -> Result<Sources, Error> {
        manifest::parse_sources(text)
    }

    /// The embedded [`SOURCES_TOML`].
    pub fn embedded() -> Sources {
        Sources::parse(SOURCES_TOML).expect("embedded data/sources.toml is valid")
    }
}

/// What [`build_update`] reports. `fraction` is the overall progress in `0.0..=1.0` (download
/// weighted by bytes, import by its phases), for a single progress bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    pub fraction: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// Downloading (and filtering, on the fly) source number `index` (counting from 0, in
    /// download order, see [`download_order`]) of `count`.
    Download {
        source_id: String,
        index: usize,
        count: usize,
        bytes_done: u64,
        /// From Content-Length, if the server sent it.
        bytes_total: Option<u64>,
    },
    /// Building the new dictionary.
    Import(importer::Progress),
    /// Removing the downloaded files.
    Cleanup,
}

/// Where [`build_update`] works.
#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub sources: Sources,
    /// Scratch dir for the filtered downloads and `manifest.toml`. Created if missing.
    pub work_dir: PathBuf,
    /// Where the new DB is written (e.g. `<data dir>/dict.db.new`). Must not be the live DB
    /// (named `dict.db`) nor lie inside `work_dir`: [`build_update`] refuses those.
    pub staging: PathBuf,
}

impl UpdateOptions {
    /// The standard layout inside a data dir: `work_dir = <dir>/update-work`,
    /// `staging = <dir>/dict.db.new`.
    pub fn in_data_dir(data_dir: &Path, sources: Sources) -> UpdateOptions {
        UpdateOptions {
            sources,
            work_dir: data_dir.join("update-work"),
            staging: data_dir.join("dict.db.new"),
        }
    }
}

/// What a finished [`build_update`] produced.
#[derive(Debug, Clone)]
pub struct UpdateOutcome {
    /// The new, complete DB (= `UpdateOptions::staging`).
    pub staging: PathBuf,
    pub import_stats: importer::ImportStats,
}

/// Downloads, filters and imports into `opts.staging`. Blocking; run it on a worker thread.
/// See the module docs for the failure invariants.
pub fn build_update(
    opts: &UpdateOptions,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<UpdateOutcome, Error> {
    check_options(opts)?;
    // Before anything is deleted: another window's run or waiting staging file stays alone.
    // Declared before `guard`, so on an early return the files go before the lock does.
    let running = lock::acquire(&opts.staging)?;
    let work = &opts.work_dir;
    let manifest_path = work.join("manifest.toml");
    // Armed from the start: whatever this run creates goes again on any early return.
    let mut guard = Cleanup {
        staging: Some(opts.staging.clone()),
        staging_tmp: importer::tmp_path(&opts.staging),
        work_files: vec![manifest_path.clone(), Manifest::tmp_path(&manifest_path)],
        work_dir: work.clone(),
    };
    for s in &opts.sources.sources {
        guard.work_files.push(work.join(&s.file));
        guard.work_files.push(work.join(format!("{}.part", s.file)));
    }
    // Leftovers of a killed run (the app quit while a long SQLite statement ran, a crash, a
    // power cut): a stale staging DB, `.part` files, a complete download, a manifest. Every
    // one of them would be overwritten anyway; removing them first frees the disk space and
    // makes sure nothing of an older run can end up in this one.
    guard.remove_files(true);
    fs::create_dir_all(work).map_err(|e| Error::io(work, e))?;

    let mut bar = Bar::new(&opts.sources);
    let count = opts.sources.sources.len();
    let mut entries = Vec::with_capacity(count);
    // `step` is the position in the download order (what the progress reports show);
    // `index` is the position in `sources.toml` (what the bar's per-source tables use).
    for (step, index) in download_order(&opts.sources).into_iter().enumerate() {
        let source = &opts.sources.sources[index];
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let entry = fetch_source(
            source,
            None,
            work,
            &mut |p| {
                let fraction = bar.download(index, &p);
                progress(Progress {
                    stage: Stage::Download {
                        source_id: source.id.clone(),
                        index: step,
                        count,
                        bytes_done: p.bytes_done,
                        bytes_total: p.bytes_total,
                    },
                    fraction,
                });
            },
            cancel,
            || Ok(()),
        )?;
        if entry.lines_kept == Some(0) {
            return Err(Error::Incomplete(format!(
                "{} has no Spanish or English entries (none of its {} lines was kept)",
                entry.url,
                entry.lines_read.unwrap_or(0)
            )));
        }
        bar.finished(index, entry.upstream_bytes);
        entries.push(entry);
    }
    Manifest { files: entries }.save(&manifest_path)?;

    let import_opts = importer::ImportOptions {
        data_dir: work.clone(),
        out: opts.staging.clone(),
        built_at: None,
    };
    let import_stats = importer::import(
        &import_opts,
        &mut |p| {
            let fraction = bar.import(&p);
            progress(Progress {
                stage: Stage::Import(p),
                fraction,
            });
        },
        cancel,
    )
    .map_err(|e| match e {
        importer::Error::Cancelled => Error::Cancelled,
        e => Error::Import(e),
    })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    verify_staging(&opts.staging)?;

    progress(Progress {
        stage: Stage::Cleanup,
        fraction: 1.0,
    });
    // Keep the finished DB; the downloads and the manifest go when the guard drops.
    guard.staging = None;
    drop(guard);
    running.keep();
    Ok(UpdateOutcome {
        staging: opts.staging.clone(),
        import_stats,
    })
}

/// The order in which [`build_update`] downloads, as indices into `sources.sources`: the small
/// unfiltered sources first, the big filtered dump last, so a failure of a small source (an
/// unreachable URL, a 404) comes after seconds, not after the hour the dump takes. Stable:
/// sources of the same kind keep their `sources.toml` order. (`sources.toml` itself keeps its
/// order: the manifest and `xtask fetch` use it.)
pub fn download_order(sources: &Sources) -> Vec<usize> {
    let mut order: Vec<usize> = (0..sources.sources.len()).collect();
    order.sort_by_key(|&i| sources.sources[i].filter.is_some());
    order
}

/// Drops a finished but unwanted staging file (e.g. the user cancelled after the build
/// finished) and releases the update lock that was kept for it.
pub fn discard(outcome: &UpdateOutcome) {
    let _ = fs::remove_file(&outcome.staging);
    lock::release(&outcome.staging);
}

/// [`build_update`] deletes `staging` and everything in `work_dir` first: refuse a layout in
/// which that would hit the live DB, the lock file or the staging file itself.
fn check_options(opts: &UpdateOptions) -> Result<(), Error> {
    let bad = |why: &str| {
        Err(Error::BadOptions(format!(
            "staging {} {why}",
            opts.staging.display()
        )))
    };
    match opts.staging.file_name().and_then(|n| n.to_str()) {
        None => return bad("has no file name"),
        Some(dict_core::DB_FILE_NAME) => return bad("is named like the live dictionary"),
        Some(lock::LOCK_FILE_NAME) => return bad("is named like the update lock"),
        Some(_) => {}
    }
    if opts.work_dir.as_os_str().is_empty() {
        return Err(Error::BadOptions("the work dir is empty".into()));
    }
    if opts.staging.starts_with(&opts.work_dir) {
        return bad("lies inside the work dir");
    }
    Ok(())
}

/// The new DB must open and hold data in both directions. Fixture-sized DBs pass; what fails
/// is a DB a changed upstream format (e.g. a renamed field) emptied of one language, which
/// would otherwise replace a working dictionary.
fn verify_staging(staging: &Path) -> Result<(), Error> {
    let dict = dict_core::Dict::open(staging)
        .map_err(|e| Error::Incomplete(format!("the new dictionary cannot be opened: {e}")))?;
    let exists = |sql: &str, arg: &str| -> Result<bool, Error> {
        dict.connection()
            .query_row(sql, [arg], |r| r.get(0))
            .map_err(|e| Error::Incomplete(format!("the new dictionary cannot be read: {e}")))
    };
    for (lang, name) in [("es", "Spanish"), ("en", "English")] {
        if !exists("SELECT EXISTS(SELECT 1 FROM entries WHERE lang = ?1)", lang)? {
            return Err(Error::Incomplete(format!(
                "the new dictionary has no {name} entries"
            )));
        }
    }
    for (source, dir) in [
        ("gloss", "Spanish→English"),
        ("wikt-translations", "English→Spanish"),
    ] {
        if !exists(
            "SELECT EXISTS(SELECT 1 FROM translations WHERE source = ?1)",
            source,
        )? {
            return Err(Error::Incomplete(format!(
                "the new dictionary has no {dir} translations"
            )));
        }
    }
    Ok(())
}

/// Removes what [`build_update`] created. `staging` (and its `.tmp`) only while armed, i.e. on
/// error or cancel; the work files always; the work dir if it ended up empty.
struct Cleanup {
    staging: Option<PathBuf>,
    staging_tmp: PathBuf,
    work_files: Vec<PathBuf>,
    work_dir: PathBuf,
}

impl Cleanup {
    /// Removes the work files, and with `staging` also the staging DB and its `.tmp`.
    fn remove_files(&self, staging: bool) {
        if staging && let Some(path) = &self.staging {
            let _ = fs::remove_file(path);
            let _ = fs::remove_file(&self.staging_tmp);
        }
        for f in &self.work_files {
            let _ = fs::remove_file(f);
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.remove_files(true);
        // Fails (and is meant to) if anything else lives there.
        let _ = fs::remove_dir(&self.work_dir);
    }
}

/// Share of the progress bar for the download stage; the import gets the rest. Measured on an
/// M4 (checkpoint 7 review): the import takes seconds to minutes, while download plus the
/// streaming filter takes up to an hour (kaikki.org serves ~1 MB/s).
const DOWNLOAD_SHARE: f32 = 0.9;

/// Computes [`Progress::fraction`]. The download part is weighted by bytes: each source counts
/// with its Content-Length once known, before that with a guess (filtered sources are the big
/// dumps, the others small). The import part follows the importer's phases. Never goes back.
struct Bar {
    expected: Vec<u64>,
    done: Vec<u64>,
    last: f32,
}

impl Bar {
    fn new(sources: &Sources) -> Bar {
        let expected = sources
            .sources
            .iter()
            .map(|s| {
                if s.filter.is_some() {
                    APPROX_DOWNLOAD_BYTES
                } else {
                    APPROX_DOWNLOAD_BYTES / 64
                }
            })
            .collect::<Vec<_>>();
        Bar {
            done: vec![0; expected.len()],
            expected,
            last: 0.0,
        }
    }

    fn download(&mut self, index: usize, p: &DownloadProgress) -> f32 {
        if let Some(total) = p.bytes_total {
            self.expected[index] = total;
        }
        self.done[index] = p.bytes_done;
        self.set(DOWNLOAD_SHARE * self.download_ratio())
    }

    fn finished(&mut self, index: usize, bytes: u64) {
        self.expected[index] = bytes;
        self.done[index] = bytes;
    }

    fn download_ratio(&self) -> f32 {
        let expected: u64 = self
            .expected
            .iter()
            .zip(&self.done)
            .map(|(e, d)| (*e).max(*d))
            .sum();
        let done: u64 = self.done.iter().sum();
        if expected == 0 {
            1.0
        } else {
            (done as f64 / expected as f64) as f32
        }
    }

    fn import(&mut self, p: &importer::Progress) -> f32 {
        use importer::Phase;
        // Rows/elements have no known total: approach the end of the phase asymptotically.
        let creep = |n: u64, scale: f64| (1.0 - (-(n as f64) / scale).exp()) as f32;
        // Shares of the checkpoint 7 import (M4, 21 s: WordNet 0.4 s, reading 11.5 s, resolving
        // 3.4 s, writing 3.6 s, full-text 0.9 s, ANALYZE 0.4 s, VACUUM 1 s). Checkpoint 8 reads
        // WordNet and Moby in the first phase and writes more rows, so the real shares differ;
        // the bar only has to be monotonic and end at 1.0, and this part is under 10 % of it.
        let phase = match p.phase {
            Phase::Wordnet => 0.02 * creep(p.lines_read, 1e6),
            Phase::Reading => {
                let r = if p.bytes_total == 0 {
                    0.0
                } else {
                    (p.bytes_read as f64 / p.bytes_total as f64) as f32
                };
                0.02 + 0.53 * r.min(1.0)
            }
            Phase::Resolving => 0.55,
            Phase::Writing => 0.71 + 0.18 * creep(p.rows_written, 2e6),
            Phase::Indexing | Phase::FullText => 0.89,
            Phase::Analyze => 0.93,
            Phase::Vacuum => 0.95,
            Phase::Finishing => 0.99,
        };
        self.set(DOWNLOAD_SHARE + (1.0 - DOWNLOAD_SHARE) * phase)
    }

    fn set(&mut self, f: f32) -> f32 {
        self.last = self.last.max(f.clamp(0.0, 1.0));
        self.last
    }
}

/// How often, and how far apart, [`swap_in`] retries a rename that Windows refused.
const SWAP_RETRIES: u32 = 5;
const SWAP_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

/// Replaces `live` with `staging` by an atomic rename (same directory). The caller must have
/// closed every connection to `live` first (Windows refuses to rename over an open file).
/// Retries briefly (e.g. 5 × 200 ms) on Windows sharing violations. On error `live` is
/// unchanged and `staging` is kept, so the caller can retry.
///
/// Uses [`std::fs::rename`], which replaces an existing `live`: on Unix that is `rename(2)`,
/// atomic within one volume. On Windows std renames by handle with
/// `FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS` and falls back to
/// `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`; both are atomic on NTFS within one volume. Either
/// way, a `live` that some process still has open without `FILE_SHARE_DELETE` (SQLite opens
/// without it) makes the rename fail with a sharing violation (32), lock violation (33) or
/// access denied (5): those are retried, nothing else is. Other platforms never retry.
///
/// Durability: `staging` is fsynced before the rename, and on Unix the directory after it
/// (best effort: the rename has happened by then), so a power cut right after a swap cannot
/// leave `live` pointing at pages that never reached the disk. A successful swap releases the
/// update lock [`build_update`] kept for `staging`.
pub fn swap_in(staging: &Path, live: &Path) -> Result<(), Error> {
    // Write access: Windows' `FlushFileBuffers` needs it.
    fs::OpenOptions::new()
        .write(true)
        .open(staging)
        .and_then(|f| f.sync_all())
        .map_err(|e| Error::io(staging, e))?;
    let mut attempt = 0;
    loop {
        match fs::rename(staging, live) {
            Ok(()) => {
                sync_parent_dir(live);
                lock::release(staging);
                return Ok(());
            }
            Err(e) if attempt < SWAP_RETRIES && retryable(&e) => {
                attempt += 1;
                std::thread::sleep(SWAP_RETRY_DELAY);
            }
            Err(e) => return Err(Error::io(live, e)),
        }
    }
}

/// Makes a rename into `path`'s directory durable (Unix; NTFS journals renames and Windows has
/// no directory fsync). Errors are ignored: the rename already happened.
fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// A rename error that may go away once another handle to the file is closed.
#[cfg(windows)]
fn retryable(e: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(not(windows))]
fn retryable(_: &io::Error) -> bool {
    false
}

/// Update errors. The `Display` text is shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("update cancelled")]
    Cancelled,
    /// DNS, TLS, connection reset, timeout…
    #[error("could not download {url}: {message}")]
    Network { url: String, message: String },
    #[error("{url} answered HTTP {status}")]
    Http { url: String, status: u16 },
    /// The body ended early or was corrupt.
    #[error("the download of {url} was incomplete: {message}")]
    Truncated { url: String, message: String },
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("bad sources.toml: {0}")]
    Sources(String),
    /// Another app window (or another build in this process) is updating the dictionary, or
    /// has a finished update waiting to be swapped in. Nothing was deleted.
    #[error("another window is updating the dictionary; finish or close it first, then try again")]
    Busy,
    /// The download or the new DB is unusable (e.g. no entries of one language): the live
    /// dictionary was kept.
    #[error("the update was not installed: {0}")]
    Incomplete(String),
    /// [`UpdateOptions`] that would delete the wrong files.
    #[error("bad update options: {0}")]
    BadOptions(String),
    #[error(transparent)]
    Import(#[from] importer::Error),
}

impl Error {
    pub(crate) fn io(path: &Path, source: io::Error) -> Error {
        Error::Io {
            path: path.to_owned(),
            source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(done: u64, total: Option<u64>) -> DownloadProgress {
        DownloadProgress {
            bytes_done: done,
            bytes_total: total,
            lines_kept: None,
        }
    }

    #[test]
    fn in_data_dir_layout() {
        let o = UpdateOptions::in_data_dir(Path::new("/d"), Sources::embedded());
        assert_eq!(o.work_dir, Path::new("/d/update-work"));
        assert_eq!(o.staging, Path::new("/d/dict.db.new"));
    }

    #[test]
    fn small_unfiltered_sources_download_first() {
        let sources = Sources::embedded();
        let order = download_order(&sources);
        let ids: Vec<&str> = order
            .iter()
            .map(|&i| sources.sources[i].id.as_str())
            .collect();
        assert_eq!(ids, ["oewn", "moby", "kaikki-raw"]);

        // Stable, and any number of sources: unfiltered keep their relative order.
        let mut s = sources.clone();
        let mut extra = s.sources[1].clone();
        extra.id = "extra".into();
        s.sources.insert(0, extra);
        let ids: Vec<&str> = download_order(&s)
            .iter()
            .map(|&i| s.sources[i].id.as_str())
            .collect();
        assert_eq!(ids, ["extra", "oewn", "moby", "kaikki-raw"]);
    }

    #[test]
    fn bar_is_weighted_by_bytes_and_monotonic() {
        // Two sources: one big (filtered) and one small.
        let mut sources = Sources::embedded();
        sources.sources.truncate(2);
        let mut bar = Bar::new(&sources);
        assert_eq!(bar.download(0, &dl(0, Some(900))), 0.0);
        // Content-Length known for the big one; the small one is still a guess.
        let half = bar.download(0, &dl(450, Some(900)));
        assert!(half > 0.0 && half < DOWNLOAD_SHARE / 2.0, "{half}");
        bar.finished(0, 900);
        let f = bar.download(1, &dl(50, Some(100)));
        assert!((f - DOWNLOAD_SHARE * 950.0 / 1000.0).abs() < 1e-4, "{f}");
        bar.finished(1, 100);
        assert!((bar.download(1, &dl(100, Some(100))) - DOWNLOAD_SHARE).abs() < 1e-6);
        let mut last = DOWNLOAD_SHARE;
        for phase in [
            importer::Phase::Wordnet,
            importer::Phase::Reading,
            importer::Phase::Resolving,
            importer::Phase::Writing,
            importer::Phase::Indexing,
            importer::Phase::FullText,
            importer::Phase::Analyze,
            importer::Phase::Vacuum,
            importer::Phase::Finishing,
        ] {
            let f = bar.import(&importer::Progress {
                phase,
                ..Default::default()
            });
            assert!(f >= last && f <= 1.0, "{phase:?}: {f}");
            last = f;
        }
        // A smaller value afterwards does not move the bar back.
        assert_eq!(bar.download(0, &dl(0, None)), last);
    }
}
