//! The screen shown when there is no usable `dict.db`: what was tried, why it failed, where
//! to put one, and a "Download dictionary" button that starts the same update as Settings →
//! "Update database…" (checkpoint 7; it asks for confirmation first). Nothing goes online
//! unless the user presses it.

use std::path::Path;
use std::sync::OnceLock;

use dict_core::{CandidateSource, DB_ENV_VAR, DB_FILE_NAME, DbLocation};
use eframe::egui::{self, RichText, Ui, UiBuilder, accesskit};

/// An error in the command line (an unusable `--db`), set once by `main` before the app
/// starts and shown at the top of the screen.
static FLAG_ERROR: OnceLock<&'static str> = OnceLock::new();

/// Records a command-line error to show on the screen (the first one wins).
pub fn set_flag_error(msg: &'static str) {
    let _ = FLAG_ERROR.set(msg);
}

/// macOS runs a quarantined app that was not moved by the user from a randomised read-only
/// copy under `/AppTranslocation/`, so "next to the .app" is not where the user put it.
const TRANSLOCATION_MARKER: &str = "/AppTranslocation/";

/// The hint for App Translocation, if `exe` runs from there (`mac`: on macOS).
fn translocation_hint(exe: Option<&Path>, mac: bool) -> Option<&'static str> {
    let translocated = mac
        && exe.is_some_and(|e| {
            e.to_string_lossy()
                .replace('\\', "/")
                .contains(TRANSLOCATION_MARKER)
        });
    translocated.then_some(
        "macOS started this app from a temporary, read-only copy (App Translocation), so it \
         cannot see a dict.db placed next to it. Quit the app, move it out of Downloads (for \
         example to Applications) in Finder, and open it again.",
    )
}

/// The places to suggest for a `dict.db`: the data dir and the executable-relative folders
/// that were really checked (`tried`; the bundled copy and the `.app` folder are listed only
/// when the executable is in a bundle). The bundled copy is not offered as a place to put a
/// file by hand, because it is part of the app.
fn suggested_places(data_dir: Option<&str>, tried: &[Tried]) -> Vec<String> {
    let mut v: Vec<String> = data_dir
        .map(|d| format!("data directory: {d}"))
        .into_iter()
        .collect();
    for t in tried {
        if [CandidateSource::ExeDir, CandidateSource::AppBundleDir]
            .iter()
            .any(|s| s.describe() == t.source)
        {
            v.push(format!("{}: {}", t.source, t.path));
        }
    }
    v
}

/// One place that was checked for a `dict.db`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tried {
    /// Where the path came from (`CandidateSource::describe`).
    pub source: String,
    pub path: String,
    /// Whether a file existed there.
    pub exists: bool,
}

/// Why there is no dictionary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDb {
    /// Every path checked, with whether a file existed there.
    pub tried: Vec<Tried>,
    /// The error of opening the DB that was found, if any (not a dictionary, incompatible
    /// schema, SQLite error).
    pub error: Option<String>,
    /// Where a DB should go: the platform data dir, if known.
    pub data_dir: Option<String>,
}

impl MissingDb {
    pub fn new(loc: &DbLocation, error: Option<String>) -> Self {
        Self {
            tried: loc
                .tried
                .iter()
                .map(|c| Tried {
                    source: c.source.describe().to_owned(),
                    path: c.path.display().to_string(),
                    exists: c.exists,
                })
                .collect(),
            error,
            data_dir: dict_core::data_dir().map(|d| d.display().to_string()),
        }
    }

