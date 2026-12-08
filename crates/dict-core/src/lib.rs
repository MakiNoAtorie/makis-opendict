//! Schema, migrations, text folding and the query API. No UI, no network.
//!
//! # Query API
//! - [`locate_db`] finds `dict.db` (flag, `OPENDICT_DB`, data dir, bundled in the .app,
//!   next to the executable).
//! - [`Dict::open`] opens it read-only (`immutable=1`) and checks the schema version;
//!   [`Dict::meta`] has the provenance for the About screen.
//! - [`Dict::complete`]: prefix autocomplete. [`Dict::lookup`]: ranked lookup in tiers
//!   (exact, folded, inflected form, prefix, full text). [`Dict::fulltext`]: gloss search.
//! - [`Dict::entry`]: the full entry for the entry view; [`Entry::to_plain_text`] copies it.
//!   Relations come as meaning groups of tiers ([`RelationGroup`]); [`RelationView`] picks
//!   what a direction shows; [`RelationGroup::tier_heading`] names a tier ("Close in meaning").
//! - [`UserDb`]: history and favorites in `user.db`, keyed by [`WordKey`].
//! - [`describe_tags`] renders grammatical tags as a short English label.

mod dict;
mod entry;
pub mod error;
pub mod fold;
pub mod forms;
mod locate;
pub mod schema;
mod search;
mod sql;
mod tags;
mod types;
pub mod user;

pub use dict::{Dict, Meta, SourceInfo};
pub use entry::{
    CLOSE_IN_MEANING, Entry, Example, GroupAnchor, Inflection, MOBY_UNATTACHED_TITLE,
    OFFENSIVE_TAG, REL_FLAG_OFFENSIVE, RelatedTerm, RelationGroup, RelationKind, RelationSource,
    RelationTier, RelationView, Sense, Translation, TranslationGroup,
};
pub use error::Error;
pub use fold::{fold, reverse_key, reverse_term};
pub use locate::{
    APP_DIR_NAME, Candidate, CandidateSource, DB_ENV_VAR, DB_FILE_NAME, DbLocation, data_dir,
    locate_db, project_dirs,
};
pub use schema::{
    DICT_INDEXES, DICT_SCHEMA, DICT_TABLES, SCHEMA_VERSION, create_dict_indexes,
    create_dict_schema, meta_keys,
};
pub use search::{
    Completion, FORM_HITS, FULLTEXT_HITS, FormMatch, Hit, LookupResult, PREFIX_HITS, REVERSE_HITS,
    ReverseHit, Tier, fts_query,
};
pub use tags::{describe_form_of, describe_tags, merge_tag_sets};
pub use types::{Direction, EntryId, EntrySummary, Lang};
pub use user::{
    Favorite, HISTORY_CAP, HistoryItem, USER_DB_ENV_VAR, USER_DB_FILE_NAME, UserDb, WordKey,
    user_db_path,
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
