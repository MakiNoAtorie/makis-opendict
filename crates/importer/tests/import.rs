//! End-to-end imports against generated fixtures (`fixtures::kaikki`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use fixtures::kaikki::{entry, example, fixture_lines, form_sense, sense, to_line, write_jsonl_gz};
use fixtures::wordnet::{oewn_corpus, write_xml_gz};
use importer::{Error, ImportOptions, ImportStats, Phase, Progress, import, tmp_path};
use rusqlite::{Connection, OpenFlags};

/// File names come from the embedded `data/sources.toml`, so a bump there cannot leave the
/// fixtures without a source.
fn source_file(id: &str) -> String {
    importer::sources::source(id).file
}

fn kaikki_file() -> String {
    source_file(importer::sources::KAIKKI_ID)
}

fn oewn_file() -> String {
    source_file(importer::sources::OEWN_ID)
}

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "importer-test-{}-{tag}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn opts(dir: &TempDir) -> ImportOptions {
    ImportOptions {
        data_dir: dir.path().to_owned(),
        out: dir.path().join("dict.db"),
        built_at: None,
    }
}

fn write_lines(dir: &TempDir, lines: Vec<String>) {
    write_jsonl_gz(lines, &dir.path().join(kaikki_file())).unwrap();
}

fn write_oewn(dir: &Path) {
    write_xml_gz(&oewn_corpus(), &dir.join(oewn_file())).unwrap();
}

fn run(dir: &TempDir) -> Result<ImportStats, Error> {
    import(&opts(dir), &mut |_| {}, &AtomicBool::new(false))
}

fn open(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

/// The corpus (with noise) imported once and shared by the read-only tests.
fn corpus() -> &'static (PathBuf, ImportStats) {
    static DB: OnceLock<(PathBuf, ImportStats)> = OnceLock::new();
    DB.get_or_init(|| {
        // A fixed dir (removed and regenerated here), so runs do not accumulate temp dirs.
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("importer-test-corpus");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_jsonl_gz(fixture_lines(None), &dir.join(kaikki_file())).unwrap();
        write_oewn(&dir);
        let o = ImportOptions {
            data_dir: dir.clone(),
            out: dir.join("dict.db"),
            built_at: None,
        };
        let stats = import(&o, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        (o.out, stats)
    })
}

fn db() -> Connection {
    open(&corpus().0)
}

fn strings(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Vec<String> {
    let mut st = conn.prepare(sql).unwrap();
    st.query_map(p, |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// `word [pos] tags` of each lemma the form links to, sorted.
fn lemmas(conn: &Connection, form: &str) -> Vec<String> {
    let mut v = strings(
        conn,
        "SELECT e.word || ' [' || e.pos || '] ' || coalesce(f.tags, '') FROM forms_flat f
         JOIN entries e ON e.id = f.entry_id WHERE f.form = ?1",
        [form],
    );
    v.sort();
    v
}

fn lemma_words(conn: &Connection, form: &str) -> Vec<String> {
    let mut v = strings(
        conn,
        "SELECT DISTINCT e.word || ' ' || e.pos FROM forms_flat f JOIN entries e ON e.id = f.entry_id
         WHERE f.form = ?1",
        [form],
    );
    v.sort();
    v
}

fn count(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> i64 {
    conn.query_row(sql, p, |r| r.get(0)).unwrap()
}

fn entry_keys(conn: &Connection, word: &str) -> Vec<String> {
    strings(
        conn,
        "SELECT pos || ' ' || etym_no FROM entries WHERE lang = 'es' AND word = ?1 ORDER BY id",
        [word],
    )
}

fn glosses(conn: &Connection, word: &str, pos: &str) -> Vec<String> {
    strings(
        conn,
        "SELECT s.gloss FROM senses s JOIN entries e ON e.id = s.entry_id
         WHERE e.word = ?1 AND e.pos = ?2 ORDER BY s.ord",
        [word, pos],
    )
}

fn meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .ok()
}

// ---------------------------------------------------------------------------------------------
// Lemma resolution
// ---------------------------------------------------------------------------------------------

#[test]
fn fui_resolves_to_ir_and_ser_with_tags() {
    let c = db();
    // Same pos (verb) preferred: the `ser` noun is not a target.
    assert_eq!(lemma_words(&c, "fui"), ["ir verb", "ser verb"]);
    let l = lemmas(&c, "fui");
    // From the form_of senses (tags minus `form-of`) and from the lemmas' `forms` arrays.
    assert!(
        l.contains(&"ir [verb] first-person indicative preterite".to_owned()),
        "{l:?}"
    );
    assert!(
        l.contains(&"ser [verb] first-person indicative preterite".to_owned()),
        "{l:?}"
    );
    assert!(
        l.contains(&"ir [verb] first-person preterite singular".to_owned()),
        "{l:?}"
    );
    assert!(!l.iter().any(|t| t.contains("form-of")));
    // Form-only entries are not headwords.
    assert!(entry_keys(&c, "fui").is_empty());
}

#[test]
fn cantamos_two_links_same_lemma_different_tags() {
    let c = db();
    assert_eq!(
        lemmas(&c, "cantamos"),
        [
            "cantar [verb] first-person indicative plural present",
            "cantar [verb] first-person indicative plural preterite",
        ]
    );
}

#[test]
fn plural_and_alt_of_links() {
    let c = db();
    assert_eq!(
        lemmas(&c, "canciones"),
        ["canción [noun] feminine plural", "canción [noun] plural"]
    );
    assert_eq!(lemmas(&c, "cancion"), ["canción [noun] misspelling"]);
    assert_eq!(lemma_words(&c, "may"), ["mayo noun"]);
    assert_eq!(lemma_words(&c, "años"), ["año noun"]);
    assert_eq!(lemma_words(&c, "anos"), ["ano noun"]);
    // The form_fold index sees both.
    let both = strings(
        &c,
        "SELECT DISTINCT form FROM forms_flat WHERE form_fold = 'anos' ORDER BY form",
        [],
    );
    assert_eq!(both, ["anos", "años"]);
}

#[test]
fn unresolved_lemmas_are_counted() {
    let (_, stats) = corpus();
    // asconder → esconder, abdominales → abdominal, os → vosotros (x2), banco → bancar.
    assert_eq!(stats.counters["es.links.unresolved_lemma"], 5);
    assert!(lemmas(&db(), "asconder").is_empty());
}

// ---------------------------------------------------------------------------------------------
// Entries
// ---------------------------------------------------------------------------------------------

#[test]
fn multiple_etymologies_are_separate_entries() {
    let c = db();
    assert_eq!(entry_keys(&c, "once"), ["noun 2", "num 1"]);
    assert_eq!(entry_keys(&c, "banco"), ["noun 1"]);
    assert_eq!(entry_keys(&c, "casa"), ["noun 1"]);
    assert_eq!(entry_keys(&c, "canto"), ["noun 1"]);
    // The etymology-2 form-only entries became links.
    assert_eq!(lemma_words(&c, "casa"), ["casar verb"]);
    assert_eq!(lemma_words(&c, "canto"), ["cantar verb"]);
    assert_eq!(glosses(&c, "banco", "noun").len(), 3);
}

#[test]
fn ano_and_año_stay_separate() {
    let c = db();
    let rows = strings(
        &c,
        "SELECT word FROM entries WHERE word_fold = 'ano' ORDER BY id",
        [],
    );
    assert_eq!(rows, ["ano", "año"]);
    assert_eq!(glosses(&c, "ano", "noun"), ["anus"]);
    assert_eq!(glosses(&c, "año", "noun")[0], "year (period of 365 days)");
}

#[test]
fn duplicate_entries_are_merged() {
    let c = db();
    assert_eq!(entry_keys(&c, "llama"), ["noun 1"]);
    assert_eq!(
        glosses(&c, "llama", "noun"),
        ["flame", "llama (South American animal)"]
    );
    assert_eq!(
        count(&c, "SELECT n_senses FROM entries WHERE word = 'llama'", []),
        2
    );
    assert_eq!(lemmas(&c, "llamas"), ["llama [noun] plural"]);
    assert_eq!(corpus().1.counters["es.duplicates_merged"], 1);
}

#[test]
fn entries_without_senses_or_glosses() {
    let c = db();
    assert!(entry_keys(&c, "fantasma").is_empty());
    assert!(entry_keys(&c, "angular").is_empty());
    // seco: the no-gloss sense is dropped, the real one kept.
    assert_eq!(glosses(&c, "seco", "noun"), ["dry land"]);
    let (_, stats) = corpus();
    assert_eq!(stats.skipped["es.no_usable_senses"], 2);
    assert_eq!(stats.counters["es.senses.no_gloss"], 2);
}

#[test]
fn mixed_entries_keep_real_senses_and_link_the_rest() {
    let c = db();
    assert_eq!(
        glosses(&c, "abdominales", "noun"),
        ["series of abdominal exercises"]
    );
    assert_eq!(glosses(&c, "os", "pron"), ["yourselves"]);
    assert_eq!(entry_keys(&c, "os"), ["pron 2"]);
    assert_eq!(
        count(&c, "SELECT n_senses FROM entries WHERE word = 'os'", []),
        1
    );
}

#[test]
fn junk_forms_are_skipped() {
    let c = db();
    for junk in ["no-table-tags", "es-conj", "es-verb-ar", "-"] {
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM forms_flat WHERE form = ?1",
                [junk]
            ),
            0,
            "{junk}"
        );
    }
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM forms_flat WHERE tags IS NULL OR tags = ''",
            []
        ),
        0
    );
    let s = &corpus().1.counters;
    assert!(s["es.forms.junk.table_meta"] > 0);
    assert!(s["es.forms.junk.placeholder"] > 0);
    // Real forms are there, deduplicated on (form, entry_id, tags).
    assert_eq!(
        lemmas(&c, "voy"),
        ["ir [verb] first-person present singular"]
    );
    let dups = count(
        &c,
        "SELECT count(*) FROM (SELECT form, entry_id, tags FROM forms_flat
         GROUP BY form, entry_id, tags HAVING count(*) > 1)",
        [],
    );
    assert_eq!(dups, 0);
}

