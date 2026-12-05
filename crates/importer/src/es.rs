//! The Spanish (`lang_code == "es"`) language handler: ES→EN entries, senses, examples, gloss
//! translations, `forms` rows and form→lemma links.
//!
//! # Headwords vs form-only entries
//! A sense is *real* if its glosses yield a non-empty gloss and it has no `form_of`/`alt_of`.
//! An entry with at least one real sense becomes an `entries` row whose senses are its real
//! senses, in order. Every `form_of`/`alt_of` sense, in any entry, produces form→lemma links
//! (`form = word`, lemma = the target `word`, tags = sense tags minus `form-of`/`alt-of`),
//! resolved after the stream pass ([`crate::store::Store::finalize`]). An entry with neither
//! real senses nor links is skipped as `no_usable_senses`.
//!
//! # Junk `forms` rows (on headword entries), skipped and counted by reason
//! - tags with `table-tags`, `inflection-template` or `class` (conjugation-table metadata);
//! - empty tags (`"caps LL"`-style notes, `-` placeholders);
//! - placeholders: the form is empty, `-`, `—` or `–` (107k rows in the 2026-10 dump: empty
//!   cells of the combined-pronoun tables);
//! - any `canonical` row: it restates the headword (`lente` → `lente`) or is junk
//!   (`"f same meaning"`), never an inflection;
//! - tags starting with `error-` (wiktextract's "unrecognized form" rows, e.g. `estame`).
//!
//! Kept on purpose: multi-word conjugation rows (`me estoy`) and `combined-form` rows
//! (`dámelo`), which let a lookup of an enclitic form reach its verb. A form equal to the
//! headword with a non-`canonical` tag (`gnosis` plural `gnosis`, the infinitive row) is kept:
//! it belongs in the inflection table.
//!
//! The `forms` array of a form-only entry (e.g. `fui` → `fuí` alternative) is not used: there
//! is no headword to attach it to (counted as `es.forms.on_form_only_entry`).

use crate::gloss::{gloss_terms, sense_gloss, term_source};
use crate::kaikki::{RawEntry, RawSense};
use crate::store::{Counters, ExampleData, SenseData, Store, TagInterner, bump, bump_by};

pub(crate) const LANG: &str = "es";

/// Tags whose presence marks a `forms` row as conjugation-table metadata.
const META_TAGS: [&str; 3] = ["table-tags", "inflection-template", "class"];
const PLACEHOLDERS: [&str; 4] = ["", "-", "—", "–"];

/// Handles one parsed Spanish line. Returns the skip reason if nothing was used from it.
pub(crate) fn handle(entry: RawEntry, store: &mut Store, c: &mut Counters) -> Option<&'static str> {
    let word = entry.word.trim();
    if word.is_empty() {
        return Some("es.no_word");
    }
    let pos = entry.pos.trim();
    let etym_no = entry.etym_no().unwrap_or_else(|_| {
        bump(c, "es.etym_no_out_of_range");
        0
    });

    let mut real: Vec<SenseData> = Vec::new();
    let mut n_links = 0u64;
    for sense in &entry.senses {
        if !sense.form_of.is_empty() || !sense.alt_of.is_empty() {
            n_links += add_links(LANG, word, pos, sense, store, c);
        } else if let Some(s) = real_sense(LANG, sense, true, &mut store.tags, c) {
            real.push(s);
        } else {
            bump(c, "es.senses.no_gloss");
        }
    }

    if real.is_empty() {
        if !entry.forms.is_empty() {
            bump_by(c, "es.forms.on_form_only_entry", entry.forms.len() as u64);
        }
        return (n_links == 0).then_some("es.no_usable_senses");
    }

    let idx = store.entry(LANG, word, pos, etym_no, c);
    let ipa = pick_ipa(&entry);
    let e = store.entry_mut(idx);
    if e.ipa.is_none() {
        e.ipa = ipa.map(Into::into);
    }
    e.senses.extend(real);

    add_forms(LANG, idx, &entry, store, c);
    None
}

/// Adds the `forms` rows of a headword entry, skipping junk (see the module docs).
pub(crate) fn add_forms(
    lang: &'static str,
    idx: u32,
    entry: &RawEntry,
    store: &mut Store,
    c: &mut Counters,
) {
    for f in &entry.forms {
        if let Some(reason) = junk_reason(&f.form, &f.tags) {
            bump(c, &format!("{lang}.forms.junk.{reason}"));
            continue;
        }
        let tags = store
            .tags
            .intern(&join_tags(f.tags.iter().map(String::as_str)));
        store.add_form(idx, f.form.trim(), tags);
        bump(c, &format!("{lang}.forms.from_forms_array"));
    }
}

/// Adds the form→lemma links of a `form_of`/`alt_of` sense. Returns how many.
pub(crate) fn add_links(
    lang: &'static str,
    word: &str,
    pos: &str,
    sense: &RawSense,
    store: &mut Store,
    c: &mut Counters,
) -> u64 {
    let tags = join_tags(
        sense
            .tags
            .iter()
            .map(String::as_str)
            .filter(|t| *t != "form-of" && *t != "alt-of"),
    );
    let tags = store.tags.intern(&tags);
    let mut n = 0;
    for target in sense.form_of.iter().chain(&sense.alt_of) {
        let lemma = target.word.trim();
        if lemma.is_empty() {
            bump(c, &format!("{lang}.links.no_target"));
            continue;
        }
        if lemma == word {
            bump(c, &format!("{lang}.links.self"));
            continue;
        }
        store.add_link(lang, word, lemma, pos, tags);
        bump(c, &format!("{lang}.links.total"));
        n += 1;
    }
    n
}

