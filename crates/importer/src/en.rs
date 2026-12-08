//! The English (`lang_code == "en"`) language handler: EN→ES translations, synonyms and
//! antonyms (Wiktionary and OEWN), and OEWN-only entries.
//!
//! # Headwords, and which are kept
//! Real senses vs form-only senses follow the Spanish rules ([`crate::es`]). A line with real
//! senses is kept (per line, before merging) iff at least one of these holds:
//! - it has a Spanish translation item with a non-empty `word` (entry level, or on a real sense);
//! - it has a usable relation item (`synonyms`, `antonyms`, `hyponyms`, `hypernyms`,
//!   `coordinate_terms`, `related`; entry level, or on a real sense);
//! - OEWN has the same lemma *and* mapped part of speech;
//! - it is a proper noun (kaikki pos `name`) and OEWN has the lemma as a noun (`n`): kaikki has
//!   no `noun` pos for proper nouns, so `Paris` [name] stands for OEWN's `Paris` [n]. This holds
//!   only while no kaikki `noun` entry of the same word is kept: a `name` entry kept for this
//!   reason alone is dropped again in [`finish`] if one is (`en.dropped.name_noun_kept`);
//! - its word is a Moby Thesaurus headword (folded comparison, `en.kept.moby`).
//!
//! Otherwise it is dropped and counted (`en.not_kept.oewn_other_pos` when OEWN has the lemma
//! with another pos, else `en.not_kept.no_data`). Its `form_of`/`alt_of` links are still added;
//! a link to a lemma that is not kept stays unresolved (`en.links.unresolved_lemma`). The
//! `forms` array of a dropped line is counted (`en.forms.on_dropped_entry`), not stored.
//!
//! # Translations (`source='wikt-translations'`, `target_lang='es'`)
//! Items of the top-level `translations` and of each real sense's `translations` with
//! `code`/`lang_code` `es` and a non-empty `word`. Tags are sorted, space-separated. Sense-level
//! items attach to their sense; top-level items with a `sense` label are matched to a sense by
//! [`crate::matcher`] over the merged entry (after the stream pass, in [`finish`]); items without
//! a label get `sense_id NULL`. The label is always stored.
//!
//! # Relations
//! - Wiktionary (`source='wikt'`): `synonyms`→`syn`, `antonyms`→`ant`, `hyponyms`→`narrower`,
//!   `hypernyms`→`broader`, `coordinate_terms`→`sibling`, `related`→`related` (`derived` is not
//!   imported). Sense-level items attach to their sense; entry-level ones with a `sense` label
//!   are matched like translation labels (a label that is also a translation label reuses its
//!   match); without a label they get `sense_id NULL`. Items are skipped (and counted under
//!   `en.relations.skipped.<reason>`) when the word is empty (`no_word`), is not a term
//!   (`not_a_term`, and by rule `not_a_term.<rule>`: see [`crate::terms::not_a_term`]), or is
//!   the headword itself (`self`). A label starting with "antonym(s) of" is the gloss of the
//!   opposite sense: it is treated as no label (`en.relations.antonym_label_dropped`).
//! - OEWN (`source='oewn'`, `sense_id NULL`): one meaning group per synset of the entry's
//!   (lemma, pos), labelled with the synset definition (see [`crate::relations::add_oewn`]).
//!   They attach to the kept entry of that (word, pos) with the lowest etymology number; for an
//!   OEWN noun with no kept `noun` entry, to the kept `name` entry of the word
//!   (`en.oewn.attached_name`); else to a new OEWN-only entry.
//! - Moby (`source='moby'`): see [`crate::relations::attach_moby`].
//!
//! # Merging
//! Duplicate lines merge by `(lang, word, pos, etym_no)` (senses appended). Translations are
//! deduplicated per entry on `(fold(term), sense)`, where `sense` is the sense if matched, else
//! the label. Relations are ordered and deduplicated per entry by
//! [`crate::relations::order_and_dedupe`] (SPEC "Synonyms view").

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use dict_core::fold;

