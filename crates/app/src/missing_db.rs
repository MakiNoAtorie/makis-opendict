//! The screen shown when there is no usable `dict.db`: what was tried, why it failed, where
//! to put one, and a "Download dictionary" button that starts the same update as Settings →
//! "Update database…" (checkpoint 7; it asks for confirmation first). Nothing goes online
//! unless the user presses it.

use dict_core::{DB_ENV_VAR, DB_FILE_NAME, DbLocation};
use eframe::egui::{self, RichText, Ui, UiBuilder, accesskit};

/// Why there is no dictionary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDb {
    /// Every path checked, with whether a file existed there.
    pub tried: Vec<(String, String, bool)>,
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
                .map(|c| {
                    (
                        c.source.describe().to_owned(),
                        c.path.display().to_string(),
                        c.exists,
                    )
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
        for (source, path, exists) in &self.tried {
            let state = if *exists { "found" } else { "missing" };
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!("  {source}:"));
                ui.label(path.as_str());
                ui.weak(format!("({state})"));
            });
        }
        if self.tried.is_empty() {
            ui.weak("  (none: no data directory and no executable path)");
        }
        ui.add_space(8.0);
        ui.label("Or put a dict.db in one of these places:");
        if let Some(d) = &self.data_dir {
            ui.horizontal_wrapped(|ui| {
                ui.weak("  data directory:");
                ui.label(d.as_str());
            });
        }
        ui.weak("  or next to the app's executable,");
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
            [(
                "OPENDICT_DB environment variable".to_owned(),
                "/nonexistent".to_owned(),
                false
            )]
        );
        assert_eq!(m.error, None);
    }
}
