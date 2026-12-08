//! OEWN relation rows, Moby Thesaurus attachment, and the final order and deduplication of every
//! English entry's relations (SPEC "Synonyms view").
//!
//! # OEWN (`source='oewn'`, `sense_id NULL`)
//! For each synset `s` of the entry's lemma group (in sense order), with the group label = the
//! synset definition and [`RelData::slot`] = the sense ordinal:
//! - `syn`: the other members of `s`;
//! - `similar`: the members of the `similar` and `also` synset targets of `s`, and the lemmas of
//!   the `also`/`similar` sense-relation targets of the entry's sense in `s`;
//! - `narrower`: the members of the `hyponym` targets;
//! - `sibling` (nouns only): the members of the other hyponyms of each `hypernym` target `h`,
//!   when `h` has at most [`SIBLING_CAP`] hyponyms;
//! - `broader`: the members of the `hypernym` targets;
//! - `ant`: the antonym targets of the entry's sense in `s`.
//!
//! `instance_hyponym`/`instance_hypernym` are never read (see [`crate::oewn`]). A member that
//! is not a term ([`crate::terms::not_a_term`]) gives no row
//! (`oewn.relations.skipped.not_a_term[.<rule>]`).
//!
//! # Moby (`source='moby'`, `kind='syn'`, `sense_id NULL`)
//! See [`attach_moby`].
//!
//! # Order and deduplication
//! See [`order_and_dedupe`].

use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};

use dict_core::fold;

use crate::moby::Moby;
use crate::oewn::Oewn;
use crate::store::{
    Counters, Interner, RelData, RelKind, RelSource, Store, UNATTACHED, bump, bump_by,
};
use crate::terms::{self, NOT_A_TERM_RULES};

/// A hypernym with more hyponyms than this gives no `sibling` rows.
pub(crate) const SIBLING_CAP: usize = 25;

/// Lowest score at which a Moby term attaches to a synset.
const MOBY_THRESHOLD: u32 = 2;

/// Bonus to a Moby term's score when it is itself in the synset's neighbourhood.
const IN_NEIGHBOURHOOD: u32 = 3;

/// Rows dropped because their term is not a term, by [`terms::not_a_term`] rule.
#[derive(Debug, Default)]
pub(crate) struct NotATerm([u64; NOT_A_TERM_RULES.len()]);

impl NotATerm {
    /// Whether `term` is a term; if not, counts it under its rule.
    pub fn check(&mut self, term: &str) -> bool {
        match terms::not_a_term(term) {
            None => true,
            Some(rule) => {
                self.add(rule);
                false
            }
        }
    }

    pub fn add(&mut self, rule: &str) {
        let i = NOT_A_TERM_RULES
            .iter()
            .position(|&r| r == rule)
            .expect("a known rule");
        self.0[i] += 1;
    }

    /// Adds the counts to `c`: the total under `key`, each rule under `key.<rule>`.
    pub fn count(&self, c: &mut Counters, key: &str) {
        bump_by(c, key, self.0.iter().sum());
        for (rule, n) in NOT_A_TERM_RULES.iter().zip(self.0) {
            bump_by(c, &format!("{key}.{rule}"), n);
        }
    }
}

/// What [`add_oewn`] leaves for [`attach_moby`].
pub(crate) struct OewnRows {
    /// The entry (staging index) of each OEWN lemma group, `None` if it has none.
    pub group_entry: Vec<Option<u32>>,
    /// [`Store::rel_labels`] id of each synset's definition (0: none).
    pub synset_label: Vec<u32>,
}

/// Adds the OEWN relation rows of every lemma group to its entry.
pub(crate) fn add_oewn(
    store: &mut Store,
    o: &Oewn,
    group_entry: &[Option<u32>],
    c: &mut Counters,
) -> OewnRows {
    let group_term: Vec<u32> = o
        .groups
        .iter()
        .map(|g| store.rel_terms.intern(&g.lemma))
        .collect();
    // The not-a-term rule each lemma breaks, if any.
    let group_bad: Vec<Option<&'static str>> = o
        .groups
        .iter()
        .map(|g| terms::not_a_term(&g.lemma))
        .collect();
    let synset_label: Vec<u32> = o
        .synsets
        .iter()
        .map(|s| {
            s.definition
                .as_deref()
                .map_or(0, |d| store.rel_labels.intern(d))
        })
        .collect();
    let mut n = 0u64;
    let mut bad = NotATerm::default();
    // The rows of one group, appended to the entry with an exact reservation (millions of rows:
    // no doubling slack).
    let mut rels: Vec<RelData> = Vec::new();
    for (gi, g) in o.groups.iter().enumerate() {
        let Some(idx) = group_entry[gi] else { continue };
        let noun = g.pos == "noun";
        rels.clear();
        for (k, s) in g.senses.iter().enumerate() {
            let syn = &o.synsets[s.synset as usize];
            let label = synset_label[s.synset as usize];
            let slot = slot_of(k);
            let mut push = |kind: RelKind, m: u32| {
                if m as usize == gi {
                    return;
                }
                if let Some(rule) = group_bad[m as usize] {
                    bad.add(rule);
                    return;
                }
                rels.push(RelData::new(
                    None,
                    label,
                    group_term[m as usize],
                    slot,
                    kind,
                    RelSource::Oewn,
                ));
            };
            let members = |t: u32| o.synsets[t as usize].members.iter().copied();
            for &m in &syn.members {
                push(RelKind::Synonym, m);
            }
            for m in syn.similar.iter().flat_map(|&t| members(t)) {
                push(RelKind::Similar, m);
            }
            for &m in &s.similar {
                push(RelKind::Similar, m);
            }
            for m in syn.hyponyms.iter().flat_map(|&t| members(t)) {
                push(RelKind::Narrower, m);
            }
            if noun {
                for &h in &syn.hypernyms {
                    let hyponyms = &o.synsets[h as usize].hyponyms;
                    if hyponyms.len() > SIBLING_CAP {
                        bump(c, "oewn.siblings.over_cap");
                        continue;
                    }
                    for m in hyponyms
                        .iter()
                        .filter(|&&t| t != s.synset)
                        .flat_map(|&t| members(t))
                    {
                        push(RelKind::Sibling, m);
                    }
                }
            }
            for m in syn.hypernyms.iter().flat_map(|&t| members(t)) {
                push(RelKind::Broader, m);
            }
            for &m in &s.antonyms {
                push(RelKind::Antonym, m);
            }
        }
        n += rels.len() as u64;
        append_exact(store, idx, &mut rels);
    }
    bump_by(c, "oewn.relation_rows_before_dedupe", n);
    bad.count(c, "oewn.relations.skipped.not_a_term");
    OewnRows {
        group_entry: group_entry.to_vec(),
        synset_label,
    }
}

