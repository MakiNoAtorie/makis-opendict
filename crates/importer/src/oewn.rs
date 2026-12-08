//! Open English WordNet (WN-LMF XML), parsed as a stream with quick-xml's event reader.
//!
//! The file's DOCTYPE names an external DTD URL. quick-xml never resolves or fetches it (it has
//! no networking at all); the `DocType` event is simply ignored. Entities in text and attribute
//! values (`&apos;`, `&amp;`, `&quot;`, character references) are unescaped.
//!
//! # What is kept
//! - `LexicalEntry`: the `Lemma` (`writtenForm`, `partOfSpeech` mapped n→noun, v→verb,
//!   a/s→adj, r→adv), its `Pronunciation`s (the US one preferred, else the first), the number
//!   of `Form`s (counted only), and each `Sense`'s synset with its `SenseRelation`
//!   targets of type `antonym`, and of type `also` or `similar` (sense ids, resolved to the
//!   target sense's entry).
//! - `Synset`: id, `members` (entry ids, in order), the first `Definition`, and the targets of
//!   its `SynsetRelation`s of type `similar` or `also` (together), `hyponym` and `hypernym`.
//!   `instance_hyponym`/`instance_hypernym` are not kept (SPEC "Synonyms view").
//!
//! Everything else (other relation types, examples, `SyntacticBehaviour`, ILI, `dc:*`
//! attributes) is ignored.
//!
//! Entries with the same (lemma, mapped pos) are grouped: an `a` entry and an `s`-sense of the
//! same lemma are one adjective, as are OEWN's rare duplicate entries for homographs.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::bufread::MultiGzDecoder;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::store::{Counters, bump, bump_by};
use crate::{Error, Phase, Progress};

/// Elements between cancel checks / progress reports.
const CHUNK: u64 = 50_000;

/// One sense of a lexical entry.
#[derive(Debug)]
pub(crate) struct OSense {
    /// Index into [`Oewn::synsets`].
    pub synset: u32,
    /// Lemma group indices ([`Oewn::groups`]) of the antonym targets.
    pub antonyms: Vec<u32>,
    /// Lemma group indices of the `also`/`similar` sense relation targets.
    pub similar: Vec<u32>,
}

/// All lexical entries with one (lemma, mapped pos).
#[derive(Debug)]
pub(crate) struct OGroup {
    pub lemma: Box<str>,
    pub pos: &'static str,
    /// IPA wrapped in slashes, US preferred.
    pub ipa: Option<Box<str>>,
    /// Senses in file order, one per distinct synset.
    pub senses: Vec<OSense>,
}

#[derive(Debug)]
pub(crate) struct OSynset {
    /// Member groups, in `members` order.
    pub members: Vec<u32>,
    pub definition: Option<Arc<str>>,
    /// Synset indices of the `similar` and `also` targets, in file order.
    pub similar: Vec<u32>,
    /// Synset indices of the `hyponym` targets (not `instance_hyponym`), in file order.
    pub hyponyms: Vec<u32>,
    /// Synset indices of the `hypernym` targets (not `instance_hypernym`), in file order.
    pub hypernyms: Vec<u32>,
}

/// The parsed lexicon.
#[derive(Debug, Default)]
pub(crate) struct Oewn {
    /// Lemma groups, in file order of their first entry.
    pub groups: Vec<OGroup>,
    pub synsets: Vec<OSynset>,
    by_key: HashMap<(Box<str>, &'static str), u32>,
}

impl Oewn {
    /// The group of `(lemma, pos)` (pos as stored in `entries`, e.g. `adj`).
    pub fn group(&self, lemma: &str, pos: &str) -> Option<u32> {
        let pos = map_kaikki_pos(pos)?;
        self.by_key.get(&(Box::from(lemma), pos)).copied()
    }
}

/// `entries.pos` values that OEWN covers, as `&'static str`.
fn map_kaikki_pos(pos: &str) -> Option<&'static str> {
    ["noun", "verb", "adj", "adv"]
        .into_iter()
        .find(|p| *p == pos)
}

/// WN-LMF part of speech → `entries.pos`.
pub(crate) fn map_pos(p: &str) -> Option<&'static str> {
    match p {
        "n" => Some("noun"),
        "v" => Some("verb"),
        "a" | "s" => Some("adj"),
        "r" => Some("adv"),
        _ => None,
    }
}

/// A lexical entry while parsing; senses keep string ids until everything is read.
#[derive(Default)]
struct RawLexEntry {
    id: String,
    lemma: Option<String>,
    pos: Option<&'static str>,
    prons: Vec<(Option<String>, String)>,
    senses: Vec<RawLexSense>,
}

