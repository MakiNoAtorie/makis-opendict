//! The `dict.db` schema.
//!
//! The importer bulk-loads faster without indexes, so the DDL is split in two:
//! [`DICT_TABLES`] (tables, the FTS table and a view) and [`DICT_INDEXES`] (plain indexes).
//! [`DICT_SCHEMA`] is their concatenation.
//!
//! - [`create_dict_schema`] runs the tables only and inserts the `schema_version` meta row.
//! - [`create_dict_indexes`] runs the indexes; call it after bulk loading.
//!
//! A finished `dict.db` has both.
//!
//! # `forms`: inflected form → lemma entry
//! Logically a set of `(form, form_fold, entry_id, tags)` rows (2.4M on the real dump), stored
//! compactly and losslessly; [`crate::forms`] is the only reader, and the `forms_flat` view
//! shows the logical rows (for debugging and tests, not for the hot path):
//! - `tagsets`: each distinct tag set once (`''` for none). Ids are assigned in `tags` order,
//!   so ordering by id orders by the tag string.
//! - `taggroups`: each distinct *set* of tag sets once. One `(form, entry)` usually has several
//!   tag sets (`cantamos`: present and preterite), so it is stored as one `forms` row.
//! - `forms`: one row per `(entry_id, form)`, clustered on `(entry_id, ord)` (WITHOUT ROWID),
//!   so an entry's inflection table is one range scan and needs no index. `form_fold` is NULL
//!   when it equals `form` (most forms are already folded); `forms_fold` indexes
//!   `coalesce(form_fold, form)`, and lookups must use that exact expression.
//!
//! # `relations`: synonyms and related words of English entries
//! Clustered on `(entry_id, ord)` (WITHOUT ROWID): an entry's rows are one range scan in display
//! order (`ord`, SPEC "Synonyms view"), with no index. Group labels (synset definitions shared
//! by every member of a synset, Wiktionary sense labels) are stored once in `rel_labels` and
//! referenced by `label_id`. The importer assigns label ids in sorted `label` order.

use rusqlite::Connection;

use crate::Error;

/// Version of the `dict.db` schema. The app refuses a DB whose `meta.schema_version` differs.
pub const SCHEMA_VERSION: i64 = 3;

