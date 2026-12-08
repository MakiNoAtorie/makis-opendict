//! The full entry for the entry view ([`Dict::entry`]), and its plain-text rendering.

use std::collections::HashMap;
use std::fmt::Write as _;

use rusqlite::OptionalExtension as _;

use crate::tags::{describe_tags, merge_tag_sets, table_order};
use crate::types::{Direction, EntryId, EntrySummary, Lang};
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
    /// Every relation (synonyms, related words, antonyms), by meaning group: groups attached
    /// to a sense (in sense order), then Wiktionary label groups, then WordNet synset groups
    /// (with the Moby terms attached to the synset), then the unattached Moby group. Holds the
    /// [`RelationView::Full`] view; [`Entry::relation_groups_in`] filters it.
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
    ///
    /// Relations attached to this sense are in [`Entry::relation_groups`]
    /// ([`GroupAnchor::Sense`]); see [`Entry::sense_relations`].
    pub gloss_terms: Vec<String>,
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
    /// Moby Thesaurus II (`syn` rows only; see SPEC "Synonyms view").
    Moby,
}

impl RelationSource {
    /// The DB value: `wikt`, `oewn` or `moby`.
    pub fn as_str(self) -> &'static str {
        match self {
            RelationSource::Wiktionary => "wikt",
            RelationSource::Oewn => "oewn",
            RelationSource::Moby => "moby",
        }
    }

    /// Display name: `Wiktionary`, `WordNet` or `Moby Thesaurus`.
    pub fn label(self) -> &'static str {
        match self {
            RelationSource::Wiktionary => "Wiktionary",
            RelationSource::Oewn => "WordNet",
            RelationSource::Moby => "Moby Thesaurus",
        }
    }

    /// Parses a DB value; `None` for an unknown source (rows a newer importer wrote).
    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "wikt" => Some(RelationSource::Wiktionary),
            "oewn" => Some(RelationSource::Oewn),
            "moby" => Some(RelationSource::Moby),
            _ => None,
        }
    }
}

/// `relations.kind`: how a related term relates to the entry (SPEC "Synonyms view").
///
/// The declaration order is the display precedence within a meaning group, except that
/// antonyms are always shown last and deduplicated separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RelationKind {
    /// Same meaning (`syn`).
    Synonym,
    /// Close in meaning: OEWN `similar` / `also` (`similar`).
    Similar,
    /// A more specific word: OEWN hyponym, Wiktionary `hyponyms` (`narrower`).
    Narrower,
    /// Another word of the same kind: OEWN sister term, Wiktionary `coordinate_terms` (`sibling`).
    Sibling,
    /// A more general word: OEWN hypernym, Wiktionary `hypernyms` (`broader`).
    Broader,
    /// Wiktionary `related` (`related`).
    Related,
    /// Opposite meaning (`ant`).
    Antonym,
}

impl RelationKind {
    /// Every kind, in declaration order.
    pub const ALL: [RelationKind; 7] = [
        RelationKind::Synonym,
        RelationKind::Similar,
        RelationKind::Narrower,
        RelationKind::Sibling,
        RelationKind::Broader,
        RelationKind::Related,
        RelationKind::Antonym,
    ];

    /// The DB value.
    pub fn as_str(self) -> &'static str {
        match self {
            RelationKind::Synonym => "syn",
            RelationKind::Similar => "similar",
            RelationKind::Narrower => "narrower",
            RelationKind::Sibling => "sibling",
            RelationKind::Broader => "broader",
            RelationKind::Related => "related",
            RelationKind::Antonym => "ant",
        }
    }

    /// The tier heading in the Synonyms view. `Similar` shares the Synonyms tier.
    pub fn label(self) -> &'static str {
        match self {
            RelationKind::Synonym | RelationKind::Similar => "Synonyms",
            RelationKind::Narrower => "More specific",
            RelationKind::Sibling => "Same kind",
            RelationKind::Broader => "More general",
            RelationKind::Related => "Related",
            RelationKind::Antonym => "Antonyms",
        }
    }

    /// Parses a DB value; `None` for an unknown kind (rows a newer importer wrote).
    pub fn from_db(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// The tiers of the Synonyms view, in display order (`Similar` is shown in the Synonyms
    /// tier, so it is not one).
    pub const TIERS: [RelationKind; 6] = [
        RelationKind::Synonym,
        RelationKind::Narrower,
        RelationKind::Sibling,
        RelationKind::Broader,
        RelationKind::Related,
        RelationKind::Antonym,
    ];

    /// The tier this kind is shown in: `Similar` → `Synonym`, every other kind itself.
    pub fn tier(self) -> RelationKind {
        match self {
            RelationKind::Similar => RelationKind::Synonym,
            k => k,
        }
    }
}

