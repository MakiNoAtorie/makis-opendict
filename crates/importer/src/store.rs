//! The in-memory model every language handler feeds during the single streaming pass, and its
//! finalization into deterministic, sorted rows.
//!
//! Memory strategy: everything is kept in memory in compact form; no SQLite staging tables.
//! On the real dump that is ~383k entries (with senses, examples, translations, relations),
//! ~1.9M `forms` rows and ~1.45M lemma links. Entry strings are `Box<str>`; the text of `forms`
//! rows and links sits in a chunked [`StrArena`] (8-byte refs, no per-string allocation, no
//! realloc spikes); tag sets and link pos are interned to `u32`; sense labels (OEWN
//! definitions shared by every member of a synset) are `Arc<str>`; English-only data sits
//! behind one `Option<Box<EnData>>` per entry; the dedupe index keeps hashes, not key copies.
//! Finalization works in place: entries are not moved (an id-order permutation is used), and
//! link rows go to a second vector that is merged with `forms` while writing.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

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
    /// Interned space-separated tags (0 = none).
    pub tags: u32,
    pub examples: Vec<ExampleData>,
    /// Gloss translations `(term, term_fold)` for `target_lang='en'`, `source='gloss'`.
    pub terms: Vec<(Box<str>, Box<str>)>,
    /// English senses: the parent + child gloss text for label matching, when it differs from
    /// `gloss`. Dropped after matching.
    pub match_text: Option<Box<str>>,
}

impl SenseData {
    /// A sense with only a gloss (OEWN-only entries).
    pub fn plain(gloss: &str) -> Self {
        Self {
            gloss: gloss.into(),
            tags: 0,
            examples: Vec::new(),
            terms: Vec::new(),
            match_text: None,
        }
    }
}

/// `relations.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum RelKind {
    Syn,
    Ant,
}

impl RelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Syn => "syn",
            Self::Ant => "ant",
        }
    }
}

/// `relations.source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum RelSource {
    Wikt,
    Oewn,
}

impl RelSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wikt => "wikt",
            Self::Oewn => "oewn",
        }
    }
}

/// A `translations` row of an English entry (`source='wikt-translations'`, `target_lang='es'`).
#[derive(Debug)]
pub(crate) struct TransData {
    /// Sense ordinal within the entry; `None` until matched, or unmatched.
    pub sense: Option<u32>,
    pub label: Option<Arc<str>>,
    pub term: Box<str>,
    pub term_fold: Box<str>,
    /// Interned space-separated tags (0 = none).
    pub tags: u32,
}

/// A `relations` row of an English entry.
#[derive(Debug)]
pub(crate) struct RelData {
    pub sense: Option<u32>,
    pub label: Option<Arc<str>>,
    pub kind: RelKind,
    pub source: RelSource,
    pub term: Box<str>,
}

/// English-only data of an entry.
#[derive(Debug, Default)]
pub(crate) struct EnData {
    pub translations: Vec<TransData>,
    pub relations: Vec<RelData>,
}

#[derive(Debug)]
pub(crate) struct EntryData {
    pub lang: &'static str,
    pub word: Box<str>,
    pub pos: Box<str>,
    pub etym_no: i64,
    pub ipa: Option<Box<str>>,
    pub senses: Vec<SenseData>,
    /// English entries only.
    pub en: Option<Box<EnData>>,
}

/// Append-only storage for the many short strings of `forms` rows and lemma links: fixed
/// 1 MiB `String` chunks, never reallocated (so growing has no copy spike), addressed by an
/// 8-byte [`StrRef`] instead of a 16-byte `Box<str>` plus a heap allocation of its own.
#[derive(Debug, Default)]
pub(crate) struct StrArena {
    chunks: Vec<String>,
}

/// A string in a [`StrArena`]: global byte offset (`chunk << 20 | offset`) and length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StrRef {
    off: u32,
    len: u32,
}

const ARENA_CHUNK_BITS: u32 = 20;
const ARENA_CHUNK: usize = 1 << ARENA_CHUNK_BITS;

impl StrArena {
    pub fn push(&mut self, s: &str) -> StrRef {
        // A string starts in the last chunk if it fits there entirely and its offset stays
        // below ARENA_CHUNK; otherwise in a new chunk (sized for it if it is huge).
        let fits = self.chunks.last().is_some_and(|c| {
            c.len() < ARENA_CHUNK && c.len() + s.len() <= c.capacity().min(ARENA_CHUNK)
        });
        if !fits {
            self.chunks
                .push(String::with_capacity(s.len().max(ARENA_CHUNK)));
        }
        let idx = self.chunks.len() - 1;
        let chunk = &mut self.chunks[idx];
        let within = chunk.len();
        chunk.push_str(s);
        let off = (idx << ARENA_CHUNK_BITS) | within;
        StrRef {
            off: u32::try_from(off).expect("string arena under 4 GiB"),
            len: u32::try_from(s.len()).expect("string under 4 GiB"),
        }
    }

