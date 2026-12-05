//! History and favorites (`user.db`, through `dict_core::user`) as the app uses them.
//!
//! `user.db` never stops the app from starting: if the file can't be opened (corrupt, from a
//! newer program version, unwritable dir), the app runs on an in-memory `user.db` and shows a
//! notice; if even that fails, it runs without history and favorites. Errors later on (a
//! failed write) also become the notice: they never interrupt a lookup.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use dict_core::{Dict, Direction, EntryId, Favorite, HISTORY_CAP, HistoryItem, UserDb, WordKey};

pub struct UserData {
    db: Option<UserDb>,
    /// Shown in the status line until dismissed.
    pub notice: Option<String>,
}

/// Unix seconds now.
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl UserData {
    /// Opens `user.db` at `path` (`None`: no home directory, so no path), falling back to an
    /// in-memory DB with a notice.
    pub fn open(path: Option<&Path>) -> Self {
        let why = match path {
            Some(p) => match UserDb::open(p) {
                Ok(db) => {
                    return Self {
                        db: Some(db),
                        notice: None,
                    };
                }
                Err(e) => format!("Could not open user.db: {e}"),
            },
            None => "No location for user.db (no home directory)".to_owned(),
        };
        Self::fallback(why)
    }

    /// An in-memory `user.db` (bench mode: nothing is written to the user's data dir).
    pub fn in_memory() -> Self {
        match UserDb::open_in_memory() {
            Ok(db) => Self {
                db: Some(db),
                notice: None,
            },
            Err(e) => Self {
                db: None,
                notice: Some(format!("History and favorites are off: {e}")),
            },
        }
    }

    fn fallback(why: String) -> Self {
        match UserDb::open_in_memory() {
            Ok(db) => Self {
                db: Some(db),
                notice: Some(format!(
                    "{why}. History and favorites are kept in memory for this session only."
                )),
            },
            Err(e) => Self {
                db: None,
                notice: Some(format!("{why}. History and favorites are off ({e}).")),
            },
        }
    }

    /// Whether history and favorites work at all.
    pub fn available(&self) -> bool {
        self.db.is_some()
    }

    /// Runs `f` on the DB; an error becomes the notice and gives `None`.
    fn with<T>(&mut self, f: impl FnOnce(&UserDb) -> Result<T, dict_core::Error>) -> Option<T> {
        let db = self.db.as_ref()?;
        match f(db) {
            Ok(v) => Some(v),
            Err(e) => {
                self.notice = Some(format!("user.db: {e}"));
                None
            }
        }
    }

    pub fn push_history(&mut self, query: &str, direction: Direction, key: &WordKey) {
        let ts = now_unix();
        self.with(|db| db.push_history(query, direction, key, ts));
    }

    pub fn history(&mut self) -> Vec<HistoryItem> {
        self.with(|db| db.history(HISTORY_CAP)).unwrap_or_default()
    }

    pub fn clear_history(&mut self) {
        self.with(UserDb::clear_history);
    }

    pub fn is_favorite(&mut self, key: &WordKey) -> bool {
        self.with(|db| db.is_favorite(key)).unwrap_or(false)
    }

    /// Adds or removes a favorite; returns the new state as stored.
    pub fn set_favorite(&mut self, key: &WordKey, on: bool) -> bool {
        let ts = now_unix();
        let ok = self
            .with(|db| {
                if on {
                    db.add_favorite(key, ts)
                } else {
                    db.remove_favorite(key)
                }
            })
            .is_some();
        if ok { on } else { self.is_favorite(key) }
    }

    pub fn favorites(&mut self) -> Vec<Favorite> {
        self.with(UserDb::favorites).unwrap_or_default()
    }
}

/// The entry a stored key opens now: the first of [`Dict::find_entries`] (lowest `etym_no`).
/// `Ok(None)` if the word is gone (a rebuilt `dict.db`); `Err` if the lookup failed (which
/// says nothing about the word: callers must not remember it as gone).
pub fn resolve(dict: &Dict, key: &WordKey) -> Result<Option<EntryId>, dict_core::Error> {
    resolve_etym(dict, key, None)
}

