//! "Update database" (SPEC checkpoint 7): the only way the app ever goes online.
//!
//! The user starts it from Settings ("Dictionary") or from the missing-DB screen. A
//! confirmation dialog shows the download size, the disk space and a time range; then a
//! worker thread runs [`updater::build_update`] (download → filter → import into a staging
//! file in the platform data dir) while the old dictionary stays in use. Progress goes over
//! an `mpsc` channel, at most ~10 messages a second, each followed by a repaint request, so
//! the UI never blocks. When the worker is done, the app closes its dictionary, swaps the
//! staging file in ([`updater::swap_in`]) and opens the new one (`App::finish_update`).
//!
//! States ([`State`]): `Idle → Confirming → Running → Swapping → Done`, with `Failed`,
//! `Cancelled` and `SwapFailed` (the staging file is kept; "Retry swap") as the other ends.
//! Only one update runs at a time: [`Update::request`] does nothing while one is busy.
//!
//! Quitting during an update: dropping the [`Worker`] sets the cancel flag and waits a
//! short while ([`EXIT_WAIT`]) for the worker to clean up; the updater removes its files on
//! cancel, and leftovers of a killed process are removed at the start of the next update.
//!
//! No network in tests or bench mode: tests drive the state machine with fake jobs, and
//! bench mode can only show canned states ([`Update::bench`]), never start a worker.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dict_core::CandidateSource;
use eframe::egui::{self, RichText, Ui, UiBuilder, WidgetInfo, accesskit};
use importer::Phase;
use updater::{Progress, Stage, UpdateOutcome};

/// The minimum time between two progress messages of the same stage (~10 repaints/s).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// How long quitting waits for a cancelled worker to clean up.
pub const EXIT_WAIT: Duration = Duration::from_secs(3);

/// The download speeds of the confirmation dialog's time range, in Mbit/s. The big download
/// is server-bound, not line-bound: kaikki.org sent 0.5–1 MB/s (4–8 Mbit/s) per connection in
/// the checkpoint 7 review, on a line that fetched GitHub at ~100 Mbit/s.
pub const SPEEDS_MBIT: (f64, f64) = (5.0, 8.0);

/// What the worker sends.
#[derive(Debug)]
pub enum Msg {
    Progress(Progress),
    Finished(Result<UpdateOutcome, updater::Error>),
}

/// The job a [`Worker`] runs: [`updater::build_update`] in the app, fakes in tests.
pub trait Job:
    FnOnce(&mut dyn FnMut(Progress), &AtomicBool) -> Result<UpdateOutcome, updater::Error>
    + Send
    + 'static
{
}

impl<F> Job for F where
    F: FnOnce(&mut dyn FnMut(Progress), &AtomicBool) -> Result<UpdateOutcome, updater::Error>
        + Send
        + 'static
{
}

/// The real job: an update into `<data_dir>/dict.db.new`, with the embedded sources.
pub fn real_job(data_dir: std::path::PathBuf) -> impl Job {
    move |progress: &mut dyn FnMut(Progress), cancel: &AtomicBool| {
        let opts = updater::UpdateOptions::in_data_dir(&data_dir, updater::Sources::embedded());
        updater::build_update(&opts, progress, cancel)
    }
}

/// A worker thread running a [`Job`].
pub struct Worker {
    cancel: Arc<AtomicBool>,
    rx: Receiver<Msg>,
    handle: Option<JoinHandle<()>>,
}

/// What makes two progress reports "the same stage" for rate limiting: a new key is always
/// sent at once.
fn stage_key(p: &Progress) -> (u8, usize, Phase) {
    match &p.stage {
        Stage::Download { index, .. } => (0, *index, Phase::default()),
        Stage::Import(ip) => (1, 0, ip.phase),
        Stage::Cleanup => (2, 0, Phase::default()),
    }
}

impl Worker {
    /// Starts `job` on a new thread. `repaint` is called after every message.
    pub fn spawn(job: impl Job, repaint: impl Fn() + Send + 'static) -> Worker {
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let flag = Arc::clone(&cancel);
        let handle = std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                let mut last: Option<(Instant, (u8, usize, Phase))> = None;
                let mut progress = |p: Progress| {
                    let key = stage_key(&p);
                    let due = match last {
                        Some((t, k)) => k != key || t.elapsed() >= PROGRESS_INTERVAL,
                        None => true,
                    };
                    if due {
                        last = Some((Instant::now(), key));
                        let _ = tx.send(Msg::Progress(p));
                        repaint();
                    }
                };
                let result = job(&mut progress, &flag);
                let _ = tx.send(Msg::Finished(result));
                repaint();
            })
            .expect("spawn the update thread");
        Worker {
            cancel,
            rx,
            handle: Some(handle),
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Worker {
    /// Quitting (or dropping a finished worker): cancel, and wait at most [`EXIT_WAIT`] for
    /// the thread, so the updater can remove its files. Never waits forever.
    fn drop(&mut self) {
        self.cancel();
        let Some(h) = self.handle.take() else { return };
        let deadline = Instant::now() + EXIT_WAIT;
        while !h.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if h.is_finished() {
            let _ = h.join();
        }
    }
}

/// A running update.
pub struct Running {
    pub started: Instant,
    /// The latest report (`None` until the first one).
    pub progress: Option<Progress>,
    /// Cancel was pressed; waiting for the worker to stop.
    pub cancelling: bool,
    /// `None` only for bench mode's canned state.
    worker: Option<Worker>,
}

/// Where the update is.
pub enum State {
    Idle,
    /// The confirmation dialog is open.
    Confirming,
    Running(Running),
    /// The worker produced a new DB; the app swaps it in now (`App::finish_update`).
    Swapping(UpdateOutcome),
    /// The new DB is in use. `notice`: where it lives, if the next start may not use it.
    Done {
        notice: Option<String>,
    },
    /// The new DB is complete but could not replace the old one, which is still in use.
    SwapFailed {
        outcome: UpdateOutcome,
        error: String,
    },
    /// The message to show (the old DB is unchanged unless the message says otherwise).
    Failed(String),
    Cancelled,
}

#[cfg(test)]
impl State {
    /// A short name, for tests.
    pub fn name(&self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Confirming => "confirming",
            State::Running(_) => "running",
            State::Swapping(_) => "swapping",
            State::Done { .. } => "done",
            State::SwapFailed { .. } => "swap-failed",
            State::Failed(_) => "failed",
            State::Cancelled => "cancelled",
        }
    }
}

