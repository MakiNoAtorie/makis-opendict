//! Schema, migrations, text folding and the query API. No UI, no network.

/// Version of the `dict.db` schema. The app refuses a DB whose `meta.schema_version` differs.
pub const SCHEMA_VERSION: i64 = 1;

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
