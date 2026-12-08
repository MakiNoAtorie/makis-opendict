//! The in-memory model every language handler feeds during the single streaming pass, and its
//! finalization into deterministic, sorted rows.
//!
//! Memory strategy: everything is kept in memory in compact form; no SQLite staging tables.
//! On the real dump that is ~460k entries (with senses, examples, translations, ~5.5M
//! relations), ~1.9M `forms` rows and ~1.45M lemma links. Entry strings are `Box<str>`; the
//! text of `forms` rows and links sits in a chunked [`StrArena`] (8-byte refs, no per-string
//! allocation, no realloc spikes); tag sets and link pos are interned to `u32`; translation
//! labels are `Arc<str>`; relation rows are 16-byte [`RelData`] whose terms and labels (OEWN
//! definitions shared by every member of a synset) are ids into arena-backed [`Interner`]s;
//! English-only data sits behind one `Option<Box<EnData>>` per entry; the dedupe index keeps
//! hashes, not key copies.
//! Finalization works in place: entries are not moved (an id-order permutation is used), and
//! link rows go to a second vector that is merged with `forms` while writing.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use dict_core::fold;

/// Interns strings (space-joined tag sets, pos). Id 0 is the empty string (written as NULL in
/// `senses`/`translations`, as `''` in `tagsets`).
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

/// `relations.kind` (DB strings: [`RelKind::as_str`]).
pub(crate) use dict_core::RelationKind as RelKind;
/// `relations.source` (DB strings: [`RelSource::as_str`]).
pub(crate) use dict_core::RelationSource as RelSource;

/// Interns strings shared by many relation rows (terms, sense labels) as `u32` ids. Id 0 is
/// the empty string (for labels: no label). Compact (there are ~0.5M terms): the text sits in a
/// [`StrArena`], and the index maps string hashes to ids (chained like [`Store::index`]), so a
/// string costs its bytes plus ~30 bytes, with no allocation of its own.
#[derive(Debug)]
pub(crate) struct Interner {
    strs: StrArena,
    refs: Vec<StrRef>,
    /// String hash -> the latest id with that hash; `next[id]`: the previous id with the same
    /// hash.
    index: HashMap<u64, u32>,
    next: Vec<u32>,
}

impl Default for Interner {
    fn default() -> Self {
        let mut i = Self {
            strs: StrArena::default(),
            refs: Vec::new(),
            index: HashMap::new(),
            next: Vec::new(),
        };
        i.intern("");
        i
    }
}

/// Hash of an interned string, with fixed keys.
fn str_hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

impl Interner {
    pub fn intern(&mut self, s: &str) -> u32 {
        let h = str_hash(s);
        let head = self.index.get(&h).copied().unwrap_or(NO_ENTRY);
        if let Some(id) = self.find(head, s) {
            return id;
        }
        let id = u32::try_from(self.refs.len())
            .ok()
            .filter(|&id| id != NO_ENTRY)
            .expect("fewer than 4G distinct strings");
        self.refs.push(self.strs.push(s));
        self.next.push(head);
        self.index.insert(h, id);
        id
    }

    fn find(&self, mut id: u32, s: &str) -> Option<u32> {
        while id != NO_ENTRY {
            if self.get(id) == s {
                return Some(id);
            }
            id = self.next[id as usize];
        }
        None
    }

    pub fn get(&self, id: u32) -> &str {
        self.strs.get(self.refs[id as usize])
    }

    /// The id of `s`, if interned.
    #[cfg(test)]
    pub fn id(&self, s: &str) -> Option<u32> {
        let head = self.index.get(&str_hash(s)).copied()?;
        self.find(head, s)
    }

    /// `None` for id 0 (the empty string).
    pub fn get_opt(&self, id: u32) -> Option<&str> {
        (id != 0).then(|| self.get(id))
    }

    pub fn len(&self) -> usize {
        self.refs.len()
    }
}

/// [`RelData::slot`] of an unattached Moby row.
pub(crate) const UNATTACHED: u16 = u16::MAX;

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

/// A `relations` row of an English entry (16 bytes: there are millions).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RelData {
    /// The sense ordinal + 1; see [`RelData::sense`].
    sense: Option<std::num::NonZeroU32>,
    /// [`Store::rel_labels`] id; 0 = no label.
    pub label: u32,
    /// [`Store::rel_terms`] id.
    pub term: u32,
    /// OEWN rows and attached Moby rows: the ordinal of their synset among the senses of the
    /// entry's OEWN lemma group (the meaning-group order). Unattached Moby rows:
    /// [`UNATTACHED`]. Wiktionary rows: 0.
    pub slot: u16,
    pub kind: RelKind,
    pub source: RelSource,
}

