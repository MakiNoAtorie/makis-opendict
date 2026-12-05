//! `cargo xtask fetch`: download the raw data dumps into `data/raw/`. A thin CLI over
//! [`updater::fetch_source`], which does the streaming download, filter, hashing and the
//! `.part` → rename dance (see the `updater` crate docs).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Args;
use updater::{DownloadProgress, FileEntry, Manifest, Source, Sources};

const PROGRESS_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Args)]
pub struct FetchArgs {
    /// Fetch only this source id (repeatable). Default: all sources.
    #[arg(long = "only", value_name = "ID")]
    only: Vec<String>,
    /// Process this local file instead of downloading (requires exactly one --only).
    #[arg(long, value_name = "PATH")]
    input: Option<PathBuf>,
}

pub fn run(root: &Path, args: &FetchArgs) -> Result<()> {
    // Read at run time (not the copy embedded in `updater`), so an edited sources.toml is used
    // without a rebuild. Parsing rejects unknown fields and filters before any download.
    let sources_path = root.join("data/sources.toml");
    let text = fs::read_to_string(&sources_path)
        .with_context(|| format!("reading {}", sources_path.display()))?;
    let sources = Sources::parse(&text)
        .with_context(|| format!("parsing {}", sources_path.display()))?
        .sources;

    for id in &args.only {
        if !sources.iter().any(|s| &s.id == id) {
            let known: Vec<_> = sources.iter().map(|s| s.id.as_str()).collect();
            bail!("unknown source id `{id}` (known: {})", known.join(", "));
        }
    }
    if args.input.is_some() && args.only.len() != 1 {
        bail!("--input requires exactly one --only <id>");
    }
    let selected: Vec<&Source> = sources
        .iter()
        .filter(|s| args.only.is_empty() || args.only.contains(&s.id))
        .collect();

    let raw_dir = root.join("data/raw");
    fs::create_dir_all(&raw_dir).with_context(|| format!("creating {}", raw_dir.display()))?;
    let manifest_path = raw_dir.join("manifest.toml");
    // Load (and so validate) the manifest before downloading anything.
    let mut manifest = Manifest::load(&manifest_path)?;
    // Never set: Ctrl-C just kills the process, and the next run overwrites the `.part`.
    let cancel = AtomicBool::new(false);

    let mut summary = Vec::new();
    for source in selected {
        eprintln!("==> {} ({})", source.id, source.name);
        match &args.input {
            Some(path) => eprintln!("    processing local file {}", path.display()),
            None => eprintln!("    downloading {}", source.url),
        }
        let mut printer = Printer::new();
        let entry = updater::fetch_source(
            source,
            args.input.as_deref(),
            &raw_dir,
            &mut |p| printer.maybe_print(&p),
            &cancel,
            || {
                // The stored file is about to change: drop its old entry first, so the manifest
                // never describes a file that is no longer there.
                if manifest.remove(&source.id) {
                    manifest.save(&manifest_path)?;
                }
                Ok(())
            },
        )
        .with_context(|| format!("source `{}`", source.id))?;
        printer.finish_line(entry.upstream_bytes);
        // Merge into the manifest right away, so a later failure keeps earlier successes.
        manifest.upsert(entry.clone());
        manifest.save(&manifest_path)?;
        summary.push(entry);
    }

    print_summary(&summary);
    Ok(())
}

/// Prints a progress line every [`PROGRESS_INTERVAL`].
struct Printer {
    started: Instant,
    last_print: Instant,
}

impl Printer {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            last_print: now,
        }
    }

    fn maybe_print(&mut self, p: &DownloadProgress) {
        if self.last_print.elapsed() < PROGRESS_INTERVAL {
            return;
        }
        self.last_print = Instant::now();
        let mb = p.bytes_done as f64 / 1e6;
        let rate = mb / self.started.elapsed().as_secs_f64().max(1e-9);
        let of = p
            .bytes_total
            .map_or(String::new(), |t| format!(" of {:.0} MB", t as f64 / 1e6));
        let kept = p
            .lines_kept
            .map_or(String::new(), |k| format!(", {k} lines kept"));
        eprintln!("    {mb:.0} MB{of} downloaded, {rate:.1} MB/s{kept}");
    }

    fn finish_line(&self, bytes: u64) {
        let mb = bytes as f64 / 1e6;
        let secs = self.started.elapsed().as_secs_f64();
        let rate = mb / secs.max(1e-9);
        eprintln!("    done: {mb:.1} MB in {secs:.0}s ({rate:.1} MB/s)");
    }
}

fn print_summary(entries: &[FileEntry]) {
    eprintln!();
    eprintln!(
        "{:<14} {:>14} {:>14} {:>12}",
        "source", "upstream", "stored", "lines kept"
    );
    for e in entries {
        eprintln!(
            "{:<14} {:>14} {:>14} {:>12}",
            e.id,
            human(e.upstream_bytes),
            human(e.bytes),
            e.lines_kept.map_or("-".to_owned(), |k| k.to_string())
        );
    }
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(human(999), "999.0 B");
        assert_eq!(human(2_900_000_000), "2.9 GB");
    }

    #[test]
    fn repo_sources_toml_parses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let text = fs::read_to_string(root.join("data/sources.toml")).unwrap();
        assert_eq!(Sources::parse(&text).unwrap(), Sources::embedded());
    }
}
