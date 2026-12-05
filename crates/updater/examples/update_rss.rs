//! Peak-memory harness for `build_update` (SPEC checkpoint 7: under 1 GB), without the real
//! 3 GB download: serves the files already in a `data/raw/`-style dir over a local HTTP server
//! and runs the full update pipeline (HTTP → filter → import) into a scratch dir.
//!
//! ```text
//! cargo build --release -p updater --example update_rss
//! /usr/bin/time -l target/release/examples/update_rss data/raw /tmp/scratch
//! ```
//!
//! The kaikki file in `data/raw` is already filtered; it passes the `kaikki-es-en` filter
//! unchanged, so the filter and the importer do the same work as for a real update.
//!
//! `--real <scratch dir>` instead downloads the real sources (`Sources::embedded()`, ~3 GB).
//! A smoke check of the real URLs that downloads only a little: `--cancel-after-mb <n>` sets
//! the cancel flag once a source has delivered `n` MB, and `--only <source id>` keeps just
//! that source (the run then ends cancelled, or fails at the import, and must leave nothing
//! behind; the harness says whether it did). Any other error, an unknown `--only` id, or a
//! leftover file (staging DB, its `.tmp`, the work dir) makes the harness exit non-zero:
//!
//! ```text
//! update_rss --real /tmp/scratch --cancel-after-mb 50
//! update_rss --real /tmp/scratch --only oewn --cancel-after-mb 5
//! ```
//!
//! Progress is printed at every stage change and every 5 s; the run fails if
//! `Progress::fraction` ever goes backwards. Never run by `cargo xtask ci` (examples are only
//! built there, not run).

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;

use updater::{Error, Sources, Stage, UpdateOptions, build_update};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let (Some(first), Some(scratch)) = (args.next(), args.next()) else {
        return Err("usage: update_rss (<raw dir> | --real) <scratch dir>".into());
    };
    let scratch = PathBuf::from(scratch);
    std::fs::create_dir_all(&scratch)?;

    let mut cancel_after_mb: Option<u64> = None;
    let mut only: Option<String> = None;
    while let Some(flag) = args.next() {
        let value = args.next().and_then(|v| v.into_string().ok());
        match (flag.to_str(), value) {
            (Some("--cancel-after-mb"), Some(v)) => cancel_after_mb = Some(v.parse()?),
            (Some("--only"), Some(v)) => only = Some(v),
            _ => return Err(format!("bad option {}", flag.to_string_lossy()).into()),
        }
    }

    let mut sources = Sources::embedded();
    if let Some(id) = &only {
        sources.sources.retain(|s| &s.id == id);
        if sources.sources.is_empty() {
            let known: Vec<_> = Sources::embedded()
                .sources
                .into_iter()
                .map(|s| s.id)
                .collect();
            return Err(format!("unknown source id {id:?} (known: {known:?})").into());
        }
    }
    if first != "--real" {
        let base = serve(PathBuf::from(first))?;
        for s in &mut sources.sources {
            s.url = format!("{base}/{}", s.file);
        }
    }
    let opts = UpdateOptions::in_data_dir(&scratch, sources);
    let started = Instant::now();
    let mut last_stage = String::new();
    let mut last_print = Instant::now();
    let mut last_fraction = 0.0f32;
    let mut backwards = 0u64;
    let cancel = AtomicBool::new(false);
    let result = build_update(
        &opts,
        &mut |p| {
            if p.fraction < last_fraction {
                backwards += 1;
                eprintln!("fraction went back: {last_fraction} -> {}", p.fraction);
            }
            last_fraction = p.fraction;
            let (stage, detail) = match &p.stage {
                Stage::Download {
                    source_id,
                    bytes_done,
                    bytes_total,
                    ..
                } => {
                    if cancel_after_mb.is_some_and(|mb| *bytes_done >= mb * 1_000_000)
                        && !cancel.swap(true, Ordering::Relaxed)
                    {
                        eprintln!("cancelling at {bytes_done} bytes of {source_id}");
                    }
                    let secs = started.elapsed().as_secs_f64().max(0.001);
                    (
                        format!("download {source_id}"),
                        format!(
                            "{} / {:?} MB, {:.1} MB/s overall",
                            bytes_done / 1_000_000,
                            bytes_total.map(|t| t / 1_000_000),
                            *bytes_done as f64 / 1e6 / secs
                        ),
                    )
                }
                Stage::Import(i) => (
                    format!("import {:?}", i.phase),
                    format!(
                        "lines {} rows {} bytes {}/{}",
                        i.lines_read, i.rows_written, i.bytes_read, i.bytes_total
                    ),
                ),
                Stage::Cleanup => ("cleanup".to_owned(), String::new()),
            };
            let changed = stage != last_stage;
            if changed || last_print.elapsed().as_secs() >= 5 {
                eprintln!(
                    "[{:>7.1}s] {:>5.1}% {}{stage} {detail}",
                    started.elapsed().as_secs_f64(),
                    p.fraction * 100.0,
                    if changed { "* " } else { "" }
                );
                last_stage = stage;
                last_print = Instant::now();
            }
        },
        &cancel,
    );
    let leftovers: Vec<_> = [
        opts.staging.clone(),
        importer::tmp_path(&opts.staging),
        opts.work_dir.clone(),
    ]
    .into_iter()
    .filter(|p| p.exists())
    .collect();
    eprintln!(
        "[{:>7.1}s] leftovers: {leftovers:?}",
        started.elapsed().as_secs_f64()
    );
    let outcome = match result {
        Ok(o) => o,
        Err(e) => {
            eprintln!("build_update ended with: {e}");
            if !leftovers.is_empty() {
                return Err("files left behind".into());
            }
            // Only the endings the smoke checks ask for count as success: a requested cancel,
            // and an import that fails because `--only` left out a source.
            let expected = match &e {
                Error::Cancelled => cancel.load(Ordering::Relaxed),
                Error::Import(_) | Error::Incomplete(_) => only.is_some(),
                _ => false,
            };
            return if expected {
                Ok(())
            } else {
                Err(format!("unexpected error: {e}").into())
            };
        }
    };
    if backwards > 0 {
        return Err(format!("progress fraction went backwards {backwards} times").into());
    }
    eprintln!(
        "done in {:.0}s: {} ({} entries)",
        started.elapsed().as_secs_f64(),
        outcome.staging.display(),
        outcome.import_stats.rows_of("entries")
    );
    eprintln!(
        "work dir {} exists afterwards: {}",
        opts.work_dir.display(),
        opts.work_dir.exists()
    );
    Ok(())
}

/// Serves `GET /<file>` from `dir` on 127.0.0.1, streaming with a Content-Length.
fn serve(dir: PathBuf) -> io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let dir = dir.clone();
            thread::spawn(move || {
                if let Err(e) = handle(stream, &dir) {
                    eprintln!("server: {e}");
                }
            });
        }
    });
    Ok(base)
}

fn handle(mut stream: TcpStream, dir: &Path) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
    }
    let name = request
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .trim_start_matches('/');
    match File::open(dir.join(name)) {
        Ok(mut file) if !name.contains(['/', '\\']) => {
            let len = file.metadata()?.len();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
            )?;
            io::copy(&mut file, &mut stream)?;
        }
        _ => write!(
            stream,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )?,
    }
    stream.flush()
}
