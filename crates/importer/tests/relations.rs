//! End-to-end imports of the richer relations (SPEC "Synonyms view"): the new OEWN and
//! Wiktionary kinds, the Moby Thesaurus and its sense attachment, row order and deduplication.
//! Fixtures: `fixtures::kaikki::relations_corpus`, `fixtures::wordnet::relations_lexicon`,
//! `fixtures::moby::moby_corpus`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use fixtures::kaikki::{relations_corpus, to_line, write_jsonl_gz};
use fixtures::moby::{moby_corpus, write_moby};
use fixtures::wordnet::{relations_lexicon, write_xml_gz};
use importer::{Error, ImportOptions, ImportStats, import};
use rusqlite::{Connection, OpenFlags};

fn file(id: &str) -> String {
    importer::sources::source(id).file
}

/// A scratch directory under the target dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "importer-rel-{}-{tag}-{}",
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

/// Writes the three inputs (Moby only if `moby` is given).
fn write_inputs(dir: &Path, moby: Option<&str>) {
    let lines: Vec<String> = relations_corpus().iter().map(to_line).collect();
    write_jsonl_gz(lines, &dir.join(file(importer::sources::KAIKKI_ID))).unwrap();
    write_xml_gz(
        &relations_lexicon(),
        &dir.join(file(importer::sources::OEWN_ID)),
    )
    .unwrap();
    if let Some(m) = moby {
        write_moby(m, &dir.join(file(importer::sources::MOBY_ID))).unwrap();
    }
}

fn opts(dir: &Path) -> ImportOptions {
    ImportOptions {
        data_dir: dir.to_owned(),
        out: dir.join("dict.db"),
        built_at: Some(1_700_000_000),
    }
}

fn run(dir: &Path) -> Result<ImportStats, Error> {
    import(&opts(dir), &mut |_| {}, &AtomicBool::new(false))
}

/// The corpus imported once, shared by the read-only tests.
fn corpus() -> &'static (PathBuf, ImportStats) {
    static DB: OnceLock<(PathBuf, ImportStats)> = OnceLock::new();
    DB.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("importer-rel-corpus");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_inputs(&dir, Some(&moby_corpus()));
        let stats = run(&dir).unwrap();
        (dir.join("dict.db"), stats)
    })
}

