//! Generators for WN-LMF 1.3 XML shaped like `english-wordnet-2025.xml.gz` (Open English WordNet).
//!
//! - [`lexicon`], [`synset`], [`lex_entry`]: builders. Describe the synsets (with their member
//!   lemmas) and, where an entry needs more than a bare sense, a [`lex_entry`] with
//!   pronunciations, forms and sense relations. `LexicalEntry` and `Sense` elements are derived
//!   from the synsets' members, so every `Sense` points at a synset that lists its entry.
//! - [`oewn_corpus`]: a curated, deterministic lexicon covering what the importer must handle;
//!   [`relations_lexicon`] and [`quality_lexicon`] for the relation kinds and quality rules.
//! - [`write_xml_gz`]: a gzip writer with no timestamp, so the same XML gives the same bytes.
//!
//! The DOCTYPE names an external DTD URL, as the real file does. A reader must never fetch it:
//! the app is offline.
//!
//! ```
//! use fixtures::wordnet::{lex_entry, lexicon, synset};
//!
//! let xml = lexicon()
//!     .synset(
//!         synset(1151786, 'a')
//!             .member("happy")
//!             .member("glad")
//!             .definition("feeling joy"),
//!     )
//!     .entry(lex_entry("happy", 'a').form("happier"))
//!     .build();
//! assert!(xml.contains(r#"<Lemma writtenForm="happy" partOfSpeech="a"/>"#));
//! assert!(xml.contains(r#"members="oewn-happy-a oewn-glad-a""#));
//! ```

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use flate2::{Compression, GzBuilder};

// ---------------------------------------------------------------------------------------------
// Ids and escaping
// ---------------------------------------------------------------------------------------------

/// The `LexicalEntry` pos of a synset pos: satellite adjectives (`s`) belong to `a` entries.
fn entry_pos(synset_pos: char) -> char {
    if synset_pos == 's' { 'a' } else { synset_pos }
}

/// Escape text or an attribute value the way the real file does (`&apos;` for `'`).
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// `LexicalEntry` id: `oewn-happy-a`, `oewn-domestic_dog-n`, `oewn-o-ap-clock-r`. Case is kept.
pub fn entry_id(lemma: &str, pos: char) -> String {
    let lemma = lemma
        .replace('\'', "-ap-")
        .replace('&', "-amp-")
        .replace(' ', "_");
    format!("oewn-{lemma}-{}", entry_pos(pos))
}

/// The lemma part of a `Sense` id: lowercase, `_` for spaces, `--` for hyphens, `-apos-` for
/// apostrophes (`oewn-o-apos-clock__4.02.00..`).
fn sense_lemma(lemma: &str) -> String {
    lemma
        .to_lowercase()
        .replace('-', "--")
        .replace('\'', "-apos-")
        .replace('&', "-amp-")
        .replace(' ', "_")
}

/// `Sense` id: `oewn-happy__3.00.00..`.
pub fn sense_id(lemma: &str, key: &str) -> String {
    format!("oewn-{}__{key}", sense_lemma(lemma))
}

/// `Synset` id: `oewn-01151786-a`.
pub fn synset_id(number: u32, pos: char) -> String {
    format!("oewn-{number:08}-{pos}")
}

// ---------------------------------------------------------------------------------------------
// Synset
// ---------------------------------------------------------------------------------------------

/// Start a synset: `synset(1151786, 'a')` has the id `oewn-01151786-a`, the ILI `i1151786`
/// and `lexfile` `adj.all`. `pos` is one of `n`, `v`, `a`, `s` (satellite adjective) and `r`.
pub fn synset(number: u32, pos: char) -> SynsetBuilder {
    assert!("nvasr".contains(pos), "bad synset pos {pos}");
    SynsetBuilder {
        id: synset_id(number, pos),
        ili: format!("i{number}"),
        pos,
        lexfile: match pos {
            'n' => "noun.all",
            'v' => "verb.all",
            'r' => "adv.all",
            _ => "adj.all",
        }
        .to_owned(),
        members: Vec::new(),
        definition: None,
        examples: Vec::new(),
        relations: Vec::new(),
        source: None,
    }
}

#[derive(Clone, Debug)]
pub struct SynsetBuilder {
    id: String,
    ili: String,
    pos: char,
    lexfile: String,
    members: Vec<String>,
    definition: Option<String>,
    examples: Vec<String>,
    relations: Vec<(String, String)>,
    source: Option<String>,
}

impl SynsetBuilder {
    /// The synset id, for use as a relation target or in a [`LexEntryBuilder`].
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Add a member lemma, in order. The entry's pos is the synset's (`s` becomes `a`).
    pub fn member(mut self, lemma: &str) -> Self {
        self.members.push(lemma.to_owned());
        self
    }

    pub fn members(mut self, lemmas: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.members
            .extend(lemmas.into_iter().map(|l| l.as_ref().to_owned()));
        self
    }

    pub fn definition(mut self, text: &str) -> Self {
        self.definition = Some(text.to_owned());
        self
    }

    pub fn example(mut self, text: &str) -> Self {
        self.examples.push(text.to_owned());
        self
    }

    pub fn lexfile(mut self, lexfile: &str) -> Self {
        self.lexfile = lexfile.to_owned();
        self
    }

    /// Override the ILI (the real file has `in` on its Colloquial WordNet synsets).
    pub fn ili(mut self, ili: &str) -> Self {
        self.ili = ili.to_owned();
        self
    }

    /// Add `dc:source`, as on the Colloquial WordNet synsets.
    pub fn source(mut self, source: &str) -> Self {
        self.source = Some(source.to_owned());
        self
    }

    /// Add a `SynsetRelation` (`hypernym`, `similar`, ...) to another synset id.
    pub fn relation(mut self, rel_type: &str, target_synset: &str) -> Self {
        self.relations
            .push((rel_type.to_owned(), target_synset.to_owned()));
        self
    }
}

// ---------------------------------------------------------------------------------------------
// Lexical entry
// ---------------------------------------------------------------------------------------------

/// Configure the `LexicalEntry` of a lemma: `lex_entry("happy", 'a')`. The entry exists anyway
/// if a synset lists the lemma; this adds pronunciations, forms, sense relations and the like.
/// `pos` is the entry's pos (`n`, `v`, `a`, `r`; `s` is taken as `a`).
pub fn lex_entry(lemma: &str, pos: char) -> LexEntryBuilder {
    LexEntryBuilder {
        lemma: lemma.to_owned(),
        pos: entry_pos(pos),
        pronunciations: Vec::new(),
        forms: Vec::new(),
        sense_relations: Vec::new(),
        subcats: BTreeMap::new(),
        keys: BTreeMap::new(),
    }
}

