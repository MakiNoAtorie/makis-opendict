//! `user.db`: history and favorites (checkpoint 5).
//!
//! - Lives in the platform data dir next to a downloaded `dict.db` ([`user_db_path`]), or at
//!   `OPENDICT_USER_DB` if that is set (tests, benchmarks, portable use).
//! - Opened read-write, WAL off (plain rollback journal), with its own `PRAGMA user_version`
//!   migrations. A newer `user_version` than this program knows is refused with
//!   [`Error::IncompatibleUserDb`] and never modified.
//! - Rows are keyed by (lang, word, pos), never by entry id: ids change on every `dict.db`
//!   rebuild (SPEC "Schema", user.db). [`crate::Dict::find_entries`] maps a key back to entries.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::{Direction, EntrySummary, Error, Lang, fold};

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
///
/// An empty `OPENDICT_USER_DB` counts as unset.
pub fn user_db_path() -> Option<PathBuf> {
    resolve_path(std::env::var_os(USER_DB_ENV_VAR), crate::data_dir())
}

/// [`user_db_path`] with its inputs passed in (testable without touching the environment).
fn resolve_path(env: Option<OsString>, data_dir: Option<PathBuf>) -> Option<PathBuf> {
    match env {
        Some(p) if !p.is_empty() => Some(PathBuf::from(p)),
        _ => data_dir.map(|d| d.join(USER_DB_FILE_NAME)),
    }
}

/// The highest `PRAGMA user_version` this program knows.
const USER_SCHEMA_VERSION: i64 = 1;

/// How long to wait for another process (a second app instance) holding the write lock.
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// Migration steps: `MIGRATIONS[n]` upgrades `user_version` n to n + 1.
const MIGRATIONS: [&str; USER_SCHEMA_VERSION as usize] = [
    // 0 -> 1: the SPEC schema.
    "CREATE TABLE IF NOT EXISTS history(
         id INTEGER PRIMARY KEY,
         query TEXT NOT NULL,
         direction TEXT NOT NULL,
         lang TEXT NOT NULL,
         word TEXT NOT NULL,
         pos TEXT NOT NULL,
         ts INTEGER NOT NULL
     );
     CREATE TABLE IF NOT EXISTS favorites(
         lang TEXT NOT NULL,
         word TEXT NOT NULL,
         pos TEXT NOT NULL,
         added_ts INTEGER NOT NULL,
         PRIMARY KEY(lang, word, pos)
     ) WITHOUT ROWID;",
];

/// An open `user.db`.
pub struct UserDb {
    conn: Connection,
}

impl UserDb {
    /// Opens (creating the file and its parent dirs if needed) and migrates `user.db`.
    ///
    /// Plain rollback journal (no WAL), a 2 s busy timeout. A file that is not SQLite gives
    /// [`Error::Sqlite`] and is not modified; a `user_version` newer than this program knows
    /// gives [`Error::IncompatibleUserDb`], also before anything is written.
    pub fn open(path: impl AsRef<Path>) -> Result<UserDb, Error> {
        let path = path.as_ref();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            // A failure here shows up again, with a clearer cause, when SQLite opens the file.
            let _ = std::fs::create_dir_all(parent);
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // All version and foreign-file checks happen in `migrate`, under the write lock, and
        // before anything is written. Only then is the journal mode set (it can write to the
        // file), so a refused file is never touched.
        migrate(&mut conn, path)?;
        // Returns the resulting mode as a row; `DELETE` is also SQLite's default.
        let _: String = conn.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
        Ok(UserDb { conn })
    }

