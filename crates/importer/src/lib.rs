//! Raw dumps -> dict.db. A library, so the app can run the same import in-process for an
//! update (checkpoint 7); `main.rs` is a thin CLI over it. Implemented from checkpoint 1.

/// Placeholder until checkpoint 1: describes what this build of the importer would write.
pub fn describe() -> String {
    format!(
        "importer: not implemented yet (schema v{}, SQLite {})",
        dict_core::SCHEMA_VERSION,
        dict_core::sqlite_version()
    )
}