#[derive(Clone, Debug)]
struct SenseRel {
    /// The synset id of the sense the relation belongs to.
    synset: String,
    rel_type: String,
    target_lemma: String,
    target_synset: String,
    dc_type: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LexEntryBuilder {
    lemma: String,
    pos: char,
    pronunciations: Vec<(Option<String>, String)>,
    forms: Vec<String>,
    sense_relations: Vec<SenseRel>,
    subcats: BTreeMap<String, String>,
    keys: BTreeMap<String, String>,
}

impl LexEntryBuilder {
    /// Add a `Pronunciation`, optionally with a `variety` (`GB`, `US`).
    pub fn pronunciation(mut self, variety: Option<&str>, ipa: &str) -> Self {
        self.pronunciations
            .push((variety.map(str::to_owned), ipa.to_owned()));
        self
    }

    /// Add a `Form` (an inflected form: `happier`).
    pub fn form(mut self, written_form: &str) -> Self {
        self.forms.push(written_form.to_owned());
        self
    }

    /// Add a `SenseRelation` on the sense in `synset` (an id) to the sense of `target_lemma` in
    /// `target_synset`. The importer reads `antonym`, `also` and `similar`; the others must be ignored.
    pub fn sense_relation(
        mut self,
        synset: &str,
        rel_type: &str,
        target_lemma: &str,
        target_synset: &str,
    ) -> Self {
        self.sense_relations.push(SenseRel {
            synset: synset.to_owned(),
            rel_type: rel_type.to_owned(),
            target_lemma: target_lemma.to_owned(),
            target_synset: target_synset.to_owned(),
            dc_type: None,
        });
        self
    }

    /// Like [`sense_relation`](Self::sense_relation), with a `dc:type` attribute (as on
    /// `other` relations).
    pub fn sense_relation_typed(
        mut self,
        synset: &str,
        rel_type: &str,
        target_lemma: &str,
        target_synset: &str,
        dc_type: &str,
    ) -> Self {
        self = self.sense_relation(synset, rel_type, target_lemma, target_synset);
        if let Some(r) = self.sense_relations.last_mut() {
            r.dc_type = Some(dc_type.to_owned());
        }
        self
    }

    /// Set `subcat` on the sense in `synset` (verbs: `"vtai"`, `"vtaa vtai"`).
    pub fn subcat(mut self, synset: &str, frames: &str) -> Self {
        self.subcats.insert(synset.to_owned(), frames.to_owned());
        self
    }

    /// Override the sense key (the part of the `Sense` id after `__`) for the sense in `synset`.
    pub fn sense_key(mut self, synset: &str, key: &str) -> Self {
        self.keys.insert(synset.to_owned(), key.to_owned());
        self
    }
}

// ---------------------------------------------------------------------------------------------
// Lexicon
// ---------------------------------------------------------------------------------------------

/// Start a lexicon with the real file's metadata (`id="oewn"`, version `2025`, CC BY 4.0).
pub fn lexicon() -> LexiconBuilder {
    LexiconBuilder::default()
}

#[derive(Clone, Debug, Default)]
pub struct LexiconBuilder {
    synsets: Vec<SynsetBuilder>,
    entries: Vec<LexEntryBuilder>,
    behaviours: Vec<(String, String)>,
}

/// An entry being assembled: the synsets (in order) it has senses in, plus its configuration.
struct Slot<'a> {
    lemma: &'a str,
    pos: char,
    config: Option<&'a LexEntryBuilder>,
    synsets: Vec<&'a SynsetBuilder>,
}

impl LexiconBuilder {
    /// Add a synset. Synsets come out in the order they were added; an entry's senses follow
    /// the same order.
    pub fn synset(mut self, synset: SynsetBuilder) -> Self {
        self.synsets.push(synset);
        self
    }

    /// Add the configuration of an entry.
    pub fn entry(mut self, entry: LexEntryBuilder) -> Self {
        self.entries.push(entry);
        self
    }

    /// Add a `SyntacticBehaviour` (after the synsets, as in the real file).
    pub fn syntactic_behaviour(mut self, id: &str, frame: &str) -> Self {
        self.behaviours.push((id.to_owned(), frame.to_owned()));
        self
    }

    /// The XML document. Panics on inconsistent input (a relation to an unknown synset or
    /// sense, two senses with the same id), since this is test tooling.
    pub fn build(&self) -> String {
        // Entries, keyed by (lowercase lemma, pos, lemma) so the output order is deterministic.
        let mut slots: BTreeMap<(String, char, String), Slot> = BTreeMap::new();
        for e in &self.entries {
            let key = (e.lemma.to_lowercase(), e.pos, e.lemma.clone());
            let slot = Slot {
                lemma: &e.lemma,
                pos: e.pos,
                config: Some(e),
                synsets: Vec::new(),
            };
            assert!(
                slots.insert(key, slot).is_none(),
                "duplicate lex_entry {}",
                e.lemma
            );
        }
        let mut seen_synsets: Vec<&str> = Vec::new();
        for s in &self.synsets {
            assert!(
                !seen_synsets.contains(&s.id.as_str()),
                "duplicate synset id {}",
                s.id
            );
            seen_synsets.push(&s.id);
            for (i, m) in s.members.iter().enumerate() {
                assert!(
                    !s.members[..i].contains(m),
                    "duplicate member {m} in synset {}",
                    s.id
                );
                let pos = entry_pos(s.pos);
                let slot = slots
                    .entry((m.to_lowercase(), pos, m.clone()))
                    .or_insert_with(|| Slot {
                        lemma: m,
                        pos,
                        config: None,
                        synsets: Vec::new(),
                    });
                slot.synsets.push(s);
            }
        }

        // Per-sense settings must point at a synset the entry has a sense in.
        for slot in slots.values() {
            let Some(cfg) = slot.config else { continue };
            let has_sense = |synset: &str| slot.synsets.iter().any(|s| s.id == synset);
            let settings = cfg
                .sense_relations
                .iter()
                .map(|r| ("sense_relation", r.synset.as_str()))
                .chain(cfg.subcats.keys().map(|k| ("subcat", k.as_str())))
                .chain(cfg.keys.keys().map(|k| ("sense_key", k.as_str())));
            for (what, synset) in settings {
                assert!(
                    has_sense(synset),
                    "{what} on {} in {synset}: the entry has no sense in that synset",
                    slot.lemma
                );
            }
        }

        // Sense ids: (lemma, synset id) -> id.
        let mut ids: BTreeMap<(&str, &str), String> = BTreeMap::new();
        let mut all_ids: Vec<&str> = Vec::new();
        for slot in slots.values() {
            for (idx, s) in slot.synsets.iter().enumerate() {
                let key = match slot.config.and_then(|c| c.keys.get(&s.id)) {
                    Some(k) => k.clone(),
                    None => auto_key(slot, s, idx),
                };
                ids.insert((slot.lemma, &s.id), sense_id(slot.lemma, &key));
            }
        }
        all_ids.extend(ids.values().map(String::as_str));
        let n = all_ids.len();
        all_ids.sort_unstable();
        all_ids.dedup();
        assert_eq!(n, all_ids.len(), "two senses with the same id");

        let mut out = String::new();
        out.push_str(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE LexicalResource SYSTEM \"http://globalwordnet.github.io/schemas/WN-LMF-1.3.dtd\">\n\
             <LexicalResource xmlns:dc=\"https://globalwordnet.github.io/schemas/dc/\">\n\
             \x20 <Lexicon id=\"oewn\"\n\
             \x20          label=\"Open English Wordnet\"\n\
             \x20          language=\"en\"\n\
             \x20          email=\"english-wordnet@googlegroups.com\"\n\
             \x20          license=\"https://creativecommons.org/licenses/by/4.0\"\n\
             \x20          version=\"2025\"\n\
             \x20          url=\"https://github.com/globalwordnet/english-wordnet\">\n",
        );
        for slot in slots.values() {
            write_entry(&mut out, slot, &ids);
        }
        for s in &self.synsets {
            write_synset(&mut out, s);
        }
        for (id, frame) in &self.behaviours {
            out.push_str(&format!(
                "  <SyntacticBehaviour id=\"{}\" subcategorizationFrame=\"{}\"/>\n",
                xml_escape(id),
                xml_escape(frame)
            ));
        }
        out.push_str("  </Lexicon>\n</LexicalResource>\n");

        // Every relation target must exist.
        let synset_ids: Vec<&str> = self.synsets.iter().map(|s| s.id.as_str()).collect();
        for s in &self.synsets {
            for (rel, target) in &s.relations {
                assert!(synset_ids.contains(&target.as_str()), "{rel} -> {target}");
            }
        }
        out
    }
}