/// Which relations a view shows (SPEC "Synonyms view", "Display").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelationView {
    /// The ES→EN and EN→ES directions: only `syn` and `ant` rows from OEWN and Wiktionary.
    Basic,
    /// The Synonyms direction, copy as text and `dict-cli`: every kind and source.
    Full,
}

impl RelationView {
    /// The view a direction shows.
    pub fn of(dir: Direction) -> Self {
        match dir {
            Direction::Synonyms => RelationView::Full,
            Direction::EsEn | Direction::EnEs => RelationView::Basic,
        }
    }
}

/// The title of the [`GroupAnchor::MobyUnattached`] group.
pub const MOBY_UNATTACHED_TITLE: &str = "More from Moby Thesaurus (all senses)";

/// One related term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelatedTerm {
    pub term: String,
    /// The row's kind ([`RelationKind::Similar`] terms sit in the Synonyms tier).
    pub kind: RelationKind,
    pub source: RelationSource,
    /// An offensive term (a slur): shown marked "(offensive)" (`relations.flags` bit
    /// [`REL_FLAG_OFFENSIVE`]).
    pub offensive: bool,
}

/// `relations.flags` bit: the term is offensive (SPEC "Synonyms view").
pub const REL_FLAG_OFFENSIVE: i64 = 1;

impl RelatedTerm {
    /// Whether `view` shows this term.
    pub fn in_view(&self, view: RelationView) -> bool {
        match view {
            RelationView::Full => true,
            RelationView::Basic => {
                matches!(self.kind, RelationKind::Synonym | RelationKind::Antonym)
                    && self.source != RelationSource::Moby
            }
        }
    }
}

/// The terms of one tier of a meaning group ("Synonyms", "More specific", ...), in DB row
/// order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationTier {
    /// The tier: [`RelationKind::tier`] of its terms' kinds, so never `Similar`.
    pub kind: RelationKind,
    /// Never empty.
    pub terms: Vec<RelatedTerm>,
}

impl RelationTier {
    /// The tier heading: "Synonyms", "More specific", "Same kind", "More general",
    /// "Related" or "Antonyms". A Synonyms tier that holds only Moby terms is titled "Close in
    /// meaning" instead (SPEC "Display"): those are thesaurus neighbours, not WordNet or
    /// Wiktionary synonyms. This is the rule for the tiers of attached groups; the unattached
    /// Moby group keeps "Synonyms" under its own title, see [`RelationGroup::tier_heading`],
    /// which is what every display uses.
    pub fn heading(&self) -> &'static str {
        if self.kind == RelationKind::Synonym
            && self.terms.iter().all(|t| t.source == RelationSource::Moby)
        {
            CLOSE_IN_MEANING
        } else {
            self.kind.label()
        }
    }
}

/// The heading of a Synonyms tier with only attached Moby terms.
pub const CLOSE_IN_MEANING: &str = "Close in meaning";

/// What a meaning group belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupAnchor {
    /// Rows attached to sense `n` (1-based, as in [`Sense::number`]), any source.
    Sense(u32),
    /// Wiktionary rows not matched to a sense, sharing a sense label (`None`: no label).
    Wiktionary,
    /// One WordNet synset (label: its definition): OEWN rows plus the Moby terms attached
    /// to it.
    WordNet,
    /// Moby terms attached to no synset; titled [`MOBY_UNATTACHED_TITLE`], shown last.
    MobyUnattached,
}

/// One meaning group: its related terms by tier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationGroup {
    pub anchor: GroupAnchor,
    /// [`GroupAnchor::Sense`]: the sense's gloss. Wiktionary: the sense label (`None`: none).
    /// WordNet: the synset definition. Unattached Moby: `None`.
    pub label: Option<String>,
    /// Non-empty tiers in display order: Synonyms, More specific, Same kind, More general,
    /// Related, Antonyms (the order of [`RelationKind::TIERS`]).
    pub tiers: Vec<RelationTier>,
}

