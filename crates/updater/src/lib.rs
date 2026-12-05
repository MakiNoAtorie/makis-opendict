//! Downloading and rebuilding `dict.db` (checkpoint 7). **The only crate that goes online.**
//!
//! **Contract module**: the public items here are fixed before parallel work. One agent moves
//! the download and filter code from `xtask` into this crate and fills in the bodies; another
//! wires [`build_update`] and [`swap_in`] into the app.
//!
//! # Pipeline ([`build_update`])
//! For every source in [`Sources`], stream: HTTP body → SHA-256 tee → (kaikki: gunzip →
//! `kaikki-es-en` filter → gzip) → `<work_dir>/<file>.part` → rename. The unfiltered dump is
//! never written to disk. Then write `<work_dir>/manifest.toml` (provenance, read by the
//! importer), run [`importer::import`] with `out = staging`, and delete the work dir's files.
//! The live `dict.db` is never touched: [`swap_in`] does that, after the caller has closed it.
//!
//! # Failure invariants
//! - On any error or cancel, `staging`, `<staging>.tmp` and every file this run created in
//!   `work_dir` are removed. The live `dict.db` is untouched.
//! - Cancel is polled at least every ~64 KiB of download and at every importer progress call;
//!   a cancelled run returns [`Error::Cancelled`] promptly (within about a second).
//! - A truncated download (connection closed early, Content-Length mismatch, gzip without its
//!   trailer) is an error, never a silently smaller dictionary.
//! - Peak memory: download and filter stream in constant memory; the import is the peak
//!   (SPEC: under 1 GB for the whole process).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// `data/sources.toml`, embedded so the app can update without the repo.
pub const SOURCES_TOML: &str = include_str!("../../../data/sources.toml");

/// Rough numbers for the confirmation dialog (SPEC: "shows the download size and the expected
/// time"). Download size of all sources together, and the disk space needed during an update
/// (filtered dump + staging DB + its `.tmp`).
pub const APPROX_DOWNLOAD_BYTES: u64 = 3_100_000_000;
pub const APPROX_DISK_NEEDED_BYTES: u64 = 1_500_000_000;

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
        let _ = text;
        todo!()
    }

    /// The embedded [`SOURCES_TOML`].
    pub fn embedded() -> Sources {
        todo!()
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
    /// Downloading (and filtering, on the fly) source `index` of `count`.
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
    /// Where the new DB is written (e.g. `<data dir>/dict.db.new`). Must not be the live DB.
    pub staging: PathBuf,
}

impl UpdateOptions {
    /// The standard layout inside a data dir: `work_dir = <dir>/update-work`,
    /// `staging = <dir>/dict.db.new`.
    pub fn in_data_dir(data_dir: &Path, sources: Sources) -> UpdateOptions {
        let _ = (data_dir, sources);
        todo!()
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
    let _ = (opts, progress, cancel);
    todo!()
}

/// Replaces `live` with `staging` by an atomic rename (same directory). The caller must have
/// closed every connection to `live` first (Windows refuses to rename over an open file).
/// Retries briefly (e.g. 5 × 200 ms) on Windows sharing violations. On error `live` is
/// unchanged and `staging` is kept, so the caller can retry.
pub fn swap_in(staging: &Path, live: &Path) -> Result<(), Error> {
    let _ = (staging, live);
    todo!()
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
    #[error(transparent)]
    Import(#[from] importer::Error),
}
