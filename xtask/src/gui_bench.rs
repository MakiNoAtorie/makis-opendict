//! `cargo xtask gui-bench`: cold start and idle memory of the GUI (SPEC "Performance targets").
//!
//! Needs a release binary (`target/release/app`) and a GUI session. For each font, the app is
//! spawned `--runs` times (plus one discarded warm-up run) with `OPENDICT_BENCH=1`:
//!
//! - `cold_start`: wall time from spawn until the app prints `first-frame` (the window has
//!   content on screen). Target p95 < 300 ms, on a warm OS file cache (the warm-up run).
//!
//! The command exits non-zero when a target is missed (after the CSV rows are written).
//!
//! With `--db <path>` the app opens that DB (`OPENDICT_DB`). Either way, before its first
//! frame it looks up `--query` (default `casa`) and shows the first hit's entry
//! (`OPENDICT_BENCH_QUERY`): cold start then includes the DB open and one entry, and memory
//! is measured with one entry shown (SPEC "Performance targets"). The CSV `query` column
//! records the font and the query, e.g. `dejavu q=casa`.
//!
//! - `idle_memory_mb`: macOS `footprint` phys_footprint of the process `--idle-secs` (10) after
//!   spawn. Target p95 < 120 MB (SPEC: GPU driver memory included). On Windows the private working set is measured by hand for now.
//!
//! Runs never touch the user's state: bench mode starts from defaults, saves nothing, uses an
//! in-memory `user.db`, and `OPENDICT_STATE_DIR` points at `target/gui-bench-state`.
//!
//! Failure invariants: the child is always killed and reaped (a guard does it on every exit
//! path, including errors and timeouts); CSV rows are written only once every measurement
//! succeeded, in one append.

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use clap::Args;

use crate::bench::{
    append_csv, csv_line, default_machine, git_sha, os_description, percentile, rfc3339_utc,
};

/// The bundled fonts, as named by `OPENDICT_FONT`.
const FONTS: [&str; 5] = ["dejavu", "fixedsys", "unifont", "cozette", "iosevka"];
/// Cold-start target: p95 below this many milliseconds.
const COLD_START_TARGET_MS: f64 = 300.0;
/// Idle-memory target in MB.
const IDLE_MEMORY_TARGET_MB: f64 = 120.0;
/// How long to wait for the `first-frame` line before giving up.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(10);

/// Bench variables of the app that only this harness may set.
const BENCH_ENV: [&str; 5] = [
    "OPENDICT_BENCH_SCREEN",
    "OPENDICT_BENCH_QUERY",
    "OPENDICT_BENCH_UPDATE",
    "OPENDICT_BENCH_DIR",
    "OPENDICT_BENCH_THEME",
];

#[derive(Args)]
pub struct GuiBenchArgs {
    /// Measure only this font (dejavu, fixedsys, unifont, cozette or iosevka). Default: all five.
    #[arg(long)]
    font: Option<String>,
    /// Timed runs per font, after one discarded warm-up run.
    #[arg(long, default_value_t = 5)]
    runs: usize,
    /// Seconds after spawn at which memory is read.
    #[arg(long, default_value_t = 10)]
    idle_secs: u64,
    /// The dict.db to open (sets `OPENDICT_DB`). Without it the app finds its DB as usual.
    #[arg(long)]
    db: Option<PathBuf>,
    /// The word to look up before the first frame (default `casa` when --db is given).
    #[arg(long)]
    query: Option<String>,
    /// Name of the reference machine recorded in the CSV (default: the hardware model).
    #[arg(long)]
    machine: Option<String>,
    /// CSV to append to (default: bench/results.csv in the workspace).
    #[arg(long)]
    out: Option<PathBuf>,
}

/// A running child that is killed and reaped when dropped.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// One run: time to the first frame and, where supported, the idle footprint in MB.
struct Run {
    start_ms: f64,
    memory_mb: Option<f64>,
}

/// What the app is asked to show.
struct Setup<'a> {
    db: Option<&'a Path>,
    query: Option<&'a str>,
    /// `OPENDICT_STATE_DIR`: a scratch dir, so a run can never touch the user's eframe state
    /// (bench mode already keeps none; this is belt and braces). `user.db` is in-memory in
    /// bench mode.
    state_dir: &'a Path,
}

