//! The full entry for the entry view ([`Dict::entry`]), and its plain-text rendering.

use std::collections::HashMap;
use std::fmt::Write as _;

use rusqlite::OptionalExtension as _;

use crate::tags::{describe_tags, merge_tag_sets, table_order};
use crate::types::{EntryId, EntrySummary, Lang};
use crate::{Dict, Error, forms, sql};

/// One dictionary entry with everything the entry view shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Id, language, headword, part of speech, etymology number, sense count.
    pub summary: EntrySummary,
    /// Pronunciation (IPA), if known.
    pub ipa: Option<String>,
    /// Numbered senses, in order.
    pub senses: Vec<Sense>,
    /// Translations not matched to a sense, grouped by their Wiktionary translation-table
    /// label (`None`: no label), in first-seen order. Shown as "animal: perro".
    pub unmatched_translations: Vec<TranslationGroup>,
    /// Synonyms and antonyms not attached to a sense: Wiktionary ones grouped by their sense
    /// label, then OEWN ones grouped by synset definition. In first-seen order.
    pub relation_groups: Vec<RelationGroup>,
    /// The inflection table: one row per tag set (near-duplicate sets merged per form),
    /// non-finite forms first, then by mood, tense, number, person.
    pub inflections: Vec<Inflection>,
}

/// One numbered sense.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sense {
    /// 1-based sense number.
    pub number: u32,
    /// The definition (for `es` entries it is English).
    pub gloss: String,
    /// Sense tags, e.g. `["colloquial", "masculine"]`.
    pub tags: Vec<String>,
    pub examples: Vec<Example>,
    /// `en` entries: the Spanish translations matched to this sense.
    pub translations: Vec<Translation>,
    /// `es` entries: the English terms derived from this gloss (`dog; hound` → `dog`,
    /// `hound`). These feed the EN→ES reverse index.
    pub gloss_terms: Vec<String>,
    /// Synonyms attached to this sense.
    pub synonyms: Vec<Relation>,
    /// Antonyms attached to this sense.
    pub antonyms: Vec<Relation>,
}

/// A usage example.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Example {
    pub text: String,
    /// Its translation, if any.
    pub translation: Option<String>,
}

/// A translation into the other language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    pub term: String,
    /// Target language.
    pub lang: Lang,
    /// Tags such as `["feminine"]` or `["colloquial", "masculine"]`.
    pub tags: Vec<String>,
    /// The Wiktionary translation-table label (`animal`), if any.
    pub label: Option<String>,
}

/// Unmatched translations sharing one label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationGroup {
    pub label: Option<String>,
    pub translations: Vec<Translation>,
}

/// Where a synonym or antonym comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelationSource {
    /// Wiktionary (kaikki `synonyms`/`antonyms`).
    Wiktionary,
    /// Open English WordNet.
    Oewn,
}

impl RelationSource {
    /// The DB value: `wikt` or `oewn`.
    pub fn as_str(self) -> &'static str {
        match self {
            RelationSource::Wiktionary => "wikt",
            RelationSource::Oewn => "oewn",
        }
    }

    /// Display name: `Wiktionary` or `WordNet`.
    pub fn label(self) -> &'static str {
        match self {
            RelationSource::Wiktionary => "Wiktionary",
            RelationSource::Oewn => "WordNet",
        }
    }

    fn from_db(s: &str) -> Option<Self> {
        match s {
            "wikt" => Some(RelationSource::Wiktionary),
            "oewn" => Some(RelationSource::Oewn),
            _ => None,
        }
    }
}

/// A synonym or antonym attached to a sense.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub term: String,
    /// The Wiktionary sense label it was listed under, if any.
    pub label: Option<String>,
    pub source: RelationSource,
}

/// Synonyms and antonyms not attached to a sense, sharing a source and a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationGroup {
    pub source: RelationSource,
    /// Wiktionary: the sense label (`None`: none). OEWN: the synset definition.
    pub label: Option<String>,
    pub synonyms: Vec<String>,
    pub antonyms: Vec<String>,
}

/// One row of the inflection table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inflection {
    /// Sorted tags, e.g. `["first-person", "indicative", "preterite", "singular"]`.
    pub tags: Vec<String>,
    /// [`describe_tags`] of the tags (`"1st pers. sing. preterite indicative"`), or
    /// `"other"` for an empty tag set.
    pub label: String,
    /// The forms, e.g. `["fui"]`.
    pub forms: Vec<String>,
}

impl Dict {
    /// The gloss of sense `number` (1-based, as in [`Sense::number`]) of entry `id`, without
    /// loading the whole entry: one indexed query. For snippets in a results list. `None` if
    /// the entry has no such sense (or no such id).
    pub fn sense_gloss(&self, id: EntryId, number: u32) -> Result<Option<String>, Error> {
        if number == 0 {
            return Ok(None);
        }
        Ok(self
            .connection()
            .prepare_cached(sql::SENSE_GLOSS)?
            .query_row([id.0, i64::from(number) - 1], |r| r.get(0))
            .optional()?)
    }

