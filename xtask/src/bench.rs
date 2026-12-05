//! `cargo xtask bench`: the lookup and autocomplete benchmark (SPEC "Performance targets").
//!
//! A fixed set of 1,000 queries (exact, accent-folded, inflected, prefix, miss) is sampled from
//! the DB itself, deterministically for a given DB and `--seed`. For each metric the whole set is
//! run once as a warm-up and discarded, then timed per query (`--iterations` times). Percentiles
//! are printed and appended to a CSV (`bench/results.csv`).
//!
//! - `lookup`: the full pipeline, `Dict::lookup` then `Dict::entry` of the best hit.
//! - `autocomplete`: `Dict::complete(prefix, dir, 20)`, one call per query of the set, on the
//!   query itself (prefix queries) or on its first 1-3 characters (the others).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Args;
use dict_core::{Dict, Direction, Lang};

/// Lookup target: p95 below this many milliseconds.
const LOOKUP_TARGET_MS: f64 = 10.0;
/// Autocomplete target: p95 below this many milliseconds.
const AUTOCOMPLETE_TARGET_MS: f64 = 5.0;
/// Suggestions requested per autocomplete call ("top 20").
const COMPLETE_LIMIT: usize = 20;
/// Slowest queries listed per metric.
const SLOWEST: usize = 5;

/// The CSV header (SPEC "Performance targets").
const CSV_HEADER: &str =
    "timestamp,git_sha,machine,os,metric,query,direction,iterations,p50_ms,p95_ms,max_ms,value";

#[derive(Args)]
pub struct BenchArgs {
    /// Path to dict.db (default: OPENDICT_DB, the data dir, or next to the executable).
    #[arg(long)]
    db: Option<PathBuf>,
    /// Name of the reference machine recorded in the CSV (default: the hardware model).
    #[arg(long)]
    machine: Option<String>,
    /// CSV to append to (default: bench/results.csv in the workspace).
    #[arg(long)]
    out: Option<PathBuf>,
    /// Seed of the query-set sampling. The same DB and seed give the same 1,000 queries.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Timed runs of the query set after the warm-up; percentiles cover all of them.
    #[arg(long, default_value_t = 1)]
    iterations: usize,
    /// Write the query set as TSV (`metric`, `category`, `direction`, `query`) and carry on.
    #[arg(long)]
    dump_queries: Option<PathBuf>,
}

// --- PRNG ------------------------------------------------------------------------------------

/// splitmix64: tiny, fast and fully specified, so the query set never depends on a crate version.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (`n > 0`), by multiply-shift.
    fn below(&mut self, n: usize) -> usize {
        ((u128::from(self.next_u64()) * n as u128) >> 64) as usize
    }

    /// Uniform in `lo..=hi`.
    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            v.swap(i, self.below(i + 1));
        }
    }
}

/// `k` distinct indices of `0..n`, in draw order (all of `0..n` if `k >= n`).
fn sample_distinct(rng: &mut Rng, n: usize, k: usize) -> Vec<usize> {
    if k >= n {
        return (0..n).collect();
    }
    let mut seen = HashSet::with_capacity(k);
    let mut out = Vec::with_capacity(k);
    while out.len() < k {
        let i = rng.below(n);
        if seen.insert(i) {
            out.push(i);
        }
    }
    out
}

// --- Query set -------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Category {
    Exact,
    Folded,
    Inflected,
    Prefix,
    Miss,
}