use crate::es::{add_forms, add_links, join_tags, pick_ipa, real_sense};
use crate::kaikki::{RawEntry, RawRelated, RawSense, RawTranslation};
use crate::matcher::{self, Label, MatchKind, SenseText};
use crate::moby::Moby;
use crate::oewn::Oewn;
use crate::relations;
use crate::store::{
    Counters, EnData, Interner, RelData, RelKind, RelSource, SenseData, Store, TransData, bump,
    bump_by,
};

pub(crate) const LANG: &str = "en";

/// kaikki's pos for proper nouns; OEWN files them under `n`.
const NAME_POS: &str = "name";

/// Keep reason of a `name` entry matched to an OEWN noun.
const OEWN_NAME: &str = "oewn_name";

/// Why a relation item's word is not stored, or `None` if it is a term: `no_word`,
/// `not_a_term.<rule>` ([`crate::terms::not_a_term`]) or `self`.
fn relation_skip(word: &str, head_fold: &str) -> Option<&'static str> {
    if word.is_empty() {
        return Some("no_word");
    }
    if let Some(rule) = crate::terms::not_a_term(word) {
        return Some(match rule {
            "markup" => "not_a_term.markup",
            "no_alnum" => "not_a_term.no_alnum",
            "quotes" => "not_a_term.quotes",
            _ => "not_a_term.too_long",
        });
    }
    if fold(word) == head_fold {
        return Some("self");
    }
    None
}

/// Whether a Wiktionary relation label is the gloss of the opposite sense ("antonym(s) of
/// “...”"), which is treated as no label (SPEC "Synonyms view").
fn is_antonym_label(label: &str) -> bool {
    let l = label.trim_start().as_bytes();
    ["antonym(s) of", "antonyms of", "antonym of"]
        .iter()
        .any(|p| l.len() >= p.len() && l[..p.len()].eq_ignore_ascii_case(p.as_bytes()))
}

/// Shares one `Arc` between consecutive items with the same label.
#[derive(Default)]
struct LabelCache(Option<Arc<str>>);

impl LabelCache {
    fn get(&mut self, label: Option<&str>) -> Option<Arc<str>> {
        let label = label.map(str::trim).filter(|l| !l.is_empty())?;
        if let Some(a) = &self.0
            && **a == *label
        {
            return Some(a.clone());
        }
        let a: Arc<str> = label.into();
        self.0 = Some(a.clone());
        Some(a)
    }
}

/// A translation of one line before it is stored: sense ordinal, label, term, joined tags.
type PendingTranslation = (Option<u32>, Option<Arc<str>>, Box<str>, String);

/// Where a translation or relation sits: the sense if matched, else the label.
type SenseKey = (Option<u32>, Option<Arc<str>>);

/// A Wiktionary relation of one line before it is stored.
struct PendingRelation {
    sense: Option<u32>,
    label: Option<Arc<str>>,
    kind: RelKind,
    term: Box<str>,
}

/// The usable data of one line, before deciding whether to keep it.
#[derive(Default)]
struct Collected {
    translations: Vec<PendingTranslation>,
    relations: Vec<PendingRelation>,
}

/// A relation list of an entry or a sense, with its kind.
type RelationField<'a> = (&'a [RawRelated], RelKind);

/// The relation lists of a sense, with their kinds (`derived` is not imported).
fn sense_relations(s: &RawSense) -> [RelationField<'_>; 6] {
    [
        (&s.synonyms, RelKind::Synonym),
        (&s.antonyms, RelKind::Antonym),
        (&s.hyponyms, RelKind::Narrower),
        (&s.hypernyms, RelKind::Broader),
        (&s.coordinate_terms, RelKind::Sibling),
        (&s.related, RelKind::Related),
    ]
}

/// The entry-level relation lists, with their kinds.
fn entry_relations(e: &RawEntry) -> [RelationField<'_>; 6] {
    [
        (&e.synonyms, RelKind::Synonym),
        (&e.antonyms, RelKind::Antonym),
        (&e.hyponyms, RelKind::Narrower),
        (&e.hypernyms, RelKind::Broader),
        (&e.coordinate_terms, RelKind::Sibling),
        (&e.related, RelKind::Related),
    ]
}

