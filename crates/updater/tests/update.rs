//! `build_update` and `swap_in` end to end, against a tiny local HTTP server (no real network).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use updater::{Error, Progress, Sources, Stage, UpdateOptions, build_update, swap_in};

// ---------------------------------------------------------------------------------------------
// Test server
// ---------------------------------------------------------------------------------------------

/// What the server answers for a path.
#[derive(Clone)]
enum Reply {
    /// 200 with `body`. `content_length`: `Some(n)` sends that header (even if it is a lie),
    /// `None` sends none (the body then ends when the connection closes). With `stall`, only
    /// the first `stall.0` bytes are sent, then `stall.1` is set and the connection hangs for
    /// a while.
    Body {
        body: Arc<Vec<u8>>,
        content_length: Option<u64>,
        stall: Option<(usize, Arc<AtomicBool>)>,
    },
    Status(u16),
    /// 302 to another path on the same server.
    Redirect(&'static str),
}

fn ok(body: &Arc<Vec<u8>>) -> Reply {
    Reply::Body {
        body: Arc::clone(body),
        content_length: Some(body.len() as u64),
        stall: None,
    }
}

/// Serves `routes` on 127.0.0.1 (one thread per connection) and returns the base URL.
fn serve(routes: Vec<(&'static str, Reply)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Arc::new(routes);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let routes = Arc::clone(&routes);
            thread::spawn(move || {
                let _ = handle(stream, &routes);
            });
        }
    });
    base
}