impl Category {
    const ALL: [Category; 5] = [
        Category::Exact,
        Category::Folded,
        Category::Inflected,
        Category::Prefix,
        Category::Miss,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Category::Exact => "exact",
            Category::Folded => "folded",
            Category::Inflected => "inflected",
            Category::Prefix => "prefix",
            Category::Miss => "miss",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Query {
    category: Category,
    dir: Direction,
    text: String,
}

/// How many queries of each kind the set holds.
#[derive(Debug, Clone, Copy)]
struct Plan {
    exact_es: usize,
    exact_en: usize,
    folded: usize,
    inflected_es: usize,
    inflected_en: usize,
    prefix: usize,
    miss: usize,
}

/// The fixed 1,000-query composition: 350 exact, 150 folded, 200 inflected, 200 prefix, 100 miss.
const PLAN: Plan = Plan {
    exact_es: 175,
    exact_en: 175,
    folded: 150,
    inflected_es: 130,
    inflected_en: 70,
    prefix: 200,
    miss: 100,
};

struct Headword {
    id: i64,
    lang: Lang,
    word: String,
    word_fold: String,
}

/// All distinct `(lang, word)` headwords, by entry id (so the order never depends on query plans).
fn load_headwords(dict: &Dict) -> Result<Vec<Headword>> {
    let mut st = dict
        .connection()
        .prepare("SELECT id, lang, word, word_fold FROM entries ORDER BY id")?;
    let rows = st.query_map([], |r| {
        Ok(Headword {
            id: r.get(0)?,
            lang: r.get(1)?,
            word: r.get(2)?,
            word_fold: r.get(3)?,
        })
    })?;
    let mut seen: HashSet<(Lang, String)> = HashSet::new();
    let mut out = Vec::new();
    for h in rows {
        let h = h?;
        if seen.insert((h.lang, h.word.clone())) {
            out.push(h);
        }
    }
    Ok(out)
}

/// Spanish words go to ES→EN; English words alternate EN→ES and Synonyms.
fn direction_for(lang: Lang, i: usize) -> Direction {
    match lang {
        Lang::Es => Direction::EsEn,
        Lang::En if i.is_multiple_of(2) => Direction::EnEs,
        Lang::En => Direction::Synonyms,
    }
}

/// A nonsense word: 6-10 letters from a consonant-heavy alphabet, so it matches no headword.
fn gibberish(rng: &mut Rng) -> String {
    const LETTERS: &[u8] = b"bcdfghjklmnpqrstvwxzzzxxqqkkjj";
    let len = rng.range(6, 10);
    (0..len)
        .map(|_| LETTERS[rng.below(LETTERS.len())] as char)
        .collect()
}

/// Builds the query set from `dict`: deterministic for a given DB, seed and plan.
fn build_query_set(dict: &Dict, seed: u64, plan: &Plan) -> Result<Vec<Query>> {
    let mut rng = Rng(seed);
    let words = load_headwords(dict)?;
    let by_lang =
        |lang: Lang| -> Vec<&Headword> { words.iter().filter(|h| h.lang == lang).collect() };
    let es = by_lang(Lang::Es);
    let en = by_lang(Lang::En);
    let mut queries: Vec<Query> = Vec::new();

    // Exact: the headword as written.
    for (pool, k, lang) in [
        (&es, plan.exact_es, Lang::Es),
        (&en, plan.exact_en, Lang::En),
    ] {
        for (n, i) in sample_distinct(&mut rng, pool.len(), k)
            .into_iter()
            .enumerate()
        {
            queries.push(Query {
                category: Category::Exact,
                dir: direction_for(lang, n),
                text: pool[i].word.clone(),
            });
        }
    }

    // Folded: headwords with diacritics, typed without them and in lower case (`canción` ->
    // `cancion`). Words that differ from their fold only in case are not included.
    let accented: Vec<&Headword> = words
        .iter()
        .filter(|h| h.word_fold != h.word.to_lowercase())
        .collect();
    for (n, i) in sample_distinct(&mut rng, accented.len(), plan.folded)
        .into_iter()
        .enumerate()
    {
        let h = accented[i];
        queries.push(Query {
            category: Category::Folded,
            dir: direction_for(h.lang, n),
            text: h.word_fold.clone(),
        });
    }

    // Inflected: a form of a random entry that differs from its headword. Read from the
    // `forms_flat` debug view, for sampling only.
    let mut forms = dict
        .connection()
        .prepare("SELECT DISTINCT form FROM forms_flat WHERE entry_id = ?1 ORDER BY form")?;
    for (pool, k, lang) in [
        (&es, plan.inflected_es, Lang::Es),
        (&en, plan.inflected_en, Lang::En),
    ] {
        let mut found = 0;
        // Many entries have no forms; look at up to 50 candidates per query wanted.
        for i in sample_distinct(&mut rng, pool.len(), k.saturating_mul(50)) {
            if found == k {
                break;
            }
            let h = pool[i];
            let candidates: Vec<String> = forms
                .query_map([h.id], |r| r.get::<_, String>(0))?
                .collect::<Result<_, _>>()?;
            let candidates: Vec<&String> = candidates
                .iter()
                .filter(|f| f.to_lowercase() != h.word.to_lowercase())
                .collect();
            if candidates.is_empty() {
                continue;
            }
            let form = candidates[rng.below(candidates.len())];
            queries.push(Query {
                category: Category::Inflected,
                dir: direction_for(lang, found),
                text: form.clone(),
            });
            found += 1;
        }
    }

    // Prefix: the first 1-6 characters of a headword, half of them Spanish.
    for n in 0..plan.prefix {
        let lang = if n % 2 == 0 { Lang::Es } else { Lang::En };
        let pool = if lang == Lang::Es { &es } else { &en };
        if pool.is_empty() {
            continue;
        }
        let h = pool[rng.below(pool.len())];
        let want = rng.range(1, 6);
        let chars = h.word.chars().count();
        let len = want.min(chars.saturating_sub(1)).max(1);
        let text: String = h.word.to_lowercase().chars().take(len).collect();
        let text = text.trim_end().to_owned();
        if text.is_empty() {
            continue;
        }
        queries.push(Query {
            category: Category::Prefix,
            dir: direction_for(lang, n / 2),
            text,
        });
    }

    // Miss: nonsense that finds nothing (checked, so a lucky string cannot pass as a miss).
    let mut made = 0;
    let mut attempts = 0;
    while made < plan.miss && attempts < plan.miss * 20 {
        attempts += 1;
        let dir = Direction::ALL[made % Direction::ALL.len()];
        let text = gibberish(&mut rng);
        if dict.lookup(&text, dir)?.is_empty() {
            queries.push(Query {
                category: Category::Miss,
                dir,
                text,
            });
            made += 1;
        }
    }

    rng.shuffle(&mut queries);
    Ok(queries)
}

/// The autocomplete calls: prefix queries as they are, every other query cut to its first 1-3
/// characters (what the user has typed so far). One call per query of the set.
fn autocomplete_set(queries: &[Query], seed: u64) -> Vec<Query> {
    let mut rng = Rng(seed ^ 0xA5A5_A5A5_A5A5_A5A5);
    queries
        .iter()
        .map(|q| {
            let text = if q.category == Category::Prefix {
                q.text.clone()
            } else {
                let k = rng.range(1, 3);
                q.text.chars().take(k).collect()
            };
            Query {
                category: q.category,
                dir: q.dir,
                text,
            }
        })
        .collect()
}

// --- Measuring -------------------------------------------------------------------------------

/// One timed call.
#[derive(Debug, Clone, Copy)]
struct Timing {
    /// Index into the query list.
    query: usize,
    ms: f64,
}

/// Runs the set once untimed (warm-up), then `iterations` timed times.
fn measure(
    queries: &[Query],
    iterations: usize,
    mut run: impl FnMut(&Query) -> Result<()>,
) -> Result<Vec<Timing>> {
    for q in queries {
        run(q)?;
    }
    let mut out = Vec::with_capacity(queries.len() * iterations);
    for _ in 0..iterations {
        for (i, q) in queries.iter().enumerate() {
            let t = Instant::now();
            run(q)?;
            out.push(Timing {
                query: i,
                ms: t.elapsed().as_secs_f64() * 1000.0,
            });
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Stats {
    n: usize,
    p50: f64,
    p95: f64,
    max: f64,
}

/// Nearest-rank percentile of an ascending slice (`p` in 0..=100). `None` if it is empty.
pub(crate) fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, sorted.len()) - 1])
}

fn stats(ms: impl IntoIterator<Item = f64>) -> Option<Stats> {
    let mut v: Vec<f64> = ms.into_iter().collect();
    v.sort_by(f64::total_cmp);
    Some(Stats {
        n: v.len(),
        p50: percentile(&v, 50.0)?,
        p95: percentile(&v, 95.0)?,
        max: *v.last()?,
    })
}

// --- CSV -------------------------------------------------------------------------------------

/// RFC 4180: quote a field that holds a comma, a quote or a line break; double inner quotes.
fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

pub(crate) fn csv_line(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|f| csv_field(f))
        .collect::<Vec<_>>()
        .join(",")
}