/// Like [`resolve`], but prefers the entry with etymology `etym_no` (the reselect after a DB
/// update keeps etymology 2 on screen); falls back to the first entry of the key.
pub fn resolve_etym(
    dict: &Dict,
    key: &WordKey,
    etym_no: Option<u32>,
) -> Result<Option<EntryId>, dict_core::Error> {
    let entries = dict.find_entries(key)?;
    let same = etym_no.and_then(|n| entries.iter().find(|e| e.etym_no == n));
    Ok(same.or(entries.first()).map(|e| e.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db::TempDir;

    fn key(word: &str) -> WordKey {
        WordKey {
            lang: dict_core::Lang::Es,
            word: word.into(),
            pos: "noun".into(),
        }
    }

    #[test]
    fn no_path_falls_back_with_a_notice() {
        let u = UserData::open(None);
        assert!(u.available());
        assert!(u.notice.as_deref().unwrap().contains("no home directory"));
    }

    #[test]
    fn a_corrupt_user_db_falls_back_to_memory() {
        let dir = TempDir::new("user-corrupt");
        let path = dir.0.join("user.db");
        let junk = b"this is not a SQLite database, just some bytes long enough to look odd";
        std::fs::write(&path, junk).unwrap();
        let mut u = UserData::open(Some(&path));
        assert!(u.available());
        let notice = u.notice.clone().expect("a notice");
        assert!(notice.contains("in memory"), "{notice}");
        // The in-memory DB works.
        u.set_favorite(&key("casa"), true);
        assert!(u.is_favorite(&key("casa")));
        u.push_history("cas", Direction::EsEn, &key("casa"));
        assert_eq!(u.history().len(), 1);
    }

    #[test]
    fn a_newer_user_db_is_refused_and_left_untouched() {
        let dir = TempDir::new("user-newer");
        let path = dir.0.join("user.db");
        {
            let db = UserDb::open(&path).unwrap();
            db.add_favorite(&key("casa"), 1).unwrap();
        }
        // Bump `PRAGMA user_version` (big-endian u32 at offset 60 of the SQLite header) far
        // beyond anything this program knows.
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[60..64].copy_from_slice(&9999u32.to_be_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let mut u = UserData::open(Some(&path));
        let notice = u.notice.clone().expect("a notice");
        assert!(notice.contains("newer version"), "{notice}");
        assert!(notice.contains("in memory"), "{notice}");
        // The app works on the in-memory DB, which does not have the file's favorite...
        assert!(u.available());
        assert!(!u.is_favorite(&key("casa")));
        u.set_favorite(&key("perro"), true);
        u.push_history("perro", Direction::EsEn, &key("perro"));
        drop(u);
        // ...and the file was not modified.
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn history_collapses_duplicates_and_is_capped() {
        let mut u = UserData::in_memory();
        assert!(u.notice.is_none());
        u.push_history("cas", Direction::EsEn, &key("casa"));
        u.push_history("cas", Direction::EsEn, &key("casa"));
        assert_eq!(u.history().len(), 1);
        // Not consecutive: kept.
        u.push_history("perro", Direction::EsEn, &key("perro"));
        u.push_history("cas", Direction::EsEn, &key("casa"));
        let h = u.history();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].key.word, "casa");
        assert_eq!(h[1].key.word, "perro");

        for i in 0..HISTORY_CAP + 5 {
            u.push_history(&format!("q{i}"), Direction::EsEn, &key(&format!("w{i}")));
        }
        let h = u.history();
        assert_eq!(h.len(), HISTORY_CAP);
        assert_eq!(h[0].query, format!("q{}", HISTORY_CAP + 4));

        u.clear_history();
        assert!(u.history().is_empty());
        assert!(u.notice.is_none());
    }

    /// Two etymologies of one (word, pos): `resolve` opens the first, `resolve_etym` the
    /// asked-for one, and falls back to the first for an etymology that is gone.
    #[test]
    fn resolve_prefers_the_matching_etymology() {
        use fixtures::kaikki::{entry, sense, to_line};
        let mut lines = fixtures::kaikki::fixture_lines(None);
        for (n, gloss) in [(1, "fox"), (2, "sly person")] {
            lines.push(to_line(
                &entry("es", "zorrete", "noun")
                    .etymology(n)
                    .sense(sense([gloss]))
                    .build(),
            ));
        }
        let (_d, dict) = crate::test_db::dict_from("user-resolve-etym", lines);
        let k = key("zorrete");
        let etym = |id: Option<EntryId>| dict.entry(id.unwrap()).unwrap().summary.etym_no;
        assert_eq!(etym(resolve(&dict, &k).unwrap()), 1);
        assert_eq!(etym(resolve_etym(&dict, &k, Some(2)).unwrap()), 2);
        assert_eq!(etym(resolve_etym(&dict, &k, Some(1)).unwrap()), 1);
        assert_eq!(etym(resolve_etym(&dict, &k, Some(7)).unwrap()), 1);
        assert_eq!(resolve_etym(&dict, &key("nope"), Some(2)).unwrap(), None);
    }

    #[test]
    fn favorites_toggle() {
        let mut u = UserData::in_memory();
        assert!(!u.is_favorite(&key("casa")));
        assert!(u.set_favorite(&key("casa"), true));
        assert!(u.set_favorite(&key("casa"), true));
        assert!(u.is_favorite(&key("casa")));
        assert_eq!(u.favorites().len(), 1);
        assert!(!u.set_favorite(&key("casa"), false));
        assert!(u.favorites().is_empty());
    }
}