    /// Loads the full entry `id`: six indexed queries (entry, senses, examples, translations,
    /// relations, forms), no per-sense queries.
    ///
    /// Errors with [`Error::EntryNotFound`] if there is no such id.
    pub fn entry(&self, id: EntryId) -> Result<Entry, Error> {
        let conn = self.connection();
        let (summary, ipa) = conn
            .prepare_cached(sql::ENTRY)?
            .query_row([id.0], |r| Ok((EntrySummary::from_row(r, 0)?, r.get(6)?)))
            .optional()?
            .ok_or(Error::EntryNotFound(id))?;

        let mut senses: Vec<Sense> = Vec::new();
        let mut sense_ix: HashMap<i64, usize> = HashMap::new();
        {
            let mut st = conn.prepare_cached(sql::SENSES)?;
            let rows = st.query_map([id.0], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (sid, _ord, gloss, tags) = row?;
                sense_ix.insert(sid, senses.len());
                senses.push(Sense {
                    number: u32::try_from(senses.len() + 1).unwrap_or(u32::MAX),
                    gloss,
                    tags: split_tags(tags.as_deref()),
                    examples: Vec::new(),
                    translations: Vec::new(),
                    gloss_terms: Vec::new(),
                    synonyms: Vec::new(),
                    antonyms: Vec::new(),
                });
            }
        }

        {
            let mut st = conn.prepare_cached(sql::EXAMPLES)?;
            let rows = st.query_map([id.0], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            for row in rows {
                let (sid, text, translation) = row?;
                if let Some(&i) = sense_ix.get(&sid) {
                    senses[i].examples.push(Example { text, translation });
                }
            }
        }

        let mut unmatched_translations: Vec<TranslationGroup> = Vec::new();
        {
            let mut st = conn.prepare_cached(sql::TRANSLATIONS)?;
            let rows = st.query_map([id.0], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Lang>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (sid, label, lang, term, tags, source) = row?;
                let sense = sid.and_then(|s| sense_ix.get(&s).copied());
                match (sense, source.as_str()) {
                    (Some(i), "gloss") => senses[i].gloss_terms.push(term),
                    (Some(i), _) => senses[i].translations.push(Translation {
                        term,
                        lang,
                        tags: split_tags(tags.as_deref()),
                        label,
                    }),
                    (None, _) => {
                        let t = Translation {
                            term,
                            lang,
                            tags: split_tags(tags.as_deref()),
                            label: label.clone(),
                        };
                        match unmatched_translations.iter_mut().find(|g| g.label == label) {
                            Some(g) => g.translations.push(t),
                            None => unmatched_translations.push(TranslationGroup {
                                label,
                                translations: vec![t],
                            }),
                        }
                    }
                }
            }
        }

        let mut relation_groups: Vec<RelationGroup> = Vec::new();
        {
            let mut st = conn.prepare_cached(sql::RELATIONS)?;
            let rows = st.query_map([id.0], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            for row in rows {
                let (sid, kind, label, term, source) = row?;
                let Some(source) = RelationSource::from_db(&source) else {
                    continue;
                };
                let syn = match kind.as_str() {
                    "syn" => true,
                    "ant" => false,
                    _ => continue,
                };
                if let Some(i) = sid.and_then(|s| sense_ix.get(&s).copied()) {
                    let rel = Relation {
                        term,
                        label,
                        source,
                    };
                    if syn {
                        senses[i].synonyms.push(rel);
                    } else {
                        senses[i].antonyms.push(rel);
                    }
                    continue;
                }
                let g = match relation_groups
                    .iter()
                    .position(|g| g.source == source && g.label == label)
                {
                    Some(p) => &mut relation_groups[p],
                    None => {
                        relation_groups.push(RelationGroup {
                            source,
                            label,
                            synonyms: Vec::new(),
                            antonyms: Vec::new(),
                        });
                        relation_groups.last_mut().expect("just pushed")
                    }
                };
                if syn {
                    g.synonyms.push(term);
                } else {
                    g.antonyms.push(term);
                }
            }
        }
        // Wiktionary groups before OEWN groups; stable within each.
        relation_groups.sort_by_key(|g| g.source == RelationSource::Oewn);

        let inflections = inflection_table(forms::for_entry(conn, id.0)?);

        Ok(Entry {
            summary,
            ipa,
            senses,
            unmatched_translations,
            relation_groups,
            inflections,
        })
    }
}

fn split_tags(tags: Option<&str>) -> Vec<String> {
    tags.map(|t| t.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Groups `forms` rows into table rows: per form, near-duplicate tag sets are merged; then
/// forms sharing a tag set form one row.
fn inflection_table(rows: Vec<forms::FormRow>) -> Vec<Inflection> {
    let mut per_form: Vec<(String, Vec<Vec<String>>)> = Vec::new();
    for r in rows {
        match per_form.iter_mut().find(|f| f.0 == r.form) {
            Some(f) => f.1.push(r.tags),
            None => per_form.push((r.form, vec![r.tags])),
        }
    }
    let mut table: Vec<Inflection> = Vec::new();
    for (form, sets) in per_form {
        for tags in merge_tag_sets(sets) {
            match table.iter_mut().find(|i| i.tags == tags) {
                Some(i) => {
                    if !i.forms.contains(&form) {
                        i.forms.push(form.clone());
                    }
                }
                None => {
                    let label = if tags.is_empty() {
                        "other".to_owned()
                    } else {
                        describe_tags(&tags)
                    };
                    table.push(Inflection {
                        tags,
                        label,
                        forms: vec![form.clone()],
                    });
                }
            }
        }
    }
    table.sort_by_cached_key(|i| table_order(&i.tags));
    table
}

impl Entry {
    /// "Copy the entry as plain text": headword line, numbered senses with tags, examples,
    /// translations and relations, then unmatched translations, relation groups and forms.
    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        let s = &self.summary;
        let _ = write!(out, "{}", s.heading());
        if let Some(ipa) = &self.ipa {
            let _ = write!(out, "  {ipa}");
        }
        out.push('\n');
        for sense in &self.senses {
            let _ = write!(out, "{}. ", sense.number);
            if !sense.tags.is_empty() {
                let _ = write!(out, "({}) ", sense.tags.join(", "));
            }
            let _ = writeln!(out, "{}", sense.gloss);
            for ex in &sense.examples {
                match &ex.translation {
                    Some(t) => {
                        let _ = writeln!(out, "   · {} — {t}", ex.text);
                    }
                    None => {
                        let _ = writeln!(out, "   · {}", ex.text);
                    }
                }
            }
            if !sense.translations.is_empty() {
                let lang = sense.translations[0].lang;
                let terms: Vec<String> = sense.translations.iter().map(translation_text).collect();
                let _ = writeln!(out, "   {lang}: {}", terms.join(", "));
            }
            if !sense.gloss_terms.is_empty() {
                let _ = writeln!(out, "   en: {}", sense.gloss_terms.join(", "));
            }
            for (name, rels) in [("syn", &sense.synonyms), ("ant", &sense.antonyms)] {
                if !rels.is_empty() {
                    let terms: Vec<String> = rels
                        .iter()
                        .map(|r| format!("{} [{}]", r.term, r.source.as_str()))
                        .collect();
                    let _ = writeln!(out, "   {name}: {}", terms.join(", "));
                }
            }
        }
        if !self.unmatched_translations.is_empty() {
            out.push_str("Translations:\n");
            for g in &self.unmatched_translations {
                let terms: Vec<String> = g.translations.iter().map(translation_text).collect();
                match &g.label {
                    Some(l) => {
                        let _ = writeln!(out, "  {l}: {}", terms.join(", "));
                    }
                    None => {
                        let _ = writeln!(out, "  {}", terms.join(", "));
                    }
                }
            }
        }
        if !self.relation_groups.is_empty() {
            out.push_str("Synonyms and antonyms:\n");
            for g in &self.relation_groups {
                let _ = write!(out, "  [{}]", g.source.label());
                if let Some(l) = &g.label {
                    let _ = write!(out, " {l}:");
                }
                out.push('\n');
                if !g.synonyms.is_empty() {
                    let _ = writeln!(out, "    syn: {}", g.synonyms.join(", "));
                }
                if !g.antonyms.is_empty() {
                    let _ = writeln!(out, "    ant: {}", g.antonyms.join(", "));
                }
            }
        }
        if !self.inflections.is_empty() {
            out.push_str("Forms:\n");
            for i in &self.inflections {
                let _ = writeln!(out, "  {}: {}", i.label, i.forms.join(", "));
            }
        }
        out
    }
}

/// `term (tags)`.
fn translation_text(t: &Translation) -> String {
    if t.tags.is_empty() {
        t.term.clone()
    } else {
        format!("{} ({})", t.term, t.tags.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(form: &str, tags: &str) -> forms::FormRow {
        forms::FormRow {
            form: form.into(),
            entry_id: 1,
            tags: tags.split_whitespace().map(str::to_owned).collect(),
        }
    }

    #[test]
    fn inflection_table_merges_and_orders() {
        let t = inflection_table(vec![
            row("canto", "first-person indicative present singular"),
            row("canto", "first-person present singular"),
            row("cantamos", "first-person indicative plural present"),
            row("cantamos", "first-person indicative plural preterite"),
            row("cantado", "participle past"),
            row("canté", "first-person preterite singular"),
        ]);
        let got: Vec<(String, Vec<String>)> = t.into_iter().map(|i| (i.label, i.forms)).collect();
        let want = [
            ("past participle", vec!["cantado"]),
            ("1st pers. sing. present indicative", vec!["canto"]),
            ("1st pers. pl. present indicative", vec!["cantamos"]),
            ("1st pers. sing. preterite", vec!["canté"]),
            ("1st pers. pl. preterite indicative", vec!["cantamos"]),
        ];
        let want: Vec<(String, Vec<String>)> = want
            .into_iter()
            .map(|(l, f)| (l.to_owned(), f.into_iter().map(str::to_owned).collect()))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn inflection_table_groups_forms_and_labels_empty() {
        let t = inflection_table(vec![row("a", "plural"), row("b", "plural"), row("c", "")]);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].forms, ["a", "b"]);
        assert_eq!(t[1].label, "other");
    }
}