fn one_run(bin: &Path, font: &str, setup: &Setup<'_>, idle: Duration) -> Result<Run> {
    let t0 = Instant::now();
    let mut cmd = Command::new(bin);
    // Settings from the parent shell must not leak into the measured process.
    for var in BENCH_ENV {
        cmd.env_remove(var);
    }
    if let Some(db) = setup.db {
        cmd.env("OPENDICT_DB", db);
    }
    if let Some(q) = setup.query {
        cmd.env("OPENDICT_BENCH_QUERY", q);
    }
    cmd.env("OPENDICT_BENCH", "1")
        .env("OPENDICT_STATE_DIR", setup.state_dir)
        .env("OPENDICT_FONT", font)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = Guard(
        cmd.spawn()
            .with_context(|| format!("spawning {}", bin.display()))?,
    );
    let stdout = child.0.stdout.take().context("child has no stdout")?;
    let pid = child.0.id();

    // A reader thread forwards the instant of the `first-frame` line (it ends when the child
    // dies, which the guard guarantees).
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.trim() == "first-frame" {
                let _ = tx.send(Instant::now());
                return;
            }
        }
    });
    let first = match rx.recv_timeout(FIRST_FRAME_TIMEOUT) {
        Ok(t) => t,
        Err(RecvTimeoutError::Timeout) => bail!(
            "no first-frame within {} s (font {font}); is a GUI session available?",
            FIRST_FRAME_TIMEOUT.as_secs()
        ),
        Err(RecvTimeoutError::Disconnected) => {
            let status = child.0.try_wait().ok().flatten();
            bail!("the app exited before its first frame (font {font}, status {status:?})")
        }
    };
    let start_ms = first.duration_since(t0).as_secs_f64() * 1000.0;

    if let Some(left) = idle.checked_sub(t0.elapsed()) {
        std::thread::sleep(left);
    }
    if let Some(status) = child.0.try_wait()? {
        bail!("the app exited while idle (font {font}, status {status})");
    }
    let memory_mb = footprint_mb(pid)?;
    Ok(Run {
        start_ms,
        memory_mb,
    })
}

/// phys_footprint of `pid` in MB (MiB), from `footprint --format bytes --noCategories`, whose
/// header line reads `app [123]: 64-bit    Footprint: 130499496 B (16384 bytes per page)`.
#[cfg(target_os = "macos")]
fn footprint_mb(pid: u32) -> Result<Option<f64>> {
    let out = Command::new("footprint")
        .args([
            "--format",
            "bytes",
            "--noCategories",
            "-p",
            &pid.to_string(),
        ])
        .output()
        .context("running footprint")?;
    if !out.status.success() {
        bail!(
            "footprint failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let bytes = parse_footprint_bytes(&text)
        .with_context(|| format!("no `Footprint: <n> B` in footprint output:\n{text}"))?;
    Ok(Some(bytes as f64 / (1024.0 * 1024.0)))
}

/// Windows (private working set) is measured by hand for now; other OSes are not supported.
#[cfg(not(target_os = "macos"))]
fn footprint_mb(_pid: u32) -> Result<Option<f64>> {
    Ok(None)
}

/// The byte count of the first `Footprint: <n> B` in `footprint --format bytes` output.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_footprint_bytes(text: &str) -> Option<u64> {
    let rest = text.split_once("Footprint:")?.1.trim_start();
    let (num, unit) = rest.split_once(' ')?;
    if !unit.starts_with('B') {
        return None;
    }
    num.parse().ok()
}

/// p50, p95 and max of `v` (NaN when empty).
fn stats(v: &[f64]) -> (f64, f64, f64) {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    (
        percentile(&s, 50.0).unwrap_or(f64::NAN),
        percentile(&s, 95.0).unwrap_or(f64::NAN),
        s.last().copied().unwrap_or(f64::NAN),
    )
}

/// Both verdicts use p95, so a single slow run cannot hide behind the median.
fn cold_start_ok(p95_ms: f64) -> bool {
    p95_ms < COLD_START_TARGET_MS
}

fn idle_memory_ok(p95_mb: f64) -> bool {
    p95_mb < IDLE_MEMORY_TARGET_MB
}

fn verdict(ok: bool) -> &'static str {
    if ok { "pass" } else { "FAIL" }
}

struct FontResult {
    font: &'static str,
    starts: Vec<f64>,
    memory: Vec<f64>,
}