/// The update's state machine.
pub struct Update {
    pub state: State,
}

impl Default for Update {
    fn default() -> Self {
        Self { state: State::Idle }
    }
}

/// What the status strip asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripAction {
    Cancel,
    Dismiss,
    RetrySwap,
}

/// The canned states of bench mode (`OPENDICT_BENCH_UPDATE`), for screenshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchUpdate {
    Progress,
    Done,
    Failed,
    SwapFailed,
}

impl std::str::FromStr for BenchUpdate {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        Ok(match s {
            "progress" => BenchUpdate::Progress,
            "done" => BenchUpdate::Done,
            "failed" => BenchUpdate::Failed,
            "swap-failed" => BenchUpdate::SwapFailed,
            _ => return Err(()),
        })
    }
}

/// The message of a cancelled update.
pub const CANCELLED_TEXT: &str = "Update cancelled. Your dictionary was not changed.";

impl Update {
    /// Running or swapping: no second update, and Settings shows it as busy.
    pub fn busy(&self) -> bool {
        matches!(self.state, State::Running(_) | State::Swapping(_))
    }

    pub fn confirming(&self) -> bool {
        matches!(self.state, State::Confirming)
    }

    /// Whether the status strip has something to show.
    pub fn strip_visible(&self) -> bool {
        !matches!(self.state, State::Idle | State::Confirming)
    }

    /// The "Update database…" button: opens the confirmation unless an update is busy (or a
    /// finished swap is waiting for "Retry swap"). Returns whether it did.
    pub fn request(&mut self) -> bool {
        match self.state {
            State::Running(_) | State::Swapping(_) | State::SwapFailed { .. } => false,
            _ => {
                self.state = State::Confirming;
                true
            }
        }
    }

    /// "Cancel" in the confirmation dialog.
    pub fn close_confirm(&mut self) {
        if self.confirming() {
            self.state = State::Idle;
        }
    }

    /// "Download and update": starts `job` if the dialog is open. Returns whether it did.
    pub fn start(&mut self, job: impl Job, repaint: impl Fn() + Send + 'static) -> bool {
        if !self.confirming() {
            return false;
        }
        self.state = State::Running(Running {
            started: Instant::now(),
            progress: None,
            cancelling: false,
            worker: Some(Worker::spawn(job, repaint)),
        });
        true
    }

    /// The strip's "Cancel": asks the worker to stop; the state changes when it has.
    pub fn cancel(&mut self) {
        if let State::Running(r) = &mut self.state {
            r.cancelling = true;
            match &r.worker {
                Some(w) => w.cancel(),
                // Bench mode's canned state has no worker to wait for.
                None => self.state = State::Cancelled,
            }
        }
    }

    /// Reads the worker's messages. Returns whether anything changed (redraw).
    pub fn poll(&mut self) -> bool {
        let State::Running(r) = &mut self.state else {
            return false;
        };
        let Some(w) = &r.worker else { return false };
        let mut changed = false;
        let finished = loop {
            match w.rx.try_recv() {
                Ok(Msg::Progress(p)) => {
                    r.progress = Some(p);
                    changed = true;
                }
                Ok(Msg::Finished(res)) => break Some(Ok(res)),
                Err(TryRecvError::Empty) => break None,
                // The thread ended without a result: it panicked.
                Err(TryRecvError::Disconnected) => break Some(Err(())),
            }
        };
        let Some(finished) = finished else {
            return changed;
        };
        let cancelling = r.cancelling;
        self.state = match finished {
            Ok(Ok(outcome)) if cancelling => {
                // Cancel came after the build finished: honour it, and drop the new DB.
                updater::discard(&outcome);
                State::Cancelled
            }
            Ok(Ok(outcome)) => State::Swapping(outcome),
            Ok(Err(updater::Error::Cancelled)) => State::Cancelled,
            Ok(Err(e)) => State::Failed(failed_text(&e.to_string())),
            Err(()) => State::Failed(failed_text("the update stopped unexpectedly")),
        };
        true
    }