// The DDL lives in macros so `DICT_SCHEMA` can be a compile-time `concat!` of the two parts.
macro_rules! tables_ddl {
    () => {
        "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE entries(
  id INTEGER PRIMARY KEY, lang TEXT NOT NULL, word TEXT NOT NULL, word_fold TEXT NOT NULL,
  pos TEXT NOT NULL, etym_no INTEGER NOT NULL DEFAULT 0,   -- 0 = no etymology number
  ipa TEXT, n_senses INTEGER NOT NULL                      -- n_senses: ranking tiebreak
);
CREATE TABLE senses(id INTEGER PRIMARY KEY, entry_id INTEGER NOT NULL, ord INTEGER NOT NULL,
  gloss TEXT NOT NULL, tags TEXT);                         -- tags: space-separated
CREATE TABLE examples(sense_id INTEGER NOT NULL, ord INTEGER NOT NULL, text TEXT NOT NULL, translation TEXT);
CREATE TABLE translations(entry_id INTEGER NOT NULL,
  sense_id INTEGER,                                        -- NULL: not matched to a sense
  sense_label TEXT,                                        -- Wiktionary translation-table label
  target_lang TEXT NOT NULL, term TEXT NOT NULL, term_fold TEXT NOT NULL,
  tags TEXT,                                               -- space-separated
  source TEXT NOT NULL);                                   -- 'gloss' | 'wikt-translations'
CREATE TABLE tagsets(id INTEGER PRIMARY KEY,                -- ids follow `tags` order
  tags TEXT NOT NULL);                                     -- space-separated, sorted; '' = none
CREATE TABLE taggroups(id INTEGER NOT NULL, tagset INTEGER NOT NULL,
  PRIMARY KEY(id, tagset)) WITHOUT ROWID;                  -- a set of tag sets
CREATE TABLE forms(entry_id INTEGER NOT NULL, ord INTEGER NOT NULL,  -- ord: by form, per entry
  form TEXT NOT NULL,
  form_fold TEXT,                                          -- NULL when equal to `form`
  taggroup INTEGER NOT NULL,                               -- every tag set of (form, entry)
  PRIMARY KEY(entry_id, ord)) WITHOUT ROWID;
CREATE VIEW forms_flat AS                                  -- one row per (form, entry, tag set)
  SELECT f.form, coalesce(f.form_fold, f.form) AS form_fold, f.entry_id,
         nullif(t.tags, '') AS tags
  FROM forms f JOIN taggroups g ON g.id = f.taggroup JOIN tagsets t ON t.id = g.tagset;
CREATE TABLE rel_labels(id INTEGER PRIMARY KEY,          -- ids follow `label` order
  label TEXT NOT NULL UNIQUE);                             -- each relation group label once
CREATE TABLE relations(entry_id INTEGER NOT NULL,
  ord INTEGER NOT NULL,                                    -- display order within the entry
  sense_id INTEGER,                                        -- NULL: not attached to a sense
  kind TEXT NOT NULL,                                      -- dict_core::RelationKind
  label_id INTEGER,                                        -- rel_labels: wikt sense label; oewn, moby: synset definition
  term TEXT NOT NULL, source TEXT NOT NULL,                -- 'oewn' | 'wikt' | 'moby'
  flags INTEGER NOT NULL DEFAULT 0,                        -- dict_core::REL_FLAG_*
  PRIMARY KEY(entry_id, ord)) WITHOUT ROWID;
CREATE VIRTUAL TABLE gloss_fts USING fts5(gloss, content='senses', content_rowid='id',
  tokenize='unicode61 remove_diacritics 2');
"
    };
}

macro_rules! indexes_ddl {
    () => {
        "
CREATE INDEX entries_lang_fold ON entries(lang, word_fold);
CREATE INDEX senses_entry ON senses(entry_id, ord);
CREATE INDEX examples_sense ON examples(sense_id, ord);
CREATE INDEX translations_entry ON translations(entry_id);
CREATE INDEX translations_sense ON translations(sense_id);
CREATE INDEX translations_lang_fold ON translations(target_lang, term_fold);
CREATE INDEX forms_fold ON forms(coalesce(form_fold, form));
"
    };
}

/// Tables, the FTS5 table and the `forms_flat` view (no indexes).
pub const DICT_TABLES: &str = tables_ddl!();

/// Plain indexes. Created after bulk loading.
pub const DICT_INDEXES: &str = indexes_ddl!();

/// The full DDL: [`DICT_TABLES`] followed by [`DICT_INDEXES`].
pub const DICT_SCHEMA: &str = concat!(tables_ddl!(), indexes_ddl!());

/// Creates the tables (no indexes) and the `schema_version` meta row.
pub fn create_dict_schema(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(DICT_TABLES)?;
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)",
        (meta_keys::SCHEMA_VERSION, SCHEMA_VERSION.to_string()),
    )?;
    Ok(())
}

/// Creates the indexes. Call after bulk loading.
pub fn create_dict_indexes(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(DICT_INDEXES)?;
    Ok(())
}

/// Naming scheme for `meta` keys: `schema_version`, `source.<id>.<field>`, `stats.<name>`.
pub mod meta_keys {
    /// Key holding the schema version.
    pub const SCHEMA_VERSION: &str = "schema_version";

    /// Key for a per-source field, e.g. `source.kaikki-es.sha256`.
    pub fn source_key(source_id: &str, field: &str) -> String {
        format!("source.{source_id}.{field}")
    }