/// Moves `rows` to the end of entry `idx`'s relations, growing them by exactly that much.
fn append_exact(store: &mut Store, idx: u32, rows: &mut Vec<RelData>) {
    if rows.is_empty() {
        return;
    }
    let rels = &mut store
        .entry_mut(idx)
        .en
        .get_or_insert_with(Box::default)
        .relations;
    rels.reserve_exact(rows.len());
    rels.append(rows);
}

/// Rank of a part of speech for ties between entries of one word: noun, verb, adj, adv, other.
fn pos_rank(pos: &str) -> u8 {
    match pos {
        "noun" => 0,
        "verb" => 1,
        "adj" => 2,
        "adv" => 3,
        _ => 4,
    }
}

/// The part of speech of an OEWN lemma group or an entry, as a bit of a part-of-speech set:
/// noun (kaikki's `name` included, as OEWN files proper nouns under nouns), verb, adj, adv.
/// Other parts of speech (`phrase`, `intj`, ...) have no synsets: 0.
fn pos_bit(pos: &str) -> u8 {
    match pos {
        "noun" | "name" => 1,
        "verb" => 2,
        "adj" => 4,
        "adv" => 8,
        _ => 0,
    }
}

/// The items of `all` (which fold alike) that are spelled exactly like the word (`exact`), if
/// any; else all of them.
fn exact_then_folded(all: &[u32], exact: impl Fn(u32) -> bool) -> Vec<u32> {
    let exact: Vec<u32> = all.iter().copied().filter(|&i| exact(i)).collect();
    if exact.is_empty() {
        all.to_vec()
    } else {
        exact
    }
}

/// A synset a Moby headword's terms can attach to.
#[derive(Clone, Copy)]
struct Candidate {
    /// OEWN lemma group of the headword it comes from.
    group: u32,
    /// Its sense ordinal in that group ([`RelData::slot`]).
    slot: u16,
    synset: u32,
    /// [`pos_bit`] of the group.
    pos: u8,
}

/// Moby overlap and endorsement against one headword `h` (SPEC "Row order"): `L(w)` is the
/// folded Moby list of `w` ([`Moby::list`]).
pub(crate) struct Overlap {
    /// `mark[f] == stamp`: the fold `f` is in `L(h)`.
    mark: Vec<u32>,
    stamp: u32,
    /// Moby fold id of `h`, if any Moby word folds like it.
    head: Option<u32>,
    /// `|L(h)|`.
    len: usize,
}

impl Overlap {
    pub fn new(moby: &Moby) -> Self {
        Self {
            mark: vec![0; moby.n_folds()],
            stamp: 0,
            head: None,
            len: 0,
        }
    }

    /// Makes `h` (its Moby fold id, `None` if it is no Moby word) the headword.
    pub fn set_head(&mut self, moby: &Moby, h: Option<u32>) {
        if self.stamp == u32::MAX {
            self.mark.fill(0);
            self.stamp = 0;
        }
        self.stamp += 1;
        self.head = h;
        let l = h.map_or(&[][..], |h| moby.list(h));
        for &y in l {
            self.mark[y as usize] = self.stamp;
        }
        self.len = l.len();
    }

    /// `|L(h) ∩ L(x)| / sqrt(|L(h)|·|L(x)|)`, 0 if either list is empty.
    pub fn overlap(&self, moby: &Moby, x: u32) -> f64 {
        let lx = moby.list(x);
        if self.len == 0 || lx.is_empty() {
            return 0.0;
        }
        let n = lx
            .iter()
            .filter(|&&y| self.mark[y as usize] == self.stamp)
            .count();
        n as f64 / ((self.len * lx.len()) as f64).sqrt()
    }

    /// Whether `x` is "endorsed by Moby": `x ∈ L(h)` or `h ∈ L(x)`.
    pub fn endorsed(&self, moby: &Moby, x: u32) -> bool {
        self.mark[x as usize] == self.stamp
            || self
                .head
                .is_some_and(|h| moby.list(x).binary_search(&h).is_ok())
    }
}

