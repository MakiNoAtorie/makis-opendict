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

use dict_core::{Dict, Direction, Error, LookupResult, RelationSource, Tier};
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

/// `(source, label, synonyms, antonyms)` of a relation group.
type Group<'a> = (RelationSource, Option<&'a str>, Vec<&'a str>, Vec<&'a str>);

#[test]
fn synonyms_happy() {
    let d = dict();
    let r = d.lookup("happy", Direction::Synonyms).unwrap();
    assert_eq!(hits(&r), ["exact happy (adj)"]);
    let e = d.entry(r.hits[0].entry.id).unwrap();
    let s1: Vec<(&str, &str)> = e.senses[0]
        .synonyms
        .iter()
        .map(|r| (r.term.as_str(), r.source.as_str()))
        .collect();
    assert_eq!(
        s1,
        [
            ("cheerful", "wikt"),
            ("content", "wikt"),
            ("blithe", "wikt"),
            ("merry", "wikt")
        ]
    );
    let groups: Vec<Group<'_>> = e
        .relation_groups
        .iter()
        .map(|g| {
            (
                g.source,
                g.label.as_deref(),
                g.synonyms.iter().map(String::as_str).collect(),
                g.antonyms.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [
            (
                RelationSource::Wiktionary,
                None,
                vec!["joyful"],
                vec!["dejected"]
            ),
            (
                RelationSource::Oewn,
                Some("enjoying or showing or marked by joy or pleasure"),
                vec!["glad"],
                vec!["unhappy"]
            ),
            (
                RelationSource::Oewn,
                Some("marked by good fortune"),
                vec!["felicitous"],
                vec![]
            ),
            (
                RelationSource::Oewn,
                Some("well expressed and to the point"),
                vec!["well-chosen"],
                vec![]
            ),
        ]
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
    assert_eq!(
        e.to_plain_text(),
        "happy (adj)  /ˈhæpi/\n\
         1. Feeling or showing pleasure and contentment.\n   \
         · She gave a happy laugh.\n   \
         es: feliz, alegre, contento\n   \
         syn: cheerful [wikt], content [wikt], blithe [wikt], merry [wikt]\n   \
         ant: unhappy [wikt], glum [wikt]\n\
         2. Having good fortune; lucky or favoured by chance.\n   \
         es: afortunado\n   \
         syn: fortunate [wikt], lucky [wikt]\n   \
         ant: unlucky [wikt]\n\
         3. Pleased and willing to help or to agree.\n   \
         es: dispuesto\n   \
         syn: glad [wikt], keen [wikt]\n\
         4. Well chosen and fitting.\n\
         Synonyms and antonyms:\n  \
         [Wiktionary]\n    \
         syn: joyful\n    \
         ant: dejected\n  \
         [WordNet] enjoying or showing or marked by joy or pleasure:\n    \
         syn: glad\n    \
         ant: unhappy\n  \
         [WordNet] marked by good fortune:\n    \
         syn: felicitous\n  \
         [WordNet] well expressed and to the point:\n    \
         syn: well-chosen\n\
         Forms:\n  \
         comparative: happier\n  \
         superlative: happiest\n"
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
    assert_eq!(ids, ["kaikki-raw", "oewn"]);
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