impl Collected {
    fn translations(
        &mut self,
        items: &[RawTranslation],
        sense: Option<u32>,
        labels: &mut LabelCache,
        c: &mut Counters,
    ) {
        for t in items {
            if !t.is_spanish() {
                bump(c, "en.translations.skipped.not_spanish");
                continue;
            }
            let Some(word) = t.word.as_deref().map(str::trim).filter(|w| !w.is_empty()) else {
                bump(c, "en.translations.skipped.no_word");
                continue;
            };
            let tags = join_tags(t.tags.iter().map(String::as_str));
            self.translations
                .push((sense, labels.get(t.sense.as_deref()), word.into(), tags));
        }
    }

    fn relations(
        &mut self,
        items: &[RawRelated],
        kind: RelKind,
        sense: Option<u32>,
        head_fold: &str,
        labels: &mut LabelCache,
        c: &mut Counters,
    ) {
        for r in items {
            let word = r.word.as_deref().map(str::trim).unwrap_or("");
            if let Some(reason) = relation_skip(word, head_fold) {
                if reason.starts_with("not_a_term") {
                    bump(c, "en.relations.skipped.not_a_term");
                }
                bump(c, &format!("en.relations.skipped.{reason}"));
                continue;
            }
            let label = match r.sense.as_deref() {
                Some(l) if is_antonym_label(l) => {
                    bump(c, "en.relations.antonym_label_dropped");
                    None
                }
                l => l,
            };
            self.relations.push(PendingRelation {
                sense,
                label: labels.get(label),
                kind,
                term: word.into(),
            });
        }
    }
}

/// Handles one parsed English line. Returns the skip reason if nothing was used from it.
pub(crate) fn handle(
    entry: RawEntry,
    store: &mut Store,
    oewn: Option<&Oewn>,
    moby: Option<&Moby>,
    c: &mut Counters,
) -> Option<&'static str> {
    let word = entry.word.trim();
    if word.is_empty() {
        return Some("en.no_word");
    }
    let pos = entry.pos.trim();
    let etym_no = entry.etym_no().unwrap_or_else(|_| {
        bump(c, "en.etym_no_out_of_range");
        0
    });
    let head_fold = fold(word);

    let mut real: Vec<SenseData> = Vec::new();
    let mut n_links = 0u64;
    let mut got = Collected::default();
    let mut labels = LabelCache::default();
    for sense in &entry.senses {
        if !sense.form_of.is_empty() || !sense.alt_of.is_empty() {
            n_links += add_links(LANG, word, pos, sense, store, c);
        } else if let Some(s) = real_sense(LANG, sense, false, &mut store.tags, c) {
            let ord = Some(real.len() as u32);
            got.translations(&sense.translations, ord, &mut labels, c);
            for (items, kind) in sense_relations(sense) {
                got.relations(items, kind, ord, &head_fold, &mut labels, c);
            }
            real.push(s);
        } else {
            bump(c, "en.senses.no_gloss");
        }
    }

    if real.is_empty() {
        if !entry.forms.is_empty() {
            bump_by(c, "en.forms.on_form_only_entry", entry.forms.len() as u64);
        }
        return (n_links == 0).then_some("en.no_usable_senses");
    }

    got.translations(&entry.translations, None, &mut labels, c);
    for (items, kind) in entry_relations(&entry) {
        got.relations(items, kind, None, &head_fold, &mut labels, c);
    }

    let in_oewn = oewn.is_some_and(|o| o.group(word, pos).is_some());
    let name_in_oewn = pos == NAME_POS && oewn.is_some_and(|o| o.group(word, "noun").is_some());
    let reason = if !got.translations.is_empty() {
        "translations"
    } else if !got.relations.is_empty() {
        "relations"
    } else if in_oewn {
        "oewn"
    } else if name_in_oewn {
        OEWN_NAME
    } else if moby.is_some_and(|m| m.is_headword_fold(&head_fold)) {
        "moby"
    } else {
        let other_pos = oewn.is_some_and(|o| {
            ["noun", "verb", "adj", "adv"]
                .iter()
                .any(|p| o.group(word, p).is_some())
        });
        bump(
            c,
            if other_pos {
                "en.not_kept.oewn_other_pos"
            } else {
                "en.not_kept.no_data"
            },
        );
        if !entry.forms.is_empty() {
            bump_by(c, "en.forms.on_dropped_entry", entry.forms.len() as u64);
        }
        return (n_links == 0).then_some("en.not_kept");
    };
    bump(c, &format!("en.kept.{reason}"));

    let idx = store.entry(LANG, word, pos, etym_no, c);
    let ipa = pick_ipa(&entry);
    let tags: Vec<u32> = got
        .translations
        .iter()
        .map(|t| store.tags.intern(&t.3))
        .collect();
    let rels: Vec<RelData> = got
        .relations
        .into_iter()
        .map(|r| {
            RelData::new(
                r.sense,
                r.label.map_or(0, |l| store.rel_labels.intern(&l)),
                store.rel_terms.intern(&r.term),
                0,
                r.kind,
                RelSource::Wiktionary,
            )
        })
        .collect();
    let e = store.entry_mut(idx);
    if e.ipa.is_none() {
        e.ipa = ipa.map(Into::into);
    }
    let base = e.senses.len() as u32;
    e.senses.extend(real);
    let en = e.en.get_or_insert_with(Box::default);
    // Only if every line of the entry was kept for this reason alone. (Every kept line adds a
    // real sense, so `base == 0` means a new entry.)
    en.kept_as_oewn_name = reason == OEWN_NAME && (base == 0 || en.kept_as_oewn_name);
    for ((sense, label, term, _), tags) in got.translations.into_iter().zip(tags) {
        en.translations.push(TransData {
            sense: sense.map(|s| s + base),
            label,
            term_fold: fold(&term).into(),
            term,
            tags,
        });
    }
    for mut r in rels {
        r.set_sense(r.sense().map(|s| s + base));
        en.relations.push(r);
    }
    add_forms(LANG, idx, &entry, store, c);
    None
}