impl RelData {
    pub fn new(
        sense: Option<u32>,
        label: u32,
        term: u32,
        slot: u16,
        kind: RelKind,
        source: RelSource,
    ) -> Self {
        let mut r = Self {
            sense: None,
            label,
            term,
            slot,
            kind,
            source,
        };
        r.set_sense(sense);
        r
    }

    /// Sense ordinal within the entry; `None` until matched, or unmatched.
    pub fn sense(&self) -> Option<u32> {
        self.sense.map(|s| s.get() - 1)
    }

    pub fn set_sense(&mut self, sense: Option<u32>) {
        self.sense = sense.map(|s| {
            std::num::NonZeroU32::new(s.checked_add(1).expect("sense ordinal below u32::MAX"))
                .expect("s + 1 > 0")
        });
    }
}

/// English-only data of an entry.
#[derive(Debug, Default)]
pub(crate) struct EnData {
    pub translations: Vec<TransData>,
    pub relations: Vec<RelData>,
    /// A `name` entry kept only because OEWN has its word as a noun (see [`crate::en`]). It is
    /// dropped at [`crate::en::finish`] if a `noun` entry of the word is kept after all.
    pub kept_as_oewn_name: bool,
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
    /// Dropped after the stream pass: not written, not a link target, its forms are discarded.
    pub dropped: bool,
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

/// A `(form, entry, tag set)` row. `entry` is the staging index until [`PendingForms::build`],
/// then the final entry id. The fold is computed only when writing, once per (entry, form).
#[derive(Debug, Clone, Copy)]
pub(crate) struct FormRow {
    form: StrRef,
    pub entry: u32,
    /// Interned tag set ([`TagInterner`] id).
    pub tags: u32,
}

impl FormRow {
    pub fn form<'a>(&self, strs: &'a StrArena) -> &'a str {
        strs.get(self.form)
    }

    /// Order of the `forms` table: (entry, form), then the tag set's interner id (any fixed
    /// order works there: tag sets are regrouped by id when writing).
    fn cmp_key(&self, o: &Self, strs: &StrArena) -> Ordering {
        self.entry
            .cmp(&o.entry)
            .then_with(|| self.form(strs).cmp(o.form(strs)))
            .then_with(|| self.tags.cmp(&o.tags))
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

    #[test]
    fn interner_round_trips() {
        let mut i = Interner::default();
        assert_eq!(i.get(0), "");
        assert_eq!(i.get_opt(0), None);
        let words: Vec<String> = (0..50_000).map(|n| format!("wörd {n}")).collect();
        let ids: Vec<u32> = words.iter().map(|w| i.intern(w)).collect();
        assert_eq!(ids[0], 1);
        for (w, &id) in words.iter().zip(&ids) {
            assert_eq!(i.get(id), w);
            assert_eq!(i.intern(w), id);
            assert_eq!(i.id(w), Some(id));
        }
        assert_eq!(i.id("missing"), None);
        assert_eq!(i.intern(""), 0);
        assert_eq!(i.len(), 50_001);
    }

    #[test]
    fn relation_rows_stay_small() {
        assert_eq!(std::mem::size_of::<RelData>(), 16);
        let r = RelData::new(Some(0), 0, 0, 0, RelKind::Synonym, RelSource::Wiktionary);
        assert_eq!(r.sense(), Some(0));
        let r = RelData::new(None, 0, 0, 0, RelKind::Synonym, RelSource::Wiktionary);
        assert_eq!(r.sense(), None);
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
    /// Terms of relation rows ([`RelData::term`]).
    pub rel_terms: Interner,
    /// Sense labels of relation rows ([`RelData::label`]).
    pub rel_labels: Interner,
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
            dropped: false,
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

    /// The entries with the relation interners (terms, labels), borrowed apart.
    pub fn rel_parts(&mut self) -> (&mut [EntryData], &mut Interner, &mut Interner) {
        (&mut self.entries, &mut self.rel_terms, &mut self.rel_labels)
    }

    pub fn add_form(&mut self, entry: u32, form: &str, tags: u32) {
        let form = self.strs.push(form);
        self.forms.push(FormRow { form, entry, tags });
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
            rel_terms,
            rel_labels,
        } = self;
        drop((index, index_next));

        // 1. Lemma links -> target entries (see [`Resolver`]).
        let targets = Resolver::new(&entries, &links, &strs, &link_pos).resolve_all(counters);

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
        let mut order: Vec<u32> = (0..entries.len() as u32)
            .filter(|&i| !entries[i as usize].dropped)
            .collect();
        order.sort_by(|&a, &b| {
            let (ea, eb) = (&entries[a as usize], &entries[b as usize]);
            ea.lang
                .cmp(eb.lang)
                .then_with(|| fold_of(a).cmp(fold_of(b)))
                .then_with(|| ea.word.cmp(&eb.word))
                .then_with(|| ea.pos.cmp(&eb.pos))
                .then_with(|| ea.etym_no.cmp(&eb.etym_no))
        });
        // 0 = dropped entry.
        let mut final_id = vec![0u32; entries.len()];
        for (pos, &idx) in order.iter().enumerate() {
            final_id[idx as usize] = pos as u32 + 1;
        }

        Finalized {
            entries,
            order,
            folds,
            tags,
            rel_terms,
            rel_labels,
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

/// Most links a chain may follow from a form to a headword (SPEC "Lemma resolution").
const MAX_HOPS: u8 = 3;

/// Why a link found no headword. Ordered: when several chains fail, the largest is counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unresolved {
    /// The lemma is neither a headword nor a form with links of its own.
    DeadEnd,
    /// Every chain comes back to a word it already passed through.
    Cycle,
    /// The chain needs more than [`MAX_HOPS`] links.
    TooDeep,
}

impl Unresolved {
    fn name(self) -> &'static str {
        match self {
            Self::DeadEnd => "dead_end",
            Self::Cycle => "cycle",
            Self::TooDeep => "too_deep",
        }
    }
}

/// Resolves form→lemma links to headword entries.
///
/// A link's lemma resolves to the headword entries (not dropped) of the same lang whose word is
/// exactly the lemma: those with the link's pos, else all of them. If the lemma is no headword
/// at all, it is itself only a form (`notados` → `notado` → `notar`): the chain continues
/// through the lemma's own links (those with the same pos as the current link, else all), up to
/// [`MAX_HOPS`] links in total, and every headword reached becomes a target of the original
/// link, which keeps its own form and tags. A word already on the chain is not entered again
/// (cycles).
struct Resolver<'a> {
    entries: &'a [EntryData],
    links: &'a [LemmaLink],
    strs: &'a StrArena,
    link_pos: &'a TagInterner,
    /// `(lang, word, staging index)` of the headwords, sorted (one vector, no per-word
    /// allocation).
    by_word: Vec<(&'a str, &'a str, u32)>,
    /// Link indices sorted by `(lang, form)`.
    by_form: Vec<u32>,
}

