//! dict-core's public error type.

/// Errors returned by dict-core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An error from SQLite.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}