    pub fn get(&self, r: StrRef) -> &str {
        let chunk = &self.chunks[(r.off >> ARENA_CHUNK_BITS) as usize];
        let within = (r.off as usize) & (ARENA_CHUNK - 1);
        &chunk[within..within + r.len as usize]
    }
}

/// A `forms` row. `entry` is the staging index until [`PendingForms::build`], then the final
/// entry id. The fold is computed once, at insertion; it shares the form's text when equal.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FormRow {
    form: StrRef,
    fold: StrRef,
    pub entry: u32,
    pub tags: u32,
}

impl FormRow {
    fn new(strs: &mut StrArena, form: StrRef, entry: u32, tags: u32) -> Self {
        let f = fold(strs.get(form));
        let fold = if f == strs.get(form) {
            form
        } else {
            strs.push(&f)
        };
        Self {
            form,
            fold,
            entry,
            tags,
        }
    }

    pub fn form<'a>(&self, strs: &'a StrArena) -> &'a str {
        strs.get(self.form)
    }

    pub fn form_fold<'a>(&self, strs: &'a StrArena) -> &'a str {
        strs.get(self.fold)
    }

    fn cmp_key(&self, o: &Self, strs: &StrArena, tags: &TagInterner) -> Ordering {
        self.form_fold(strs)
            .cmp(o.form_fold(strs))
            .then_with(|| self.form(strs).cmp(o.form(strs)))
            .then_with(|| self.entry.cmp(&o.entry))
            .then_with(|| tags.get(self.tags).cmp(tags.get(o.tags)))
    }

    fn same_row(&self, o: &Self, strs: &StrArena) -> bool {
        self.entry == o.entry && self.tags == o.tags && self.form(strs) == o.form(strs)
    }
}

/// Languages of [`LemmaLink::lang`], by index (a byte instead of a 16-byte `&str`: there are
/// ~1.45M links).
const LINK_LANGS: [&str; 2] = ["es", "en"];

/// A form→lemma link from a `form_of`/`alt_of` sense, resolved after the stream pass.
/// `pos` is interned (a handful of values).
#[derive(Debug)]
struct LemmaLink {
    /// Index into [`LINK_LANGS`].
    lang: u8,
    form: StrRef,
    lemma: StrRef,
    pos: u32,
    tags: u32,
}

#[cfg(test)]
mod arena_tests {
    use super::*;

    #[test]
    fn arena_round_trips_across_chunks() {
        let mut a = StrArena::default();
        let words: Vec<String> = (0..200_000).map(|i| format!("pálabra-{i}")).collect();
        let refs: Vec<StrRef> = words.iter().map(|w| a.push(w)).collect();
        let empty = a.push("");
        let huge = "x".repeat(ARENA_CHUNK + 5);
        let h = a.push(&huge);
        let after = a.push("después");
        assert!(a.chunks.len() > 2);
        for (w, r) in words.iter().zip(&refs) {
            assert_eq!(a.get(*r), w);
        }
        assert_eq!(a.get(empty), "");
        assert_eq!(a.get(h), huge);
        assert_eq!(a.get(after), "después");
    }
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

/// No entry (end of an [`Store::index_next`] chain).
const NO_ENTRY: u32 = u32::MAX;

/// Hash of an entry key `(lang, word, pos, etym_no)`, with fixed keys (deterministic).
fn entry_hash(lang: &str, word: &str, pos: &str, etym_no: i64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    (lang, word, pos, etym_no).hash(&mut h);
    h.finish()
}

#[derive(Debug, Default)]
pub(crate) struct Store {
    entries: Vec<EntryData>,
    /// Dedupe index without copies of the key strings: key hash -> the latest entry with that
    /// hash; `index_next[i]` is the previous entry with the same hash as entry `i`.
    index: HashMap<u64, u32>,
    index_next: Vec<u32>,
    forms: Vec<FormRow>,
    links: Vec<LemmaLink>,
    /// Text of `forms` and `links`.
    strs: StrArena,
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
        let h = entry_hash(lang, word, pos, etym_no);
        let head = self.index.get(&h).copied().unwrap_or(NO_ENTRY);
        let mut i = head;
        while i != NO_ENTRY {
            let e = &self.entries[i as usize];
            if e.lang == lang && *e.word == *word && *e.pos == *pos && e.etym_no == etym_no {
                bump(counters, &format!("{lang}.duplicates_merged"));
                return i;
            }
            i = self.index_next[i as usize];
        }
        let idx = u32::try_from(self.entries.len()).expect("fewer than 4G entries");
        self.entries.push(EntryData {
            lang,
            word: word.into(),
            pos: pos.into(),
            etym_no,
            ipa: None,
            senses: Vec::new(),
            en: None,
        });
        self.index_next.push(head);
        self.index.insert(h, idx);
        idx
    }

