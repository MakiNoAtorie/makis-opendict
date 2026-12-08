//! Writes a [`Finalized`] model into a fresh `dict.db` (the `.tmp` path; the caller renames).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{Connection, params};

use dict_core::fold;

use crate::store::{
    EntryData, Finalized, FormTables, Forms, Interner, RelKind, RelSource, TagInterner,
};
use crate::{Error, Phase, Progress};

/// Rows between cancel checks / progress reports while inserting.
const CHUNK: u64 = 20_000;

pub(crate) struct Writer<'a> {
    conn: Connection,
    ticker: Ticker<'a>,
}

/// Progress reporting and cancel checks, kept apart from `conn` so both can be borrowed.
struct Ticker<'a> {
    progress: &'a mut dyn FnMut(Progress),
    cancel: &'a AtomicBool,
    rows: u64,
}

impl Ticker<'_> {
    fn check(&mut self, phase: Phase) -> Result<(), Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        (self.progress)(Progress {
            phase,
            rows_written: self.rows,
            ..Progress::default()
        });
        Ok(())
    }

    fn tick(&mut self) -> Result<(), Error> {
        self.rows += 1;
        if self.rows.is_multiple_of(CHUNK) {
            self.check(Phase::Writing)?;
        }
        Ok(())
    }
}

/// `meta` key of the build time (read by the app's About screen).
pub(crate) const BUILT_AT: &str = "built_at";

/// The `built_at` value: the current Unix time in seconds, as a decimal string.
/// `SOURCE_DATE_EPOCH` (the reproducible-builds convention), when set to an integer, replaces
/// the clock, so two imports of the same inputs can still give byte-identical DBs.
fn built_at() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    built_at_value(std::env::var("SOURCE_DATE_EPOCH").ok().as_deref(), now)
}

fn built_at_value(source_date_epoch: Option<&str>, now: u64) -> String {
    source_date_epoch
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(now)
        .to_string()
}

