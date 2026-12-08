//! Golden tests for search ranking (SPEC "Testing", checkpoint 3), against a small DB built
//! from the generated fixtures (`fixtures::kaikki` + the OEWN fixture) by `importer::import`.
//!
//! SPEC cases: `ano`/`año`, `cancion`, `fui`, `once`, an empty query, a query with no hits.
//! Plus: the direction toggle (`once`, `red`, `sale`), EN→ES reverse hits, synonyms,
//! inflected forms, prefix order, the FTS fallback and hostile FTS input, an incompatible
//! schema version and a missing DB.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use dict_core::{
    Dict, Direction, Error, GroupAnchor, LookupResult, RelationGroup, RelationKind, RelationView,
    Tier,
};
use fixtures::kaikki::{fixture_lines, write_jsonl_gz};
use fixtures::wordnet::{oewn_corpus, write_xml_gz};
use importer::{ImportOptions, import};

/// File names come from the embedded `data/sources.toml`, so a bump there cannot leave the
/// fixture DB without a source.
fn source_file(id: &str) -> String {
    importer::sources::source(id).file
}

/// The fixture DB, imported once per test binary.
fn db_path() -> &'static Path {
    static DB: OnceLock<PathBuf> = OnceLock::new();
    DB.get_or_init(|| {
        // A fixed dir (removed and regenerated here), so runs do not accumulate temp dirs.
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dict-cli-golden");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_jsonl_gz(
            fixture_lines(None),
            &dir.join(source_file(importer::sources::KAIKKI_ID)),
        )
        .unwrap();
        write_xml_gz(
            &oewn_corpus(),
            &dir.join(source_file(importer::sources::OEWN_ID)),
        )
        .unwrap();
        let o = ImportOptions {
            data_dir: dir.clone(),
            out: dir.join("dict.db"),
            built_at: None,
        };
        import(&o, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        o.out
    })
}

fn dict() -> Dict {
    Dict::open(db_path()).unwrap()
}

/// A thesaurus for the fixture corpus: `happy` (adjective) and `dog` (noun), both in OEWN and
/// kaikki. Terms attached to a synset need a score of at least 2 (SPEC "Synonyms view"):
/// `jolly` and `gleeful` are in the Moby lists of two neighbours of `happy` (`glad`,
/// `felicitous`), so they attach to its first synset; `cheery`, `blissful` and `sunny` score
/// 0 or 1 and are unattached. For `dog`, `hound` and `mutt` are in the lists of `canine` and
/// `canid` (hypernym members) and attach to the dog synset.
fn moby_text() -> String {
    use fixtures::moby::line;
    [
        line(
            "happy",
            &["jolly", "gleeful", "cheery", "blissful", "sunny"],
        ),
        line("glad", &["happy", "jolly", "gleeful", "cheery"]),
        line("felicitous", &["happy", "jolly", "gleeful"]),
        line("dog", &["hound", "mutt", "cur", "zzzunknown"]),
        line("canine", &["dog", "hound", "mutt"]),
        line("canid", &["dog", "hound", "mutt"]),
    ]
    .concat()
}

/// The fixture DB imported with a Moby file as well, once per test binary.
fn moby_db_path() -> &'static Path {
    static DB: OnceLock<PathBuf> = OnceLock::new();
    DB.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dict-cli-golden-moby");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_jsonl_gz(
            fixture_lines(None),
            &dir.join(source_file(importer::sources::KAIKKI_ID)),
        )
        .unwrap();
        write_xml_gz(
            &oewn_corpus(),
            &dir.join(source_file(importer::sources::OEWN_ID)),
        )
        .unwrap();
        fixtures::moby::write_moby(
            &moby_text(),
            &dir.join(source_file(importer::sources::MOBY_ID)),
        )
        .unwrap();
        let o = ImportOptions {
            data_dir: dir.clone(),
            out: dir.join("dict.db"),
            built_at: None,
        };
        import(&o, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        o.out
    })
}

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "dict-cli-test-{}-{tag}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `tier word (pos[ etym])` per hit, plus `form → lemma: label` for form hits.
fn hits(res: &LookupResult) -> Vec<String> {
    res.hits
        .iter()
        .map(|h| {
            let mut s = format!("{} {} ({}", h.tier.as_str(), h.entry.word, h.entry.pos);
            if h.entry.etym_no != 0 {
                s.push_str(&format!(" {}", h.entry.etym_no));
            }
            s.push(')');
            for f in &h.forms {
                s.push_str(&format!(" [{}: {}]", f.form, f.label()));
            }
            s
        })
        .collect()
}

fn lookup(q: &str, dir: Direction) -> Vec<String> {
    hits(&dict().lookup(q, dir).unwrap())
}

fn es(q: &str) -> Vec<String> {
    lookup(q, Direction::EsEn)
}

fn en(q: &str) -> Vec<String> {
    lookup(q, Direction::EnEs)
}

// ---------------------------------------------------------------------------------------------
// SPEC ranking cases
// ---------------------------------------------------------------------------------------------

#[test]
fn ano_and_año_exact_beats_folded() {
    assert_eq!(es("ano"), ["exact ano (noun)", "folded año (noun)"]);
    assert_eq!(es("año"), ["exact año (noun)", "folded ano (noun)"]);
    // Case is not significant for exactness; diacritics are.
    assert_eq!(es("AÑO"), ["exact año (noun)", "folded ano (noun)"]);
}