    /// The outcome to swap in, when the state is `Swapping`.
    pub fn pending_swap(&self) -> Option<UpdateOutcome> {
        match &self.state {
            State::Swapping(o) => Some(o.clone()),
            _ => None,
        }
    }

    /// The swap's result (see `App::finish_update`).
    pub fn swapped(&mut self, result: SwapResult) {
        let outcome = match std::mem::replace(&mut self.state, State::Idle) {
            State::Swapping(o) => o,
            other => {
                self.state = other;
                return;
            }
        };
        self.state = match result {
            SwapResult::Done { notice } => State::Done { notice },
            SwapResult::SwapFailed(error) => State::SwapFailed { outcome, error },
            SwapResult::OpenFailed(error) => State::Failed(format!(
                "The dictionary was replaced, but the new one cannot be opened: {error}"
            )),
        };
    }

    /// "Retry swap": back to `Swapping` with the kept staging file.
    pub fn retry_swap(&mut self) -> bool {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::SwapFailed { outcome, .. } => {
                self.state = State::Swapping(outcome);
                true
            }
            other => {
                self.state = other;
                false
            }
        }
    }

    /// The strip's "×": a finished update's message goes away. `SwapFailed` has no "×": it
    /// holds the only way to the finished new DB ("Retry swap"), which dismissing would
    /// orphan on disk.
    pub fn dismiss(&mut self) {
        if matches!(
            self.state,
            State::Done { .. } | State::Failed(_) | State::Cancelled
        ) {
            self.state = State::Idle;
        }
    }

    /// A canned state for bench-mode screenshots (no worker, no network).
    pub fn bench(which: BenchUpdate) -> Update {
        let staging = std::path::PathBuf::from("dict.db.new");
        let state = match which {
            BenchUpdate::Progress => State::Running(Running {
                started: Instant::now() - Duration::from_secs(83),
                progress: Some(Progress {
                    stage: Stage::Download {
                        source_id: "kaikki-raw".into(),
                        index: 0,
                        count: 2,
                        bytes_done: 1_234_000_000,
                        bytes_total: Some(updater::APPROX_DOWNLOAD_BYTES - 40_000_000),
                    },
                    fraction: 0.31,
                }),
                cancelling: false,
                worker: None,
            }),
            BenchUpdate::Done => State::Done {
                notice: Some(explicit_notice(Path::new(
                    "/Users/me/Library/Application Support/makis-opendict/dict.db",
                ))),
            },
            BenchUpdate::Failed => State::Failed(failed_text(
                "could not download https://kaikki.org/dictionary/raw-wiktextract-data.jsonl.gz: \
                 connection reset",
            )),
            BenchUpdate::SwapFailed => State::SwapFailed {
                outcome: UpdateOutcome {
                    staging,
                    import_stats: Default::default(),
                },
                error: "dict.db: Access is denied. (os error 5)".into(),
            },
        };
        Update { state }
    }
}

/// What `App::finish_update` reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwapResult {
    /// The new DB is open.
    Done { notice: Option<String> },
    /// The rename failed: the old DB was reopened, the staging file is kept.
    SwapFailed(String),
    /// The rename worked, but the new DB cannot be opened.
    OpenFailed(String),
}

fn failed_text(error: &str) -> String {
    format!("Update failed: {error}. Your dictionary was not changed.")
}

// ---- Text ----------------------------------------------------------------------------------

/// Decimal sizes, as download sizes are usually given: `3.1 GB`, `412 MB`, `12 kB`.
pub fn bytes_text(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.0} MB", n / 1e6)
    } else {
        format!("{:.0} kB", n / 1e3)
    }
}

/// `1,234,567`.
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A plain name for a source id of `sources.toml`.
fn source_name(id: &str) -> &str {
    match id {
        "kaikki-raw" => "Wiktionary data",
        "oewn" => "WordNet",
        "moby" => "Moby Thesaurus",
        other => other,
    }
}

/// The strip's stage text.
pub fn stage_text(stage: &Stage) -> String {
    match stage {
        Stage::Download {
            source_id,
            index,
            count,
            bytes_done,
            bytes_total,
        } => {
            let name = source_name(source_id);
            // `index` counts from 0.
            let of = if *count > 1 {
                format!(" ({} of {count})", index + 1)
            } else {
                String::new()
            };
            match bytes_total {
                Some(t) if *t > 0 => {
                    // Both in the unit of the total, so "0.4 / 3.1 GB" reads right.
                    let total = bytes_text(*t);
                    let done = if *t as f64 >= 1e9 {
                        format!("{:.1}", *bytes_done as f64 / 1e9)
                    } else if *t as f64 >= 1e6 {
                        format!("{:.0}", *bytes_done as f64 / 1e6)
                    } else {
                        format!("{:.0}", *bytes_done as f64 / 1e3)
                    };
                    format!("Downloading {name}{of}: {done} / {total}")
                }
                _ => format!("Downloading {name}{of}: {}", bytes_text(*bytes_done)),
            }
        }
        Stage::Import(p) => {
            let what = match p.phase {
                Phase::Wordnet => "reading WordNet and Moby Thesaurus…".to_owned(),
                Phase::Reading if p.bytes_total > 0 => format!(
                    "reading Wiktionary data ({} %)…",
                    (p.bytes_read.min(p.bytes_total) * 100 / p.bytes_total)
                ),
                Phase::Reading => "reading Wiktionary data…".to_owned(),
                Phase::Resolving => "linking inflected forms to their lemmas…".to_owned(),
                Phase::Writing if p.rows_written > 0 => {
                    format!("writing rows ({})…", thousands(p.rows_written))
                }
                Phase::Writing => "writing rows…".to_owned(),
                Phase::Indexing => "indexing…".to_owned(),
                Phase::FullText => "building the full-text index…".to_owned(),
                Phase::Analyze => "analyzing…".to_owned(),
                Phase::Vacuum => "compacting the file…".to_owned(),
                Phase::Finishing => "finishing…".to_owned(),
            };
            format!("Building the dictionary: {what}")
        }
        Stage::Cleanup => "Removing the downloaded files…".to_owned(),
    }
}

