//! `importer --sample <word> [--lang en|es]`: a plain-text debugging view of a built DB,
//! straight SQL.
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
    sample_lang(db, word, "es")
}

/// Like [`sample`], for the entries of `lang` (`es` or `en`). An English entry shows, under
/// each sense, its matched translations and Wiktionary synonyms/antonyms; then the unmatched
/// translations and relations grouped by label; then the OEWN synonym groups (definition:
/// members) and antonyms. Every relation line names its source.
pub fn sample_lang(db: &Path, word: &str, lang: &str) -> Result<String, Error> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    sample_conn(&conn, word, lang)
}

pub fn sample_conn(conn: &Connection, word: &str, lang: &str) -> Result<String, Error> {
    let mut out = String::new();
    let mut st = conn.prepare(
        "SELECT id, word, pos, etym_no, ipa, n_senses FROM entries
         WHERE lang = ?2 AND word = ?1 ORDER BY id",
    )?;
    type EntryRow = (i64, String, String, i64, Option<String>, i64);
    let entries: Vec<EntryRow> = st
        .query_map([word, lang], |r| {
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
        if lang == "en" {
            write_en_unmatched(conn, *id, &mut out)?;
            write_oewn(conn, *id, &mut out)?;
        }
        write_forms(conn, *id, &mut out)?;
        out.push('\n');
    }

    // Lemmas of `word` as a form, grouped by lemma entry, each with the form's tags.
    let mut st = conn.prepare(
        "SELECT e.id, e.word, e.pos, e.etym_no, f.tags FROM forms_flat f
           JOIN entries e ON e.id = f.entry_id
         WHERE f.form_fold = ?3 AND f.form = ?1 AND e.lang = ?2 ORDER BY e.id, f.tags",
    )?;
    let mut lemmas: BTreeMap<i64, (String, String, i64, Vec<String>)> = BTreeMap::new();
    let word_fold = dict_core::fold(word);
    for row in st.query_map([word, lang, &word_fold], |r| {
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
    let mut es_tr = conn.prepare(
        "SELECT term, tags, sense_label FROM translations
         WHERE sense_id = ?1 AND source = 'wikt-translations' ORDER BY rowid",
    )?;
    let mut rel = conn.prepare(
        "SELECT kind, term, sense_label FROM relations
         WHERE sense_id = ?1 AND source = 'wikt' ORDER BY kind DESC, rowid",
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
        let es: Vec<String> = es_tr
            .query_map([sid], |r| {
                Ok(translation_text(r.get(0)?, r.get(1)?, r.get(2)?, true))
            })?
            .collect::<Result<_, _>>()?;
        if !es.is_empty() {
            let _ = writeln!(out, "       es: {}", es.join(", "));
        }
        for (kind, terms) in group_rel(&mut rel, sid)? {
            let _ = writeln!(out, "       {kind} (wikt): {terms}");
        }
    }
    Ok(())
}

/// `term [tags] ‹label›`.
fn translation_text(
    term: String,
    tags: Option<String>,
    label: Option<String>,
    lbl: bool,
) -> String {
    let mut s = term;
    if let Some(t) = tags {
        let _ = write!(s, " [{t}]");
    }
    if lbl && let Some(l) = label {
        let _ = write!(s, " ‹{l}›");
    }
    s
}

/// Wiktionary relations of one sense: `(kind, "a ‹label›, b")` per kind.
fn group_rel(
    st: &mut rusqlite::Statement<'_>,
    sense_id: i64,
) -> Result<Vec<(String, String)>, Error> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for row in st.query_map([sense_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (kind, term, label) = row?;
        let text = match label {
            Some(l) => format!("{term} ‹{l}›"),
            None => term,
        };
        match groups.iter_mut().find(|g| g.0 == kind) {
            Some(g) => g.1.push(text),
            None => groups.push((kind, vec![text])),
        }
    }
    Ok(groups.into_iter().map(|(k, v)| (k, v.join(", "))).collect())
}

/// Translations and Wiktionary relations of an English entry with no sense, grouped by label.
fn write_en_unmatched(conn: &Connection, entry_id: i64, out: &mut String) -> Result<(), Error> {
    let mut st = conn.prepare(
        "SELECT coalesce(sense_label, '(no label)'), term, tags FROM translations
         WHERE entry_id = ?1 AND sense_id IS NULL AND source = 'wikt-translations' ORDER BY rowid",
    )?;
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for row in st.query_map([entry_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (label, term, tags) = row?;
        let text = translation_text(term, tags, None, false);
        match groups.iter_mut().find(|g| g.0 == label) {
            Some(g) => g.1.push(text),
            None => groups.push((label, vec![text])),
        }
    }
    if !groups.is_empty() {
        let _ = writeln!(out, "  unmatched translations (es):");
        for (label, terms) in groups {
            let _ = writeln!(out, "    {label}: {}", terms.join(", "));
        }
    }
    let mut st = conn.prepare(
        "SELECT kind, coalesce(sense_label, '(no label)'), group_concat(term, ', ') FROM
           (SELECT kind, sense_label, term, rowid FROM relations
            WHERE entry_id = ?1 AND sense_id IS NULL AND source = 'wikt' ORDER BY rowid)
         GROUP BY kind, sense_label ORDER BY min(rowid)",
    )?;
    let rows: Vec<(String, String, String)> = st
        .query_map([entry_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    if !rows.is_empty() {
        let _ = writeln!(out, "  unmatched relations (wikt):");
        for (kind, label, terms) in rows {
            let _ = writeln!(out, "    {kind} {label}: {terms}");
        }
    }
    Ok(())
}

/// OEWN synonym groups (`definition: members`) and antonyms.
fn write_oewn(conn: &Connection, entry_id: i64, out: &mut String) -> Result<(), Error> {
    let mut st = conn.prepare(
        "SELECT kind, coalesce(sense_label, '-'), group_concat(term, ', ') FROM
           (SELECT kind, sense_label, term, rowid FROM relations
            WHERE entry_id = ?1 AND source = 'oewn' ORDER BY rowid)
         GROUP BY kind, sense_label ORDER BY kind DESC, min(rowid)",
    )?;
    let rows: Vec<(String, String, String)> = st
        .query_map([entry_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut last_kind = String::new();
    for (kind, label, terms) in rows {
        if kind != last_kind {
            let title = if kind == "syn" {
                "synonyms"
            } else {
                "antonyms"
            };
            let _ = writeln!(out, "  {title} (oewn):");
            last_kind = kind;
        }
        let _ = writeln!(out, "    {label}: {terms}");
    }
    Ok(())
}

fn write_forms(conn: &Connection, entry_id: i64, out: &mut String) -> Result<(), Error> {
    let mut st = conn.prepare(
        "SELECT coalesce(tags, '-'), group_concat(form, ', ') FROM
           (SELECT DISTINCT tags, form FROM forms_flat WHERE entry_id = ?1 ORDER BY tags, form)
         GROUP BY tags ORDER BY tags",
    )?;
    let groups: Vec<(String, String)> = st
        .query_map([entry_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let n_rows: Option<i64> = conn
        .query_row(
            "SELECT count(*) FROM forms_flat WHERE entry_id = ?1",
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