impl RelationGroup {
    /// The tier of `kind` ([`RelationKind::tier`] is applied), if the group has one.
    pub fn tier(&self, kind: RelationKind) -> Option<&RelationTier> {
        let kind = kind.tier();
        self.tiers.iter().find(|t| t.kind == kind)
    }

    /// The heading of one of this group's tiers: [`RelationTier::heading`], except that the
    /// unattached Moby group (whose title already says "Moby Thesaurus") keeps "Synonyms".
    pub fn tier_heading(&self, tier: &RelationTier) -> &'static str {
        if self.anchor == GroupAnchor::MobyUnattached {
            tier.kind.label()
        } else {
            tier.heading()
        }
    }

    /// The group as `view` shows it; `None` if nothing is left.
    pub fn in_view(&self, view: RelationView) -> Option<RelationGroup> {
        let tiers: Vec<RelationTier> = self
            .tiers
            .iter()
            .filter_map(|t| {
                let terms: Vec<RelatedTerm> = t
                    .terms
                    .iter()
                    .filter(|r| r.in_view(view))
                    .cloned()
                    .collect();
                (!terms.is_empty()).then_some(RelationTier {
                    kind: t.kind,
                    terms,
                })
            })
            .collect();
        (!tiers.is_empty()).then(|| RelationGroup {
            anchor: self.anchor,
            label: self.label.clone(),
            tiers,
        })
    }

    /// The group heading: `1. gloss` for a sense, `[Wiktionary] label`, `[WordNet]
    /// definition`, or [`MOBY_UNATTACHED_TITLE`].
    pub fn title(&self) -> String {
        let label = self.label.as_deref().unwrap_or_default();
        let source = match self.anchor {
            GroupAnchor::Sense(n) => return format!("{n}. {label}"),
            GroupAnchor::MobyUnattached => return MOBY_UNATTACHED_TITLE.to_owned(),
            GroupAnchor::Wiktionary => RelationSource::Wiktionary.label(),
            GroupAnchor::WordNet => RelationSource::Oewn.label(),
        };
        if label.is_empty() {
            format!("[{source}]")
        } else {
            format!("[{source}] {label}")
        }
    }

    /// Adds a term to its tier (rows arrive in display order, so this only appends).
    fn push(&mut self, term: RelatedTerm) {
        let kind = term.kind.tier();
        match self.tiers.iter_mut().find(|t| t.kind == kind) {
            Some(t) => t.terms.push(term),
            None => self.tiers.push(RelationTier {
                kind,
                terms: vec![term],
            }),
        }
    }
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

        let relation_groups = load_relations(conn, id.0, &senses, &sense_ix)?;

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

