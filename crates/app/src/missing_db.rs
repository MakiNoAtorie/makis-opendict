//! The screen shown when there is no usable `dict.db`: what was tried, why it failed, and
//! where to put one. No network and no download button (the in-app update is checkpoint 7).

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

    pub fn show(&self, ui: &mut Ui) {
        ui.scope_builder(
            UiBuilder::new()
                .accessibility_label("No dictionary database")
                .accessibility_role(accesskit::Role::Alert),
            |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.contents(ui));
            },
        );
    }

    fn contents(&self, ui: &mut Ui) {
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
        ui.label("To fix it, put a dict.db in one of these places:");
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
