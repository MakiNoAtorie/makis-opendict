//! `user.db`: history and favorites (checkpoint 5). **Contract module**: the signatures here are
//! fixed before parallel work; implementations fill in the bodies.
//!
//! - Lives in the platform data dir next to a downloaded `dict.db` ([`user_db_path`]), or at
//!   `OPENDICT_USER_DB` if that is set (tests, benchmarks, portable use).
//! - Opened read-write, WAL off (plain rollback journal), with its own `PRAGMA user_version`
//!   migrations. A newer `user_version` than this program knows is refused with
//!   [`Error::IncompatibleUserDb`] and never modified.
//! - Rows are keyed by (lang, word, pos), never by entry id: ids change on every `dict.db`
//!   rebuild (SPEC "Schema", user.db). [`crate::Dict::find_entries`] maps a key back to entries.

use std::path::{Path, PathBuf};

use crate::{Direction, EntrySummary, Error, Lang};

/// Env var that overrides where `user.db` lives.
pub const USER_DB_ENV_VAR: &str = "OPENDICT_USER_DB";
/// File name of the user DB inside the data dir.
pub const USER_DB_FILE_NAME: &str = "user.db";
/// History is capped at this many rows (oldest dropped first).
pub const HISTORY_CAP: usize = 1000;

/// The stable key of a headword: survives `dict.db` rebuilds.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WordKey {
    pub lang: Lang,
    pub word: String,
    pub pos: String,
}

impl WordKey {
    /// The key of an entry.
    pub fn of(summary: &EntrySummary) -> WordKey {
        WordKey {
            lang: summary.lang,
            word: summary.word.clone(),
            pos: summary.pos.clone(),
        }
    }
}

/// One history row: what was searched, and which entry was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryItem {
    pub id: i64,
    /// The text in the search box when the entry was opened (may differ from `key.word`,
    /// e.g. `fui` → `ir`). Empty when the entry was reached by clicking a word.
    pub query: String,
    pub direction: Direction,
    pub key: WordKey,
    /// Unix seconds.
    pub ts: i64,
}

/// One favorite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Favorite {
    pub key: WordKey,
    /// Unix seconds.
    pub added_ts: i64,
}

/// Where `user.db` lives: `OPENDICT_USER_DB` if set (authoritative), else
/// `<data_dir>/user.db`. `None` only if there is no home directory.
pub fn user_db_path() -> Option<PathBuf> {
    todo!()
}

/// An open `user.db`.
pub struct UserDb {
    #[allow(dead_code)]
    conn: rusqlite::Connection,
}

impl UserDb {
    /// Opens (creating the file and its parent dirs if needed) and migrates `user.db`.
    pub fn open(path: impl AsRef<Path>) -> Result<UserDb, Error> {
        let _ = path;
        todo!()
    }

    /// An in-memory user DB (tests, or a fallback when the file can't be opened).
    pub fn open_in_memory() -> Result<UserDb, Error> {
        todo!()
    }

    /// Records that an entry was opened. A push identical to the newest row (same query,
    /// direction and key) only updates its `ts`. Trims to [`HISTORY_CAP`] rows.
    pub fn push_history(
        &self,
        query: &str,
        direction: Direction,
        key: &WordKey,
        ts: i64,
    ) -> Result<(), Error> {
        let _ = (query, direction, key, ts);
        todo!()
    }

    /// Newest first, at most `limit` rows.
    pub fn history(&self, limit: usize) -> Result<Vec<HistoryItem>, Error> {
        let _ = limit;
        todo!()
    }

    /// Deletes all history.
    pub fn clear_history(&self) -> Result<(), Error> {
        todo!()
    }

    /// Adds a favorite; adding an existing one keeps its original `added_ts`.
    pub fn add_favorite(&self, key: &WordKey, ts: i64) -> Result<(), Error> {
        let _ = (key, ts);
        todo!()
    }

    /// Removes a favorite (no error if absent).
    pub fn remove_favorite(&self, key: &WordKey) -> Result<(), Error> {
        let _ = key;
        todo!()
    }

    pub fn is_favorite(&self, key: &WordKey) -> Result<bool, Error> {
        let _ = key;
        todo!()
    }

    /// All favorites, sorted by word (case-insensitive, accent-folded), then lang, then pos.
    pub fn favorites(&self) -> Result<Vec<Favorite>, Error> {
        todo!()
    }
}

impl crate::Dict {
    /// Entries for a [`WordKey`], ordered by `etym_no`. Empty if the word is gone after a
    /// rebuild (the UI then shows the key greyed out).
    pub fn find_entries(&self, key: &WordKey) -> Result<Vec<EntrySummary>, Error> {
        let _ = key;
        todo!()
    }
}