/// The relation rows of entry `id` as meaning groups: one range scan of the `(entry_id, ord)`
/// primary key, rows in `ord` order (the importer's display order), labels joined from
/// `rel_labels`, unknown kinds and sources skipped.
///
/// A group is keyed by `(anchor, label text)` (a sense group by its sense alone). Groups are
/// shown in the order of their first row and never re-sorted: the importer decides the group
/// order (SPEC "Row order"). The rows of a group are contiguous in a current DB; a row whose
/// key matches an earlier group still joins that group, so an interleaved layout cannot show
/// one meaning twice. Within a group the tiers are in [`RelationKind::TIERS`] order and the
/// terms of a tier keep row order.
fn load_relations(
    conn: &rusqlite::Connection,
    id: i64,
    senses: &[Sense],
    sense_ix: &HashMap<i64, usize>,
) -> Result<Vec<RelationGroup>, Error> {
    let mut groups: Vec<RelationGroup> = Vec::new();
    let mut st = conn.prepare_cached(sql::RELATIONS)?;
    let mut rows = st.query([id])?;
    while let Some(r) = rows.next()? {
        let Some(kind) =
            RelationKind::from_db(r.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?)
        else {
            continue;
        };
        let Some(source) =
            RelationSource::from_db(r.get_ref(4)?.as_str().map_err(rusqlite::Error::from)?)
        else {
            continue;
        };
        let sense = r
            .get::<_, Option<i64>>(0)?
            .and_then(|s| sense_ix.get(&s).copied());
        // Borrowed: the label is copied only when it starts a new group.
        let row_label: Option<&str> = r
            .get_ref(2)?
            .as_str_or_null()
            .map_err(rusqlite::Error::from)?;
        // A sense group is identified by its sense alone (its label is the gloss).
        let (anchor, label) = match (sense, source) {
            (Some(i), _) => (GroupAnchor::Sense(senses[i].number), None),
            (None, RelationSource::Wiktionary) => (GroupAnchor::Wiktionary, row_label),
            (None, RelationSource::Oewn) => (GroupAnchor::WordNet, row_label),
            (None, RelationSource::Moby) => match row_label {
                Some(l) => (GroupAnchor::WordNet, Some(l)),
                None => (GroupAnchor::MobyUnattached, None),
            },
        };
        let term = RelatedTerm {
            term: r.get(3)?,
            kind,
            source,
            offensive: r.get::<_, i64>(5)? & REL_FLAG_OFFENSIVE != 0,
        };
        let same = |g: &RelationGroup| {
            g.anchor == anchor
                && (matches!(anchor, GroupAnchor::Sense(_)) || g.label.as_deref() == label)
        };
        // Rows of one group are contiguous in a current DB: search from the last group.
        let g = match groups.iter().rposition(same) {
            Some(p) => &mut groups[p],
            None => {
                let label = match sense {
                    Some(i) => Some(senses[i].gloss.clone()),
                    None => label.map(str::to_owned),
                };
                groups.push(RelationGroup {
                    anchor,
                    label,
                    tiers: Vec::new(),
                });
                groups.last_mut().expect("just pushed")
            }
        };
        g.push(term);
    }
    // Tiers in display order (a stable sort: terms are never re-sorted). Groups stay in row
    // order.
    for g in &mut groups {
        g.tiers.sort_by_key(|t| t.kind);
    }
    Ok(groups)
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

/// What marks an offensive term: plain text and the CLI print `term (offensive)`, and the GUI
/// shows the same words as a separate, unlinked seg after the term.
pub const OFFENSIVE_TAG: &str = "offensive";

/// One line per tier, `{indent}Heading: term, term, ...`, every term.
fn write_tiers(out: &mut String, g: &RelationGroup, indent: &str) {
    for t in &g.tiers {
        let _ = write!(out, "{indent}{}: ", g.tier_heading(t));
        for (i, r) in t.terms.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&r.term);
            if r.offensive {
                let _ = write!(out, " ({OFFENSIVE_TAG})");
            }
        }
        out.push('\n');
    }
}

impl Entry {
    /// The relation groups `view` shows (filtered copies; groups left empty are dropped).
    pub fn relation_groups_in(&self, view: RelationView) -> Vec<RelationGroup> {
        self.relation_groups
            .iter()
            .filter_map(|g| g.in_view(view))
            .collect()
    }

    /// The group of relations attached to sense `number`, if any (every view).
    pub fn sense_relations(&self, number: u32) -> Option<&RelationGroup> {
        self.relation_groups
            .iter()
            .find(|g| g.anchor == GroupAnchor::Sense(number))
    }

