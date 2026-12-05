//! Writes a [`Finalized`] model into a fresh `dict.db` (the `.tmp` path; the caller renames).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{Connection, params};

use crate::store::Finalized;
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

/// Row counts per table, in table order.
pub(crate) type RowCounts = Vec<(&'static str, u64)>;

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
        // fast as 64 MB here and cuts the peak from ~590 MB to ~400 MB.
        conn.execute_batch(
            "PRAGMA journal_mode = OFF;
             PRAGMA synchronous = OFF;
             PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA temp_store = FILE;
             PRAGMA cache_size = -16384;",
        )?;
        dict_core::create_dict_schema(&conn)?;
        Ok(Self {
            conn,
            ticker: Ticker {
                progress,
                cancel,
                rows: 0,
            },
        })
    }

    /// Inserts every row. Entries, senses, examples and translations follow entry id order;
    /// forms are already sorted.
    pub fn insert(&mut self, m: &Finalized) -> Result<RowCounts, Error> {
        let t = &mut self.ticker;
        t.check(Phase::Writing)?;
        let tx = self.conn.unchecked_transaction()?;
        let (mut n_entries, mut n_senses, mut n_examples, mut n_trans) = (0u64, 0u64, 0u64, 0u64);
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
            let mut ins_trans = tx.prepare(
                "INSERT INTO translations(sense_id, target_lang, term, term_fold, source)
                 VALUES (?1, 'en', ?2, ?3, 'gloss')",
            )?;
            let mut sense_id = 0i64;
            for (i, (e, word_fold)) in m.entries.iter().enumerate() {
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
                for (ord, s) in e.senses.iter().enumerate() {
                    sense_id += 1;
                    ins_sense.execute(params![
                        sense_id,
                        entry_id,
                        ord as i64,
                        &*s.gloss,
                        s.tags.as_deref()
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
                        ins_trans.execute(params![sense_id, &**term, &**term_fold])?;
                        n_trans += 1;
                        t.tick()?;
                    }
                }
            }
            let mut ins_form = tx.prepare(
                "INSERT INTO forms(form, form_fold, entry_id, tags) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for f in &m.forms {
                ins_form.execute(params![
                    &*f.form,
                    f.form_fold(),
                    f.entry,
                    m.tags.get_opt(f.tags)
                ])?;
                t.tick()?;
            }
        }
        tx.commit()?;
        Ok(vec![
            ("entries", n_entries),
            ("senses", n_senses),
            ("examples", n_examples),
            ("translations", n_trans),
            ("forms", m.forms.len() as u64),
            ("relations", 0),
        ])
    }

    pub fn insert_meta(&mut self, rows: &[(String, String)]) -> Result<(), Error> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut st = tx.prepare("INSERT INTO meta(key, value) VALUES (?1, ?2)")?;
            for (k, v) in rows {
                st.execute(params![k, v])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Indexes, FTS rebuild + optimize, ANALYZE, VACUUM, close.
    pub fn finish(mut self) -> Result<(), Error> {
        self.ticker.check(Phase::Indexing)?;
        dict_core::create_dict_indexes(&self.conn)?;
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