fn handle(mut stream: TcpStream, routes: &[(&'static str, Reply)]) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
    }
    let path = request_line.split_whitespace().nth(1).unwrap_or("/");
    let reply = routes
        .iter()
        .find(|(p, _)| *p == path)
        .map_or(Reply::Status(404), |(_, r)| r.clone());
    match reply {
        Reply::Status(code) => write!(
            stream,
            "HTTP/1.1 {code} Nope\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )?,
        Reply::Redirect(to) => write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )?,
        Reply::Body {
            body,
            content_length,
            stall,
        } => {
            write!(stream, "HTTP/1.1 200 OK\r\n")?;
            write!(stream, "Last-Modified: Mon, 01 Jan 2024 00:00:00 GMT\r\n")?;
            if let Some(n) = content_length {
                write!(stream, "Content-Length: {n}\r\n")?;
            }
            write!(stream, "Connection: close\r\n\r\n")?;
            match stall {
                Some((n, stalled)) => {
                    stream.write_all(&body[..n])?;
                    stream.flush()?;
                    stalled.store(true, Ordering::Relaxed);
                    thread::sleep(Duration::from_secs(10));
                }
                None => stream.write_all(&body)?,
            }
        }
    }
    stream.flush()
}

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// A fresh scratch dir under the target dir.
fn scratch(tag: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updater-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// The kaikki and OEWN dumps, as served.
type Dumps = (Arc<Vec<u8>>, Arc<Vec<u8>>);

/// The fixture kaikki dump and OEWN XML (both gzip), built once.
fn dumps() -> &'static Dumps {
    static DUMPS: OnceLock<Dumps> = OnceLock::new();
    DUMPS.get_or_init(|| {
        let dir = scratch("dumps");
        let kaikki = dir.join("k.gz");
        fixtures::kaikki::write_jsonl_gz(fixtures::kaikki::fixture_lines(None), &kaikki).unwrap();
        let oewn = dir.join("o.xml.gz");
        fixtures::wordnet::write_xml_gz(&fixtures::wordnet::oewn_corpus(), &oewn).unwrap();
        let out = (
            Arc::new(fs::read(&kaikki).unwrap()),
            Arc::new(fs::read(&oewn).unwrap()),
        );
        fs::remove_dir_all(&dir).unwrap();
        out
    })
}

/// The embedded sources, pointed at `base/kaikki` and `base/oewn`.
fn sources(base: &str) -> Sources {
    let mut s = Sources::embedded();
    for src in &mut s.sources {
        src.url = match src.id.as_str() {
            "kaikki-raw" => format!("{base}/kaikki"),
            "oewn" => format!("{base}/oewn"),
            other => panic!("unexpected source {other}"),
        };
    }
    s
}

fn options(dir: &Path, base: &str) -> UpdateOptions {
    UpdateOptions::in_data_dir(dir, sources(base))
}

/// After a failed or cancelled run: nothing of the run is left.
fn assert_clean(opts: &UpdateOptions) {
    assert!(!opts.staging.exists(), "staging left behind");
    assert!(
        !importer::tmp_path(&opts.staging).exists(),
        "staging .tmp left behind"
    );
    assert!(!opts.work_dir.exists(), "work dir left behind");
}

fn run(opts: &UpdateOptions) -> (Result<updater::UpdateOutcome, Error>, Vec<Progress>) {
    let mut seen = Vec::new();
    let res = build_update(opts, &mut |p| seen.push(p), &AtomicBool::new(false));
    (res, seen)
}

// ---------------------------------------------------------------------------------------------
// build_update
// ---------------------------------------------------------------------------------------------

#[test]
fn end_to_end_builds_a_db_with_provenance() {
    let (kaikki, oewn) = dumps();
    // OEWN goes through a redirect, like a GitHub release asset.
    let base = serve(vec![
        ("/kaikki", ok(kaikki)),
        ("/oewn", Reply::Redirect("/oewn-asset")),
        ("/oewn-asset", ok(oewn)),
    ]);
    let dir = scratch("e2e");
    let opts = options(&dir, &base);
    let (res, seen) = run(&opts);
    let outcome = res.unwrap();
    assert_eq!(outcome.staging, opts.staging);
    assert!(outcome.import_stats.rows_of("entries") > 0);

    // Downloads and manifest are gone, the DB is there.
    assert!(!opts.work_dir.exists());
    assert!(!importer::tmp_path(&opts.staging).exists());
    let dict = dict_core::Dict::open(&opts.staging).unwrap();
    let meta = dict.meta();
    assert_eq!(
        meta.get("source.kaikki-raw.fetched_url"),
        Some(format!("{base}/kaikki").as_str())
    );
    assert_eq!(meta.get("source.kaikki-raw.manifest"), Some("present"));
    assert_eq!(meta.get("source.kaikki-raw.filter"), Some("kaikki-es-en"));
    assert_eq!(
        meta.get("source.kaikki-raw.upstream_bytes"),
        Some(kaikki.len().to_string().as_str())
    );
    assert_eq!(
        meta.get("source.oewn.upstream_bytes"),
        Some(oewn.len().to_string().as_str())
    );
    assert_eq!(
        meta.get("source.oewn.last_modified"),
        Some("Mon, 01 Jan 2024 00:00:00 GMT")
    );
    assert!(meta.get("source.kaikki-raw.lines_kept").is_some());

    // Progress: download, import, cleanup, in that order; the fraction never goes back.
    let rank = |p: &Progress| match p.stage {
        Stage::Download { .. } => 0,
        Stage::Import(_) => 1,
        Stage::Cleanup => 2,
    };
    assert!(seen.windows(2).all(|w| rank(&w[0]) <= rank(&w[1])));
    assert!(seen.windows(2).all(|w| w[0].fraction <= w[1].fraction));
    assert!(seen.iter().any(|p| matches!(p.stage, Stage::Import(_))));
    let last = seen.last().unwrap();
    assert_eq!(last.stage, Stage::Cleanup);
    assert_eq!(last.fraction, 1.0);
    let Some(Stage::Download {
        index,
        count,
        bytes_total,
        ..
    }) = seen
        .iter()
        .rev()
        .map(|p| p.stage.clone())
        .find(|s| matches!(s, Stage::Download { .. }))
    else {
        panic!("no download progress");
    };
    assert_eq!((index, count), (1, 2));
    assert_eq!(bytes_total, Some(oewn.len() as u64));

    drop(dict);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cancel_during_a_stalled_download_is_prompt_and_clean() {
    let (kaikki, oewn) = dumps();
    let stalled = Arc::new(AtomicBool::new(false));
    let base = serve(vec![
        (
            "/kaikki",
            Reply::Body {
                body: Arc::clone(kaikki),
                content_length: Some(kaikki.len() as u64),
                stall: Some((kaikki.len() / 2, Arc::clone(&stalled))),
            },
        ),
        ("/oewn", ok(oewn)),
    ]);
    let dir = scratch("cancel-dl");
    let opts = options(&dir, &base);
    let cancel = Arc::new(AtomicBool::new(false));
    // Cancel only once the server has sent its part and hangs, so the cancel really has to
    // interrupt a stalled read (and a bit later, so the client is blocked in it).
    let setter = {
        let cancel = Arc::clone(&cancel);
        let stalled = Arc::clone(&stalled);
        thread::spawn(move || {
            let start = Instant::now();
            while !stalled.load(Ordering::Relaxed) {
                assert!(start.elapsed() < Duration::from_secs(10), "never stalled");
                thread::sleep(Duration::from_millis(10));
            }
            thread::sleep(Duration::from_millis(200));
            cancel.store(true, Ordering::Relaxed);
            Instant::now()
        })
    };
    let res = build_update(&opts, &mut |_| {}, &cancel);
    let returned = Instant::now();
    let cancelled_at = setter.join().unwrap();
    assert!(stalled.load(Ordering::Relaxed));
    assert!(matches!(res, Err(Error::Cancelled)), "{res:?}");
    assert!(
        returned.duration_since(cancelled_at) < Duration::from_secs(2),
        "cancel took {:?}",
        returned.duration_since(cancelled_at)
    );
    assert_clean(&opts);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cancel_during_import_is_clean() {
    let (kaikki, oewn) = dumps();
    let base = serve(vec![("/kaikki", ok(kaikki)), ("/oewn", ok(oewn))]);
    let dir = scratch("cancel-import");
    let opts = options(&dir, &base);
    let cancel = AtomicBool::new(false);
    let res = build_update(
        &opts,
        &mut |p| {
            if matches!(p.stage, Stage::Import(_)) {
                cancel.store(true, Ordering::Relaxed);
            }
        },
        &cancel,
    );
    assert!(matches!(res, Err(Error::Cancelled)), "{res:?}");
    assert_clean(&opts);
    fs::remove_dir_all(&dir).unwrap();
}

/// Where a test cancels: the first progress report that matches.
type CancelPoint = (&'static str, fn(&Progress) -> bool);
type Matcher = Box<dyn Fn(&Progress) -> bool>;

/// A cancel at every stage of the pipeline leaves nothing behind, and the live DB next to
/// the staging file is untouched: at the start and the end of the filtered kaikki download
/// (the end is after the whole filter ran), during the OEWN download, and at each import
/// phase (WordNet, reading, resolving, writing, indexes, full-text index, ANALYZE, VACUUM,
/// the final rename).
#[test]
fn cancel_at_every_stage_is_clean() {
    use importer::Phase;
    let (kaikki, oewn) = dumps();
    let base = serve(vec![("/kaikki", ok(kaikki)), ("/oewn", ok(oewn))]);
    let import =
        |phase: Phase| move |p: &Progress| matches!(&p.stage, Stage::Import(i) if i.phase == phase);
    let points: Vec<CancelPoint> = vec![
        ("kaikki download start", |p| {
            matches!(
                &p.stage,
                Stage::Download {
                    index: 0,
                    bytes_done: 0,
                    ..
                }
            )
        }),
        ("kaikki download end (filter done)", |p| {
            matches!(&p.stage, Stage::Download { index: 0, bytes_done, bytes_total: Some(t), .. }
                if *bytes_done == *t && *t > 0)
        }),
        ("oewn download", |p| {
            matches!(&p.stage, Stage::Download { index: 1, .. })
        }),
    ];
    let phases = [
        Phase::Wordnet,
        Phase::Reading,
        Phase::Resolving,
        Phase::Writing,
        Phase::Indexing,
        Phase::FullText,
        Phase::Analyze,
        Phase::Vacuum,
        Phase::Finishing,
    ];
    let mut cases: Vec<(String, Matcher)> = points
        .into_iter()
        .map(|(name, f)| (name.to_owned(), Box::new(f) as Matcher))
        .collect();
    for phase in phases {
        cases.push((format!("import {phase:?}"), Box::new(import(phase))));
    }
    for (name, at) in cases {
        let dir = scratch("cancel-every");
        let live = dir.join("dict.db");
        fs::write(&live, b"old db").unwrap();
        let opts = options(&dir, &base);
        let cancel = AtomicBool::new(false);
        let mut hit = false;
        let res = build_update(
            &opts,
            &mut |p| {
                if !hit && at(&p) {
                    hit = true;
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        );
        assert!(hit, "{name}: never reached");
        assert!(matches!(res, Err(Error::Cancelled)), "{name}: {res:?}");
        assert_clean(&opts);
        assert_eq!(fs::read(&live).unwrap(), b"old db", "{name}");
        fs::remove_dir_all(&dir).unwrap();
    }
}

/// Leftovers of a killed run do not disturb the next one, and are gone afterwards: a stale
/// staging DB and its `.tmp`, `.part` files, a complete earlier download and a manifest.
#[test]
fn leftovers_of_a_killed_run_are_replaced() {
    let (kaikki, oewn) = dumps();
    let base = serve(vec![("/kaikki", ok(kaikki)), ("/oewn", ok(oewn))]);
    let dir = scratch("stale");
    let opts = options(&dir, &base);
    fs::create_dir_all(&opts.work_dir).unwrap();
    let stale = [
        opts.staging.clone(),
        importer::tmp_path(&opts.staging),
        opts.work_dir.join("kaikki-es-en.jsonl.gz.part"),
        opts.work_dir.join("english-wordnet-2025.xml.gz.part"),
        // A complete download of an older run, and garbage under the final OEWN name.
        opts.work_dir.join("kaikki-es-en.jsonl.gz"),
        opts.work_dir.join("english-wordnet-2025.xml.gz"),
        opts.work_dir.join("manifest.toml"),
        opts.work_dir.join("manifest.toml.tmp"),
    ];
    for f in &stale {
        fs::write(f, b"stale garbage").unwrap();
    }
    // Removed at the start (disk space), not only overwritten later.
    let mut checked = false;
    let res = build_update(
        &opts,
        &mut |_| {
            if !checked {
                checked = true;
                // (The `.part`s are this run's own by now.)
                for f in stale[..2].iter().chain(&stale[4..]) {
                    assert!(!f.exists(), "{} still there", f.display());
                }
            }
        },
        &AtomicBool::new(false),
    );
    assert!(checked);
    let outcome = res.unwrap();
    assert!(outcome.import_stats.rows_of("entries") > 0);
    assert!(!opts.work_dir.exists(), "work dir left behind");
    assert!(!importer::tmp_path(&opts.staging).exists());
    let dict = dict_core::Dict::open(&opts.staging).unwrap();
    assert_eq!(
        dict.meta().get("source.kaikki-raw.upstream_bytes"),
        Some(kaikki.len().to_string().as_str())
    );
    drop(dict);

    // Stale files are also removed when the new run fails early.
    for f in &stale {
        if f.parent() == Some(opts.work_dir.as_path()) {
            fs::create_dir_all(&opts.work_dir).unwrap();
        }
        fs::write(f, b"stale garbage").unwrap();
    }
    let opts404 = options(&dir, &format!("{base}/missing"));
    let (res, _) = run(&opts404);
    assert!(
        matches!(res, Err(Error::Http { status: 404, .. })),
        "{res:?}"
    );
    assert_clean(&opts404);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn connection_closed_early_is_truncated() {
    let (kaikki, oewn) = dumps();
    // OEWN (unfiltered, copied as is) announces more bytes than it sends.
    let base = serve(vec![
        ("/kaikki", ok(kaikki)),
        (
            "/oewn",
            Reply::Body {
                body: Arc::clone(oewn),
                content_length: Some(oewn.len() as u64 + 1000),
                stall: None,
            },
        ),
    ]);
    let dir = scratch("truncated");
    let opts = options(&dir, &base);
    let (res, _) = run(&opts);
    assert!(matches!(res, Err(Error::Truncated { .. })), "{res:?}");
    assert_clean(&opts);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn gzip_without_trailer_is_an_error() {
    let (kaikki, oewn) = dumps();
    // No Content-Length: the body "ends" cleanly at the connection close, but the gzip
    // stream lacks its CRC/size trailer.
    let cut = Arc::new(kaikki[..kaikki.len() - 8].to_vec());
    let base = serve(vec![
        (
            "/kaikki",
            Reply::Body {
                body: cut,
                content_length: None,
                stall: None,
            },
        ),
        ("/oewn", ok(oewn)),
    ]);
    let dir = scratch("no-trailer");
    let opts = options(&dir, &base);
    let (res, _) = run(&opts);
    assert!(matches!(res, Err(Error::Truncated { .. })), "{res:?}");
    assert_clean(&opts);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn http_errors_are_reported_and_clean() {
    let (kaikki, _) = dumps();
    for status in [404, 500] {
        // The first source succeeds; the second fails, so its download must be cleaned up too.
        let base = serve(vec![
            ("/kaikki", ok(kaikki)),
            ("/oewn", Reply::Status(status)),
        ]);
        let dir = scratch(&format!("http-{status}"));
        let opts = options(&dir, &base);
        let (res, _) = run(&opts);
        match res {
            Err(Error::Http { url, status: got }) => {
                assert_eq!(got, status);
                assert_eq!(url, format!("{base}/oewn"));
            }
            other => panic!("{status}: {other:?}"),
        }
        assert_clean(&opts);
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn unreachable_server_is_a_network_error() {
    // Port 0 can never be connected to. (A port bound and dropped here could be taken by
    // another test's server in the meantime.)
    let dir = scratch("unreachable");
    let opts = options(&dir, "http://127.0.0.1:0");
    let (res, _) = run(&opts);
    assert!(matches!(res, Err(Error::Network { .. })), "{res:?}");
    assert_clean(&opts);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn work_dir_with_other_files_is_kept() {
    let base = serve(vec![]);
    let dir = scratch("keep-work");
    let opts = options(&dir, &base);
    fs::create_dir_all(&opts.work_dir).unwrap();
    fs::write(opts.work_dir.join("unrelated.txt"), b"x").unwrap();
    let (res, _) = run(&opts);
    assert!(
        matches!(res, Err(Error::Http { status: 404, .. })),
        "{res:?}"
    );
    assert!(opts.work_dir.join("unrelated.txt").exists());
    assert!(!opts.work_dir.join("kaikki-es-en.jsonl.gz.part").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// Gzipped JSONL of `lines`.
fn kaikki_gz(tag: &str, lines: Vec<String>) -> Arc<Vec<u8>> {
    let dir = scratch(&format!("gz-{tag}"));
    let path = dir.join("k.gz");
    fixtures::kaikki::write_jsonl_gz(lines, &path).unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    Arc::new(bytes)
}

/// The fixture lines whose top-level `lang_code` is `lang`.
fn lines_of(lang: &str) -> Vec<String> {
    fixtures::kaikki::fixture_lines(None)
        .into_iter()
        .filter(|l| {
            serde_json::from_str::<serde_json::Value>(l).is_ok_and(|v| v["lang_code"] == lang)
        })
        .collect()
}

/// Runs an update over `kaikki`/`oewn` next to a live `dict.db`; returns the error, after
/// checking that nothing of the run is left and the live DB is unchanged.
fn failed_update(tag: &str, kaikki: &Arc<Vec<u8>>, oewn: &Arc<Vec<u8>>) -> Error {
    let base = serve(vec![("/kaikki", ok(kaikki)), ("/oewn", ok(oewn))]);
    let dir = scratch(tag);
    let live = dir.join("dict.db");
    fs::write(&live, b"old db").unwrap();
    let opts = options(&dir, &base);
    let (res, _) = run(&opts);
    let err = res.expect_err("the update should fail");
    assert_clean(&opts);
    assert_eq!(fs::read(&live).unwrap(), b"old db", "{tag}");
    fs::remove_dir_all(&dir).unwrap();
    err
}

#[test]
fn importer_failure_on_downloaded_data_is_clean() {
    let (kaikki, _) = dumps();
    // A complete, valid gzip download whose XML is not WordNet: the importer fails.
    let dir = scratch("bad-oewn-gz");
    let path = dir.join("o.xml.gz");
    fixtures::wordnet::write_xml_gz("<LexicalResource><Lexicon>", &path).unwrap();
    let oewn = Arc::new(fs::read(&path).unwrap());
    fs::remove_dir_all(&dir).unwrap();
    let err = failed_update("bad-oewn", kaikki, &oewn);
    assert!(
        matches!(err, Error::Import(importer::Error::Xml { .. })),
        "{err:?}"
    );
}

#[test]
fn a_dump_that_keeps_no_lines_is_refused() {
    let (_, oewn) = dumps();
    // As if kaikki renamed `lang_code`: the filter keeps nothing.
    let renamed: Vec<String> = lines_of("es")
        .into_iter()
        .map(|l| l.replace("\"lang_code\"", "\"language_code\""))
        .collect();
    let err = failed_update("keeps-none", &kaikki_gz("keeps-none", renamed), oewn);
    assert!(matches!(err, Error::Incomplete(_)), "{err:?}");
    assert!(err.to_string().contains("no Spanish or English"), "{err}");
}

#[test]
fn a_dump_without_english_lines_is_refused() {
    let (_, oewn) = dumps();
    // Only the Spanish half survives: English entries still come from WordNet, but the new DB
    // would have no English→Spanish translations.
    let err = failed_update("no-english", &kaikki_gz("no-english", lines_of("es")), oewn);
    assert!(matches!(err, Error::Incomplete(_)), "{err:?}");
    assert!(err.to_string().contains("English→Spanish"), "{err}");
}

#[test]
fn a_dump_without_spanish_lines_is_refused() {
    let (_, oewn) = dumps();
    let err = failed_update("no-spanish", &kaikki_gz("no-spanish", lines_of("en")), oewn);
    assert!(matches!(err, Error::Incomplete(_)), "{err:?}");
    assert!(err.to_string().contains("no Spanish entries"), "{err}");
}

#[test]
fn staging_that_would_hit_the_live_db_or_work_files_is_refused() {
    let dir = scratch("bad-opts");
    let base = "http://127.0.0.1:0";
    let live = dir.join("dict.db");
    fs::write(&live, b"old db").unwrap();
    let mut opts = options(&dir, base);
    opts.staging = live.clone();
    let (res, _) = run(&opts);
    assert!(matches!(res, Err(Error::BadOptions(_))), "{res:?}");
    assert_eq!(fs::read(&live).unwrap(), b"old db");

    let mut opts = options(&dir, base);
    opts.staging = opts.work_dir.join("new.db");
    let (res, _) = run(&opts);
    assert!(matches!(res, Err(Error::BadOptions(_))), "{res:?}");
    fs::remove_dir_all(&dir).unwrap();
}

/// Opens `<dir>/update.lock` the way another process would and tries to lock it.
fn try_lock_from_outside(dir: &Path) -> Result<fs::File, fs::TryLockError> {
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("update.lock"))
        .unwrap();
    f.try_lock().map(|()| f)
}

#[test]
fn a_locked_data_dir_is_left_alone() {
    let dir = scratch("locked");
    let opts = options(&dir, "http://127.0.0.1:0");
    // Another window's waiting staging file and running download.
    fs::write(&opts.staging, b"theirs").unwrap();
    fs::create_dir_all(&opts.work_dir).unwrap();
    let part = opts.work_dir.join("kaikki-es-en.jsonl.gz.part");
    fs::write(&part, b"theirs").unwrap();
    let other = try_lock_from_outside(&dir).unwrap();
    let (res, seen) = run(&opts);
    assert!(matches!(res, Err(Error::Busy)), "{res:?}");
    assert!(res.unwrap_err().to_string().contains("another window"));
    assert!(seen.is_empty());
    assert_eq!(fs::read(&opts.staging).unwrap(), b"theirs");
    assert_eq!(fs::read(&part).unwrap(), b"theirs");
    drop(other);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_lock_is_kept_until_the_staging_file_is_swapped_in() {
    let (kaikki, oewn) = dumps();
    let base = serve(vec![("/kaikki", ok(kaikki)), ("/oewn", ok(oewn))]);
    let dir = scratch("lock-kept");
    let opts = options(&dir, &base);
    let first = run(&opts).0.unwrap();
    assert!(first.staging.exists());
    // Another process cannot start an update that would delete the waiting staging file...
    assert!(matches!(
        try_lock_from_outside(&dir),
        Err(fs::TryLockError::WouldBlock)
    ));
    // ...while this process may build again (e.g. after a failed swap and a new request).
    let outcome = run(&opts).0.unwrap();
    let live = dir.join("dict.db");
    swap_in(&outcome.staging, &live).unwrap();
    dict_core::Dict::open(&live).unwrap();
    drop(try_lock_from_outside(&dir).expect("released after the swap"));

    // A failed run releases it too, and so does `discard`.
    let (res, _) = run(&options(&dir, "http://127.0.0.1:0"));
    assert!(matches!(res, Err(Error::Network { .. })), "{res:?}");
    drop(try_lock_from_outside(&dir).expect("released after a failed run"));
    let outcome = run(&opts).0.unwrap();
    updater::discard(&outcome);
    assert!(!outcome.staging.exists());
    drop(try_lock_from_outside(&dir).expect("released after discard"));
    fs::remove_dir_all(&dir).unwrap();
}

// ---------------------------------------------------------------------------------------------
// swap_in
// ---------------------------------------------------------------------------------------------

#[test]
fn swap_in_replaces_live() {
    let dir = scratch("swap");
    let staging = dir.join("dict.db.new");
    let live = dir.join("dict.db");
    fs::write(&staging, b"new").unwrap();
    fs::write(&live, b"old").unwrap();
    swap_in(&staging, &live).unwrap();
    assert_eq!(fs::read(&live).unwrap(), b"new");
    assert!(!staging.exists());

    // Also when there is no live DB yet.
    fs::write(&staging, b"newer").unwrap();
    fs::remove_file(&live).unwrap();
    swap_in(&staging, &live).unwrap();
    assert_eq!(fs::read(&live).unwrap(), b"newer");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn swap_in_error_keeps_staging() {
    let dir = scratch("swap-err");
    let staging = dir.join("dict.db.new");
    fs::write(&staging, b"new").unwrap();
    let live = dir.join("missing-dir").join("dict.db");
    let err = swap_in(&staging, &live).unwrap_err();
    assert!(matches!(err, Error::Io { .. }), "{err}");
    assert_eq!(fs::read(&staging).unwrap(), b"new");

    // A missing staging leaves the live DB alone.
    let live = dir.join("dict.db");
    fs::write(&live, b"old").unwrap();
    assert!(swap_in(&dir.join("nope"), &live).is_err());
    assert_eq!(fs::read(&live).unwrap(), b"old");
    fs::remove_dir_all(&dir).unwrap();
}
