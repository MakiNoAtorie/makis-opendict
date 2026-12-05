//! Access to the `forms` table: inflected form → lemma entry, and an entry's inflection table.
//!
//! This module is the only code that knows how `forms` is stored. The importer owns the
//! storage layout (see the [`crate::schema`] docs: `forms` + `taggroups` + `tagsets`); the
//! query API calls only these functions. The signatures are the contract between the two.
//! Change them only through the orchestrator.
//!
//! Lookups by fold go through the `forms_fold` expression index, so they must filter on exactly
//! `coalesce(form_fold, form)`. An entry's rows are a range scan of the `forms` primary key.
//! Tag set ids follow tag-string order, so ordering by `tagset` orders by tags.

use rusqlite::{Connection, OptionalExtension as _};

use crate::Error;

/// One `forms` row as the query side sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormRow {
    /// The inflected form as written, e.g. `fui`.
    pub form: String,
    /// The lemma entry this form belongs to.
    pub entry_id: i64,
    /// Normalized kaikki tags, e.g. `["first-person", "indicative", "preterite", "singular"]`.
    /// Sorted; empty when the row has no tags.
    pub tags: Vec<String>,
}

/// All rows whose folded form equals `form_fold` (already folded with [`crate::fold`]),
/// in storage order (sorted by form, entry_id, tags).
pub fn lookup_by_fold(conn: &Connection, form_fold: &str) -> Result<Vec<FormRow>, Error> {
    let mut stmt = conn.prepare_cached(
        "SELECT f.form, f.entry_id, t.tags FROM forms f
           JOIN taggroups g ON g.id = f.taggroup JOIN tagsets t ON t.id = g.tagset
         WHERE coalesce(f.form_fold, f.form) = ?1
         ORDER BY f.form, f.entry_id, g.tagset",
    )?;
    let rows = stmt.query_map([form_fold], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The inflection table of one entry: every row pointing at `entry_id`, sorted by tags then form.
pub fn for_entry(conn: &Connection, entry_id: i64) -> Result<Vec<FormRow>, Error> {
    let mut stmt = conn.prepare_cached(
        "SELECT f.form, f.entry_id, t.tags FROM forms f
           JOIN taggroups g ON g.id = f.taggroup JOIN tagsets t ON t.id = g.tagset
         WHERE f.entry_id = ?1
         ORDER BY g.tagset, f.form",
    )?;
    let rows = stmt.query_map([entry_id], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether any row has this folded form (cheap existence check for ranking).
pub fn exists(conn: &Connection, form_fold: &str) -> Result<bool, Error> {
    let mut stmt =
        conn.prepare_cached("SELECT 1 FROM forms WHERE coalesce(form_fold, form) = ?1 LIMIT 1")?;
    Ok(stmt
        .query_row([form_fold], |_| Ok(()))
        .optional()?
        .is_some())
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<FormRow> {
    let tags: Option<String> = r.get(2)?;
    Ok(FormRow {
        form: r.get(0)?,
        entry_id: r.get(1)?,
        tags: tags
            .map(|t| {
                t.split(' ')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{create_dict_indexes, create_dict_schema};

    /// A DB with the importer's layout, filled by hand: tag set ids in tag order, one `forms`
    /// row per (entry, form) with its tag group, `form_fold` only when it differs.
    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        create_dict_schema(&conn).unwrap();
        create_dict_indexes(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO tagsets(id, tags) VALUES
               (0, ''),
               (1, 'first-person indicative plural present'),
               (2, 'first-person indicative plural preterite'),
               (3, 'first-person indicative preterite singular'),
               (4, 'plural');
             INSERT INTO taggroups(id, tagset) VALUES (0, 0), (1, 1), (1, 2), (2, 3), (3, 4);
             -- 1 = ano, 2 = año, 3 = cantar, 4 = ir, 5 = ser
             INSERT INTO forms(entry_id, ord, form, form_fold, taggroup) VALUES
               (1, 0, 'anos', NULL, 3),
               (2, 0, 'años', 'anos', 3),
               (3, 0, 'cantamos', NULL, 1),
               (3, 1, 'cantar', NULL, 0),
               (4, 0, 'fui', NULL, 2),
               (4, 1, 'fuí', 'fui', 2),
               (5, 0, 'fui', NULL, 2);",
        )
        .unwrap();
        conn
    }

    fn r(form: &str, entry_id: i64, tags: &str) -> FormRow {
        FormRow {
            form: form.into(),
            entry_id,
            tags: tags.split_whitespace().map(str::to_owned).collect(),
        }
    }

    #[test]
    fn lookup_by_fold_sorted_by_form_entry_tags() {
        let c = db();
        assert_eq!(
            lookup_by_fold(&c, "fui").unwrap(),
            [
                r("fui", 4, "first-person indicative preterite singular"),
                r("fui", 5, "first-person indicative preterite singular"),
                r("fuí", 4, "first-person indicative preterite singular"),
            ]
        );
        assert_eq!(
            lookup_by_fold(&c, "anos").unwrap(),
            [r("anos", 1, "plural"), r("años", 2, "plural")]
        );
        // One stored row, two tag sets.
        assert_eq!(
            lookup_by_fold(&c, "cantamos").unwrap(),
            [
                r("cantamos", 3, "first-person indicative plural present"),
                r("cantamos", 3, "first-person indicative plural preterite"),
            ]
        );
        // Not folded: no match (the caller folds).
        assert!(lookup_by_fold(&c, "años").unwrap().is_empty());
        assert!(lookup_by_fold(&c, "nada").unwrap().is_empty());
    }

    #[test]
    fn for_entry_sorted_by_tags_then_form() {
        let c = db();
        assert_eq!(
            for_entry(&c, 3).unwrap(),
            [
                r("cantar", 3, ""),
                r("cantamos", 3, "first-person indicative plural present"),
                r("cantamos", 3, "first-person indicative plural preterite"),
            ]
        );
        assert_eq!(
            for_entry(&c, 4).unwrap(),
            [
                r("fui", 4, "first-person indicative preterite singular"),
                r("fuí", 4, "first-person indicative preterite singular"),
            ]
        );
        assert!(for_entry(&c, 99).unwrap().is_empty());
    }

    #[test]
    fn exists_checks_the_fold() {
        let c = db();
        assert!(exists(&c, "fui").unwrap());
        assert!(exists(&c, "anos").unwrap());
        assert!(!exists(&c, "años").unwrap());
        assert!(!exists(&c, "nada").unwrap());
    }

    #[test]
    fn flat_view_matches_the_functions() {
        let c = db();
        let n: i64 = c
            .query_row("SELECT count(*) FROM forms_flat", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 8);
        let tags: Option<String> = c
            .query_row(
                "SELECT tags FROM forms_flat WHERE form = 'cantar'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tags, None);
        let fold: String = c
            .query_row(
                "SELECT form_fold FROM forms_flat WHERE form = 'años'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fold, "anos");
    }

    /// The plan of `sql`, one detail line per step.
    fn plan(c: &Connection, sql: &str) -> String {
        let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        st.query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join("\n")
    }

    #[test]
    fn queries_use_the_index_and_the_primary_key() {
        let c = db();
        let p = plan(
            &c,
            "SELECT 1 FROM forms WHERE coalesce(form_fold, form) = 'fui'",
        );
        assert!(p.contains("USING COVERING INDEX forms_fold"), "{p}");
        let p = plan(&c, "SELECT form FROM forms WHERE entry_id = 3");
        assert!(p.contains("USING PRIMARY KEY (entry_id=?)"), "{p}");
    }
}