/// Counts of label matches, by kind.
fn count_kinds(c: &mut Counters, what: &str, kinds: impl Iterator<Item = MatchKind>) {
    for k in kinds {
        bump(c, &format!("en.match.{what}.{}", k.name()));
    }
}

/// Matches the labels of one entry. Returns the sense of each distinct label.
fn match_labels(
    labels: &[Arc<str>],
    senses: &[SenseText],
    c: &mut Counters,
    what: &str,
) -> HashMap<Arc<str>, Option<u32>> {
    let prepared: Vec<Label> = labels.iter().map(|l| Label::new(l)).collect();
    let res = matcher::align(&prepared, senses);
    count_kinds(c, what, res.iter().map(|r| r.1));
    labels
        .iter()
        .cloned()
        .zip(res.into_iter().map(|(s, _)| s.map(|s| s as u32)))
        .collect()
}

/// Distinct labels of items that still need a sense, in first-appearance order.
fn pending_labels<'a>(
    items: impl Iterator<Item = (Option<u32>, Option<&'a Arc<str>>)>,
) -> Vec<Arc<str>> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    for (sense, label) in items {
        if sense.is_none()
            && let Some(l) = label
            && seen.insert(l)
        {
            out.push(l.clone());
        }
    }
    out
}

/// Matches labels to senses in one English entry, then drops the matching text.
fn resolve_entry(e: &mut crate::store::EntryData, rel_labels: &Interner, c: &mut Counters) {
    let Some(en) = e.en.as_mut() else { return };
    let senses: Vec<SenseText> = e
        .senses
        .iter()
        .map(|s| SenseText::new(&s.gloss, s.match_text.as_deref().unwrap_or(&s.gloss)))
        .collect();
    for s in &mut e.senses {
        s.match_text = None;
    }

    let t_labels = pending_labels(en.translations.iter().map(|t| (t.sense, t.label.as_ref())));
    let t_match = match_labels(&t_labels, &senses, c, "translation_labels");
    for t in &mut en.translations {
        if t.sense.is_none() {
            match &t.label {
                Some(l) => {
                    t.sense = t_match[l];
                    bump(
                        c,
                        if t.sense.is_some() {
                            "en.translations.matched"
                        } else {
                            "en.translations.unmatched"
                        },
                    );
                }
                None => bump(c, "en.translations.no_label"),
            }
        } else {
            bump(c, "en.translations.sense_level");
        }
    }

    // Distinct relation labels that still need a sense and are no translation label, in
    // first-appearance order.
    let mut seen: HashSet<u32> = HashSet::new();
    let r_labels: Vec<Arc<str>> = en
        .relations
        .iter()
        .filter(|r| {
            r.sense().is_none()
                && r.label != 0
                && !t_match.contains_key(rel_labels.get(r.label))
                && seen.insert(r.label)
        })
        .map(|r| Arc::from(rel_labels.get(r.label)))
        .collect();
    let r_match = match_labels(&r_labels, &senses, c, "relation_labels");
    for r in &mut en.relations {
        if r.sense().is_none()
            && let Some(l) = rel_labels.get_opt(r.label)
        {
            r.set_sense(match t_match.get(l) {
                Some(s) => {
                    bump(c, "en.relations.label_from_translations");
                    *s
                }
                None => r_match[l],
            });
        }
    }
}

