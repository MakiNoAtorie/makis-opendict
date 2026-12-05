//! The in-memory model every language handler feeds during the single streaming pass, and its
//! finalization into deterministic, sorted rows.
//!
//! Memory strategy: everything is kept in memory in compact form; no SQLite staging tables.
//! On the real dump that is ~118k entries (with senses, examples, terms), ~1.56M `forms` rows
//! and ~730k lemma links. Strings are `Box<str>`, tag sets and link pos are interned to `u32`,
//! a form row is 40 bytes plus its text, and finalization works in place (one exact
//! reservation for the resolved links, an in-place sort and dedupe). Measured peak RSS for the
//! whole import is ~400 MB, most of it here.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use dict_core::fold;

/// Interns strings (space-joined tag sets, pos). Id 0 is the empty string (written as NULL).
#[derive(Debug)]
pub(crate) struct TagInterner {
    map: HashMap<Box<str>, u32>,
    strs: Vec<Box<str>>,
}

impl Default for TagInterner {
    fn default() -> Self {
        let empty: Box<str> = "".into();
        Self {
            map: HashMap::from([(empty.clone(), 0)]),
            strs: vec![empty],
        }
    }
}

impl TagInterner {
    pub fn intern(&mut self, joined: &str) -> u32 {
        if let Some(&id) = self.map.get(joined) {
            return id;
        }
        let id = u32::try_from(self.strs.len()).expect("fewer than 4G distinct tag sets");
        let b: Box<str> = joined.into();
        self.map.insert(b.clone(), id);
        self.strs.push(b);
        id
    }

    pub fn get(&self, id: u32) -> &str {
        &self.strs[id as usize]
    }

    /// `None` for the empty set, else the space-separated tags.
    pub fn get_opt(&self, id: u32) -> Option<&str> {
        Some(self.get(id)).filter(|s| !s.is_empty())
    }
}

#[derive(Debug)]
pub(crate) struct ExampleData {
    pub text: Box<str>,
    pub translation: Option<Box<str>>,
}

#[derive(Debug)]
pub(crate) struct SenseData {
    pub gloss: Box<str>,
    /// Space-separated tags, `None` if there are none.
    pub tags: Option<Box<str>>,
    pub examples: Vec<ExampleData>,
    /// Gloss translations `(term, term_fold)` for `target_lang='en'`, `source='gloss'`.
    pub terms: Vec<(Box<str>, Box<str>)>,
}

#[derive(Debug)]
pub(crate) struct EntryData {
    pub lang: &'static str,
    pub word: Box<str>,
    pub pos: Box<str>,
    pub etym_no: i64,
    pub ipa: Option<Box<str>>,
    pub senses: Vec<SenseData>,
}

/// A `forms` row. `entry` is the staging index until [`Store::finalize`], then the final
/// entry id. The fold is computed once, at insertion, and stored only when it differs.
#[derive(Debug)]
pub(crate) struct FormRow {
    pub form: Box<str>,
    form_fold: Option<Box<str>>,
    pub entry: u32,
    pub tags: u32,
}

impl FormRow {
    fn new(form: Box<str>, entry: u32, tags: u32) -> Self {
        let f = fold(&form);
        Self {
            form_fold: (*f != *form).then(|| f.into_boxed_str()),
            form,
            entry,
            tags,
        }
    }

    pub fn form_fold(&self) -> &str {
        self.form_fold.as_deref().unwrap_or(&self.form)
    }

    fn cmp_key(&self, o: &Self, tags: &TagInterner) -> Ordering {
        self.form_fold()
            .cmp(o.form_fold())
            .then_with(|| self.form.cmp(&o.form))
            .then_with(|| self.entry.cmp(&o.entry))
            .then_with(|| tags.get(self.tags).cmp(tags.get(o.tags)))
    }
}

/// A form→lemma link from a `form_of`/`alt_of` sense, resolved after the stream pass.
/// `pos` is interned (a handful of values).
#[derive(Debug)]
struct LemmaLink {
    lang: &'static str,
    form: Box<str>,
    lemma: Box<str>,
    pos: u32,
    tags: u32,
}

/// Free-form counters (`stats.<name>` in meta) shared by all handlers.
pub(crate) type Counters = BTreeMap<String, u64>;

pub(crate) fn bump(c: &mut Counters, key: &str) {
    bump_by(c, key, 1);
}

pub(crate) fn bump_by(c: &mut Counters, key: &str, n: u64) {
    if let Some(v) = c.get_mut(key) {
        *v += n;
    } else {
        c.insert(key.to_owned(), n);
    }
}

