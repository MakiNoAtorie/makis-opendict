//! `cargo run --release -p xtask -- smoke` (a debug `cargo xtask smoke` works but is slow): an
//! opt-in end-to-end check on a 1% sample of the real dumps (SPEC "Testing"). It is not part of
//! `xtask ci`, because it needs the downloaded dumps.
//!
//! 1. Stream `kaikki-es-en.jsonl.gz` and keep every 100th line (never loaded whole).
//! 2. Copy the OEWN file and, when present, the Moby Thesaurus file as is, and write a
//!    manifest that matches the copied files.
//! 3. `importer::import` into `target/smoke/dict.db`.
//! 4. Open it with `Dict` and check lookups that survive sampling: both languages have
//!    entries, headwords picked from the sample itself are found, and an English entry that
//!    carries WordNet synonyms shows them (and one with Moby synonyms, when Moby was copied).

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use dict_core::{Dict, Direction, Lang, RelationGroup, RelationKind, RelationSource, RelationView};
use flate2::Compression;
use flate2::bufread::MultiGzDecoder;
use flate2::write::GzEncoder;
use importer::ImportOptions;
use serde_json::Value;
use sha2::{Digest, Sha256};
use updater::{FileEntry, Manifest};

/// The first row of `sql` mapped by `map`, as `Result<Option<T>>`: `None` only when there is no
/// row. A SQL error (a renamed column, a missing table) is an error naming `what`, never
/// "nothing found". (A macro, because xtask has no `rusqlite` dependency to name the types.)
macro_rules! first_row {
    ($conn:expr, $sql:expr, $what:expr, $map:expr $(,)?) => {{
        let res = (|| {
            let mut stmt = $conn.prepare($sql)?;
            let mut rows = stmt.query_map([], $map)?;
            let first = rows.next().transpose();
            first
        })();
        res.with_context(|| format!("querying the sample for {}", $what))
    }};
}

/// Headword candidates kept per language. Not every one has to survive the import.
const MAX_CANDIDATES: usize = 20;
/// Lines between progress messages while sampling.
const PROGRESS_LINES: u64 = 1_000_000;

#[derive(Args)]
pub struct SmokeArgs {
    /// Directory with the real dumps (default: data/raw in the workspace).
    #[arg(long)]
    raw: Option<PathBuf>,
    /// Keep every Nth kaikki line (default 100, i.e. 1%).
    #[arg(long, default_value_t = 100)]
    every: u64,
    /// Scratch directory for the sample and the DB (default: target/smoke in the workspace).
    #[arg(long)]
    out: Option<PathBuf>,
}

/// What [`sample_gz`] read and kept.
#[derive(Debug, Default, PartialEq, Eq)]
struct SampleStats {
    lines_read: u64,
    lines_kept: u64,
}

/// Headwords seen in the sample that a lookup must find: kaikki entries with a plain
/// single-word headword, at least one gloss and no form-of/alt-of senses.
#[derive(Debug, Default)]
struct Candidates {
    es: Vec<String>,
    en: Vec<String>,
}

impl Candidates {
    fn offer(&mut self, line: &[u8]) {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let list = match v["lang_code"].as_str() {
            Some("es") => &mut self.es,
            Some("en") => &mut self.en,
            _ => return,
        };
        let Some(word) = v["word"].as_str() else {
            return;
        };
        if list.len() >= MAX_CANDIDATES
            || word.is_empty()
            || !word.chars().all(char::is_alphabetic)
            || list.iter().any(|w| w == word)
        {
            return;
        }
        let Some(senses) = v["senses"].as_array() else {
            return;
        };
        let has_gloss = senses
            .iter()
            .any(|s| s["glosses"].as_array().is_some_and(|g| !g.is_empty()));
        let is_link = senses
            .iter()
            .any(|s| s.get("form_of").is_some() || s.get("alt_of").is_some());
        if has_gloss && !is_link {
            list.push(word.to_owned());
        }
    }
}