/// A real sense: gloss, tags, examples and (if `gloss_terms` is set, for Spanish) the English
/// terms of the gloss. For English senses the full parent + child text is kept for matching.
pub(crate) fn real_sense(
    lang: &'static str,
    sense: &RawSense,
    with_terms: bool,
    tag_ids: &mut TagInterner,
    c: &mut Counters,
) -> Option<SenseData> {
    let gloss = sense_gloss(&sense.glosses)?;
    let tags = join_tags(sense.tags.iter().map(String::as_str));
    let mut examples = Vec::with_capacity(sense.examples.len());
    for ex in &sense.examples {
        if ex.is_quotation() {
            bump(c, &format!("{lang}.examples.quotation_dropped"));
            continue;
        }
        let Some(text) = ex.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) else {
            bump(c, &format!("{lang}.examples.no_text"));
            continue;
        };
        let translation = [&ex.translation, &ex.english]
            .into_iter()
            .flatten()
            .map(|t| t.trim())
            .find(|t| !t.is_empty());
        examples.push(ExampleData {
            text: text.into(),
            translation: translation.map(Into::into),
        });
    }
    let terms = if with_terms {
        term_source(&sense.glosses)
            .map(gloss_terms)
            .unwrap_or_default()
            .into_iter()
            .map(|(t, f)| (t.into_boxed_str(), f.into_boxed_str()))
            .collect()
    } else {
        Vec::new()
    };
    let match_text = if with_terms {
        None
    } else {
        let full = sense
            .glosses
            .iter()
            .map(|g| g.trim())
            .filter(|g| !g.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        (full != gloss).then(|| full.into_boxed_str())
    };
    Some(SenseData {
        gloss: gloss.into(),
        tags: tag_ids.intern(&tags),
        examples,
        terms,
        match_text,
    })
}

/// The first `sounds[].ipa` starting with `/` (phonemic), else the first `ipa`, else `None`.
pub(crate) fn pick_ipa(entry: &RawEntry) -> Option<&str> {
    let mut ipas = entry
        .sounds
        .iter()
        .filter_map(|s| s.ipa.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let first = ipas.clone().next();
    ipas.find(|s| s.starts_with('/')).or(first)
}

/// Sorted, deduplicated, space-joined tags (sorting makes forms dedupe independent of order).
pub(crate) fn join_tags<'a>(tags: impl Iterator<Item = &'a str>) -> String {
    let mut v: Vec<&str> = tags.map(str::trim).filter(|t| !t.is_empty()).collect();
    v.sort_unstable();
    v.dedup();
    v.join(" ")
}

/// Why a `forms` row of a headword entry is junk (see the module docs), or `None` to keep it.
pub(crate) fn junk_reason(form: &str, tags: &[String]) -> Option<&'static str> {
    if tags.iter().any(|t| META_TAGS.contains(&t.as_str())) {
        return Some("table_meta");
    }
    if PLACEHOLDERS.contains(&form.trim()) {
        return Some("placeholder");
    }
    if tags.iter().all(|t| t.trim().is_empty()) {
        return Some("empty_tags");
    }
    if tags.iter().any(|t| t == "canonical") {
        return Some("canonical");
    }
    if tags.iter().any(|t| t.starts_with("error-")) {
        return Some("error_tag");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn junk_rules() {
        assert_eq!(
            junk_reason("irregular", &t(&["table-tags"])),
            Some("table_meta")
        );
        assert_eq!(
            junk_reason("es-conj", &t(&["inflection-template"])),
            Some("table_meta")
        );
        assert_eq!(junk_reason("o-ue", &t(&["class"])), Some("table_meta"));
        assert_eq!(
            junk_reason("-", &t(&["dative", "combined-form"])),
            Some("placeholder")
        );
        assert_eq!(junk_reason("—", &t(&["plural"])), Some("placeholder"));
        assert_eq!(junk_reason("caps CH", &[]), Some("empty_tags"));
        assert_eq!(
            junk_reason("lente", &t(&["canonical", "masculine"])),
            Some("canonical")
        );
        assert_eq!(
            junk_reason("f same meaning", &t(&["canonical"])),
            Some("canonical")
        );
        assert_eq!(
            junk_reason("estame", &t(&["error-unrecognized-form"])),
            Some("error_tag")
        );
        assert_eq!(
            junk_reason("voy", &t(&["first-person", "present", "singular"])),
            None
        );
        assert_eq!(junk_reason("me estoy", &t(&["first-person"])), None);
        assert_eq!(junk_reason("gnosis", &t(&["plural"])), None);
    }

    #[test]
    fn ipa_prefers_phonemic() {
        let e: RawEntry =
            serde_json::from_str(r#"{"sounds":[{"rhymes":"-a"},{"ipa":"[ˈka]"},{"ipa":"/ˈka/"}]}"#)
                .unwrap();
        assert_eq!(pick_ipa(&e), Some("/ˈka/"));
        let e: RawEntry = serde_json::from_str(r#"{"sounds":[{"ipa":"[ˈka]"}]}"#).unwrap();
        assert_eq!(pick_ipa(&e), Some("[ˈka]"));
        let e: RawEntry = serde_json::from_str(r#"{"sounds":[{"audio":"x.ogg"}]}"#).unwrap();
        assert_eq!(pick_ipa(&e), None);
    }

    #[test]
    fn tags_sorted_and_deduped() {
        assert_eq!(join_tags(["b", "a", "b", " "].into_iter()), "a b");
        assert_eq!(join_tags([].into_iter()), "");
    }
}