    /// An in-memory user DB (tests, or a fallback when the file can't be opened).
    pub fn open_in_memory() -> Result<UserDb, Error> {
        let mut conn = Connection::open_in_memory()?;
        migrate(&mut conn, Path::new(":memory:"))?;
        Ok(UserDb { conn })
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
        // Takes the write lock up front: no upgrade deadlocks between two app instances.
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let newest: Option<(i64, String, String, String, String, String)> = tx
            .query_row(
                "SELECT id, query, direction, lang, word, pos FROM history \
                 ORDER BY id DESC LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let same_as_newest = match &newest {
            Some((id, q, d, l, w, p)) => (q == query
                && d == direction.as_str()
                && l == key.lang.as_str()
                && *w == key.word
                && *p == key.pos)
                .then_some(*id),
            None => None,
        };
        if let Some(id) = same_as_newest {
            tx.execute("UPDATE history SET ts = ?1 WHERE id = ?2", (ts, id))?;
        } else {
            tx.execute(
                "INSERT INTO history(query, direction, lang, word, pos, ts) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (
                    query,
                    direction.as_str(),
                    key.lang.as_str(),
                    &key.word,
                    &key.pos,
                    ts,
                ),
            )?;
            // Everything at or below the (cap + 1)-th newest id goes.
            tx.execute(
                "DELETE FROM history WHERE id <= \
                 (SELECT id FROM history ORDER BY id DESC LIMIT 1 OFFSET ?1)",
                [HISTORY_CAP as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Newest first, at most `limit` rows.
    ///
    /// Rows whose `direction` or `lang` this program does not recognise (written by a newer
    /// version) are skipped, so fewer than `limit` rows may come back.
    pub fn history(&self, limit: usize) -> Result<Vec<HistoryItem>, Error> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, query, direction, lang, word, pos, ts FROM history \
             ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([i64::try_from(limit).unwrap_or(i64::MAX)], |r| {
            let direction: String = r.get(2)?;
            let lang: String = r.get(3)?;
            let (Ok(direction), Ok(lang)) = (direction.parse(), lang.parse()) else {
                return Ok(None);
            };
            Ok(Some(HistoryItem {
                id: r.get(0)?,
                query: r.get(1)?,
                direction,
                key: WordKey {
                    lang,
                    word: r.get(4)?,
                    pos: r.get(5)?,
                },
                ts: r.get(6)?,
            }))
        })?;
        Ok(rows
            .filter_map(Result::transpose)
            .collect::<Result<Vec<_>, _>>()?)
    }

    /// Deletes all history.
    pub fn clear_history(&self) -> Result<(), Error> {
        self.conn.execute("DELETE FROM history", [])?;
        Ok(())
    }

    /// Adds a favorite; adding an existing one keeps its original `added_ts`.
    pub fn add_favorite(&self, key: &WordKey, ts: i64) -> Result<(), Error> {
        self.conn.execute(
            "INSERT OR IGNORE INTO favorites(lang, word, pos, added_ts) VALUES (?1, ?2, ?3, ?4)",
            (key.lang.as_str(), &key.word, &key.pos, ts),
        )?;
        Ok(())
    }

    /// Removes a favorite (no error if absent).
    pub fn remove_favorite(&self, key: &WordKey) -> Result<(), Error> {
        self.conn.execute(
            "DELETE FROM favorites WHERE lang = ?1 AND word = ?2 AND pos = ?3",
            (key.lang.as_str(), &key.word, &key.pos),
        )?;
        Ok(())
    }

    pub fn is_favorite(&self, key: &WordKey) -> Result<bool, Error> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM favorites WHERE lang = ?1 AND word = ?2 AND pos = ?3",
                (key.lang.as_str(), &key.word, &key.pos),
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// All favorites, sorted by word (case-insensitive, accent-folded), then lang, then pos.
    ///
    /// Rows with an unrecognised `lang` are skipped. Ties (same folded word, lang and pos) are
    /// ordered by the word as written, so the order is deterministic.
    pub fn favorites(&self) -> Result<Vec<Favorite>, Error> {
        let mut st = self
            .conn
            .prepare_cached("SELECT lang, word, pos, added_ts FROM favorites")?;
        let rows = st.query_map([], |r| {
            let lang: String = r.get(0)?;
            let Ok(lang) = lang.parse() else {
                return Ok(None);
            };
            Ok(Some(Favorite {
                key: WordKey {
                    lang,
                    word: r.get(1)?,
                    pos: r.get(2)?,
                },
                added_ts: r.get(3)?,
            }))
        })?;
        let mut favs = rows
            .filter_map(Result::transpose)
            .collect::<Result<Vec<_>, _>>()?;
        favs.sort_by_cached_key(|f| {
            (
                fold(&f.key.word),
                f.key.lang.as_str(),
                f.key.pos.clone(),
                f.key.word.clone(),
            )
        });
        Ok(favs)
    }
}

fn user_version(conn: &Connection) -> Result<i64, Error> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Refuses a file that has `user_version` 0 but already holds tables: it is some other
/// application's SQLite DB, and migrating it in place would write into it. A 0-byte or fresh
/// file has no tables. Reads only.
fn refuse_foreign_db(conn: &Connection, path: &Path, found: i64) -> Result<(), Error> {
    if found != 0 {
        return Ok(());
    }
    let has_tables: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table')",
        [],
        |r| r.get(0),
    )?;
    if has_tables {
        return Err(Error::NotAUserDb {
            path: path.to_owned(),
            reason: "it already contains tables that belong to something else".to_owned(),
        });
    }
    Ok(())
}

/// For a file already at the current `user_version`: requires the `history` and `favorites`
/// tables, so a foreign file that merely carries the same version number is refused.
fn require_user_tables(conn: &Connection, path: &Path) -> Result<(), Error> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('history', 'favorites')",
        [],
        |r| r.get(0),
    )?;
    if n == 2 {
        return Ok(());
    }
    Err(Error::NotAUserDb {
        path: path.to_owned(),
        reason: "it has the current user_version but lacks the history and favorites tables"
            .to_owned(),
    })
}

