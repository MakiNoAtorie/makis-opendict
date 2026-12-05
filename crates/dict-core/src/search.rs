//! Lookup, autocomplete and full-text search (SPEC "Search semantics").
//!
//! # Ranking ([`Dict::lookup`])
//! Hits come in tiers, best first. An entry appears once, at its best tier.
//! 1. [`Tier::Exact`]: the headword equals the query, diacritics included. Case is ignored:
//!    both sides are NFC-normalized and lowercased, so `Año` finds `año` here but `ano` does
//!    not.
//! 2. [`Tier::Folded`]: `word_fold = fold(query)` (`ano` → `año`).
//! 3. [`Tier::Form`]: the query is an inflected form (`forms::lookup_by_fold`), the hit is
//!    its lemma; [`Hit::forms`] carries the form(s) and their merged tag sets.
//! 4. [`Tier::Prefix`]: the folded headword starts with the folded query; shorter first.
//! 5. [`Tier::FullText`]: a gloss contains every query term (FTS5). Only when tiers 1–4 are
//!    empty; also available as [`Dict::fulltext`].
//!
//! Within a tier: more senses first, then a stable tiebreak (folded word, word, pos,
//! etymology number, id). Two refinements:
//! - tier 3 puts lemmas reached through a form spelled exactly like the query (ignoring
//!   case) before those reached only through folding (`anos` → `ano` before `año`), the
//!   same rule that separates tiers 1 and 2;
//! - tier 5 orders by bm25 relevance first, sense count second (see [`Dict::fulltext`]).
//!
//! The direction picks the headword language ([`Direction::source_lang`]); EN→ES also fills
//! [`LookupResult::reverse`].

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use rusqlite::OptionalExtension as _;
use unicode_normalization::UnicodeNormalization;

use crate::tags::{describe_form_of, merge_tag_sets};
use crate::types::{Direction, EntryId, EntrySummary, Lang};
use crate::{Dict, Error, fold, forms, sql};

/// Most prefix hits (tier 4) in a [`LookupResult`].
pub const PREFIX_HITS: usize = 30;
/// Most full-text hits (tier 5) in a [`LookupResult`].
pub const FULLTEXT_HITS: usize = 50;
/// Most inflected-form → lemma hits (tier 3) in a [`LookupResult`], and most lemma
/// suggestions in [`Dict::complete`].
pub const FORM_HITS: usize = 50;
/// Most reverse-index hits in a [`LookupResult`].
pub const REVERSE_HITS: usize = 100;
/// Most terms used from a full-text query; the rest are ignored.
const MAX_FTS_TERMS: usize = 16;

/// The ranking tier of a [`Hit`]; lower is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tier {
    /// Headword equals the query, diacritics included (case ignored).
    Exact = 1,
    /// Folded headword equals the folded query.
    Folded = 2,
    /// The query is an inflected form of this entry.
    Form = 3,
    /// The folded headword starts with the folded query.
    Prefix = 4,
    /// A gloss of this entry matches the query (full-text).
    FullText = 5,
}

impl Tier {
    /// Short name: `exact`, `folded`, `form`, `prefix`, `fulltext`.
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Exact => "exact",
            Tier::Folded => "folded",
            Tier::Form => "form",
            Tier::Prefix => "prefix",
            Tier::FullText => "fulltext",
        }
    }
}

/// How an inflected form led to a lemma ([`Tier::Form`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormMatch {
    /// The form as stored, e.g. `fui` (may differ from the query in accents or case).
    pub form: String,
    /// Its tag sets for this lemma, near-duplicates merged ([`crate::merge_tag_sets`]).
    /// Several sets mean several readings (`cantamos`: present and preterite).
    pub tag_sets: Vec<Vec<String>>,
}

impl FormMatch {
    /// `"1st pers. sing. preterite indicative of"`; readings joined with `"; "`.
    pub fn label(&self) -> String {
        if self.tag_sets.is_empty() {
            return describe_form_of::<&str>(&[]);
        }
        self.tag_sets
            .iter()
            .map(|t| describe_form_of(t))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// One ranked headword hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub entry: EntrySummary,
    pub tier: Tier,
    /// [`Tier::Form`] only: the forms that led here (usually one).
    pub forms: Vec<FormMatch>,
    /// [`Tier::FullText`] only: the best-matching gloss.
    pub snippet: Option<String>,
}

/// A Spanish entry found through the reverse index of its English glosses (EN→ES).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReverseHit {
    pub entry: EntrySummary,
    /// The 1-based numbers of the senses whose gloss yields the query term.
    pub senses: Vec<u32>,
}

/// The result of [`Dict::lookup`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LookupResult {
    /// The query as given.
    pub query: String,
    pub direction: Direction,
    /// Headwords of the direction's source language, best first.
    pub hits: Vec<Hit>,
    /// EN→ES only: the secondary source, shown below the hits with less emphasis. Spanish
    /// entries whose glosses translate to the query (`dog` → `perro`), more senses first.
    /// Filled even when [`Self::hits`] is empty.
    pub reverse: Vec<ReverseHit>,
}