/// Attaches the Moby Thesaurus to the English entries (SPEC "Synonyms view").
///
/// Words are compared by fold: a Moby headword's OEWN lemma groups and `en` entries are those
/// whose lemma/word is spelled exactly like it, or, if there are none, those that fold alike.
///
/// A Moby term `x` is a *known word* if some OEWN lemma or `en` entry folds like it; its parts
/// of speech are theirs ([`pos_bit`]: noun, verb, adj, adv). A known word with none of these
/// (only `phrase`, `intj`, ...) is treated like an unknown word.
///
/// For a headword `h`, the candidate synsets are the synsets of its lemma groups (any part of
/// speech). Groups are taken by their entry's sense count (most first), ties noun, verb, adj,
/// adv; synsets in the group's sense order; a synset already taken through another group is
/// skipped. This order is the "entry's sense order" that breaks score ties.
/// - `N(s)`: the members of `s` and of its `similar`, `also`, `hyponym` and `hypernym`
///   targets, without `h` (folded).
/// - `score(x, s)`: the number of words `n` in `N(s)` whose own Moby list contains `x`, plus 3
///   if `x` is itself in `N(s)`.
/// - For a known word `x`, only the candidates of a part of speech `x` has count.
/// - Each term `x` of `h` goes to the counting candidate with the highest score if it is at
///   least 2 (the first candidate on ties): a `syn` row labelled with the synset definition, on
///   the synset's group entry, with the synset's sense ordinal as slot. Attached terms of one
///   synset are ordered: offensive last, then by score (highest first), then Moby overlap with
///   `h` ([`Overlap`], highest first), then Moby order.
/// - The others are unattached, with no label and slot [`UNATTACHED`]. Each goes to the
///   headword's `en` entry with the most senses among those of a part of speech `x` has, or,
///   if `x` is unknown or none has, among all of them; ties noun, verb, adj, adv, other, then
///   the lowest etymology number, then the lowest entry id (the final id order: fold, word,
///   pos). An entry's unattached terms are ordered: offensive last, then those whose part of
///   speech does not match the entry (known words, entries of a noun/verb/adj/adv), then by
///   overlap, then Moby order.
/// - A term that is not a term ([`terms::not_a_term`]) gives no row
///   (`moby.terms.skipped_not_a_term[.<rule>]`).
/// - A headword with no `en` entry is skipped (`moby.headwords.skipped_no_entry`, its terms
///   `moby.terms.skipped`).
///
/// Counters: `moby.terms.attached`, `moby.terms.unattached` (before deduplication).
pub(crate) fn attach_moby(
    store: &mut Store,
    oewn: Option<(&Oewn, &OewnRows)>,
    moby: &Moby,
    c: &mut Counters,
) {
    let n_folds = moby.n_folds();
    let fold_id = |s: &str| moby.fold_id(&fold(s));

    // Parts of speech of every Moby word that is a known word.
    let mut pos_mask: Vec<u8> = vec![0; n_folds];
    // Lemma groups by Moby fold id (headwords only), and each group's fold id.
    let mut group_fold: Vec<Option<u32>> = Vec::new();
    let mut groups_by_fold: HashMap<u32, Vec<u32>> = HashMap::new();
    if let Some((o, rows)) = oewn {
        group_fold = o.groups.iter().map(|g| fold_id(&g.lemma)).collect();
        for (gi, f) in group_fold.iter().enumerate() {
            let Some(f) = *f else { continue };
            pos_mask[f as usize] |= pos_bit(o.groups[gi].pos);
            if rows.group_entry[gi].is_some() && !moby.heads_of_fold(f).is_empty() {
                groups_by_fold.entry(f).or_default().push(gi as u32);
            }
        }
    }
    // `en` entries by the Moby fold id of their word (headwords only).
    let mut entries_by_fold: HashMap<u32, Vec<u32>> = HashMap::new();
    for (i, e) in store.entries().iter().enumerate() {
        if e.lang != crate::en::LANG || e.dropped {
            continue;
        }
        if let Some(f) = fold_id(&e.word) {
            pos_mask[f as usize] |= pos_bit(&e.pos);
            if !moby.heads_of_fold(f).is_empty() {
                entries_by_fold.entry(f).or_default().push(i as u32);
            }
        }
    }

    // Moby term id -> rel term id, interned on first use.
    let mut rel_term: Vec<u32> = vec![u32::MAX; moby.n_terms()];
    // Scratch, indexed by fold id.
    let mut cnt: Vec<u32> = vec![0; n_folds];
    let mut seen_n: Vec<u32> = vec![0; n_folds];
    let mut in_list: Vec<u32> = vec![0; n_folds];
    let mut n_stamp = 0u32;
    let mut touched: Vec<u32> = Vec::new();
    let mut ov = Overlap::new(moby);
    // The rows of one headword, `(entry, row)`, and one entry's share of them.
    let mut out: Vec<(u32, RelData)> = Vec::new();
    let mut batch: Vec<RelData> = Vec::new();
    let mut neigh: Vec<u32> = Vec::new();
    let (mut attached, mut unattached, mut skipped, mut skipped_terms) = (0u64, 0u64, 0u64, 0u64);
    let mut bad = NotATerm::default();

    for (hi, head) in moby.heads.iter().enumerate() {
        let word = moby.term(head.term);
        let hf = moby.term_fold(head.term);
        let entries = store.entries();
        let es = entries_by_fold.get(&hf).map_or(&[][..], Vec::as_slice);
        let mut es = exact_then_folded(es, |i| *entries[i as usize].word == *word);
        if es.is_empty() {
            skipped += 1;
            skipped_terms += head.list.len() as u64;
            continue;
        }
        // The headword's entries, best target for unattached terms first.
        es.sort_by_cached_key(|&i| {
            let e = &entries[i as usize];
            (
                Reverse(e.senses.len()),
                pos_rank(&e.pos),
                e.etym_no,
                fold(&e.word),
                e.word.clone(),
                e.pos.clone(),
                i,
            )
        });

        // Candidate synsets, in tie-break order.
        let mut cands: Vec<Candidate> = Vec::new();
        if let Some((o, rows)) = oewn {
            let gs = groups_by_fold.get(&hf).map_or(&[][..], Vec::as_slice);
            let mut gs = exact_then_folded(gs, |g| *o.groups[g as usize].lemma == *word);
            let senses = |g: u32| {
                rows.group_entry[g as usize].map_or(0, |e| entries[e as usize].senses.len())
            };
            gs.sort_by_key(|&g| (Reverse(senses(g)), pos_rank(o.groups[g as usize].pos), g));
            let mut taken: HashSet<u32> = HashSet::new();
            for g in gs {
                let pos = pos_bit(o.groups[g as usize].pos);
                for (k, s) in o.groups[g as usize].senses.iter().enumerate() {
                    if taken.insert(s.synset) {
                        cands.push(Candidate {
                            group: g,
                            slot: slot_of(k),
                            synset: s.synset,
                            pos,
                        });
                    }
                }
            }
        }

        // Parts of speech of each term (0: unknown).
        let x_pos: Vec<u8> = head
            .list
            .iter()
            .map(|&x| pos_mask[moby.term_fold(x) as usize])
            .collect();
        // best[i]: (score, candidate) of the i-th term of the list.
        let mut best: Vec<(u32, u32)> = vec![(0, u32::MAX); head.list.len()];
        if let Some((o, _)) = oewn
            && !cands.is_empty()
        {
            let stamp = hi as u32 + 1;
            for &f in head.folds.iter() {
                in_list[f as usize] = stamp;
            }
            for (ci, cand) in cands.iter().enumerate() {
                let syn = &o.synsets[cand.synset as usize];
                neigh.clear();
                let targets = std::iter::once(cand.synset)
                    .chain(syn.similar.iter().copied())
                    .chain(syn.hyponyms.iter().copied())
                    .chain(syn.hypernyms.iter().copied());
                for t in targets {
                    for &m in &o.synsets[t as usize].members {
                        if let Some(f) = group_fold[m as usize]
                            && f != hf
                        {
                            neigh.push(f);
                        }
                    }
                }
                neigh.sort_unstable();
                neigh.dedup();
                for &n in &neigh {
                    n_stamp = n_stamp.wrapping_add(1);
                    for &h2 in moby.heads_of_fold(n) {
                        for &y in moby.heads[h2 as usize].folds.iter() {
                            let y = y as usize;
                            if in_list[y] == stamp && seen_n[y] != n_stamp {
                                seen_n[y] = n_stamp;
                                if cnt[y] == 0 {
                                    touched.push(y as u32);
                                }
                                cnt[y] += 1;
                            }
                        }
                    }
                }
                for (i, &x) in head.list.iter().enumerate() {
                    if x_pos[i] != 0 && x_pos[i] & cand.pos == 0 {
                        continue;
                    }
                    let xf = moby.term_fold(x);
                    let mut score = cnt[xf as usize];
                    if neigh.binary_search(&xf).is_ok() {
                        score += IN_NEIGHBOURHOOD;
                    }
                    if score > best[i].0 {
                        best[i] = (score, ci as u32);
                    }
                }
                for &y in &touched {
                    cnt[y as usize] = 0;
                }
                touched.clear();
            }
        }

        let mut rel = |t: u32, store: &mut Store| {
            let r = &mut rel_term[t as usize];
            if *r == u32::MAX {
                *r = store.rel_terms.intern(moby.term(t));
            }
            *r
        };

        ov.set_head(moby, Some(hf));
        // Per term: whether it is a term, offensive, overlap.
        let ok: Vec<bool> = head.list.iter().map(|&x| bad.check(moby.term(x))).collect();
        let offensive = |i: usize| moby.is_offensive(moby.term_fold(head.list[i]));
        let overlap: Vec<f64> = head
            .list
            .iter()
            .map(|&x| ov.overlap(moby, moby.term_fold(x)))
            .collect();

        out.clear();
        // Attached terms: by candidate, then offensive last, score (highest first), overlap
        // (highest first), Moby order.
        let mut att: Vec<usize> = (0..head.list.len())
            .filter(|&i| ok[i] && best[i].0 >= MOBY_THRESHOLD)
            .collect();
        att.sort_by(|&a, &b| {
            best[a]
                .1
                .cmp(&best[b].1)
                .then(offensive(a).cmp(&offensive(b)))
                .then(best[b].0.cmp(&best[a].0))
                .then(overlap[b].total_cmp(&overlap[a]))
                .then(a.cmp(&b))
        });
        if let Some((_, rows)) = oewn {
            for &i in &att {
                let cand = cands[best[i].1 as usize];
                let entry = rows.group_entry[cand.group as usize].expect("candidates have entries");
                let term = rel(head.list[i], store);
                let label = rows.synset_label[cand.synset as usize];
                out.push((entry, moby_row(label, term, cand.slot)));
                attached += 1;
            }
        }

        // Unattached terms: each on its entry (see above); per entry, offensive last, then
        // part-of-speech mismatches last, then overlap (highest first), then Moby order.
        let entries = store.entries();
        let entry_pos = |e: u32| pos_bit(&entries[e as usize].pos);
        let mut un: Vec<(u32, bool, bool, usize)> = Vec::new();
        for i in 0..head.list.len() {
            if !ok[i] || best[i].0 >= MOBY_THRESHOLD {
                continue;
            }
            let xp = x_pos[i];
            let target = es
                .iter()
                .copied()
                .find(|&e| entry_pos(e) & xp != 0)
                .unwrap_or(es[0]);
            let ep = entry_pos(target);
            let mismatch = xp != 0 && ep != 0 && xp & ep == 0;
            un.push((target, offensive(i), mismatch, i));
        }
        un.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
                .then(overlap[b.3].total_cmp(&overlap[a.3]))
                .then(a.3.cmp(&b.3))
        });
        for (target, _, _, i) in un {
            let term = rel(head.list[i], store);
            out.push((target, moby_row(0, term, UNATTACHED)));
            unattached += 1;
        }
        // Per entry, in the order above.
        out.sort_by_key(|(e, _)| *e);
        for chunk in out.chunk_by(|a, b| a.0 == b.0) {
            batch.clear();
            batch.extend(chunk.iter().map(|(_, r)| *r));
            append_exact(store, chunk[0].0, &mut batch);
        }
    }
    bump_by(c, "moby.terms.attached", attached);
    bump_by(c, "moby.terms.unattached", unattached);
    bump_by(c, "moby.headwords.skipped_no_entry", skipped);
    bump_by(c, "moby.terms.skipped", skipped_terms);
    bad.count(c, "moby.terms.skipped_not_a_term");
}