    /// Key for a statistic, e.g. `stats.entries`.
    pub fn stat_key(name: &str) -> String {
        format!("stats.{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    #[test]
    fn schema_applies_and_version_reads_back() {
        let conn = mem();
        create_dict_schema(&conn).unwrap();
        let v: String = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [meta_keys::SCHEMA_VERSION],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v.parse::<i64>().unwrap(), SCHEMA_VERSION);
        assert_eq!(v, "3");
    }

    #[test]
    fn tables_have_no_indexes_until_requested() {
        let conn = mem();
        create_dict_schema(&conn).unwrap();
        let count = |conn: &Connection| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(count(&conn), 0);
        create_dict_indexes(&conn).unwrap();
        assert_eq!(count(&conn), 7);
    }

    #[test]
    fn full_schema_constant_equals_parts() {
        assert_eq!(DICT_SCHEMA, format!("{DICT_TABLES}{DICT_INDEXES}"));
        let conn = mem();
        conn.execute_batch(DICT_SCHEMA).unwrap();
    }

    #[test]
    fn fts_rebuild_and_diacritic_insensitive_match() {
        let conn = mem();
        create_dict_schema(&conn).unwrap();
        create_dict_indexes(&conn).unwrap();
        conn.execute(
            "INSERT INTO entries(id, lang, word, word_fold, pos, n_senses) VALUES (1, 'es', 'canto', 'canto', 'noun', 2)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO senses(id, entry_id, ord, gloss) VALUES (1, 1, 0, 'una canción popular')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO senses(id, entry_id, ord, gloss) VALUES (2, 1, 1, 'borde de una piedra')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO gloss_fts(gloss_fts) VALUES('rebuild')", [])
            .unwrap();
        let hits = |q: &str| -> Vec<i64> {
            let mut stmt = conn
                .prepare("SELECT rowid FROM gloss_fts WHERE gloss_fts MATCH ?1 ORDER BY rowid")
                .unwrap();
            stmt.query_map([q], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(hits("cancion"), vec![1]);
        assert_eq!(hits("canción"), vec![1]);
        assert_eq!(hits("piedra"), vec![2]);
        assert!(hits("nada").is_empty());
    }

    /// Column names and NOT NULL flags of a table, in order.
    fn columns(conn: &Connection, table: &str) -> Vec<(String, bool)> {
        let mut st = conn
            .prepare(&format!(
                "SELECT name, \"notnull\" FROM pragma_table_info('{table}')"
            ))
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn translations_and_relations_columns() {
        let conn = mem();
        create_dict_schema(&conn).unwrap();
        let c = |n: &str, nn: bool| (n.to_owned(), nn);
        assert_eq!(
            columns(&conn, "translations"),
            [
                c("entry_id", true),
                c("sense_id", false),
                c("sense_label", false),
                c("target_lang", true),
                c("term", true),
                c("term_fold", true),
                c("tags", false),
                c("source", true),
            ]
        );
        assert_eq!(
            columns(&conn, "relations"),
            [
                c("entry_id", true),
                c("ord", true),
                c("sense_id", false),
                c("kind", true),
                c("label_id", false),
                c("term", true),
                c("source", true),
                c("flags", true),
            ]
        );
        assert_eq!(
            columns(&conn, "rel_labels"),
            [c("id", false), c("label", true)]
        );
        // Clustered on its primary key: no rowid, no index needed.
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'relations'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            sql.contains("PRIMARY KEY(entry_id, ord)) WITHOUT ROWID"),
            "{sql}"
        );
        create_dict_indexes(&conn).unwrap();
        let idx: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'translations' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            idx,
            [
                "translations_entry",
                "translations_lang_fold",
                "translations_sense"
            ]
        );
    }

    #[test]
    fn meta_key_naming() {
        assert_eq!(meta_keys::SCHEMA_VERSION, "schema_version");
        assert_eq!(
            meta_keys::source_key("kaikki-es", "sha256"),
            "source.kaikki-es.sha256"
        );
        assert_eq!(meta_keys::stat_key("entries"), "stats.entries");
    }
}