/// The automatic sense key: `3.00.00..` for the first adjective sense of an entry, `3.01.00..`
/// for its second; satellites get `5.00.00.<head>.00` with the first other member as head.
fn auto_key(slot: &Slot, synset: &SynsetBuilder, idx: usize) -> String {
    match synset.pos {
        's' => {
            let head = synset
                .members
                .iter()
                .find(|m| m.as_str() != slot.lemma)
                .map_or(slot.lemma, |m| m.as_str())
                .to_lowercase()
                .replace(' ', "_");
            format!("5.00.00.{head}.{idx:02}")
        }
        pos => {
            let lex = match pos {
                'n' => 1,
                'v' => 2,
                'a' => 3,
                _ => 4,
            };
            format!("{lex}.{idx:02}.00..")
        }
    }
}

fn write_entry(out: &mut String, slot: &Slot, ids: &BTreeMap<(&str, &str), String>) {
    let cfg = slot.config;
    out.push_str(&format!(
        "    <LexicalEntry id=\"{}\">\n",
        xml_escape(&entry_id(slot.lemma, slot.pos))
    ));
    let lemma = format!(
        "      <Lemma writtenForm=\"{}\" partOfSpeech=\"{}\"",
        xml_escape(slot.lemma),
        slot.pos
    );
    match cfg.map(|c| &c.pronunciations[..]).filter(|p| !p.is_empty()) {
        None => out.push_str(&format!("{lemma}/>\n")),
        Some(prons) => {
            out.push_str(&format!("{lemma}>\n"));
            for (variety, ipa) in prons {
                match variety {
                    Some(v) => out.push_str(&format!(
                        "        <Pronunciation variety=\"{}\">{}</Pronunciation>\n",
                        xml_escape(v),
                        xml_escape(ipa)
                    )),
                    None => out.push_str(&format!(
                        "        <Pronunciation>{}</Pronunciation>\n",
                        xml_escape(ipa)
                    )),
                }
            }
            out.push_str("      </Lemma>\n");
        }
    }
    for f in cfg.iter().flat_map(|c| &c.forms) {
        out.push_str(&format!(
            "      <Form writtenForm=\"{}\"/>\n",
            xml_escape(f)
        ));
    }
    for s in &slot.synsets {
        let id = &ids[&(slot.lemma, s.id.as_str())];
        let subcat = cfg
            .and_then(|c| c.subcats.get(&s.id))
            .map(|f| format!(" subcat=\"{}\"", xml_escape(f)))
            .unwrap_or_default();
        let rels: Vec<&SenseRel> = cfg
            .iter()
            .flat_map(|c| &c.sense_relations)
            .filter(|r| r.synset == s.id)
            .collect();
        let head = format!(
            "      <Sense id=\"{}\"{subcat} synset=\"{}\"",
            xml_escape(id),
            xml_escape(&s.id)
        );
        if rels.is_empty() {
            out.push_str(&format!("{head}/>\n"));
            continue;
        }
        out.push_str(&format!("{head}>\n"));
        for r in rels {
            let target = ids
                .get(&(r.target_lemma.as_str(), r.target_synset.as_str()))
                .unwrap_or_else(|| {
                    panic!(
                        "{} -> {} in {}: no such sense",
                        slot.lemma, r.target_lemma, r.target_synset
                    )
                });
            let dc = r
                .dc_type
                .as_ref()
                .map(|t| format!(" dc:type=\"{}\"", xml_escape(t)))
                .unwrap_or_default();
            out.push_str(&format!(
                "        <SenseRelation relType=\"{}\" target=\"{}\"{dc}/>\n",
                xml_escape(&r.rel_type),
                xml_escape(target)
            ));
        }
        // The real file indents this closing tag by 8, not 6.
        out.push_str("        </Sense>\n");
    }
    out.push_str("    </LexicalEntry>\n");
}

fn write_synset(out: &mut String, s: &SynsetBuilder) {
    let members: Vec<String> = s.members.iter().map(|m| entry_id(m, s.pos)).collect();
    let source = s
        .source
        .as_ref()
        .map(|x| format!(" dc:source=\"{}\"", xml_escape(x)))
        .unwrap_or_default();
    out.push_str(&format!(
        "    <Synset id=\"{}\" ili=\"{}\" members=\"{}\" partOfSpeech=\"{}\" lexfile=\"{}\"{source}>\n",
        xml_escape(&s.id),
        xml_escape(&s.ili),
        xml_escape(&members.join(" ")),
        s.pos,
        xml_escape(&s.lexfile),
    ));
    if let Some(d) = &s.definition {
        out.push_str(&format!(
            "      <Definition>{}</Definition>\n",
            xml_escape(d)
        ));
    }
    for (rel, target) in &s.relations {
        out.push_str(&format!(
            "      <SynsetRelation relType=\"{}\" target=\"{}\"/>\n",
            xml_escape(rel),
            xml_escape(target)
        ));
    }
    for e in &s.examples {
        out.push_str(&format!("      <Example>{}</Example>\n", xml_escape(e)));
    }
    out.push_str("    </Synset>\n");
}

// ---------------------------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------------------------

