//! The application state and the top-level layout: back/forward and the search bar with the
//! direction toggle on top; Results | History | Favorites on the left; the entry (with its
//! Favorite and Copy controls) in the middle; a status line for `user.db` notices at the
//! bottom. Or the missing-DB screen.
//!
//! Navigation (SPEC checkpoint 5): an entry shown on screen becomes a *visit* (back/forward
//! stack + `user.db` history) when it is opened: a click on a result, Enter in the search
//! box, a click on a word, a History/Favorites item, or the auto-selected first hit once
//! typing has paused for [`Debounce::DELAY`]. Typing alone shows entries without visiting
//! them.
//!
//! Shortcuts: back/forward are Cmd+[ / Cmd+] (macOS only) and Alt+← / Alt+→. On macOS,
//! Alt+←/→ is also the text-editing "move by word": there, while the search box has focus
//! and holds text, Alt+←/→ is left to the text box (Cmd+[/] always navigates). On other
//! platforms (word moves are Ctrl+←/→) Alt+←/→ always navigates. Cmd/Ctrl+Shift+C copies the
//! entry as plain text (Cmd/Ctrl+C stays "copy the selected text").

use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use dict_core::{Dict, Direction, Entry, EntryId, FormMatch, WordKey, locate_db};
use eframe::egui::{
    self, Id, Key, Modifiers, Ui, UiBuilder, WidgetInfo, accesskit, os::OperatingSystem,
};

use crate::entry_view::{EntryModel, EntryView, Link};
use crate::fonts;
use crate::lists::{self, ListItem, Tab};
use crate::missing_db::MissingDb;
use crate::nav::{Debounce, NavStack, Poll, Visit, direction_for};
use crate::search::{Refresh, Search};
use crate::settings::Settings;
use crate::theme;
use crate::user::UserData;

/// Bench mode (`OPENDICT_BENCH=1`, used by `cargo xtask gui-bench`): prints `first-frame`
/// once the window has content on screen; with `OPENDICT_BENCH_QUERY=<word>` that content
/// includes the lookup of the word and its first hit's entry. Bench mode uses an in-memory
/// `user.db`, so runs never write to the user's data dir.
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

/// The search box's id (focus checks for the Alt+←/→ shortcuts).
fn search_id() -> Id {
    Id::unique("search")
}

/// How "Copied." stays visible after a copy, in seconds.
const COPIED_FEEDBACK_SECS: f64 = 1.5;

/// How a visit started; it decides the query recorded in history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// A result opened from the search box: the query is recorded.
    Search,
    /// A word clicked in an entry: recorded with an empty query (`dict_core::HistoryItem`).
    Click,
    /// A History or Favorites item: the query it was reopened with is recorded.
    List,
}

/// The entry on screen.
struct Shown {
    id: EntryId,
    /// The direction it is laid out for.
    direction: Direction,
    entry: Entry,
    view: EntryView,
    favorite: bool,
}

/// What the left panel asks for.
enum LeftAction {
    None,
    /// Another result row was selected.
    Reselected,
    /// A History/Favorites item that resolves to this entry.
    Open(ListItem, EntryId),
    ClearHistory,
}