/// Deduplicates the translations of one entry (keeping the first of each key).
fn dedupe_translations(en: &mut EnData, c: &mut Counters) {
    let n = en.translations.len();
    let mut seen: HashSet<(Box<str>, SenseKey)> = HashSet::new();
    en.translations.retain(|t| {
        let label = if t.sense.is_none() {
            t.label.clone()
        } else {
            None
        };
        seen.insert((t.term_fold.clone(), (t.sense, label)))
    });
    bump_by(
        c,
        "en.translations.duplicates_removed",
        (n - en.translations.len()) as u64,
    );
}

/// After the stream pass: matches labels, adds OEWN relations and OEWN-only entries, attaches
/// the Moby Thesaurus, then orders and deduplicates every entry's relations.
///
/// Takes the word lists by value: WordNet is dropped as soon as the Moby terms are attached; the
/// Moby Thesaurus is kept until the relations are ordered (it ranks terms).
pub(crate) fn finish(store: &mut Store, oewn: Option<Oewn>, moby: Option<Moby>, c: &mut Counters) {
    {
        let (entries, _, rel_labels) = store.rel_parts();
        for e in entries.iter_mut() {
            if e.lang == LANG {
                resolve_entry(e, rel_labels, c);
            }
        }
    }

    let mut oewn_rows = None;
    if let Some(o) = oewn.as_ref() {
        // (word, pos) -> the kept entry with the lowest etymology number.
        let mut kept: HashMap<(&str, &str), (i64, u32)> = HashMap::new();
        for (i, e) in store.entries().iter().enumerate() {
            if e.lang != LANG {
                continue;
            }
            let slot = kept
                .entry((&e.word, &e.pos))
                .or_insert((e.etym_no, i as u32));
            if e.etym_no < slot.0 {
                *slot = (e.etym_no, i as u32);
            }
        }
        // `name` entries kept only to stand for an OEWN noun that has a kept `noun` entry.
        let dropped: Vec<usize> = store
            .entries()
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.lang == LANG
                    && *e.pos == *NAME_POS
                    && e.en.as_ref().is_some_and(|en| en.kept_as_oewn_name)
                    && kept.contains_key(&(&*e.word, "noun"))
            })
            .map(|(i, _)| i)
            .collect();
        // A noun with no kept `noun` entry falls back to the `name` entry (none of those was
        // dropped: dropping needs a kept noun).
        let targets: Vec<Option<(u32, bool)>> = o
            .groups
            .iter()
            .map(|g| match kept.get(&(&*g.lemma, g.pos)) {
                Some(x) => Some((x.1, false)),
                None if g.pos == "noun" => kept.get(&(&*g.lemma, NAME_POS)).map(|x| (x.1, true)),
                None => None,
            })
            .collect();
        drop(kept);
        for i in dropped {
            store.entries_mut()[i].dropped = true;
            bump(c, "en.dropped.name_noun_kept");
        }

        // The entry of each lemma group: the kept one, or a new OEWN-only entry.
        let mut group_entry: Vec<Option<u32>> = Vec::with_capacity(o.groups.len());
        for (gi, g) in o.groups.iter().enumerate() {
            let idx = match targets[gi] {
                Some((i, name)) => {
                    bump(c, "en.oewn.attached");
                    if name {
                        bump(c, "en.oewn.attached_name");
                    }
                    Some(i)
                }
                None => {
                    let defs: Vec<&Arc<str>> = g
                        .senses
                        .iter()
                        .filter_map(|s| o.synsets[s.synset as usize].definition.as_ref())
                        .collect();
                    if defs.is_empty() {
                        bump(c, "en.oewn.no_definitions");
                        None
                    } else {
                        let i = store.entry(LANG, &g.lemma, g.pos, 0, c);
                        let e = store.entry_mut(i);
                        e.ipa = g.ipa.clone();
                        e.senses = defs.iter().map(|d| SenseData::plain(d)).collect();
                        bump(c, "en.entries.oewn_only");
                        Some(i)
                    }
                }
            };
            group_entry.push(idx);
        }
        oewn_rows = Some(relations::add_oewn(store, o, &group_entry, c));
    }

    if let Some(m) = moby.as_ref() {
        relations::attach_moby(store, oewn.as_ref().zip(oewn_rows.as_ref()), m, c);
    }
    drop((oewn, oewn_rows));

    let (entries, rel_terms, _) = store.rel_parts();
    let info = relations::TermInfo::new(rel_terms, moby.as_ref());
    let rel_terms = &*rel_terms;
    let mut cx = relations::OrderCx::new(rel_terms, &info, moby.as_ref());
    let mut n_en = 0u64;
    for e in entries.iter_mut() {
        if e.lang != LANG || e.dropped {
            continue;
        }
        n_en += 1;
        if let Some(en) = e.en.as_mut() {
            dedupe_translations(en, c);
            relations::order_and_dedupe(&mut en.relations, &e.word, &mut cx, c);
        }
    }
    bump_by(c, "en.entries.total", n_en);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relation_skip_rules() {
        assert_eq!(relation_skip("", "dog"), Some("no_word"));
        assert_eq!(
            relation_skip("Thesaurus:dog", "dog"),
            Some("not_a_term.markup")
        );
        assert_eq!(relation_skip("—", "dog"), Some("not_a_term.no_alnum"));
        assert_eq!(relation_skip("“a dog”", "dog"), Some("not_a_term.quotes"));
        assert_eq!(
            relation_skip(&"x".repeat(61), "dog"),
            Some("not_a_term.too_long")
        );
        // Diacritics fold: `Dóg` is the headword.
        assert_eq!(relation_skip("Dóg", "dog"), Some("self"));
        assert_eq!(relation_skip("Dog", "dog"), Some("self"));
        assert_eq!(relation_skip("hound", "dog"), None);
        assert_eq!(relation_skip("o'clock", "dog"), None);
    }

    #[test]
    fn antonym_labels() {
        assert!(is_antonym_label(
            "antonym(s) of “having the colour of blood”"
        ));
        assert!(is_antonym_label("Antonyms of x"));
        assert!(!is_antonym_label("antonymous"));
        assert!(!is_antonym_label("animal"));
    }

    #[test]
    fn label_cache_shares() {
        let mut lc = LabelCache::default();
        let a = lc.get(Some("animal")).unwrap();
        let b = lc.get(Some(" animal ")).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(lc.get(Some("  ")), None);
        assert_eq!(lc.get(None), None);
    }
}