/// A deterministic OEWN-shaped lexicon (all definitions invented). Lemmas by theme:
///
/// - `happy` (adj): three synsets, the first (`01151786-a`) shared with `glad`, the others
///   satellites (`s`): `felicitous`, and `well-chosen` (hyphen: sense id `well--chosen`).
///   `happy` has `antonym` to `unhappy` (and back), a `derivation` to `happiness`, two
///   `Form`s and GB/US pronunciations. The synset `similar` relations give `similar` rows.
/// - `dog` (noun): `dog`, `domestic dog` (multi-word), `Canis familiaris` (mixed case) in one
///   synset, plus an `andiron` synset with `firedog`; `dog` (verb): synset `chase`,
///   `chase after`, `tail`, `go after`, `dog`, and a second synset for `chase`/`chase after`.
/// - `red` (adj and noun), `house` (noun twice and verb), `sing` (verb, two synsets, forms,
///   `subcat`, an `other` relation with `dc:type`).
/// - Not in the kaikki corpus: `tweet` (Colloquial WordNet: `ili="in"`, `dc:source`), `quokka`
///   (a definition with `&` and quotes), `pursue`, `canine`, `singer`, `happiness`,
///   `unhappy`, ...
/// - `o'clock` (adverb): an apostrophe in the lemma, so `&apos;` in `writtenForm` and
///   `o-ap-clock`/`o-apos-clock` in ids.
/// - A `SyntacticBehaviour` after the synsets, and the DOCTYPE with its external DTD URL.
pub fn oewn_corpus() -> String {
    // Synset ids used in more than one place.
    let happy_a = synset_id(1151786, 'a');
    let felicitous_s = synset_id(1052105, 's');
    let well_chosen_s = synset_id(1003861, 's');
    let unhappy_a = synset_id(1152845, 'a');
    let happiness_n = synset_id(7526757, 'n');
    let dog_n = synset_id(2086723, 'n');
    let canine_n = synset_id(2085998, 'n');
    let chase_v = synset_id(2005890, 'v');
    let pursue_v = synset_id(2001858, 'v');
    let sing_v = synset_id(1734912, 'v');
    let singer_n = synset_id(10599806, 'n');

    lexicon()
        // --- happy and company -----------------------------------------------------------------
        .synset(
            synset(1151786, 'a')
                .members(["happy", "glad"])
                .lexfile("adj.all")
                .definition("enjoying or showing or marked by joy or pleasure")
                .relation("similar", &felicitous_s)
                .relation("similar", &well_chosen_s)
                .example("a happy smile")
                .example("spent many happy days on the beach")
                .example("a happy marriage"),
        )
        .synset(
            synset(1052105, 's')
                .members(["felicitous", "happy"])
                .definition("marked by good fortune")
                .relation("similar", &happy_a)
                .example("a felicitous life")
                .example("a happy outcome"),
        )
        .synset(
            synset(1003861, 's')
                .members(["happy", "well-chosen"])
                .definition("well expressed and to the point")
                .relation("similar", &happy_a)
                .example("a happy turn of phrase")
                .example("a few well-chosen words"),
        )
        .synset(
            synset(1152845, 'a')
                .member("unhappy")
                .definition("experiencing or showing sorrow or unhappiness")
                .example("unhappy over her departure"),
        )
        .synset(
            synset(7526757, 'n')
                .member("happiness")
                .lexfile("noun.feeling")
                .definition("state of well-being characterized by emotions ranging from contentment to intense joy"),
        )
        .entry(
            lex_entry("happy", 'a')
                .pronunciation(Some("GB"), "ˈhæpiː")
                .pronunciation(Some("US"), "ˈhæpi")
                .form("happier")
                .form("happiest")
                .sense_relation(&happy_a, "antonym", "unhappy", &unhappy_a)
                .sense_relation(&happy_a, "derivation", "happiness", &happiness_n)
                .sense_relation(&felicitous_s, "derivation", "happiness", &happiness_n),
        )
        .entry(lex_entry("glad", 'a').pronunciation(None, "ɡlæd").form("gladder"))
        .entry(
            lex_entry("unhappy", 'a')
                .pronunciation(None, "ʌnˈhæpi")
                .sense_relation(&unhappy_a, "antonym", "happy", &happy_a),
        )
        // --- dog -------------------------------------------------------------------------------
        .synset(
            synset(2086723, 'n')
                .members(["dog", "domestic dog", "Canis familiaris"])
                .lexfile("noun.animal")
                .definition("a domesticated carnivorous mammal kept as a pet or for work")
                .relation("hypernym", &canine_n)
                .example("the dog barked"),
        )
        .synset(
            synset(2085998, 'n')
                .members(["canine", "canid"])
                .lexfile("noun.animal")
                .definition("any of various carnivorous mammals of the dog family")
                .relation("hyponym", &dog_n),
        )
        .synset(
            synset(3020001, 'n')
                .members(["andiron", "firedog", "dog"])
                .lexfile("noun.artifact")
                .definition("metal support for logs in a fireplace"),
        )
        .synset(
            synset(2005890, 'v')
                .members(["chase", "chase after", "tail", "go after", "dog"])
                .lexfile("verb.motion")
                .definition("go after with the intent to catch")
                .relation("hypernym", &pursue_v)
                .example("the policeman chased the burglar"),
        )
        .synset(
            synset(2540759, 'v')
                .members(["chase", "chase after"])
                .lexfile("verb.social")
                .definition("pursue someone romantically"),
        )
        .synset(
            synset(2001858, 'v')
                .member("pursue")
                .lexfile("verb.motion")
                .definition("follow in an attempt to overtake"),
        )
        .entry(
            lex_entry("dog", 'n')
                .pronunciation(Some("GB"), "dɒɡ")
                .pronunciation(Some("US"), "dɔɡ"),
        )
        .entry(
            lex_entry("chase", 'v')
                .subcat(&chase_v, "vtaa vtai")
                .pronunciation(None, "tʃeɪs"),
        )
        .entry(lex_entry("chase after", 'v').subcat(&chase_v, "vtaa vtai vtia"))
        // --- red, house ------------------------------------------------------------------------
        .synset(
            synset(389310, 'a')
                .members(["red", "reddish"])
                .definition("of a color at the end of the spectrum next to orange")
                .example("a red rose"),
        )
        .synset(
            synset(4960204, 'n')
                .members(["red", "redness"])
                .lexfile("noun.attribute")
                .definition("the chromatic color resembling the hue of blood"),
        )
        .synset(
            synset(3546340, 'n')
                .member("house")
                .lexfile("noun.artifact")
                .definition("a dwelling that serves as living quarters for one or more families")
                .example("he has a house on the coast"),
        )
        .synset(
            synset(8077292, 'n')
                .members(["house", "household"])
                .lexfile("noun.group")
                .definition("a social unit living together"),
        )
        .synset(
            synset(1587101, 'v')
                .members(["house", "put up", "lodge"])
                .lexfile("verb.social")
                .definition("provide with accommodations"),
        )
        .entry(lex_entry("red", 'a').pronunciation(None, "ɹɛd").form("redder").form("reddest"))
        .entry(lex_entry("house", 'n').pronunciation(None, "haʊs"))
        // --- sing ------------------------------------------------------------------------------
        .synset(
            synset(1734912, 'v')
                .member("sing")
                .lexfile("verb.creation")
                .definition("produce music with the voice")
                .example("she sings in a choir"),
        )
        .synset(
            synset(931435, 'v')
                .members(["sing", "squeal", "blab"])
                .lexfile("verb.communication")
                .definition("confess to a crime or give away secrets"),
        )
        .synset(
            synset(10599806, 'n')
                .member("singer")
                .lexfile("noun.person")
                .definition("a person who sings"),
        )
        .entry(
            lex_entry("sing", 'v')
                .pronunciation(None, "sɪŋ")
                .form("sang")
                .form("sung")
                .form("singing")
                .subcat(&sing_v, "vtai")
                .sense_relation_typed(&sing_v, "other", "singer", &singer_n, "agent")
                .sense_relation(&sing_v, "derivation", "singer", &singer_n),
        )
        // --- not in the kaikki corpus ---------------------------------------------------------
        .synset(
            synset(90000001, 'v')
                .member("tweet")
                .lexfile("verb.communication")
                .ili("in")
                .source("Colloquial WordNet")
                .definition("post a message on a social network"),
        )
        .synset(
            synset(1888545, 'n')
                .member("quokka")
                .lexfile("noun.animal")
                .definition("a small marsupial often called the \"happiest animal\" in news & photos"),
        )
        // --- an apostrophe in the lemma ------------------------------------------------------
        .synset(
            synset(198594, 'r')
                .member("o'clock")
                .definition("according to the clock; used after a number of hours")
                .example("it is five o'clock"),
        )
        .entry(
            lex_entry("o'clock", 'r')
                .pronunciation(Some("GB"), "əˈklɒk")
                .pronunciation(Some("US"), "əˈklɑk")
                .sense_key(&synset_id(198594, 'r'), "4.02.00.."),
        )
        .syntactic_behaviour("vtai", "Something ----s something")
        .syntactic_behaviour("vtaa", "Somebody ----s somebody")
        .build()
}