/// Row counts per table, in table order.
pub(crate) type RowCounts = Vec<(&'static str, u64)>;

/// Relation sources, in the order their counters are written.
const REL_SOURCES: [RelSource; 3] = [RelSource::Oewn, RelSource::Wiktionary, RelSource::Moby];

impl<'a> Writer<'a> {
    /// Opens a new DB at `path` (which must not exist) with bulk-load pragmas and the tables.
    pub fn create(
        path: &Path,
        progress: &'a mut dyn FnMut(Progress),
        cancel: &'a AtomicBool,
    ) -> Result<Self, Error> {
        let conn = Connection::open(path)?;
        // Fast bulk load: no journal, no fsync. A crash leaves only a broken .tmp, which the
        // next run deletes; `out` is replaced only after a clean close. temp_store stays FILE:
        // VACUUM builds a temporary copy of the whole DB, which in memory would double the
        // peak RSS (measured: ~700 MB vs ~450 MB on the real dump). A 16 MB page cache is as
        // fast as 64 MB here and cuts the peak from ~590 MB to ~400 MB (checkpoint 1, Spanish
        // only).
        conn.execute_batch(
            "PRAGMA journal_mode = OFF;
             PRAGMA synchronous = OFF;
             PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA temp_store = FILE;
             PRAGMA cache_size = -16384;",
        )?;
        dict_core::create_dict_schema(&conn)?;
        // Indexes before the bulk load, not after: every table is inserted in (or close to)
        // the order of its indexes except `forms(entry_id)` and `translations(target_lang,
        // term_fold)`, so the load is only ~1 s slower on the real dump. Building them
        // afterwards runs SQLite's sorter, which memory-maps its temp files: that added
        // ~120 MB to the peak RSS (measured: 920-1000 MB vs ~840 MB). The DB is byte-identical
        // either way after VACUUM.
        dict_core::create_dict_indexes(&conn)?;
        Ok(Self {
            conn,
            ticker: Ticker {
                progress,
                cancel,
                rows: 0,
            },
        })
    }

    /// Inserts entries, senses, examples, translations and relations, in entry id order. Returns
    /// the row counts per table and per source (`translations.<source>`, `relations.<source>`)
    /// and per relation source and kind (`relations.<source>.<kind>`, every pair, 0 included),
    /// and the rows flagged offensive (`relations.offensive`; `relations.flags`, see
    /// [`crate::offensive`]).
    /// `rel` holds the relation terms and labels. Writes `rel_labels` first: only the labels the
    /// relation rows use, with ids in sorted `label` order (so the ids do not depend on the order
    /// the labels were met in).
    pub fn insert_entries(
        &mut self,
        entries: &[EntryData],
        order: &[u32],
        folds: &[Option<Box<str>>],
        tags: &TagInterner,
        rel: (&Interner, &Interner),
    ) -> Result<(RowCounts, Vec<(String, u64)>), Error> {
        let (rel_terms, rel_labels) = rel;
        let t = &mut self.ticker;
        t.check(Phase::Writing)?;
        let tx = self.conn.unchecked_transaction()?;
        let (mut n_entries, mut n_senses, mut n_examples) = (0u64, 0u64, 0u64);
        let (mut n_gloss, mut n_wikt) = (0u64, 0u64);
        let mut n_rel = [[0u64; RelKind::ALL.len()]; REL_SOURCES.len()];
        let mut n_offensive = 0u64;
        let label_ids = write_rel_labels(&tx, entries, order, rel_labels)?;
        {
            let mut ins_entry = tx.prepare(
                "INSERT INTO entries(id, lang, word, word_fold, pos, etym_no, ipa, n_senses)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            let mut ins_sense = tx.prepare(
                "INSERT INTO senses(id, entry_id, ord, gloss, tags) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut ins_example = tx.prepare(
                "INSERT INTO examples(sense_id, ord, text, translation) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut ins_gloss = tx.prepare(
                "INSERT INTO translations(entry_id, sense_id, target_lang, term, term_fold, source)
                 VALUES (?1, ?2, 'en', ?3, ?4, 'gloss')",
            )?;
            let mut ins_wikt = tx.prepare(
                "INSERT INTO translations(entry_id, sense_id, sense_label, target_lang, term,
                   term_fold, tags, source)
                 VALUES (?1, ?2, ?3, 'es', ?4, ?5, ?6, 'wikt-translations')",
            )?;
            let mut ins_rel = tx.prepare(
                "INSERT INTO relations(entry_id, ord, sense_id, kind, label_id, term, source,
                   flags)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            // `relations.flags` of each term id, computed on first use (0: not yet).
            let mut term_flags: Vec<u8> = vec![0; rel_terms.len()];
            let mut flags_of = |t: u32| -> i64 {
                let f = &mut term_flags[t as usize];
                if *f == 0 {
                    let off = crate::offensive::is_offensive(&fold(rel_terms.get(t)));
                    *f = if off { 2 } else { 1 };
                }
                if *f == 2 {
                    dict_core::REL_FLAG_OFFENSIVE
                } else {
                    0
                }
            };
            let mut sense_id = 0i64;
            for (i, (e, word_fold)) in Finalized::sorted(entries, order, folds).enumerate() {
                let entry_id = i as i64 + 1;
                ins_entry.execute(params![
                    entry_id,
                    e.lang,
                    &*e.word,
                    word_fold,
                    &*e.pos,
                    e.etym_no,
                    e.ipa.as_deref(),
                    e.senses.len() as i64,
                ])?;
                n_entries += 1;
                t.tick()?;
                let first_sense = sense_id + 1;
                for (ord, s) in e.senses.iter().enumerate() {
                    sense_id += 1;
                    ins_sense.execute(params![
                        sense_id,
                        entry_id,
                        ord as i64,
                        &*s.gloss,
                        tags.get_opt(s.tags)
                    ])?;
                    n_senses += 1;
                    t.tick()?;
                    for (ord, ex) in s.examples.iter().enumerate() {
                        ins_example.execute(params![
                            sense_id,
                            ord as i64,
                            &*ex.text,
                            ex.translation.as_deref()
                        ])?;
                        n_examples += 1;
                        t.tick()?;
                    }
                    for (term, term_fold) in &s.terms {
                        ins_gloss.execute(params![entry_id, sense_id, &**term, &**term_fold])?;
                        n_gloss += 1;
                        t.tick()?;
                    }
                }
                let Some(en) = &e.en else { continue };
                let sid = |o: Option<u32>| o.map(|o| first_sense + i64::from(o));
                for tr in &en.translations {
                    ins_wikt.execute(params![
                        entry_id,
                        sid(tr.sense),
                        tr.label.as_deref(),
                        &*tr.term,
                        &*tr.term_fold,
                        tags.get_opt(tr.tags)
                    ])?;
                    n_wikt += 1;
                    t.tick()?;
                }
                for (ord, r) in en.relations.iter().enumerate() {
                    let label_id = (r.label != 0).then(|| label_ids[r.label as usize]);
                    ins_rel.execute(params![
                        entry_id,
                        ord as i64,
                        sid(r.sense()),
                        r.kind.as_str(),
                        label_id,
                        rel_terms.get(r.term),
                        r.source.as_str(),
                        flags_of(r.term)
                    ])?;
                    if flags_of(r.term) != 0 {
                        n_offensive += 1;
                    }
                    let s = REL_SOURCES.iter().position(|&s| s == r.source);
                    let k = RelKind::ALL.iter().position(|&k| k == r.kind);
                    n_rel[s.expect("known source")][k.expect("known kind")] += 1;
                    t.tick()?;
                }
            }
        }
        tx.commit()?;
        let mut by_source = vec![
            ("translations.gloss".to_owned(), n_gloss),
            ("translations.wikt-translations".to_owned(), n_wikt),
        ];
        for (s, counts) in REL_SOURCES.iter().zip(&n_rel) {
            by_source.push((format!("relations.{}", s.as_str()), counts.iter().sum()));
            for (k, n) in RelKind::ALL.iter().zip(counts) {
                by_source.push((format!("relations.{}.{}", s.as_str(), k.as_str()), *n));
            }
        }
        by_source.push(("relations.offensive".to_owned(), n_offensive));
        let n_relations = n_rel.iter().flatten().sum();
        Ok((
            vec![
                ("entries", n_entries),
                ("senses", n_senses),
                ("examples", n_examples),
                ("translations", n_gloss + n_wikt),
                ("relations", n_relations),
            ],
            by_source,
        ))
    }

    /// Inserts `tagsets`, `taggroups` and `forms` (rows already sorted and deduplicated), in
    /// primary key order. Returns the row counts per table, in table order.
    pub fn insert_forms(
        &mut self,
        forms: &Forms,
        ft: &FormTables,
        tags: &TagInterner,
    ) -> Result<RowCounts, Error> {
        let t = &mut self.ticker;
        t.check(Phase::Writing)?;
        let tx = self.conn.unchecked_transaction()?;
        let mut n_groups = 0u64;
        {
            let mut ins_tagset = tx.prepare("INSERT INTO tagsets(id, tags) VALUES (?1, ?2)")?;
            for (id, &tag) in ft.tagsets.iter().enumerate() {
                ins_tagset.execute(params![id as i64, tags.get(tag)])?;
                t.tick()?;
            }
            let mut ins_group = tx.prepare("INSERT INTO taggroups(id, tagset) VALUES (?1, ?2)")?;
            for (id, members) in ft.groups.iter().enumerate() {
                for &m in members.iter() {
                    ins_group.execute(params![id as i64, m])?;
                    n_groups += 1;
                    t.tick()?;
                }
            }
            let mut ins_form = tx.prepare(
                "INSERT INTO forms(entry_id, ord, form, form_fold, taggroup)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut buf = Vec::new();
            let (mut last_entry, mut ord) = (0u32, 0i64);
            forms.for_each_pair(|entry, form, tag_ids| {
                if entry != last_entry {
                    (last_entry, ord) = (entry, 0);
                }
                let f = fold(form);
                let form_fold = (f != form).then_some(f);
                let group = ft.group_id(tag_ids, &mut buf);
                ins_form.execute(params![entry, ord, form, form_fold, group])?;
                ord += 1;
                t.tick()
            })?;
        }
        tx.commit()?;
        Ok(vec![
            ("tagsets", ft.tagsets.len() as u64),
            ("taggroups", n_groups),
            ("forms", ft.n_rows),
        ])
    }

    /// Inserts `rows`, plus `built_at` (see [`built_at`]) unless `rows` already has it.
    pub fn insert_meta(&mut self, rows: &[(String, String)]) -> Result<(), Error> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut st = tx.prepare("INSERT INTO meta(key, value) VALUES (?1, ?2)")?;
            for (k, v) in rows {
                st.execute(params![k, v])?;
            }
            if !rows.iter().any(|(k, _)| k == BUILT_AT) {
                st.execute(params![BUILT_AT, built_at()])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// FTS rebuild + optimize, ANALYZE, VACUUM, close. (The plain indexes exist since
    /// [`Writer::create`]; the `Indexing` phase is still reported, as a cancel point.)
    pub fn finish(mut self) -> Result<(), Error> {
        self.ticker.check(Phase::Indexing)?;
        self.ticker.check(Phase::FullText)?;
        self.conn.execute_batch(
            "INSERT INTO gloss_fts(gloss_fts) VALUES('rebuild');
             INSERT INTO gloss_fts(gloss_fts) VALUES('optimize');",
        )?;
        self.ticker.check(Phase::Analyze)?;
        self.conn.execute_batch("ANALYZE;")?;
        self.ticker.check(Phase::Vacuum)?;
        self.conn.execute_batch("VACUUM;")?;
        self.ticker.check(Phase::Vacuum)?;
        self.conn.close().map_err(|(_, e)| Error::Sqlite(e))?;
        Ok(())
    }
}

/// Writes the `rel_labels` rows the relations of the entries in `order` use, with ids 1.. in
/// sorted label order. Returns the map from `labels` interner id to `rel_labels.id` (0 where
/// unused).
fn write_rel_labels(
    tx: &rusqlite::Transaction<'_>,
    entries: &[EntryData],
    order: &[u32],
    labels: &Interner,
) -> Result<Vec<i64>, Error> {
    let mut used = vec![false; labels.len()];
    for &i in order {
        if let Some(en) = &entries[i as usize].en {
            for r in &en.relations {
                used[r.label as usize] = true;
            }
        }
    }
    used[0] = false;
    let mut ids: Vec<u32> = (0..labels.len() as u32)
        .filter(|&l| used[l as usize])
        .collect();
    drop(used);
    ids.sort_unstable_by(|&a, &b| labels.get(a).cmp(labels.get(b)));
    let mut map = vec![0i64; labels.len()];
    let mut ins = tx.prepare("INSERT INTO rel_labels(id, label) VALUES (?1, ?2)")?;
    for (n, &l) in ids.iter().enumerate() {
        let id = n as i64 + 1;
        ins.execute(params![id, labels.get(l)])?;
        map[l as usize] = id;
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch DB path, removed on drop.
    struct TmpDb(std::path::PathBuf);

    impl Drop for TmpDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn meta_rows(name: &str, rows: &[(String, String)]) -> Vec<(String, String)> {
        let db = TmpDb(
            std::env::temp_dir().join(format!("importer-writer-{name}-{}.db", std::process::id())),
        );
        let _ = std::fs::remove_file(&db.0);
        let mut progress = |_: Progress| {};
        let cancel = AtomicBool::new(false);
        let mut w = Writer::create(&db.0, &mut progress, &cancel).unwrap();
        w.insert_meta(rows).unwrap();
        let mut st = w
            .conn
            .prepare("SELECT key, value FROM meta ORDER BY key")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn meta_gets_built_at() {
        let rows = meta_rows("built-at", &[("stats.x".into(), "1".into())]);
        let v = &rows
            .iter()
            .find(|(k, _)| k == BUILT_AT)
            .expect("built_at")
            .1;
        let secs: u64 = v.parse().expect("decimal seconds");
        assert!(secs > 1_700_000_000, "{secs}");
        // A caller-provided value wins and is not duplicated.
        let rows = meta_rows(
            "built-at-given",
            &[
                ("built_at".into(), "123".into()),
                ("stats.x".into(), "1".into()),
            ],
        );
        let built: Vec<_> = rows.iter().filter(|(k, _)| k == BUILT_AT).collect();
        assert_eq!(built, [&("built_at".to_owned(), "123".to_owned())]);
    }

    #[test]
    fn built_at_honours_source_date_epoch() {
        assert_eq!(built_at_value(None, 42), "42");
        assert_eq!(built_at_value(Some("1700000000"), 42), "1700000000");
        assert_eq!(built_at_value(Some(" 7\n"), 42), "7");
        assert_eq!(built_at_value(Some("yesterday"), 42), "42");
        assert_eq!(built_at_value(Some("-1"), 42), "42");
    }
}