/// Who and when: the first four CSV columns, shared by every row of a run.
struct RunInfo {
    timestamp: String,
    git_sha: String,
    machine: String,
    os: String,
}

/// One CSV row after the four [`RunInfo`] columns.
struct Row {
    metric: &'static str,
    query: String,
    direction: String,
    iterations: Option<usize>,
    stats: Option<Stats>,
    value: String,
}

impl Row {
    fn to_csv(&self, info: &RunInfo) -> String {
        let ms = |f: fn(&Stats) -> f64| {
            self.stats
                .as_ref()
                .map(|s| format!("{:.3}", f(s)))
                .unwrap_or_default()
        };
        let iterations = self.iterations.map(|n| n.to_string()).unwrap_or_default();
        csv_line(&[
            &info.timestamp,
            &info.git_sha,
            &info.machine,
            &info.os,
            self.metric,
            &self.query,
            &self.direction,
            &iterations,
            &ms(|s| s.p50),
            &ms(|s| s.p95),
            &ms(|s| s.max),
            &self.value,
        ])
    }
}

/// Appends `lines` to `path`, writing the header first if the file is new or empty.
pub(crate) fn append_csv(path: &Path, lines: &[String]) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let fresh = fs::metadata(path).map(|m| m.len() == 0).unwrap_or(true);
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let mut text = String::new();
    if fresh {
        text.push_str(CSV_HEADER);
        text.push('\n');
    }
    for l in lines {
        text.push_str(l);
        text.push('\n');
    }
    f.write_all(text.as_bytes())?;
    Ok(())
}