fn moby_row(label: u32, term: u32, slot: u16) -> RelData {
    RelData::new(None, label, term, slot, RelKind::Synonym, RelSource::Moby)
}

/// [`RelData::slot`] of the `k`-th sense of a lemma group.
fn slot_of(k: usize) -> u16 {
    u16::try_from(k)
        .ok()
        .filter(|&s| s != UNATTACHED)
        .expect("fewer than 65535 senses in an OEWN lemma group")
}

/// What [`order_and_dedupe`] needs to know of every relation term, by term id.
pub(crate) struct TermInfo {
    /// The fold, as the id of the folded string in the term interner (equal ids: equal folds).
    /// Folds that are not terms themselves are interned (never written: only row terms are).
    fold: Vec<u32>,
    /// The spelling-variant key ([`terms::variant_key`]), as an id into `variants`.
    variant: Vec<u32>,
    variants: HashMap<Box<str>, u32>,
    /// The Moby fold id ([`Moby::fold_id`]), `u32::MAX` if no Moby word folds like it.
    moby: Vec<u32>,
    offensive: Vec<bool>,
}

impl TermInfo {
    pub fn new(terms: &mut Interner, moby: Option<&Moby>) -> Self {
        let n = terms.len() as u32;
        let mut info = Self {
            fold: Vec::with_capacity(n as usize),
            variant: Vec::with_capacity(n as usize),
            variants: HashMap::new(),
            moby: Vec::with_capacity(n as usize),
            offensive: Vec::with_capacity(n as usize),
        };
        for t in 0..n {
            let f = fold(terms.get(t));
            let id = if f == terms.get(t) {
                t
            } else {
                terms.intern(&f)
            };
            info.fold.push(id);
            let v = info.variant_id(&f);
            info.variant.push(v);
            info.moby
                .push(moby.and_then(|m| m.fold_id(&f)).unwrap_or(u32::MAX));
            info.offensive.push(crate::offensive::is_offensive(&f));
        }
        info
    }

    fn variant_id(&mut self, folded: &str) -> u32 {
        let key = terms::variant_key(folded);
        let next = self.variants.len() as u32;
        *self.variants.entry(key.into_boxed_str()).or_insert(next)
    }

    /// The variant id of an already folded word, if some term has its key.
    fn variant_of(&self, folded: &str) -> Option<u32> {
        self.variants
            .get(terms::variant_key(folded).as_str())
            .copied()
    }

    fn moby_fold(&self, term: u32) -> Option<u32> {
        Some(self.moby[term as usize]).filter(|&m| m != u32::MAX)
    }
}

/// Everything [`order_and_dedupe`] reads, plus its scratch.
pub(crate) struct OrderCx<'a> {
    pub terms: &'a Interner,
    pub info: &'a TermInfo,
    pub moby: Option<(&'a Moby, Overlap)>,
}

impl<'a> OrderCx<'a> {
    pub fn new(terms: &'a Interner, info: &'a TermInfo, moby: Option<&'a Moby>) -> Self {
        Self {
            terms,
            info,
            moby: moby.map(|m| (m, Overlap::new(m))),
        }
    }
}