    pub fn entry_mut(&mut self, idx: u32) -> &mut EntryData {
        &mut self.entries[idx as usize]
    }

    /// All entries, in staging order.
    pub fn entries(&self) -> &[EntryData] {
        &self.entries
    }

    pub fn entries_mut(&mut self) -> &mut [EntryData] {
        &mut self.entries
    }

    pub fn add_form(&mut self, entry: u32, form: &str, tags: u32) {
        let form = self.strs.push(form);
        let row = FormRow::new(&mut self.strs, form, entry, tags);
        self.forms.push(row);
    }

    pub fn add_link(&mut self, lang: &'static str, form: &str, lemma: &str, pos: &str, tags: u32) {
        let lang = LINK_LANGS
            .iter()
            .position(|l| *l == lang)
            .expect("a known link language") as u8;
        let form = self.strs.push(form);
        let lemma = self.strs.push(lemma);
        self.links.push(LemmaLink {
            lang,
            form,
            lemma,
            pos: self.link_pos.intern(pos),
            tags,
        });
    }

    /// Resolves lemma links to target entries and assigns final ids in sorted order. The
    /// `forms` rows are built and sorted later ([`PendingForms::build`]), after the entries
    /// have been written and dropped, so the two never peak together.
    pub fn finalize(self, counters: &mut Counters) -> Finalized {
        let Store {
            entries,
            index,
            index_next,
            forms,
            links,
            strs,
            tags,
            link_pos,
        } = self;
        drop((index, index_next));

        // 1. Lemma links -> target entries: headword entries of the same lang whose word is
        //    exactly the lemma; prefer the same pos, else all of them. `by_word` is one sorted
        //    vector (no allocation per word).
        let mut by_word: Vec<(&str, &str, u32)> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.lang, &*e.word, i as u32))
            .collect();
        by_word.sort_unstable();
        let mut targets: Vec<(u32, u32)> = Vec::new(); // (link index, entry index)
        for (li, link) in links.iter().enumerate() {
            let lang = LINK_LANGS[link.lang as usize];
            let key = (lang, strs.get(link.lemma));
            let lo = by_word.partition_point(|x| (x.0, x.1) < key);
            let hi = lo + by_word[lo..].partition_point(|x| (x.0, x.1) == key);
            let cands = &by_word[lo..hi];
            if cands.is_empty() {
                bump(counters, &format!("{lang}.links.unresolved_lemma"));
                continue;
            }
            let pos = link_pos.get(link.pos);
            let before = targets.len();
            targets.extend(
                cands
                    .iter()
                    .filter(|x| &*entries[x.2 as usize].pos == pos)
                    .map(|x| (li as u32, x.2)),
            );
            if targets.len() == before {
                bump(counters, &format!("{lang}.links.resolved_other_pos"));
                targets.extend(cands.iter().map(|x| (li as u32, x.2)));
            } else {
                bump(counters, &format!("{lang}.links.resolved_same_pos"));
            }
        }
        drop(by_word);

        // 2. Final ids: sorted by (lang, word_fold, word, pos, etym_no). Entries stay where
        //    they are; `order` lists them in id order.
        // Stored only when the fold differs from the word (most words are already folded).
        let folds: Vec<Option<Box<str>>> = entries
            .iter()
            .map(|e| {
                let f = fold(&e.word);
                (*f != *e.word).then(|| f.into_boxed_str())
            })
            .collect();
        let fold_of = |i: u32| word_fold(&entries, &folds, i);
        let mut order: Vec<u32> = (0..entries.len() as u32).collect();
        order.sort_by(|&a, &b| {
            let (ea, eb) = (&entries[a as usize], &entries[b as usize]);
            ea.lang
                .cmp(eb.lang)
                .then_with(|| fold_of(a).cmp(fold_of(b)))
                .then_with(|| ea.word.cmp(&eb.word))
                .then_with(|| ea.pos.cmp(&eb.pos))
                .then_with(|| ea.etym_no.cmp(&eb.etym_no))
        });
        let mut final_id = vec![0u32; entries.len()];
        for (pos, &idx) in order.iter().enumerate() {
            final_id[idx as usize] = pos as u32 + 1;
        }

        Finalized {
            entries,
            order,
            folds,
            tags,
            forms: PendingForms {
                forms,
                links,
                strs,
                targets,
                final_id,
            },
        }
    }
}

