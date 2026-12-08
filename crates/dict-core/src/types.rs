//! Small shared types: [`Lang`], [`Direction`], [`EntryId`], [`EntrySummary`].

use std::fmt;
use std::str::FromStr;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};

/// An entry's language (`entries.lang`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lang {
    /// Spanish (`es`).
    Es,
    /// English (`en`).
    En,
}

impl Lang {
    /// The code stored in the DB: `es` or `en`.
    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Es => "es",
            Lang::En => "en",
        }
    }
}

impl fmt::Display for Lang {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Lang {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "es" => Ok(Lang::Es),
            "en" => Ok(Lang::En),
            _ => Err(format!("unknown language {s:?} (expected es or en)")),
        }
    }
}

impl FromSql for Lang {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value
            .as_str()?
            .parse()
            .map_err(|e: String| FromSqlError::Other(e.into()))
    }
}

/// The search direction (the toggle in the UI). It decides the language of the headwords
/// searched; words spelled the same in both languages (`once`, `red`) follow it, there is no
/// language detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Direction {
    /// Spanish headwords, English glosses.
    EsEn,
    /// English headwords with Spanish translations, plus the reverse index of Spanish glosses.
    EnEs,
    /// English headwords; the entry view emphasizes synonyms and antonyms. The default:
    /// the app is mainly a thesaurus for writing.
    #[default]
    Synonyms,
}

impl Direction {
    /// All directions, in toggle order.
    pub const ALL: [Direction; 3] = [Direction::Synonyms, Direction::EsEn, Direction::EnEs];

    /// The language of the headwords searched: `es` for ES→EN, `en` otherwise.
    pub fn source_lang(self) -> Lang {
        match self {
            Direction::EsEn => Lang::Es,
            Direction::EnEs | Direction::Synonyms => Lang::En,
        }
    }

    /// Stable short name: `es-en`, `en-es`, `syn` (CLI flag values, persisted settings).
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::EsEn => "es-en",
            Direction::EnEs => "en-es",
            Direction::Synonyms => "syn",
        }
    }

    /// Human label: `ES→EN`, `EN→ES`, `Synonyms`.
    pub fn label(self) -> &'static str {
        match self {
            Direction::EsEn => "ES→EN",
            Direction::EnEs => "EN→ES",
            Direction::Synonyms => "Synonyms",
        }
    }
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Direction {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "es-en" => Ok(Direction::EsEn),
            "en-es" => Ok(Direction::EnEs),
            "syn" | "synonyms" => Ok(Direction::Synonyms),
            _ => Err(format!(
                "unknown direction {s:?} (expected es-en, en-es or syn)"
            )),
        }
    }
}

/// An `entries.id`. Valid only for the DB it came from: ids change on every rebuild, so
/// anything persisted (favorites, history) uses `(lang, word, pos)` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(pub i64);

impl fmt::Display for EntryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The headword columns of an entry: enough to list it in a results view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntrySummary {
    pub id: EntryId,
    pub lang: Lang,
    /// The headword as written, e.g. `año`.
    pub word: String,
    /// Part of speech (kaikki's `pos`, e.g. `noun`, `verb`).
    pub pos: String,
    /// Etymology number; 0 when the word has a single etymology.
    pub etym_no: u32,
    /// Number of senses (the ranking tiebreak; there is no frequency data).
    pub n_senses: u32,
}

impl EntrySummary {
    /// Reads `id, lang, word, pos, etym_no, n_senses` starting at column `at`.
    pub(crate) fn from_row(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Self> {
        Ok(EntrySummary {
            id: EntryId(r.get(at)?),
            lang: r.get(at + 1)?,
            word: r.get(at + 2)?,
            pos: r.get(at + 3)?,
            etym_no: r.get(at + 4)?,
            n_senses: r.get(at + 5)?,
        })
    }

    /// `word (pos)` or `word (pos, etym. 2)`.
    pub fn heading(&self) -> String {
        if self.etym_no != 0 {
            format!("{} ({}, etym. {})", self.word, self.pos, self.etym_no)
        } else {
            format!("{} ({})", self.word, self.pos)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_round_trip_and_lang() {
        for d in Direction::ALL {
            assert_eq!(d.as_str().parse::<Direction>().unwrap(), d);
        }
        assert_eq!(Direction::EsEn.source_lang(), Lang::Es);
        assert_eq!(Direction::EnEs.source_lang(), Lang::En);
        assert_eq!(Direction::Synonyms.source_lang(), Lang::En);
        assert!("xx".parse::<Direction>().is_err());
        assert_eq!("en".parse::<Lang>().unwrap(), Lang::En);
    }
}