/// Meaning group of a row in the base order: sense-attached rows (by sense), Wiktionary label
/// groups (by first appearance), OEWN synset groups (by sense order, with their attached Moby
/// rows), then the unlabelled Wiktionary group, then the unattached Moby group.
type Group = (u8, u32);

/// [`Group`] class of the unlabelled Wiktionary group.
const UNLABELLED_WIKT: u8 = 3;
/// [`Group`] class of the unattached Moby group.
const UNATTACHED_MOBY: u8 = 4;

fn meaning_group(r: &RelData, wikt_labels: &mut Vec<u32>) -> Group {
    if let Some(s) = r.sense() {
        return (0, s);
    }
    match r.source {
        RelSource::Wiktionary if r.label == 0 => (UNLABELLED_WIKT, 0),
        RelSource::Wiktionary => {
            let i = match wikt_labels.iter().position(|&l| l == r.label) {
                Some(i) => i,
                None => {
                    wikt_labels.push(r.label);
                    wikt_labels.len() - 1
                }
            };
            (1, i as u32)
        }
        RelSource::Moby if r.slot == UNATTACHED => (UNATTACHED_MOBY, 0),
        RelSource::Oewn | RelSource::Moby => (2, u32::from(r.slot)),
    }
}

/// Kind precedence within a meaning group: `syn` (oewn, wikt) > `similar` > `narrower` > `syn`
/// (moby, attached) > `sibling` > `broader` > `related`; antonyms last.
fn kind_rank(kind: RelKind, source: RelSource) -> u8 {
    match (kind, source) {
        (RelKind::Synonym, RelSource::Moby) => 3,
        (RelKind::Synonym, _) => 0,
        (RelKind::Similar, _) => 1,
        (RelKind::Narrower, _) => 2,
        (RelKind::Sibling, _) => 4,
        (RelKind::Broader, _) => 5,
        (RelKind::Related, _) => 6,
        (RelKind::Antonym, _) => 7,
    }
}

/// [`kind_rank`] of attached Moby rows.
const MOBY_RANK: u8 = 3;

fn source_rank(source: RelSource) -> u8 {
    match source {
        RelSource::Oewn => 0,
        RelSource::Wiktionary => 1,
        RelSource::Moby => 2,
    }
}

/// Least [`core_size`] of a meaning group in the first set.
const CORE: usize = 3;

/// The core size of a meaning group: its Wiktionary and OEWN terms (not Moby) in the Synonyms
/// (`syn`, `similar`) and More specific (`narrower`) tiers.
fn core_size(rows: &[(Group, u8, RelData)]) -> usize {
    rows.iter()
        .filter(|k| {
            k.2.source != RelSource::Moby
                && matches!(
                    k.2.kind,
                    RelKind::Synonym | RelKind::Similar | RelKind::Narrower
                )
        })
        .count()
}

/// Puts one entry's relation rows in display order and deduplicates them (SPEC "Synonyms
/// view", "Deduplication" and "Row order"). `word` is the entry's headword.
///
/// 1. **Base order:** meaning group ([`meaning_group`]), then kind ([`kind_rank`]), then source
///    (oewn, wikt, moby), then the order the rows were added in.
/// 2. **Deduplication,** on the base order, by spelling-variant key ([`terms::variant_key`]
///    of the fold): a row is dropped if its term has the headword's key, or the key of a row
///    that wins over it: a row in a meaning group wins over a row in an unlabelled group (the
///    unlabelled Wiktionary group, the unattached Moby group); otherwise the earlier row wins.
///    Antonyms are deduplicated separately from the other kinds. Counted under
///    `en.relations.duplicates_removed` and `en.relations.self_removed`; those where the
///    spellings differ (not only by fold) also under `en.relations.variant_duplicates_removed`.
/// 3. **Groups:** meaning groups with a [`core_size`] of at least [`CORE`], then the others,
///    each set in base order; then the unlabelled Wiktionary group, then the unattached Moby
///    group.
/// 4. **Terms:** within a group, each run of one [`kind_rank`] (a tier, or one block of the
///    Synonyms tier) is stably sorted by: offensive last; compounds of the headword last (the
///    folded term contains the folded headword and is longer), only in the unlabelled
///    Wiktionary group and in Related tiers, never for antonyms; endorsed by Moby first
///    ([`Overlap::endorsed`]); Moby overlap, highest first ([`Overlap::overlap`]); base order.
///    Attached Moby blocks and the unattached Moby group keep the order [`attach_moby`] gave
///    them.
pub(crate) fn order_and_dedupe(
    rels: &mut Vec<RelData>,
    word: &str,
    cx: &mut OrderCx,
    c: &mut Counters,
) {
    if rels.is_empty() {
        return;
    }
    let info = cx.info;
    let head_fold = fold(word);
    let head_variant = info.variant_of(&head_fold);
    let mut wikt_labels: Vec<u32> = Vec::new();
    let mut keyed: Vec<(Group, u8, u8, RelData)> = rels
        .iter()
        .map(|r| {
            (
                meaning_group(r, &mut wikt_labels),
                kind_rank(r.kind, r.source),
                source_rank(r.source),
                *r,
            )
        })
        .collect();
    // Stable: rows with equal keys keep the order they were added in.
    keyed.sort_by_key(|k| (k.0, k.1, k.2));

    // 2. Deduplication. Seen variant key -> fold id of its first spelling.
    let mut syn_seen: HashMap<u32, u32> = HashMap::new();
    let mut ant_seen: HashMap<u32, u32> = HashMap::new();
    let (mut dup, mut own, mut variant) = (0u64, 0u64, 0u64);
    let mut keep = vec![false; keyed.len()];
    // Rows of meaning groups first, then those of unlabelled groups; each pass in row order.
    for unlabelled_pass in [false, true] {
        for (i, (group, _, _, r)) in keyed.iter().enumerate() {
            if (group.0 >= UNLABELLED_WIKT) != unlabelled_pass {
                continue;
            }
            let v = info.variant[r.term as usize];
            let f = info.fold[r.term as usize];
            if Some(v) == head_variant {
                own += 1;
                if cx.terms.get(f) != head_fold {
                    variant += 1;
                }
                continue;
            }
            let seen = if r.kind == RelKind::Antonym {
                &mut ant_seen
            } else {
                &mut syn_seen
            };
            match seen.get(&v) {
                None => {
                    seen.insert(v, f);
                    keep[i] = true;
                }
                Some(&first) => {
                    dup += 1;
                    if first != f {
                        variant += 1;
                    }
                }
            }
        }
    }
    let kept: Vec<(Group, u8, RelData)> = keyed
        .into_iter()
        .zip(keep)
        .filter_map(|((g, k, _, r), keep)| keep.then_some((g, k, r)))
        .collect();
    bump_by(c, "en.relations.duplicates_removed", dup);
    bump_by(c, "en.relations.self_removed", own);
    bump_by(c, "en.relations.variant_duplicates_removed", variant);

    // 3. Groups: (class, start, end) runs of one group.
    let mut runs: Vec<(u8, usize, usize)> = Vec::new();
    for (start, chunk) in chunk_starts(&kept, |a, b| a.0 == b.0) {
        let g = chunk[0].0;
        let class = if g.0 >= UNLABELLED_WIKT {
            g.0
        } else {
            u8::from(core_size(chunk) < CORE)
        };
        runs.push((class, start, start + chunk.len()));
    }
    runs.sort_by_key(|r| r.0);

    // 4. Terms within tiers.
    if let Some((m, ov)) = cx.moby.as_mut() {
        ov.set_head(m, m.fold_id(&head_fold));
    }
    rels.clear();
    let mut block: Vec<(TermKey, RelData)> = Vec::new();
    for &(class, start, end) in &runs {
        for (_, tier) in chunk_starts(&kept[start..end], |a, b| a.1 == b.1) {
            let kind_rank = tier[0].1;
            if class == UNATTACHED_MOBY || kind_rank == MOBY_RANK || tier.len() < 2 {
                rels.extend(tier.iter().map(|k| k.2));
                continue;
            }
            block.clear();
            for &(_, _, r) in tier {
                let compound = r.kind != RelKind::Antonym
                    && (class == UNLABELLED_WIKT || r.kind == RelKind::Related)
                    && {
                        let f = cx.terms.get(info.fold[r.term as usize]);
                        f.len() > head_fold.len() && f.contains(head_fold.as_str())
                    };
                let (endorsed, overlap) = match (cx.moby.as_ref(), info.moby_fold(r.term)) {
                    (Some((m, ov)), Some(x)) => (ov.endorsed(m, x), ov.overlap(m, x)),
                    _ => (false, 0.0),
                };
                let key = TermKey {
                    offensive: info.offensive[r.term as usize],
                    compound,
                    endorsed,
                    overlap,
                };
                block.push((key, r));
            }
            block.sort_by(|a, b| a.0.cmp(&b.0));
            rels.extend(block.iter().map(|b| b.1));
        }
    }
    rels.shrink_to_fit();
}