/// Streams the gzip `src` and writes every `every`th line (the 1st, the `every+1`th, ...) to
/// the gzip `dst`, calling `on_kept` with each kept line. A truncated or corrupt `src` is an
/// error, never a short sample.
fn sample_gz(
    src: &Path,
    dst: &Path,
    every: u64,
    mut on_kept: impl FnMut(&[u8]),
    mut progress: impl FnMut(u64),
) -> Result<SampleStats> {
    ensure!(every > 0, "--every must be at least 1");
    let file = File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let mut reader = BufReader::new(MultiGzDecoder::new(BufReader::new(file)));
    let out = File::create(dst).with_context(|| format!("creating {}", dst.display()))?;
    let mut writer = GzEncoder::new(BufWriter::new(out), Compression::fast());
    let mut stats = SampleStats::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader
            .read_until(b'\n', &mut line)
            .with_context(|| format!("reading {} (truncated or corrupt?)", src.display()))?;
        if n == 0 {
            break;
        }
        if stats.lines_read % every == 0 {
            if line.last() != Some(&b'\n') {
                line.push(b'\n');
            }
            writer.write_all(&line)?;
            on_kept(&line);
            stats.lines_kept += 1;
        }
        stats.lines_read += 1;
        if stats.lines_read % PROGRESS_LINES == 0 {
            progress(stats.lines_read);
        }
    }
    writer
        .finish()
        .and_then(|mut w| w.flush())
        .with_context(|| format!("writing {}", dst.display()))?;
    Ok(stats)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 (lowercase hex) and size of a file, read in chunks.
fn digest(path: &Path) -> Result<(String, u64)> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        hasher.update(buf);
        let n = buf.len();
        total += n as u64;
        reader.consume(n);
    }
    Ok((hex(&hasher.finalize()), total))
}

/// The manifest entry for `id` in the real manifest, if there is one; otherwise a bare one.
/// Either way the stored-file fields describe the sampled file at `path`.
fn manifest_entry(
    real: &Manifest,
    id: &str,
    file: &str,
    path: &Path,
    lines: Option<(u64, u64)>,
) -> Result<FileEntry> {
    let (sha256, bytes) = digest(path)?;
    let mut entry = match real.files.iter().find(|f| f.id == id) {
        Some(f) => f.clone(),
        None => FileEntry {
            id: id.into(),
            url: "smoke".into(),
            file: file.into(),
            fetched_at_unix: 0,
            last_modified: None,
            upstream_sha256: sha256.clone(),
            upstream_bytes: bytes,
            sha256: String::new(),
            bytes: 0,
            filter: None,
            lines_read: None,
            lines_kept: None,
            parse_errors: None,
            translations_dropped: None,
        },
    };
    entry.sha256 = sha256;
    entry.bytes = bytes;
    if let Some((read, kept)) = lines {
        entry.lines_read = Some(read);
        entry.lines_kept = Some(kept);
    }
    Ok(entry)
}