struct RawLexSense {
    id: String,
    synset: String,
    antonyms: Vec<String>,
    similar: Vec<String>,
}

/// A kept `SynsetRelation` type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SynRel {
    Similar,
    Hyponym,
    Hypernym,
}

impl SynRel {
    fn parse(rel_type: &str) -> Option<Self> {
        match rel_type {
            "similar" | "also" => Some(Self::Similar),
            "hyponym" => Some(Self::Hyponym),
            "hypernym" => Some(Self::Hypernym),
            _ => None,
        }
    }
}

#[derive(Default)]
struct RawSynset {
    id: String,
    members: Vec<String>,
    definition: Option<String>,
    relations: Vec<(SynRel, String)>,
}

/// Which text is being collected.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TextTarget {
    None,
    Pronunciation,
    Definition,
}

/// Reads and parses `path` (gzip). Errors: [`Error::Io`] if it can't be opened,
/// [`Error::Xml`] if it is not well-formed or not WN-LMF-shaped, [`Error::Cancelled`].
pub(crate) fn read(
    path: &Path,
    counters: &mut Counters,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Oewn, Error> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let gz = MultiGzDecoder::new(BufReader::with_capacity(1 << 16, file));
    parse(
        BufReader::with_capacity(1 << 16, gz),
        path,
        counters,
        progress,
        cancel,
    )
}

fn xml_err(path: &Path, reader_pos: u64, msg: impl std::fmt::Display) -> Error {
    Error::Xml {
        path: path.to_owned(),
        message: format!("at byte {reader_pos}: {msg}"),
    }
}

fn attr(e: &BytesStart<'_>, name: &str, path: &Path, pos: u64) -> Result<Option<String>, Error> {
    for a in e.attributes() {
        let a = a.map_err(|err| xml_err(path, pos, err))?;
        if a.key.as_ref() == name {
            let v = a
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|err| xml_err(path, pos, err))?;
            return Ok(Some(v.into_owned()));
        }
    }
    Ok(None)
}