    /// Draws the screen. `busy`: an update is running (the button is off). Returns whether
    /// "Download dictionary" was clicked.
    pub fn show(&self, ui: &mut Ui, busy: bool) -> bool {
        let mut clicked = false;
        ui.scope_builder(
            UiBuilder::new()
                .accessibility_label("No dictionary database")
                .accessibility_role(accesskit::Role::Alert),
            |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| clicked = self.contents(ui, busy));
            },
        );
        clicked
    }

    fn contents(&self, ui: &mut Ui, busy: bool) -> bool {
        let accent = ui.visuals().hyperlink_color;
        ui.label(
            RichText::new("No dictionary database")
                .text_style(egui::TextStyle::Heading)
                .color(accent),
        );
        ui.add_space(8.0);
        if let Some(msg) = FLAG_ERROR.get() {
            ui.label(RichText::new(*msg).color(ui.visuals().error_fg_color));
        }
        if let Some(hint) = translocation_hint(
            std::env::current_exe().ok().as_deref(),
            cfg!(target_os = "macos"),
        ) {
            ui.label(RichText::new(hint).color(ui.visuals().warn_fg_color));
        }
        match &self.error {
            Some(e) => {
                ui.label("A database file was found but cannot be used:");
                ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
            }
            None => {
                ui.label(format!("{DB_FILE_NAME} was not found."));
            }
        }
        ui.add_space(8.0);
        let mut clicked = false;
        ui.horizontal_wrapped(|ui| {
            let b = ui.add_enabled(!busy, egui::Button::new("Download dictionary…"));
            b.widget_info(|| {
                egui::WidgetInfo::labeled(accesskit::Role::Button, !busy, "Download dictionary")
            });
            clicked = b.clicked();
            if busy {
                ui.weak("Downloading (see the bar at the bottom)…");
            } else {
                ui.weak(format!(
                    "Downloads the open data (about {}) and builds the dictionary in the data \
                     directory. Asks first.",
                    crate::update::bytes_text(updater::APPROX_DOWNLOAD_BYTES)
                ));
            }
        });
        ui.add_space(8.0);
        ui.label("Places checked, in order:");
        for t in &self.tried {
            let state = if t.exists { "found" } else { "missing" };
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!("  {}:", t.source));
                ui.label(t.path.as_str());
                ui.weak(format!("({state})"));
            });
        }
        if self.tried.is_empty() {
            ui.weak("  (none: no data directory and no executable path)");
        }
        ui.add_space(8.0);
        ui.label("Or put a dict.db in one of these places:");
        for place in suggested_places(self.data_dir.as_deref(), &self.tried) {
            ui.horizontal_wrapped(|ui| {
                ui.weak("  ");
                ui.label(place);
            });
        }
        ui.weak(format!(
            "  or point the {DB_ENV_VAR} environment variable at it."
        ));
        ui.add_space(8.0);
        ui.label("To build one from the open dumps (developer setup):");
        ui.monospace("  cargo xtask fetch");
        ui.monospace("  cargo run --release -p importer -- build --data data/raw --out dict.db");
        ui.add_space(8.0);
        ui.weak("Then restart the app.");
        clicked
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use dict_core::{Candidate, CandidateSource};

    use super::*;

    #[test]
    fn lists_what_was_tried() {
        let loc = DbLocation {
            found: None,
            tried: vec![Candidate {
                source: CandidateSource::Env,
                path: PathBuf::from("/nonexistent"),
                exists: false,
            }],
        };
        let m = MissingDb::new(&loc, None);
        assert_eq!(
            m.tried,
            [Tried {
                source: "OPENDICT_DB environment variable".to_owned(),
                path: "/nonexistent".to_owned(),
                exists: false
            }]
        );
        assert_eq!(m.error, None);
    }

    fn tried(source: CandidateSource, path: &str) -> Tried {
        Tried {
            source: source.describe().to_owned(),
            path: path.to_owned(),
            exists: false,
        }
    }

    #[test]
    fn help_lists_the_places_that_were_checked() {
        let t = [
            tried(CandidateSource::DataDir, "/d/dict.db"),
            tried(
                CandidateSource::Bundled,
                "/A.app/Contents/Resources/dict.db",
            ),
            tried(CandidateSource::ExeDir, "/A.app/Contents/MacOS/dict.db"),
            tried(CandidateSource::AppBundleDir, "/dict.db"),
        ];
        let v = suggested_places(Some("/d"), &t);
        assert_eq!(
            v,
            [
                "data directory: /d",
                "next to the executable: /A.app/Contents/MacOS/dict.db",
                "next to the .app bundle: /dict.db",
            ]
        );
        // The bundled copy is listed under "Places checked" but not suggested for hand copies.
        // An explicit flag checks nothing else: no executable-relative suggestions.
        let flag = [tried(CandidateSource::Flag, "/x")];
        assert_eq!(suggested_places(None, &flag), Vec::<String>::new());
    }

    #[test]
    fn translocation_is_detected_only_on_macos() {
        let t = Path::new(
            "/private/var/folders/T/AppTranslocation/1234-5678/d/Maki.app/Contents/MacOS/app",
        );
        assert!(translocation_hint(Some(t), true).is_some());
        assert!(translocation_hint(Some(t), false).is_none());
        let normal = Path::new("/Applications/Maki.app/Contents/MacOS/app");
        assert!(translocation_hint(Some(normal), true).is_none());
        assert!(translocation_hint(None, true).is_none());
    }

    /// Whether `show` reported a click, and whether the "Download dictionary" button node
    /// is disabled, in one frame of the screen.
    fn button_state(m: &MissingDb, busy: bool) -> (bool, Option<bool>) {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut clicked = false;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| clicked = m.show(ui, busy));
        let update = out.platform_output.accesskit_update.clone();
        let disabled = update
            .expect("accesskit is on")
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Download dictionary"))
            .map(|(_, n)| n.is_disabled());
        out.drop_without_applying_deltas();
        (clicked, disabled)
    }

    #[test]
    fn the_button_is_off_while_an_update_runs() {
        let m = MissingDb {
            tried: Vec::new(),
            error: None,
            data_dir: None,
        };
        assert_eq!(button_state(&m, false), (false, Some(false)));
        assert_eq!(button_state(&m, true), (false, Some(true)));
    }

    #[test]
    fn the_error_branch_draws() {
        let m = MissingDb {
            tried: vec![tried(CandidateSource::Flag, "/x")],
            error: Some("not a dictionary".into()),
            data_dir: Some("/d".into()),
        };
        assert_eq!(button_state(&m, false), (false, Some(false)));
    }
}