pub fn run(root: &Path, args: &SmokeArgs) -> Result<()> {
    let raw = args.raw.clone().unwrap_or_else(|| root.join("data/raw"));
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/smoke"));
    let kaikki = importer::sources::source(importer::sources::KAIKKI_ID);
    let oewn = importer::sources::source(importer::sources::OEWN_ID);
    let kaikki_src = raw.join(&kaikki.file);
    let oewn_src = raw.join(&oewn.file);
    let moby = importer::sources::source(importer::sources::MOBY_ID);
    // Optional, like in the importer: without it the sample has no Moby rows.
    let moby_src = Some(raw.join(&moby.file)).filter(|p| p.is_file());
    for p in [&kaikki_src, &oewn_src] {
        if !p.is_file() {
            bail!(
                "{} not found; the smoke test needs the real dumps in {} (run `cargo xtask fetch`, or pass --raw <dir>)",
                p.display(),
                raw.display()
            );
        }
    }

    let sample_dir = out.join("raw");
    let db_path = out.join("dict.db");
    // `out` is cleared below: it must not hold (or be) the real dumps.
    let raw_abs = std::path::absolute(&raw).unwrap_or_else(|_| raw.clone());
    let out_abs = std::path::absolute(&out).unwrap_or_else(|_| out.clone());
    ensure!(
        !raw_abs.starts_with(&out_abs),
        "--out {} contains the dumps in {}; pick a scratch directory",
        out.display(),
        raw.display()
    );
    if out.exists() {
        fs::remove_dir_all(&out).with_context(|| format!("clearing {}", out.display()))?;
    }
    fs::create_dir_all(&sample_dir)
        .with_context(|| format!("creating {}", sample_dir.display()))?;

    eprintln!(
        "==> sampling every {}th line of {}",
        args.every,
        kaikki_src.display()
    );
    let started = Instant::now();
    let kaikki_dst = sample_dir.join(&kaikki.file);
    let mut candidates = Candidates::default();
    let stats = sample_gz(
        &kaikki_src,
        &kaikki_dst,
        args.every,
        |line| candidates.offer(line),
        |n| eprintln!("    {n} lines read"),
    )?;
    ensure!(
        stats.lines_kept > 0,
        "{} has no lines",
        kaikki_src.display()
    );
    eprintln!(
        "    kept {} of {} lines in {:.1}s",
        stats.lines_kept,
        stats.lines_read,
        started.elapsed().as_secs_f64()
    );
    let oewn_dst = sample_dir.join(&oewn.file);
    fs::copy(&oewn_src, &oewn_dst)
        .with_context(|| format!("copying {} to {}", oewn_src.display(), oewn_dst.display()))?;
    let moby_dst = sample_dir.join(&moby.file);
    if let Some(src) = &moby_src {
        fs::copy(src, &moby_dst)
            .with_context(|| format!("copying {} to {}", src.display(), moby_dst.display()))?;
    }

    let real = Manifest::load(&raw.join("manifest.toml")).unwrap_or_default();
    let mut manifest = Manifest::default();
    manifest.upsert(manifest_entry(
        &real,
        &kaikki.id,
        &kaikki.file,
        &kaikki_dst,
        Some((stats.lines_read, stats.lines_kept)),
    )?);
    manifest.upsert(manifest_entry(
        &real, &oewn.id, &oewn.file, &oewn_dst, None,
    )?);
    if moby_src.is_some() {
        manifest.upsert(manifest_entry(
            &real, &moby.id, &moby.file, &moby_dst, None,
        )?);
    }
    manifest.save(&sample_dir.join("manifest.toml"))?;

    eprintln!("==> importing into {}", db_path.display());
    let started = Instant::now();
    let opts = ImportOptions {
        data_dir: sample_dir,
        out: db_path.clone(),
        built_at: None,
    };
    let import_stats = importer::import(&opts, &mut |_| {}, &AtomicBool::new(false))
        .context("importing the sample")?;
    eprintln!(
        "    {} lines imported in {:.1}s",
        import_stats.lines_read,
        started.elapsed().as_secs_f64()
    );

    eprintln!("==> checking lookups");
    let dict = Dict::open(&db_path).with_context(|| format!("opening {}", db_path.display()))?;
    let report = check(&dict, &candidates, moby_src.is_some())?;
    for line in &report {
        eprintln!("    ok: {line}");
    }
    println!(
        "smoke passed: {} lines sampled, {} checks, {}",
        stats.lines_kept,
        report.len(),
        db_path.display()
    );
    Ok(())
}