impl LookupResult {
    /// No hits and no reverse hits.
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty() && self.reverse.is_empty()
    }

    /// The best hit (the entry to show first).
    pub fn best(&self) -> Option<&Hit> {
        self.hits.first()
    }

    /// The entry to open first: the best hit, else the first reverse hit (EN→ES with no
    /// English headword). The GUI's first selectable row follows the same rule.
    pub fn first_entry(&self) -> Option<&EntrySummary> {
        self.hits
            .first()
            .map(|h| &h.entry)
            .or_else(|| self.reverse.first().map(|r| &r.entry))
    }
}

/// One autocomplete suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// A headword of the direction's source language.
    pub word: String,
    /// Set when suggested as the lemma of the typed text, which is an inflected form of it
    /// (`fui` suggests `ir` and `ser`): the form as stored.
    pub form: Option<String>,
}

/// An entry row plus its folded word (for the tiebreak).
struct Row {
    s: EntrySummary,
    fold: String,
}

impl Row {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
        Ok(Row {
            s: EntrySummary::from_row(r, 0)?,
            fold: r.get(6)?,
        })
    }

    /// Stable tiebreak after the tier-specific keys.
    fn tiebreak(&self) -> (&str, &str, &str, u32, EntryId) {
        (
            &self.fold,
            &self.s.word,
            &self.s.pos,
            self.s.etym_no,
            self.s.id,
        )
    }
}