impl<'a> Resolver<'a> {
    fn new(
        entries: &'a [EntryData],
        links: &'a [LemmaLink],
        strs: &'a StrArena,
        link_pos: &'a TagInterner,
    ) -> Self {
        let mut by_word: Vec<(&str, &str, u32)> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.dropped)
            .map(|(i, e)| (e.lang, &*e.word, i as u32))
            .collect();
        by_word.sort_unstable();
        let mut by_form: Vec<u32> = (0..links.len() as u32).collect();
        by_form.sort_unstable_by(|&a, &b| {
            let (la, lb) = (&links[a as usize], &links[b as usize]);
            (la.lang, strs.get(la.form)).cmp(&(lb.lang, strs.get(lb.form)))
        });
        Self {
            entries,
            links,
            strs,
            link_pos,
            by_word,
            by_form,
        }
    }

    /// `(link index, staging entry index)` for every resolved link, in link order, each
    /// target once. Counts per lang: `links.resolved_same_pos`/`resolved_other_pos` (direct
    /// links only), `links.resolved_hops.<n>` (n = links followed, 1 = direct), and
    /// `links.unresolved_lemma` with its breakdown `links.unresolved.<reason>`.
    fn resolve_all(&self, counters: &mut Counters) -> Vec<(u32, u32)> {
        let mut targets: Vec<(u32, u32)> = Vec::new();
        let mut out: Vec<u32> = Vec::new();
        let mut path: Vec<&str> = Vec::new();
        for (li, link) in self.links.iter().enumerate() {
            let lang = LINK_LANGS[link.lang as usize];
            out.clear();
            path.clear();
            path.push(self.strs.get(link.form));
            match self.resolve(li as u32, 1, &mut path, &mut out) {
                Ok(hops) => {
                    if hops == 1 {
                        let same =
                            *self.entries[out[0] as usize].pos == *self.link_pos.get(link.pos);
                        let how = if same { "same_pos" } else { "other_pos" };
                        bump(counters, &format!("{lang}.links.resolved_{how}"));
                    }
                    bump(counters, &format!("{lang}.links.resolved_hops.{hops}"));
                    out.sort_unstable();
                    out.dedup();
                    targets.extend(out.iter().map(|&e| (li as u32, e)));
                }
                Err(why) => {
                    bump(counters, &format!("{lang}.links.unresolved_lemma"));
                    bump(counters, &format!("{lang}.links.unresolved.{}", why.name()));
                }
            }
        }
        targets
    }

    /// Adds the targets of link `li`, reached after `hops` links (1 = `li` itself), to `out`.
    /// Returns the length of the shortest chain that reached a headword. `path` holds the
    /// words passed through so far.
    fn resolve(
        &self,
        li: u32,
        hops: u8,
        path: &mut Vec<&'a str>,
        out: &mut Vec<u32>,
    ) -> Result<u8, Unresolved> {
        let link = &self.links[li as usize];
        let lang = LINK_LANGS[link.lang as usize];
        let lemma = self.strs.get(link.lemma);

        let key = (lang, lemma);
        let lo = self.by_word.partition_point(|x| (x.0, x.1) < key);
        let hi = lo + self.by_word[lo..].partition_point(|x| (x.0, x.1) == key);
        let cands = &self.by_word[lo..hi];
        if !cands.is_empty() {
            let pos = self.link_pos.get(link.pos);
            let before = out.len();
            out.extend(
                cands
                    .iter()
                    .filter(|x| *self.entries[x.2 as usize].pos == *pos)
                    .map(|x| x.2),
            );
            if out.len() == before {
                out.extend(cands.iter().map(|x| x.2));
            }
            return Ok(hops);
        }

        let key = (link.lang, lemma);
        let lo = self.by_form.partition_point(|&n| self.form_key(n) < key);
        let hi = lo + self.by_form[lo..].partition_point(|&n| self.form_key(n) == key);
        let next = &self.by_form[lo..hi];
        if next.is_empty() {
            return Err(Unresolved::DeadEnd);
        }
        if path.contains(&lemma) {
            return Err(Unresolved::Cycle);
        }
        if hops == MAX_HOPS {
            return Err(Unresolved::TooDeep);
        }
        let same_pos = next.iter().any(|&n| self.links[n as usize].pos == link.pos);
        path.push(lemma);
        let mut best = Err(Unresolved::DeadEnd);
        for &n in next {
            if same_pos && self.links[n as usize].pos != link.pos {
                continue;
            }
            best = match (self.resolve(n, hops + 1, path, out), best) {
                (Ok(h), Ok(b)) => Ok(h.min(b)),
                (Ok(h), Err(_)) | (Err(_), Ok(h)) => Ok(h),
                (Err(e), Err(b)) => Err(e.max(b)),
            };
        }
        path.pop();
        best
    }

    fn form_key(&self, li: u32) -> (u8, &'a str) {
        let l = &self.links[li as usize];
        (l.lang, self.strs.get(l.form))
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
    pub rel_terms: Interner,
    pub rel_labels: Interner,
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
    /// Staging index -> final entry id (0 = dropped entry).
    final_id: Vec<u32>,
}

