//! The application state and the top-level layout: search bar with the direction toggle on
//! top, results on the left, the entry in the middle; or the missing-DB screen.

use std::io::Write as _;
use std::path::Path;

use dict_core::{Dict, Direction, EntryId, Lang, locate_db};
use eframe::egui::{self, Id, Ui, UiBuilder, accesskit};

use crate::entry_view::{EntryModel, EntryView, Link};
use crate::fonts;
use crate::missing_db::MissingDb;
use crate::search::{Refresh, Search};
use crate::settings::Settings;
use crate::theme;

/// Bench mode (`OPENDICT_BENCH=1`, used by `cargo xtask gui-bench`): prints `first-frame`
/// once the window has content on screen; with `OPENDICT_BENCH_QUERY=<word>` that content
/// includes the lookup of the word and its first hit's entry.
#[derive(Debug, Clone, Default)]
pub struct Bench {
    pub query: Option<String>,
    /// `OPENDICT_BENCH_DIR=es-en|en-es|syn`: the direction of the query (default ES→EN).
    pub direction: Option<Direction>,
}

impl Bench {
    pub fn from_env() -> Option<Self> {
        (std::env::var("OPENDICT_BENCH").as_deref() == Ok("1")).then(|| Bench {
            query: std::env::var("OPENDICT_BENCH_QUERY")
                .ok()
                .filter(|q| !q.is_empty()),
            direction: std::env::var("OPENDICT_BENCH_DIR")
                .ok()
                .and_then(|d| d.parse().ok()),
        })
    }
}

enum Db {
    Ready(Dict),
    Missing(MissingDb),
}

/// Finds and opens `dict.db` (`--db`, `OPENDICT_DB`, data dir, next to the executable).
fn open_db(db_flag: Option<&Path>) -> Db {
    let loc = locate_db(db_flag);
    let Some(path) = &loc.found else {
        return Db::Missing(MissingDb::new(&loc, None));
    };
    match Dict::open(path) {
        Ok(d) => Db::Ready(d),
        Err(e) => Db::Missing(MissingDb::new(&loc, Some(e.to_string()))),
    }
}

pub struct App {
    settings: Settings,
    db: Db,
    search: Search,
    /// The entry on screen and the result row it belongs to.
    entry: Option<(EntryId, EntryView)>,
    /// An error to show in place of the entry (a failed entry load).
    entry_error: Option<String>,
    bench: Option<Bench>,
    frames: u64,
}