/// The sort key of a term within a tier (stable sort: ties keep the base order).
#[derive(Debug, Clone, Copy)]
struct TermKey {
    offensive: bool,
    compound: bool,
    endorsed: bool,
    overlap: f64,
}

impl TermKey {
    fn cmp(&self, o: &Self) -> Ordering {
        self.offensive
            .cmp(&o.offensive)
            .then(self.compound.cmp(&o.compound))
            .then(o.endorsed.cmp(&self.endorsed))
            .then(o.overlap.total_cmp(&self.overlap))
    }
}

/// The runs of `items` that `same` groups (like `chunk_by`), each with its start index.
fn chunk_starts<T>(
    items: &[T],
    same: impl FnMut(&T, &T) -> bool,
) -> impl Iterator<Item = (usize, &[T])> {
    items.chunk_by(same).scan(0, |start, chunk| {
        let s = *start;
        *start += chunk.len();
        Some((s, chunk))
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    use super::*;

    fn row(
        term: u32,
        kind: RelKind,
        source: RelSource,
        sense: Option<u32>,
        label: u32,
        slot: u16,
    ) -> RelData {
        RelData::new(sense, label, term, slot, kind, source)
    }

    fn interner(words: &[&str]) -> Interner {
        let mut t = Interner::default();
        for w in words {
            t.intern(w);
        }
        t
    }

    /// Terms: 1 dog, 2 Hound, 3 hound, 4 cur, 5 wolf, 6 cat, 7 Dog.
    fn terms() -> Interner {
        interner(&["dog", "Hound", "hound", "cur", "wolf", "cat", "Dog"])
    }

    fn moby(text: &str) -> Moby {
        crate::moby::parse(
            text.as_bytes(),
            Path::new("m.txt"),
            &mut Counters::new(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    /// Orders `rels` for headword `word`; returns the terms in the new order and the counters.
    fn order(t: &mut Interner, m: Option<&Moby>, word: &str, rels: &mut Vec<RelData>) -> Counters {
        let info = TermInfo::new(t, m);
        let mut cx = OrderCx::new(t, &info, m);
        let mut c = Counters::new();
        order_and_dedupe(rels, word, &mut cx, &mut c);
        c
    }

    fn got<'a>(t: &'a Interner, rels: &[RelData]) -> Vec<(&'a str, RelKind, RelSource)> {
        rels.iter()
            .map(|r| (t.get(r.term), r.kind, r.source))
            .collect()
    }

    fn names<'a>(t: &'a Interner, rels: &[RelData]) -> Vec<&'a str> {
        rels.iter().map(|r| t.get(r.term)).collect()
    }

    #[test]
    fn order_follows_groups_kinds_and_sources() {
        use RelKind::*;
        use RelSource::*;
        let mut t = terms();
        let mut rels = vec![
            row(4, Synonym, Moby, None, 0, UNATTACHED),
            row(5, Broader, Oewn, None, 9, 1),
            row(6, Sibling, Oewn, None, 8, 0),
            row(2, Synonym, Moby, None, 8, 0),
            row(3, Synonym, Oewn, None, 8, 0),
            row(5, Related, Wiktionary, None, 7, 0),
            row(6, Antonym, Wiktionary, Some(1), 0, 0),
            row(4, Narrower, Wiktionary, Some(0), 0, 0),
            row(1, Synonym, Oewn, None, 8, 0),
            row(7, Antonym, Oewn, None, 8, 0),
        ];
        let c = order(&mut t, None, "DOG", &mut rels);
        assert_eq!(
            got(&t, &rels),
            [
                // Sense-attached groups, by sense.
                ("cur", Narrower, Wiktionary),
                ("cat", Antonym, Wiktionary),
                // Wiktionary label group.
                ("wolf", Related, Wiktionary),
                // OEWN synset 0: oewn syn, then (moby `Hound` is a duplicate of `hound`)
                // sibling `cat` (not a duplicate of the antonym `cat`).
                ("hound", Synonym, Oewn),
                ("cat", Sibling, Oewn),
                // Synset 1: broader `wolf` already listed as related.
                // Unattached Moby: `cur` already listed.
            ]
        );
        // dog and Dog (the headword) are dropped, the antonym `Dog` too.
        assert_eq!(c["en.relations.self_removed"], 2);
        assert_eq!(c["en.relations.duplicates_removed"], 3);
        assert_eq!(c["en.relations.variant_duplicates_removed"], 0);
    }

    #[test]
    fn antonyms_are_deduplicated_separately() {
        use RelKind::*;
        use RelSource::*;
        let mut t = terms();
        let mut rels = vec![
            row(4, Antonym, Oewn, None, 8, 0),
            row(4, Synonym, Oewn, None, 8, 0),
            row(4, Antonym, Wiktionary, None, 0, 0),
        ];
        order(&mut t, None, "x", &mut rels);
        // The unlabelled Wiktionary antonym loses to the synset's antonym; the synonym `cur`
        // is deduplicated separately.
        assert_eq!(
            got(&t, &rels),
            [("cur", Synonym, Oewn), ("cur", Antonym, Oewn)]
        );
    }

    #[test]
    fn meaning_groups_beat_unlabelled_groups() {
        use RelKind::*;
        use RelSource::*;
        let mut t = terms();
        let mut rels = vec![
            // Unlabelled Wiktionary group: hound, cur, wolf.
            row(3, Narrower, Wiktionary, None, 0, 0),
            row(4, Narrower, Wiktionary, None, 0, 0),
            row(5, Narrower, Wiktionary, None, 0, 0),
            // Synset 0 lists `Hound` (attached Moby); synset 1 lists `cat`.
            row(2, Synonym, Moby, None, 8, 0),
            row(6, Synonym, Oewn, None, 9, 1),
            // Unattached Moby: cat and wolf. `wolf` is also in the unlabelled Wiktionary group,
            // which comes first.
            row(6, Synonym, Moby, None, 0, UNATTACHED),
            row(5, Synonym, Moby, None, 0, UNATTACHED),
            // A labelled Wiktionary group is a meaning group: it takes `cur`.
            row(4, Related, Wiktionary, None, 7, 0),
        ];
        let c = order(&mut t, None, "x", &mut rels);
        assert_eq!(
            got(&t, &rels),
            [
                // Labelled Wiktionary group.
                ("cur", Related, Wiktionary),
                ("Hound", Synonym, Moby),
                ("cat", Synonym, Oewn),
                // The unlabelled Wiktionary group comes after every meaning group: hound and
                // cur are in meaning groups, so they are dropped here.
                ("wolf", Narrower, Wiktionary),
                // Unattached Moby: cat is in synset 1, wolf in the unlabelled group.
            ]
        );
        assert_eq!(c["en.relations.duplicates_removed"], 4);
    }

    #[test]
    fn spelling_variants_and_diacritics_are_duplicates() {
        use RelKind::*;
        use RelSource::*;
        let mut t = interner(&[
            "jewellery",
            "jewelry",
            "odour",
            "odor",
            "post-mortem",
            "postmortem",
            "optimise",
            "optimize",
            "centre",
            "center",
            "encyclopaedia",
            "encyclopedia",
            "señora",
            "senora",
            "Café",
            "cafe",
        ]);
        let mut rels: Vec<RelData> = (1..=16)
            .map(|i| row(i, Synonym, Oewn, None, 8, 0))
            .collect();
        let c = order(&mut t, None, "cafe", &mut rels);
        // The first spelling in row order is kept; `Café` and `cafe` fold like the headword.
        assert_eq!(
            names(&t, &rels),
            [
                "jewellery",
                "odour",
                "post-mortem",
                "optimise",
                "centre",
                "encyclopaedia",
                "señora"
            ]
        );
        assert_eq!(c["en.relations.duplicates_removed"], 7);
        assert_eq!(c["en.relations.self_removed"], 2);
        // All but senora (same fold as señora) are spelling variants; Café is one of the
        // headword `cafe` by fold only.
        assert_eq!(c["en.relations.variant_duplicates_removed"], 6);

        // A variant of the headword is the headword.
        let mut t = interner(&["color", "hue"]);
        let mut rels = vec![
            row(1, Synonym, Oewn, None, 8, 0),
            row(2, Synonym, Oewn, None, 8, 0),
        ];
        let c = order(&mut t, None, "colour", &mut rels);
        assert_eq!(names(&t, &rels), ["hue"]);
        assert_eq!(c["en.relations.self_removed"], 1);
    }

    #[test]
    fn groups_with_a_core_of_three_come_first() {
        use RelKind::*;
        use RelSource::*;
        // Term ids 1..=45: w01..w45.
        let words: Vec<String> = (1..=45).map(|i| format!("w{i:02}")).collect();
        let refs: Vec<&str> = words.iter().map(String::as_str).collect();
        let mut t = interner(&refs);
        let mut rels = Vec::new();
        // Unlabelled Wiktionary group: 12 terms, still after every meaning group.
        for i in 1..=12 {
            rels.push(row(i, Narrower, Wiktionary, None, 0, 0));
        }
        // Sense 0: core 2 (syn, narrower); related and antonym rows are not core.
        rels.push(row(13, Synonym, Wiktionary, Some(0), 0, 0));
        rels.push(row(14, Narrower, Wiktionary, Some(0), 0, 0));
        rels.push(row(15, Related, Wiktionary, Some(0), 0, 0));
        rels.push(row(16, Antonym, Wiktionary, Some(0), 0, 0));
        // Synset 0: core 3 (syn, similar, narrower), and a broader row.
        rels.push(row(17, Synonym, Oewn, None, 8, 0));
        rels.push(row(18, Similar, Oewn, None, 8, 0));
        rels.push(row(19, Narrower, Oewn, None, 8, 0));
        rels.push(row(20, Broader, Oewn, None, 8, 0));
        // Synset 1: core 1; 6 attached Moby terms and 3 siblings do not count.
        rels.push(row(21, Synonym, Oewn, None, 9, 1));
        for i in 22..=27 {
            rels.push(row(i, Synonym, Moby, None, 9, 1));
        }
        for i in 28..=30 {
            rels.push(row(i, Sibling, Oewn, None, 9, 1));
        }
        // Synset 2: core 10, in the same set as synset 0.
        for i in 31..=40 {
            rels.push(row(i, Narrower, Oewn, None, 7, 2));
        }
        // Unattached Moby.
        rels.push(row(41, Synonym, Moby, None, 0, UNATTACHED));
        order(&mut t, None, "x", &mut rels);
        // One (sense, label, slot) per group, in display order.
        let mut groups: Vec<(Option<u32>, u32, u16)> = Vec::new();
        for r in &rels {
            let g = (r.sense(), r.label, r.slot);
            if groups.last() != Some(&g) {
                groups.push(g);
            }
        }
        assert_eq!(
            groups,
            [
                // Core 3 or more, in base order: synset 0, synset 2.
                (None, 8, 0),
                (None, 7, 2),
                // Core under 3, in base order: sense 0, synset 1.
                (Some(0), 0, 0),
                (None, 9, 1),
                // Unlabelled Wiktionary, unattached Moby.
                (None, 0, 0),
                (None, 0, UNATTACHED),
            ]
        );
    }

    #[test]
    fn offensive_terms_and_compounds_sort_last() {
        use RelKind::*;
        use RelSource::*;
        // 1 nigger, 2 dogfight, 3 hound, 4 hotdog, 5 cur, 6 wops.
        let mut t = interner(&["nigger", "dogfight", "hound", "hotdog", "cur", "wops"]);
        let mut rels = vec![
            // Synonyms tier of synset 0: no compound demotion, offensive last.
            row(1, Synonym, Oewn, None, 8, 0),
            row(2, Synonym, Oewn, None, 8, 0),
            row(3, Synonym, Oewn, None, 8, 0),
            // Related tier of a sense: compounds last, offensive after them.
            row(6, Related, Wiktionary, Some(0), 0, 0),
            row(4, Related, Wiktionary, Some(0), 0, 0),
            row(5, Related, Wiktionary, Some(0), 0, 0),
            // Antonyms: no compound demotion.
            row(2, Antonym, Wiktionary, Some(0), 0, 0),
            row(3, Antonym, Wiktionary, Some(0), 0, 0),
        ];
        order(&mut t, None, "Dog", &mut rels);
        assert_eq!(
            names(&t, &rels),
            [
                // Synset 0 (core 3) before sense 0 (core 0: only related and antonym rows).
                "dogfight", "hound", "nigger", "cur", "hotdog", "wops", "dogfight", "hound"
            ]
        );

        // The unlabelled Wiktionary group demotes compounds in every tier but antonyms.
        let mut t = interner(&["dogfight", "hound", "hotdog", "cur"]);
        let mut rels = vec![
            row(1, Narrower, Wiktionary, None, 0, 0),
            row(2, Narrower, Wiktionary, None, 0, 0),
            row(3, Narrower, Wiktionary, None, 0, 0),
            row(4, Narrower, Wiktionary, None, 0, 0),
        ];
        order(&mut t, None, "dog", &mut rels);
        assert_eq!(names(&t, &rels), ["hound", "cur", "dogfight", "hotdog"]);
        // ... but a meaning group's More specific tier does not.
        let mut rels: Vec<RelData> = (1..=4)
            .map(|i| row(i, Narrower, Oewn, None, 8, 0))
            .collect();
        order(&mut t, None, "dog", &mut rels);
        assert_eq!(names(&t, &rels), ["dogfight", "hound", "hotdog", "cur"]);
    }

    #[test]
    fn moby_endorsement_then_overlap() {
        use RelKind::*;
        use RelSource::*;
        let m = moby(
            "walk,stroll,amble,saunter,hike\n\
             amble,stroll,saunter\n\
             saunter,stroll,amble,walk\n\
             trudge,plod\n",
        );
        // 1 trudge, 2 amble, 3 saunter, 4 traipse, 5 stroll.
        let mut t = interner(&["trudge", "amble", "saunter", "traipse", "stroll"]);
        let mut rels: Vec<RelData> = (1..=5)
            .map(|i| row(i, Narrower, Oewn, None, 8, 0))
            .collect();
        order(&mut t, Some(&m), "walk", &mut rels);
        // Endorsed: amble, saunter, stroll (in walk's list). Among them by overlap with
        // L(walk) = {stroll, amble, saunter, hike}: saunter 2/sqrt(4*3) = 0.58, amble
        // 2/sqrt(4*2) = 0.71, stroll 0 (no list). Then trudge, traipse (base order).
        assert_eq!(
            names(&t, &rels),
            ["amble", "saunter", "stroll", "trudge", "traipse"]
        );

        // `h ∈ L(x)` endorses too: `saunter` lists walk though walk's list lacks it.
        let m = moby("walk,stroll\nsaunter,walk\n");
        let mut t = interner(&["trudge", "saunter"]);
        let mut rels: Vec<RelData> = (1..=2).map(|i| row(i, Broader, Oewn, None, 8, 0)).collect();
        order(&mut t, Some(&m), "walk", &mut rels);
        assert_eq!(names(&t, &rels), ["saunter", "trudge"]);
    }

    #[test]
    fn moby_blocks_keep_their_order() {
        use RelKind::*;
        use RelSource::*;
        let m = moby("walk,amble\n");
        // 1 trudge, 2 amble.
        let mut t = interner(&["trudge", "amble"]);
        let mut rels = vec![
            row(1, Synonym, Moby, None, 8, 0),
            row(2, Synonym, Moby, None, 8, 0),
            row(1, Synonym, Oewn, None, 9, 1),
            row(2, Synonym, Moby, None, 0, UNATTACHED),
        ];
        order(&mut t, Some(&m), "walk", &mut rels);
        // Attached and unattached Moby rows are ordered by `attach_moby`, not here: the
        // endorsed `amble` stays second.
        assert_eq!(names(&t, &rels), ["trudge", "amble"]);
    }

    #[test]
    fn overlap_scores() {
        let m = moby("a,x,y,z\nb,x,y\nc,q\nAM,x\nam,y,z\n");
        let mut ov = Overlap::new(&m);
        let f = |w: &str| m.fold_id(w).unwrap();
        ov.set_head(&m, Some(f("a")));
        assert!((ov.overlap(&m, f("b")) - 2.0 / (6.0f64).sqrt()).abs() < 1e-12);
        assert_eq!(ov.overlap(&m, f("c")), 0.0);
        assert_eq!(ov.overlap(&m, f("x")), 0.0);
        // Fold-alike headwords (AM, am) share one list: their union.
        assert!((ov.overlap(&m, f("am")) - 3.0 / 9.0f64.sqrt()).abs() < 1e-12);
        assert!(ov.endorsed(&m, f("x")));
        assert!(!ov.endorsed(&m, f("b")));
        ov.set_head(&m, None);
        assert_eq!(ov.overlap(&m, f("b")), 0.0);
        assert!(!ov.endorsed(&m, f("x")));
    }

    #[test]
    fn not_a_term_counts_by_rule() {
        let mut n = NotATerm::default();
        assert!(n.check("hound"));
        assert!(!n.check("Thesaurus:dog"));
        assert!(!n.check("—"));
        assert!(!n.check("—"));
        let mut c = Counters::new();
        n.count(&mut c, "k");
        assert_eq!(c["k"], 3);
        assert_eq!(c["k.markup"], 1);
        assert_eq!(c["k.no_alnum"], 2);
        assert_eq!(c["k.quotes"], 0);
    }
}