pub fn run(root: &Path, args: &GuiBenchArgs) -> Result<()> {
    if args.runs == 0 {
        bail!("--runs must be at least 1");
    }
    let exe = if cfg!(windows) { "app.exe" } else { "app" };
    let bin = root.join("target").join("release").join(exe);
    if !bin.is_file() {
        bail!(
            "{} not found; build it first:\n  cargo build --release -p app",
            bin.display()
        );
    }
    let fonts: Vec<&'static str> = match &args.font {
        None => FONTS.to_vec(),
        Some(f) => vec![
            *FONTS
                .iter()
                .find(|k| **k == f)
                .with_context(|| format!("unknown font {f:?}; one of {}", FONTS.join(", ")))?,
        ],
    };
    let idle = Duration::from_secs(args.idle_secs);
    let db = match &args.db {
        Some(p) if !p.is_file() => bail!("--db {}: no such file", p.display()),
        Some(p) => Some(std::path::absolute(p).unwrap_or_else(|_| p.clone())),
        None => None,
    };
    // An entry is always shown (SPEC's metric is measured with one entry), whichever DB the
    // app opens.
    let query = args.query.clone().unwrap_or_else(|| "casa".to_owned());
    let state_dir = root.join("target").join("gui-bench-state");
    let setup = Setup {
        db: db.as_deref(),
        query: Some(&query),
        state_dir: &state_dir,
    };

    let mut results = Vec::new();
    for font in fonts {
        println!("{font}: warm-up run, then {} timed runs ...", args.runs);
        one_run(&bin, font, &setup, Duration::ZERO)
            .with_context(|| format!("warm-up run ({font})"))?;
        let mut r = FontResult {
            font,
            starts: Vec::new(),
            memory: Vec::new(),
        };
        for i in 1..=args.runs {
            let run =
                one_run(&bin, font, &setup, idle).with_context(|| format!("run {i} ({font})"))?;
            println!(
                "  run {i}: first frame {:.0} ms{}",
                run.start_ms,
                run.memory_mb
                    .map(|m| format!(", footprint {m:.1} MB"))
                    .unwrap_or_default()
            );
            r.starts.push(run.start_ms);
            r.memory.extend(run.memory_mb);
        }
        results.push(r);
    }

    println!(
        "\n{:<10} {:>13} {:>13} {:>8} {:>16} {:>8}",
        "font", "cold p50 (ms)", "cold p95 (ms)", "cold", "idle p95 (MB)", "memory"
    );
    let mut failed = Vec::new();
    for r in &results {
        let (p50, p95, _) = stats(&r.starts);
        let cold = cold_start_ok(p95);
        if !cold {
            failed.push(format!(
                "{}: cold start p95 {p95:.0} ms >= {COLD_START_TARGET_MS:.0} ms",
                r.font
            ));
        }
        let (mem, mem_verdict) = if r.memory.is_empty() {
            ("n/a".to_owned(), "n/a")
        } else {
            let (_, mp95, _) = stats(&r.memory);
            let ok = idle_memory_ok(mp95);
            if !ok {
                failed.push(format!(
                    "{}: idle memory p95 {mp95:.1} MB >= {IDLE_MEMORY_TARGET_MB:.0} MB",
                    r.font
                ));
            }
            (format!("{mp95:.1}"), verdict(ok))
        };
        println!(
            "{:<10} {:>13.0} {:>13.0} {:>8} {:>16} {:>8}",
            r.font,
            p50,
            p95,
            verdict(cold),
            mem,
            mem_verdict
        );
    }
    if !cfg!(target_os = "macos") {
        println!("\nmemory: measure by hand on Windows (private working set)");
    }

    // Every measurement succeeded: write all rows in one append.
    let ts = rfc3339_utc(SystemTime::now());
    let sha = git_sha(root);
    let machine = args.machine.clone().unwrap_or_else(default_machine);
    let os = os_description();
    let iterations = args.runs.to_string();
    let query_of = |font: &str| format!("{font} q={query}");
    let mut lines = Vec::new();
    for r in &results {
        let (p50, p95, max) = stats(&r.starts);
        let ms = |v: f64| format!("{v:.3}");
        lines.push(csv_line(&[
            &ts,
            &sha,
            &machine,
            &os,
            "cold_start",
            &query_of(r.font),
            "*",
            &iterations,
            &ms(p50),
            &ms(p95),
            &ms(max),
            verdict(cold_start_ok(p95)),
        ]));
        if !r.memory.is_empty() {
            let (p50, p95, max) = stats(&r.memory);
            let value = format!("mb={p95:.1} {}", verdict(idle_memory_ok(p95)));
            lines.push(csv_line(&[
                &ts,
                &sha,
                &machine,
                &os,
                "idle_memory_mb",
                &query_of(r.font),
                "*",
                &iterations,
                &format!("{p50:.1}"),
                &format!("{p95:.1}"),
                &format!("{max:.1}"),
                &value,
            ]));
        }
    }
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| root.join("bench").join("results.csv"));
    append_csv(&out, &lines)?;
    println!(
        "\nappended {} rows to {} (machine: {machine})",
        lines.len(),
        out.display()
    );
    if !failed.is_empty() {
        bail!("target missed:\n  {}", failed.join("\n  "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_footprint_header() {
        let text = "======\napp [90372]: 64-bit    Footprint: 130499496 B (16384 bytes per page)\n======\n";
        assert_eq!(parse_footprint_bytes(text), Some(130_499_496));
        assert_eq!(parse_footprint_bytes("Footprint: 122 MB (x)"), None);
        assert_eq!(parse_footprint_bytes("nothing here"), None);
    }

    #[test]
    fn stats_are_p50_p95_max() {
        let (p50, p95, max) = stats(&[3.0, 1.0, 2.0]);
        assert_eq!((p50, max), (2.0, 3.0));
        assert!(p95 > 2.0 && p95 <= 3.0);
    }

    #[test]
    fn memory_verdict_uses_p95_not_the_median() {
        // The CSV row that read "pass": 87.4 median, 140 for the slow runs.
        let (p50, p95, _) = stats(&[87.4, 87.4, 87.4, 140.0, 140.0]);
        assert!(idle_memory_ok(p50));
        assert!(!idle_memory_ok(p95));
        assert!(cold_start_ok(299.0) && !cold_start_ok(300.0));
        assert_eq!(verdict(false), "FAIL");
    }

    #[test]
    fn bench_env_covers_the_app_variables() {
        for v in BENCH_ENV {
            assert!(v.starts_with("OPENDICT_BENCH_"));
        }
        assert_eq!(BENCH_ENV.len(), 5);
    }
}
