//! End-to-end imports of the quality rules of the Synonyms view (SPEC "Synonyms view": "Not a
//! term", "Moby and parts of speech", "Moby tie details", "Deduplication", "Row order",
//! "Offensive terms"). Fixtures: `fixtures::kaikki::quality_corpus`,
//! `fixtures::wordnet::quality_lexicon`, `fixtures::moby::quality_moby`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use fixtures::kaikki::{quality_corpus, to_line, write_jsonl_gz};
use fixtures::moby::{quality_moby, write_moby};
use fixtures::wordnet::{quality_lexicon, write_xml_gz};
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
            "importer-quality-{}-{tag}-{}",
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

fn write_inputs(dir: &Path, moby: &str) {
    let lines: Vec<String> = quality_corpus().iter().map(to_line).collect();
    write_jsonl_gz(lines, &dir.join(file(importer::sources::KAIKKI_ID))).unwrap();
    write_xml_gz(
        &quality_lexicon(),
        &dir.join(file(importer::sources::OEWN_ID)),
    )
    .unwrap();
    write_moby(moby, &dir.join(file(importer::sources::MOBY_ID))).unwrap();
}

fn run(dir: &Path) -> Result<ImportStats, Error> {
    let opts = ImportOptions {
        data_dir: dir.to_owned(),
        out: dir.join("dict.db"),
        built_at: Some(1_700_000_000),
    };
    import(&opts, &mut |_| {}, &AtomicBool::new(false))
}

/// The corpus imported once, shared by the read-only tests.
fn corpus() -> &'static (PathBuf, ImportStats) {
    static DB: OnceLock<(PathBuf, ImportStats)> = OnceLock::new();
    DB.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("importer-quality-corpus");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_inputs(&dir, &quality_moby());
        let stats = run(&dir).unwrap();
        (dir.join("dict.db"), stats)
    })
}