pub struct App {
    settings: Settings,
    db: Db,
    search: Search,
    /// The entry on screen.
    entry: Option<Shown>,
    /// An error to show in place of the entry (a failed entry load).
    entry_error: Option<String>,
    nav: NavStack,
    /// Pending: the auto-selected first hit becomes a visit when this fires.
    debounce: Debounce,
    user: UserData,
    tab: Tab,
    /// The History / Favorites lists; `None` when they must be (re)loaded from `user.db`,
    /// which happens only when their tab is shown.
    history: Option<Vec<ListItem>>,
    favorites: Option<Vec<ListItem>>,
    /// "Clear history" asks for confirmation first.
    confirm_clear: bool,
    /// `input.time` of the last copy (for the "Copied." feedback).
    copied_at: Option<f64>,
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
        let user = if bench.is_some() {
            UserData::in_memory()
        } else {
            UserData::open(dict_core::user_db_path().as_deref())
        };
        Self {
            db: open_db(db_flag),
            settings,
            search,
            entry: None,
            entry_error: None,
            nav: NavStack::default(),
            debounce: Debounce::default(),
            user,
            tab: Tab::Results,
            history: None,
            favorites: None,
            confirm_clear: false,
            copied_at: None,
            bench,
            frames: 0,
        }
    }

    /// The place on screen, as the nav stack compares it.
    fn shown_place(&self) -> Option<(EntryId, Direction)> {
        self.entry.as_ref().map(|s| (s.id, s.direction))
    }

    /// Re-runs the search if its input changed, and shows the selected entry. The shown
    /// entry becomes a visit only once typing pauses.
    fn refresh(&mut self, now: f64) {
        let Db::Ready(dict) = &self.db else { return };
        if self.search.refresh(dict) == Refresh::Changed {
            self.load_selected();
            if self.entry.is_some() {
                self.debounce.start(now);
            } else {
                self.debounce.cancel();
            }
        }
    }

    /// Shows the selected row's entry (or nothing).
    fn load_selected(&mut self) {
        match self.search.selected_row().map(|r| (r.id, r.forms.clone())) {
            Some((id, forms)) => self.show_entry(id, &forms),
            None => {
                self.entry = None;
                self.entry_error = None;
            }
        }
    }

    /// Loads entry `id` for the current direction. `forms`: how the query reached it.
    fn show_entry(&mut self, id: EntryId, forms: &[FormMatch]) {
        let Db::Ready(dict) = &self.db else { return };
        match dict.entry(id) {
            Ok(e) => {
                let direction = self.search.direction;
                let model = EntryModel::build(&e, forms, direction);
                let favorite = self.user.is_favorite(&WordKey::of(&e.summary));
                self.entry = Some(Shown {
                    id,
                    direction,
                    entry: e,
                    view: EntryView::new(model),
                    favorite,
                });
                self.entry_error = None;
            }
            Err(e) => {
                self.entry = None;
                self.entry_error = Some(e.to_string());
            }
        }
    }

    /// Makes the entry on screen a visit: pushes it on the back/forward stack and, if that
    /// is a new place, records it in history.
    fn commit(&mut self, origin: Origin) {
        self.debounce.cancel();
        let Some(s) = &self.entry else { return };
        let key = WordKey::of(&s.entry.summary);
        let visit = Visit {
            id: s.id,
            key: key.clone(),
            query: self.search.query.clone(),
            direction: s.direction,
        };
        if self.nav.visit(visit) {
            let query = match origin {
                Origin::Click => "",
                Origin::Search | Origin::List => self.search.query.trim(),
            };
            self.user.push_history(query, s.direction, &key);
            self.history = None;
        }
    }

    /// Shows entry `id` with the search box set to `query` in `direction`; the results row
    /// of the entry is selected if the query finds it. Not a visit by itself.
    fn open_at(&mut self, id: EntryId, query: String, direction: Direction) {
        self.set_direction(direction);
        self.search.query = query;
        self.debounce.cancel();
        let Db::Ready(dict) = &self.db else { return };
        self.search.refresh(dict);
        let forms = if self.search.select_id(id) {
            self.search
                .selected_row()
                .map(|r| r.forms.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.show_entry(id, &forms);
    }

    fn go_back(&mut self) {
        let shown = self.shown_place();
        if let Some(v) = self.nav.back(shown).cloned() {
            self.open_at(v.id, v.query, v.direction);
        }
    }

    fn go_forward(&mut self) {
        if let Some(v) = self.nav.forward().cloned() {
            self.open_at(v.id, v.query, v.direction);
        }
    }

    fn set_direction(&mut self, d: Direction) {
        self.search.direction = d;
        self.settings.set_direction(d);
    }

    /// A click on a word: look it up in its language (English words keep the Synonyms
    /// direction if it is on) and visit the first hit.
    fn follow(&mut self, link: Link) {
        self.set_direction(direction_for(link.lang, self.search.direction));
        self.search.query = link.target;
        let Db::Ready(dict) = &self.db else { return };
        // The first hit is visited even if the query and direction did not change (the
        // search box may show another row, e.g. after picking row 2 or going back).
        self.search.refresh(dict);
        self.search.select_first();
        self.load_selected();
        self.commit(Origin::Click);
    }

    /// Opens a History/Favorites item and visits it.
    fn open_item(&mut self, item: &ListItem, id: EntryId) {
        let direction = item
            .direction
            .unwrap_or_else(|| direction_for(item.key.lang, self.search.direction));
        self.open_at(id, item.reopen_query(), direction);
        self.commit(Origin::List);
    }

    fn toggle_favorite(&mut self) {
        let Some(s) = &mut self.entry else { return };
        let key = WordKey::of(&s.entry.summary);
        s.favorite = self.user.set_favorite(&key, !s.favorite);
        self.favorites = None;
    }

    fn copy_entry(&mut self, ctx: &egui::Context, now: f64) {
        if let Some(s) = &self.entry {
            ctx.copy_text(s.entry.to_plain_text());
            self.copied_at = Some(now);
        }
    }

    /// Back/forward and copy shortcuts. Runs before the search box is drawn, so a consumed
    /// Alt+←/→ never reaches it.
    fn shortcuts(&mut self, ctx: &egui::Context, now: f64) {
        let mac = ctx.os() == OperatingSystem::Mac;
        let text_busy =
            mac && !self.search.query.is_empty() && ctx.memory(|m| m.has_focus(search_id()));
        let (back, forward, copy) = ctx.input_mut(|i| {
            let mut back = i.consume_key(Modifiers::MAC_CMD, Key::OpenBracket);
            let mut forward = i.consume_key(Modifiers::MAC_CMD, Key::CloseBracket);
            if !text_busy {
                back |= i.consume_key(Modifiers::ALT, Key::ArrowLeft);
                forward |= i.consume_key(Modifiers::ALT, Key::ArrowRight);
            }
            let copy = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
            (back, forward, copy)
        });
        if back {
            self.go_back();
        }
        if forward {
            self.go_forward();
        }
        if copy {
            self.copy_entry(ctx, now);
        }
    }

    fn nav_buttons(&mut self, ui: &mut Ui) {
        let mac = ui.ctx().os() == OperatingSystem::Mac;
        let can_back = self.nav.can_back(self.shown_place());
        let can_forward = self.nav.can_forward();
        let back = ui
            .add_enabled(can_back, egui::Button::new("‹"))
            .on_hover_text(if mac {
                "Back (Cmd+[ or Alt+←)"
            } else {
                "Back (Alt+←)"
            });
        back.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, can_back, "Back"));
        let forward = ui
            .add_enabled(can_forward, egui::Button::new("›"))
            .on_hover_text(if mac {
                "Forward (Cmd+] or Alt+→)"
            } else {
                "Forward (Alt+→)"
            });
        forward
            .widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, can_forward, "Forward"));
        if back.clicked() {
            self.go_back();
        }
        if forward.clicked() {
            self.go_forward();
        }
    }

    /// The search bar. Returns true if Enter was pressed in the search box.
    fn search_bar(&mut self, ui: &mut Ui) -> bool {
        let mut enter = false;
        ui.horizontal(|ui| {
            self.nav_buttons(ui);
            ui.add_space(4.0);
            let label = ui.label("Search:");
            let edit = egui::TextEdit::singleline(&mut self.search.query)
                .id(search_id())
                .hint_text("a word in either language")
                .desired_width((ui.available_width() - 330.0).max(120.0));
            let resp = ui.add(edit).labelled_by(label.id);
            if self.frames == 1 {
                resp.request_focus();
            }
            if resp.changed() {
                self.tab = Tab::Results;
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                enter = true;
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
        enter
    }

    /// The left panel: tabs, then the results, history or favorites.
    fn left_panel(&mut self, ui: &mut Ui) -> LeftAction {
        let Db::Ready(dict) = &self.db else {
            return LeftAction::None;
        };
        ui.scope_builder(
            UiBuilder::new()
                .accessibility_label("Lists")
                .accessibility_role(accesskit::Role::TabList),
            |ui| {
                ui.horizontal(|ui| {
                    for t in Tab::ALL {
                        if ui.selectable_label(self.tab == t, t.label()).clicked() {
                            self.tab = t;
                            self.confirm_clear = false;
                        }
                    }
                });
            },
        );
        ui.separator();
        let mut action = LeftAction::None;
        match self.tab {
            Tab::Results => {
                if self.search.show_list(ui, dict) {
                    action = LeftAction::Reselected;
                }
            }
            Tab::History if !self.user.available() => {
                ui.weak("History is off (see the status line).");
            }
            Tab::Favorites if !self.user.available() => {
                ui.weak("Favorites are off (see the status line).");
            }
            Tab::History => {
                let user = &mut self.user;
                let items = self.history.get_or_insert_with(|| {
                    user.history()
                        .into_iter()
                        .map(ListItem::from_history)
                        .collect()
                });
                ui.horizontal(|ui| {
                    if self.confirm_clear {
                        ui.label("Clear all history?");
                        if ui.button("Yes").clicked() {
                            action = LeftAction::ClearHistory;
                        }
                        if ui.button("No").clicked() {
                            self.confirm_clear = false;
                        }
                    } else if ui
                        .add_enabled(!items.is_empty(), egui::Button::new("Clear history"))
                        .clicked()
                    {
                        self.confirm_clear = true;
                    }
                });
                if let Some(i) = lists::show(ui, "History", items, dict, "No history yet.")
                    && let Some(id) = items[i].target(dict)
                {
                    action = LeftAction::Open(items[i].clone(), id);
                }
            }
            Tab::Favorites => {
                let user = &mut self.user;
                let items = self.favorites.get_or_insert_with(|| {
                    user.favorites()
                        .into_iter()
                        .map(ListItem::from_favorite)
                        .collect()
                });
                if let Some(i) = lists::show(ui, "Favorites", items, dict, "No favorites yet.")
                    && let Some(id) = items[i].target(dict)
                {
                    action = LeftAction::Open(items[i].clone(), id);
                }
            }
        }
        action
    }

    /// The row above the entry: the favorite toggle and Copy. Returns (favorite, copy) clicks.
    fn entry_header(ui: &mut Ui, s: &Shown, user_ok: bool, copied: bool) -> (bool, bool) {
        let mut out = (false, false);
        ui.horizontal(|ui| {
            // The bundled font subsets have no ★/☆, so the toggle is ASCII.
            let text = if s.favorite {
                "[*] Favorite"
            } else {
                "[ ] Favorite"
            };
            let fav = ui
                .add_enabled(user_ok, egui::Button::new(text).selected(s.favorite))
                .on_hover_text(if s.favorite {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                });
            fav.widget_info(|| {
                WidgetInfo::selected(accesskit::Role::CheckBox, user_ok, s.favorite, "Favorite")
            });
            let copy = ui
                .button("Copy")
                .on_hover_text("Copy the entry as plain text (Cmd/Ctrl+Shift+C)");
            copy.widget_info(|| {
                WidgetInfo::labeled(accesskit::Role::Button, true, "Copy entry as plain text")
            });
            if copied {
                ui.weak("Copied.");
            }
            out = (fav.clicked(), copy.clicked());
        });
        ui.separator();
        out
    }

    fn status_line(&mut self, ui: &mut Ui) {
        let Some(notice) = self.user.notice.clone() else {
            return;
        };
        let mut dismiss = false;
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let x = ui.small_button("×").on_hover_text("Dismiss");
                x.widget_info(|| {
                    WidgetInfo::labeled(accesskit::Role::Button, true, "Dismiss notice")
                });
                dismiss = x.clicked();
                ui.colored_label(ui.visuals().warn_fg_color, notice);
            });
        });
        if dismiss {
            self.user.notice = None;
        }
    }

    fn main_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        self.shortcuts(&ctx, now);

        let mut enter = false;
        egui::Panel::top("search_bar").show(ui, |ui| {
            ui.add_space(4.0);
            enter = self.search_bar(ui);
            ui.add_space(4.0);
        });
        // Query or direction changed: new results (cheap: lookup p95 < 1 ms).
        self.refresh(now);
        if enter {
            self.commit(Origin::Search);
        }

        self.status_line(ui);

        let mut action = LeftAction::None;
        egui::Panel::left("results")
            .resizable(true)
            .default_size(280.0)
            .show(ui, |ui| action = self.left_panel(ui));
        // Actions taken after their panel was drawn: one more frame shows their result.
        let mut redraw = enter || !matches!(action, LeftAction::None);
        match action {
            LeftAction::None => {}
            LeftAction::Reselected => {
                self.load_selected();
                self.commit(Origin::Search);
            }
            LeftAction::Open(item, id) => self.open_item(&item, id),
            LeftAction::ClearHistory => {
                self.user.clear_history();
                self.history = None;
                self.confirm_clear = false;
            }
        }

        let copied = match self.copied_at {
            Some(t) if now - t < COPIED_FEEDBACK_SECS => {
                ctx.request_repaint_after(Duration::from_secs_f64(
                    COPIED_FEEDBACK_SECS - (now - t),
                ));
                true
            }
            _ => {
                self.copied_at = None;
                false
            }
        };
        let user_ok = self.user.available();
        let mut clicked = None;
        let (mut fav, mut copy) = (false, false);
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(e) = &self.search.error {
                ui.colored_label(ui.visuals().error_fg_color, e);
            } else if let Some(e) = &self.entry_error {
                ui.colored_label(ui.visuals().error_fg_color, e);
            } else if let Some(s) = &mut self.entry {
                (fav, copy) = Self::entry_header(ui, s, user_ok, copied);
                clicked = s.view.show(ui);
            } else if self.search.query.trim().is_empty() {
                ui.weak("Type a word to look it up.");
            }
        });
        redraw |= fav || copy || clicked.is_some();
        if fav {
            self.toggle_favorite();
        }
        if copy {
            self.copy_entry(&ctx, now);
        }
        if let Some(link) = clicked {
            self.follow(link);
        }

        match self.debounce.poll(now) {
            Poll::Idle => {}
            Poll::Wait(secs) => ctx.request_repaint_after(Duration::from_secs_f64(secs)),
            Poll::Fire => {
                self.commit(Origin::Search);
                // The History tab and the back button may change.
                redraw = true;
            }
        }
        if redraw {
            ctx.request_repaint();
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