/// A lexicon for the richer synonym relations (SPEC "Synonyms view") and the Moby attachment
/// (with [`crate::moby::moby_corpus`]). All definitions are invented; none of its lemmas are in
/// [`oewn_corpus`]'s kaikki corpus except `necklace` (in [`crate::kaikki::relations_corpus`]).
///
/// - `walk` (verb): sense 1 "use one's feet to advance; advance by steps" (hypernym `travel`,
///   `go`, `move`, `locomote`; hyponyms `stroll`/`saunter`, `amble`/`mosey`, `trudge`/`slog`),
///   sense 2 "accompany or escort" (hypernym `accompany`/`escort`). `walk` (noun): "the act of
///   traveling by foot", with `walking` (hypernym `locomotion`/`travel`, whose other hyponym is
///   `run`/`running`; hyponyms `stroll`/`saunter` and `hike`/`hiking`/`tramp`).
/// - `sad` (adj): sense 1 "experiencing or showing sorrow" (`similar` `sorrowful`/`doleful`,
///   `also` `melancholy`/`melancholic`, a sense-level `also` to `blue`, antonym `glad`); sense 2
///   "bad; unfortunate", with `deplorable`.
/// - `jewelry`/`jewellery` (noun): hyponyms `necklace`, `bracelet`/`bangle`, `ring`/`band`,
///   `brooch`/`breastpin` (the last one listed only as `hypernym` on `brooch`, not as `hyponym`
///   on `jewelry`), and an `instance_hyponym` `Hope Diamond` (with `instance_hypernym` back).
///   `necklace` has hyponym `choker`/`collar`/`dog collar`.
/// - Sibling cap: `kindparent` has 26 hyponyms `kind01`..`kind26`, `sortparent` 25 hyponyms
///   `sort01`..`sort25`.
pub fn relations_lexicon() -> String {
    let n = |k: u32| synset_id(k, 'n');
    let v = |k: u32| synset_id(k, 'v');
    let a = |k: u32| synset_id(k, 'a');
    let s = |k: u32| synset_id(k, 's');
    let mut lex = lexicon()
        // --- walk -------------------------------------------------------------------------------
        .synset(
            synset(61001, 'v')
                .member("walk")
                .definition("use one's feet to advance; advance by steps")
                .relation("hypernym", &v(61010))
                .relation("hyponym", &v(61011))
                .relation("hyponym", &v(61012))
                .relation("hyponym", &v(61013)),
        )
        .synset(
            synset(61002, 'v')
                .member("walk")
                .definition("accompany or escort")
                .relation("hypernym", &v(61014)),
        )
        .synset(
            synset(61003, 'n')
                .members(["walk", "walking"])
                .definition("the act of traveling by foot")
                .relation("hypernym", &n(61020))
                .relation("hyponym", &n(61021))
                .relation("hyponym", &n(61022)),
        )
        .synset(
            synset(61010, 'v')
                .members(["travel", "go", "move", "locomote"])
                .definition("change location")
                .relation("hyponym", &v(61001)),
        )
        .synset(
            synset(61011, 'v')
                .members(["stroll", "saunter"])
                .definition("walk leisurely")
                .relation("hypernym", &v(61001)),
        )
        .synset(
            synset(61012, 'v')
                .members(["amble", "mosey"])
                .definition("walk slowly")
                .relation("hypernym", &v(61001)),
        )
        .synset(
            synset(61013, 'v')
                .members(["trudge", "slog"])
                .definition("walk heavily")
                .relation("hypernym", &v(61001)),
        )
        .synset(
            synset(61014, 'v')
                .members(["accompany", "escort"])
                .definition("go or travel along with")
                .relation("hyponym", &v(61002)),
        )
        .synset(
            synset(61020, 'n')
                .members(["locomotion", "travel"])
                .definition("self-propelled movement")
                .relation("hyponym", &n(61003))
                .relation("hyponym", &n(61023)),
        )
        .synset(
            synset(61021, 'n')
                .members(["stroll", "saunter"])
                .definition("a leisurely walk")
                .relation("hypernym", &n(61003)),
        )
        .synset(
            synset(61022, 'n')
                .members(["hike", "hiking", "tramp"])
                .definition("a long walk for exercise")
                .relation("hypernym", &n(61003)),
        )
        .synset(
            synset(61023, 'n')
                .members(["run", "running"])
                .definition("the act of running")
                .relation("hypernym", &n(61020)),
        )
        // --- sad --------------------------------------------------------------------------------
        .synset(
            synset(62001, 'a')
                .member("sad")
                .definition("experiencing or showing sorrow")
                .relation("similar", &s(62010))
                .relation("also", &a(62011)),
        )
        .synset(
            synset(62002, 's')
                .members(["sad", "deplorable"])
                .definition("bad; unfortunate"),
        )
        .synset(
            synset(62010, 's')
                .members(["sorrowful", "doleful"])
                .definition("full of sorrow")
                .relation("similar", &a(62001)),
        )
        .synset(
            synset(62011, 'a')
                .members(["melancholy", "melancholic"])
                .definition("characterized by gloom"),
        )
        .synset(
            synset(62012, 'a')
                .members(["blue", "down"])
                .definition("low in spirits"),
        )
        .synset(
            synset(62013, 'a')
                .member("glad")
                .definition("showing pleasure"),
        )
        .entry(
            lex_entry("sad", 'a')
                .sense_relation(&a(62001), "also", "blue", &a(62012))
                .sense_relation(&a(62001), "antonym", "glad", &a(62013))
                .sense_relation(&a(62001), "derivation", "melancholy", &a(62011)),
        )
        // --- jewelry ----------------------------------------------------------------------------
        .synset(
            synset(63001, 'n')
                .members(["jewelry", "jewellery"])
                .definition("an adornment worn on the body")
                .relation("hyponym", &n(63002))
                .relation("hyponym", &n(63003))
                .relation("hyponym", &n(63004))
                .relation("instance_hyponym", &n(63006)),
        )
        .synset(
            synset(63002, 'n')
                .member("necklace")
                .definition("jewelry worn around the neck")
                .relation("hypernym", &n(63001))
                .relation("hyponym", &n(63007)),
        )
        .synset(
            synset(63003, 'n')
                .members(["bracelet", "bangle"])
                .definition("jewelry worn around the wrist")
                .relation("hypernym", &n(63001)),
        )
        .synset(
            synset(63004, 'n')
                .members(["ring", "band"])
                .definition("jewelry worn on a finger")
                .relation("hypernym", &n(63001)),
        )
        .synset(
            synset(63005, 'n')
                .members(["brooch", "breastpin"])
                .definition("jewelry pinned to clothing")
                .relation("hypernym", &n(63001)),
        )
        .synset(
            synset(63006, 'n')
                .member("Hope Diamond")
                .definition("a famous blue diamond")
                .relation("instance_hypernym", &n(63001)),
        )
        .synset(
            synset(63007, 'n')
                .members(["choker", "collar", "dog collar"])
                .definition("a necklace worn tight around the throat")
                .relation("hypernym", &n(63002)),
        );
    // --- sibling cap ----------------------------------------------------------------------------
    for (parent, base, kids, prefix) in [
        ("kindparent", 64000, 26u32, "kind"),
        ("sortparent", 65000, 25u32, "sort"),
    ] {
        let mut p = synset(base, 'n')
            .member(parent)
            .definition(&format!("a parent with {kids} kinds"));
        for i in 1..=kids {
            p = p.relation("hyponym", &n(base + i));
        }
        lex = lex.synset(p);
        for i in 1..=kids {
            lex = lex.synset(
                synset(base + i, 'n')
                    .member(&format!("{prefix}{i:02}"))
                    .definition(&format!("{prefix} number {i}"))
                    .relation("hypernym", &n(base)),
            );
        }
    }
    lex.build()
}

