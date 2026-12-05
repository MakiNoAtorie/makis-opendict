//! Thin CLI over the `importer` library.
//!
//! - `importer build --data <dir> --out <path>`: run the import, with progress on stderr.
//! - `importer --sample <word> [--lang es|en] [--db <path>]`: print every entry of that language
//!   for a word (and, if it is a form, its lemmas). A debugging view; the real query API is
//!   checkpoint 3.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Parser, Subcommand};
use importer::{ImportOptions, Phase, Progress};

#[derive(Parser)]
#[command(
    name = "importer",
    about = "Build dict.db from the raw dumps",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Print the entries for this word from the DB.
    #[arg(long)]
    sample: Option<String>,
    /// The DB to read with --sample.
    #[arg(long, default_value = "dict.db")]
    db: PathBuf,
    /// The language of the --sample entries.
    #[arg(long, default_value = "es", value_parser = ["es", "en"])]
    lang: String,
}

#[derive(Subcommand)]
enum Cmd {
    /// Import the dumps in --data into --out.
    Build {
        /// Directory with kaikki-es-en.jsonl.gz (and english-wordnet-2025.xml.gz, manifest.toml).
        #[arg(long)]
        data: PathBuf,
        /// Output DB path.
        #[arg(long, default_value = "dict.db")]
        out: PathBuf,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match (cli.cmd, cli.sample) {
        (Some(Cmd::Build { data, out }), _) => build(data, out),
        (None, Some(word)) => {
            let text = importer::sample::sample_lang(&cli.db, &word, &cli.lang)?;
            std::io::stdout().write_all(text.as_bytes())?;
            Ok(())
        }
        (None, None) => {
            use clap::CommandFactory;
            Cli::command().print_help()?;
            Ok(())
        }
    }
}

fn build(data: PathBuf, out: PathBuf) -> anyhow::Result<()> {
    let start = Instant::now();
    let mut last: Option<(Instant, Phase)> = None;
    let mut on_progress = |p: Progress| {
        let now = Instant::now();
        let due = match last {
            None => true,
            Some((t, phase)) => phase != p.phase || now.duration_since(t) >= Duration::from_secs(3),
        };
        if due {
            last = Some((now, p.phase));
            eprintln!("[{:>6.1}s] {}", start.elapsed().as_secs_f64(), describe(&p));
        }
    };
    let cancel = AtomicBool::new(false);
    let opts = ImportOptions {
        data_dir: data,
        out: out.clone(),
        built_at: None,
    };
    let stats = importer::import(&opts, &mut on_progress, &cancel)
        .with_context(|| format!("import into {}", out.display()))?;
    eprintln!(
        "[{:>6.1}s] done: {}",
        start.elapsed().as_secs_f64(),
        out.display()
    );

    let mut s = String::new();
    s.push_str(&format!("{:<40} {:>12}\n", "lines read", stats.lines_read));
    s.push_str("-- rows\n");
    for (t, n) in &stats.rows {
        s.push_str(&format!("{t:<40} {n:>12}\n"));
    }
    s.push_str("-- skipped lines\n");
    for (r, n) in &stats.skipped {
        s.push_str(&format!("{r:<40} {n:>12}\n"));
    }
    s.push_str("-- counters\n");
    for (k, n) in &stats.counters {
        s.push_str(&format!("{k:<40} {n:>12}\n"));
    }
    print!("{s}");
    Ok(())
}

fn describe(p: &Progress) -> String {
    match p.phase {
        Phase::Wordnet => format!("reading WordNet: {} elements", p.lines_read),
        Phase::Reading => {
            let pct = if p.bytes_total > 0 {
                100.0 * p.bytes_read as f64 / p.bytes_total as f64
            } else {
                0.0
            };
            format!("reading: {} lines ({pct:.1}%)", p.lines_read)
        }
        Phase::Resolving => format!("resolving lemmas and sorting ({} lines)", p.lines_read),
        Phase::Writing => format!("writing: {} rows", p.rows_written),
        Phase::Indexing => "creating indexes".into(),
        Phase::FullText => "building full-text index".into(),
        Phase::Analyze => "ANALYZE".into(),
        Phase::Vacuum => "VACUUM".into(),
        Phase::Finishing => "renaming into place".into(),
    }
}