impl PendingForms {
    /// Builds the link rows (sharing each link's form text), maps staging indices to final ids
    /// (dropping the rows of dropped entries), sorts by (entry_id, form, tags) and deduplicates
    /// on (form, entry_id, tags) within each vector and across both (see [`merge_forms`]).
    pub fn build(self, counters: &mut Counters) -> Forms {
        let PendingForms {
            mut forms,
            links,
            strs,
            targets,
            final_id,
        } = self;
        // A second vector, so `forms` is never reallocated (its old and new buffers would be
        // alive at once); the two are merged while writing.
        let mut link_forms: Vec<FormRow> = Vec::with_capacity(targets.len());
        for &(li, entry) in &targets {
            let link = &links[li as usize];
            link_forms.push(FormRow {
                form: link.form,
                entry,
                tags: link.tags,
            });
        }
        drop(links);
        drop(targets);

        let mut before = 0u64;
        for v in [&mut forms, &mut link_forms] {
            let n = v.len();
            v.retain_mut(|f| {
                f.entry = final_id[f.entry as usize];
                f.entry != 0
            });
            bump_by(counters, "forms.on_dropped_entry", (n - v.len()) as u64);
            before += v.len() as u64;
            v.sort_unstable_by(|a, b| a.cmp_key(b, &strs));
            v.dedup_by(|a, b| a.same_row(b, &strs));
        }
        drop(final_id);
        let done = Forms {
            forms,
            link_forms,
            strs,
        };
        let n_forms = merge_forms(&done, |_| Ok::<_, ()>(())).expect("counting cannot fail");
        bump_by(counters, "forms.duplicates_removed", before - n_forms);
        // Logical rows: one per (form, entry, tag set), as the `forms_flat` view shows them.
        bump_by(counters, "forms.flat_rows", n_forms);
        done
    }
}