// --- Environment (timestamp, git, machine, OS) ----------------------------------------------

/// `SystemTime` as RFC 3339 UTC, e.g. `2026-12-05T14:03:09Z`.
pub(crate) fn rfc3339_utc(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// stdout of a command, trimmed; `None` if it cannot run, fails or prints nothing.
fn command_output(cmd: &str, args: &[&str], dir: Option<&Path>) -> Option<String> {
    let mut c = Command::new(cmd);
    c.args(args);
    if let Some(d) = dir {
        c.current_dir(d);
    }
    let out = c.output().ok().filter(|o| o.status.success())?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// `git rev-parse --short HEAD`, plus `-dirty` if tracked or untracked files changed outside
/// `bench/` (the results file itself must not make every later run look dirty).
pub(crate) fn git_sha(root: &Path) -> String {
    let Some(sha) = command_output("git", &["rev-parse", "--short", "HEAD"], Some(root)) else {
        return "unknown".into();
    };
    let dirty = command_output(
        "git",
        &["status", "--porcelain", "--", ".", ":(exclude)bench"],
        Some(root),
    )
    .is_some();
    if dirty { format!("{sha}-dirty") } else { sha }
}

/// The hardware model, best effort. The CPU name rather than the host name on Windows, so the
/// committed CSV does not carry a computer name.
pub(crate) fn default_machine() -> String {
    if cfg!(target_os = "macos") {
        let model = command_output("sysctl", &["-n", "hw.model"], None);
        let cpu = command_output("sysctl", &["-n", "machdep.cpu.brand_string"], None);
        match (cpu, model) {
            (Some(c), Some(m)) => format!("{c} ({m})"),
            (Some(x), None) | (None, Some(x)) => x,
            (None, None) => "unknown".into(),
        }
    } else if cfg!(windows) {
        std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| "unknown".into())
    } else {
        fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("model name"))
                    .and_then(|l| l.split_once(':'))
                    .map(|(_, v)| v.trim().to_owned())
            })
            .unwrap_or_else(|| "unknown".into())
    }
}

/// `macos-aarch64 26.1`: `std::env::consts` plus the OS version when it is cheap to get.
pub(crate) fn os_description() -> String {
    let base = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let version = if cfg!(target_os = "macos") {
        command_output("sw_vers", &["-productVersion"], None)
    } else if cfg!(windows) {
        command_output("cmd", &["/C", "ver"], None)
    } else {
        None
    };
    match version {
        Some(v) => format!("{base} {v}"),
        None => base,
    }
}

// --- Reporting -------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Metric {
    Lookup,
    Autocomplete,
}

impl Metric {
    fn name(self) -> &'static str {
        match self {
            Metric::Lookup => "lookup",
            Metric::Autocomplete => "autocomplete",
        }
    }
    fn target_ms(self) -> f64 {
        match self {
            Metric::Lookup => LOOKUP_TARGET_MS,
            Metric::Autocomplete => AUTOCOMPLETE_TARGET_MS,
        }
    }
}

/// The result of one metric: its queries and every timed call.
struct Measured {
    metric: Metric,
    queries: Vec<Query>,
    timings: Vec<Timing>,
}