/// Runs the migration steps from the current `user_version` up to [`USER_SCHEMA_VERSION`],
/// each step in its own transaction together with its version bump.
fn migrate(conn: &mut Connection, path: &Path) -> Result<(), Error> {
    loop {
        // Re-read under the write lock: another instance may have migrated meanwhile.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found = user_version(&tx)?;
        if found > USER_SCHEMA_VERSION {
            return Err(Error::IncompatibleUserDb {
                path: path.to_owned(),
                found,
                known: USER_SCHEMA_VERSION,
            });
        }
        let step = usize::try_from(found).ok().and_then(|n| MIGRATIONS.get(n));
        let Some(step) = step else {
            if found == USER_SCHEMA_VERSION {
                require_user_tables(&tx, path)?;
                return Ok(());
            }
            return Err(Error::NotAUserDb {
                path: path.to_owned(),
                reason: format!("its user_version is {found}"),
            });
        };
        refuse_foreign_db(&tx, path, found)?;
        tx.execute_batch(step)?;
        // `PRAGMA` cannot take bound parameters; the number is ours.
        tx.execute_batch(&format!("PRAGMA user_version = {}", found + 1))?;
        tx.commit()?;
    }
}

impl crate::Dict {
    /// Entries for a [`WordKey`], ordered by `etym_no`. Empty if the word is gone after a
    /// rebuild (the UI then shows the key greyed out).
    ///
    /// `word` is compared exactly (case-sensitive); `word_fold` is only used to hit the index.
    pub fn find_entries(&self, key: &WordKey) -> Result<Vec<EntrySummary>, Error> {
        let mut st = self.connection().prepare_cached(crate::sql::FIND_ENTRIES)?;
        let rows = st.query_map(
            (key.lang.as_str(), fold(&key.word), &key.word, &key.pos),
            |r| EntrySummary::from_row(r, 0),
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{Dict, EntryId};

    /// A scratch directory under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "opendict-user-test-{}-{}-{tag}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn key(lang: Lang, word: &str, pos: &str) -> WordKey {
        WordKey {
            lang,
            word: word.into(),
            pos: pos.into(),
        }
    }

    fn count(db: &UserDb, table: &str) -> i64 {
        db.conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn resolve_path_env_wins_and_empty_is_unset() {
        let data = Some(PathBuf::from("/data"));
        assert_eq!(
            resolve_path(Some("/x/u.db".into()), data.clone()),
            Some(PathBuf::from("/x/u.db"))
        );
        assert_eq!(
            resolve_path(Some("/x/u.db".into()), None),
            Some(PathBuf::from("/x/u.db"))
        );
        assert_eq!(
            resolve_path(None, data.clone()),
            Some(PathBuf::from("/data/user.db"))
        );
        assert_eq!(
            resolve_path(Some(OsString::new()), data),
            Some(PathBuf::from("/data/user.db"))
        );
        assert_eq!(resolve_path(None, None), None);
    }

    #[test]
    fn open_creates_file_and_parents_then_reopens_with_data() {
        let s = Scratch::new("reopen");
        let path = s.file("a/b/user.db");
        let k = key(Lang::Es, "ir", "verb");
        {
            let db = UserDb::open(&path).unwrap();
            assert_eq!(user_version(&db.conn).unwrap(), USER_SCHEMA_VERSION);
            let mode: String = db
                .conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "delete");
            db.push_history("fui", Direction::EsEn, &k, 10).unwrap();
            db.add_favorite(&k, 11).unwrap();
        }
        assert!(path.exists());
        let db = UserDb::open(&path).unwrap();
        let h = db.history(10).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].query, "fui");
        assert_eq!(h[0].key, k);
        assert_eq!(h[0].ts, 10);
        assert_eq!(
            db.favorites().unwrap(),
            [Favorite {
                key: k,
                added_ts: 11
            }]
        );
    }

    #[test]
    fn migrates_an_empty_existing_file() {
        let s = Scratch::new("empty");
        let path = s.file("user.db");
        std::fs::write(&path, b"").unwrap();
        let db = UserDb::open(&path).unwrap();
        assert_eq!(user_version(&db.conn).unwrap(), 1);
        assert_eq!(count(&db, "history"), 0);
        assert_eq!(count(&db, "favorites"), 0);
    }

    #[test]
    fn unrelated_tables_at_version_zero_are_refused_and_untouched() {
        let s = Scratch::new("foreign");
        let path = s.file("user.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE notes(x); INSERT INTO notes VALUES (1);")
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        match UserDb::open(&path) {
            Err(e @ Error::NotAUserDb { .. }) => {
                assert!(e.to_string().contains("not a user database"), "{e}");
            }
            other => panic!("expected NotAUserDb, got {:?}", other.err()),
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!s.file("user.db-journal").exists());
    }

    #[test]
    fn negative_user_version_is_a_typed_error_and_untouched() {
        let s = Scratch::new("negative");
        let path = s.file("user.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE t(x); PRAGMA user_version = -1;")
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(UserDb::open(&path), Err(Error::NotAUserDb { .. })));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // `migrate` itself is also safe on a negative version.
        let mut c = Connection::open(&path).unwrap();
        assert!(matches!(
            migrate(&mut c, &path),
            Err(Error::NotAUserDb { .. })
        ));
    }

    #[test]
    fn current_version_without_user_tables_is_refused() {
        let s = Scratch::new("sameversion");
        let path = s.file("user.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE other(x); PRAGMA user_version = 1;")
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(UserDb::open(&path), Err(Error::NotAUserDb { .. })));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn fresh_path_migrates() {
        let s = Scratch::new("fresh");
        let db = UserDb::open(s.file("sub/user.db")).unwrap();
        assert_eq!(user_version(&db.conn).unwrap(), 1);
    }

    #[test]
    fn newer_user_version_is_refused_and_untouched() {
        let s = Scratch::new("newer");
        let path = s.file("user.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE future(x); PRAGMA user_version = 99;")
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        match UserDb::open(&path) {
            Err(Error::IncompatibleUserDb { found, known, .. }) => {
                assert_eq!((found, known), (99, USER_SCHEMA_VERSION));
            }
            other => panic!("expected IncompatibleUserDb, got {:?}", other.err()),
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // No leftover journal either.
        assert!(!s.file("user.db-journal").exists());
    }

    #[test]
    fn non_sqlite_file_is_an_error_and_untouched() {
        let s = Scratch::new("garbage");
        let path = s.file("user.db");
        let junk = b"this is definitely not a sqlite database, just text. ".repeat(40);
        std::fs::write(&path, &junk).unwrap();
        assert!(matches!(UserDb::open(&path), Err(Error::Sqlite(_))));
        assert_eq!(std::fs::read(&path).unwrap(), junk);
    }

    #[test]
    fn duplicate_pushes_collapse_only_when_newest() {
        let db = UserDb::open_in_memory().unwrap();
        let a = key(Lang::Es, "casa", "noun");
        let b = key(Lang::Es, "perro", "noun");
        db.push_history("casa", Direction::EsEn, &a, 1).unwrap();
        db.push_history("casa", Direction::EsEn, &a, 2).unwrap();
        let h = db.history(10).unwrap();
        assert_eq!((h.len(), h[0].ts), (1, 2));
        // Different query text, same key: a new row.
        db.push_history("", Direction::EsEn, &a, 3).unwrap();
        assert_eq!(count(&db, "history"), 2);
        // Different direction: a new row.
        db.push_history("", Direction::Synonyms, &a, 4).unwrap();
        assert_eq!(count(&db, "history"), 3);
        db.clear_history().unwrap();
        assert!(db.history(10).unwrap().is_empty());

        // A, B, A: three rows, newest first.
        db.push_history("a", Direction::EsEn, &a, 1).unwrap();
        db.push_history("b", Direction::EsEn, &b, 2).unwrap();
        db.push_history("a", Direction::EsEn, &a, 3).unwrap();
        let h = db.history(10).unwrap();
        assert_eq!(h.iter().map(|i| i.ts).collect::<Vec<_>>(), [3, 2, 1]);
        assert_eq!(h[1].key, b);
        assert_eq!(db.history(2).unwrap().len(), 2);
        assert!(db.history(0).unwrap().is_empty());
    }

    #[test]
    fn history_is_capped_oldest_first() {
        let db = UserDb::open_in_memory().unwrap();
        let n = HISTORY_CAP + 5;
        for i in 0..n {
            let k = key(Lang::En, &format!("w{i}"), "noun");
            db.push_history("", Direction::EnEs, &k, i as i64).unwrap();
        }
        assert_eq!(count(&db, "history"), HISTORY_CAP as i64);
        let h = db.history(usize::MAX).unwrap();
        assert_eq!(h.len(), HISTORY_CAP);
        assert_eq!(h[0].key.word, format!("w{}", n - 1));
        assert_eq!(h.last().unwrap().key.word, "w5");
    }

    #[test]
    fn unknown_direction_rows_are_skipped() {
        let db = UserDb::open_in_memory().unwrap();
        let k = key(Lang::Es, "casa", "noun");
        db.push_history("casa", Direction::EsEn, &k, 1).unwrap();
        db.conn
            .execute(
                "INSERT INTO history(query, direction, lang, word, pos, ts) \
                 VALUES ('x', 'klingon', 'es', 'x', 'noun', 2)",
                [],
            )
            .unwrap();
        let h = db.history(10).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].key, k);
    }

    #[test]
    fn favorites_add_remove_sort() {
        let db = UserDb::open_in_memory().unwrap();
        let avila = key(Lang::Es, "Ávila", "name");
        assert!(!db.is_favorite(&avila).unwrap());
        db.remove_favorite(&avila).unwrap(); // absent: fine
        db.add_favorite(&avila, 100).unwrap();
        db.add_favorite(&avila, 200).unwrap();
        assert!(db.is_favorite(&avila).unwrap());
        assert_eq!(db.favorites().unwrap()[0].added_ts, 100);
        // Same word, other pos or lang, are different favorites.
        assert!(!db.is_favorite(&key(Lang::Es, "Ávila", "noun")).unwrap());
        assert!(!db.is_favorite(&key(Lang::En, "Ávila", "name")).unwrap());

        for (lang, w, pos) in [
            (Lang::Es, "azul", "adj"),
            (Lang::Es, "avion", "noun"),
            (Lang::En, "azul", "noun"),
            (Lang::Es, "azul", "noun"),
            (Lang::Es, "Ávispa", "noun"),
            (Lang::Es, "Zorro", "noun"),
        ] {
            db.add_favorite(&key(lang, w, pos), 1).unwrap();
        }
        let order: Vec<_> = db
            .favorites()
            .unwrap()
            .into_iter()
            .map(|f| (f.key.word, f.key.lang, f.key.pos))
            .collect();
        let expect = |w: &str, l, p: &str| (w.to_owned(), l, p.to_owned());
        assert_eq!(
            order,
            [
                expect("Ávila", Lang::Es, "name"), // folds to "avila" < "avion"
                expect("avion", Lang::Es, "noun"),
                expect("Ávispa", Lang::Es, "noun"), // between avion and azul
                expect("azul", Lang::En, "noun"),
                expect("azul", Lang::Es, "adj"),
                expect("azul", Lang::Es, "noun"),
                expect("Zorro", Lang::Es, "noun"),
            ]
        );

        db.remove_favorite(&avila).unwrap();
        assert!(!db.is_favorite(&avila).unwrap());
        // Re-adding after removal takes the new ts.
        db.add_favorite(&avila, 300).unwrap();
        let f = db
            .favorites()
            .unwrap()
            .into_iter()
            .find(|f| f.key == avila)
            .unwrap();
        assert_eq!(f.added_ts, 300);
    }

    /// A `Dict` over an in-memory DB with `(id, lang, word, pos, etym_no)` entries.
    fn dict(rows: &[(i64, Lang, &str, &str, i64)]) -> Dict {
        let conn = Connection::open_in_memory().unwrap();
        crate::create_dict_schema(&conn).unwrap();
        crate::create_dict_indexes(&conn).unwrap();
        for (id, lang, word, pos, etym) in rows {
            conn.execute(
                "INSERT INTO entries(id, lang, word, word_fold, pos, etym_no, n_senses) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                (id, lang.as_str(), word, fold(word), pos, etym),
            )
            .unwrap();
        }
        Dict::from_connection(conn, Path::new(":memory:")).unwrap()
    }

    fn find_ids(d: &Dict, k: &WordKey) -> Vec<EntryId> {
        d.find_entries(k)
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect()
    }

    #[test]
    fn find_entries_matches_exactly_and_orders_by_etym() {
        let d = dict(&[
            (1, Lang::Es, "cuando", "conj", 0),
            (2, Lang::Es, "Ávila", "name", 0),
            (3, Lang::Es, "Avila", "name", 0),
            (4, Lang::Es, "banco", "noun", 2),
            (5, Lang::Es, "banco", "noun", 1),
            (6, Lang::Es, "banco", "verb", 0),
            (7, Lang::En, "banco", "noun", 0),
        ]);
        assert_eq!(
            find_ids(&d, &key(Lang::Es, "banco", "noun")),
            [EntryId(5), EntryId(4)]
        );
        assert_eq!(find_ids(&d, &key(Lang::Es, "banco", "verb")), [EntryId(6)]);
        assert_eq!(find_ids(&d, &key(Lang::En, "banco", "noun")), [EntryId(7)]);
        // Exact and case-sensitive: accents and case are not folded away.
        assert_eq!(find_ids(&d, &key(Lang::Es, "Ávila", "name")), [EntryId(2)]);
        assert_eq!(find_ids(&d, &key(Lang::Es, "Avila", "name")), [EntryId(3)]);
        assert!(find_ids(&d, &key(Lang::Es, "ávila", "name")).is_empty());
        assert!(find_ids(&d, &key(Lang::Es, "banco", "adj")).is_empty());
        let e = &d.find_entries(&key(Lang::Es, "banco", "noun")).unwrap()[0];
        assert_eq!(
            (e.lang, e.word.as_str(), e.pos.as_str()),
            (Lang::Es, "banco", "noun")
        );
        assert_eq!((e.etym_no, e.n_senses), (1, 1));
    }

    #[test]
    fn favorites_survive_a_rebuild() {
        let db = UserDb::open_in_memory().unwrap();
        let k_casa = key(Lang::Es, "casa", "noun");
        let k_gone = key(Lang::Es, "obsoleto", "adj");
        db.add_favorite(&k_casa, 1).unwrap();
        db.add_favorite(&k_gone, 2).unwrap();

        let first = dict(&[
            (1, Lang::Es, "casa", "noun", 0),
            (2, Lang::Es, "obsoleto", "adj", 0),
        ]);
        let second = dict(&[(40, Lang::Es, "casa", "noun", 0)]);
        assert_eq!(find_ids(&first, &k_casa), [EntryId(1)]);
        assert_eq!(find_ids(&first, &k_gone), [EntryId(2)]);
        assert_eq!(find_ids(&second, &k_casa), [EntryId(40)]);
        assert!(find_ids(&second, &k_gone).is_empty());
        // The key is still a favorite, even though the entry is gone.
        assert!(db.is_favorite(&k_gone).unwrap());
    }
}