/// `m:ss`, or `h:mm:ss` from an hour on.
pub fn elapsed_text(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Whole minutes (at least 1) to download `bytes` at `mbit` Mbit/s.
pub fn download_minutes(bytes: u64, mbit: f64) -> u64 {
    let secs = bytes as f64 * 8.0 / (mbit * 1e6);
    ((secs / 60.0).round() as u64).max(1)
}

/// The confirmation dialog's time range: "roughly 52–83 minutes (the download server sends
/// only about 5–8 Mbit/s)" (a range at two speeds, not a fake single estimate).
pub fn time_range_text(bytes: u64) -> String {
    let (slow, fast) = SPEEDS_MBIT;
    let lo = download_minutes(bytes, fast);
    let hi = download_minutes(bytes, slow);
    let minutes = if lo == hi {
        format!("{lo} minute{}", if lo == 1 { "" } else { "s" })
    } else {
        format!("{lo}–{hi} minutes")
    };
    format!(
        "roughly {minutes} (the download server sends only about {:.0}–{:.0} Mbit/s)",
        slow, fast
    )
}

/// The hosts of the `url = "https://host/…"` lines of a `sources.toml` text, in order,
/// without duplicates (no TOML parser needed for that).
pub fn hosts(sources_toml: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in sources_toml.lines() {
        let Some(rest) = line.trim().strip_prefix("url") else {
            continue;
        };
        let Some(v) = rest.trim().strip_prefix('=') else {
            continue;
        };
        let v = v.trim().trim_matches('"');
        let Some(after) = v.split_once("://").map(|(_, a)| a) else {
            continue;
        };
        let host = after.split(['/', ':']).next().unwrap_or("");
        if !host.is_empty() && !out.iter().any(|h| h == host) {
            out.push(host.to_owned());
        }
    }
    out
}

fn join_and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The notice after an update whose DB will not be used on the next start: the DB in use
/// came from an explicit `--db` / `OPENDICT_DB` (authoritative on every start) at another
/// path. Otherwise `None`: the data dir comes before the copy bundled in the .app, "next to the
/// executable" and "next to the .app" in `dict_core::locate_db`'s order, so a DB found there (or no DB at all) is
/// replaced by the new one in the data dir on the next start too.
///
/// `explicit`: the source of the explicit choice, if there was one ([`explicit_source`]);
/// `explicit_path`: the path it named.
pub fn location_notice(
    explicit: Option<CandidateSource>,
    explicit_path: Option<&Path>,
    live: &Path,
) -> Option<String> {
    match explicit {
        Some(CandidateSource::Flag | CandidateSource::Env) if explicit_path != Some(live) => {
            Some(explicit_notice(live))
        }
        _ => None,
    }
}

fn explicit_notice(live: &Path) -> String {
    format!(
        "The updated dictionary is in {}. It will be used on the next start only if you start \
         without --db / OPENDICT_DB.",
        live.display()
    )
}

/// The explicit `--db` / `OPENDICT_DB` choice of a `locate_db` result, if any (then it is
/// the only candidate).
pub fn explicit_source(
    loc: &dict_core::DbLocation,
) -> Option<(CandidateSource, std::path::PathBuf)> {
    loc.tried
        .first()
        .filter(|c| matches!(c.source, CandidateSource::Flag | CandidateSource::Env))
        .map(|c| (c.source, c.path.clone()))
}

// ---- UI ------------------------------------------------------------------------------------

/// The confirmation dialog. `allowed`: `Err(reason)` disables "Download and update" (bench
/// mode, no data dir). Returns `Some(true)` to start, `Some(false)` to close.
pub fn confirm_dialog(ctx: &egui::Context, allowed: Result<(), &str>) -> Option<bool> {
    let mut out = None;
    let modal = egui::Modal::new(egui::Id::unique("update_confirm")).show(ctx, |ui| {
        ui.set_max_width(34.0 * ui.text_style_height(&egui::TextStyle::Body));
        ui.scope_builder(
            UiBuilder::new()
                .accessibility_label("Update the dictionary")
                .accessibility_role(accesskit::Role::Dialog),
            |ui| {
                ui.label(
                    RichText::new("Update the dictionary")
                        .strong()
                        .color(ui.visuals().hyperlink_color),
                );
                ui.separator();
                let hosts = join_and(&hosts(updater::SOURCES_TOML));
                ui.label(format!(
                    "This downloads about {} from {hosts} and needs about {} of free disk space.",
                    bytes_text(updater::APPROX_DOWNLOAD_BYTES),
                    bytes_text(updater::APPROX_DISK_NEEDED_BYTES),
                ));
                ui.label(format!(
                    "The download takes {}; building the dictionary then takes a minute or two.",
                    time_range_text(updater::APPROX_DOWNLOAD_BYTES)
                ));
                ui.add_space(4.0);
                ui.label(
                    "The dictionary stays usable meanwhile; the new one replaces it when it is \
                     ready. You can cancel at any time.",
                );
                ui.weak("This is the only time the app goes online.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let mut go =
                        ui.add_enabled(allowed.is_ok(), egui::Button::new("Download and update"));
                    if let Err(why) = allowed {
                        go = go.on_disabled_hover_text(why);
                    }
                    if go.clicked() {
                        out = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        out = Some(false);
                    }
                });
                if let Err(why) = allowed {
                    ui.colored_label(ui.visuals().warn_fg_color, why);
                }
            },
        );
    });
    if out.is_none() && modal.should_close() {
        out = Some(false);
    }
    out
}