fn db() -> Connection {
    Connection::open_with_flags(&corpus().0, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn counter(key: &str) -> u64 {
    corpus().1.counters.get(key).copied().unwrap_or(0)
}

/// `kind term@sense|label|source[!]` of the relations of an English entry in row order (`!`:
/// flagged offensive), optionally of one etymology.
fn relations_etym(c: &Connection, word: &str, pos: &str, etym: Option<i64>) -> Vec<String> {
    let mut st = c
        .prepare(
            "SELECT r.kind || ' ' || r.term || '@' || coalesce(s.ord + 1, '-') || '|'
                    || coalesce(l.label, '') || '|' || r.source
                    || CASE WHEN r.flags & 1 THEN '!' ELSE '' END
             FROM relations r JOIN entries e ON e.id = r.entry_id
             LEFT JOIN senses s ON s.id = r.sense_id
             LEFT JOIN rel_labels l ON l.id = r.label_id
             WHERE e.lang = 'en' AND e.word = ?1 AND e.pos = ?2
               AND (?3 IS NULL OR e.etym_no = ?3)
             ORDER BY r.entry_id, r.ord",
        )
        .unwrap();
    st.query_map(rusqlite::params![word, pos, etym], |r| {
        r.get::<_, String>(0)
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

fn relations(c: &Connection, word: &str, pos: &str) -> Vec<String> {
    relations_etym(c, word, pos, None)
}

const LAMP: &str = "an artificial source of visible illumination";
const FAST_A: &str = "acting or moving quickly";
const FAST_V: &str = "abstain from eating";

#[test]
fn lamp_groups_tiers_and_filters() {
    let c = db();
    assert_eq!(
        relations(&c, "lamp", "noun"),
        [
            // Rich meaning groups first, in base order: sense 2, then the synset.
            "syn sage@2||wikt".to_owned(),
            "syn oracle@2||wikt".to_owned(),
            "syn guide@2||wikt".to_owned(),
            // `lamp: archaic` (a synset member) is not a term.
            format!("narrower oil lamp@-|{LAMP}|oewn"),
            format!("narrower gas lamp@-|{LAMP}|oewn"),
            format!("narrower arc lamp@-|{LAMP}|oewn"),
            // Thin groups: sense 1 (sense-level synonyms, hypernyms, antonyms), then sense 3,
            // from the second line of the entry (merged), with its sense-level hyponym.
            "syn lantern@1||wikt".to_owned(),
            "broader light source@1||wikt".to_owned(),
            "ant darkness@1||wikt".to_owned(),
            "syn beacon@3||wikt".to_owned(),
            "narrower hurricane lamp@3||wikt".to_owned(),
            // The unlabelled Wiktionary group: compounds of the headword last; the hypernym of
            // the second line; `glow`, whose "antonym(s) of" label is no label.
            "narrower torch@-||wikt".to_owned(),
            "narrower lamplight@-||wikt".to_owned(),
            "narrower lampion@-||wikt".to_owned(),
            "broader device@-||wikt".to_owned(),
            "related glow@-||wikt".to_owned(),
            // Unattached Moby: lantern and beacon are already listed; `—` and `“light”` are
            // not terms.
            "syn glim@-||moby".to_owned(),
        ]
    );
    assert_eq!(counter("en.relations.antonym_label_dropped"), 1);
}

#[test]
fn not_a_term_counts_per_source_and_rule() {
    // Wiktionary: `4:20` (a real term, lost to the colon rule, as documented), `—`,
    // `“a lamp”`, `red · green`, a 61-character phrase.
    assert_eq!(counter("en.relations.skipped.not_a_term"), 5);
    assert_eq!(counter("en.relations.skipped.not_a_term.markup"), 1);
    assert_eq!(counter("en.relations.skipped.not_a_term.no_alnum"), 1);
    assert_eq!(counter("en.relations.skipped.not_a_term.quotes"), 2);
    assert_eq!(counter("en.relations.skipped.not_a_term.too_long"), 1);
    // OEWN: `lamp: archaic` as lamp's synonym and as the hypernym of oil/gas/arc lamp.
    assert_eq!(counter("oewn.relations.skipped.not_a_term"), 4);
    assert_eq!(counter("oewn.relations.skipped.not_a_term.markup"), 4);
    // Moby: `—` and `“light”`.
    assert_eq!(counter("moby.terms.skipped_not_a_term"), 2);
    assert_eq!(counter("moby.terms.skipped_not_a_term.no_alnum"), 1);
    assert_eq!(counter("moby.terms.skipped_not_a_term.quotes"), 1);
    let c = db();
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM relations WHERE term IN
               ('4:20', '—', '“a lamp”', 'red · green', 'lamp: archaic', '“light”')
               OR length(term) > 60",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
    // Every Moby pair is accounted for.
    assert_eq!(
        counter("moby.terms.attached")
            + counter("moby.terms.unattached")
            + counter("moby.terms.skipped")
            + counter("moby.terms.skipped_not_a_term"),
        counter("moby.pairs")
    );
}

#[test]
fn offensive_terms_are_flagged_and_last() {
    let c = db();
    assert_eq!(
        relations(&c, "foreigner", "noun"),
        [
            "syn alien@1||wikt",
            "syn outsider@1||wikt",
            "syn wop@1||wikt!"
        ]
    );
    assert_eq!(counter("relations.offensive"), 1);
    let n: i64 = c
        .query_row("SELECT count(*) FROM relations WHERE flags != 0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn spelling_variants_are_duplicates() {
    let c = db();
    // jewellery is a variant of jewelry (first in row order).
    assert_eq!(
        relations(&c, "ornament", "noun"),
        ["syn jewelry@1||wikt", "syn trinket@1||wikt"]
    );
    // color is a variant of the headword.
    assert_eq!(
        relations(&c, "colour", "noun"),
        ["syn hue@1||wikt", "syn tint@1||wikt"]
    );
    assert!(counter("en.relations.variant_duplicates_removed") >= 2);
}

#[test]
fn moby_parts_of_speech() {
    let c = db();
    // The adjective: `quick` (in fast's Moby list, endorsed) before `rapid` (some overlap)
    // and `swift`; the attached Moby terms by score before overlap: `speedy` (score 3, no list
    // of its own) before `brisk` (score 2, overlap 3/sqrt(6·3)); quick is already listed;
    // then the unattached terms of the entry with
    // the most senses: `zoomy` (unknown), then `swiftly` (an adverb: a part-of-speech
    // mismatch, last), though Moby lists swiftly first.
    assert_eq!(
        relations(&c, "fast", "adj"),
        [
            format!("syn quick@-|{FAST_A}|oewn"),
            format!("syn rapid@-|{FAST_A}|oewn"),
            format!("syn swift@-|{FAST_A}|oewn"),
            format!("syn speedy@-|{FAST_A}|moby"),
            format!("syn brisk@-|{FAST_A}|moby"),
            "syn zoomy@-||moby".to_owned(),
            "syn swiftly@-||moby".to_owned(),
        ]
    );
    // `famine` scores 2 on the verb synset but is only a noun: unattached, on the noun entry.
    assert_eq!(
        relations(&c, "fast", "verb"),
        [
            format!("syn abstain@-|{FAST_V}|oewn"),
            format!("syn starve@-|{FAST_V}|oewn"),
        ]
    );
    assert_eq!(relations(&c, "fast", "noun"), ["syn famine@-||moby"]);
}

#[test]
fn moby_headword_matching_and_ties() {
    let c = db();
    // Exact spelling first: `Rose`, not the `rose` noun with more senses.
    assert_eq!(
        relations(&c, "Rose", "name"),
        ["syn Rosie@-||moby", "syn Rosa@-||moby"]
    );
    assert!(relations(&c, "rose", "noun").is_empty());
    // Fold only when nothing is spelled exactly alike.
    assert_eq!(
        relations(&c, "señora", "noun"),
        ["syn lady@-||moby", "syn madam@-||moby"]
    );
    // Fold-alike headwords each go to their own entry.
    assert_eq!(
        relations(&c, "AM", "noun"),
        ["syn radio@-||moby", "syn morning@-||moby"]
    );
    assert_eq!(
        relations(&c, "am", "verb"),
        ["syn be@-||moby", "syn exist@-||moby"]
    );
    // Ties: the lowest etymology number (though etymology 2 was read first) ...
    assert_eq!(
        relations_etym(&c, "tide", "noun", Some(1)),
        ["syn current@-||moby"]
    );
    assert!(relations_etym(&c, "tide", "noun", Some(2)).is_empty());
    // ... then the lowest entry id (`intj` sorts before `phrase`, read first).
    assert_eq!(relations(&c, "hush", "intj"), ["syn quiet@-||moby"]);
    assert!(relations(&c, "hush", "phrase").is_empty());
}

#[test]
fn moby_file_with_no_pair_is_an_error_and_keeps_old_db() {
    for (tag, text) in [
        (
            "html",
            "<html>\r\n<body>404: Not Found</body>\r\n</html>\r\n",
        ),
        ("blank", "\r\n\r\n"),
        ("bom", "\u{feff}\r\n"),
    ] {
        let dir = TempDir::new(tag);
        write_inputs(&dir.0, text);
        let out = dir.0.join("dict.db");
        std::fs::write(&out, b"old").unwrap();
        let r = run(&dir.0);
        assert!(matches!(r, Err(Error::Moby { .. })), "{tag}: {r:?}");
        assert_eq!(std::fs::read(&out).unwrap(), b"old");
    }
}

#[test]
fn a_leading_bom_and_empty_headwords_are_handled() {
    let dir = TempDir::new("bom-ok");
    write_inputs(
        &dir.0,
        &format!("\u{feff}{}\r\n,orphan\r\n", quality_moby().trim_end()),
    );
    let stats = run(&dir.0).unwrap();
    assert_eq!(stats.counters["moby.lines.empty_headword"], 1);
    assert_eq!(stats.counters["moby.headwords"], 14);
    let c = Connection::open(dir.0.join("dict.db")).unwrap();
    // The first line (`fast`) is read as usual.
    assert_eq!(relations(&c, "fast", "noun"), ["syn famine@-||moby"]);
}