#[test]
fn unknown_fields_are_ignored() {
    let c = db();
    assert_eq!(glosses(&c, "perro", "noun"), ["dog; hound", "scoundrel"]);
    let ex = strings(
        &c,
        "SELECT x.text || ' | ' || x.translation FROM examples x JOIN senses s ON s.id = x.sense_id
         JOIN entries e ON e.id = s.entry_id WHERE e.word = 'perro'",
        [],
    );
    assert_eq!(ex, ["El perro ladra. | The dog barks."]);
}

#[test]
fn fields_ipa_tags_examples() {
    let c = db();
    let ipa = |w: &str| -> Option<String> {
        c.query_row("SELECT ipa FROM entries WHERE word = ?1", [w], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(ipa("canción").as_deref(), Some("/kanˈθjon/"));
    assert_eq!(ipa("ir").as_deref(), Some("/iɾ/"));
    assert_eq!(ipa("hola"), None);
    let tags = strings(
        &c,
        "SELECT coalesce(s.tags, '') FROM senses s JOIN entries e ON e.id = s.entry_id
         WHERE e.word = 'cantar' AND e.pos = 'verb' ORDER BY s.ord",
        [],
    );
    assert_eq!(tags, ["intransitive transitive", "colloquial"]);
    // Subsense: the child gloss is stored.
    assert_eq!(
        glosses(&c, "ir", "verb")[1],
        "used to express the near future"
    );
    // translation falls back to `english`/`translation`; NULL when absent.
    let hola: Option<String> = c
        .query_row(
            "SELECT x.translation FROM examples x JOIN senses s ON s.id = x.sense_id
             JOIN entries e ON e.id = s.entry_id WHERE e.word = 'hola'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hola.as_deref(), Some("Hello, friends!"));
    let cantar: Vec<(i64, Option<String>)> = {
        let mut st = c
            .prepare(
                "SELECT x.ord, x.translation FROM examples x JOIN senses s ON s.id = x.sense_id
                 JOIN entries e ON e.id = s.entry_id WHERE e.word = 'cantar' AND e.pos = 'verb'
                 ORDER BY x.ord",
            )
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(cantar.len(), 2);
    assert_eq!((cantar[0].0, cantar[1].0), (0, 1));
    assert_eq!(cantar[1].1, None);
}

#[test]
fn gloss_translations() {
    let c = db();
    let terms = |w: &str, ord: i64| {
        strings(
            &c,
            "SELECT t.term || '/' || t.term_fold FROM translations t JOIN senses s ON s.id = t.sense_id
             JOIN entries e ON e.id = s.entry_id
             WHERE e.word = ?1 AND s.ord = ?2 AND t.source = 'gloss' AND t.target_lang = 'en'
             ORDER BY t.rowid",
            rusqlite::params![w, ord],
        )
    };
    assert_eq!(terms("perro", 0), ["dog/dog", "hound/hound"]);
    assert_eq!(terms("año", 0), ["year/year"]);
    assert_eq!(terms("hablar", 0), ["speak/speak", "talk/talk"]);
    assert_eq!(terms("ir", 0), ["go/go"]);
    assert_eq!(terms("mayo", 0), ["May/may"]);
    // Reverse lookup by fold.
    let words = strings(
        &c,
        "SELECT DISTINCT e.word FROM translations t JOIN senses s ON s.id = t.sense_id
         JOIN entries e ON e.id = s.entry_id WHERE t.target_lang = 'en' AND t.term_fold = 'song'
         ORDER BY e.word",
        [],
    );
    assert_eq!(words, ["canción", "canto"]);
}

#[test]
fn ids_follow_sorted_order() {
    let c = db();
    let rows = strings(
        &c,
        "SELECT lang || '|' || word_fold || '|' || word || '|' || pos || '|' || etym_no FROM entries
         ORDER BY id",
        [],
    );
    let mut sorted = rows.clone();
    sorted.sort_by(|a, b| {
        let k = |s: &str| {
            let p: Vec<String> = s.split('|').map(str::to_owned).collect();
            (
                p[0].clone(),
                p[1].clone(),
                p[2].clone(),
                p[3].clone(),
                p[4].parse::<i64>().unwrap(),
            )
        };
        k(a).cmp(&k(b))
    });
    assert_eq!(rows, sorted);
    let first: i64 = count(&c, "SELECT min(id) FROM entries", []);
    assert_eq!(first, 1);
    // Senses follow entry order.
    let senses = strings(
        &c,
        "SELECT entry_id || ':' || ord FROM senses ORDER BY id",
        [],
    );
    let mut s2 = senses.clone();
    s2.sort_by_key(|s| {
        let (a, b) = s.split_once(':').unwrap();
        (a.parse::<i64>().unwrap(), b.parse::<i64>().unwrap())
    });
    assert_eq!(senses, s2);
}

#[test]
fn fts_is_built() {
    let c = db();
    let words = strings(
        &c,
        "SELECT e.word FROM gloss_fts JOIN senses s ON s.id = gloss_fts.rowid
         JOIN entries e ON e.id = s.entry_id WHERE gloss_fts MATCH 'penguin'",
        [],
    );
    assert_eq!(words, ["pingüino"]);
}

// ---------------------------------------------------------------------------------------------
// Stats and meta
// ---------------------------------------------------------------------------------------------

#[test]
fn noise_lines_are_counted_by_reason() {
    let (_, s) = corpus();
    assert_eq!(s.skipped["parse_error"], 1);
    assert_eq!(s.skipped["empty_line"], 1);
    assert_eq!(s.skipped["unhandled_lang"], 1); // fr
    // gizmo and the happy noun: real senses but nothing that keeps them.
    assert_eq!(s.skipped["en.not_kept"], 2);
    assert_eq!(s.lines_read as usize, fixture_lines(None).len());
}

#[test]
fn meta_contents() {
    let c = db();
    let (_, s) = corpus();
    assert_eq!(meta(&c, "schema_version").as_deref(), Some("3"));
    let built = meta(&c, "built_at").expect("built_at");
    built.parse::<u64>().expect("built_at is Unix seconds");
    for t in [
        "entries",
        "senses",
        "examples",
        "translations",
        "tagsets",
        "taggroups",
        "forms",
    ] {
        let n = count(&c, &format!("SELECT count(*) FROM {t}"), []);
        assert_eq!(meta(&c, &format!("stats.{t}")), Some(n.to_string()), "{t}");
        assert_eq!(s.rows_of(t), n as u64);
        assert!(n > 0, "{t}");
    }
    let n_rel = count(&c, "SELECT count(*) FROM relations", []);
    assert!(n_rel > 0);
    assert_eq!(meta(&c, "stats.relations"), Some(n_rel.to_string()));
    for (k, sql) in [
        (
            "stats.translations.gloss",
            "SELECT count(*) FROM translations WHERE source = 'gloss'",
        ),
        (
            "stats.translations.wikt-translations",
            "SELECT count(*) FROM translations WHERE source = 'wikt-translations'",
        ),
        (
            "stats.relations.oewn",
            "SELECT count(*) FROM relations WHERE source = 'oewn'",
        ),
        (
            "stats.relations.wikt",
            "SELECT count(*) FROM relations WHERE source = 'wikt'",
        ),
    ] {
        let n = count(&c, sql, []);
        assert!(n > 0, "{k}");
        assert_eq!(meta(&c, k), Some(n.to_string()), "{k}");
    }
    assert!(meta(&c, "stats.en.match.translation_labels.confident").is_some());
    assert!(meta(&c, "stats.en.entries.oewn_only").is_some());
    // OEWN was used, so it is credited (no manifest here).
    assert_eq!(
        meta(&c, "source.oewn.license").as_deref(),
        Some("CC-BY 4.0")
    );
    assert_eq!(meta(&c, "source.oewn.manifest").as_deref(), Some("missing"));
    assert_eq!(meta(&c, "source.oewn.status"), None);
    assert_eq!(meta(&c, "stats.lines_read"), Some(s.lines_read.to_string()));
    assert_eq!(meta(&c, "stats.skipped.parse_error").as_deref(), Some("1"));
    assert_eq!(
        meta(&c, "stats.es.links.unresolved_lemma").as_deref(),
        Some("5")
    );
    assert_eq!(
        meta(&c, "source.kaikki-raw.license").as_deref(),
        Some("CC-BY-SA 4.0 + GFDL")
    );
    for f in ["name", "url", "homepage", "attribution"] {
        assert!(meta(&c, &format!("source.kaikki-raw.{f}")).is_some(), "{f}");
    }
    assert_eq!(
        meta(&c, "source.kaikki-raw.manifest").as_deref(),
        Some("missing")
    );
    // No timestamps/durations of the import itself.
    let keys = strings(&c, "SELECT key FROM meta", []);
    assert!(
        !keys
            .iter()
            .any(|k| k.contains("time") || k.contains("duration")),
        "{keys:?}"
    );
}

#[test]
fn manifest_fields_are_copied() {
    let dir = TempDir::new("manifest");
    write_lines(&dir, fixture_lines(None));
    std::fs::write(
        dir.path().join("manifest.toml"),
        format!(
            r#"
[[file]]
id = "kaikki-raw"
url = "/local/raw.jsonl.gz"
file = "{}"
fetched_at_unix = 1796471229
last_modified = "Fri, 30 Oct 2026 20:48:24 GMT"
upstream_sha256 = "aa"
upstream_bytes = 10
sha256 = "bb"
bytes = 5
lines_kept = 7

[[file]]
id = "oewn"
url = "https://example.com/oewn"
file = "{}"
fetched_at_unix = 1
upstream_sha256 = "cc"
upstream_bytes = 1
sha256 = "cc"
bytes = 1
"#,
            kaikki_file(),
            oewn_file()
        ),
    )
    .unwrap();
    run(&dir).unwrap();
    let c = open(&dir.path().join("dict.db"));
    let m = |k: &str| meta(&c, &format!("source.kaikki-raw.{k}"));
    assert_eq!(m("manifest").as_deref(), Some("present"));
    assert_eq!(m("sha256").as_deref(), Some("bb"));
    assert_eq!(m("upstream_sha256").as_deref(), Some("aa"));
    assert_eq!(m("fetched_at_unix").as_deref(), Some("1796471229"));
    assert_eq!(
        m("last_modified").as_deref(),
        Some("Fri, 30 Oct 2026 20:48:24 GMT")
    );
    assert_eq!(m("lines_kept").as_deref(), Some("7"));
    assert_eq!(m("fetched_url").as_deref(), Some("/local/raw.jsonl.gz"));
    assert_eq!(
        m("url").as_deref(),
        Some("https://kaikki.org/dictionary/raw-wiktextract-data.jsonl.gz")
    );
    // No OEWN file in this dir: the import runs without it, does not credit it, says so.
    assert!(meta(&c, "source.oewn.sha256").is_none());
    assert!(meta(&c, "source.oewn.license").is_none());
    assert_eq!(meta(&c, "source.oewn.status").as_deref(), Some("missing"));
}

#[test]
fn corrupt_manifest_is_an_error() {
    let dir = TempDir::new("badmanifest");
    write_lines(&dir, fixture_lines(None));
    std::fs::write(dir.path().join("manifest.toml"), "[[file]\nid=").unwrap();
    assert!(matches!(run(&dir), Err(Error::Manifest { .. })));
    assert!(!dir.path().join("dict.db").exists());
}

#[test]
fn etymology_number_as_integer() {
    let dir = TempDir::new("etymint");
    let lines = vec![
        to_line(
            &entry("es", "vela", "noun")
                .etymology_int(3)
                .sense(sense(["candle"]))
                .build(),
        ),
        to_line(
            &entry("es", "vela", "noun")
                .etymology(1)
                .sense(sense(["sail"]))
                .build(),
        ),
        to_line(
            &entry("es", "vela", "noun")
                .field("etymology_number", serde_json::json!("3"))
                .sense(sense(["vigil"]))
                .build(),
        ),
    ];
    write_lines(&dir, lines);
    let stats = run(&dir).unwrap();
    let c = open(&dir.path().join("dict.db"));
    assert_eq!(entry_keys(&c, "vela"), ["noun 1", "noun 3"]);
    // "3" and 3 are the same etymology, so they merge.
    assert_eq!(stats.counters["es.duplicates_merged"], 1);
    assert_eq!(
        strings(
            &c,
            "SELECT gloss FROM senses WHERE entry_id = 2 ORDER BY ord",
            []
        ),
        ["candle", "vigil"]
    );
}

#[test]
fn sample_view() {
    let path = &corpus().0;
    let fui = importer::sample::sample(path, "fui").unwrap();
    assert!(fui.starts_with("fui → ir [verb] ("), "{fui}");
    assert!(fui.contains(", ser [verb] ("), "{fui}");
    let cancion = importer::sample::sample(path, "canción").unwrap();
    assert!(
        cancion.starts_with("canción (noun)  /kanˈθjon/"),
        "{cancion}"
    );
    assert!(cancion.contains("1. (feminine) song"), "{cancion}");
    assert!(cancion.contains("plural: canciones"), "{cancion}");
    let none = importer::sample::sample(path, "zzz").unwrap();
    assert_eq!(none, "zzz: not found\n");
}

// ---------------------------------------------------------------------------------------------
// English: EN→ES translations, synonyms, OEWN
// ---------------------------------------------------------------------------------------------

/// `term@ord|label|tags` of the Spanish translations of an English entry (`ord` 1-based, `-` if
/// unmatched), in row order.
fn es_translations(c: &Connection, word: &str, pos: &str) -> Vec<String> {
    strings(
        c,
        "SELECT t.term || '@' || coalesce(s.ord + 1, '-') || '|' || coalesce(t.sense_label, '')
                || '|' || coalesce(t.tags, '')
         FROM translations t JOIN entries e ON e.id = t.entry_id
         LEFT JOIN senses s ON s.id = t.sense_id
         WHERE e.lang = 'en' AND e.word = ?1 AND e.pos = ?2 AND t.source = 'wikt-translations'
           AND t.target_lang = 'es'
         ORDER BY t.rowid",
        [word, pos],
    )
}

/// `kind term@ord|label|source` of the relations of an English entry.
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

fn en_keys(c: &Connection, word: &str) -> Vec<String> {
    strings(
        c,
        "SELECT pos || ' ' || etym_no FROM entries WHERE lang = 'en' AND word = ?1 ORDER BY id",
        [word],
    )
}

fn has(v: &[String], s: &str) -> bool {
    v.iter().any(|x| x == s)
}

#[test]
fn dog_translations_attach_to_the_right_senses() {
    let c = db();
    let t = es_translations(&c, "dog", "noun");
    assert_eq!(
        t,
        [
            // "animal" occurs only in the meat gloss (sense 3), yet belongs to sense 1.
            "perro@1|animal|masculine",
            "chucho@1|animal|colloquial masculine",
            "perro@2|male canine|masculine",
            "vaca@4|dreary, unattractive young woman|feminine",
            "perro@5|morally reprehensible person — see also scoundrel|masculine",
        ]
    );
    assert_eq!(
        es_translations(&c, "dog", "verb"),
        ["perseguir@1|follow closely in order to seize|"]
    );
    // Reverse lookup: perro -> dog, via the term_fold index.
    let words = strings(
        &c,
        "SELECT DISTINCT e.word FROM translations t JOIN entries e ON e.id = t.entry_id
         WHERE t.target_lang = 'es' AND t.term_fold = 'perro'",
        [],
    );
    assert_eq!(words, ["dog"]);
}

#[test]
fn happy_translations_and_relations() {
    let c = db();
    let t = es_translations(&c, "happy", "adj");
    assert!(has(&t, "feliz@1|pleasure and contentment|"), "{t:?}");
    assert!(has(&t, "alegre@1|pleasure and contentment|"), "{t:?}");
    assert!(has(&t, "afortunado@2|good fortune|"), "{t:?}");
    assert!(has(&t, "dispuesto@3|willing to help|"), "{t:?}");
    let r = relations(&c, "happy", "adj");
    // OEWN: one group per synset, labelled with the definition, sense_id NULL. The first
    // synset's `similar` targets give `similar` rows; its member `glad` and antonym `unhappy`
    // are already listed by Wiktionary (on senses 3 and 1, which come first), and the later
    // synsets' members by the first synset, so a term is listed once per entry.
    let def = "enjoying or showing or marked by joy or pleasure";
    for want in [
        format!("similar felicitous@-|{def}|oewn"),
        format!("similar well-chosen@-|{def}|oewn"),
        // Wiktionary: sense-level items attach to their sense ...
        "syn cheerful@1||wikt".to_owned(),
        "ant unhappy@1||wikt".to_owned(),
        "syn glad@3||wikt".to_owned(),
        "ant unlucky@2||wikt".to_owned(),
        // ... entry-level ones by their label, or NULL without one.
        "syn blithe@1|pleasure and contentment|wikt".to_owned(),
        "ant glum@1|pleasure and contentment|wikt".to_owned(),
        "syn keen@3|willing to help|wikt".to_owned(),
        "syn joyful@-||wikt".to_owned(),
        "ant dejected@-||wikt".to_owned(),
    ] {
        assert!(has(&r, &want), "{want} not in {r:?}");
    }
    // glad is both a Wiktionary and an OEWN synonym: only the first row (Wiktionary, sense 3)
    // is kept; the same for the antonym unhappy.
    assert_eq!(
        r.iter()
            .filter(|x| x.contains(" glad@"))
            .collect::<Vec<_>>(),
        ["syn glad@3||wikt"]
    );
    assert_eq!(
        r.iter()
            .filter(|x| x.contains(" unhappy@"))
            .collect::<Vec<_>>(),
        ["ant unhappy@1||wikt"]
    );
    assert!(
        !r.iter()
            .any(|x| x.ends_with("|oewn") && !x.starts_with("similar "))
    );
    // The headword itself is never its own synonym.
    assert!(!r.iter().any(|x| x.starts_with("syn happy@")));
}

#[test]
fn english_keep_and_drop_rules() {
    let c = db();
    // happy: OEWN has it only as an adjective, and the noun has no data.
    assert_eq!(en_keys(&c, "happy"), ["adj 0"]);
    // glad: no Wiktionary data, but OEWN has glad as an adjective.
    assert_eq!(en_keys(&c, "glad"), ["adj 0"]);
    assert_eq!(glosses(&c, "glad", "adj"), ["Pleased and grateful."]);
    assert!(en_keys(&c, "gizmo").is_empty());
    assert!(lemmas(&c, "gizmos").is_empty());
    // sale etymology 2 is alt_of only: not a headword.
    assert_eq!(en_keys(&c, "sale"), ["noun 1"]);
    // Bank: two etymologies.
    assert_eq!(en_keys(&c, "bank"), ["noun 1", "noun 2"]);
    let s = &corpus().1.counters;
    assert_eq!(s["en.not_kept.oewn_other_pos"], 1);
    assert_eq!(s["en.not_kept.no_data"], 1);
    assert_eq!(s["en.forms.on_dropped_entry"], 1);
    assert_eq!(s["en.kept.oewn"], 1);
    // English forms only for kept lemmas, and form_of links.
    assert_eq!(lemma_words(&c, "ran"), ["run verb"]);
    assert_eq!(lemma_words(&c, "dogs"), ["dog noun", "dog verb"]);
    assert_eq!(lemma_words(&c, "happier"), ["happy adj"]);
}

#[test]
fn oewn_only_entries() {
    let c = db();
    // quokka: only in OEWN. One sense per synset, gloss = definition, no tags; entities
    // (&quot; &amp;) unescaped.
    assert_eq!(en_keys(&c, "quokka"), ["noun 0"]);
    assert_eq!(
        glosses(&c, "quokka", "noun"),
        ["a small marsupial often called the \"happiest animal\" in news & photos"]
    );
    // o'clock: &apos; in the lemma; IPA from OEWN, the US one, in slashes.
    assert_eq!(en_keys(&c, "o'clock"), ["adv 0"]);
    let ipa: Option<String> = c
        .query_row(
            "SELECT ipa FROM entries WHERE lang = 'en' AND word = 'o''clock'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ipa.as_deref(), Some("/əˈklɑk/"));
    // Multi-word OEWN lemmas, synonyms back to the kaikki word.
    assert_eq!(en_keys(&c, "domestic dog"), ["noun 0"]);
    let r = relations(&c, "domestic dog", "noun");
    assert!(
        has(
            &r,
            "syn dog@-|a domesticated carnivorous mammal kept as a pet or for work|oewn"
        ),
        "{r:?}"
    );
    // happy (noun) is not in OEWN, so no OEWN-only entry appears for it either.
    assert!(!en_keys(&c, "happy").contains(&"noun 0".to_owned()));
    let tags = count(
        &c,
        "SELECT count(*) FROM senses s JOIN entries e ON e.id = s.entry_id
         WHERE e.word = 'quokka' AND s.tags IS NOT NULL",
        [],
    );
    assert_eq!(tags, 0);
    assert!(corpus().1.counters["en.entries.oewn_only"] > 10);
}

#[test]
fn translation_quirks_tags_and_merging() {
    let c = db();
    // house: two noun lines with the same etymology merge; their senses are appended and
    // the labels are matched over the merged entry. `casa` (in both lines) is stored once.
    assert_eq!(en_keys(&c, "house"), ["noun 1", "verb 2"]);
    assert_eq!(
        glosses(&c, "house", "noun"),
        [
            "A building where people live.",
            "An assembly that makes laws."
        ]
    );
    assert_eq!(
        es_translations(&c, "house", "noun"),
        [
            // A sense-level translation: attached to its sense directly.
            "hogar@1|a building where people live|",
            "casa@1|where people live|feminine",
            "vivienda@1|where people live|feminine",
            // No `sense` label: sense_id NULL, no label.
            "hogar@-||masculine",
            "cámara@2|assembly that makes laws|feminine",
        ]
    );
    let s = &corpus().1.counters;
    assert_eq!(s["en.duplicates_merged"], 1);
    assert_eq!(s["en.translations.duplicates_removed"], 1);
    // An item with no `word` (only a note/alt) is skipped.
    assert_eq!(s["en.translations.skipped.no_word"], 1);
    let sing = es_translations(&c, "sing", "verb");
    assert!(!sing.iter().any(|t| t.starts_with("trinar")), "{sing:?}");
    assert!(
        has(&sing, "entonar@1|make musical sounds with the voice|"),
        "{sing:?}"
    );
    // Tags: sorted, space-separated.
    let sale = es_translations(&c, "sale", "noun");
    assert!(
        has(&sale, "rebajas@2|reduced prices|feminine plural"),
        "{sale:?}"
    );
    // Spanish gloss translations carry entry_id and sense_id, no label or tags.
    let bad = count(
        &c,
        "SELECT count(*) FROM translations t JOIN senses s ON s.id = t.sense_id
         WHERE t.source = 'gloss' AND (t.entry_id != s.entry_id OR t.sense_label IS NOT NULL
           OR t.tags IS NOT NULL OR t.target_lang != 'en')",
        [],
    );
    assert_eq!(bad, 0);
    let null_sense = count(
        &c,
        "SELECT count(*) FROM translations WHERE source = 'gloss' AND sense_id IS NULL",
        [],
    );
    assert_eq!(null_sense, 0);
    // Every non-NULL sense_id belongs to the row's entry.
    for table in ["translations", "relations"] {
        let bad = count(
            &c,
            &format!(
                "SELECT count(*) FROM {table} t JOIN senses s ON s.id = t.sense_id
                 WHERE s.entry_id != t.entry_id"
            ),
            [],
        );
        assert_eq!(bad, 0, "{table}");
    }
}

#[test]
fn match_breakdown_is_counted() {
    let s = &corpus().1.counters;
    let k = |n: &str| {
        s.get(&format!("en.match.translation_labels.{n}"))
            .copied()
            .unwrap_or(0)
    };
    assert!(k("exact") > 0);
    assert!(k("confident") > 0);
    assert_eq!(k("order_filled"), 1); // dog: "animal"
    let labels = count(
        &db(),
        "SELECT count(*) FROM (SELECT DISTINCT entry_id, sense_label FROM translations
         WHERE source = 'wikt-translations' AND sense_label IS NOT NULL)",
        [],
    );
    // Every distinct label of an entry was matched once. A label that only sits on a translation
    // inside a real sense is stored but needs no match, so it is not counted.
    let sense_level = sense_level_only_labels();
    assert!(sense_level > 0, "the fixture should have one (house)");
    let total =
        k("exact") + k("confident") + k("order_filled") + k("single_sense") + k("unmatched");
    assert_eq!(total as i64, labels - sense_level);
}

/// Distinct `(entry, label)` pairs stored for Spanish translations that sit inside a real sense
/// of an English fixture entry and whose label is on no entry-level translation of that entry.
fn sense_level_only_labels() -> i64 {
    let label = |t: &serde_json::Value| {
        t["sense"]
            .as_str()
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
    };
    let is_es = |t: &serde_json::Value| t["lang_code"] == "es" || t["code"] == "es";
    let mut found = std::collections::BTreeSet::new();
    for line in fixture_lines(None) {
        // The corpus has noise lines (not JSON) that the importer skips.
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if v["lang_code"] != "en" {
            continue;
        }
        let entry_level: Vec<String> = v["translations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| is_es(t))
            .filter_map(label)
            .collect();
        for sense in v["senses"].as_array().into_iter().flatten() {
            for t in sense["translations"].as_array().into_iter().flatten() {
                if let Some(l) = label(t).filter(|l| is_es(t) && !entry_level.contains(l)) {
                    found.insert((
                        v["word"].as_str().unwrap().to_owned(),
                        v["pos"].as_str().unwrap().to_owned(),
                        l,
                    ));
                }
            }
        }
    }
    let conn = db();
    found
        .iter()
        .map(|(word, pos, l)| {
            count(
                &conn,
                "SELECT count(DISTINCT t.entry_id) FROM translations t
                 JOIN entries e ON e.id = t.entry_id
                 WHERE t.source = 'wikt-translations' AND e.lang = 'en'
                   AND e.word = ?1 AND e.pos = ?2 AND t.sense_label = ?3",
                (word, pos, l),
            )
        })
        .sum()
}

#[test]
fn english_sample_view() {
    let path = &corpus().0;
    let dog = importer::sample::sample_lang(path, "dog", "en").unwrap();
    assert!(dog.starts_with("dog (noun, etymology 1)  /dɒɡ/"), "{dog}");
    assert!(
        dog.contains("es: perro [masculine] ‹animal›, chucho [colloquial masculine] ‹animal›"),
        "{dog}"
    );
    assert!(dog.contains("synonyms (oewn):"), "{dog}");
    assert!(dog.contains("syn (wikt): pooch ‹animal›"), "{dog}");
    let house = importer::sample::sample_lang(path, "house", "en").unwrap();
    assert!(
        house.contains("unmatched translations (es):\n    (no label): hogar [masculine]"),
        "{house}"
    );
    let happy = importer::sample::sample_lang(path, "happy", "en").unwrap();
    assert!(
        happy.contains(
            "similar (oewn):\n    enjoying or showing or marked by joy or pleasure: felicitous, well-chosen"
        ),
        "{happy}"
    );
    // The Spanish view is unchanged and does not show English entries.
    let once = importer::sample::sample(path, "once").unwrap();
    assert!(once.contains("(num"), "{once}");
    assert!(!once.contains("(adv"), "{once}");
}

#[test]
fn cancel_while_reading_wordnet_keeps_old_db() {
    let dir = TempDir::new("cancel-wn");
    write_lines(&dir, fixture_lines(None));
    write_oewn(dir.path());
    std::fs::write(opts(&dir).out, OLD).unwrap();
    let cancel = AtomicBool::new(false);
    let mut seen = false;
    let r = import(
        &opts(&dir),
        &mut |p: Progress| {
            if p.phase == Phase::Wordnet {
                seen = true;
                cancel.store(true, Ordering::Relaxed);
            }
            assert_ne!(p.phase, Phase::Reading, "kaikki pass started after cancel");
        },
        &cancel,
    );
    assert!(seen);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert_untouched(&dir);
}

#[test]
fn corrupt_wordnet_keeps_old_db() {
    let dir = TempDir::new("corrupt-wn");
    write_lines(&dir, fixture_lines(None));
    let xml = oewn_corpus();
    // Truncated mid-document: not well-formed.
    // (`floor_char_boundary`: the fixture has IPA, so the middle may be inside a character.)
    let half = xml.floor_char_boundary(xml.len() / 2);
    write_xml_gz(&xml[..half], &dir.path().join(oewn_file())).unwrap();
    std::fs::write(opts(&dir).out, OLD).unwrap();
    let r = run(&dir);
    assert!(matches!(r, Err(Error::Xml { .. })), "{r:?}");
    assert_untouched(&dir);
}

// ---------------------------------------------------------------------------------------------
// Determinism
// ---------------------------------------------------------------------------------------------

#[test]
fn two_imports_are_byte_identical() {
    // 65% of the synthetic entries are English now, so ask for 3x as many to keep the Spanish ones.
    let lines = fixture_lines(Some((15_000, 42)));
    let a = TempDir::new("det-a");
    let b = TempDir::new("det-b");
    write_lines(&a, lines.clone());
    write_lines(&b, lines);
    write_oewn(a.path());
    write_oewn(b.path());
    // `built_at` is the one timestamp; fix it for both.
    let fixed = |d: &TempDir| ImportOptions {
        built_at: Some(1_700_000_000),
        ..opts(d)
    };
    let run_fixed = |d: &TempDir| import(&fixed(d), &mut |_| {}, &AtomicBool::new(false));
    let sa = run_fixed(&a).unwrap();
    let sb = run_fixed(&b).unwrap();
    assert_eq!(sa, sb);
    assert!(sa.rows_of("forms") > 1000);
    // English data from both sources is in it.
    assert!(sa.counters["translations.wikt-translations"] > 1000);
    assert!(sa.counters["relations.wikt"] > 1000);
    assert!(sa.counters["relations.oewn"] > 0);
    assert!(sa.counters["en.match.translation_labels.confident"] > 0);
    let da = std::fs::read(a.path().join("dict.db")).unwrap();
    let db = std::fs::read(b.path().join("dict.db")).unwrap();
    assert!(da == db, "the two DBs differ");
    assert_eq!(
        meta(&open(&a.path().join("dict.db")), "built_at").as_deref(),
        Some("1700000000")
    );
}

// ---------------------------------------------------------------------------------------------
// Failure invariants
// ---------------------------------------------------------------------------------------------

const OLD: &[u8] = b"old database bytes";

fn assert_untouched(dir: &TempDir) {
    let o = opts(dir);
    assert_eq!(std::fs::read(&o.out).unwrap(), OLD);
    assert!(!tmp_path(&o.out).exists(), "tmp left behind");
}

#[test]
fn cancel_while_reading_keeps_old_db() {
    let dir = TempDir::new("cancel-read");
    write_lines(&dir, fixture_lines(Some((15_000, 1))));
    std::fs::write(opts(&dir).out, OLD).unwrap();
    let cancel = AtomicBool::new(false);
    let mut seen_lines = 0;
    let r = import(
        &opts(&dir),
        &mut |p: Progress| {
            if p.phase == Phase::Reading && p.lines_read > 0 && seen_lines == 0 {
                seen_lines = p.lines_read;
                cancel.store(true, Ordering::Relaxed);
            }
        },
        &cancel,
    );
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    // Cancelled at the first in-stream check, long before the end of the file.
    assert_eq!(seen_lines, 10_000);
    assert_untouched(&dir);
}

#[test]
fn cancel_at_each_later_phase_keeps_old_db() {
    for target in [
        Phase::Resolving,
        Phase::Writing,
        Phase::Indexing,
        Phase::FullText,
        Phase::Vacuum,
        Phase::Finishing,
    ] {
        let dir = TempDir::new("cancel-phase");
        write_lines(&dir, fixture_lines(Some((3000, 2))));
        std::fs::write(opts(&dir).out, OLD).unwrap();
        let cancel = AtomicBool::new(false);
        let tmp_seen = Mutex::new(false);
        let tmp = tmp_path(&opts(&dir).out);
        let r = import(
            &opts(&dir),
            &mut |p: Progress| {
                if p.phase == target {
                    if tmp.exists() {
                        *tmp_seen.lock().unwrap() = true;
                    }
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        );
        assert!(matches!(r, Err(Error::Cancelled)), "{target:?}: {r:?}");
        if target != Phase::Resolving {
            assert!(
                *tmp_seen.lock().unwrap(),
                "{target:?}: tmp should exist mid-write"
            );
        }
        assert_untouched(&dir);
    }
}

#[test]
fn corrupt_gzip_keeps_old_db() {
    let dir = TempDir::new("corrupt");
    write_lines(&dir, fixture_lines(Some((3000, 3))));
    let gz = dir.path().join(kaikki_file());
    let mut bytes = std::fs::read(&gz).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 64] {
        *b ^= 0x5a;
    }
    std::fs::write(&gz, bytes).unwrap();
    std::fs::write(opts(&dir).out, OLD).unwrap();
    let r = run(&dir);
    assert!(matches!(r, Err(Error::Read { .. })), "{r:?}");
    assert_untouched(&dir);
}

#[test]
fn truncated_gzip_keeps_old_db() {
    let dir = TempDir::new("truncated");
    write_lines(&dir, fixture_lines(Some((3000, 4))));
    let gz = dir.path().join(kaikki_file());
    let bytes = std::fs::read(&gz).unwrap();
    std::fs::write(&gz, &bytes[..bytes.len() * 2 / 3]).unwrap();
    std::fs::write(opts(&dir).out, OLD).unwrap();
    let r = run(&dir);
    assert!(matches!(r, Err(Error::Read { .. })), "{r:?}");
    assert_untouched(&dir);
}

#[test]
fn missing_input_keeps_old_db() {
    let dir = TempDir::new("missing");
    std::fs::write(opts(&dir).out, OLD).unwrap();
    assert!(matches!(run(&dir), Err(Error::Io { .. })));
    assert_untouched(&dir);
}

#[test]
fn success_replaces_old_db_and_removes_stale_tmp() {
    let dir = TempDir::new("replace");
    write_lines(&dir, fixture_lines(None));
    let o = opts(&dir);
    std::fs::write(&o.out, OLD).unwrap();
    std::fs::write(tmp_path(&o.out), b"stale tmp").unwrap();
    run(&dir).unwrap();
    assert!(!tmp_path(&o.out).exists());
    let c = open(&o.out);
    assert!(count(&c, "SELECT count(*) FROM entries", []) > 20);
    let jm: String = c
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_ne!(jm, "wal");
}

#[test]
fn quotations_are_dropped_usage_examples_kept() {
    let dir = TempDir::new("quotations");
    let untyped_with_ref =
        serde_json::json!({"text": "An old line.", "ref": "1890, Someone, A Book:"});
    let typed_without_ref = serde_json::json!({"text": "A typed quote.", "type": "quotation"});
    let en = entry("en", "lantern", "noun")
        .sense(
            sense(["A portable light."])
                .example(example("Bring the lantern.").english("unused"))
                .example(example("By the lantern's glow…").quotation("1901, A. Author, Night:"))
                .example(untyped_with_ref.clone())
                .example(typed_without_ref.clone()),
        )
        .translation(fixtures::kaikki::translation("linterna").sense("portable light"))
        .build();
    let es = entry("es", "farol", "noun")
        .sense(
            sense(["lantern"])
                .example(example("Enciende el farol.").english("Light the lantern."))
                .example(example("Bajo el farol…").quotation("1902, Un Autor, Noche:"))
                .example(untyped_with_ref)
                .example(typed_without_ref),
        )
        .build();
    write_lines(&dir, vec![to_line(&en), to_line(&es)]);
    let stats = run(&dir).unwrap();
    assert_eq!(stats.counters["en.examples.quotation_dropped"], 3);
    assert_eq!(stats.counters["es.examples.quotation_dropped"], 3);
    let conn = open(&dir.path().join("dict.db"));
    assert_eq!(
        strings(&conn, "SELECT text FROM examples ORDER BY text", []),
        ["Bring the lantern.", "Enciende el farol."]
    );
    // The counters are recorded in meta.
    for lang in ["en", "es"] {
        assert_eq!(
            meta(&conn, &format!("stats.{lang}.examples.quotation_dropped")).as_deref(),
            Some("3")
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Compact `forms` storage
// ---------------------------------------------------------------------------------------------

#[test]
fn forms_are_stored_grouped_and_read_back_through_dict_core() {
    let c = db();
    let (_, s) = corpus();
    // The flat view has every (form, entry, tag set) row; the table one per (entry, form).
    let flat = count(&c, "SELECT count(*) FROM forms_flat", []);
    assert_eq!(s.counters["forms.flat_rows"], flat as u64);
    assert!(flat > s.rows_of("forms") as i64);
    // cantamos: one stored row with a group of two tag sets.
    assert_eq!(
        count(&c, "SELECT count(*) FROM forms WHERE form = 'cantamos'", []),
        1
    );
    let rows = dict_core::forms::lookup_by_fold(&c, "cantamos").unwrap();
    let tags: Vec<String> = rows.iter().map(|r| r.tags.join(" ")).collect();
    assert_eq!(
        tags,
        [
            "first-person indicative plural present",
            "first-person indicative plural preterite"
        ]
    );
    // form_fold only where it differs; lookups by fold see both spellings.
    assert_eq!(
        count(&c, "SELECT count(*) FROM forms WHERE form_fold = form", []),
        0
    );
    let mut anos: Vec<String> = dict_core::forms::lookup_by_fold(&c, "anos")
        .unwrap()
        .into_iter()
        .map(|r| r.form)
        .collect();
    anos.dedup();
    assert_eq!(anos, ["anos", "años"]);
    assert!(dict_core::forms::exists(&c, "fui").unwrap());
    assert!(!dict_core::forms::exists(&c, "fuí").unwrap());
    // Tag set ids follow the tag order; groups and ords are dense.
    let tagsets = strings(&c, "SELECT tags FROM tagsets ORDER BY id", []);
    let mut sorted = tagsets.clone();
    sorted.sort();
    assert_eq!(tagsets, sorted);
    assert_eq!(
        count(&c, "SELECT max(id) + 1 - count(*) FROM tagsets", []),
        0
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM (SELECT entry_id FROM forms GROUP BY entry_id
             HAVING max(ord) + 1 != count(*) OR min(ord) != 0)",
            []
        ),
        0
    );
    // An entry's inflection table, sorted by tags then form.
    let ir: i64 = count(
        &c,
        "SELECT id FROM entries WHERE lang = 'es' AND word = 'ir' AND pos = 'verb'",
        [],
    );
    let table = dict_core::forms::for_entry(&c, ir).unwrap();
    assert!(table.iter().any(|r| r.form == "voy"));
    let keys: Vec<(String, String)> = table
        .iter()
        .map(|r| (r.tags.join(" "), r.form.clone()))
        .collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
    assert_eq!(
        table.len() as i64,
        count(
            &c,
            "SELECT count(*) FROM forms_flat WHERE entry_id = ?1",
            [ir]
        )
    );
}

// ---------------------------------------------------------------------------------------------
// Chained form_of resolution
// ---------------------------------------------------------------------------------------------

/// A form-only entry with one `form_of` sense.
fn form_of(lang: &str, word: &str, pos: &str, lemma: &str, tags: &[&str]) -> String {
    to_line(
        &entry(lang, word, pos)
            .sense(form_sense("form of", lemma, tags.iter().copied()))
            .build(),
    )
}

fn headword(lang: &str, word: &str, pos: &str) -> String {
    let e = entry(lang, word, pos).sense(sense([format!("gloss of {word}")]));
    let e = if lang == "en" {
        // Kept English headwords need data.
        e.translation(fixtures::kaikki::translation("algo"))
    } else {
        e
    };
    to_line(&e.build())
}

#[test]
fn chained_form_of_links_resolve_up_to_three_hops() {
    let dir = TempDir::new("chains");
    let lines = vec![
        // notados → notado → notar: the tags of `notados` are kept.
        headword("es", "notar", "verb"),
        form_of("es", "notado", "verb", "notar", &["participle", "past"]),
        form_of(
            "es",
            "notados",
            "verb",
            "notado",
            &["masculine", "participle", "plural"],
        ),
        // trasmigrabais → trasmigrar (an alt form) → transmigrar.
        headword("es", "transmigrar", "verb"),
        to_line(
            &entry("es", "trasmigrar", "verb")
                .sense(
                    sense(["alternative form of transmigrar"])
                        .alt_of("transmigrar")
                        .tags(["alternative"]),
                )
                .build(),
        ),
        form_of(
            "es",
            "trasmigrabais",
            "verb",
            "trasmigrar",
            &["imperfect", "indicative", "plural", "second-person"],
        ),
        // Three hops resolve, four do not.
        headword("es", "zeta", "noun"),
        form_of("es", "zz1", "noun", "zeta", &["plural"]),
        form_of("es", "zz2", "noun", "zz1", &["diminutive"]),
        form_of("es", "zz3", "noun", "zz2", &["augmentative"]),
        form_of("es", "zz4", "noun", "zz3", &["rare"]),
        // A cycle, and a dead end.
        form_of("es", "ciclo1", "noun", "ciclo2", &["plural"]),
        form_of("es", "ciclo2", "noun", "ciclo1", &["plural"]),
        form_of("es", "nada1", "noun", "inexistente", &["plural"]),
        // An intermediate form of two lemmas: both are reached.
        headword("es", "mediar", "verb"),
        headword("es", "medir", "verb"),
        to_line(
            &entry("es", "medio", "verb")
                .sense(form_sense("form of", "mediar", ["present"]))
                .sense(form_sense("form of", "medir", ["subjunctive"]))
                .build(),
        ),
        form_of("es", "medios", "verb", "medio", &["plural"]),
        // The intermediate's links with the chain's pos are preferred.
        headword("es", "vlema", "verb"),
        headword("es", "nlema", "noun"),
        form_of("es", "posy", "verb", "vlema", &["gerund"]),
        form_of("es", "posy", "noun", "nlema", &["plural"]),
        form_of("es", "posx", "verb", "posy", &["feminine"]),
        // English too.
        headword("en", "run", "verb"),
        form_of("en", "ran", "verb", "run", &["past"]),
        to_line(
            &entry("en", "rann", "verb")
                .sense(
                    sense(["obsolete spelling of ran"])
                        .alt_of("ran")
                        .tags(["obsolete"]),
                )
                .build(),
        ),
    ];
    write_lines(&dir, lines);
    let s = run(&dir).unwrap();
    let c = open(&dir.path().join("dict.db"));

    assert_eq!(
        lemmas(&c, "notados"),
        ["notar [verb] masculine participle plural"]
    );
    assert_eq!(lemmas(&c, "notado"), ["notar [verb] participle past"]);
    assert_eq!(
        lemmas(&c, "trasmigrabais"),
        ["transmigrar [verb] imperfect indicative plural second-person"]
    );
    assert_eq!(lemmas(&c, "zz3"), ["zeta [noun] augmentative"]);
    assert!(lemmas(&c, "zz4").is_empty());
    assert!(lemmas(&c, "ciclo1").is_empty());
    assert!(lemmas(&c, "nada1").is_empty());
    assert_eq!(
        lemmas(&c, "medios"),
        ["mediar [verb] plural", "medir [verb] plural"]
    );
    assert_eq!(lemmas(&c, "posx"), ["vlema [verb] feminine"]);
    assert_eq!(lemmas(&c, "rann"), ["run [verb] obsolete"]);
    // Form-only words in the chain are still not headwords.
    assert!(entry_keys(&c, "notado").is_empty());

    let n = |k: &str| s.counters.get(k).copied().unwrap_or(0);
    // notados, trasmigrabais, zz2, medios, posx.
    assert_eq!(n("es.links.resolved_hops.2"), 5);
    assert_eq!(n("es.links.resolved_hops.3"), 1);
    assert_eq!(n("es.links.unresolved.too_deep"), 1);
    assert_eq!(n("es.links.unresolved.cycle"), 2);
    assert_eq!(n("es.links.unresolved.dead_end"), 1);
    assert_eq!(n("es.links.unresolved_lemma"), 4);
    assert_eq!(n("en.links.resolved_hops.2"), 1);
    assert_eq!(n("en.links.resolved_hops.1"), 1);
    assert_eq!(
        meta(&c, "stats.es.links.resolved_hops.3").as_deref(),
        Some("1")
    );
}

// ---------------------------------------------------------------------------------------------
// kaikki `name` ↔ OEWN `n`
// ---------------------------------------------------------------------------------------------

#[test]
fn proper_nouns_match_oewn_nouns() {
    use fixtures::wordnet::{lexicon, synset};
    let dir = TempDir::new("names");
    let xml = lexicon()
        .synset(
            synset(1, 'n')
                .member("Paris")
                .member("City of Light")
                .definition("the capital of France"),
        )
        .synset(
            synset(2, 'n')
                .member("Lent")
                .member("Lententide")
                .definition("a period of fasting"),
        )
        .synset(
            synset(3, 'n')
                .member("Andes")
                .member("Andes Mountains")
                .definition("a mountain range"),
        )
        .build();
    write_xml_gz(&xml, &dir.path().join(oewn_file())).unwrap();
    let lines = vec![
        // No Wiktionary data: kept because OEWN has Paris as a noun.
        to_line(
            &entry("en", "Paris", "name")
                .sense(sense(["The capital city of France."]))
                .build(),
        ),
        // A kept noun of the same word wins: the bare `name` entry is dropped with its forms.
        to_line(
            &entry("en", "Lent", "name")
                .sense(sense(["A period of fasting before Easter."]))
                .form("Lents", ["plural"])
                .build(),
        ),
        to_line(
            &entry("en", "Lent", "noun")
                .sense(sense(["The season of Lent."]))
                .translation(fixtures::kaikki::translation("Cuaresma"))
                .build(),
        ),
        // Kept for its translation; OEWN relations attach to it.
        to_line(
            &entry("en", "Andes", "name")
                .sense(sense(["A mountain range."]))
                .translation(fixtures::kaikki::translation("Andes"))
                .build(),
        ),
    ];
    write_lines(&dir, lines);
    let s = run(&dir).unwrap();
    let c = open(&dir.path().join("dict.db"));

    assert_eq!(en_keys(&c, "Paris"), ["name 0"]);
    assert_eq!(
        glosses(&c, "Paris", "name"),
        ["The capital city of France."]
    );
    assert_eq!(
        relations(&c, "Paris", "name"),
        ["syn City of Light@-|the capital of France|oewn"]
    );
    assert_eq!(en_keys(&c, "Lent"), ["noun 0"]);
    assert_eq!(
        relations(&c, "Lent", "noun"),
        ["syn Lententide@-|a period of fasting|oewn"]
    );
    assert!(lemmas(&c, "Lents").is_empty());
    assert_eq!(en_keys(&c, "Andes"), ["name 0"]);
    assert_eq!(
        relations(&c, "Andes", "name"),
        ["syn Andes Mountains@-|a mountain range|oewn"]
    );
    // The other synset members still get OEWN-only entries.
    assert_eq!(en_keys(&c, "City of Light"), ["noun 0"]);
    let c_ = &s.counters;
    assert_eq!(c_["en.kept.oewn_name"], 2);
    assert_eq!(c_["en.dropped.name_noun_kept"], 1);
    assert_eq!(c_["en.oewn.attached_name"], 2);
    assert_eq!(c_["forms.on_dropped_entry"], 1);
    // City of Light, Lententide, Andes Mountains.
    assert_eq!(c_["en.entries.oewn_only"], 3);
    assert_eq!(c_["en.entries.total"], 6);
}