fn word_fold<'a>(entries: &'a [EntryData], folds: &'a [Option<Box<str>>], i: u32) -> &'a str {
    folds[i as usize]
        .as_deref()
        .unwrap_or(&entries[i as usize].word)
}

/// Entries in id order, plus what [`PendingForms::build`] needs.
#[derive(Debug)]
pub(crate) struct Finalized {
    /// Entries in staging order (not moved, to avoid a second copy of all of them).
    pub entries: Vec<EntryData>,
    /// Staging indices in id order. Entry ids are positions + 1; sense ids follow entry order.
    pub order: Vec<u32>,
    /// `word_fold` of each entry, by staging index, when it differs from `word`.
    pub folds: Vec<Option<Box<str>>>,
    pub tags: TagInterner,
    pub forms: PendingForms,
}

impl Finalized {
    /// `(entry, word_fold)` in id order.
    pub fn sorted<'a>(
        entries: &'a [EntryData],
        order: &'a [u32],
        folds: &'a [Option<Box<str>>],
    ) -> impl Iterator<Item = (&'a EntryData, &'a str)> {
        order
            .iter()
            .map(|&i| (&entries[i as usize], word_fold(entries, folds, i)))
    }
}

/// `forms` rows before final ids and sorting, and the resolved links.
#[derive(Debug)]
pub(crate) struct PendingForms {
    forms: Vec<FormRow>,
    links: Vec<LemmaLink>,
    strs: StrArena,
    /// `(link index, staging entry index)`, in link order.
    targets: Vec<(u32, u32)>,
    /// Staging index -> final entry id.
    final_id: Vec<u32>,
}

impl PendingForms {
    /// Builds the link rows (sharing each link's form text), maps staging indices to final ids,
    /// sorts by (form_fold, form, entry_id, tags) and deduplicates on (form, entry_id, tags)
    /// within each vector and across both (see [`merge_forms`]).
    pub fn build(self, tags: &TagInterner, counters: &mut Counters) -> Forms {
        let PendingForms {
            mut forms,
            links,
            mut strs,
            targets,
            final_id,
        } = self;
        // A second vector, so `forms` is never reallocated (its old and new buffers would be
        // alive at once); the two are merged while writing.
        let mut link_forms: Vec<FormRow> = Vec::with_capacity(targets.len());
        for &(li, entry) in &targets {
            let link = &links[li as usize];
            link_forms.push(FormRow::new(&mut strs, link.form, entry, link.tags));
        }
        drop(links);
        drop(targets);

        let mut before = 0u64;
        for v in [&mut forms, &mut link_forms] {
            for f in v.iter_mut() {
                f.entry = final_id[f.entry as usize];
            }
            before += v.len() as u64;
            v.sort_unstable_by(|a, b| a.cmp_key(b, &strs, tags));
            v.dedup_by(|a, b| a.same_row(b, &strs));
        }
        drop(final_id);
        let done = Forms {
            forms,
            link_forms,
            strs,
        };
        let n_forms = merge_forms(&done, tags, |_| Ok::<_, ()>(())).expect("counting cannot fail");
        bump_by(counters, "forms.duplicates_removed", before - n_forms);
        done
    }
}

/// Sorted, deduplicated `forms` rows, written merged with [`merge_forms`].
#[derive(Debug)]
pub(crate) struct Forms {
    pub forms: Vec<FormRow>,
    pub link_forms: Vec<FormRow>,
    pub strs: StrArena,
}

/// Visits the rows of two sorted, deduplicated form vectors in merged order, once per
/// (form, entry, tags). Returns how many were visited.
pub(crate) fn merge_forms<E>(
    f: &Forms,
    tags: &TagInterner,
    mut visit: impl FnMut(&FormRow) -> Result<(), E>,
) -> Result<u64, E> {
    let (a, b, strs) = (&f.forms[..], &f.link_forms[..], &f.strs);
    let (mut i, mut j, mut n) = (0, 0, 0u64);
    while i < a.len() || j < b.len() {
        let row = match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) => match x.cmp_key(y, strs, tags) {
                Ordering::Less => {
                    i += 1;
                    x
                }
                Ordering::Greater => {
                    j += 1;
                    y
                }
                Ordering::Equal => {
                    i += 1;
                    j += 1;
                    x
                }
            },
            (Some(x), None) => {
                i += 1;
                x
            }
            (None, Some(y)) => {
                j += 1;
                y
            }
            (None, None) => unreachable!(),
        };
        visit(row)?;
        n += 1;
    }
    Ok(n)
}
