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

/// Tier 3: the entries of language `?2` among the ids in `?1`, a JSON array of distinct ids
/// (the lemmas reached through `forms`, fetched in one statement). `CROSS JOIN` makes every
/// id a primary-key lookup; the planner would otherwise scan the language's index range.
pub(crate) const LEMMAS: &str = concat!(
    "SELECT ",
    entry_cols!(),
    " FROM json_each(?1) j CROSS JOIN entries e ON e.id = j.value WHERE e.lang = ?2"
);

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

/// Tier 5 / [`crate::Dict::fulltext`]: entries of language `?2` with a sense matching `?1`,
/// one row per entry at its best sense (lowest bm25 rank, then lowest sense id), ordered by
/// that rank, then more senses, then the stable tiebreak; at most `?3` rows.
///
/// Grouping in SQL means `?3` distinct entries come back whenever that many match.
/// `CROSS JOIN` fixes the join order (FTS first, then primary-key lookups): with the
/// `ANALYZE` stats of a real DB the planner otherwise walks every entry of the language.
pub(crate) const FULLTEXT: &str = concat!(
    "SELECT id, lang, word, pos, etym_no, n_senses, word_fold, gloss, r FROM (SELECT ",
    entry_cols!(),
    ", s.gloss, gloss_fts.rank AS r, row_number() OVER \
       (PARTITION BY e.id ORDER BY gloss_fts.rank, s.id) AS rn \
     FROM gloss_fts \
     CROSS JOIN senses s ON s.id = gloss_fts.rowid \
     CROSS JOIN entries e ON e.id = s.entry_id \
     WHERE gloss_fts MATCH ?1 AND e.lang = ?2) \
     WHERE rn = 1 \
     ORDER BY r, n_senses DESC, word_fold, word, pos, etym_no, id LIMIT ?3"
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

/// Entry view: every relation row of the entry, in display order (`ord`), with its group
/// label from `rel_labels`.
pub(crate) const RELATIONS: &str = "SELECT r.sense_id, r.kind, l.label, r.term, r.source, r.flags \
     FROM relations r LEFT JOIN rel_labels l ON l.id = r.label_id \
     WHERE r.entry_id = ?1 ORDER BY r.ord";

/// [`crate::Dict::find_entries`]: the entries of a `(lang, word, pos)` key (`?1`, folded
/// word `?2`, word `?3`, pos `?4`); the folded word drives the `entries(lang, word_fold)` index.
pub(crate) const FIND_ENTRIES: &str = "SELECT e.id, e.lang, e.word, e.pos, e.etym_no, e.n_senses \
     FROM entries e WHERE e.lang = ?1 AND e.word_fold = ?2 AND e.word = ?3 AND e.pos = ?4 \
     ORDER BY e.etym_no, e.id";

/// Every statement above, by name.
pub(crate) const ALL: &[(&str, &str)] = &[
    ("fold_eq", FOLD_EQ),
    ("lemmas", LEMMAS),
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
