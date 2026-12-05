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
    /// An empty or whitespace-only query gives an empty result, not an error. Tier 4 is
    /// capped at [`PREFIX_HITS`], tier 5 at [`FULLTEXT_HITS`], the reverse hits at
    /// [`REVERSE_HITS`].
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
        let mut lemmas = self.form_lemmas(&q_key, &qf, lang, &seen)?;
        lemmas.sort_by(|a, b| {
            (!a.exact, Reverse(a.row.s.n_senses), a.row.tiebreak()).cmp(&(
                !b.exact,
                Reverse(b.row.s.n_senses),
                b.row.tiebreak(),
            ))
        });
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
            res.reverse = self.reverse_hits(&qf)?;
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
        let mut lemmas = self.form_lemmas(&q_key, &qf, lang, &HashSet::new())?;
        lemmas.sort_by(|a, b| {
            (!a.exact, Reverse(a.row.s.n_senses), a.row.tiebreak()).cmp(&(
                !b.exact,
                Reverse(b.row.s.n_senses),
                b.row.tiebreak(),
            ))
        });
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
        // Fetch extra senses so that `limit` distinct entries survive the grouping.
        let sense_limit = i64::try_from(limit.saturating_mul(4)).unwrap_or(i64::MAX);
        let mut st = self.connection().prepare_cached(sql::FULLTEXT)?;
        let mut best: Vec<(Row, String, f64)> = Vec::new();
        let mut index: HashMap<EntryId, usize> = HashMap::new();
        let rows = st.query_map((fq.as_str(), lang.as_str(), sense_limit), |r| {
            Ok((
                Row::from_row(r)?,
                r.get::<_, String>(7)?,
                r.get::<_, f64>(8)?,
            ))
        })?;
        for row in rows {
            let (row, gloss, rank) = row?;
            // Rows come best rank first: the first sense seen per entry is its best.
            if index.contains_key(&row.s.id) {
                continue;
            }
            index.insert(row.s.id, best.len());
            best.push((row, gloss, rank));
        }
        best.sort_by(|a, b| {
            a.2.total_cmp(&b.2)
                .then_with(|| Reverse(a.0.s.n_senses).cmp(&Reverse(b.0.s.n_senses)))
                .then_with(|| a.0.tiebreak().cmp(&b.0.tiebreak()))
        });
        Ok(best
            .into_iter()
            .take(limit)
            .map(|(row, gloss, _)| Hit {
                entry: row.s,
                tier: Tier::FullText,
                forms: Vec::new(),
                snippet: Some(gloss),
            })
            .collect())
    }

    /// Entries of `lang` with `word_fold = qf`.
    fn fold_eq(&self, lang: Lang, qf: &str) -> Result<Vec<Row>, Error> {
        let mut st = self.connection().prepare_cached(sql::FOLD_EQ)?;
        let rows = st.query_map((lang.as_str(), qf), Row::from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The lemmas (entries of `lang`, not in `skip`) that `qf` is an inflected form of.
    /// `q_key` is the [`exact_key`] of the raw query.
    fn form_lemmas(
        &self,
        q_key: &str,
        qf: &str,
        lang: Lang,
        skip: &HashSet<EntryId>,
    ) -> Result<Vec<Lemma>, Error> {
        let form_rows = forms::lookup_by_fold(self.connection(), qf)?;
        if form_rows.is_empty() {
            return Ok(Vec::new());
        }
        // entry -> [(form, tag sets)], in first-seen order.
        let mut by_entry: Vec<(i64, Vec<FormSets>)> = Vec::new();
        for fr in form_rows {
            if skip.contains(&EntryId(fr.entry_id)) {
                continue;
            }
            let pos = match by_entry.iter().position(|e| e.0 == fr.entry_id) {
                Some(p) => p,
                None => {
                    by_entry.push((fr.entry_id, Vec::new()));
                    by_entry.len() - 1
                }
            };
            let forms = &mut by_entry[pos].1;
            match forms.iter_mut().find(|f| f.0 == fr.form) {
                Some(f) => f.1.push(fr.tags),
                None => forms.push((fr.form, vec![fr.tags])),
            }
        }
        let mut st = self.connection().prepare_cached(sql::BY_ID)?;
        let mut out = Vec::with_capacity(by_entry.len());
        for (id, forms) in by_entry {
            let Some(row) = st.query_row([id], Row::from_row).optional()? else {
                continue;
            };
            if row.s.lang != lang {
                continue;
            }
            let mut matches: Vec<FormMatch> = forms
                .into_iter()
                .map(|(form, sets)| FormMatch {
                    form,
                    tag_sets: merge_tag_sets(sets),
                })
                .collect();
            // Forms spelled like the query first.
            matches.sort_by_key(|m| exact_key(&m.form) != q_key);
            let exact = matches.first().is_some_and(|m| exact_key(&m.form) == q_key);
            out.push(Lemma {
                row,
                forms: matches,
                exact,
            });
        }
        Ok(out)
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

    /// EN→ES secondary source: Spanish entries whose gloss terms fold to `qf`.
    fn reverse_hits(&self, qf: &str) -> Result<Vec<ReverseHit>, Error> {
        let mut st = self.connection().prepare_cached(sql::REVERSE)?;
        let rows = st.query_map([qf], |r| {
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
    /// Some form is spelled like the query (ignoring case).
    exact: bool,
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
                let full_scan = line.starts_with("SCAN ") && !line.contains("VIRTUAL TABLE");
                assert!(!full_scan, "{name}: {plan:?}");
            }
            assert!(
                plan.iter()
                    .any(|l| l.contains("INDEX") || l.contains("PRIMARY KEY")),
                "{name}: {plan:?}"
            );
            if name == "fulltext" {
                // FTS drives; the rest are primary-key lookups.
                assert!(plan[0].contains("VIRTUAL TABLE"), "{plan:?}");
                assert!(
                    plan[1..3].iter().all(|l| l.contains("PRIMARY KEY")),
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
}