/// The lookups, in order; returns one description per passed check.
/// `moby`: the Moby file was copied, so some entry must show Moby synonyms.
fn check(dict: &Dict, candidates: &Candidates, moby: bool) -> Result<Vec<String>> {
    let mut passed = Vec::new();
    let conn = dict.connection();

    for lang in [Lang::Es, Lang::En] {
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM entries WHERE lang = ?1",
            [lang.as_str()],
            |r| r.get(0),
        )?;
        ensure!(n > 0, "the imported sample has no {lang} entries");
        passed.push(format!("{n} {lang} entries"));
    }

    for (lang, dir, words) in [
        (Lang::Es, Direction::EsEn, &candidates.es),
        (Lang::En, Direction::EnEs, &candidates.en),
    ] {
        ensure!(
            !words.is_empty(),
            "no usable {lang} headword in the sample to look up"
        );
        // Picked from the sample itself, so it is in the import unless the importer dropped it;
        // one survivor out of up to MAX_CANDIDATES is enough.
        let mut found = None;
        for word in words {
            let res = dict.lookup(word, dir)?;
            if let Some(hit) = res
                .hits
                .iter()
                .find(|h| h.entry.lang == lang && h.entry.word == *word)
            {
                found = Some((word, hit.entry.id));
                break;
            }
        }
        let Some((word, id)) = found else {
            bail!(
                "none of the {} sampled {lang} headwords was found by lookup ({})",
                words.len(),
                words.join(", ")
            );
        };
        let entry = dict.entry(id)?;
        ensure!(!entry.senses.is_empty(), "entry `{word}` has no senses");
        passed.push(format!(
            "{dir:?} lookup `{word}` finds its entry with {} sense(s)",
            entry.senses.len()
        ));
    }

    let oewn: Option<(i64, String)> = first_row!(
        conn,
        "SELECT e.id, e.word FROM relations r JOIN entries e ON e.id = r.entry_id
         WHERE r.source = 'oewn' AND r.kind = 'syn' AND e.lang = 'en'
         ORDER BY e.id LIMIT 1",
        "WordNet synonyms",
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let Some((id, word)) = oewn else {
        bail!("no English entry in the sample has WordNet synonyms (is the OEWN file empty?)");
    };
    let res = dict.lookup(&word, Direction::Synonyms)?;
    let hit = res
        .hits
        .iter()
        .find(|h| h.entry.id.0 == id)
        .with_context(|| format!("Synonyms lookup `{word}` does not find entry {id}"))?;
    let entry = dict.entry(hit.entry.id)?;
    let shows = |groups: &[RelationGroup], kind: RelationKind, source: Option<RelationSource>| {
        groups.iter().filter_map(|g| g.tier(kind)).any(|t| {
            t.terms
                .iter()
                .any(|r| r.kind == kind && source.is_none_or(|s| r.source == s))
        })
    };
    // Both views show them: the ES/EN directions' Basic view keeps OEWN synonyms.
    for view in [RelationView::Basic, RelationView::Full] {
        ensure!(
            shows(
                &entry.relation_groups_in(view),
                RelationKind::Synonym,
                Some(RelationSource::Oewn)
            ),
            "entry `{word}` shows no WordNet synonyms in the {view:?} view"
        );
    }
    passed.push(format!("Synonyms lookup `{word}` shows WordNet synonyms"));

    // The Synonyms view's other kinds (SPEC "Synonyms view"): OEWN is copied whole, so a
    // current importer gives sample entries `broader` rows. Checked when the sample has any;
    // an importer from before checkpoint 8 writes none.
    // Only "no rows" means "not checked"; a real SQL error fails the smoke test.
    let extra: Option<(i64, String, String)> = first_row!(
        conn,
        "SELECT e.id, e.word, r.kind FROM relations r JOIN entries e ON e.id = r.entry_id
         WHERE r.kind NOT IN ('syn', 'ant') ORDER BY r.entry_id, r.ord LIMIT 1",
        "non-synonym relations",
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    match extra {
        Some((id, word, kind)) => {
            let kind = RelationKind::from_db(&kind)
                .with_context(|| format!("unknown relation kind `{kind}` in the sample"))?;
            let entry = dict.entry(dict_core::EntryId(id))?;
            ensure!(
                shows(&entry.relation_groups, kind, None),
                "entry `{word}` does not show its `{}` relations",
                kind.as_str()
            );
            ensure!(
                !shows(&entry.relation_groups_in(RelationView::Basic), kind, None),
                "entry `{word}` shows `{}` relations outside the Synonyms view",
                kind.as_str()
            );
            passed.push(format!(
                "entry `{word}` shows its {} relations in the Synonyms view only",
                kind.label()
            ));
        }
        None => passed.push("no relations beyond syn/ant in the sample (not checked)".into()),
    }

    // Moby keeps its headwords' entries (SPEC keep rule), so a sample with the Moby file has
    // Moby rows. Checked on the entry with the most senses among those that have any.
    if moby {
        let row: Option<(i64, String)> = first_row!(
            conn,
            "SELECT e.id, e.word FROM entries e
             WHERE e.lang = 'en'
               AND EXISTS (SELECT 1 FROM relations r WHERE r.entry_id = e.id AND r.source = 'moby')
             ORDER BY e.n_senses DESC, e.id LIMIT 1",
            "Moby Thesaurus rows",
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let Some((id, word)) = row else {
            bail!("no English entry in the sample has Moby Thesaurus rows");
        };
        let entry = dict.entry(dict_core::EntryId(id))?;
        ensure!(
            shows(
                &entry.relation_groups,
                RelationKind::Synonym,
                Some(RelationSource::Moby)
            ),
            "entry `{word}` does not show its Moby synonyms"
        );
        passed.push(format!("entry `{word}` shows Moby Thesaurus synonyms"));
    }
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A scratch dir under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("xtask-smoke-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_gz(path: &Path, text: &str) {
        let mut enc = GzEncoder::new(File::create(path).unwrap(), Compression::fast());
        enc.write_all(text.as_bytes()).unwrap();
        enc.finish().unwrap();
    }

    fn read_gz(path: &Path) -> String {
        let mut s = String::new();
        MultiGzDecoder::new(BufReader::new(File::open(path).unwrap()))
            .read_to_string(&mut s)
            .unwrap();
        s
    }

    #[test]
    fn keeps_every_nth_line() {
        let dir = Scratch::new("nth");
        let text: String = (0..250).map(|i| format!("line {i}\n")).collect();
        write_gz(&dir.0.join("in.gz"), &text);
        let mut kept = Vec::new();
        let stats = sample_gz(
            &dir.0.join("in.gz"),
            &dir.0.join("out.gz"),
            100,
            |l| kept.push(String::from_utf8(l.to_vec()).unwrap()),
            |_| {},
        )
        .unwrap();
        assert_eq!(
            stats,
            SampleStats {
                lines_read: 250,
                lines_kept: 3
            }
        );
        assert_eq!(kept, ["line 0\n", "line 100\n", "line 200\n"]);
        assert_eq!(
            read_gz(&dir.0.join("out.gz")),
            "line 0\nline 100\nline 200\n"
        );
    }

    #[test]
    fn last_line_without_newline_is_terminated() {
        let dir = Scratch::new("nonl");
        write_gz(&dir.0.join("in.gz"), "a\nb");
        let stats = sample_gz(
            &dir.0.join("in.gz"),
            &dir.0.join("out.gz"),
            1,
            |_| {},
            |_| {},
        )
        .unwrap();
        assert_eq!(stats.lines_kept, 2);
        assert_eq!(read_gz(&dir.0.join("out.gz")), "a\nb\n");
    }

    #[test]
    fn first_row_distinguishes_no_rows_from_sql_errors() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(a INTEGER); INSERT INTO t VALUES (7);")
            .unwrap();
        let some: Option<i64> = first_row!(&conn, "SELECT a FROM t", "t", |r| r.get(0)).unwrap();
        assert_eq!(some, Some(7));
        let none: Option<i64> =
            first_row!(&conn, "SELECT a FROM t WHERE a > 100", "t", |r| r.get(0)).unwrap();
        assert_eq!(none, None);
        let err = first_row!(&conn, "SELECT nope FROM t", "relations", |r| r
            .get::<_, i64>(0))
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("querying the sample for relations"),
            "{err:#}"
        );
        let err = first_row!(&conn, "SELECT a FROM missing_table", "relations", |r| r
            .get::<_, i64>(0))
        .unwrap_err();
        assert!(format!("{err:#}").contains("missing_table"), "{err:#}");
    }

    #[test]
    fn truncated_input_is_an_error() {
        let dir = Scratch::new("trunc");
        let text: String = (0..20_000).map(|i| format!("line number {i}\n")).collect();
        write_gz(&dir.0.join("in.gz"), &text);
        let bytes = fs::read(dir.0.join("in.gz")).unwrap();
        fs::write(dir.0.join("cut.gz"), &bytes[..bytes.len() / 2]).unwrap();
        let err = sample_gz(
            &dir.0.join("cut.gz"),
            &dir.0.join("out.gz"),
            100,
            |_| {},
            |_| {},
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("truncated or corrupt"),
            "{err:#}"
        );
    }

    #[test]
    fn candidates_skip_links_and_multiword() {
        let mut c = Candidates::default();
        let line = |word: &str, extra: &str| {
            format!(r#"{{"word":"{word}","lang_code":"es","senses":[{{"glosses":["g"]{extra}}}]}}"#)
        };
        c.offer(line("perro", "").as_bytes());
        c.offer(line("perros", r#","form_of":[{"word":"perro"}]"#).as_bytes());
        c.offer(line("a b", "").as_bytes());
        c.offer(br#"{"word":"nogloss","lang_code":"es","senses":[{}]}"#);
        c.offer(b"not json");
        assert_eq!(c.es, ["perro"]);
        assert!(c.en.is_empty());
    }

    #[test]
    fn out_must_not_contain_the_dumps() {
        let dir = Scratch::new("outraw");
        let raw = dir.0.join("raw");
        fs::create_dir_all(&raw).unwrap();
        for f in [
            importer::sources::source(importer::sources::KAIKKI_ID).file,
            importer::sources::source(importer::sources::OEWN_ID).file,
        ] {
            fs::write(raw.join(f), b"real dump").unwrap();
        }
        for out in [raw.clone(), dir.0.clone()] {
            let args = SmokeArgs {
                raw: Some(raw.clone()),
                every: 100,
                out: Some(out),
            };
            let err = run(&dir.0, &args).unwrap_err();
            assert!(format!("{err:#}").contains("contains the dumps"), "{err:#}");
        }
        assert_eq!(fs::read_dir(&raw).unwrap().count(), 2, "the dumps are kept");
    }

    #[test]
    fn missing_raw_dir_is_a_clear_error() {
        let dir = Scratch::new("missing");
        let args = SmokeArgs {
            raw: Some(dir.0.join("nope")),
            every: 100,
            out: Some(dir.0.join("out")),
        };
        let err = run(&dir.0, &args).unwrap_err();
        assert!(
            format!("{err:#}").contains("needs the real dumps"),
            "{err:#}"
        );
    }

    /// The whole flow on generated fixtures (every line kept).
    #[test]
    fn end_to_end_on_fixtures() {
        let dir = Scratch::new("e2e");
        let raw = dir.0.join("raw");
        fs::create_dir_all(&raw).unwrap();
        fixtures::kaikki::write_jsonl_gz(
            fixtures::kaikki::fixture_lines(Some((500, 1))),
            &raw.join(importer::sources::source(importer::sources::KAIKKI_ID).file),
        )
        .unwrap();
        fixtures::wordnet::write_xml_gz(
            &fixtures::wordnet::oewn_corpus(),
            &raw.join(importer::sources::source(importer::sources::OEWN_ID).file),
        )
        .unwrap();
        let args = SmokeArgs {
            raw: Some(raw.clone()),
            every: 1,
            out: Some(dir.0.join("out")),
        };
        run(&dir.0, &args).unwrap();
        assert!(dir.0.join("out/dict.db").is_file());
        let m = Manifest::load(&dir.0.join("out/raw/manifest.toml")).unwrap();
        assert_eq!(m.files.len(), 2);

        // With the Moby file: copied, in the manifest, and its rows checked.
        let moby = importer::sources::source(importer::sources::MOBY_ID);
        fixtures::moby::write_moby(
            &fixtures::moby::line("happy", &["merry", "jolly"]),
            &raw.join(&moby.file),
        )
        .unwrap();
        run(&dir.0, &args).unwrap();
        assert!(dir.0.join("out/raw").join(&moby.file).is_file());
        let m = Manifest::load(&dir.0.join("out/raw/manifest.toml")).unwrap();
        assert_eq!(m.files.len(), 3);
        let d = Dict::open(dir.0.join("out/dict.db")).unwrap();
        let n: i64 = d
            .connection()
            .query_row(
                "SELECT count(*) FROM relations WHERE source = 'moby'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(n > 0);
    }
}
