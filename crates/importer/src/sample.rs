//! `importer --sample <word>`: a plain-text debugging view of a built DB, straight SQL.
//! The real query API is checkpoint 3.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::Error;

/// Max tag groups printed per entry's forms before eliding.
const MAX_FORM_GROUPS: usize = 40;

/// Renders every `es` entry whose word is exactly `word`, then its lemmas if it is a form.
pub fn sample(db: &Path, word: &str) -> Result<String, Error> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    sample_conn(&conn, word)
}

pub fn sample_conn(conn: &Connection, word: &str) -> Result<String, Error> {
    let mut out = String::new();
    let mut st = conn.prepare(
        "SELECT id, word, pos, etym_no, ipa, n_senses FROM entries
         WHERE lang = 'es' AND word = ?1 ORDER BY id",
    )?;
    type EntryRow = (i64, String, String, i64, Option<String>, i64);
    let entries: Vec<EntryRow> = st
        .query_map([word], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    for (id, w, pos, etym, ipa, n) in &entries {
        let _ = write!(out, "{w} ({pos}");
        if *etym != 0 {
            let _ = write!(out, ", etymology {etym}");
        }
        let _ = write!(out, ")");
        if let Some(ipa) = ipa {
            let _ = write!(out, "  {ipa}");
        }
        let _ = writeln!(out, "  [id {id}, {n} senses]");
        write_senses(conn, *id, &mut out)?;
        write_forms(conn, *id, &mut out)?;
        out.push('\n');
    }

    // Lemmas of `word` as a form, grouped by lemma entry, each with the form's tags.
    let mut st = conn.prepare(
        "SELECT e.id, e.word, e.pos, e.etym_no, f.tags FROM forms f JOIN entries e ON e.id = f.entry_id
         WHERE f.form = ?1 AND e.lang = 'es' ORDER BY e.id, f.tags",
    )?;
    let mut lemmas: BTreeMap<i64, (String, String, i64, Vec<String>)> = BTreeMap::new();
    for row in st.query_map([word], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })? {
        let (id, w, pos, etym, tags) = row?;
        let e = lemmas
            .entry(id)
            .or_insert_with(|| (w, pos, etym, Vec::new()));
        e.3.push(tags.unwrap_or_else(|| "-".into()));
    }
    if !lemmas.is_empty() {
        let parts: Vec<String> = lemmas
            .values()
            .map(|(w, pos, etym, tags)| {
                let etym = if *etym != 0 {
                    format!(" {etym}")
                } else {
                    String::new()
                };
                format!("{w} [{pos}{etym}] ({})", tags.join("; "))
            })
            .collect();
        let _ = writeln!(out, "{word} → {}", parts.join(", "));
    }
    if out.is_empty() {
        let _ = writeln!(out, "{word}: not found");
    }
    Ok(out)
}

fn write_senses(conn: &Connection, entry_id: i64, out: &mut String) -> Result<(), Error> {
    let mut st =
        conn.prepare("SELECT id, ord, gloss, tags FROM senses WHERE entry_id = ?1 ORDER BY ord")?;
    let mut ex =
        conn.prepare("SELECT text, translation FROM examples WHERE sense_id = ?1 ORDER BY ord")?;
    let mut tr = conn.prepare(
        "SELECT term FROM translations WHERE sense_id = ?1 AND source = 'gloss' ORDER BY rowid",
    )?;
    let senses: Vec<(i64, i64, String, Option<String>)> = st
        .query_map([entry_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    for (sid, ord, gloss, tags) in senses {
        let tags = tags.map(|t| format!("({t}) ")).unwrap_or_default();
        let _ = writeln!(out, "  {}. {tags}{gloss}", ord + 1);
        for row in ex.query_map([sid], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })? {
            let (text, translation) = row?;
            match translation {
                Some(t) => {
                    let _ = writeln!(out, "       ex: {text} — {t}");
                }
                None => {
                    let _ = writeln!(out, "       ex: {text}");
                }
            }
        }
        let terms: Vec<String> = tr
            .query_map([sid], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if !terms.is_empty() {
            let _ = writeln!(out, "       en: {}", terms.join(", "));
        }
    }
    Ok(())
}

fn write_forms(conn: &Connection, entry_id: i64, out: &mut String) -> Result<(), Error> {
    let mut st = conn.prepare(
        "SELECT coalesce(tags, '-'), group_concat(form, ', ') FROM
           (SELECT DISTINCT tags, form FROM forms WHERE entry_id = ?1 ORDER BY tags, form)
         GROUP BY tags ORDER BY tags",
    )?;
    let groups: Vec<(String, String)> = st
        .query_map([entry_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let n_rows: Option<i64> = conn
        .query_row(
            "SELECT count(*) FROM forms WHERE entry_id = ?1",
            params![entry_id],
            |r| r.get(0),
        )
        .optional()?;
    if groups.is_empty() {
        return Ok(());
    }
    let _ = writeln!(out, "  forms ({} rows):", n_rows.unwrap_or(0));
    for (tags, forms) in groups.iter().take(MAX_FORM_GROUPS) {
        let _ = writeln!(out, "    {tags}: {forms}");
    }
    if groups.len() > MAX_FORM_GROUPS {
        let _ = writeln!(
            out,
            "    … {} more tag groups",
            groups.len() - MAX_FORM_GROUPS
        );
    }
    Ok(())
}