impl Measured {
    fn group(&self, category: Option<Category>, dir: Option<Direction>) -> Option<Stats> {
        stats(
            self.timings
                .iter()
                .filter(|t| {
                    let q = &self.queries[t.query];
                    category.is_none_or(|c| q.category == c) && dir.is_none_or(|d| q.dir == d)
                })
                .map(|t| t.ms),
        )
    }

    fn query_count(&self, category: Category, dir: Direction) -> usize {
        self.queries
            .iter()
            .filter(|q| q.category == category && q.dir == dir)
            .count()
    }

    fn passes(&self) -> bool {
        self.group(None, None)
            .is_some_and(|s| s.p95 < self.metric.target_ms())
    }

    /// The slowest single calls, one per query.
    fn slowest(&self, n: usize) -> Vec<Timing> {
        let mut worst: Vec<Timing> = Vec::new();
        for t in &self.timings {
            match worst.iter_mut().find(|w| w.query == t.query) {
                Some(w) => w.ms = w.ms.max(t.ms),
                None => worst.push(*t),
            }
        }
        worst.sort_by(|a, b| b.ms.total_cmp(&a.ms).then(a.query.cmp(&b.query)));
        worst.truncate(n);
        worst
    }

    /// The aggregate row, then one row per category x direction.
    fn rows(&self, iterations: usize) -> Vec<Row> {
        let mut rows = vec![Row {
            metric: self.metric.name(),
            query: "*".into(),
            direction: "*".into(),
            iterations: Some(iterations),
            stats: self.group(None, None),
            value: if self.passes() { "pass" } else { "FAIL" }.into(),
        }];
        for cat in Category::ALL {
            for dir in Direction::ALL {
                let count = self.query_count(cat, dir);
                if count > 0 {
                    rows.push(Row {
                        metric: self.metric.name(),
                        query: cat.as_str().into(),
                        direction: dir.as_str().into(),
                        iterations: Some(iterations),
                        stats: self.group(Some(cat), Some(dir)),
                        value: count.to_string(),
                    });
                }
            }
        }
        rows
    }

    fn summary(&self, out: &mut String) {
        let line = |out: &mut String, label: &str, dir: &str, n: usize, s: Option<Stats>| {
            if let Some(s) = s {
                let _ = writeln!(
                    out,
                    "  {label:<10} {dir:<6} {n:>5} {:>9.3} {:>9.3} {:>9.3}",
                    s.p50, s.p95, s.max
                );
            }
        };
        let _ = writeln!(
            out,
            "\n{} (target: p95 < {} ms)",
            self.metric.name(),
            self.metric.target_ms()
        );
        let _ = writeln!(
            out,
            "  {:<10} {:<6} {:>5} {:>9} {:>9} {:>9}",
            "category", "dir", "n", "p50 ms", "p95 ms", "max ms"
        );
        for cat in Category::ALL {
            for dir in Direction::ALL {
                let n = self.query_count(cat, dir);
                if n > 0 {
                    line(
                        out,
                        cat.as_str(),
                        dir.as_str(),
                        n,
                        self.group(Some(cat), Some(dir)),
                    );
                }
            }
        }
        let all = self.group(None, None);
        line(out, "ALL", "*", self.queries.len(), all);
        if let Some(s) = all {
            let _ = writeln!(
                out,
                "  p95 {:.3} ms vs target {} ms: {}",
                s.p95,
                self.metric.target_ms(),
                if self.passes() { "PASS" } else { "FAIL" }
            );
        }
        let _ = writeln!(out, "  slowest {SLOWEST}:");
        for t in self.slowest(SLOWEST) {
            let q = &self.queries[t.query];
            let _ = writeln!(
                out,
                "    {:>9.3} ms  {:<9} {:<6} {:?}",
                t.ms,
                q.category.as_str(),
                q.dir.as_str(),
                q.text
            );
        }
    }
}

/// The query sets as TSV: `metric`, `category`, `direction`, `query`.
fn queries_tsv(sets: &[(Metric, &[Query])]) -> String {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let mut out = String::from("metric\tcategory\tdirection\tquery\n");
    for (metric, queries) in sets {
        for q in *queries {
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}",
                metric.name(),
                q.category.as_str(),
                q.dir.as_str(),
                clean(&q.text)
            );
        }
    }
    out
}