pub(crate) fn parse<R: std::io::BufRead>(
    input: R,
    path: &Path,
    counters: &mut Counters,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Oewn, Error> {
    let mut reader = Reader::from_reader(input);
    let mut buf = Vec::with_capacity(4096);

    let mut entries: Vec<RawLexEntry> = Vec::new();
    let mut synsets: Vec<RawSynset> = Vec::new();
    let mut cur_entry: Option<RawLexEntry> = None;
    let mut cur_synset: Option<RawSynset> = None;
    let mut text = String::new();
    let mut target = TextTarget::None;
    let mut pron_variety: Option<String> = None;
    let mut n_elems = 0u64;
    let mut n_forms = 0u64;
    let mut saw_root = false;
    // Set at `</LexicalResource>`: a document cut off between two elements is still
    // well-formed up to that point, so this is what catches it.
    let mut root_closed = false;

    progress(Progress {
        phase: Phase::Wordnet,
        ..Progress::default()
    });
    loop {
        let pos = reader.buffer_position();
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|e| xml_err(path, pos, e))?;
        match ev {
            Event::Eof => break,
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(ev, Event::Empty(_));
                n_elems += 1;
                if n_elems.is_multiple_of(CHUNK) {
                    progress(Progress {
                        phase: Phase::Wordnet,
                        lines_read: n_elems,
                        ..Progress::default()
                    });
                    if cancel.load(Ordering::Relaxed) {
                        return Err(Error::Cancelled);
                    }
                }
                match e.name().as_ref() {
                    "LexicalResource" => {
                        saw_root = true;
                        root_closed |= empty;
                    }
                    "LexicalEntry" => {
                        let id = attr(e, "id", path, pos)?.unwrap_or_default();
                        let entry = RawLexEntry {
                            id,
                            ..RawLexEntry::default()
                        };
                        if empty {
                            entries.push(entry);
                        } else {
                            cur_entry = Some(entry);
                        }
                    }
                    "Lemma" => {
                        if let Some(le) = cur_entry.as_mut() {
                            le.lemma = attr(e, "writtenForm", path, pos)?;
                            let p = attr(e, "partOfSpeech", path, pos)?.unwrap_or_default();
                            le.pos = map_pos(&p);
                            if le.pos.is_none() {
                                bump(counters, "oewn.entries.unknown_pos");
                            }
                        }
                    }
                    "Pronunciation" if !empty => {
                        pron_variety = attr(e, "variety", path, pos)?;
                        target = TextTarget::Pronunciation;
                        text.clear();
                    }
                    "Form" => n_forms += 1,
                    "Sense" => {
                        if let Some(le) = cur_entry.as_mut() {
                            let id = attr(e, "id", path, pos)?.unwrap_or_default();
                            let synset = attr(e, "synset", path, pos)?.unwrap_or_default();
                            le.senses.push(RawLexSense {
                                id,
                                synset,
                                antonyms: Vec::new(),
                                similar: Vec::new(),
                            });
                        }
                    }
                    "SenseRelation" => {
                        let rel = attr(e, "relType", path, pos)?;
                        let antonym = rel.as_deref() == Some("antonym");
                        let similar = matches!(rel.as_deref(), Some("also" | "similar"));
                        if (antonym || similar)
                            && let Some(s) = cur_entry.as_mut().and_then(|le| le.senses.last_mut())
                            && let Some(t) = attr(e, "target", path, pos)?
                        {
                            if antonym {
                                s.antonyms.push(t);
                            } else {
                                s.similar.push(t);
                            }
                        }
                    }
                    "SynsetRelation" => {
                        if let Some(rel) = attr(e, "relType", path, pos)?
                            .as_deref()
                            .and_then(SynRel::parse)
                            && let Some(s) = cur_synset.as_mut()
                            && let Some(t) = attr(e, "target", path, pos)?
                        {
                            s.relations.push((rel, t));
                        }
                    }
                    "Synset" => {
                        let id = attr(e, "id", path, pos)?.unwrap_or_default();
                        let members = attr(e, "members", path, pos)?
                            .unwrap_or_default()
                            .split_whitespace()
                            .map(str::to_owned)
                            .collect();
                        let s = RawSynset {
                            id,
                            members,
                            definition: None,
                            relations: Vec::new(),
                        };
                        if empty {
                            synsets.push(s);
                        } else {
                            cur_synset = Some(s);
                        }
                    }
                    "Definition"
                        if !empty
                            && cur_synset.as_ref().is_some_and(|s| s.definition.is_none()) =>
                    {
                        target = TextTarget::Definition;
                        text.clear();
                    }
                    _ => {}
                }
            }
            Event::Text(t) if target != TextTarget::None => {
                text.push_str(&t.xml10_content());
            }
            Event::GeneralRef(r) if target != TextTarget::None => {
                if let Some(ch) = r.resolve_char_ref().map_err(|e| xml_err(path, pos, e))? {
                    text.push(ch);
                } else {
                    let name = r.xml10_content();
                    match quick_xml::escape::resolve_predefined_entity(&name) {
                        Some(v) => text.push_str(v),
                        None => {
                            return Err(xml_err(path, pos, format!("unknown entity &{name};")));
                        }
                    }
                }
            }
            Event::End(ref e) => match e.name().as_ref() {
                "LexicalResource" => root_closed = true,
                "LexicalEntry" => entries.extend(cur_entry.take()),
                "Synset" => synsets.extend(cur_synset.take()),
                "Pronunciation" if target == TextTarget::Pronunciation => {
                    if let Some(le) = cur_entry.as_mut() {
                        let ipa = text.trim();
                        if !ipa.is_empty() {
                            le.prons.push((pron_variety.take(), ipa.to_owned()));
                        }
                    }
                    target = TextTarget::None;
                }
                "Definition" if target == TextTarget::Definition => {
                    if let Some(s) = cur_synset.as_mut() {
                        let d = text.split_whitespace().collect::<Vec<_>>().join(" ");
                        if !d.is_empty() {
                            s.definition = Some(d);
                        }
                    }
                    target = TextTarget::None;
                }
                _ => {}
            },
            // DocType (with its external DTD URL), Decl, comments, PIs: ignored, never resolved.
            _ => {}
        }
        buf.clear();
    }
    if !saw_root {
        return Err(xml_err(
            path,
            reader.buffer_position(),
            "no LexicalResource element",
        ));
    }
    if !root_closed {
        return Err(xml_err(
            path,
            reader.buffer_position(),
            "unexpected end of file: LexicalResource is not closed (truncated?)",
        ));
    }
    bump_by(counters, "oewn.forms", n_forms);
    Ok(build(entries, synsets, counters))
}