/// NFC + lowercase: the tier-1 comparison key.
fn exact_key(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

/// Turns user input into a safe FTS5 query, or `None` if it has no searchable term.
///
/// The input is folded and split on every non-alphanumeric character; each term is wrapped
/// in double quotes (terms never contain one) and the terms are ANDed. Operators (`AND`,
/// `OR`, `NOT`, `NEAR`), `*`, `^`, `-`, `:`, parentheses and quotes in the input are
/// therefore literal text or separators, never syntax: no input can produce an FTS5 syntax
/// error. At most 16 terms are used.
pub fn fts_query(input: &str) -> Option<String> {
    let folded = fold(input);
    let terms: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .take(MAX_FTS_TERMS)
        .collect();
    if terms.is_empty() {
        return None;
    }
    let mut q = String::with_capacity(folded.len() + 3 * terms.len());
    for t in terms {
        if !q.is_empty() {
            q.push(' ');
        }
        q.push('"');
        q.push_str(t);
        q.push('"');
    }
    Some(q)
}

impl Dict {
    /// Ranked lookup of `query` in direction `dir` (see the module docs for the tiers).
    ///
    /// An empty or whitespace-only query gives an empty result, not an error. Tier 3 is
    /// capped at [`FORM_HITS`], tier 4 at [`PREFIX_HITS`], tier 5 at [`FULLTEXT_HITS`], the
    /// reverse hits at [`REVERSE_HITS`]. The reverse index is searched with
    /// [`crate::reverse_key`] of the query, the key the importer stores (`to sing` → `sing`).
    pub fn lookup(&self, query: &str, dir: Direction) -> Result<LookupResult, Error> {
        let mut res = LookupResult {
            query: query.to_owned(),
            direction: dir,
            ..LookupResult::default()
        };
        let q = query.trim();
        let qf = fold(q);
        if qf.trim().is_empty() {
            return Ok(res);
        }
        let lang = dir.source_lang();
        let q_key = exact_key(q);
        let mut seen: HashSet<EntryId> = HashSet::new();

        // Tiers 1 and 2: one indexed query, split by the exact comparison.
        let mut rows = self.fold_eq(lang, &qf)?;
        let n_fold_eq = rows.len();
        rows.sort_by(|a, b| {
            let ta = exact_key(&a.s.word) != q_key;
            let tb = exact_key(&b.s.word) != q_key;
            (ta, Reverse(a.s.n_senses), a.tiebreak()).cmp(&(
                tb,
                Reverse(b.s.n_senses),
                b.tiebreak(),
            ))
        });
        for r in rows {
            seen.insert(r.s.id);
            let tier = if exact_key(&r.s.word) == q_key {
                Tier::Exact
            } else {
                Tier::Folded
            };
            res.hits.push(Hit {
                entry: r.s,
                tier,
                forms: Vec::new(),
                snippet: None,
            });
        }

        // Tier 3: inflected form → lemma.
        let lemmas = self.form_lemmas(&q_key, &qf, lang, &seen)?;
        for l in lemmas {
            seen.insert(l.row.s.id);
            res.hits.push(Hit {
                entry: l.row.s,
                tier: Tier::Form,
                forms: l.forms,
                snippet: None,
            });
        }

        // Tier 4: prefix, shorter first.
        let prefix = self.prefix_rows(lang, &qf, PREFIX_HITS, n_fold_eq, &seen, false)?;
        for r in prefix.into_iter().take(PREFIX_HITS) {
            seen.insert(r.s.id);
            res.hits.push(Hit {
                entry: r.s,
                tier: Tier::Prefix,
                forms: Vec::new(),
                snippet: None,
            });
        }

        // Tier 5: full text, only when nothing else matched.
        if res.hits.is_empty() {
            res.hits = self.fulltext(q, dir, FULLTEXT_HITS)?;
        }

        if dir == Direction::EnEs {
            let key = crate::reverse_key(q);
            if !key.is_empty() {
                res.reverse = self.reverse_hits(&key)?;
            }
        }
        Ok(res)
    }

    /// Prefix autocomplete: up to `limit` distinct headwords of the direction's source
    /// language whose folded form starts with `fold(prefix)`.
    ///
    /// Order: headwords whose folded form equals the folded prefix (those spelled like the
    /// prefix, case aside, first; then more senses); then the lemmas of the
    /// prefix if it is itself an inflected form (`fui` → `ir`, `ser`; one indexed `forms`
    /// lookup, cheap); then the other prefix matches, shorter first, then more senses.
    /// Prefix matches of inflected forms are not suggested: the `forms` API has no prefix
    /// scan and that table is ~20× larger than `entries`.
    ///
    /// Uses a B-tree range scan on `entries(lang, word_fold)`, not FTS.
    pub fn complete(
        &self,
        prefix: &str,
        dir: Direction,
        limit: usize,
    ) -> Result<Vec<Completion>, Error> {
        let qf = fold(prefix.trim());
        if qf.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let lang = dir.source_lang();
        let q_key = exact_key(prefix.trim());
        let rows = self.prefix_rows(lang, &qf, limit, 0, &HashSet::new(), true)?;
        let mut out: Vec<Completion> = Vec::with_capacity(limit);
        let mut words: HashSet<String> = HashSet::new();
        let mut rows = rows.into_iter().peekable();
        let mut equal: Vec<Row> = Vec::new();
        while let Some(r) = rows.next_if(|r| r.fold == qf) {
            equal.push(r);
        }
        // Spelled like the query first (the tier 1 / tier 2 split); stable otherwise.
        equal.sort_by_key(|r| exact_key(&r.s.word) != q_key);
        for r in equal {
            if words.insert(r.s.word.clone()) {
                out.push(Completion {
                    word: r.s.word,
                    form: None,
                });
            }
        }
        let lemmas = self.form_lemmas(&q_key, &qf, lang, &HashSet::new())?;
        for l in lemmas {
            if words.insert(l.row.s.word.clone()) {
                out.push(Completion {
                    word: l.row.s.word,
                    form: l.forms.into_iter().next().map(|f| f.form),
                });
            }
        }
        for r in rows {
            if words.insert(r.s.word.clone()) {
                out.push(Completion {
                    word: r.s.word,
                    form: None,
                });
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    /// Full-text search in the glosses of the direction's source-language entries: every
    /// term of `query` must occur in one gloss (diacritics ignored). One hit per entry, at
    /// its best-matching sense ([`Hit::snippet`]), at most `limit` hits.
    ///
    /// Order: bm25 relevance of the best sense, then more senses, then the stable tiebreak.
    /// (Relevance first, because "more senses first" would put long entries that mention the
    /// term in passing above short glosses that are about it.)
    ///
    /// User input is sanitized with [`fts_query`]; it never causes an FTS syntax error.
    pub fn fulltext(&self, query: &str, dir: Direction, limit: usize) -> Result<Vec<Hit>, Error> {
        let Some(fq) = fts_query(query) else {
            return Ok(Vec::new());
        };
        if limit == 0 {
            return Ok(Vec::new());
        }
        let lang = dir.source_lang();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut st = self.connection().prepare_cached(sql::FULLTEXT)?;
        // One row per entry, already ranked (see `sql::FULLTEXT`).
        let rows = st.query_map((fq.as_str(), lang.as_str(), limit), |r| {
            Ok(Hit {
                entry: EntrySummary::from_row(r, 0)?,
                tier: Tier::FullText,
                forms: Vec::new(),
                snippet: Some(r.get(7)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Entries of `lang` with `word_fold = qf`.
    fn fold_eq(&self, lang: Lang, qf: &str) -> Result<Vec<Row>, Error> {
        let mut st = self.connection().prepare_cached(sql::FOLD_EQ)?;
        let rows = st.query_map((lang.as_str(), qf), Row::from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The lemmas (entries of `lang`, not in `skip`) that `qf` is an inflected form of,
    /// ranked: reached through a form spelled like the query first, then more senses, then
    /// the stable tiebreak. At most [`FORM_HITS`]. `q_key` is the [`exact_key`] of the raw
    /// query.
    ///
    /// One `forms` lookup and one `entries` lookup, whatever the number of lemmas (common
    /// forms such as `se` or `la` point at many).
    fn form_lemmas(
        &self,
        q_key: &str,
        qf: &str,
        lang: Lang,
        skip: &HashSet<EntryId>,
    ) -> Result<Vec<Lemma>, Error> {
        let form_rows = forms::lookup_by_fold(self.connection(), qf)?;
        // entry -> [(form, tag sets)].
        let mut by_entry: HashMap<i64, Vec<FormSets>> = HashMap::new();
        for fr in form_rows {
            if skip.contains(&EntryId(fr.entry_id)) {
                continue;
            }
            let forms = by_entry.entry(fr.entry_id).or_default();
            match forms.iter_mut().find(|f| f.0 == fr.form) {
                Some(f) => f.1.push(fr.tags),
                None => forms.push((fr.form, vec![fr.tags])),
            }
        }
        if by_entry.is_empty() {
            return Ok(Vec::new());
        }
        let ids = format!(
            "[{}]",
            by_entry
                .keys()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut st = self.connection().prepare_cached(sql::LEMMAS)?;
        let mut ranked: Vec<(bool, Row)> = Vec::with_capacity(by_entry.len());
        for row in st.query_map((ids.as_str(), lang.as_str()), Row::from_row)? {
            let row = row?;
            let exact = by_entry
                .get(&row.s.id.0)
                .is_some_and(|f| f.iter().any(|(form, _)| exact_key(form) == q_key));
            ranked.push((exact, row));
        }
        ranked.sort_by(|(ea, a), (eb, b)| {
            (!ea, Reverse(a.s.n_senses), a.tiebreak()).cmp(&(
                !eb,
                Reverse(b.s.n_senses),
                b.tiebreak(),
            ))
        });
        ranked.truncate(FORM_HITS);
        Ok(ranked
            .into_iter()
            .map(|(_, row)| {
                let forms = by_entry.remove(&row.s.id.0).unwrap_or_default();
                let mut matches: Vec<FormMatch> = forms
                    .into_iter()
                    .map(|(form, sets)| FormMatch {
                        form,
                        tag_sets: merge_tag_sets(sets),
                    })
                    .collect();
                // Forms spelled like the query first.
                matches.sort_by_key(|m| exact_key(&m.form) != q_key);
                Lemma {
                    row,
                    forms: matches,
                }
            })
            .collect())
    }

    /// The prefix matches of `qf` in `lang`, ranked: folded word equal to `qf` first, then
    /// shorter, then more senses, then the tiebreak. Entries in `skip` are left out. Returns
    /// at least `want` rows (distinct words if `distinct_words`) when the range has them;
    /// `skipped_hint` is how many range rows `skip` is expected to remove.
    ///
    /// Two index range scans: the first finds the length cutoff (the `want`-th shortest
    /// folded word) from the index alone; the second reads only rows up to that length.
    fn prefix_rows(
        &self,
        lang: Lang,
        qf: &str,
        want: usize,
        skipped_hint: usize,
        skip: &HashSet<EntryId>,
        distinct_words: bool,
    ) -> Result<Vec<Row>, Error> {
        let conn = self.connection();
        let mut offset = want + skipped_hint;
        loop {
            let cutoff: Option<i64> = conn
                .prepare_cached(sql::PREFIX_LEN)?
                .query_row(
                    (
                        lang.as_str(),
                        qf,
                        i64::try_from(offset.saturating_sub(1)).unwrap_or(i64::MAX),
                    ),
                    |r| r.get(0),
                )
                .optional()?;
            let mut st = conn.prepare_cached(sql::PREFIX_ROWS)?;
            let rows = st.query_map((lang.as_str(), qf, cutoff.unwrap_or(i64::MAX)), |r| {
                Row::from_row(r)
            })?;
            let mut out: Vec<(usize, Row)> = Vec::new();
            for r in rows {
                let r = r?;
                if !skip.contains(&r.s.id) {
                    out.push((r.fold.chars().count(), r));
                }
            }
            let enough = cutoff.is_none() || {
                let n = if distinct_words {
                    out.iter()
                        .map(|(_, r)| r.s.word.as_str())
                        .collect::<HashSet<_>>()
                        .len()
                } else {
                    out.len()
                };
                n >= want
            };
            if enough {
                out.sort_by(|(la, a), (lb, b)| {
                    (a.fold != qf, la, Reverse(a.s.n_senses), a.tiebreak()).cmp(&(
                        b.fold != qf,
                        lb,
                        Reverse(b.s.n_senses),
                        b.tiebreak(),
                    ))
                });
                return Ok(out.into_iter().map(|(_, r)| r).collect());
            }
            offset = offset.saturating_mul(2);
        }
    }

    /// EN→ES secondary source: Spanish entries whose gloss terms have the reverse key `key`.
    fn reverse_hits(&self, key: &str) -> Result<Vec<ReverseHit>, Error> {
        let mut st = self.connection().prepare_cached(sql::REVERSE)?;
        let rows = st.query_map([key], |r| {
            Ok((Row::from_row(r)?, r.get::<_, Option<u32>>(7)?))
        })?;
        let mut hits: Vec<(Row, Vec<u32>)> = Vec::new();
        let mut index: HashMap<EntryId, usize> = HashMap::new();
        for row in rows {
            let (row, ord) = row?;
            let i = *index.entry(row.s.id).or_insert_with(|| {
                hits.push((row, Vec::new()));
                hits.len() - 1
            });
            if let Some(o) = ord
                && !hits[i].1.contains(&(o + 1))
            {
                hits[i].1.push(o + 1);
            }
        }
        hits.sort_by(|a, b| {
            (Reverse(a.0.s.n_senses), a.0.tiebreak())
                .cmp(&(Reverse(b.0.s.n_senses), b.0.tiebreak()))
        });
        Ok(hits
            .into_iter()
            .take(REVERSE_HITS)
            .map(|(row, mut senses)| {
                senses.sort_unstable();
                ReverseHit {
                    entry: row.s,
                    senses,
                }
            })
            .collect())
    }
}

/// A form and its tag sets for one lemma.
type FormSets = (String, Vec<Vec<String>>);

/// A lemma reached through `forms`.
struct Lemma {
    row: Row,
    forms: Vec<FormMatch>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_query_quotes_terms() {
        assert_eq!(fts_query("dog").as_deref(), Some("\"dog\""));
        assert_eq!(
            fts_query("  Canción  popular ").as_deref(),
            Some("\"cancion\" \"popular\"")
        );
        assert_eq!(fts_query("left-wing").as_deref(), Some("\"left\" \"wing\""));
        assert_eq!(
            fts_query("a NEAR b").as_deref(),
            Some("\"a\" \"near\" \"b\"")
        );
        assert_eq!(
            fts_query("\"x\" OR y*").as_deref(),
            Some("\"x\" \"or\" \"y\"")
        );
        assert_eq!(fts_query(""), None);
        assert_eq!(fts_query("*\"-^:()"), None);
        assert_eq!(fts_query("¿?"), None);
    }

    #[test]
    fn fts_query_caps_terms() {
        let q = fts_query(&"w ".repeat(100)).unwrap();
        assert_eq!(q.matches('"').count(), 2 * MAX_FTS_TERMS);
    }

    #[test]
    fn fts_query_never_errors_in_sqlite() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::create_dict_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO senses(id, entry_id, ord, gloss) VALUES (1, 1, 0, 'near the dog house')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO gloss_fts(gloss_fts) VALUES('rebuild')", [])
            .unwrap();
        let nasty = [
            "\"",
            "\"\"",
            "*",
            "dog*",
            "-dog",
            "NEAR(dog house)",
            "dog AND",
            "OR",
            "NOT dog",
            "(dog",
            "dog)",
            "^dog",
            "gloss:dog",
            "{gloss}: dog",
            "d\"o\"g",
            "+",
            "dog + house",
            "near",
            "\u{0}",
            "ñ\u{301}",
            "😀 dog",
            "a'b",
            "x:y:z",
        ];
        for n in nasty {
            if let Some(q) = fts_query(n) {
                let mut st = conn
                    .prepare("SELECT count(*) FROM gloss_fts WHERE gloss_fts MATCH ?1")
                    .unwrap();
                let r: rusqlite::Result<i64> = st.query_row([&q], |r| r.get(0));
                assert!(r.is_ok(), "{n:?} -> {q:?}: {r:?}");
            }
        }
    }

    /// A `Dict` over an in-memory DB holding `entries` rows `(lang, word, n_senses)`.
    /// (No `forms` rows: those are written only by the importer.)
    pub(crate) fn mem_dict(rows: &[(&str, &str, u32)]) -> Dict {
        mem_dict_with(rows, true)
    }

    fn mem_dict_with(rows: &[(&str, &str, u32)], analyze: bool) -> Dict {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::create_dict_schema(&conn).unwrap();
        crate::create_dict_indexes(&conn).unwrap();
        for (i, (lang, word, n)) in rows.iter().enumerate() {
            conn.execute(
                "INSERT INTO entries(id, lang, word, word_fold, pos, n_senses) \
                 VALUES (?1, ?2, ?3, ?4, 'noun', ?5)",
                (i as i64 + 1, lang, word, fold(word), n),
            )
            .unwrap();
        }
        if analyze {
            conn.execute_batch("ANALYZE").unwrap();
        }
        Dict::from_connection(conn, std::path::Path::new(":memory:")).unwrap()
    }

    /// Words around the `can` range, including the largest code points UTF-8 can encode.
    const TRICKY: &[&str] = &[
        "c",
        "ca",
        "cam",
        "camz",
        "can",
        "cana",
        "canción",
        "can z",
        "can~",
        "can\u{7f}",
        "can\u{80}",
        "canÿ",
        "can\u{7ff}",
        "can\u{800}",
        "can\u{ffff}",
        "can\u{e000}",
        "can\u{10000}",
        "can\u{10ffff}",
        "can\u{10ffff}\u{10ffff}",
        "cao",
        "caо",
        "cb",
        "cañon",
        "CANTO",
        "d",
        "\u{10ffff}",
        "\u{10ffff}a",
        "\u{ffff}",
        "zz",
    ];

    #[test]
    fn prefix_range_bound_matches_starts_with() {
        let rows: Vec<(&str, &str, u32)> = TRICKY.iter().map(|w| ("es", *w, 1)).collect();
        let d = mem_dict(&rows);
        let prefixes = [
            "c",
            "ca",
            "can",
            "cana",
            "can\u{10ffff}",
            "\u{10ffff}",
            "\u{ffff}",
            "z",
            "x",
        ];
        for p in prefixes {
            let mut st = d.connection().prepare(sql::PREFIX_ROWS).unwrap();
            let mut got: Vec<String> = st
                .query_map(("es", p, i64::MAX), |r| r.get::<_, String>(6))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            got.sort();
            let mut want: Vec<String> = TRICKY
                .iter()
                .map(|w| fold(w))
                .filter(|f| f.starts_with(p))
                .collect();
            want.sort();
            assert_eq!(got, want, "prefix {p:?}");
        }
        // The other language is never in range.
        let mut st = d.connection().prepare(sql::PREFIX_ROWS).unwrap();
        assert_eq!(
            st.query_map(("en", "c", i64::MAX), |_| Ok(()))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn complete_orders_exact_then_shorter_then_senses() {
        let d = mem_dict(&[
            ("es", "cantar", 2),
            ("es", "canción", 2),
            ("es", "can", 1),
            ("es", "cana", 1),
            ("es", "caña", 3),
            ("es", "canto", 2),
            ("es", "canto", 1),
            ("es", "cantante", 9),
            ("en", "can", 5),
            ("en", "canny", 1),
        ]);
        let words = |p: &str, dir, n| -> Vec<String> {
            d.complete(p, dir, n)
                .unwrap()
                .into_iter()
                .map(|c| c.word)
                .collect()
        };
        assert_eq!(
            words("can", Direction::EsEn, 20),
            [
                "can", "caña", "cana", "canto", "cantar", "canción", "cantante"
            ]
        );
        assert_eq!(words("can", Direction::EsEn, 3), ["can", "caña", "cana"]);
        assert_eq!(words("CAÑA", Direction::EsEn, 20), ["caña", "cana"]);
        assert_eq!(words("can", Direction::EnEs, 20), ["can", "canny"]);
        assert!(words("  ", Direction::EsEn, 20).is_empty());
        assert!(words("can", Direction::EsEn, 0).is_empty());
        assert!(words("zzz", Direction::EsEn, 20).is_empty());
    }

    #[test]
    fn prefix_rows_is_exact_when_many_share_a_length() {
        // 40 two-letter words, then a 3-letter one with many senses: shorter wins anyway,
        // and within the cutoff length more senses come first.
        let mut rows: Vec<(String, u32)> = (0..40u32)
            .map(|i| (format!("a{}", char::from(b'a' + (i % 26) as u8)), i))
            .collect();
        rows.push(("abc".into(), 100));
        let r: Vec<(&str, &str, u32)> = rows.iter().map(|(w, n)| ("es", w.as_str(), *n)).collect();
        let d = mem_dict(&r);
        let got = d.complete("a", Direction::EsEn, 3).unwrap();
        let got: Vec<&str> = got.iter().map(|c| c.word.as_str()).collect();
        // Duplicated words (a{a..n} appear twice) collapse; senses decide: 39 → "an", 38 → "am".
        assert_eq!(got, ["an", "am", "al"]);
    }

    #[test]
    fn lookup_tiers_without_forms() {
        let d = mem_dict(&[
            ("es", "ano", 1),
            ("es", "año", 2),
            ("es", "anoche", 1),
            ("es", "anómalo", 3),
            ("es", "anon", 1),
        ]);
        let hits = |q: &str| -> Vec<(String, Tier)> {
            d.lookup(q, Direction::EsEn)
                .unwrap()
                .hits
                .into_iter()
                .map(|h| (h.entry.word, h.tier))
                .collect()
        };
        let s = |w: &str, t| (w.to_owned(), t);
        assert_eq!(
            hits("año"),
            [
                s("año", Tier::Exact),
                s("ano", Tier::Folded),
                s("anon", Tier::Prefix),
                s("anoche", Tier::Prefix),
                s("anómalo", Tier::Prefix),
            ]
        );
        assert_eq!(
            hits("ANO")[..2],
            [s("ano", Tier::Exact), s("año", Tier::Folded)]
        );
        assert!(hits("").is_empty());
        assert!(hits(" \t ").is_empty());
        assert!(hits("xyz").is_empty());
    }

    #[test]
    fn query_plans_use_indexes() {
        // No ANALYZE: with a handful of rows the planner would rightly prefer scans. The real
        // DB has ANALYZE stats; check it with `dict-cli plans`.
        let d = mem_dict_with(&[("es", "a", 1), ("en", "b", 1)], false);
        for (name, plan) in d.query_plans().unwrap() {
            for line in &plan {
                // A scan of a subquery (the fulltext window) reads rows already selected.
                let full_scan = line.starts_with("SCAN ")
                    && !line.contains("VIRTUAL TABLE")
                    && !line.starts_with("SCAN (subquery-");
                assert!(!full_scan, "{name}: {plan:?}");
            }
            assert!(
                plan.iter()
                    .any(|l| l.contains("INDEX") || l.contains("PRIMARY KEY")),
                "{name}: {plan:?}"
            );
            if name == "fulltext" {
                // FTS drives (after the subquery co-routine headers); the rest are
                // primary-key lookups.
                let fts = plan
                    .iter()
                    .position(|l| !l.starts_with("CO-ROUTINE"))
                    .unwrap();
                assert!(plan[fts].contains("VIRTUAL TABLE"), "{plan:?}");
                assert!(
                    plan[fts + 1..fts + 3]
                        .iter()
                        .all(|l| l.contains("PRIMARY KEY")),
                    "{plan:?}"
                );
            }
            if name == "lemmas" {
                assert!(
                    plan.iter()
                        .any(|l| l.starts_with("SEARCH e USING INTEGER PRIMARY KEY")),
                    "{plan:?}"
                );
            }
        }
    }

    #[test]
    fn sense_gloss_by_number() {
        let d = mem_dict_with(&[("es", "a", 2)], false);
        for (id, ord, gloss) in [(10, 5, "second"), (11, 2, "first")] {
            d.connection()
                .execute(
                    "INSERT INTO senses(id, entry_id, ord, gloss) VALUES (?1, 1, ?2, ?3)",
                    (id, ord, gloss),
                )
                .unwrap();
        }
        let g = |n| d.sense_gloss(EntryId(1), n).unwrap();
        assert_eq!(g(1).as_deref(), Some("first"));
        assert_eq!(g(2).as_deref(), Some("second"));
        assert_eq!(g(3), None);
        assert_eq!(g(0), None);
        assert_eq!(d.sense_gloss(EntryId(99), 1).unwrap(), None);
    }

    #[test]
    fn exact_key_ignores_case_not_accents() {
        assert_eq!(exact_key("Año"), exact_key("año"));
        assert_ne!(exact_key("ano"), exact_key("año"));
        assert_eq!(exact_key("an\u{303}o"), exact_key("año"));
    }

    /// Adds a `forms` row: `form` (with `tags`, space-separated) is a form of entry `entry`.
    fn add_form(d: &Dict, entry: i64, form: &str, tags: &str) {
        let c = d.connection();
        let ts: Option<i64> = c
            .query_row("SELECT id FROM tagsets WHERE tags = ?1", [tags], |r| {
                r.get(0)
            })
            .optional()
            .unwrap();
        let ts = match ts {
            Some(ts) => ts,
            None => {
                c.execute("INSERT INTO tagsets(tags) VALUES (?1)", [tags])
                    .unwrap();
                c.last_insert_rowid()
            }
        };
        let g: i64 = c
            .query_row("SELECT coalesce(max(id), 0) + 1 FROM taggroups", [], |r| {
                r.get(0)
            })
            .unwrap();
        c.execute("INSERT INTO taggroups(id, tagset) VALUES (?1, ?2)", (g, ts))
            .unwrap();
        let ord: i64 = c
            .query_row(
                "SELECT count(*) FROM forms WHERE entry_id = ?1",
                [entry],
                |r| r.get(0),
            )
            .unwrap();
        let ff = fold(form);
        let ff = (ff != form).then_some(ff);
        c.execute(
            "INSERT INTO forms(entry_id, ord, form, form_fold, taggroup) VALUES (?1, ?2, ?3, ?4, ?5)",
            (entry, ord, form, ff, g),
        )
        .unwrap();
    }

    #[test]
    fn form_lemmas_ranked_and_capped() {
        // 60 Spanish lemmas share the form `se` (n_senses 1..=60), plus an English one.
        let words: Vec<String> = (1..=60).map(|i| format!("verbo{i:02}")).collect();
        let mut rows: Vec<(&str, &str, u32)> = words
            .iter()
            .enumerate()
            .map(|(i, w)| ("es", w.as_str(), i as u32 + 1))
            .collect();
        rows.push(("en", "see", 99));
        rows.extend([("es", "ano", 1), ("es", "año", 5)]);
        let d = mem_dict(&rows);
        for id in 1..=61 {
            add_form(&d, id, "se", "");
        }
        add_form(&d, 62, "anos", "plural");
        add_form(&d, 63, "años", "plural");
        let res = d.lookup("se", Direction::EsEn).unwrap();
        let form_hits: Vec<&Hit> = res.hits.iter().filter(|h| h.tier == Tier::Form).collect();
        assert_eq!(form_hits.len(), FORM_HITS);
        // More senses first; the English lemma is left out.
        assert_eq!(form_hits[0].entry.word, "verbo60");
        assert_eq!(form_hits[FORM_HITS - 1].entry.word, "verbo11");
        assert!(form_hits.iter().all(|h| h.entry.lang == Lang::Es));
        assert_eq!(form_hits[0].forms[0].form, "se");
        assert_eq!(form_hits[0].forms[0].label(), "form of");
        // Completion suggests the same lemmas, capped too.
        let c = d.complete("se", Direction::EsEn, 100).unwrap();
        assert_eq!(c.iter().filter(|c| c.form.is_some()).count(), FORM_HITS);
        // Spelled like the query beats more senses: `anos` → `ano` before `año`.
        let res = d.lookup("anos", Direction::EsEn).unwrap();
        let w: Vec<&str> = res.hits.iter().map(|h| h.entry.word.as_str()).collect();
        assert_eq!(w, ["ano", "año"]);
        assert_eq!(res.hits[1].forms[0].form, "años");
        assert_eq!(res.hits[1].forms[0].tag_sets, [vec!["plural".to_owned()]]);
    }

    #[test]
    fn fulltext_returns_limit_distinct_entries() {
        // Entry 1 has many matching senses that all outrank the others' senses: grouping
        // after a sense LIMIT would leave only entry 1.
        let d = mem_dict(&[
            ("es", "perro", 20),
            ("es", "can", 1),
            ("es", "chucho", 3),
            ("es", "pichicho", 3),
            ("en", "dog", 1),
        ]);
        let c = d.connection();
        let mut id = 0;
        let mut sense = |entry: i64, gloss: &str| {
            id += 1;
            c.execute(
                "INSERT INTO senses(id, entry_id, ord, gloss) VALUES (?1, ?2, ?1, ?3)",
                (id, entry, gloss),
            )
            .unwrap();
        };
        for _ in 0..20 {
            sense(1, "dog");
        }
        for e in [2, 3, 4] {
            sense(e, "a dog of some kind");
            sense(e, "a dog of some kind");
        }
        sense(5, "dog");
        c.execute("INSERT INTO gloss_fts(gloss_fts) VALUES('rebuild')", [])
            .unwrap();
        let hits = d.fulltext("dog", Direction::EsEn, 3).unwrap();
        let w: Vec<&str> = hits.iter().map(|h| h.entry.word.as_str()).collect();
        // Equal rank: more senses first, then the folded word.
        assert_eq!(w, ["perro", "chucho", "pichicho"]);
        assert!(hits.iter().all(|h| h.tier == Tier::FullText));
        assert_eq!(hits[1].snippet.as_deref(), Some("a dog of some kind"));
        assert_eq!(d.fulltext("dog", Direction::EsEn, 10).unwrap().len(), 4);
        assert!(d.fulltext("dog", Direction::EsEn, 0).unwrap().is_empty());
    }

    #[test]
    fn reverse_hits_use_the_shared_key() {
        let d = mem_dict(&[("es", "cantar", 3), ("es", "sol", 1)]);
        let c = d.connection();
        for (entry, term) in [(1, "sing"), (2, "Sun")] {
            c.execute(
                "INSERT INTO translations(entry_id, target_lang, term, term_fold, source) \
                 VALUES (?1, 'en', ?2, ?3, 'gloss')",
                (entry, term, crate::reverse_key(term)),
            )
            .unwrap();
        }
        let rev = |q: &str| -> Vec<String> {
            d.lookup(q, Direction::EnEs)
                .unwrap()
                .reverse
                .into_iter()
                .map(|r| r.entry.word)
                .collect()
        };
        for q in ["sing", "to sing", "To Sing.", " to  sing "] {
            assert_eq!(rev(q), ["cantar"], "{q:?}");
        }
        assert_eq!(rev("the sun"), ["sol"]);
        assert!(rev("to").is_empty());
        // No English headword: the first entry is the first reverse hit.
        let r = d.lookup("to sing", Direction::EnEs).unwrap();
        assert!(r.best().is_none());
        assert_eq!(r.first_entry().map(|e| e.word.as_str()), Some("cantar"));
        assert!(
            d.lookup("zzz", Direction::EnEs)
                .unwrap()
                .first_entry()
                .is_none()
        );
    }
}