/// The `db` row's value: which DB was measured.
fn db_identity(dict: &Dict) -> Result<String> {
    let bytes = fs::metadata(dict.path())?.len();
    let meta = dict.meta();
    let mut s = format!("bytes={bytes} schema_version={}", meta.schema_version);
    if let Some(n) = meta.stat("entries") {
        let _ = write!(s, " entries={n}");
    }
    let _ = write!(
        s,
        " kaikki_last_modified={}",
        meta.get("source.kaikki-raw.last_modified")
            .unwrap_or("unknown")
    );
    Ok(s)
}

// --- Entry point -----------------------------------------------------------------------------

pub fn run(root: &Path, args: &BenchArgs) -> Result<()> {
    if cfg!(debug_assertions) {
        bail!(
            "refusing to benchmark an unoptimized build; run\n  cargo run --release -p xtask -- bench ..."
        );
    }
    if args.iterations == 0 {
        bail!("--iterations must be at least 1");
    }
    let loc = dict_core::locate_db(args.db.as_deref());
    let Some(db_path) = loc.found else {
        let tried: Vec<String> = loc
            .tried
            .iter()
            .map(|c| c.path.display().to_string())
            .collect();
        bail!(
            "no dictionary database found (tried: {}); pass --db",
            tried.join(", ")
        );
    };
    let dict = Dict::open(&db_path).with_context(|| format!("opening {}", db_path.display()))?;
    println!("db: {}", db_path.display());

    let lookups = build_query_set(&dict, args.seed, &PLAN)?;
    let completions = autocomplete_set(&lookups, args.seed);
    let mut counts = String::new();
    for cat in Category::ALL {
        let n = lookups.iter().filter(|q| q.category == cat).count();
        let _ = write!(counts, " {}={n}", cat.as_str());
    }
    println!(
        "query set: {} queries (seed {}):{counts}",
        lookups.len(),
        args.seed
    );

    if let Some(path) = &args.dump_queries {
        let tsv = queries_tsv(&[
            (Metric::Lookup, &lookups),
            (Metric::Autocomplete, &completions),
        ]);
        fs::write(path, tsv).with_context(|| format!("writing {}", path.display()))?;
        println!("wrote {}", path.display());
    }

    let lookup = Measured {
        metric: Metric::Lookup,
        timings: measure(&lookups, args.iterations, |q| {
            let res = dict.lookup(&q.text, q.dir)?;
            if let Some(hit) = res.best() {
                black_box(dict.entry(hit.entry.id)?);
            }
            black_box(res);
            Ok(())
        })?,
        queries: lookups,
    };
    let autocomplete = Measured {
        metric: Metric::Autocomplete,
        timings: measure(&completions, args.iterations, |q| {
            black_box(dict.complete(&q.text, q.dir, COMPLETE_LIMIT)?);
            Ok(())
        })?,
        queries: completions,
    };

    let mut summary = String::new();
    for m in [&lookup, &autocomplete] {
        m.summary(&mut summary);
    }
    print!("{summary}");

    let info = RunInfo {
        timestamp: rfc3339_utc(SystemTime::now()),
        git_sha: git_sha(root),
        machine: args.machine.clone().unwrap_or_else(default_machine),
        os: os_description(),
    };
    let mut lines = vec![
        Row {
            metric: "db",
            query: "*".into(),
            direction: "*".into(),
            iterations: None,
            stats: None,
            value: db_identity(&dict)?,
        }
        .to_csv(&info),
    ];
    for m in [&lookup, &autocomplete] {
        lines.extend(m.rows(args.iterations).iter().map(|r| r.to_csv(&info)));
    }
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| root.join("bench").join("results.csv"));
    append_csv(&out, &lines)?;
    println!(
        "\nappended {} rows to {} (machine: {})",
        lines.len(),
        out.display(),
        info.machine
    );

    let failed: Vec<String> = [&lookup, &autocomplete]
        .into_iter()
        .filter(|m| !m.passes())
        .map(|m| m.metric.name().to_owned())
        .collect();
    if !failed.is_empty() {
        bail!("benchmark target missed: {}", failed.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn splitmix64_matches_the_reference_sequence() {
        let mut r = Rng(0);
        assert_eq!(r.next_u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(r.next_u64(), 0x6E78_9E6A_A1B9_65F4);
        assert_eq!(r.next_u64(), 0x06C4_5D18_8009_454F);
    }

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let draw = |seed| {
            let mut r = Rng(seed);
            (0..50).map(|_| r.below(7)).collect::<Vec<_>>()
        };
        assert_eq!(draw(42), draw(42));
        assert_ne!(draw(42), draw(43));
        assert!(draw(1).iter().all(|&x| x < 7));
        let mut r = Rng(9);
        assert!((0..200).all(|_| (1..=6).contains(&r.range(1, 6))));
        let mut v: Vec<u32> = (0..20).collect();
        Rng(5).shuffle(&mut v);
        v.sort_unstable();
        assert_eq!(v, (0..20).collect::<Vec<_>>());
    }

    #[test]
    fn sample_distinct_has_no_repeats() {
        let mut r = Rng(3);
        let s = sample_distinct(&mut r, 100, 60);
        assert_eq!(s.len(), 60);
        assert_eq!(s.iter().collect::<HashSet<_>>().len(), 60);
        assert_eq!(sample_distinct(&mut r, 5, 9), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 50.0), Some(50.0));
        assert_eq!(percentile(&v, 95.0), Some(95.0));
        assert_eq!(percentile(&v, 100.0), Some(100.0));
        assert_eq!(percentile(&v, 0.0), Some(1.0));
        assert_eq!(percentile(&[7.0], 95.0), Some(7.0));
        assert_eq!(percentile(&[], 50.0), None);
        let s = stats([3.0, 1.0, 2.0, 10.0]).unwrap();
        assert_eq!(
            s,
            Stats {
                n: 4,
                p50: 2.0,
                p95: 10.0,
                max: 10.0
            }
        );
        assert_eq!(stats(std::iter::empty()), None);
    }

    #[test]
    fn csv_quotes_per_rfc_4180() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("two\nlines"), "\"two\nlines\"");
        assert_eq!(csv_field(""), "");
        assert_eq!(csv_line(&["a", "b,c", "d\"e"]), "a,\"b,c\",\"d\"\"e\"");
    }

    #[test]
    fn row_has_the_twelve_columns() {
        let info = RunInfo {
            timestamp: "2026-01-01T00:00:00Z".into(),
            git_sha: "abc1234-dirty".into(),
            machine: "Mac, 14\"".into(),
            os: "macos-aarch64 26.1".into(),
        };
        let row = Row {
            metric: "lookup",
            query: "a,b".into(),
            direction: "es-en".into(),
            iterations: Some(2),
            stats: Some(Stats {
                n: 3,
                p50: 1.0,
                p95: 2.5,
                max: 3.2,
            }),
            value: "pass".into(),
        };
        assert_eq!(
            row.to_csv(&info),
            "2026-01-01T00:00:00Z,abc1234-dirty,\"Mac, 14\"\"\",macos-aarch64 26.1,lookup,\"a,b\",es-en,2,1.000,2.500,3.200,pass"
        );
        assert_eq!(CSV_HEADER.split(',').count(), 12);
        let db = Row {
            metric: "db",
            query: "*".into(),
            direction: "*".into(),
            iterations: None,
            stats: None,
            value: "bytes=1".into(),
        };
        assert_eq!(db.to_csv(&info).split(',').count(), 12 + 1); // the machine field has a comma
    }

    #[test]
    fn timestamps_are_rfc3339_utc() {
        let at = |s| rfc3339_utc(UNIX_EPOCH + Duration::from_secs(s));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(at(1_796_471_229), "2026-12-05T11:47:09Z");
        assert_eq!(at(4_102_444_799), "2099-12-31T23:59:59Z");
    }

    /// A scratch directory under the system temp dir, removed on drop (also when a test panics).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("xtask-bench-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A tiny but complete dictionary: 300 Spanish and 300 English entries, half of them with
    /// diacritics, each with a few forms.
    fn fixture_db(name: &str) -> (TempDir, Dict) {
        let dir = TempDir::new(name);
        let path = dir.0.join("dict.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            dict_core::create_dict_schema(&conn).unwrap();
            conn.execute("INSERT INTO tagsets(id, tags) VALUES (1, '')", [])
                .unwrap();
            conn.execute("INSERT INTO taggroups(id, tagset) VALUES (1, 1)", [])
                .unwrap();
            let mut rng = Rng(7);
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..600i64 {
                let lang = if i % 2 == 0 { "es" } else { "en" };
                let stem: String = (0..rng.range(4, 9))
                    .map(|_| b"aeioulmnrstcdp"[rng.below(14)] as char)
                    .collect();
                let (word, fold) = if i % 4 < 2 {
                    (format!("{stem}ñá{i}"), format!("{stem}na{i}"))
                } else {
                    (format!("{stem}{i}"), format!("{stem}{i}"))
                };
                tx.execute(
                    "INSERT INTO entries(id, lang, word, word_fold, pos, n_senses) \
                     VALUES (?1, ?2, ?3, ?4, 'noun', 1)",
                    (i + 1, lang, &word, &fold),
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO senses(id, entry_id, ord, gloss) VALUES (?1, ?1, 0, 'a thing')",
                    [i + 1],
                )
                .unwrap();
                for ord in 0..3 {
                    tx.execute(
                        "INSERT INTO forms(entry_id, ord, form, form_fold, taggroup) \
                         VALUES (?1, ?2, ?3, NULL, 1)",
                        (i + 1, ord, format!("{word}{ord}s")),
                    )
                    .unwrap();
                }
            }
            tx.commit().unwrap();
            dict_core::create_dict_indexes(&conn).unwrap();
            conn.execute_batch("INSERT INTO gloss_fts(gloss_fts) VALUES('rebuild')")
                .unwrap();
        }
        let dict = Dict::open(&path).unwrap();
        (dir, dict)
    }

    #[test]
    fn query_set_has_the_planned_composition_and_is_deterministic() {
        let (_dir, dict) = fixture_db("set");
        let a = build_query_set(&dict, 1, &PLAN).unwrap();
        assert_eq!(a, build_query_set(&dict, 1, &PLAN).unwrap());
        assert_ne!(a, build_query_set(&dict, 2, &PLAN).unwrap());
        let n = |c| a.iter().filter(|q| q.category == c).count();
        assert_eq!(n(Category::Exact), 350);
        assert_eq!(n(Category::Folded), 150);
        assert_eq!(n(Category::Inflected), 200);
        assert_eq!(n(Category::Prefix), 200);
        assert_eq!(n(Category::Miss), 100);
        assert_eq!(a.len(), 1000);
        // Every miss really misses; every folded query has no diacritics; every direction used.
        for q in a.iter().filter(|q| q.category == Category::Miss) {
            assert!(dict.lookup(&q.text, q.dir).unwrap().is_empty());
        }
        assert!(
            a.iter()
                .filter(|q| q.category == Category::Folded)
                .all(|q| q.text.is_ascii())
        );
        for d in Direction::ALL {
            assert!(a.iter().any(|q| q.dir == d));
        }

        let c = autocomplete_set(&a, 1);
        assert_eq!(c.len(), a.len());
        assert_eq!(c, autocomplete_set(&a, 1));
        for (l, ac) in a.iter().zip(&c) {
            assert_eq!((l.category, l.dir), (ac.category, ac.dir));
            if l.category == Category::Prefix {
                assert_eq!(l.text, ac.text);
            } else {
                assert!((1..=3).contains(&ac.text.chars().count()) || l.text.is_empty());
                assert!(l.text.starts_with(&ac.text));
            }
        }

        // The measuring loop and the statistics, end to end, on the fixture.
        let timings = measure(&a, 2, |q| {
            let res = dict.lookup(&q.text, q.dir)?;
            if let Some(h) = res.best() {
                dict.entry(h.entry.id)?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(timings.len(), 2000);
        let m = Measured {
            metric: Metric::Lookup,
            queries: a,
            timings,
        };
        let rows = m.rows(2);
        assert_eq!(rows[0].query, "*");
        assert!(matches!(rows[0].value.as_str(), "pass" | "FAIL"));
        assert!(rows[1..].iter().all(|r| r.value.parse::<usize>().is_ok()));
        assert_eq!(m.slowest(5).len(), 5);
        let mut text = String::new();
        m.summary(&mut text);
        assert!(text.contains("slowest 5"));
        assert!(db_identity(&dict).unwrap().starts_with("bytes="));
        let tsv = queries_tsv(&[(Metric::Lookup, &m.queries)]);
        assert_eq!(tsv.lines().count(), 1001);
    }

    #[test]
    fn append_writes_the_header_once() {
        let dir = TempDir::new("csv");
        let path = dir.0.join("nested").join("results.csv");
        append_csv(&path, &["one".into()]).unwrap();
        append_csv(&path, &["two".into()]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text, format!("{CSV_HEADER}\none\ntwo\n"));
    }
}