/// Resolves string ids into the compact model and groups entries by (lemma, mapped pos).
fn build(entries: Vec<RawLexEntry>, synsets: Vec<RawSynset>, counters: &mut Counters) -> Oewn {
    bump_by(counters, "oewn.lexical_entries", entries.len() as u64);
    bump_by(counters, "oewn.synsets", synsets.len() as u64);

    let synset_idx: HashMap<&str, u32> = synsets
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i as u32))
        .collect();

    // Groups, in file order of the first entry.
    let mut oewn = Oewn::default();
    let mut entry_group: Vec<Option<u32>> = Vec::with_capacity(entries.len());
    for e in &entries {
        let (Some(lemma), Some(pos)) = (e.lemma.as_deref().map(str::trim), e.pos) else {
            entry_group.push(None);
            continue;
        };
        if lemma.is_empty() {
            entry_group.push(None);
            continue;
        }
        let key: (Box<str>, &'static str) = (lemma.into(), pos);
        let g = match oewn.by_key.get(&key) {
            Some(&g) => g,
            None => {
                let g = oewn.groups.len() as u32;
                oewn.groups.push(OGroup {
                    lemma: lemma.into(),
                    pos,
                    ipa: None,
                    senses: Vec::new(),
                });
                oewn.by_key.insert(key, g);
                g
            }
        };
        entry_group.push(Some(g));
    }
    let entry_idx: HashMap<&str, u32> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| entry_group[i].map(|g| (e.id.as_str(), g)))
        .collect();
    let mut sense_group: HashMap<&str, u32> = HashMap::new();
    for (e, g) in entries.iter().zip(&entry_group) {
        if let Some(g) = g {
            for s in &e.senses {
                sense_group.insert(&s.id, *g);
            }
        }
    }

    for (e, g) in entries.iter().zip(&entry_group) {
        let Some(g) = *g else { continue };
        let group = &mut oewn.groups[g as usize];
        if group.ipa.is_none() {
            let us = e.prons.iter().find(|(v, _)| v.as_deref() == Some("US"));
            if let Some((_, ipa)) = us.or(e.prons.first()) {
                group.ipa = Some(format!("/{ipa}/").into());
            }
        }
        for s in &e.senses {
            let Some(&syn) = synset_idx.get(s.synset.as_str()) else {
                bump(counters, "oewn.senses.unknown_synset");
                continue;
            };
            let mut antonyms = Vec::new();
            for t in &s.antonyms {
                match sense_group.get(t.as_str()) {
                    Some(&tg) => antonyms.push(tg),
                    None => bump(counters, "oewn.antonyms.unknown_target"),
                }
            }
            let mut similar = Vec::new();
            for t in &s.similar {
                match sense_group.get(t.as_str()) {
                    Some(&tg) => similar.push(tg),
                    None => bump(counters, "oewn.sense_similar.unknown_target"),
                }
            }
            match group.senses.iter_mut().find(|x| x.synset == syn) {
                Some(x) => {
                    x.antonyms.extend(antonyms);
                    x.similar.extend(similar);
                }
                None => group.senses.push(OSense {
                    synset: syn,
                    antonyms,
                    similar,
                }),
            }
        }
    }

    oewn.synsets = synsets
        .iter()
        .map(|s| {
            let mut members: Vec<u32> = Vec::with_capacity(s.members.len());
            for m in &s.members {
                match entry_idx.get(m.as_str()) {
                    Some(&g) if !members.contains(&g) => members.push(g),
                    Some(_) => {}
                    None => bump(counters, "oewn.members.unknown_entry"),
                }
            }
            let mut similar = Vec::new();
            let mut hyponyms = Vec::new();
            let mut hypernyms = Vec::new();
            for (rel, t) in &s.relations {
                let Some(&ti) = synset_idx.get(t.as_str()) else {
                    bump(counters, "oewn.synset_relations.unknown_target");
                    continue;
                };
                let v = match rel {
                    SynRel::Similar => &mut similar,
                    SynRel::Hyponym => &mut hyponyms,
                    SynRel::Hypernym => &mut hypernyms,
                };
                if !v.contains(&ti) {
                    v.push(ti);
                }
            }
            OSynset {
                members,
                definition: s.definition.as_deref().map(Arc::from),
                similar,
                hyponyms,
                hypernyms,
            }
        })
        .collect();
    symmetrize_hypernyms(&mut oewn.synsets, counters);
    bump_by(counters, "oewn.lemma_groups", oewn.groups.len() as u64);
    oewn
}