type EntryKey = (&'static str, Box<str>, Box<str>, i64);

#[derive(Debug, Default)]
pub(crate) struct Store {
    entries: Vec<EntryData>,
    index: HashMap<EntryKey, u32>,
    forms: Vec<FormRow>,
    links: Vec<LemmaLink>,
    pub tags: TagInterner,
    /// Interned `pos` of the links.
    link_pos: TagInterner,
}

impl Store {
    /// The staging index of the entry `(lang, word, pos, etym_no)`, created if new. Merging
    /// duplicates: a second occurrence returns the same index, so its senses are appended in
    /// input order and its forms are unioned (deduplicated at finalization).
    pub fn entry(
        &mut self,
        lang: &'static str,
        word: &str,
        pos: &str,
        etym_no: i64,
        counters: &mut Counters,
    ) -> u32 {
        let key: EntryKey = (lang, word.into(), pos.into(), etym_no);
        if let Some(&idx) = self.index.get(&key) {
            bump(counters, &format!("{lang}.duplicates_merged"));
            return idx;
        }
        let idx = u32::try_from(self.entries.len()).expect("fewer than 4G entries");
        self.entries.push(EntryData {
            lang,
            word: key.1.clone(),
            pos: key.2.clone(),
            etym_no,
            ipa: None,
            senses: Vec::new(),
        });
        self.index.insert(key, idx);
        idx
    }

    pub fn entry_mut(&mut self, idx: u32) -> &mut EntryData {
        &mut self.entries[idx as usize]
    }

    pub fn add_form(&mut self, entry: u32, form: &str, tags: u32) {
        self.forms.push(FormRow::new(form.into(), entry, tags));
    }

    pub fn add_link(&mut self, lang: &'static str, form: &str, lemma: &str, pos: &str, tags: u32) {
        self.links.push(LemmaLink {
            lang,
            form: form.into(),
            lemma: lemma.into(),
            pos: self.link_pos.intern(pos),
            tags,
        });
    }

    /// Resolves lemma links, assigns final ids in sorted order and sorts/deduplicates forms.
    pub fn finalize(self, counters: &mut Counters) -> Finalized {
        let Store {
            entries,
            index,
            mut forms,
            links,
            tags,
            link_pos,
        } = self;
        drop(index);

        // 1. Lemma links -> forms rows. Targets: headword entries of the same lang whose word is
        //    exactly the lemma; prefer the same pos, else all of them. Targets are collected
        //    first so `forms` grows by one exact reservation instead of doubling.
        let mut by_word: HashMap<(&'static str, &str), Vec<u32>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            by_word.entry((e.lang, &e.word)).or_default().push(i as u32);
        }
        let mut targets: Vec<(u32, u32)> = Vec::new(); // (link index, entry index)
        for (li, link) in links.iter().enumerate() {
            let lang = link.lang;
            let Some(cands) = by_word.get(&(lang, &*link.lemma)) else {
                bump(counters, &format!("{lang}.links.unresolved_lemma"));
                continue;
            };
            let pos = link_pos.get(link.pos);
            let before = targets.len();
            targets.extend(
                cands
                    .iter()
                    .filter(|&&i| &*entries[i as usize].pos == pos)
                    .map(|&i| (li as u32, i)),
            );
            if targets.len() == before {
                bump(counters, &format!("{lang}.links.resolved_other_pos"));
                targets.extend(cands.iter().map(|&i| (li as u32, i)));
            } else {
                bump(counters, &format!("{lang}.links.resolved_same_pos"));
            }
        }
        drop(by_word);
        forms.reserve_exact(targets.len());
        for (li, entry) in targets {
            let link = &links[li as usize];
            forms.push(FormRow::new(link.form.clone(), entry, link.tags));
        }
        drop(links);

        // 2. Final ids: sorted by (lang, word_fold, word, pos, etym_no).
        let folds: Vec<String> = entries.iter().map(|e| fold(&e.word)).collect();
        let mut order: Vec<u32> = (0..entries.len() as u32).collect();
        order.sort_by(|&a, &b| {
            let (ea, eb) = (&entries[a as usize], &entries[b as usize]);
            ea.lang
                .cmp(eb.lang)
                .then_with(|| folds[a as usize].cmp(&folds[b as usize]))
                .then_with(|| ea.word.cmp(&eb.word))
                .then_with(|| ea.pos.cmp(&eb.pos))
                .then_with(|| ea.etym_no.cmp(&eb.etym_no))
        });
        let mut final_id = vec![0u32; entries.len()];
        for (pos, &idx) in order.iter().enumerate() {
            final_id[idx as usize] = pos as u32 + 1;
        }
        let mut slots: Vec<Option<(EntryData, String)>> =
            entries.into_iter().zip(folds).map(Some).collect();
        let sorted: Vec<(EntryData, String)> = order
            .iter()
            .map(|&i| slots[i as usize].take().expect("each index once"))
            .collect();
        drop(slots);

        // 3. Forms, in place: final ids, sort by (form_fold, form, entry_id, tags), deduplicate
        //    on (form, entry_id, tags).
        for f in &mut forms {
            f.entry = final_id[f.entry as usize];
        }
        let before = forms.len() as u64;
        forms.sort_unstable_by(|a, b| a.cmp_key(b, &tags));
        forms.dedup_by(|a, b| a.form == b.form && a.entry == b.entry && a.tags == b.tags);
        bump_by(
            counters,
            "forms.duplicates_removed",
            before - forms.len() as u64,
        );

        Finalized {
            entries: sorted,
            forms,
            tags,
        }
    }
}

/// Rows in final order. Entry ids are positions + 1; sense ids follow entry order.
#[derive(Debug)]
pub(crate) struct Finalized {
    /// `(entry, word_fold)` in id order.
    pub entries: Vec<(EntryData, String)>,
    pub forms: Vec<FormRow>,
    pub tags: TagInterner,
}