    /// "Copy the entry as plain text": headword line, numbered senses with tags, examples,
    /// translations and the relations attached to the sense, then unmatched translations,
    /// the other relation groups and forms. Relations are in the [`RelationView::Full`] view:
    /// every tier, with its heading, untruncated.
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
            if let Some(g) = self.sense_relations(sense.number) {
                write_tiers(&mut out, g, "   ");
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
        let mut groups = self
            .relation_groups
            .iter()
            .filter(|g| !matches!(g.anchor, GroupAnchor::Sense(_)))
            .peekable();
        if groups.peek().is_some() {
            out.push_str("Synonyms and related words:\n");
            for g in groups {
                let _ = writeln!(out, "  {}:", g.title());
                write_tiers(&mut out, g, "    ");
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

    /// A relation row `(sense_id, kind, label, term, source)`.
    type Row<'a> = (Option<i64>, &'a str, Option<&'a str>, &'a str, &'a str);

    /// A `Dict` over an in-memory DB with one `en` entry (id 1, `happy`, two senses with ids
    /// 10 and 11) and `rels` as relation rows `(sense_id, kind, label, term, source)`,
    /// inserted in the given order.
    fn rel_dict(rels: &[Row<'_>]) -> Dict {
        rel_dict_flagged(rels, &[])
    }

    /// [`rel_dict`], with the rows whose term is in `offensive` flagged offensive.
    fn rel_dict_flagged(rels: &[Row<'_>], offensive: &[&str]) -> Dict {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::create_dict_schema(&conn).unwrap();
        crate::create_dict_indexes(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO entries(id, lang, word, word_fold, pos, n_senses) \
               VALUES (1, 'en', 'happy', 'happy', 'adj', 2);
             INSERT INTO senses(id, entry_id, ord, gloss) VALUES (10, 1, 0, 'Feeling joy.');
             INSERT INTO senses(id, entry_id, ord, gloss) VALUES (11, 1, 1, 'Fortunate.');",
        )
        .unwrap();
        for (ord, r) in rels.iter().enumerate() {
            if let Some(l) = r.2 {
                conn.execute("INSERT OR IGNORE INTO rel_labels(label) VALUES (?1)", [l])
                    .unwrap();
            }
            conn.execute(
                "INSERT INTO relations(entry_id, ord, sense_id, kind, label_id, term, source, flags) \
                 VALUES (1, ?1, ?2, ?3, (SELECT id FROM rel_labels WHERE label = ?4), ?5, ?6, ?7)",
                (
                    ord as i64,
                    r.0,
                    r.1,
                    r.2,
                    r.3,
                    r.4,
                    i64::from(offensive.contains(&r.3)) * REL_FLAG_OFFENSIVE,
                ),
            )
            .unwrap();
        }
        Dict::from_connection(conn, std::path::Path::new(":memory:")).unwrap()
    }

    const DEF: Option<&str> = Some("enjoying or showing joy");

    /// Rows in the importer's display order (SPEC "Row order": meaning groups, then the
    /// unlabelled Wiktionary group, then the unattached Moby group), plus unknown kinds and
    /// sources the loader must cope with.
    fn sample_rows() -> Vec<Row<'static>> {
        vec![
            (Some(10), "syn", None, "cheerful", "wikt"),
            (Some(10), "narrower", None, "elated", "wikt"),
            (Some(10), "ant", None, "sad", "wikt"),
            (Some(11), "syn", Some("luck"), "lucky", "wikt"),
            (None, "syn", Some("lucky"), "fortunate", "wikt"),
            // WordNet synset group: syn, similar, narrower, attached Moby syn, sibling,
            // broader, related, ant. `zest` before `blithe`: row order, not alphabetical.
            (None, "syn", DEF, "zest", "oewn"),
            (None, "syn", DEF, "blithe", "oewn"),
            (None, "similar", DEF, "pleased", "oewn"),
            (None, "narrower", DEF, "ecstatic", "oewn"),
            (None, "syn", DEF, "chuffed", "moby"),
            (None, "sibling", DEF, "content", "oewn"),
            (None, "broader", DEF, "emotional", "oewn"),
            (None, "ant", DEF, "unhappy", "oewn"),
            (None, "frobnicate", DEF, "unknown-kind", "oewn"),
            (None, "syn", DEF, "unknown-source", "thesaurus.com"),
            // The unlabelled Wiktionary group, then the unattached Moby group.
            (None, "related", None, "happiness", "wikt"),
            (None, "syn", None, "jolly", "moby"),
            (None, "syn", None, "gay", "moby"),
        ]
    }

    type Shape = (
        GroupAnchor,
        Option<String>,
        Vec<(&'static str, Vec<String>)>,
    );

    fn shape(groups: &[RelationGroup]) -> Vec<Shape> {
        groups
            .iter()
            .map(|g| {
                (
                    g.anchor,
                    g.label.clone(),
                    g.tiers
                        .iter()
                        .map(|t| {
                            (
                                g.tier_heading(t),
                                t.terms.iter().map(|r| r.term.clone()).collect(),
                            )
                        })
                        .collect(),
                )
            })
            .collect()
    }

    /// `(anchor, label, [(tier heading, terms)])`.
    type WantGroup<'a> = (
        GroupAnchor,
        Option<&'a str>,
        &'a [(&'static str, &'a [&'a str])],
    );

    fn want(rows: &[WantGroup<'_>]) -> Vec<Shape> {
        rows.iter()
            .map(|(a, l, tiers)| {
                (
                    *a,
                    l.map(str::to_owned),
                    tiers
                        .iter()
                        .map(|(h, ts)| (*h, ts.iter().map(|t| (*t).to_owned()).collect()))
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn relations_grouped_by_meaning_then_tier_in_row_order() {
        let d = rel_dict(&sample_rows());
        let e = d.entry(EntryId(1)).unwrap();
        assert_eq!(
            shape(&e.relation_groups),
            want(&[
                (
                    GroupAnchor::Sense(1),
                    Some("Feeling joy."),
                    &[
                        ("Synonyms", &["cheerful"]),
                        ("More specific", &["elated"]),
                        ("Antonyms", &["sad"]),
                    ],
                ),
                (
                    GroupAnchor::Sense(2),
                    Some("Fortunate."),
                    &[("Synonyms", &["lucky"])]
                ),
                (
                    GroupAnchor::Wiktionary,
                    Some("lucky"),
                    &[("Synonyms", &["fortunate"])]
                ),
                (
                    GroupAnchor::WordNet,
                    DEF,
                    &[
                        ("Synonyms", &["zest", "blithe", "pleased", "chuffed"]),
                        ("More specific", &["ecstatic"]),
                        ("Same kind", &["content"]),
                        ("More general", &["emotional"]),
                        ("Antonyms", &["unhappy"]),
                    ],
                ),
                (
                    GroupAnchor::Wiktionary,
                    None,
                    &[("Related", &["happiness"])]
                ),
                (
                    GroupAnchor::MobyUnattached,
                    None,
                    &[("Synonyms", &["jolly", "gay"])]
                ),
            ])
        );
        // Kinds and sources are kept per term.
        let wn = &e.relation_groups[3];
        let syn = wn.tier(RelationKind::Similar).unwrap();
        assert_eq!(syn.kind, RelationKind::Synonym);
        let kinds: Vec<(RelationKind, RelationSource)> =
            syn.terms.iter().map(|r| (r.kind, r.source)).collect();
        assert_eq!(
            kinds,
            [
                (RelationKind::Synonym, RelationSource::Oewn),
                (RelationKind::Synonym, RelationSource::Oewn),
                (RelationKind::Similar, RelationSource::Oewn),
                (RelationKind::Synonym, RelationSource::Moby),
            ]
        );
        assert_eq!(
            e.sense_relations(1).map(RelationGroup::title).as_deref(),
            Some("1. Feeling joy.")
        );
        assert_eq!(wn.title(), "[WordNet] enjoying or showing joy");
        assert_eq!(e.relation_groups[4].title(), "[Wiktionary]");
        assert_eq!(
            e.relation_groups[5].title(),
            "More from Moby Thesaurus (all senses)"
        );
    }

    #[test]
    fn basic_view_keeps_only_syn_and_ant_from_oewn_and_wikt() {
        let d = rel_dict(&sample_rows());
        let e = d.entry(EntryId(1)).unwrap();
        assert_eq!(
            shape(&e.relation_groups_in(RelationView::Basic)),
            want(&[
                (
                    GroupAnchor::Sense(1),
                    Some("Feeling joy."),
                    &[("Synonyms", &["cheerful"]), ("Antonyms", &["sad"])],
                ),
                (
                    GroupAnchor::Sense(2),
                    Some("Fortunate."),
                    &[("Synonyms", &["lucky"])]
                ),
                (
                    GroupAnchor::Wiktionary,
                    Some("lucky"),
                    &[("Synonyms", &["fortunate"])]
                ),
                (
                    GroupAnchor::WordNet,
                    DEF,
                    &[
                        ("Synonyms", &["zest", "blithe"]),
                        ("Antonyms", &["unhappy"])
                    ],
                ),
            ])
        );
        assert_eq!(e.relation_groups_in(RelationView::Full), e.relation_groups);
        assert_eq!(RelationView::of(Direction::Synonyms), RelationView::Full);
        assert_eq!(RelationView::of(Direction::EnEs), RelationView::Basic);
        assert_eq!(RelationView::of(Direction::EsEn), RelationView::Basic);
    }

    #[test]
    fn plain_text_prints_every_tier() {
        let many: Vec<String> = (0..40).map(|i| format!("w{i}")).collect();
        let mut rows: Vec<Row<'_>> = sample_rows();
        // A long tier is printed whole.
        for w in &many {
            rows.push((None, "syn", None, w.as_str(), "moby"));
        }
        let d = rel_dict(&rows);
        let text = d.entry(EntryId(1)).unwrap().to_plain_text();
        let moby = format!("jolly, gay, {}", many.join(", "));
        assert_eq!(
            text,
            format!(
                "happy (adj)\n\
                 1. Feeling joy.\n   \
                 Synonyms: cheerful\n   \
                 More specific: elated\n   \
                 Antonyms: sad\n\
                 2. Fortunate.\n   \
                 Synonyms: lucky\n\
                 Synonyms and related words:\n  \
                 [Wiktionary] lucky:\n    \
                 Synonyms: fortunate\n  \
                 [WordNet] enjoying or showing joy:\n    \
                 Synonyms: zest, blithe, pleased, chuffed\n    \
                 More specific: ecstatic\n    \
                 Same kind: content\n    \
                 More general: emotional\n    \
                 Antonyms: unhappy\n  \
                 [Wiktionary]:\n    \
                 Related: happiness\n  \
                 More from Moby Thesaurus (all senses):\n    \
                 Synonyms: {moby}\n"
            )
        );
    }

    /// `(anchor, label)` of each group, in order.
    fn order(e: &Entry) -> Vec<(GroupAnchor, Option<&str>)> {
        e.relation_groups
            .iter()
            .map(|g| (g.anchor, g.label.as_deref()))
            .collect()
    }

    #[test]
    fn groups_follow_row_order_not_class_order() {
        // The importer's order wins: unattached Moby first, a WordNet group before a sense
        // group and a Wiktionary label group: no class sort.
        let rows: Vec<Row<'_>> = vec![
            (None, "syn", None, "jolly", "moby"),
            (None, "syn", DEF, "zest", "oewn"),
            (Some(11), "syn", None, "lucky", "wikt"),
            (None, "syn", Some("lucky"), "fortunate", "wikt"),
            (Some(10), "syn", None, "cheerful", "wikt"),
        ];
        let e = rel_dict(&rows).entry(EntryId(1)).unwrap();
        assert_eq!(
            order(&e),
            [
                (GroupAnchor::MobyUnattached, None),
                (GroupAnchor::WordNet, DEF),
                (GroupAnchor::Sense(2), Some("Fortunate.")),
                (GroupAnchor::Wiktionary, Some("lucky")),
                (GroupAnchor::Sense(1), Some("Feeling joy.")),
            ]
        );
    }

    #[test]
    fn interleaved_groups_merge_by_anchor_and_label_text() {
        // Two WordNet synsets, a Wiktionary label group and a sense group, interleaved. A row
        // joins the group with the same (anchor, label text); groups are in order of first row,
        // and terms keep row order within a tier. Tiers come out in kind order.
        let other = Some("another definition");
        let rows: Vec<Row<'_>> = vec![
            (None, "syn", DEF, "a1", "oewn"),
            (None, "syn", other, "b1", "oewn"),
            (Some(10), "syn", None, "s1", "wikt"),
            (None, "narrower", DEF, "a2", "oewn"),
            (None, "syn", Some("lucky"), "w1", "wikt"),
            (None, "syn", other, "b2", "oewn"),
            (None, "ant", DEF, "a3", "oewn"),
            (Some(10), "ant", None, "s2", "wikt"),
            (None, "syn", DEF, "a4", "oewn"),
            (None, "syn", Some("lucky"), "w2", "wikt"),
            // The same text under a Wiktionary anchor is a different group.
            (None, "syn", DEF, "w3", "wikt"),
            // Moby attached to a synset joins the WordNet group of that definition.
            (None, "syn", other, "b3", "moby"),
        ];
        let e = rel_dict(&rows).entry(EntryId(1)).unwrap();
        assert_eq!(
            shape(&e.relation_groups),
            want(&[
                (
                    GroupAnchor::WordNet,
                    DEF,
                    &[
                        ("Synonyms", &["a1", "a4"]),
                        ("More specific", &["a2"]),
                        ("Antonyms", &["a3"]),
                    ],
                ),
                (
                    GroupAnchor::WordNet,
                    other,
                    &[("Synonyms", &["b1", "b2", "b3"])]
                ),
                (
                    GroupAnchor::Sense(1),
                    Some("Feeling joy."),
                    &[("Synonyms", &["s1"]), ("Antonyms", &["s2"])],
                ),
                (
                    GroupAnchor::Wiktionary,
                    Some("lucky"),
                    &[("Synonyms", &["w1", "w2"])]
                ),
                (GroupAnchor::Wiktionary, DEF, &[("Synonyms", &["w3"])]),
            ])
        );
    }

    #[test]
    fn close_in_meaning_is_a_synonyms_tier_of_only_attached_moby_terms() {
        let rows: Vec<Row<'_>> = vec![
            // Only Moby: "Close in meaning".
            (None, "syn", DEF, "chuffed", "moby"),
            (None, "syn", DEF, "elated", "moby"),
            (None, "narrower", DEF, "ecstatic", "oewn"),
            // A `similar` row from OEWN keeps "Synonyms", even with Moby terms after it.
            (None, "similar", Some("other"), "pleased", "oewn"),
            (None, "syn", Some("other"), "glad", "moby"),
            // A WordNet synonym too.
            (None, "syn", Some("third"), "merry", "oewn"),
            (None, "syn", Some("third"), "jolly", "moby"),
            // The unattached group keeps "Synonyms" under its own title.
            (None, "syn", None, "gay", "moby"),
        ];
        let e = rel_dict(&rows).entry(EntryId(1)).unwrap();
        let heads: Vec<Vec<&str>> = e
            .relation_groups
            .iter()
            .map(|g| g.tiers.iter().map(|t| g.tier_heading(t)).collect())
            .collect();
        assert_eq!(
            heads,
            [
                vec!["Close in meaning", "More specific"],
                vec!["Synonyms"],
                vec!["Synonyms"],
                vec!["Synonyms"]
            ]
        );
        assert_eq!(e.relation_groups[0].tiers[0].heading(), CLOSE_IN_MEANING);
        let text = e.to_plain_text();
        assert!(
            text.contains(
                "  [WordNet] enjoying or showing joy:\n    Close in meaning: chuffed, elated\n    More specific: ecstatic\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("More from Moby Thesaurus (all senses):\n    Synonyms: gay\n"),
            "{text}"
        );
        // The Basic view drops Moby (and `similar`), so only the WordNet synonym is left.
        let basic = e.relation_groups_in(RelationView::Basic);
        assert_eq!(basic.len(), 1);
        assert_eq!(basic[0].tier_heading(&basic[0].tiers[0]), "Synonyms");
    }

    #[test]
    fn offensive_terms_are_flagged_and_marked_in_plain_text() {
        let rows: Vec<Row<'_>> = vec![
            (Some(10), "syn", None, "cheerful", "wikt"),
            (Some(10), "syn", None, "slur", "wikt"),
            (None, "syn", None, "othersl", "moby"),
        ];
        let e = rel_dict_flagged(&rows, &["slur", "othersl"])
            .entry(EntryId(1))
            .unwrap();
        let t = &e.sense_relations(1).unwrap().tiers[0].terms;
        assert_eq!(
            t.iter().map(|r| r.offensive).collect::<Vec<_>>(),
            [false, true]
        );
        let text = e.to_plain_text();
        assert!(
            text.contains("Synonyms: cheerful, slur (offensive)\n"),
            "{text}"
        );
        assert!(text.contains("Synonyms: othersl (offensive)\n"), "{text}");
        assert_eq!(text.matches("(offensive)").count(), 2);
        // Unflagged DBs (flags 0) show no marker.
        let e = rel_dict(&rows).entry(EntryId(1)).unwrap();
        assert!(!e.to_plain_text().contains("offensive"));
    }

    #[test]
    fn no_relations_no_groups() {
        let d = rel_dict(&[]);
        let e = d.entry(EntryId(1)).unwrap();
        assert!(e.relation_groups.is_empty());
        assert!(e.sense_relations(1).is_none());
        assert!(!e.to_plain_text().contains("Synonyms"));
    }

    #[test]
    fn relation_tiers_follow_kind_order() {
        assert_eq!(RelationKind::Similar.tier(), RelationKind::Synonym);
        let labels: Vec<&str> = RelationKind::TIERS.iter().map(|k| k.label()).collect();
        assert_eq!(
            labels,
            [
                "Synonyms",
                "More specific",
                "Same kind",
                "More general",
                "Related",
                "Antonyms"
            ]
        );
        assert!(RelationKind::TIERS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(RelationSource::from_db("moby"), Some(RelationSource::Moby));
        assert_eq!(RelationSource::from_db("nope"), None);
    }
}