#[test]
fn cancion_folds_to_canción() {
    // `cancion` is also stored as a misspelling form of canción: the entry appears once, at
    // its best tier.
    assert_eq!(es("cancion"), ["folded canción (noun)"]);
    assert_eq!(es("canción"), ["exact canción (noun)"]);
}

#[test]
fn fui_resolves_to_ir_and_ser_with_merged_labels() {
    // Two tag sets per lemma in the DB (form_of entry vs the lemma's table) merge into one.
    assert_eq!(
        es("fui"),
        [
            "form ir (verb) [fui: 1st pers. sing. preterite indicative of]",
            "form ser (verb) [fui: 1st pers. sing. preterite indicative of]",
        ]
    );
    let res = dict().lookup("fui", Direction::EsEn).unwrap();
    assert_eq!(
        res.hits[0].forms[0].tag_sets,
        [["first-person", "indicative", "preterite", "singular"]]
    );
}

#[test]
fn once_follows_the_toggle() {
    assert_eq!(es("once"), ["exact once (noun 2)", "exact once (num 1)"]);
    assert_eq!(en("once"), ["exact once (adv 1)", "exact once (conj 1)"]);
    assert_eq!(
        lookup("once", Direction::Synonyms),
        ["exact once (adv 1)", "exact once (conj 1)"]
    );
}

#[test]
fn empty_query_gives_empty_result() {
    for q in ["", "   ", "\t\n"] {
        for d in Direction::ALL {
            let r = dict().lookup(q, d).unwrap();
            assert!(r.is_empty(), "{q:?} {d}");
            assert!(dict().complete(q, d, 20).unwrap().is_empty());
            assert!(dict().fulltext(q, d, 20).unwrap().is_empty());
        }
    }
}

#[test]
fn query_with_no_hits() {
    for d in Direction::ALL {
        let r = dict().lookup("xyzzy", d).unwrap();
        assert!(r.is_empty(), "{d}: {r:?}");
        assert!(r.best().is_none());
    }
}

// ---------------------------------------------------------------------------------------------
// Direction toggle
// ---------------------------------------------------------------------------------------------

#[test]
fn red_follows_the_toggle() {
    assert_eq!(es("red"), ["exact red (noun)"]);
    assert_eq!(
        en("red"),
        [
            "exact red (adj 1)",
            "exact red (noun 1)",
            "prefix reddish (adj)",
            "prefix redness (noun)"
        ]
    );
}

#[test]
fn sale_follows_the_toggle() {
    // Spanish: no headword `sale`, but it is a form of `salir`.
    assert_eq!(
        es("sale"),
        ["form salir (verb) [sale: 3rd pers. sing. present indicative of]"]
    );
    assert_eq!(en("sale"), ["exact sale (noun 1)"]);
}

// ---------------------------------------------------------------------------------------------
// EN→ES and synonyms
// ---------------------------------------------------------------------------------------------

#[test]
fn dog_en_es_primary_and_reverse() {
    let d = dict();
    let r = d.lookup("dog", Direction::EnEs).unwrap();
    assert_eq!(hits(&r), ["exact dog (noun 1)", "exact dog (verb 1)"]);
    let rev: Vec<(String, Vec<u32>)> = r
        .reverse
        .iter()
        .map(|h| (h.entry.word.clone(), h.senses.clone()))
        .collect();
    assert_eq!(rev, [("perro".to_owned(), vec![1])]);
    // perro is the translation of the first sense, in the entry.
    let e = d.entry(r.hits[0].entry.id).unwrap();
    let terms: Vec<&str> = e.senses[0]
        .translations
        .iter()
        .map(|t| t.term.as_str())
        .collect();
    assert_eq!(terms, ["perro", "chucho"]);
    // The reverse index is not used in the other directions.
    assert!(
        d.lookup("dog", Direction::Synonyms)
            .unwrap()
            .reverse
            .is_empty()
    );
    assert!(d.lookup("dog", Direction::EsEn).unwrap().reverse.is_empty());
}

#[test]
fn reverse_hits_without_an_english_entry() {
    // No `en` headword `hound`, but perro's gloss has it.
    let r = dict().lookup("hound", Direction::EnEs).unwrap();
    assert!(r.hits.is_empty(), "{:?}", hits(&r));
    let rev: Vec<&str> = r.reverse.iter().map(|h| h.entry.word.as_str()).collect();
    assert_eq!(rev, ["perro"]);
    // `year`: two senses of año.
    let r = dict().lookup("year", Direction::EnEs).unwrap();
    assert_eq!(r.reverse[0].entry.word, "año");
    assert_eq!(r.reverse[0].senses, [1, 2]);
}

#[test]
fn reverse_hits_ranked_by_sense_count() {
    // `song`: canción (2 senses) and canto (2 senses) tie; tiebreak on the folded word.
    let r = dict().lookup("song", Direction::EnEs).unwrap();
    let rev: Vec<&str> = r.reverse.iter().map(|h| h.entry.word.as_str()).collect();
    assert_eq!(rev, ["canción", "canto"]);
    // `be`: ser verb (3 senses) only.
    let r = dict().lookup("be", Direction::EnEs).unwrap();
    let rev: Vec<String> = r.reverse.iter().map(|h| h.entry.heading()).collect();
    assert_eq!(rev, ["ser (verb)"]);
}