/// A small lexicon for the quality rules (SPEC "Synonyms view": "Not a term", "Moby and parts
/// of speech"), to import with [`crate::kaikki::quality_corpus`] and
/// [`crate::moby::quality_moby`]:
///
/// - `fast` (adj) "acting or moving quickly": members fast, rapid, quick, swift.
/// - `fast` (verb) "abstain from eating": members fast, abstain, starve.
/// - `lamp` (noun) "an artificial source of visible illumination": members lamp and
///   `lamp: archaic` (not a term: it gives no relation rows), hyponym "a lamp that burns fuel"
///   (oil lamp, gas lamp, arc lamp).
pub fn quality_lexicon() -> String {
    let n = |k: u32| synset_id(k, 'n');
    lexicon()
        .synset(
            synset(71001, 'a')
                .members(["fast", "rapid", "quick", "swift"])
                .definition("acting or moving quickly"),
        )
        .synset(
            synset(71002, 'v')
                .members(["fast", "abstain", "starve"])
                .definition("abstain from eating"),
        )
        .synset(
            synset(72001, 'n')
                .members(["lamp", "lamp: archaic"])
                .definition("an artificial source of visible illumination")
                .relation("hyponym", &n(72002)),
        )
        .synset(
            synset(72002, 'n')
                .members(["oil lamp", "gas lamp", "arc lamp"])
                .definition("a lamp that burns fuel")
                .relation("hypernym", &n(72001)),
        )
        .build()
}

// ---------------------------------------------------------------------------------------------
// Serialisation
// ---------------------------------------------------------------------------------------------