impl App {
    /// Called once before the first frame. `db_flag`: the `--db` argument. `font_override`:
    /// `OPENDICT_FONT`, which wins over the persisted font (for benchmarks).
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        db_flag: Option<&Path>,
        bench: Option<Bench>,
        font_override: Option<String>,
    ) -> Self {
        // Bench runs start from defaults, so a persisted direction cannot change what is
        // measured.
        let mut settings = if bench.is_some() {
            Settings::default()
        } else {
            Settings::load(cc.storage)
        };
        if let Some(f) = font_override {
            settings.font = fonts::by_key(&f).key.to_owned();
        }
        fonts::install(&cc.egui_ctx, settings.font());
        theme::install(&cc.egui_ctx);

        if let Some(d) = bench.as_ref().and_then(|b| b.direction) {
            settings.set_direction(d);
        }
        let mut search = Search::new(settings.direction());
        if let Some(q) = bench.as_ref().and_then(|b| b.query.clone()) {
            search.query = q;
        }
        Self {
            db: open_db(db_flag),
            settings,
            search,
            entry: None,
            entry_error: None,
            bench,
            frames: 0,
        }
    }

    /// Re-runs the search if its input changed, and loads the selected entry.
    fn refresh(&mut self) {
        let Db::Ready(dict) = &self.db else { return };
        if self.search.refresh(dict) == Refresh::Changed {
            self.load_selected();
        }
    }

    /// Loads the selected row's entry unless it is already shown.
    fn load_selected(&mut self) {
        let Db::Ready(dict) = &self.db else { return };
        let Some(row) = self.search.selected_row() else {
            self.entry = None;
            self.entry_error = None;
            return;
        };
        match dict.entry(row.id) {
            Ok(e) => {
                let model = EntryModel::build(&e, &row.forms, self.search.direction);
                self.entry = Some((row.id, EntryView::new(model)));
                self.entry_error = None;
            }
            Err(e) => {
                self.entry = None;
                self.entry_error = Some(e.to_string());
            }
        }
    }

    fn set_direction(&mut self, d: Direction) {
        self.search.direction = d;
        self.settings.set_direction(d);
    }

    /// A click on a word: look it up in its language. English words keep the Synonyms
    /// direction if it is on. (History and back/forward are checkpoint 5.)
    fn follow(&mut self, link: Link) {
        let dir = match (link.lang, self.search.direction) {
            (Lang::Es, _) => Direction::EsEn,
            (Lang::En, Direction::Synonyms) => Direction::Synonyms,
            (Lang::En, _) => Direction::EnEs,
        };
        self.set_direction(dir);
        self.search.query = link.target;
        self.refresh();
    }

    fn search_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Search:");
            let edit = egui::TextEdit::singleline(&mut self.search.query)
                .id(Id::unique("search"))
                .hint_text("a word in either language")
                .desired_width((ui.available_width() - 330.0).max(120.0));
            let resp = ui.add(edit).labelled_by(label.id);
            if self.frames == 1 {
                resp.request_focus();
            }
            ui.add_space(8.0);
            let mut chosen = None;
            ui.scope_builder(
                UiBuilder::new()
                    .accessibility_label("Direction")
                    .accessibility_role(accesskit::Role::RadioGroup),
                |ui| {
                    ui.horizontal(|ui| {
                        for d in Direction::ALL {
                            let on = self.search.direction == d;
                            if ui.selectable_label(on, d.label()).clicked() && !on {
                                chosen = Some(d);
                            }
                        }
                    });
                },
            );
            if let Some(d) = chosen {
                self.set_direction(d);
            }
        });
    }

    fn main_ui(&mut self, ui: &mut Ui) {
        egui::Panel::top("search_bar").show(ui, |ui| {
            ui.add_space(4.0);
            self.search_bar(ui);
            ui.add_space(4.0);
        });
        // Query or direction changed: new results (cheap: lookup p95 < 1 ms).
        self.refresh();

        let mut reselected = false;
        egui::Panel::left("results")
            .resizable(true)
            .default_size(280.0)
            .show(ui, |ui| {
                if let Db::Ready(dict) = &self.db {
                    reselected = self.search.show_list(ui, dict);
                }
            });
        if reselected {
            self.load_selected();
        }

        let mut clicked = None;
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(e) = &self.search.error {
                ui.colored_label(ui.visuals().error_fg_color, e);
            } else if let Some(e) = &self.entry_error {
                ui.colored_label(ui.visuals().error_fg_color, e);
            } else if let Some((_, view)) = &mut self.entry {
                clicked = view.show(ui);
            } else if self.search.query.trim().is_empty() {
                ui.weak("Type a word to look it up.");
            }
        });
        if let Some(link) = clicked {
            self.follow(link);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frames += 1;
        match &self.db {
            Db::Missing(m) => {
                egui::CentralPanel::default().show(ui, |ui| m.show(ui));
            }
            Db::Ready(_) => self.main_ui(ui),
        }
        // Frame 1 is built here and painted right after this call returns. Asking for one
        // more frame means the 2nd `ui` call only happens once frame 1 was submitted and
        // swapped, so `first-frame` is printed when the window already has content on screen.
        if self.frames == 1 {
            ui.ctx().request_repaint();
        } else if self.frames == 2 && self.bench.is_some() {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "first-frame");
            let _ = out.flush();
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.bench.is_none() {
            self.settings.save(storage);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The missing-DB screen gets the explicit path and, for a file that is not a
    /// dictionary, the reason. (Schema-version refusals are tested in dict-cli's goldens.)
    #[test]
    fn open_db_failures_become_the_missing_db_screen() {
        let dir = std::env::temp_dir().join(format!("app-open-db-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let not_dict = dir.join("dict.db");
        std::fs::write(&not_dict, "hello, not SQLite").unwrap();

        // An explicit --db that does not exist: only it is tried, no error to show.
        let Db::Missing(m) = open_db(Some(&dir.join("nope.db"))) else {
            panic!("opened a DB")
        };
        assert_eq!(m.tried.len(), 1);
        assert_eq!(m.tried[0].0, "--db flag");
        assert!(!m.tried[0].2);
        assert_eq!(m.error, None);

        // A directory is not a candidate file: missing, as above.
        let Db::Missing(m) = open_db(Some(&dir)) else {
            panic!("opened a directory")
        };
        assert_eq!((m.tried.len(), m.tried[0].2, m.error), (1, false, None));

        // A file that is not a dictionary: found, with the reason.
        let Db::Missing(m) = open_db(Some(&not_dict)) else {
            panic!("opened a non-SQLite file")
        };
        assert!(m.tried[0].2);
        assert!(m.error.is_some(), "{m:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
