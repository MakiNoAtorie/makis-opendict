//! makis-opendict: the egui/eframe GUI.
//!
//! Usage: `app [--db <path>]`. `--db` names the dictionary and wins over everything else
//! (SPEC "DB location"); other arguments are ignored.
//!
//! Env vars:
//! - `OPENDICT_DB`: the dictionary to open (see `dict_core::locate_db`).
//! - `OPENDICT_USER_DB`: where history and favorites are kept (default: `user.db` in the
//!   platform data dir; see `dict_core::user_db_path`).
//! - `OPENDICT_FONT=dejavu|fixedsys|unifont|cozette|iosevka`: overrides the persisted font.
//! - `OPENDICT_STATE_DIR=<dir>`: keep eframe's state (settings, window geometry, egui
//!   memory) in `<dir>/app.ron` instead of the platform data dir; `none` or empty: keep no
//!   state (nothing read or written). For scripted runs, screenshots and reviews.
//! - `OPENDICT_BENCH=1`: bench mode for `cargo xtask gui-bench` (prints `first-frame`, starts
//!   from default settings, never reads or writes the real state — persistence is off unless
//!   `OPENDICT_STATE_DIR` names a scratch dir, and even then nothing is saved — uses an
//!   in-memory `user.db`, registers no global hotkey); `OPENDICT_BENCH_QUERY=<word>` looks
//!   the word up and shows its first entry before that first frame, in the direction
//!   `OPENDICT_BENCH_DIR=es-en|en-es|syn` (default ES→EN). For screenshots,
//!   `OPENDICT_BENCH_SCREEN=settings|about|update-confirm` opens that screen (the last: the
//!   Settings screen with the "Update database" confirmation open),
//!   `OPENDICT_BENCH_UPDATE=progress|done|failed|swap-failed` shows a canned update status
//!   strip (no worker, no network: bench mode never starts an update), and
//!   `OPENDICT_BENCH_THEME=light|dark` fixes the theme.

// Release builds on Windows are GUI-subsystem programs: no console window next to the app.
// (Piped stdout, as `cargo xtask gui-bench` uses, still works.)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod app;
mod entry_view;
mod fonts;
mod hotkey;
mod keys;
mod lists;
mod missing_db;
mod nav;
mod prefs;
mod search;
mod settings;
#[cfg(test)]
mod test_db;
mod theme;
mod update;
mod user;

use eframe::egui;

/// The `--db <path>` / `--db=<path>` argument, if given. Other arguments are ignored (e.g.
/// the `-psn_…` that macOS may pass to apps started from Finder).
fn db_flag(args: impl IntoIterator<Item = std::ffi::OsString>) -> Option<std::path::PathBuf> {
    let mut args = args.into_iter();
    let mut found = None;
    while let Some(a) = args.next() {
        if a == "--db" {
            found = args.next().map(Into::into);
        } else if let Some(p) = a.to_str().and_then(|s| s.strip_prefix("--db=")) {
            found = Some(p.into());
        }
    }
    found.filter(|p: &std::path::PathBuf| !p.as_os_str().is_empty())
}

fn main() -> eframe::Result {
    let db_flag = db_flag(std::env::args_os().skip(1));
    let bench = app::Bench::from_env();
    let font_override = std::env::var("OPENDICT_FONT")
        .ok()
        .filter(|f| !f.is_empty());
    let state =
        settings::StateDir::from_env(std::env::var_os("OPENDICT_STATE_DIR"), bench.is_some());
    let persist = state.persists() && bench.is_none();
    let viewport = egui::ViewportBuilder::default()
        .with_title("makis-opendict")
        .with_inner_size([900.0, 600.0])
        .with_min_inner_size([480.0, 320.0])
        // Memory: eframe otherwise rasterises its default window icon (~10 MB of CG Image /
        // IOSurface on macOS). Packaged builds get their icon from the bundle.
        .with_icon(std::sync::Arc::new(egui::IconData::default()));
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport,
        // egui needs neither; both are already 0 by default, set explicitly to pin the choice.
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        // A bench run must measure the default window size, not a persisted one.
        persist_window: persist,
        persistence_path: state.persistence_path(),
        ..Default::default()
    };
    eframe::run_native(
        "makis-opendict",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::App::new(
                cc,
                db_flag.as_deref(),
                bench,
                font_override,
                persist,
            )))
        }),
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::db_flag;

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn db_flag_forms() {
        assert_eq!(db_flag(args(&[])), None);
        assert_eq!(db_flag(args(&["-psn_0_123"])), None);
        assert_eq!(
            db_flag(args(&["--db", "/x/dict.db"])),
            Some(PathBuf::from("/x/dict.db"))
        );
        assert_eq!(
            db_flag(args(&["--db=C:\\d b\\dict.db"])),
            Some(PathBuf::from("C:\\d b\\dict.db"))
        );
        // The last one wins; a missing or empty value is no flag.
        assert_eq!(
            db_flag(args(&["--db", "a", "--db", "b"])),
            Some(PathBuf::from("b"))
        );
        assert_eq!(db_flag(args(&["--db"])), None);
        assert_eq!(db_flag(args(&["--db="])), None);
    }
}