/// Write `xml` as a gzip file. The gzip header carries no timestamp, so the same XML always
/// produces the same bytes.
pub fn write_xml_gz(xml: &str, path: &Path) -> io::Result<()> {
    let file = BufWriter::new(File::create(path)?);
    let mut enc = GzBuilder::new()
        .mtime(0)
        .write(file, Compression::default());
    enc.write_all(xml.as_bytes())?;
    enc.finish()?.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::io::Read;

    /// One element seen by the mini scanner.
    #[derive(Debug)]
    struct El {
        name: String,
        attrs: BTreeMap<String, String>,
        text: String,
        parent: Option<String>,
    }

    fn unescape(s: &str) -> String {
        s.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
    }

    /// A tiny well-formedness scanner: tags must nest, attribute values must be double-quoted
    /// and free of `<`, every `&` must start a known entity. Returns the elements in order.
    fn scan(xml: &str) -> Vec<El> {
        let mut els: Vec<El> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut rest = xml;
        assert!(rest.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        while let Some(lt) = rest.find('<') {
            let text = &rest[..lt];
            if let Some(&top) = stack.last() {
                els[top].text.push_str(&unescape(text));
            } else {
                assert!(text.trim().is_empty(), "text outside the root: {text:?}");
            }
            rest = &rest[lt..];
            if let Some(r) = rest.strip_prefix("<?") {
                rest = &r[r.find("?>").expect("unterminated PI") + 2..];
                continue;
            }
            if let Some(r) = rest.strip_prefix("<!") {
                rest = &r[r.find('>').expect("unterminated declaration") + 1..];
                continue;
            }
            let gt = rest.find('>').expect("unterminated tag");
            let tag = &rest[1..gt];
            rest = &rest[gt + 1..];
            if let Some(name) = tag.strip_prefix('/') {
                let top = stack.pop().expect("closing tag with nothing open");
                assert_eq!(els[top].name, name.trim(), "mismatched closing tag");
                continue;
            }
            let (tag, self_closing) = match tag.strip_suffix('/') {
                Some(t) => (t, true),
                None => (tag, false),
            };
            let name_end = tag.find(char::is_whitespace).unwrap_or(tag.len());
            let name = tag[..name_end].to_owned();
            let mut attrs = BTreeMap::new();
            let mut a = tag[name_end..].trim_start();
            while !a.is_empty() {
                let eq = a
                    .find("=\"")
                    .unwrap_or_else(|| panic!("bad attribute in <{tag}>"));
                let key = a[..eq].trim().to_owned();
                let v = &a[eq + 2..];
                let end = v.find('"').expect("unterminated attribute");
                let raw = &v[..end];
                assert!(!raw.contains('<'), "raw < in attribute {key}");
                for (i, _) in raw.match_indices('&') {
                    let tail = &raw[i..];
                    assert!(
                        ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"]
                            .iter()
                            .any(|e| tail.starts_with(e)),
                        "bare & in attribute {key}: {raw}"
                    );
                }
                attrs.insert(key, unescape(raw));
                a = v[end + 1..].trim_start();
            }
            els.push(El {
                name,
                attrs,
                text: String::new(),
                parent: stack.last().map(|&p| els[p].name.clone()),
            });
            if !self_closing {
                stack.push(els.len() - 1);
            }
        }
        assert!(stack.is_empty(), "unclosed tags");
        assert!(rest.trim().is_empty());
        els
    }

    fn named<'a>(els: &'a [El], name: &str) -> Vec<&'a El> {
        els.iter().filter(|e| e.name == name).collect()
    }

    fn attr<'a>(e: &'a El, k: &str) -> &'a str {
        e.attrs
            .get(k)
            .unwrap_or_else(|| panic!("{} lacks {k}", e.name))
    }

    /// The members of a synset, as lemmas.
    fn synset_lemmas(els: &[El], id: &str) -> Vec<String> {
        let entries: BTreeMap<&str, &str> = els
            .windows(2)
            .filter(|w| w[1].name == "Lemma")
            .map(|w| (attr(&w[0], "id"), attr(&w[1], "writtenForm")))
            .collect();
        let s = named(els, "Synset")
            .into_iter()
            .find(|s| attr(s, "id") == id)
            .unwrap_or_else(|| panic!("{id} missing"));
        attr(s, "members")
            .split(' ')
            .map(|m| entries[m].to_owned())
            .collect()
    }

    #[test]
    fn escaping() {
        assert_eq!(xml_escape("a&b<c>\"d'e"), "a&amp;b&lt;c&gt;&quot;d&apos;e");
        assert_eq!(xml_escape("plain ñ ˈhæpi"), "plain ñ ˈhæpi");
        assert_eq!(entry_id("o'clock", 'r'), "oewn-o-ap-clock-r");
        assert_eq!(entry_id("domestic dog", 'n'), "oewn-domestic_dog-n");
        assert_eq!(entry_id("Canis familiaris", 'n'), "oewn-Canis_familiaris-n");
        assert_eq!(entry_id("happy", 's'), "oewn-happy-a");
        assert_eq!(
            sense_id("o'clock", "4.02.00.."),
            "oewn-o-apos-clock__4.02.00.."
        );
        assert_eq!(sense_id("well-chosen", "k"), "oewn-well--chosen__k");
        assert_eq!(synset_id(1151786, 'a'), "oewn-01151786-a");
    }

    #[test]
    fn corpus_is_well_formed_and_deterministic() {
        let xml = oewn_corpus();
        assert_eq!(xml, oewn_corpus());
        assert!(xml.contains(
            "<!DOCTYPE LexicalResource SYSTEM \"http://globalwordnet.github.io/schemas/WN-LMF-1.3.dtd\">"
        ));
        let els = scan(&xml);
        assert_eq!(els[0].name, "LexicalResource");
        let lex = named(&els, "Lexicon");
        assert_eq!(lex.len(), 1);
        assert_eq!(attr(lex[0], "id"), "oewn");
        assert_eq!(attr(lex[0], "version"), "2025");
        // Entities as in the real file.
        assert!(xml.contains("writtenForm=\"o&apos;clock\""));
        assert!(xml.contains("&quot;happiest animal&quot; in news &amp; photos"));
    }

    #[test]
    fn corpus_is_consistent() {
        let els = scan(&oewn_corpus());
        let synsets: BTreeMap<&str, &El> = named(&els, "Synset")
            .into_iter()
            .map(|s| (attr(s, "id"), s))
            .collect();
        let entries: BTreeSet<&str> = named(&els, "LexicalEntry")
            .into_iter()
            .map(|e| attr(e, "id"))
            .collect();
        let senses = named(&els, "Sense");
        let sense_ids: BTreeSet<&str> = senses.iter().map(|s| attr(s, "id")).collect();
        assert_eq!(sense_ids.len(), senses.len(), "duplicate sense ids");
        // Sense -> synset exists; the synset lists the sense's entry (check by counting).
        for s in &senses {
            assert!(
                synsets.contains_key(attr(s, "synset")),
                "{}",
                attr(s, "synset")
            );
        }
        let member_refs: usize = synsets
            .values()
            .map(|s| attr(s, "members").split(' ').count())
            .sum();
        assert_eq!(member_refs, senses.len());
        for s in synsets.values() {
            for m in attr(s, "members").split(' ') {
                assert!(entries.contains(m), "{m}");
            }
            assert!("nvasr".contains(attr(s, "partOfSpeech")));
            assert!(attr(s, "ili").starts_with('i'));
        }
        // Relation targets exist.
        for r in named(&els, "SynsetRelation") {
            assert!(synsets.contains_key(attr(r, "target")));
        }
        for r in named(&els, "SenseRelation") {
            assert!(
                sense_ids.contains(attr(r, "target")),
                "{}",
                attr(r, "target")
            );
        }
        // Every entry has a Lemma, and is a n/v/a/r entry.
        assert_eq!(named(&els, "Lemma").len(), entries.len());
        for l in named(&els, "Lemma") {
            assert!("nvar".contains(attr(l, "partOfSpeech")));
        }
        // Where elements may appear.
        for e in &els {
            let parent = e.parent.as_deref();
            match e.name.as_str() {
                "Lemma" | "Form" | "Sense" => assert_eq!(parent, Some("LexicalEntry")),
                "Pronunciation" => assert_eq!(parent, Some("Lemma")),
                "SenseRelation" => assert_eq!(parent, Some("Sense")),
                "SynsetRelation" | "Definition" | "Example" => assert_eq!(parent, Some("Synset")),
                _ => {}
            }
        }
    }

    #[test]
    fn corpus_has_the_expected_content() {
        let els = scan(&oewn_corpus());
        // happy: entry with pronunciations, forms; three senses in a, s and s synsets.
        let happy = els
            .iter()
            .position(|e| e.name == "LexicalEntry" && attr(e, "id") == "oewn-happy-a")
            .unwrap();
        assert_eq!(attr(&els[happy + 1], "writtenForm"), "happy");
        assert_eq!(attr(&els[happy + 1], "partOfSpeech"), "a");
        let after = &els[happy..];
        assert_eq!(after[2].text, "ˈhæpiː");
        assert_eq!(attr(&after[2], "variety"), "GB");
        assert_eq!(attr(&after[3], "variety"), "US");
        let forms: Vec<&str> = after
            .iter()
            .take_while(|e| e.name != "LexicalEntry" || attr(e, "id") == "oewn-happy-a")
            .filter(|e| e.name == "Form")
            .map(|e| attr(e, "writtenForm"))
            .collect();
        assert_eq!(forms, ["happier", "happiest"]);
        let happy_senses: Vec<&El> = after
            .iter()
            .skip(1)
            .take_while(|e| e.name != "LexicalEntry")
            .filter(|e| e.name == "Sense")
            .collect();
        let synsets: Vec<&str> = happy_senses.iter().map(|s| attr(s, "synset")).collect();
        assert_eq!(
            synsets,
            ["oewn-01151786-a", "oewn-01052105-s", "oewn-01003861-s"]
        );
        assert_eq!(attr(happy_senses[0], "id"), "oewn-happy__3.00.00..");
        // The antonym, both ways, and a derivation that must be ignored.
        let rels: Vec<(&str, &str)> = named(&els, "SenseRelation")
            .into_iter()
            .map(|r| (attr(r, "relType"), attr(r, "target")))
            .collect();
        assert!(rels.contains(&("antonym", "oewn-unhappy__3.00.00..")));
        assert!(rels.contains(&("antonym", "oewn-happy__3.00.00..")));
        assert!(rels.iter().any(|r| r.0 == "derivation"));
        assert!(rels.iter().any(|r| r.0 == "other"));
        assert!(
            named(&els, "SenseRelation")
                .iter()
                .any(|r| r.attrs.contains_key("dc:type"))
        );
        assert!(!named(&els, "SynsetRelation").is_empty());
        // Synset membership.
        assert_eq!(synset_lemmas(&els, "oewn-01151786-a"), ["happy", "glad"]);
        assert_eq!(
            synset_lemmas(&els, "oewn-01052105-s"),
            ["felicitous", "happy"]
        );
        assert_eq!(
            synset_lemmas(&els, "oewn-02086723-n"),
            ["dog", "domestic dog", "Canis familiaris"]
        );
        assert_eq!(
            synset_lemmas(&els, "oewn-02005890-v"),
            ["chase", "chase after", "tail", "go after", "dog"]
        );
        // Definitions, examples, satellites, a Colloquial WordNet synset, SyntacticBehaviour.
        let def = els
            .iter()
            .find(|e| e.name == "Definition" && e.text.starts_with("enjoying"))
            .unwrap();
        assert_eq!(def.text, "enjoying or showing or marked by joy or pleasure");
        assert!(
            els.iter()
                .any(|e| e.name == "Example" && e.text == "a happy smile")
        );
        assert!(
            named(&els, "Synset")
                .iter()
                .any(|s| attr(s, "partOfSpeech") == "s")
        );
        let tweet = named(&els, "Synset")
            .into_iter()
            .find(|s| attr(s, "members") == "oewn-tweet-v")
            .unwrap();
        assert_eq!(attr(tweet, "ili"), "in");
        assert_eq!(attr(tweet, "dc:source"), "Colloquial WordNet");
        assert!(!named(&els, "SyntacticBehaviour").is_empty());
        // Entities decode back to the lemma.
        assert!(
            named(&els, "Lemma")
                .iter()
                .any(|l| attr(l, "writtenForm") == "o'clock")
        );
        assert!(
            els.iter().any(|e| e.name == "Definition"
                && e.text.contains("\"happiest animal\" in news & photos"))
        );
        // Lemmas in WordNet but not in the kaikki English corpus, and the reverse.
        for w in ["tweet", "quokka", "unhappy", "pursue"] {
            assert!(
                named(&els, "Lemma")
                    .iter()
                    .any(|l| attr(l, "writtenForm") == w),
                "{w}"
            );
        }
        // Subcat on a verb sense.
        assert!(
            named(&els, "Sense")
                .iter()
                .any(|s| s.attrs.contains_key("subcat"))
        );
    }

    #[test]
    fn builder_resolves_senses_and_orders_entries() {
        let a = synset(1, 'n').members(["b", "A"]).definition("x");
        let b = synset(2, 'n').members(["A"]);
        let xml = lexicon()
            .synset(a)
            .synset(b)
            .entry(lex_entry("A", 'n').sense_relation(
                &synset_id(1, 'n'),
                "antonym",
                "b",
                &synset_id(1, 'n'),
            ))
            .build();
        let els = scan(&xml);
        let ids: Vec<&str> = named(&els, "Sense").iter().map(|s| attr(s, "id")).collect();
        // "A" sorts before "b" (case-insensitively); its senses follow the synset order.
        assert_eq!(
            ids,
            [
                "oewn-a__1.00.00..",
                "oewn-a__1.01.00..",
                "oewn-b__1.00.00.."
            ]
        );
        assert!(xml.contains("target=\"oewn-b__1.00.00..\""));
    }

    #[test]
    #[should_panic(expected = "no such sense")]
    fn relation_to_a_missing_sense_panics() {
        lexicon()
            .synset(synset(1, 'n').member("a"))
            .entry(lex_entry("a", 'n').sense_relation(
                &synset_id(1, 'n'),
                "antonym",
                "zzz",
                &synset_id(1, 'n'),
            ))
            .build();
    }

    #[test]
    #[should_panic(expected = "duplicate synset id")]
    fn duplicate_synset_id_panics() {
        lexicon()
            .synset(synset(1, 'n').member("a"))
            .synset(synset(1, 'n').member("b"))
            .build();
    }

    #[test]
    #[should_panic(expected = "duplicate member")]
    fn duplicate_member_panics() {
        lexicon()
            .synset(synset(1, 'n').member("a").member("a"))
            .build();
    }

    #[test]
    #[should_panic(expected = "no sense in that synset")]
    fn sense_relation_in_a_foreign_synset_panics() {
        lexicon()
            .synset(synset(1, 'n').member("a"))
            .synset(synset(2, 'n').member("b"))
            .entry(lex_entry("a", 'n').sense_relation(
                &synset_id(2, 'n'),
                "antonym",
                "b",
                &synset_id(2, 'n'),
            ))
            .build();
    }

    #[test]
    #[should_panic(expected = "no sense in that synset")]
    fn subcat_in_a_foreign_synset_panics() {
        lexicon()
            .synset(synset(1, 'v').member("a"))
            .synset(synset(2, 'v').member("b"))
            .entry(lex_entry("a", 'v').subcat(&synset_id(2, 'v'), "vtai"))
            .build();
    }

    #[test]
    #[should_panic(expected = "no sense in that synset")]
    fn sense_key_in_a_foreign_synset_panics() {
        lexicon()
            .synset(synset(1, 'n').member("a"))
            .synset(synset(2, 'n').member("b"))
            .entry(lex_entry("a", 'n').sense_key(&synset_id(2, 'n'), "9.99"))
            .build();
    }

    #[test]
    fn gz_roundtrip_is_deterministic() {
        let dir = std::env::temp_dir().join(format!("fixtures-xmlgz-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.xml.gz"), dir.join("b.xml.gz"));
        let xml = oewn_corpus();
        write_xml_gz(&xml, &a).unwrap();
        write_xml_gz(&xml, &b).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        let mut s = String::new();
        flate2::read::GzDecoder::new(File::open(&a).unwrap())
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, xml);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
