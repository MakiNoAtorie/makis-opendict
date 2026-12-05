//! The SQL of the query API, in one place so the query plans can be checked
//! ([`crate::Dict::query_plans`]). `forms` is read only through [`crate::forms`].

/// Entry columns read by `Row::from_row` in `search`: the [`crate::EntrySummary`] columns
/// plus `word_fold`.
macro_rules! entry_cols {
    () => {
        "e.id, e.lang, e.word, e.pos, e.etym_no, e.n_senses, e.word_fold"
    };
}

/// Tiers 1–2: every entry whose folded headword equals the folded query.
pub(crate) const FOLD_EQ: &str = concat!(
    "SELECT ",
    entry_cols!(),
    " FROM entries e WHERE e.lang = ?1 AND e.word_fold = ?2"
);

/// One entry by id (lemmas reached through `forms`).
pub(crate) const BY_ID: &str = concat!("SELECT ", entry_cols!(), " FROM entries e WHERE e.id = ?1");

/// Prefix range, step 1: the length of the `?3`-th shortest folded headword in the range
/// (0-based offset). Answered from the `entries(lang, word_fold)` index alone.
///
/// The upper bound `?2 || x'FFFF'`: `||` yields TEXT, and BINARY collation compares bytes
/// with `memcmp`. Bytes 0xFF never occur in UTF-8, so every string that starts with `?2`
/// sorts below the bound, and every string `>= ?2` that does not start with it sorts above.
pub(crate) const PREFIX_LEN: &str = "SELECT length(word_fold) FROM entries \
     WHERE lang = ?1 AND word_fold >= ?2 AND word_fold < ?2 || x'FFFF' \
     ORDER BY 1 LIMIT 1 OFFSET ?3";

/// Prefix range, step 2: the entries in the range whose folded headword is at most `?3`
/// characters long. The length test runs on the index before the table row is read.
pub(crate) const PREFIX_ROWS: &str = concat!(
    "SELECT ",
    entry_cols!(),
    " FROM entries e WHERE e.lang = ?1 AND e.word_fold >= ?2 AND e.word_fold < ?2 || x'FFFF' \
     AND length(e.word_fold) <= ?3"
);

/// Tier 5 / [`crate::Dict::fulltext`]: matching senses of entries in language `?2`, best
/// bm25 rank first, at most `?3` senses.
///
/// `CROSS JOIN` fixes the join order (FTS first, then primary-key lookups): with the
/// `ANALYZE` stats of a real DB the planner otherwise walks every entry of the language.
pub(crate) const FULLTEXT: &str = concat!(
    "SELECT ",
    entry_cols!(),
    ", s.gloss, gloss_fts.rank FROM gloss_fts \
     CROSS JOIN senses s ON s.id = gloss_fts.rowid \
     CROSS JOIN entries e ON e.id = s.entry_id \
     WHERE gloss_fts MATCH ?1 AND e.lang = ?2 \
     ORDER BY gloss_fts.rank LIMIT ?3"
);

/// EN→ES secondary source: Spanish entries whose gloss-derived English terms equal `?1`
/// (folded), with the sense order of each match.
pub(crate) const REVERSE: &str = concat!(
    "SELECT ",
    entry_cols!(),
    ", s.ord FROM translations t \
     JOIN entries e ON e.id = t.entry_id \
     LEFT JOIN senses s ON s.id = t.sense_id \
     WHERE t.target_lang = 'en' AND t.term_fold = ?1 AND t.source = 'gloss' AND e.lang = 'es'"
);

/// Entry view: the entry row.
pub(crate) const ENTRY: &str = "SELECT id, lang, word, pos, etym_no, n_senses, ipa \
     FROM entries WHERE id = ?1";

/// Entry view: senses in order.
pub(crate) const SENSES: &str =
    "SELECT id, ord, gloss, tags FROM senses WHERE entry_id = ?1 ORDER BY ord";

/// Results list snippet: the gloss of the `?2`-th sense (0-based) of entry `?1`.
pub(crate) const SENSE_GLOSS: &str =
    "SELECT gloss FROM senses WHERE entry_id = ?1 ORDER BY ord LIMIT 1 OFFSET ?2";

/// Entry view: every example of the entry, by sense then example order.
pub(crate) const EXAMPLES: &str = "SELECT x.sense_id, x.text, x.translation \
     FROM senses s JOIN examples x ON x.sense_id = s.id \
     WHERE s.entry_id = ?1 ORDER BY s.ord, x.ord";

/// Entry view: every translation row of the entry, in import order.
pub(crate) const TRANSLATIONS: &str = "SELECT sense_id, sense_label, target_lang, term, tags, \
     source FROM translations WHERE entry_id = ?1 ORDER BY rowid";

/// Entry view: every relation row of the entry, in import order.
pub(crate) const RELATIONS: &str = "SELECT sense_id, kind, sense_label, term, source \
     FROM relations WHERE entry_id = ?1 ORDER BY rowid";

/// [`crate::Dict::find_entries`]: the entries of a `(lang, word, pos)` key (`?1`, folded
/// word `?2`, word `?3`, pos `?4`); the folded word drives the `entries(lang, word_fold)` index.
pub(crate) const FIND_ENTRIES: &str = "SELECT e.id, e.lang, e.word, e.pos, e.etym_no, e.n_senses \
     FROM entries e WHERE e.lang = ?1 AND e.word_fold = ?2 AND e.word = ?3 AND e.pos = ?4 \
     ORDER BY e.etym_no, e.id";

/// Every statement above, by name.
pub(crate) const ALL: &[(&str, &str)] = &[
    ("fold_eq", FOLD_EQ),
    ("by_id", BY_ID),
    ("prefix_len", PREFIX_LEN),
    ("prefix_rows", PREFIX_ROWS),
    ("fulltext", FULLTEXT),
    ("reverse", REVERSE),
    ("entry", ENTRY),
    ("senses", SENSES),
    ("sense_gloss", SENSE_GLOSS),
    ("examples", EXAMPLES),
    ("translations", TRANSLATIONS),
    ("relations", RELATIONS),
    ("find_entries", FIND_ENTRIES),
];