/// The status strip's contents (the app puts it in a bottom panel on every screen).
pub fn strip(ui: &mut Ui, update: &Update, now: Instant) -> Option<StripAction> {
    let mut action = None;
    let dismiss = |ui: &mut Ui, action: &mut Option<StripAction>| {
        let x = ui.small_button("×").on_hover_text("Dismiss");
        x.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, true, "Dismiss notice"));
        if x.clicked() {
            *action = Some(StripAction::Dismiss);
        }
    };
    ui.scope_builder(
        UiBuilder::new()
            .accessibility_label("Database update")
            .accessibility_role(accesskit::Role::Status),
        |ui| match &update.state {
            State::Idle | State::Confirming => {}
            State::Running(r) => {
                ui.horizontal(|ui| {
                    let text = if r.cancelling {
                        "Cancelling…".to_owned()
                    } else {
                        r.progress.as_ref().map_or_else(
                            || "Starting the update…".to_owned(),
                            |p| stage_text(&p.stage),
                        )
                    };
                    let fraction = r.progress.as_ref().map_or(0.0, |p| p.fraction);
                    let cancel = ui.add_enabled(!r.cancelling, egui::Button::new("Cancel"));
                    cancel.widget_info(|| {
                        WidgetInfo::labeled(
                            accesskit::Role::Button,
                            !r.cancelling,
                            "Cancel the update",
                        )
                    });
                    if cancel.clicked() {
                        action = Some(StripAction::Cancel);
                    }
                    ui.weak(elapsed_text(now.saturating_duration_since(r.started)));
                    ui.add(
                        egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                            .desired_width(160.0)
                            .corner_radius(0)
                            .show_percentage(),
                    );
                    ui.label(text);
                });
            }
            State::Swapping(_) => {
                ui.label("Replacing the dictionary…");
            }
            State::Done { notice } => {
                ui.horizontal_wrapped(|ui| {
                    dismiss(ui, &mut action);
                    ui.label("The dictionary was updated.");
                    if let Some(n) = notice {
                        ui.colored_label(ui.visuals().warn_fg_color, n);
                    }
                });
            }
            State::Failed(msg) => {
                ui.horizontal_wrapped(|ui| {
                    dismiss(ui, &mut action);
                    ui.colored_label(ui.visuals().error_fg_color, msg);
                });
            }
            State::Cancelled => {
                ui.horizontal_wrapped(|ui| {
                    dismiss(ui, &mut action);
                    ui.label(CANCELLED_TEXT);
                });
            }
            State::SwapFailed { error, .. } => {
                // No "×" here (see `Update::dismiss`): "Retry swap" must stay reachable.
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Retry swap").clicked() {
                        action = Some(StripAction::RetrySwap);
                    }
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        format!(
                            "The new dictionary is ready but could not replace the old one: \
                             {error}. Your dictionary was not changed."
                        ),
                    );
                });
            }
        },
    );
    action
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use dict_core::{Candidate, DbLocation};
    use importer::Progress as ImportProgress;

    use super::*;

    fn import(phase: Phase) -> Stage {
        Stage::Import(ImportProgress {
            phase,
            ..ImportProgress::default()
        })
    }

    #[test]
    fn stage_texts() {
        let dl = |index, count, done, total| Stage::Download {
            source_id: "kaikki-raw".into(),
            index,
            count,
            bytes_done: done,
            bytes_total: total,
        };
        assert_eq!(
            stage_text(&dl(0, 2, 1_234_000_000, Some(3_100_000_000))),
            "Downloading Wiktionary data (1 of 2): 1.2 / 3.1 GB"
        );
        assert_eq!(
            stage_text(&dl(0, 2, 5_000_000, Some(3_100_000_000))),
            "Downloading Wiktionary data (1 of 2): 0.0 / 3.1 GB"
        );
        assert_eq!(
            stage_text(&dl(0, 1, 412_000_000, None)),
            "Downloading Wiktionary data: 412 MB"
        );
        let wn = Stage::Download {
            source_id: "oewn".into(),
            index: 1,
            count: 2,
            bytes_done: 12_000_000,
            bytes_total: Some(25_000_000),
        };
        assert_eq!(stage_text(&wn), "Downloading WordNet (2 of 2): 12 / 25 MB");
        let moby = Stage::Download {
            source_id: "moby".into(),
            index: 1,
            count: 3,
            bytes_done: 12_000_000,
            bytes_total: Some(25_000_000),
        };
        assert_eq!(
            stage_text(&moby),
            "Downloading Moby Thesaurus (2 of 3): 12 / 25 MB"
        );
        let other = Stage::Download {
            source_id: "new-source".into(),
            index: 0,
            count: 1,
            bytes_done: 2_000,
            bytes_total: Some(0),
        };
        assert_eq!(stage_text(&other), "Downloading new-source: 2 kB");

        let reading = Stage::Import(ImportProgress {
            phase: Phase::Reading,
            bytes_read: 250,
            bytes_total: 1000,
            ..ImportProgress::default()
        });
        assert_eq!(
            stage_text(&reading),
            "Building the dictionary: reading Wiktionary data (25 %)…"
        );
        let writing = Stage::Import(ImportProgress {
            phase: Phase::Writing,
            rows_written: 1_234_567,
            ..ImportProgress::default()
        });
        assert_eq!(
            stage_text(&writing),
            "Building the dictionary: writing rows (1,234,567)…"
        );
        for (phase, text) in [
            (Phase::Wordnet, "reading WordNet and Moby Thesaurus…"),
            (Phase::Reading, "reading Wiktionary data…"),
            (Phase::Resolving, "linking inflected forms to their lemmas…"),
            (Phase::Writing, "writing rows…"),
            (Phase::Indexing, "indexing…"),
            (Phase::FullText, "building the full-text index…"),
            (Phase::Analyze, "analyzing…"),
            (Phase::Vacuum, "compacting the file…"),
            (Phase::Finishing, "finishing…"),
        ] {
            assert_eq!(
                stage_text(&import(phase)),
                format!("Building the dictionary: {text}")
            );
        }
        assert_eq!(
            stage_text(&Stage::Cleanup),
            "Removing the downloaded files…"
        );
    }

    #[test]
    fn every_source_has_a_plain_name() {
        // A new source in sources.toml must not show its raw id in the progress text.
        for source in updater::Sources::embedded().sources {
            assert_ne!(source_name(&source.id), source.id, "{}", source.id);
        }
        assert_eq!(source_name("moby"), "Moby Thesaurus");
    }

    #[test]
    fn dialog_numbers() {
        assert_eq!(bytes_text(updater::APPROX_DOWNLOAD_BYTES), "3.1 GB");
        assert_eq!(bytes_text(updater::APPROX_DISK_NEEDED_BYTES), "2.0 GB");
    }

    #[test]
    fn sizes_and_times() {
        assert_eq!(bytes_text(3_100_000_000), "3.1 GB");
        assert_eq!(bytes_text(1_500_000_000), "1.5 GB");
        assert_eq!(bytes_text(412_400_000), "412 MB");
        assert_eq!(bytes_text(999), "1 kB");
        assert_eq!(elapsed_text(Duration::from_secs(83)), "1:23");
        assert_eq!(elapsed_text(Duration::from_secs(5)), "0:05");
        assert_eq!(elapsed_text(Duration::from_secs(3725)), "1:02:05");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(12), "12");
    }

    #[test]
    fn time_range() {
        // 3.1 GB: 124 s at 200 Mbit/s, 496 s at 50 Mbit/s.
        assert_eq!(download_minutes(3_100_000_000, 200.0), 2);
        assert_eq!(download_minutes(3_100_000_000, 50.0), 8);
        assert_eq!(download_minutes(1_000, 50.0), 1, "never 0 minutes");
        // 3.1 GB: 3100 s at 8 Mbit/s, 4960 s at 5 Mbit/s.
        assert_eq!(
            time_range_text(3_100_000_000),
            "roughly 52–83 minutes (the download server sends only about 5–8 Mbit/s)"
        );
        assert_eq!(
            time_range_text(1_000),
            "roughly 1 minute (the download server sends only about 5–8 Mbit/s)"
        );
    }

    #[test]
    fn hosts_of_the_sources() {
        assert_eq!(
            hosts(updater::SOURCES_TOML),
            ["kaikki.org", "github.com", "raw.githubusercontent.com"]
        );
        assert_eq!(
            hosts("url = \"https://a.org:8080/x\"\nurl=\"http://a.org/y\"\nurls = 1\n"),
            ["a.org"]
        );
        assert_eq!(
            join_and(&["a".into(), "b".into(), "c".into()]),
            "a, b and c"
        );
        assert_eq!(join_and(&["a".into()]), "a");
    }

    #[test]
    fn explicit_location_notice() {
        let live = PathBuf::from("/data/dict.db");
        let other = PathBuf::from("/elsewhere/dict.db");
        for s in [CandidateSource::Flag, CandidateSource::Env] {
            let n = location_notice(Some(s), Some(&other), &live).expect("a notice");
            assert!(n.contains("/data/dict.db"), "{n}");
            assert!(n.contains("--db / OPENDICT_DB"), "{n}");
            // An explicit choice of the data dir's own file: it was replaced, no notice.
            assert_eq!(location_notice(Some(s), Some(&live), &live), None);
        }
        // Found by the search order (or not at all): the data dir comes first next time.
        assert_eq!(location_notice(None, None, &live), None);
        for s in [
            CandidateSource::DataDir,
            CandidateSource::Bundled,
            CandidateSource::ExeDir,
            CandidateSource::AppBundleDir,
        ] {
            assert_eq!(location_notice(Some(s), Some(&other), &live), None);
        }

        let cand = |source, path: &str, exists| Candidate {
            source,
            path: path.into(),
            exists,
        };
        let loc = DbLocation {
            found: None,
            tried: vec![cand(CandidateSource::Env, "/e/dict.db", false)],
        };
        assert_eq!(
            explicit_source(&loc),
            Some((CandidateSource::Env, PathBuf::from("/e/dict.db")))
        );
        let loc = DbLocation {
            found: Some("/x/dict.db".into()),
            tried: vec![
                cand(CandidateSource::DataDir, "/d/dict.db", false),
                cand(CandidateSource::ExeDir, "/x/dict.db", true),
            ],
        };
        assert_eq!(explicit_source(&loc), None);
    }

    fn outcome(staging: &str) -> UpdateOutcome {
        UpdateOutcome {
            staging: staging.into(),
            import_stats: Default::default(),
        }
    }

    /// Polls until the worker's result arrived (or 10 s passed).
    fn wait(u: &mut Update) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while matches!(u.state, State::Running(_)) && Instant::now() < deadline {
            u.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn running_progress(u: &Update) -> Option<Progress> {
        match &u.state {
            State::Running(r) => r.progress.clone(),
            _ => None,
        }
    }

    #[test]
    fn state_machine_happy_path() {
        let mut u = Update::default();
        assert_eq!(u.state.name(), "idle");
        assert!(!u.strip_visible());
        // Start only from the dialog.
        assert!(!u.start(
            |_: &mut dyn FnMut(Progress), _: &AtomicBool| Ok(outcome("x")),
            || {}
        ));
        assert!(u.request());
        assert!(u.confirming() && !u.strip_visible());
        u.close_confirm();
        assert_eq!(u.state.name(), "idle");
        assert!(u.request());

        let (go_tx, go_rx) = mpsc::channel::<()>();
        let repaints = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let r2 = Arc::clone(&repaints);
        let job = move |p: &mut dyn FnMut(Progress), _: &AtomicBool| {
            p(Progress {
                stage: Stage::Cleanup,
                fraction: 0.5,
            });
            go_rx.recv().unwrap();
            Ok(outcome("/tmp/dict.db.new"))
        };
        assert!(u.start(job, move || {
            r2.fetch_add(1, Ordering::Relaxed);
        }));
        assert!(u.busy() && u.strip_visible());
        // No double start: neither the button nor a second confirm does anything.
        assert!(!u.request());
        assert!(!u.start(
            |_: &mut dyn FnMut(Progress), _: &AtomicBool| Ok(outcome("y")),
            || {}
        ));
        let deadline = Instant::now() + Duration::from_secs(10);
        while running_progress(&u).is_none() && Instant::now() < deadline {
            u.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(running_progress(&u).unwrap().fraction, 0.5);
        go_tx.send(()).unwrap();
        wait(&mut u);
        assert_eq!(u.state.name(), "swapping");
        assert!(u.busy() && !u.request());
        assert!(repaints.load(Ordering::Relaxed) >= 2, "progress + finish");
        assert_eq!(
            u.pending_swap().unwrap().staging,
            PathBuf::from("/tmp/dict.db.new")
        );

        // A failed swap keeps the outcome for "Retry swap", and "×" cannot throw it away.
        u.swapped(SwapResult::SwapFailed("denied".into()));
        assert_eq!(u.state.name(), "swap-failed");
        assert!(!u.request(), "no new update over a kept staging file");
        u.dismiss();
        assert_eq!(
            u.state.name(),
            "swap-failed",
            "dismiss keeps Retry reachable"
        );
        assert!(u.retry_swap());
        assert_eq!(u.state.name(), "swapping");
        u.swapped(SwapResult::Done {
            notice: Some("n".into()),
        });
        assert!(matches!(&u.state, State::Done { notice: Some(n) } if n == "n"));
        assert!(!u.busy());
        u.dismiss();
        assert_eq!(u.state.name(), "idle");
        // After Done another update may start.
        assert!(u.request());
    }

    #[test]
    fn open_failure_after_the_swap() {
        let mut u = Update {
            state: State::Swapping(outcome("s")),
        };
        u.swapped(SwapResult::OpenFailed("bad".into()));
        let State::Failed(m) = &u.state else {
            panic!("{}", u.state.name())
        };
        assert!(m.contains("bad") && m.contains("replaced"), "{m}");
        // `swapped` outside `Swapping` does nothing.
        u.swapped(SwapResult::Done { notice: None });
        assert_eq!(u.state.name(), "failed");
    }

    #[test]
    fn cancel_while_running() {
        let mut u = Update::default();
        u.request();
        let job = |_: &mut dyn FnMut(Progress), cancel: &AtomicBool| {
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(updater::Error::Cancelled)
        };
        assert!(u.start(job, || {}));
        u.cancel();
        assert!(matches!(&u.state, State::Running(r) if r.cancelling));
        assert!(u.busy());
        wait(&mut u);
        assert_eq!(u.state.name(), "cancelled");
        u.dismiss();
        assert_eq!(u.state.name(), "idle");
    }

    #[test]
    fn cancel_after_the_build_finished_drops_the_new_db() {
        let dir = crate::test_db::TempDir::new("update-late-cancel");
        let staging = dir.0.join("dict.db.new");
        std::fs::write(&staging, "new").unwrap();
        let s2 = staging.clone();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let mut u = Update::default();
        u.request();
        u.start(
            move |_: &mut dyn FnMut(Progress), _: &AtomicBool| {
                go_rx.recv().unwrap();
                Ok(UpdateOutcome {
                    staging: s2,
                    import_stats: Default::default(),
                })
            },
            || {},
        );
        u.cancel();
        go_tx.send(()).unwrap();
        wait(&mut u);
        assert_eq!(u.state.name(), "cancelled");
        assert!(!staging.exists());
    }

    #[test]
    fn errors_and_panics_fail_cleanly() {
        let mut u = Update::default();
        u.request();
        u.start(
            |_: &mut dyn FnMut(Progress), _: &AtomicBool| {
                Err(updater::Error::Http {
                    url: "https://kaikki.org/x".into(),
                    status: 503,
                })
            },
            || {},
        );
        wait(&mut u);
        let State::Failed(m) = &u.state else {
            panic!("{}", u.state.name())
        };
        assert_eq!(
            m,
            "Update failed: https://kaikki.org/x answered HTTP 503. Your dictionary was not \
             changed."
        );

        // A panicking job (e.g. a bug) ends as a failure, not a stuck "running".
        let mut u = Update::default();
        u.request();
        u.start(
            |_: &mut dyn FnMut(Progress),
             _: &AtomicBool|
             -> Result<UpdateOutcome, updater::Error> {
                panic!("boom (expected in this test)")
            },
            || {},
        );
        wait(&mut u);
        assert_eq!(u.state.name(), "failed");
    }

    #[test]
    fn progress_is_rate_limited_but_stage_changes_pass() {
        let mut u = Update::default();
        u.request();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let job = move |p: &mut dyn FnMut(Progress), _: &AtomicBool| {
            for i in 0..1000u64 {
                p(Progress {
                    stage: Stage::Download {
                        source_id: "kaikki-raw".into(),
                        index: 0,
                        count: 2,
                        bytes_done: i,
                        bytes_total: None,
                    },
                    fraction: 0.0,
                });
            }
            p(Progress {
                stage: Stage::Cleanup,
                fraction: 1.0,
            });
            go_rx.recv().unwrap();
            Err(updater::Error::Cancelled)
        };
        let repaints = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let r2 = Arc::clone(&repaints);
        u.start(job, move || {
            r2.fetch_add(1, Ordering::Relaxed);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while running_progress(&u).map(|p| p.stage) != Some(Stage::Cleanup)
            && Instant::now() < deadline
        {
            u.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            running_progress(&u).map(|p| p.stage),
            Some(Stage::Cleanup),
            "the new stage is sent at once"
        );
        // 1000 calls in far less than 100 ms: the first download report and the cleanup
        // report (a new stage); a slow machine may add one or two.
        let n = repaints.load(Ordering::Relaxed);
        assert!((2..8).contains(&n), "{n} repaints");
        go_tx.send(()).unwrap();
        wait(&mut u);
        assert_eq!(u.state.name(), "cancelled");
    }

    #[test]
    fn bench_states() {
        for (s, name) in [
            ("progress", "running"),
            ("done", "done"),
            ("failed", "failed"),
            ("swap-failed", "swap-failed"),
        ] {
            let u = Update::bench(s.parse().unwrap());
            assert_eq!(u.state.name(), name);
        }
        assert!("download".parse::<BenchUpdate>().is_err());
        // The canned progress has no worker: cancel ends it at once, and nothing is polled.
        let mut u = Update::bench(BenchUpdate::Progress);
        assert!(!u.poll());
        u.cancel();
        assert_eq!(u.state.name(), "cancelled");
    }

    /// Every color the strip and the dialog paint, in both themes, is free of blue (SPEC
    /// "retro look"), the progress bar included.
    #[test]
    fn no_blue_in_the_strip_and_dialog() {
        let mut states = vec![Update::bench(BenchUpdate::Progress)];
        for b in [
            BenchUpdate::Done,
            BenchUpdate::Failed,
            BenchUpdate::SwapFailed,
        ] {
            states.push(Update::bench(b));
        }
        states.push(Update {
            state: State::Cancelled,
        });
        for choice in [
            crate::theme::ThemeChoice::Light,
            crate::theme::ThemeChoice::Dark,
        ] {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx, choice);
            let mut colors = Vec::new();
            for u in &states {
                for _ in 0..2 {
                    let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                        egui::Panel::bottom("update").show(ui, |ui| {
                            strip(ui, u, Instant::now());
                        });
                        confirm_dialog(ui.ctx(), Err("Off in bench mode."));
                    });
                    crate::theme::tests::shape_colors(&out.shapes, &mut colors);
                    out.drop_without_applying_deltas();
                }
            }
            assert!(colors.len() > 20, "{} colors", colors.len());
            crate::theme::tests::assert_no_blue(&colors, &format!("{choice:?}"));
        }
    }
}