/// `(anchor, label, synonyms, antonyms)` of a relation group in the Basic view.
type Group<'a> = (GroupAnchor, Option<&'a str>, Vec<&'a str>, Vec<&'a str>);

fn tier_terms(g: &RelationGroup, kind: RelationKind) -> Vec<&str> {
    g.tier(kind)
        .map(|t| t.terms.iter().map(|r| r.term.as_str()).collect())
        .unwrap_or_default()
}

#[test]
fn synonyms_happy() {
    let d = dict();
    let r = d.lookup("happy", Direction::Synonyms).unwrap();
    assert_eq!(hits(&r), ["exact happy (adj)"]);
    let e = d.entry(r.hits[0].entry.id).unwrap();
    // The ES/EN directions' view: synonyms and antonyms from Wiktionary and WordNet only, so
    // this holds whatever other kinds and sources the importer adds.
    let basic = e.relation_groups_in(RelationView::Basic);
    let s1 = &basic[0];
    assert_eq!(s1.anchor, GroupAnchor::Sense(1));
    let sources: Vec<(&str, &str)> = s1
        .tier(RelationKind::Synonym)
        .unwrap()
        .terms
        .iter()
        .map(|r| (r.term.as_str(), r.source.as_str()))
        .collect();
    assert_eq!(
        sources,
        [
            ("cheerful", "wikt"),
            ("content", "wikt"),
            ("blithe", "wikt"),
            ("merry", "wikt")
        ]
    );
    let groups: Vec<Group<'_>> = basic
        .iter()
        .filter(|g| !matches!(g.anchor, GroupAnchor::Sense(_)))
        .map(|g| {
            (
                g.anchor,
                g.label.as_deref(),
                tier_terms(g, RelationKind::Synonym),
                tier_terms(g, RelationKind::Antonym),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [
            (
                GroupAnchor::Wiktionary,
                None,
                vec!["joyful"],
                vec!["dejected"]
            ),
            // The WordNet synsets have no `syn`/`ant` rows left: `glad` and `unhappy` are
            // listed under senses 3 and 1, `felicitous` and `well-chosen` as `similar` of the
            // first synset (SPEC "Deduplication"), which the Basic view does not show.
        ]
    );
    let full: Vec<(GroupAnchor, Option<&str>, Vec<&str>)> = e
        .relation_groups
        .iter()
        .filter(|g| g.anchor == GroupAnchor::WordNet)
        .map(|g| {
            (
                g.anchor,
                g.label.as_deref(),
                tier_terms(g, RelationKind::Similar),
            )
        })
        .collect();
    assert_eq!(
        full,
        [(
            GroupAnchor::WordNet,
            Some("enjoying or showing or marked by joy or pleasure"),
            vec!["felicitous", "well-chosen"]
        )]
    );
    // The Synonyms view has at least as much, in the same group order.
    let full: Vec<(GroupAnchor, Option<&str>)> = e
        .relation_groups
        .iter()
        .map(|g| (g.anchor, g.label.as_deref()))
        .collect();
    let want: Vec<(GroupAnchor, Option<&str>)> = basic
        .iter()
        .map(|g| (g.anchor, g.label.as_deref()))
        .collect();
    assert!(
        want.iter().all(|w| full.contains(w)),
        "{full:?} lacks some of {want:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Forms, prefix, full text
// ---------------------------------------------------------------------------------------------

#[test]
fn inflected_canciones_leads_to_canción() {
    assert_eq!(
        es("canciones"),
        ["form canción (noun) [canciones: fem. pl. of]"]
    );
}

#[test]
fn form_spelled_like_the_query_ranks_first() {
    // `anos` (form of ano) is spelled like the query; `años` (form of año) only folds to it.
    assert_eq!(
        es("anos"),
        [
            "form ano (noun) [anos: masc. pl. of]",
            "form año (noun) [años: masc. pl. of]"
        ]
    );
    assert_eq!(
        es("años"),
        [
            "form año (noun) [años: masc. pl. of]",
            "form ano (noun) [anos: masc. pl. of]"
        ]
    );
}

#[test]
fn ambiguous_form_keeps_separate_readings() {
    let r = dict().lookup("cantamos", Direction::EsEn).unwrap();
    assert_eq!(
        hits(&r),
        [
            "form cantar (verb) [cantamos: 1st pers. pl. present indicative of; 1st pers. pl. preterite indicative of]"
        ]
    );
}

#[test]
fn headword_and_form_both_listed() {
    // `canto` is a noun headword and a form of the verb cantar; `casa` likewise with casar.
    assert_eq!(
        es("canto"),
        [
            "exact canto (noun 1)",
            "form cantar (verb) [canto: 1st pers. sing. present indicative of] \
             [cantó: 3rd pers. sing. preterite indicative of]"
        ]
    );
    assert_eq!(
        es("casa"),
        [
            "exact casa (noun 1)",
            "form casar (verb) [casa: 2nd pers. sing. imperative of; sing. present indicative of]",
        ]
    );
}

#[test]
fn prefix_can_is_shorter_first_then_more_senses() {
    assert_eq!(
        es("can"),
        [
            "prefix canto (noun 1)",
            "prefix cantar (verb)",
            "prefix cantar (noun)",
            "prefix canción (noun)",
        ]
    );
    let words: Vec<String> = dict()
        .complete("can", Direction::EsEn, 20)
        .unwrap()
        .into_iter()
        .map(|c| c.word)
        .collect();
    assert_eq!(words, ["canto", "cantar", "canción"]);
}

#[test]
fn complete_suggests_lemmas_of_forms_and_respects_limit() {
    let d = dict();
    let c: Vec<(String, Option<String>)> = d
        .complete("fui", Direction::EsEn, 20)
        .unwrap()
        .into_iter()
        .map(|c| (c.word, c.form))
        .collect();
    assert_eq!(
        c,
        [
            ("ir".to_owned(), Some("fui".to_owned())),
            ("ser".to_owned(), Some("fui".to_owned()))
        ]
    );
    let c: Vec<String> = d
        .complete("ca", Direction::EsEn, 2)
        .unwrap()
        .into_iter()
        .map(|c| c.word)
        .collect();
    assert_eq!(c, ["casa", "canto"]);
    let c: Vec<String> = d
        .complete("ANO", Direction::EsEn, 20)
        .unwrap()
        .into_iter()
        .map(|c| c.word)
        .collect();
    // Folded-equal headwords first, the one spelled like the query (case aside) leading;
    // then the lemmas of the form `anos`? No: `ano` is no form. Then prefix matches (none).
    assert_eq!(c, ["ano", "año"]);
    let c: Vec<String> = d
        .complete("año", Direction::EsEn, 20)
        .unwrap()
        .into_iter()
        .map(|c| c.word)
        .collect();
    assert_eq!(c, ["año", "ano"]);
}

#[test]
fn fulltext_fallback_when_no_headword_matches() {
    let r = dict().lookup("snack", Direction::EsEn).unwrap();
    assert_eq!(hits(&r), ["fulltext once (noun 2)"]);
    assert_eq!(
        r.hits[0].snippet.as_deref(),
        Some("elevenses; afternoon snack")
    );
    // Multi-word: every term must occur.
    let r = dict().lookup("go out", Direction::EsEn).unwrap();
    assert_eq!(hits(&r), ["fulltext salir (verb)"]);
    // Restricted to the direction's language: `snack` is in no English gloss.
    assert!(
        dict()
            .lookup("snack", Direction::EnEs)
            .unwrap()
            .hits
            .is_empty()
    );
    // No fallback when a headword matched.
    assert!(
        dict()
            .lookup("ano", Direction::EsEn)
            .unwrap()
            .hits
            .iter()
            .all(|h| h.tier != Tier::FullText)
    );
}

#[test]
fn fulltext_explicit() {
    let d = dict();
    // `dog` in English glosses of Spanish entries: perro.
    let h = d.fulltext("dog", Direction::EsEn, 10).unwrap();
    let words: Vec<&str> = h.iter().map(|h| h.entry.word.as_str()).collect();
    assert_eq!(words, ["perro"]);
    // Diacritics ignored, one hit per entry.
    let h = d.fulltext("cancion", Direction::EsEn, 10).unwrap();
    assert!(h.is_empty());
    let h = d.fulltext("family", Direction::EnEs, 10).unwrap();
    let words: Vec<String> = h.iter().map(|h| h.entry.heading()).collect();
    assert_eq!(words.len(), 3, "{words:?}");
    assert_eq!(d.fulltext("dog", Direction::EsEn, 0).unwrap(), []);
}

#[test]
fn fts_hostile_input_never_errors() {
    let d = dict();
    let nasty = [
        "\"",
        "\"\"",
        "'",
        "*",
        "dog*",
        "-dog",
        "dog -cat",
        "NEAR(dog house)",
        "NEAR",
        "dog AND",
        "AND",
        "OR",
        "NOT",
        "NOT dog",
        "(dog",
        "dog)",
        "()",
        "^dog",
        "gloss:dog",
        "{gloss}: dog",
        "d\"o\"g",
        "+",
        "a + b",
        ":",
        "\\",
        "%",
        "_",
        "\u{0}",
        "ñ\u{301}",
        "😀",
        "\"dog",
        "dog\"",
        "* OR *",
        "x'FFFF'",
        "'; DROP TABLE senses; --",
    ];
    for n in nasty {
        for dir in Direction::ALL {
            d.lookup(n, dir)
                .unwrap_or_else(|e| panic!("lookup {n:?}: {e}"));
            d.fulltext(n, dir, 20)
                .unwrap_or_else(|e| panic!("fulltext {n:?}: {e}"));
            d.complete(n, dir, 20)
                .unwrap_or_else(|e| panic!("complete {n:?}: {e}"));
        }
    }
    // Operators are literal words: `near` is in no gloss, so nothing matches.
    assert!(
        d.fulltext("dog NEAR hound", Direction::EsEn, 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        d.fulltext("\"dog\"*", Direction::EsEn, 10).unwrap().len(),
        1
    );
}

// ---------------------------------------------------------------------------------------------
// The entry view
// ---------------------------------------------------------------------------------------------

#[test]
fn entry_view_es() {
    let d = dict();
    let id = d.lookup("ir", Direction::EsEn).unwrap().hits[0].entry.id;
    let e = d.entry(id).unwrap();
    assert_eq!(e.summary.word, "ir");
    assert_eq!(e.ipa.as_deref(), Some("/iɾ/"));
    assert_eq!(e.senses.len(), 3);
    assert_eq!(e.senses[0].number, 1);
    assert_eq!(e.senses[0].tags, ["intransitive"]);
    assert_eq!(e.senses[0].gloss_terms, ["go"]);
    assert_eq!(e.senses[2].gloss_terms, ["fit", "suit"]);
    assert_eq!(e.senses[0].examples[0].text, "Nos gusta ir al cine.");
    let table: Vec<(&str, Vec<&str>)> = e
        .inflections
        .iter()
        .map(|i| {
            (
                i.label.as_str(),
                i.forms.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        table,
        [
            ("past participle", vec!["ido"]),
            ("1st pers. sing. present", vec!["voy"]),
            ("sing. preterite indicative", vec!["fue"]),
            ("1st pers. sing. preterite indicative", vec!["fui"]),
        ]
    );
    assert_eq!(
        e.to_plain_text(),
        "ir (verb)  /iɾ/\n\
         1. (intransitive) to go (away from the speaker)\n   \
         · Nos gusta ir al cine. — We like going to the cinema.\n   \
         en: go\n\
         2. (auxiliary) used to express the near future\n   \
         · Voy a leer un rato. — I am going to read for a while.\n\
         3. (reflexive) to fit; to suit\n   \
         en: fit, suit\n\
         Forms:\n  \
         past participle: ido\n  \
         1st pers. sing. present: voy\n  \
         sing. preterite indicative: fue\n  \
         1st pers. sing. preterite indicative: fui\n"
    );
}

#[test]
fn entry_view_en_unmatched_translations() {
    let d = dict();
    let r = d.lookup("house", Direction::EnEs).unwrap();
    let e = d.entry(r.hits[0].entry.id).unwrap();
    assert_eq!(e.summary.pos, "noun");
    assert_eq!(e.unmatched_translations.len(), 1);
    assert_eq!(e.unmatched_translations[0].label, None);
    assert_eq!(e.unmatched_translations[0].translations[0].term, "hogar");
    let red = d.lookup("red", Direction::EnEs).unwrap();
    let noun = red.hits.iter().find(|h| h.entry.pos == "noun").unwrap();
    let e = d.entry(noun.entry.id).unwrap();
    assert_eq!(
        e.unmatched_translations[0].label.as_deref(),
        Some("socialist or communist")
    );
}

#[test]
fn entry_view_en_plain_text() {
    let d = dict();
    let r = d.lookup("happy", Direction::Synonyms).unwrap();
    let e = d.entry(r.hits[0].entry.id).unwrap();
    // Fragments in order: robust to tiers and terms the importer adds (new kinds, Moby).
    let text = e.to_plain_text();
    let fragments = [
        "happy (adj)  /ˈhæpi/\n\
         1. Feeling or showing pleasure and contentment.\n   \
         · She gave a happy laugh.\n   \
         es: feliz, alegre, contento\n   \
         Synonyms: cheerful, content, blithe, merry",
        "\n   Antonyms: unhappy, glum\n\
         2. Having good fortune; lucky or favoured by chance.\n   \
         es: afortunado\n   \
         Synonyms: fortunate, lucky",
        "\n   Antonyms: unlucky\n\
         3. Pleased and willing to help or to agree.\n   \
         es: dispuesto\n   \
         Synonyms: glad, keen",
        "\n4. Well chosen and fitting.\n",
        "Synonyms and related words:\n",
        "\nForms:\n  \
         comparative: happier\n  \
         superlative: happiest\n",
    ];
    let mut rest = text.as_str();
    for f in fragments {
        let at = rest
            .find(f)
            .unwrap_or_else(|| panic!("{f:?} not found in order in:\n{text}"));
        rest = &rest[at + f.len()..];
    }
    assert!(rest.is_empty(), "{text}");
    // The two groups below the senses; the importer decides their order (SPEC "Row order"), so
    // each is checked on its own.
    assert!(
        text.contains("  [Wiktionary]:\n    Synonyms: joyful\n    Antonyms: dejected\n"),
        "{text}"
    );
    // The first synset's `glad` and `unhappy` are already listed under senses 3 and 1, so only
    // its `similar` rows remain (the Synonyms tier); they take `felicitous` and `well-chosen`,
    // which leaves the other two synsets empty (SPEC "Deduplication").
    assert!(
        text.contains(
            "  [WordNet] enjoying or showing or marked by joy or pleasure:\n    \
             Synonyms: felicitous, well-chosen\n"
        ),
        "{text}"
    );
    // Translations not matched to a sense get their own section.
    let r = d.lookup("house", Direction::EnEs).unwrap();
    let text = d.entry(r.hits[0].entry.id).unwrap().to_plain_text();
    assert!(text.contains("\nTranslations:\n  hogar"), "{text}");
}

#[test]
fn entry_not_found_is_typed() {
    assert!(matches!(
        dict().entry(dict_core::EntryId(999_999)),
        Err(Error::EntryNotFound(dict_core::EntryId(999_999)))
    ));
}

// ---------------------------------------------------------------------------------------------
// Opening
// ---------------------------------------------------------------------------------------------

#[test]
fn meta_has_sources_and_stats() {
    let d = dict();
    assert_eq!(d.meta().schema_version, dict_core::SCHEMA_VERSION);
    let ids: Vec<String> = d.meta().sources().into_iter().map(|s| s.id).collect();
    // The fixture import runs without the optional Moby file: recorded as missing.
    assert_eq!(ids, ["kaikki-raw", "moby", "oewn"]);
    let moby = d
        .meta()
        .sources()
        .into_iter()
        .find(|s| s.id == "moby")
        .unwrap();
    assert_eq!(moby.get("status"), Some("missing"));
    assert!(d.meta().stat("entries").unwrap() > 0);
}

#[test]
fn incompatible_schema_version_is_refused() {
    let t = TempDir::new("schema");
    let p = t.0.join("dict.db");
    std::fs::copy(db_path(), &p).unwrap();
    let conn = rusqlite::Connection::open(&p).unwrap();
    let other = dict_core::SCHEMA_VERSION + 1;
    conn.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [other.to_string()],
    )
    .unwrap();
    drop(conn);
    match Dict::open(&p) {
        Err(Error::IncompatibleSchema {
            found, expected, ..
        }) => {
            assert_eq!(found, other);
            assert_eq!(expected, dict_core::SCHEMA_VERSION);
        }
        other => panic!("{other:?}"),
    }
    // No meta row at all.
    let conn = rusqlite::Connection::open(&p).unwrap();
    conn.execute("DELETE FROM meta WHERE key = 'schema_version'", [])
        .unwrap();
    drop(conn);
    assert!(matches!(Dict::open(&p), Err(Error::NotADictionary { .. })));
    // Not SQLite.
    std::fs::write(&p, b"hello, this is not a database at all, not even close").unwrap();
    assert!(matches!(Dict::open(&p), Err(Error::NotADictionary { .. })));
}

#[test]
fn missing_db_is_typed() {
    let t = TempDir::new("missing");
    let p = t.0.join("nope.db");
    assert!(matches!(Dict::open(&p), Err(Error::DbNotFound { path }) if path == p));
}

#[test]
fn open_creates_no_side_files() {
    let t = TempDir::new("ro");
    let p = t.0.join("dict.db");
    std::fs::copy(db_path(), &p).unwrap();
    let d = Dict::open(&p).unwrap();
    d.lookup("fui", Direction::EsEn).unwrap();
    let mut names: Vec<String> = std::fs::read_dir(&t.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["dict.db"]);
}

// ---------------------------------------------------------------------------------------------
// With a Moby Thesaurus file
// ---------------------------------------------------------------------------------------------
//
// The importer decides the order of rows (SPEC "Row order"), so these tests assert grouping and
// membership, not positions within a tier. Exact order is covered by hand-built DBs in
// `dict-core`.

fn moby_dict() -> Dict {
    Dict::open(moby_db_path()).unwrap()
}

fn entry_of(d: &Dict, word: &str, pos: &str) -> dict_core::Entry {
    let r = d.lookup(word, Direction::Synonyms).unwrap();
    let h = r
        .hits
        .iter()
        .find(|h| h.entry.word == word && h.entry.pos == pos)
        .unwrap_or_else(|| panic!("{word} ({pos}) not found"));
    d.entry(h.entry.id).unwrap()
}

/// `(term, source)` of a tier, sorted.
fn tier_set(g: &RelationGroup, kind: RelationKind) -> Vec<(&str, &str)> {
    let mut v: Vec<(&str, &str)> = g
        .tier(kind)
        .map(|t| {
            t.terms
                .iter()
                .map(|r| (r.term.as_str(), r.source.as_str()))
                .collect()
        })
        .unwrap_or_default();
    v.sort_unstable();
    v
}

const HAPPY_DEF: &str = "enjoying or showing or marked by joy or pleasure";
const DOG_DEF: &str = "a domesticated carnivorous mammal kept as a pet or for work";

#[test]
fn moby_meta_is_recorded() {
    let d = moby_dict();
    let moby = d
        .meta()
        .sources()
        .into_iter()
        .find(|s| s.id == "moby")
        .unwrap();
    assert_ne!(moby.get("status"), Some("missing"));
}

#[test]
fn moby_attached_terms_join_their_wordnet_group() {
    let e = entry_of(&moby_dict(), "happy", "adj");
    let wn = e
        .relation_groups
        .iter()
        .find(|g| g.anchor == GroupAnchor::WordNet && g.label.as_deref() == Some(HAPPY_DEF))
        .expect("the first synset's group");
    // WordNet `similar` terms and attached Moby terms share the Synonyms tier; the WordNet
    // terms make it "Synonyms", not "Close in meaning".
    assert_eq!(
        tier_set(wn, RelationKind::Synonym),
        [
            ("felicitous", "oewn"),
            ("gleeful", "moby"),
            ("jolly", "moby"),
            ("well-chosen", "oewn")
        ]
    );
    let heading = wn.tier_heading(wn.tier(RelationKind::Synonym).unwrap());
    assert_eq!(heading, "Synonyms");
    assert_eq!(wn.title(), format!("[WordNet] {HAPPY_DEF}"));
    // Terms attached to a synset are in no other group.
    for g in &e.relation_groups {
        if g.anchor != GroupAnchor::WordNet {
            let moby: Vec<&str> = g
                .tiers
                .iter()
                .flat_map(|t| &t.terms)
                .filter(|r| r.source == dict_core::RelationSource::Moby)
                .map(|r| r.term.as_str())
                .collect();
            assert!(
                g.anchor == GroupAnchor::MobyUnattached || moby.is_empty(),
                "{:?}: {moby:?}",
                g.title()
            );
        }
    }
}

#[test]
fn moby_unattached_terms_form_the_last_group() {
    let e = entry_of(&moby_dict(), "happy", "adj");
    let last = e.relation_groups.last().unwrap();
    assert_eq!(last.anchor, GroupAnchor::MobyUnattached);
    assert_eq!(last.title(), dict_core::MOBY_UNATTACHED_TITLE);
    assert_eq!(last.label, None);
    assert_eq!(
        tier_set(last, RelationKind::Synonym),
        [("blissful", "moby"), ("cheery", "moby"), ("sunny", "moby")]
    );
    // Its tier keeps "Synonyms" under the group's own title.
    assert_eq!(last.tier_heading(&last.tiers[0]), "Synonyms");
    // Exactly one unattached group, and it is the only one.
    let n = e
        .relation_groups
        .iter()
        .filter(|g| g.anchor == GroupAnchor::MobyUnattached)
        .count();
    assert_eq!(n, 1);
    let text = e.to_plain_text();
    assert!(
        text.contains("  More from Moby Thesaurus (all senses):\n    Synonyms: "),
        "{text}"
    );
    assert!(
        text.contains(
            "[WordNet] enjoying or showing or marked by joy or pleasure:\n    Synonyms: "
        ),
        "{text}"
    );
}

#[test]
fn moby_is_not_in_the_basic_view() {
    let e = entry_of(&moby_dict(), "happy", "adj");
    let basic = e.relation_groups_in(RelationView::Basic);
    assert!(
        basic
            .iter()
            .all(|g| g.anchor != GroupAnchor::MobyUnattached)
    );
    assert!(
        basic
            .iter()
            .flat_map(|g| &g.tiers)
            .flat_map(|t| &t.terms)
            .all(|r| r.source != dict_core::RelationSource::Moby)
    );
    // The same Basic groups as in the DB without Moby (Moby changes nothing in these views;
    // the group order may differ, since it depends on how rich a group is).
    let mut plain = entry_of(&dict(), "happy", "adj").relation_groups_in(RelationView::Basic);
    let mut basic = basic;
    plain.sort_by_key(RelationGroup::title);
    basic.sort_by_key(RelationGroup::title);
    assert_eq!(basic, plain);
}

#[test]
fn moby_dog_has_more_tiers_and_unattached_terms() {
    let e = entry_of(&moby_dict(), "dog", "noun");
    let wn = e
        .relation_groups
        .iter()
        .find(|g| g.label.as_deref() == Some(DOG_DEF))
        .expect("the dog synset's group");
    assert_eq!(wn.anchor, GroupAnchor::WordNet);
    // Wiktionary and WordNet synonyms plus the attached `mutt`: a mixed tier, "Synonyms".
    let syn = tier_set(wn, RelationKind::Synonym);
    assert!(syn.contains(&("mutt", "moby")), "{syn:?}");
    assert!(syn.contains(&("domestic dog", "oewn")), "{syn:?}");
    // `hound` is a Wiktionary synonym of sense 2: it stays there, not duplicated.
    assert!(!syn.iter().any(|(t, _)| *t == "hound"), "{syn:?}");
    assert_eq!(
        wn.tier_heading(wn.tier(RelationKind::Synonym).unwrap()),
        "Synonyms"
    );
    // The hypernym is a "More general" tier.
    let general = tier_set(wn, RelationKind::Broader);
    assert_eq!(general, [("canid", "oewn"), ("canine", "oewn")]);
    assert_eq!(
        wn.tier_heading(wn.tier(RelationKind::Broader).unwrap()),
        "More general"
    );
    // Unattached: `cur`, and a term that is no word of the dictionary.
    let last = e.relation_groups.last().unwrap();
    assert_eq!(last.anchor, GroupAnchor::MobyUnattached);
    assert_eq!(
        tier_set(last, RelationKind::Synonym),
        [("cur", "moby"), ("zzzunknown", "moby")]
    );
}

#[test]
fn cli_json_shows_the_anchors_headings_and_no_offensive_flags() {
    let db = moby_db_path().to_str().unwrap();
    let out = cli(&["--json", "--db", db, "query", "--dir", "syn", "happy"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let groups = v["entry"]["relation_groups"].as_array().unwrap();
    let anchors: Vec<&str> = groups
        .iter()
        .map(|g| g["anchor"].as_str().unwrap())
        .collect();
    for a in ["sense", "wikt", "wordnet", "moby"] {
        assert!(anchors.contains(&a), "{anchors:?}");
    }
    assert_eq!(anchors.last(), Some(&"moby"));
    let moby = groups.last().unwrap();
    assert_eq!(moby["title"], "More from Moby Thesaurus (all senses)");
    assert_eq!(moby["label"], serde_json::Value::Null);
    assert_eq!(moby["tiers"][0]["tier"], "syn");
    assert_eq!(moby["tiers"][0]["heading"], "Synonyms");
    let t = &moby["tiers"][0]["terms"][0];
    assert_eq!(t["source"], "moby");
    assert_eq!(t["kind"], "syn");
    let wn = groups
        .iter()
        .find(|g| g["anchor"] == "wordnet")
        .expect("a WordNet group");
    assert_eq!(wn["title"], format!("[WordNet] {HAPPY_DEF}"));
    assert_eq!(wn["tiers"][0]["heading"], "Synonyms");
    // Every heading is one of the known tier names; terms carry `offensive` only when set.
    let known = [
        "Synonyms",
        "Close in meaning",
        "More specific",
        "Same kind",
        "More general",
        "Related",
        "Antonyms",
    ];
    for g in groups {
        for t in g["tiers"].as_array().unwrap() {
            assert!(known.contains(&t["heading"].as_str().unwrap()), "{t}");
            for term in t["terms"].as_array().unwrap() {
                assert!(term.get("offensive").is_none(), "{term}");
            }
        }
    }
    // Dog: a "More general" tier in the JSON too.
    let out = cli(&["--json", "--db", db, "query", "--dir", "syn", "dog"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let headings: Vec<&str> = v["entry"]["relation_groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["tiers"].as_array().unwrap())
        .map(|t| t["heading"].as_str().unwrap())
        .collect();
    assert!(headings.contains(&"More general"), "{headings:?}");
}

#[test]
fn cli_text_lists_the_moby_group() {
    let db = moby_db_path().to_str().unwrap();
    let out = cli(&["--db", db, "query", "--dir", "syn", "happy"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("\n  More from Moby Thesaurus (all senses):\n    Synonyms: "),
        "{text}"
    );
    for w in ["jolly", "gleeful", "cheery", "blissful", "sunny"] {
        assert!(text.contains(w), "{w} missing in:\n{text}");
    }
    assert!(!text.contains("(offensive)"));
}

// ---------------------------------------------------------------------------------------------
// The binary
// ---------------------------------------------------------------------------------------------

fn cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_dict-cli"))
        .args(args)
        .env_remove("OPENDICT_DB")
        .output()
        .unwrap()
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn cli_query_prints_hits_and_entry() {
    let db = db_path().to_str().unwrap();
    let out = cli(&["query", "--dir", "es-en", "fui", "--db", db]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let s = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines[0], "query \"fui\" (es-en): 2 hit(s)");
    assert!(
        lines[1].starts_with("   1. [form    ] ir (verb)  [id "),
        "{s}"
    );
    assert!(
        lines[1].ends_with("  fui: 1st pers. sing. preterite indicative of ir"),
        "{s}"
    );
    assert!(
        lines[2].starts_with("   2. [form    ] ser (verb)  [id "),
        "{s}"
    );
    assert_eq!(lines[3..5], ["", "ir (verb)  /iɾ/"]);
    let out = cli(&["query", "--dir", "en-es", "dog", "--db", db]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(
        s.contains("reverse (Spanish glosses): 1 hit(s)\n   1. perro (noun)"),
        "{s}"
    );
}

#[test]
fn cli_json_and_other_commands() {
    let db = db_path().to_str().unwrap();
    let out = cli(&["--json", "--db", db, "query", "cancion"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["hits"][0]["tier"], "folded");
    assert_eq!(v["entry"]["entry"]["word"], "canción");
    // Synonyms: meaning groups of tiers, in text and JSON.
    let out = cli(&["--db", db, "query", "--dir", "syn", "happy"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("\n   Synonyms: cheerful, content, blithe, merry"),
        "{text}"
    );
    assert!(text.contains("\nSynonyms and related words:\n"), "{text}");
    let out = cli(&["--json", "--db", db, "query", "--dir", "syn", "happy"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let g = &v["entry"]["relation_groups"][0];
    assert_eq!(g["anchor"], "sense");
    assert_eq!(g["sense"], 1);
    assert_eq!(g["tiers"][0]["heading"], "Synonyms");
    assert_eq!(g["tiers"][0]["terms"][0]["term"], "cheerful");
    assert_eq!(g["tiers"][0]["terms"][0]["source"], "wikt");
    let out = cli(&["--db", db, "complete", "--dir", "en-es", "hap"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "happy\nhappiness\n");
    let out = cli(&["--db", db, "fulltext", "snack"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("once (noun, etym. 2)")
    );
    // A handled error (exit 1), not a panic (exit 101).
    let out = cli(&["--db", db, "entry", "999999"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.starts_with("dict-cli: "), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn cli_missing_db_lists_tried_paths() {
    let t = TempDir::new("cli-missing");
    let p = t.0.join("nope.db");
    let out = cli(&["query", "x", "--db", p.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("no dictionary database found"), "{err}");
    assert!(
        err.contains(&format!("{} (--db flag)", p.display())),
        "{err}"
    );
}
