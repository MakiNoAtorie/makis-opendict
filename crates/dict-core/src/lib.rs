//! Schema, migrations, text folding and the query API. No UI, no network.

pub mod error;
pub mod fold;
pub mod schema;

pub use error::Error;
pub use fold::fold;
pub use schema::{
    DICT_INDEXES, DICT_SCHEMA, DICT_TABLES, SCHEMA_VERSION, create_dict_indexes,
    create_dict_schema, meta_keys,
};

/// Version string of the bundled SQLite library.
pub fn sqlite_version() -> &'static str {
    rusqlite::version()
}

#[cfg(test)]
mod tests {
    #[test]
    fn bundled_sqlite_has_fts5() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE t USING fts5(x, tokenize='unicode61 remove_diacritics 2');",
        )
        .unwrap();
    }
}