/// Sorted, deduplicated `(form, entry, tag set)` rows, written merged with [`merge_forms`].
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
    mut visit: impl FnMut(&FormRow) -> Result<(), E>,
) -> Result<u64, E> {
    let (a, b, strs) = (&f.forms[..], &f.link_forms[..], &f.strs);
    let (mut i, mut j, mut n) = (0, 0, 0u64);
    while i < a.len() || j < b.len() {
        let row = match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) => match x.cmp_key(y, strs) {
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

impl Forms {
    /// Visits each `(entry_id, form)` once, in `forms` table order, with the interned tag sets
    /// of its rows.
    pub fn for_each_pair<E>(
        &self,
        mut visit: impl FnMut(u32, &str, &[u32]) -> Result<(), E>,
    ) -> Result<(), E> {
        let strs = &self.strs;
        let mut cur: Option<FormRow> = None;
        let mut tag_ids: Vec<u32> = Vec::new();
        merge_forms(self, |r| {
            if let Some(c) = cur
                && (c.entry != r.entry || c.form(strs) != r.form(strs))
            {
                visit(c.entry, c.form(strs), &tag_ids)?;
                tag_ids.clear();
            }
            cur = Some(*r);
            tag_ids.push(r.tags);
            Ok(())
        })?;
        match cur {
            Some(c) => visit(c.entry, c.form(strs), &tag_ids),
            None => Ok(()),
        }
    }

    /// The `tagsets` and `taggroups` tables for these rows, with deterministic ids: tag sets
    /// in tag-string order, groups in the order of their (ascending) tag set id lists.
    pub fn tables(&self, tags: &TagInterner) -> FormTables {
        // Tag sets in use, sorted by their string.
        let mut used: Vec<u32> = Vec::new();
        let mut seen: HashSet<u32> = HashSet::new();
        merge_forms(self, |r| {
            if seen.insert(r.tags) {
                used.push(r.tags);
            }
            Ok::<_, ()>(())
        })
        .expect("cannot fail");
        drop(seen);
        used.sort_unstable_by(|&a, &b| tags.get(a).cmp(tags.get(b)));
        let tagset_of: HashMap<u32, u32> = used
            .iter()
            .enumerate()
            .map(|(i, &t)| (t, i as u32))
            .collect();

        // Distinct groups, then their ids in sorted order.
        let mut groups: HashMap<Box<[u32]>, u32> = HashMap::new();
        let mut buf: Vec<u32> = Vec::new();
        let mut n_rows = 0u64;
        self.for_each_pair(|_, _, tag_ids| {
            group_key(&tagset_of, tag_ids, &mut buf);
            if !groups.contains_key(&buf[..]) {
                groups.insert(buf.as_slice().into(), 0);
            }
            n_rows += 1;
            Ok::<_, ()>(())
        })
        .expect("cannot fail");
        let mut sorted: Vec<Box<[u32]>> = groups.keys().cloned().collect();
        sorted.sort_unstable();
        for (i, g) in sorted.iter().enumerate() {
            groups.insert(g.clone(), i as u32);
        }
        FormTables {
            tagsets: used,
            tagset_of,
            groups: sorted,
            group_of: groups,
            n_rows,
        }
    }
}

/// The ascending tag set ids of a group of interned tag sets, into `buf`.
fn group_key(tagset_of: &HashMap<u32, u32>, tag_ids: &[u32], buf: &mut Vec<u32>) {
    buf.clear();
    buf.extend(tag_ids.iter().map(|t| tagset_of[t]));
    buf.sort_unstable();
}

/// Ids of the compact `forms` layout (see `dict_core::schema`).
#[derive(Debug)]
pub(crate) struct FormTables {
    /// The interned tag set of each `tagsets` id, in id order.
    pub tagsets: Vec<u32>,
    /// Interned tag set -> `tagsets` id.
    tagset_of: HashMap<u32, u32>,
    /// The `tagsets` ids of each `taggroups` id, in id order.
    pub groups: Vec<Box<[u32]>>,
    group_of: HashMap<Box<[u32]>, u32>,
    /// Rows of the `forms` table (one per `(entry_id, form)`).
    pub n_rows: u64,
}

impl FormTables {
    /// The `taggroups` id of a `(form, entry)` with these interned tag sets. `buf` is scratch.
    pub fn group_id(&self, tag_ids: &[u32], buf: &mut Vec<u32>) -> u32 {
        group_key(&self.tagset_of, tag_ids, buf);
        self.group_of[&buf[..]]
    }
}