fn db() -> Connection {
    Connection::open_with_flags(&corpus().0, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn strings(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Vec<String> {
    let mut st = c.prepare(sql).unwrap();
    st.query_map(p, |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// `kind term@ord|label|source` of the relations of an English entry, in row order.
fn relations(c: &Connection, word: &str, pos: &str) -> Vec<String> {
    strings(
        c,
        "SELECT r.kind || ' ' || r.term || '@' || coalesce(s.ord + 1, '-') || '|'
                || coalesce(l.label, '') || '|' || r.source
         FROM relations r JOIN entries e ON e.id = r.entry_id
         LEFT JOIN senses s ON s.id = r.sense_id
         LEFT JOIN rel_labels l ON l.id = r.label_id
         WHERE e.lang = 'en' AND e.word = ?1 AND e.pos = ?2 ORDER BY r.entry_id, r.ord",
        [word, pos],
    )
}

/// `kind:term` of the rows of one meaning group (by label; `None`: label NULL and no sense) of
/// one source, in row order.
fn group(c: &Connection, word: &str, pos: &str, label: Option<&str>, source: &str) -> Vec<String> {
    strings(
        c,
        "SELECT r.kind || ':' || r.term FROM relations r JOIN entries e ON e.id = r.entry_id
         LEFT JOIN rel_labels l ON l.id = r.label_id
         WHERE e.lang = 'en' AND e.word = ?1 AND e.pos = ?2 AND r.source = ?4
           AND r.sense_id IS NULL AND l.label IS ?3
         ORDER BY r.entry_id, r.ord",
        rusqlite::params![word, pos, label, source],
    )
}

fn meta(c: &Connection, key: &str) -> Option<String> {
    c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .ok()
}

const WALK_V1: &str = "use one's feet to advance; advance by steps";
const WALK_N1: &str = "the act of traveling by foot";
const SAD_1: &str = "experiencing or showing sorrow";

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn oewn_kinds_per_synset() {
    let c = db();
    // walk (noun): syn, narrower (hyponyms), moby, sibling (the other hyponyms of the
    // hypernym `locomotion`), broader (the hypernym). The narrower terms endorsed by Moby (in
    // walk's list) come first, by overlap with walk's list: stroll 5/sqrt(12·7), saunter and
    // tramp 3/sqrt(12·3) (base order), hike 3/sqrt(12·4); `hiking` is not endorsed.
    assert_eq!(
        group(&c, "walk", "noun", Some(WALK_N1), "oewn"),
        v(&[
            "syn:walking",
            "narrower:stroll",
            "narrower:saunter",
            "narrower:tramp",
            "narrower:hike",
            "narrower:hiking",
            "sibling:run",
            "sibling:running",
            "broader:locomotion",
            "broader:travel",
        ])
    );
    // Siblings are for nouns only: `walk` (verb) shares its hypernym with nobody listed, but
    // `stroll` (verb) has siblings amble, trudge, ... only if it were a noun.
    let stroll_v = relations(&c, "stroll", "verb");
    assert!(
        !stroll_v.iter().any(|r| r.starts_with("sibling ")),
        "{stroll_v:?}"
    );
    assert!(
        stroll_v
            .iter()
            .any(|r| r == "broader walk@-|walk leisurely|oewn"),
        "{stroll_v:?}"
    );
    // instance_hyponym / instance_hypernym are not hyponyms or hypernyms.
    let jewelry = relations(&c, "jewelry", "noun");
    assert!(
        !jewelry.iter().any(|r| r.contains("Hope Diamond")),
        "{jewelry:?}"
    );
    assert!(relations(&c, "Hope Diamond", "noun").is_empty());
    // `brooch` lists `jewelry` as hypernym, `jewelry` does not list `brooch` as hyponym: the
    // link counts both ways.
    assert!(
        jewelry.iter().any(|r| r.starts_with("narrower brooch@")),
        "{jewelry:?}"
    );
    let necklace = group(
        &c,
        "necklace",
        "noun",
        Some("jewelry worn around the neck"),
        "oewn",
    );
    assert!(
        necklace.contains(&"sibling:brooch".to_owned()),
        "{necklace:?}"
    );
}

#[test]
fn sibling_cap() {
    let c = db();
    // 25 hyponyms: siblings; 26: none.
    let sort01 = relations(&c, "sort01", "noun");
    assert_eq!(
        sort01.iter().filter(|r| r.starts_with("sibling ")).count(),
        24
    );
    assert_eq!(
        sort01.first().map(String::as_str),
        Some("sibling sort02@-|sort number 1|oewn")
    );
    assert_eq!(
        sort01.last().map(String::as_str),
        Some("broader sortparent@-|sort number 1|oewn")
    );
    assert_eq!(
        relations(&c, "kind01", "noun"),
        ["broader kindparent@-|kind number 1|oewn"]
    );
    assert!(corpus().1.counters["oewn.siblings.over_cap"] >= 26);
}

#[test]
fn oewn_similar_and_also() {
    let c = db();
    // Synset `similar` and `also` targets and the sense-level `also`, the terms in sad's Moby
    // list first (by overlap: doleful, melancholy, sorrowful; then blue), then melancholic; the
    // antonym last.
    assert_eq!(
        group(&c, "sad", "adj", Some(SAD_1), "oewn"),
        v(&[
            "similar:doleful",
            "similar:melancholy",
            "similar:sorrowful",
            "similar:blue",
            "similar:melancholic",
            "ant:glad",
        ])
    );
}

#[test]
fn wiktionary_kinds_namespaces_and_labels() {
    let c = db();
    let r = relations(&c, "necklace", "noun");
    let wikt: Vec<&String> = r.iter().filter(|x| x.ends_with("|wikt")).collect();
    assert_eq!(
        wikt,
        [
            // Sense 1: sense-level items, then the entry-level hypernym whose label the matcher
            // put on sense 1, in kind order.
            "sibling pendant@1||wikt",
            "broader jewelry@1|jewelry worn around the neck|wikt",
            "related neckline@1||wikt",
            // An unmatched label: its own group.
            "sibling torc@-|zzz unrelated label|wikt",
            // No label, after every meaning group: `choker` and `bracelet` are also in the
            // OEWN synset group, which wins over this unlabelled group (SPEC "Deduplication").
            "related neck@-||wikt",
        ]
    );
    // Namespace links, `derived` and the headword itself are not imported.
    for t in [
        "Thesaurus:necklace",
        "Category:Jewelry",
        ":ring",
        "Appendix:Jewelry",
        "necklacing",
        "Necklace",
    ] {
        assert!(
            !r.iter().any(|x| x.contains(&format!(" {t}@"))),
            "{t} in {r:?}"
        );
    }
    // `jewelry`, already in a Wiktionary sense group, is not repeated (nor its variant
    // `jewellery`); `choker` and `bracelet`
    // are taken from the unlabelled Wiktionary group.
    assert_eq!(
        group(
            &c,
            "necklace",
            "noun",
            Some("jewelry worn around the neck"),
            "oewn"
        ),
        v(&[
            "narrower:choker",
            "narrower:collar",
            "narrower:dog collar",
            "sibling:bracelet",
            "sibling:bangle",
            "sibling:ring",
            "sibling:band",
            "sibling:brooch",
            "sibling:breastpin",
            // `broader:jewellery` is a spelling variant of the Wiktionary `jewelry` above.
        ])
    );
    let s = &corpus().1.counters;
    assert_eq!(s["en.relations.skipped.not_a_term"], 4);
    assert_eq!(s["en.relations.skipped.self"], 1);
}

#[test]
fn moby_attaches_terms_to_senses() {
    let c = db();
    // walk (verb) sense 1, in kind order: narrower (oewn), the attached Moby terms not already
    // listed (traipse scored 4; perambulate 2, tied with the noun sense: the first candidate
    // wins), broader.
    assert_eq!(
        relations(&c, "walk", "verb"),
        [
            // Endorsed by Moby (in walk's list), by overlap; then mosey and slog.
            format!("narrower stroll@-|{WALK_V1}|oewn"),
            format!("narrower amble@-|{WALK_V1}|oewn"),
            format!("narrower saunter@-|{WALK_V1}|oewn"),
            format!("narrower trudge@-|{WALK_V1}|oewn"),
            format!("narrower mosey@-|{WALK_V1}|oewn"),
            format!("narrower slog@-|{WALK_V1}|oewn"),
            format!("syn traipse@-|{WALK_V1}|moby"),
            format!("syn perambulate@-|{WALK_V1}|moby"),
            format!("broader travel@-|{WALK_V1}|oewn"),
            format!("broader go@-|{WALK_V1}|oewn"),
            format!("broader move@-|{WALK_V1}|oewn"),
            format!("broader locomote@-|{WALK_V1}|oewn"),
            // Sense 2: `escort` scored 3 (it is in the hypernym); as a Moby synonym it comes
            // before (and replaces) the broader `escort`.
            "syn escort@-|accompany or escort|moby".to_owned(),
            "broader accompany@-|accompany or escort|oewn".to_owned(),
            // Below the threshold (score 1 and 0): unattached, in Moby order, on the entry
            // with the most senses (the verb, 2 senses, over the noun, 1).
            "syn ramble@-||moby".to_owned(),
            "syn ambulate@-||moby".to_owned(),
        ]
    );
    // walk (noun): `march` (2) attached; hike and tramp (4) already narrower.
    assert_eq!(
        group(&c, "walk", "noun", Some(WALK_N1), "moby"),
        ["syn:march"]
    );
    assert!(group(&c, "walk", "noun", None, "moby").is_empty());
    // sad: attached by score (highest first), then Moby order; the ones already listed as
    // `similar` are dropped.
    assert_eq!(
        group(&c, "sad", "adj", Some(SAD_1), "moby"),
        ["syn:mournful", "syn:unhappy"]
    );
    assert_eq!(
        group(&c, "sad", "adj", None, "moby"),
        ["syn:lamentable", "syn:pathetic"]
    );
    // No OEWN: everything unattached.
    assert_eq!(
        relations(&c, "traipse", "verb"),
        [
            "syn trudge@-||moby",
            "syn wander@-||moby",
            "syn gad@-||moby"
        ]
    );
}

#[test]
fn moby_stats_and_skipped_headwords() {
    let c = db();
    let s = &corpus().1.counters;
    assert_eq!(s["moby.headwords"], 14);
    // zyzzyva has no English entry.
    assert_eq!(s["moby.headwords.skipped_no_entry"], 1);
    assert_eq!(s["moby.terms.skipped"], 2);
    assert_eq!(
        s["moby.terms.attached"]
            + s["moby.terms.unattached"]
            + s["moby.terms.skipped"]
            + s["moby.terms.skipped_not_a_term"],
        s["moby.pairs"]
    );
    assert!(
        strings(
            &c,
            "SELECT term FROM relations WHERE term IN ('weevil', 'beetle')",
            []
        )
        .is_empty()
    );
    for (k, n) in [
        ("stats.moby.headwords", s["moby.headwords"]),
        ("stats.moby.terms.attached", s["moby.terms.attached"]),
        ("stats.moby.terms.unattached", s["moby.terms.unattached"]),
        ("stats.moby.headwords.skipped_no_entry", 1),
    ] {
        assert_eq!(meta(&c, k), Some(n.to_string()), "{k}");
    }
    // Rows per source and kind, every pair present.
    for source in ["oewn", "wikt", "moby"] {
        let mut total = 0i64;
        for kind in dict_core::RelationKind::ALL {
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM relations WHERE source = ?1 AND kind = ?2",
                    [source, kind.as_str()],
                    |r| r.get(0),
                )
                .unwrap();
            let key = format!("stats.relations.{source}.{}", kind.as_str());
            assert_eq!(meta(&c, &key), Some(n.to_string()), "{key}");
            total += n;
        }
        assert_eq!(
            meta(&c, &format!("stats.relations.{source}")),
            Some(total.to_string())
        );
    }
    assert_eq!(meta(&c, "stats.relations.moby.ant").as_deref(), Some("0"));
    assert_eq!(
        meta(&c, "source.moby.license").as_deref(),
        Some("Public domain")
    );
    assert_eq!(meta(&c, "source.moby.status"), None);
}

#[test]
fn keep_rule() {
    let c = db();
    let s = &corpus().1.counters;
    // traipse: only a Moby headword; zzword: nothing.
    assert_eq!(s["en.kept.moby"], 1);
    let words = strings(
        &c,
        "SELECT word || ' ' || pos FROM entries WHERE lang = 'en' AND word IN ('traipse', 'zzword')",
        [],
    );
    assert_eq!(words, ["traipse verb"]);
    // kindparent: kept for its Wiktionary hyponym.
    assert!(s["en.kept.relations"] >= 2);
}

#[test]
fn headword_never_listed_and_terms_listed_once() {
    let c = db();
    let own = strings(
        &c,
        "SELECT e.word || ':' || r.term FROM relations r JOIN entries e ON e.id = r.entry_id
         WHERE lower(r.term) = lower(e.word)",
        [],
    );
    assert!(own.is_empty(), "{own:?}");
    let dups = strings(
        &c,
        "SELECT e.word || ':' || lower(r.term) FROM relations r JOIN entries e ON e.id = r.entry_id
         GROUP BY r.entry_id, r.kind = 'ant', lower(r.term) HAVING count(*) > 1",
        [],
    );
    assert!(dups.is_empty(), "{dups:?}");
    // `Saunter` and `walk` in walk's own Moby list never come through.
    assert!(
        !relations(&c, "walk", "verb")
            .iter()
            .any(|r| r.contains("Saunter"))
    );
}

#[test]
fn sample_prints_every_kind() {
    let walk = importer::sample::sample_lang(&corpus().0, "walk", "en").unwrap();
    for want in [
        format!("  narrower (oewn):\n    {WALK_V1}: stroll, amble, saunter, trudge, mosey, slog\n"),
        format!(
            "  synonyms (moby):\n    {WALK_V1}: traipse, perambulate\n    accompany or escort: escort\n    (all senses): ramble, ambulate\n"
        ),
        format!("  broader (oewn):\n    {WALK_V1}: travel, go, move, locomote\n"),
        format!("  siblings (oewn):\n    {WALK_N1}: run, running\n"),
    ] {
        assert!(walk.contains(&want), "{want}\nnot in\n{walk}");
    }
    let necklace = importer::sample::sample_lang(&corpus().0, "necklace", "en").unwrap();
    assert!(necklace.contains("sibling (wikt): pendant"), "{necklace}");
    assert!(
        necklace.contains("broader (wikt): jewelry ‹jewelry worn around the neck›"),
        "{necklace}"
    );
}

#[test]
fn missing_moby_is_recorded() {
    let dir = TempDir::new("no-moby");
    write_inputs(&dir.0, None);
    let stats = run(&dir.0).unwrap();
    let c = Connection::open(dir.0.join("dict.db")).unwrap();
    assert_eq!(meta(&c, "source.moby.status").as_deref(), Some("missing"));
    assert_eq!(meta(&c, "source.moby.license"), None);
    assert_eq!(meta(&c, "stats.relations.moby").as_deref(), Some("0"));
    assert!(!stats.counters.contains_key("moby.headwords"));
    // traipse is not kept without Moby; the OEWN rows are the same, in base order (no Moby
    // ranking).
    assert!(strings(&c, "SELECT word FROM entries WHERE word = 'traipse'", []).is_empty());
    let mut with = group(&db(), "walk", "noun", Some(WALK_N1), "oewn");
    let without = group(&c, "walk", "noun", Some(WALK_N1), "oewn");
    assert_eq!(
        without[1..6],
        v(&[
            "narrower:stroll",
            "narrower:saunter",
            "narrower:hike",
            "narrower:hiking",
            "narrower:tramp"
        ])
    );
    with.sort();
    let mut without = without;
    without.sort();
    assert_eq!(with, without);
}

#[test]
fn truncated_moby_is_an_error_and_keeps_old_db() {
    let dir = TempDir::new("trunc");
    let mut text = moby_corpus();
    text.truncate(text.len() - 5);
    write_inputs(&dir.0, Some(&text));
    let out = dir.0.join("dict.db");
    std::fs::write(&out, b"old").unwrap();
    let r = run(&dir.0);
    assert!(matches!(r, Err(Error::Moby { .. })), "{r:?}");
    assert_eq!(std::fs::read(&out).unwrap(), b"old");
    assert!(!importer::tmp_path(&out).exists());
}

#[test]
fn lf_line_ends_give_the_same_db() {
    let a = TempDir::new("crlf");
    let b = TempDir::new("lf");
    write_inputs(&a.0, Some(&moby_corpus()));
    write_inputs(&b.0, Some(&moby_corpus().replace("\r\n", "\n")));
    run(&a.0).unwrap();
    run(&b.0).unwrap();
    let da = std::fs::read(a.0.join("dict.db")).unwrap();
    let db = std::fs::read(b.0.join("dict.db")).unwrap();
    assert!(da == db, "CRLF and LF give different DBs");
}

#[test]
fn two_imports_are_byte_identical() {
    let a = TempDir::new("det-a");
    let b = TempDir::new("det-b");
    for d in [&a, &b] {
        write_inputs(&d.0, Some(&moby_corpus()));
    }
    let sa = run(&a.0).unwrap();
    let sb = run(&b.0).unwrap();
    assert_eq!(sa, sb);
    assert!(sa.counters["relations.moby"] > 0);
    let da = std::fs::read(a.0.join("dict.db")).unwrap();
    let db = std::fs::read(b.0.join("dict.db")).unwrap();
    assert!(da == db, "the two DBs differ");
}

#[test]
fn rel_labels_are_sorted_used_and_ord_is_dense() {
    let c = db();
    let labels = strings(&c, "SELECT label FROM rel_labels ORDER BY id", []);
    assert!(!labels.is_empty());
    let mut sorted = labels.clone();
    sorted.sort();
    assert_eq!(labels, sorted, "ids follow label order");
    let int = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(int("SELECT min(id) FROM rel_labels"), 1);
    assert_eq!(
        int("SELECT count(*) FROM rel_labels l
             WHERE NOT EXISTS (SELECT 1 FROM relations r WHERE r.label_id = l.id)"),
        0,
        "only labels the rows use are written"
    );
    assert_eq!(
        int(
            "SELECT count(*) FROM relations r WHERE r.label_id IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM rel_labels l WHERE l.id = r.label_id)"
        ),
        0
    );
    // `ord` runs 0..n within each entry.
    assert_eq!(
        int(
            "SELECT count(*) FROM (SELECT count(*) n, min(ord) lo, max(ord) hi
             FROM relations GROUP BY entry_id) WHERE lo != 0 OR hi != n - 1"
        ),
        0
    );
}