/// Makes `hypernym` and `hyponym` mirror each other: the real file lists both directions, but
/// a link given in one direction only is still honoured (`oewn.hypernyms.mirrored`), so sibling
/// caps and neighbourhoods never depend on which side was written.
fn symmetrize_hypernyms(synsets: &mut [OSynset], counters: &mut Counters) {
    let mut add: Vec<(u32, bool, u32)> = Vec::new();
    for (i, s) in synsets.iter().enumerate() {
        let i = i as u32;
        for &h in &s.hypernyms {
            if !synsets[h as usize].hyponyms.contains(&i) {
                add.push((h, true, i));
            }
        }
        for &t in &s.hyponyms {
            if !synsets[t as usize].hypernyms.contains(&i) {
                add.push((t, false, i));
            }
        }
    }
    bump_by(counters, "oewn.hypernyms.mirrored", add.len() as u64);
    for (at, hyponym, other) in add {
        let s = &mut synsets[at as usize];
        let v = if hyponym {
            &mut s.hyponyms
        } else {
            &mut s.hypernyms
        };
        if !v.contains(&other) {
            v.push(other);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(xml: &str) -> Result<(Oewn, Counters), Error> {
        let mut c = Counters::new();
        let o = parse(
            xml.as_bytes(),
            Path::new("t.xml"),
            &mut c,
            &mut |_| {},
            &AtomicBool::new(false),
        )?;
        Ok((o, c))
    }

    fn lemmas(o: &Oewn, gs: &[u32]) -> Vec<String> {
        gs.iter()
            .map(|&g| o.groups[g as usize].lemma.to_string())
            .collect()
    }

    #[test]
    fn corpus_model() {
        let (o, c) = parse_str(&fixtures::wordnet::oewn_corpus()).unwrap();
        // happy: one adjective group (a + s synsets), three senses, US IPA, antonym unhappy.
        let g = o.group("happy", "adj").unwrap();
        let happy = &o.groups[g as usize];
        assert_eq!(happy.ipa.as_deref(), Some("/ˈhæpi/"));
        assert_eq!(happy.senses.len(), 3);
        let s0 = &o.synsets[happy.senses[0].synset as usize];
        assert_eq!(
            s0.definition.as_deref(),
            Some("enjoying or showing or marked by joy or pleasure")
        );
        assert_eq!(lemmas(&o, &s0.members), ["happy", "glad"]);
        assert_eq!(lemmas(&o, &happy.senses[0].antonyms), ["unhappy"]);
        // derivation relations are ignored.
        assert!(happy.senses[1].antonyms.is_empty());
        assert!(o.group("happy", "noun").is_none());
        assert!(o.group("glad", "adj").is_some());
        // Entities: o'clock (&apos;) and a definition with &amp; and &quot;.
        let oc = o.group("o'clock", "adv").unwrap();
        assert_eq!(o.groups[oc as usize].ipa.as_deref(), Some("/əˈklɑk/"));
        let q = &o.groups[o.group("quokka", "noun").unwrap() as usize];
        assert_eq!(
            o.synsets[q.senses[0].synset as usize].definition.as_deref(),
            Some("a small marsupial often called the \"happiest animal\" in news & photos")
        );
        // Multi-word and mixed-case members.
        let d = &o.groups[o.group("dog", "noun").unwrap() as usize];
        assert_eq!(
            lemmas(&o, &o.synsets[d.senses[0].synset as usize].members),
            ["dog", "domestic dog", "Canis familiaris"]
        );
        assert!(o.group("Canis familiaris", "noun").is_some());
        assert!(c["oewn.forms"] > 0);
        assert!(!c.contains_key("oewn.members.unknown_entry"));
    }

    #[test]
    fn malformed_xml_is_an_error() {
        let r = parse_str("<LexicalResource><Lexicon><LexicalEntry></Lexicon>");
        assert!(matches!(r, Err(Error::Xml { .. })), "{r:?}");
        let r = parse_str("not xml at all");
        assert!(matches!(r, Err(Error::Xml { .. })), "{r:?}");
        // Cut off between two elements: every tag so far is well-formed, but the root is
        // never closed.
        let r = parse_str(
            "<LexicalResource><Lexicon id=\"x\"><LexicalEntry id=\"e\">\
             <Lemma writtenForm=\"a\" partOfSpeech=\"n\"/></LexicalEntry>",
        );
        assert!(matches!(r, Err(Error::Xml { .. })), "{r:?}");
    }

    #[test]
    fn doctype_is_ignored() {
        let xml = "<?xml version=\"1.0\"?>\n<!DOCTYPE LexicalResource SYSTEM \"http://127.0.0.1:9/never.dtd\">\n\
                   <LexicalResource><Lexicon id=\"x\"></Lexicon></LexicalResource>";
        let (o, _) = parse_str(xml).unwrap();
        assert!(o.groups.is_empty());
    }
}
