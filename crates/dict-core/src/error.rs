//! dict-core's public error type.

use std::path::PathBuf;

/// Errors returned by dict-core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An error from SQLite.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// There is no file at `path`. The GUI shows its missing-DB screen for this
    /// (see [`crate::locate_db`] for the places that are searched).
    #[error("no dictionary database at {}", path.display())]
    DbNotFound { path: PathBuf },

    /// The file exists but is not a `dict.db`: not SQLite, or no readable
    /// `meta.schema_version`.
    #[error("{} is not a dictionary database: {reason}", path.display())]
    NotADictionary { path: PathBuf, reason: String },

    /// The DB was built for another schema version. Rebuild it with a matching importer
    /// (or update it from the app).
    #[error(
        "{} has schema version {found}, but this program needs version {expected}; \
         rebuild or update the database",
        path.display()
    )]
    IncompatibleSchema {
        path: PathBuf,
        found: i64,
        expected: i64,
    },

    /// [`crate::Dict::entry`] was given an id that is not in the DB (ids change on every
    /// rebuild).
    #[error("no entry with id {0}")]
    EntryNotFound(crate::EntryId),

    /// `user.db` was written by a newer version of the program (`PRAGMA user_version` is
    /// higher than this program knows). It is left untouched.
    #[error(
        "{} was written by a newer version of this program (user schema {found}, this program \
         knows up to {known}); it was not modified",
        path.display()
    )]
    IncompatibleUserDb {
        path: PathBuf,
        found: i64,
        known: i64,
    },

    /// The file at the `user.db` path is an SQLite DB that this program did not create (it has
    /// tables but `PRAGMA user_version` 0). It is left untouched.
    #[error("{} is not a user database ({reason}); it was not modified", path.display())]
    NotAUserDb { path: PathBuf, reason: String },
}
