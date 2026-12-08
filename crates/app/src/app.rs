//! The application state and the top-level layout: back/forward and the search bar with the
//! direction toggle on top; Results | History | Favorites on the left; the entry (with its
//! Favorite and Copy controls) in the middle; a status line for `user.db` notices at the
//! bottom. Or the missing-DB screen. The Settings and About screens replace the main layout
//! (top-bar buttons; Esc or "‹ Dictionary" closes them).
//!
//! Navigation (SPEC checkpoint 5): an entry shown on screen becomes a *visit* (back/forward
//! stack + `user.db` history) when it is opened: a click on a result, Enter, a click on a
//! word, a History/Favorites item, or the shown hit once typing (or ↑/↓ in Results) has
//! paused for [`Debounce::DELAY`]. Typing alone shows entries without visiting them.
//!
//! Keyboard (SPEC checkpoint 6; the full rules and the layout notes are in [`crate::keys`]):
//! Cmd/Ctrl+L focuses the search box with its text selected; ↑/↓ move through the active
//! list, also while the search box has focus; Enter opens the selection. Back/forward:
//! Cmd+[ / Cmd+] (macOS; logical or physical key, extra Option allowed), Alt+← / Alt+→, and
//! the mouse back/forward buttons. On macOS, where Alt+←/→ also moves by word, they navigate
//! unless you are editing the search box: they navigate when it is unfocused, empty, or all
//! its text is selected — which is the state after every navigation, Enter and Cmd+L, so
//! repeated Alt+← keeps going back. Cmd/Ctrl +/−/0 set the text size (egui's own
//! `zoom_with_keyboard` is off). Cmd/Ctrl+Shift+C copies the entry as plain text.
//! Cmd/Ctrl+Shift+←/→ step through the directions and focus the search box, whose query is
//! then searched in the new direction.
//!
//! The global hotkey ([`HotkeyService`]) shows and focuses the window and the search box. It
//! is never registered in bench mode.
//!
//! "Update database" (SPEC checkpoint 7, [`crate::update`]): Settings → Dictionary, or the
//! missing-DB screen, opens a confirmation; the update then runs on a worker thread with a
//! status strip at the bottom of every screen, and [`App::finish_update`] swaps the new DB in.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dict_core::{
    Candidate, CandidateSource, DB_FILE_NAME, DbLocation, Dict, Direction, Entry, EntryId,
    FormMatch, WordKey, locate_db,
};
use eframe::egui::{
    self, Id, Ui, UiBuilder, WidgetInfo, accesskit, os::OperatingSystem,
    text_selection::CCursorRange, widgets::text_edit::TextEditState,
};

use crate::about::{self, AboutModel};
use crate::entry_view::{EntryModel, EntryView, Link};
use crate::fonts::{self, Sizes, Zoom};
use crate::hotkey::{Hotkey, HotkeyService, default_hotkey};
use crate::keys::{self, KeyContext, Keys};
use crate::lists::{self, ListItem, ListSel, Tab};
use crate::missing_db::MissingDb;
use crate::nav::{Debounce, NavStack, Poll, Visit, direction_for};
use crate::prefs::{self, HotkeyEditor};
use crate::search::{Refresh, Search};
use crate::settings::Settings;
use crate::theme::{self, ThemeChoice};
use crate::update::{self, BenchUpdate, StripAction, SwapResult, Update};
use crate::user::{self, UserData};

/// Bench mode (`OPENDICT_BENCH=1`, used by `cargo xtask gui-bench`): prints `first-frame`
/// once the window has content on screen; with `OPENDICT_BENCH_QUERY=<word>` that content
/// includes the lookup of the word and its first hit's entry. Bench mode uses an in-memory
/// `user.db`, never touches the user's eframe state and never registers the global hotkey.
/// For screenshots: `OPENDICT_BENCH_SCREEN=settings|about|update-confirm` opens that screen
/// (`update-confirm`: Settings with the update confirmation open),
/// `OPENDICT_BENCH_UPDATE=progress|done|failed|swap-failed` shows a canned update strip, and
/// `OPENDICT_BENCH_THEME=light|dark` fixes the theme. Bench mode never starts an update.
#[derive(Debug, Clone, Default)]
pub struct Bench {
    pub query: Option<String>,
    /// `OPENDICT_BENCH_DIR=es-en|en-es|syn`: the direction of the query (default: the stored one).
    pub direction: Option<Direction>,
    pub screen: Option<Screen>,
    pub theme: Option<ThemeChoice>,
    /// Open the update confirmation dialog.
    pub update_confirm: bool,
    pub update: Option<BenchUpdate>,
}

impl Bench {
    pub fn from_env() -> Option<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        (std::env::var("OPENDICT_BENCH").as_deref() == Ok("1")).then(|| Bench {
            query: var("OPENDICT_BENCH_QUERY"),
            direction: var("OPENDICT_BENCH_DIR").and_then(|d| d.parse().ok()),
            screen: var("OPENDICT_BENCH_SCREEN").and_then(|s| match s.as_str() {
                "settings" | "update-confirm" => Some(Screen::Settings),
                "about" => Some(Screen::About),
                _ => None,
            }),
            theme: var("OPENDICT_BENCH_THEME").and_then(|t| t.parse().ok()),
            update_confirm: var("OPENDICT_BENCH_SCREEN").as_deref() == Some("update-confirm"),
            update: var("OPENDICT_BENCH_UPDATE").and_then(|u| u.parse().ok()),
        })
    }
}

/// What fills the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Main,
    Settings,
    About,
}

enum Db {
    Ready(Dict),
    Missing(MissingDb),
}

/// Finds and opens `dict.db` (`--db`, `OPENDICT_DB`, data dir, bundled in the .app, next to the
/// executable).
#[cfg(test)]
fn open_db(db_flag: Option<&Path>) -> Db {
    open_located(&locate_db(db_flag))
}

fn open_located(loc: &DbLocation) -> Db {
    let Some(path) = &loc.found else {
        return Db::Missing(MissingDb::new(loc, None));
    };
    match Dict::open(path) {
        Ok(d) => Db::Ready(d),
        Err(e) => Db::Missing(MissingDb::new(loc, Some(e.to_string()))),
    }
}

/// How [`swap_db`] went.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Swap {
    /// The new DB is in place and open.
    Replaced,
    /// The rename failed (the error): the old DB is open again, the staging file is kept.
    RenameFailed(String),
    /// The rename worked but the new DB cannot be opened (the error).
    OpenFailed(String),
}

/// Swaps the staged DB in at `live` and opens it. `old` (the DB in use) is dropped first:
/// Windows refuses to rename over an open file, so no connection to it may remain. On a
/// failed rename the old DB is reopened.
fn swap_db(old: Db, staging: &Path, live: &Path) -> (Db, Swap) {
    let old = match old {
        Db::Ready(d) => {
            let path = d.path().to_owned();
            drop(d);
            Err(path)
        }
        Db::Missing(m) => Ok(m),
    };
    match updater::swap_in(staging, live) {
        Ok(()) => match Dict::open(live) {
            Ok(d) => (Db::Ready(d), Swap::Replaced),
            Err(e) => {
                let loc = DbLocation {
                    found: Some(live.to_owned()),
                    tried: vec![Candidate {
                        source: CandidateSource::DataDir,
                        path: live.to_owned(),
                        exists: true,
                    }],
                };
                let db = Db::Missing(MissingDb::new(&loc, Some(e.to_string())));
                (db, Swap::OpenFailed(e.to_string()))
            }
        },
        Err(e) => {
            let db = match old {
                Ok(missing) => Db::Missing(missing),
                Err(path) => open_located(&DbLocation {
                    found: Some(path.clone()),
                    tried: vec![Candidate {
                        source: CandidateSource::DataDir,
                        path,
                        exists: true,
                    }],
                }),
            };
            (db, Swap::RenameFailed(e.to_string()))
        }
    }
}

/// The History or Favorites list (`tab`), loaded from `user.db` into `slot` if it is not
/// loaded (it is dropped whenever `user.db` changes).
fn list_items<'a>(
    slot: &'a mut Option<Vec<ListItem>>,
    user: &mut UserData,
    tab: Tab,
) -> &'a mut Vec<ListItem> {
    slot.get_or_insert_with(|| match tab {
        Tab::Favorites => user
            .favorites()
            .into_iter()
            .map(ListItem::from_favorite)
            .collect(),
        Tab::History | Tab::Results => user
            .history()
            .into_iter()
            .map(ListItem::from_history)
            .collect(),
    })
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
    /// The keyboard selection of the History and Favorites lists.
    history_sel: ListSel,
    favorites_sel: ListSel,
    screen: Screen,
    /// The About screen's data, built when it is first opened.
    about: Option<AboutModel>,
    /// The registered global hotkey (`None`: bench mode, or registration failed).
    hotkey: Option<HotkeyService>,
    /// Why the global hotkey is off (status line, until dismissed).
    hotkey_notice: Option<String>,
    hotkey_editor: HotkeyEditor,
    /// The `pixels_per_point` the text sizes were computed for.
    ppp: f32,
    /// Whether egui memory and the settings are saved (not in bench mode, not with
    /// `OPENDICT_STATE_DIR=none`).
    persist: bool,
    bench: Option<Bench>,
    frames: u64,
    /// "Update database" (checkpoint 7).
    update: Update,
    /// The explicit `--db` / `OPENDICT_DB` choice at start, if any (for the notice after an
    /// update, see [`update::location_notice`]).
    explicit_db: Option<(CandidateSource, PathBuf)>,
    /// The Settings screen's "Dictionary" rows, built when first shown.
    dict_rows: Option<Vec<(&'static str, String)>>,
}

impl App {
    /// Called once before the first frame. `db_flag`: the `--db` argument. `font_override`:
    /// `OPENDICT_FONT`, which wins over the persisted font (for benchmarks). `persist`: see
    /// [`crate::settings::StateDir::persists`].
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        db_flag: Option<&Path>,
        bench: Option<Bench>,
        font_override: Option<String>,
        persist: bool,
    ) -> Self {
        let ctx = &cc.egui_ctx;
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
        // egui's own Cmd +/− zoom scales by any factor (pixel fonts need whole grid steps)
        // and is persisted in egui's memory: off, and a zoom saved by earlier versions is
        // undone. The app's text size replaces it.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.set_zoom_factor(1.0);
        let ppp = ctx
            .native_pixels_per_point()
            .unwrap_or_else(|| ctx.pixels_per_point());
        let font = settings.font();
        fonts::install(ctx, font, font.sizes(settings.text_size(), ppp));
        let theme_choice = bench
            .as_ref()
            .and_then(|b| b.theme)
            .unwrap_or_else(|| settings.theme());
        theme::install(ctx, theme_choice);

        let (hotkey, hotkey_notice) = if bench.is_some() {
            (None, None)
        } else {
            match HotkeyService::new(ctx, &settings.hotkey()) {
                Ok(h) => (Some(h), None),
                Err(e) => (None, Some(format!("Global hotkey off: {e}"))),
            }
        };
        let screen = bench
            .as_ref()
            .and_then(|b| b.screen)
            .unwrap_or(Screen::Main);
        let persist = persist && bench.is_none();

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
        let loc = locate_db(db_flag);
        let explicit_db = update::explicit_source(&loc);
        let mut upd = bench
            .as_ref()
            .and_then(|b| b.update)
            .map(Update::bench)
            .unwrap_or_default();
        if bench.as_ref().is_some_and(|b| b.update_confirm) {
            upd.request();
        }
        Self {
            db: open_located(&loc),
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
            history_sel: ListSel::default(),
            favorites_sel: ListSel::default(),
            screen,
            about: None,
            hotkey,
            hotkey_notice,
            hotkey_editor: HotkeyEditor::default(),
            ppp,
            persist,
            bench,
            frames: 0,
            update: upd,
            explicit_db,
            dict_rows: None,
        }
    }

    /// The text sizes for the current font, text size and `pixels_per_point`.
    fn sizes(&self) -> Sizes {
        self.settings
            .font()
            .sizes(self.settings.text_size(), self.ppp)
    }

    fn zoom(&mut self, ctx: &egui::Context, z: Zoom) {
        self.settings.text_size = self
            .settings
            .font()
            .zoom(self.settings.text_size(), self.ppp, z);
        fonts::apply_sizes(ctx, self.sizes());
    }

    /// Focuses the search box with its whole text selected (Cmd/Ctrl+L, the global hotkey).
    fn focus_search(&mut self, ctx: &egui::Context) {
        self.screen = Screen::Main;
        ctx.memory_mut(|m| m.request_focus(search_id()));
        self.select_search_text(ctx);
    }

    /// Selects the search box's whole text, so the next keystroke replaces it and (macOS)
    /// Alt+←/→ navigate (see [`keys::alt_arrows_navigate`]).
    fn select_search_text(&self, ctx: &egui::Context) {
        let mut st = TextEditState::load(ctx, search_id()).unwrap_or_default();
        st.cursor
            .set_char_range(Some(CCursorRange::select_all_str(&self.search.query)));
        st.store(ctx, search_id());
    }

    /// Applies a change made in the Settings screen.
    fn apply(&mut self, ctx: &egui::Context, a: prefs::Action) {
        match a {
            prefs::Action::Theme(t) => {
                self.settings.set_theme(t);
                ctx.set_theme(t.preference());
            }
            prefs::Action::Font(key) => {
                self.settings.font = key.to_owned();
                let font = self.settings.font();
                fonts::install(ctx, font, self.sizes());
            }
            prefs::Action::Zoom(z) => self.zoom(ctx, z),
            prefs::Action::Hotkey(text) => match text.parse::<Hotkey>() {
                Ok(h) => self.set_hotkey(ctx, &h),
                Err(e) => self.hotkey_editor.message = Some(Err(e.to_string())),
            },
            prefs::Action::HotkeyDefault => self.set_hotkey(ctx, &default_hotkey()),
            prefs::Action::UpdateDatabase => {
                // Hotkey recording would go on behind the modal dialog and take its keys.
                self.hotkey_editor.capturing = false;
                self.update.request();
            }
        }
    }

    /// Registers `h` (replacing the current hotkey) and persists it if that worked.
    fn set_hotkey(&mut self, ctx: &egui::Context, h: &Hotkey) {
        let result = match &mut self.hotkey {
            Some(s) => s.set(h),
            None => HotkeyService::new(ctx, h).map(|s| self.hotkey = Some(s)),
        };
        self.hotkey_editor.message = Some(match result {
            Ok(()) => {
                self.settings.set_hotkey(h);
                self.hotkey_notice = None;
                self.hotkey_editor.edit.clear();
                Ok(format!("{h} is now the global hotkey."))
            }
            Err(e) => Err(e.to_string()),
        });
    }

    /// Per frame, before anything is drawn: a new `pixels_per_point` (the window moved to
    /// another monitor), the global hotkey, and the keyboard shortcuts.
    fn frame_start(&mut self, ctx: &egui::Context) -> Keys {
        let ppp = ctx.pixels_per_point();
        if (ppp - self.ppp).abs() > 1e-4 {
            self.ppp = ppp;
            fonts::apply_sizes(ctx, self.sizes());
        }
        // The hotkey always brings the window up, but the search box is not focused behind
        // the modal update confirmation (typing there would change the query unseen).
        if let Some(h) = &mut self.hotkey
            && h.poll(ctx)
            && !self.update.confirming()
        {
            self.focus_search(ctx);
        }
        if self.update.confirming() {
            // The confirmation dialog is modal: no shortcut acts behind it; Esc closes it.
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.update.close_confirm();
            }
            return Keys::default();
        }
        if self.hotkey_editor.capturing && self.screen == Screen::Settings {
            // The Settings screen takes every key press.
            return Keys::default();
        }
        self.hotkey_editor.capturing = false;

        let search_focused = ctx.memory(|m| m.has_focus(search_id()));
        let nothing_focused = ctx.memory(|m| m.focused().is_none());
        let selection = TextEditState::load(ctx, search_id())
            .and_then(|s| s.cursor.char_range())
            .map(|r| (r.primary.index.0, r.secondary.index.0));
        let main = self.screen == Screen::Main && matches!(self.db, Db::Ready(_));
        let cx = KeyContext {
            mac: ctx.os() == OperatingSystem::Mac,
            alt_arrows: main
                && keys::alt_arrows_navigate(
                    ctx.os() == OperatingSystem::Mac,
                    search_focused,
                    &self.search.query,
                    selection,
                ),
            list_keys: main && (search_focused || nothing_focused),
            direction_keys: main,
        };
        let k = ctx.input_mut(|i| keys::read(i, cx));
        if let Some(z) = k.zoom {
            self.zoom(ctx, z);
        }
        if k.focus_search {
            self.focus_search(ctx);
        } else if k.escape && self.screen != Screen::Main {
            self.screen = Screen::Main;
        }
        k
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
            // A clicked word is recorded with an empty query: reopened, the entry's own word
            // is looked up in its language's direction. A reverse hit (a Spanish entry found
            // through its English gloss, EN→ES) is not found that way, so it keeps the clicked
            // word, which finds it again in the direction it is recorded with.
            let reverse = self
                .search
                .selected_row()
                .is_some_and(|r| r.reverse && r.id == s.id);
            let query = match origin {
                Origin::Click if !reverse => "",
                Origin::Click | Origin::Search | Origin::List => self.search.query.trim(),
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

    /// The main screen's shortcuts (read and consumed in [`Self::frame_start`], before the
    /// search box is drawn, so it never sees them). Returns whether Enter should open the
    /// selected result (done after the search is refreshed).
    fn main_keys(&mut self, ctx: &egui::Context, k: Keys, now: f64) -> bool {
        if k.back {
            self.go_back();
            self.select_search_text(ctx);
        }
        if k.forward {
            self.go_forward();
            self.select_search_text(ctx);
        }
        if k.copy {
            self.copy_entry(ctx, now);
        }
        if k.direction_by != 0 {
            // The query is searched again in the new direction (the search refreshes when
            // its direction changes), with the box focused and its text selected.
            self.set_direction(step_direction(self.search.direction, k.direction_by));
            if !self.search.query.trim().is_empty() {
                self.tab = Tab::Results;
            }
            self.focus_search(ctx);
        }
        if k.move_by != 0 {
            match self.tab {
                Tab::Results => {
                    if self.search.move_selection(k.move_by) {
                        // Shown, not visited: it becomes a visit on Enter or after a pause.
                        self.load_selected();
                        if self.entry.is_some() {
                            self.debounce.start(now);
                        }
                    }
                }
                Tab::History => {
                    let items = list_items(&mut self.history, &mut self.user, Tab::History);
                    self.history_sel.step(items, k.move_by);
                }
                Tab::Favorites => {
                    let items = list_items(&mut self.favorites, &mut self.user, Tab::Favorites);
                    self.favorites_sel.step(items, k.move_by);
                }
            }
        }
        if k.enter && self.tab != Tab::Results {
            self.open_selected_item();
            self.select_search_text(ctx);
            return false;
        }
        k.enter
    }

    /// Enter in the History/Favorites tab: opens the selected item (if it still exists).
    fn open_selected_item(&mut self) {
        let Db::Ready(dict) = &self.db else { return };
        let (items, sel) = match self.tab {
            Tab::History => (&mut self.history, &self.history_sel),
            Tab::Favorites => (&mut self.favorites, &self.favorites_sel),
            Tab::Results => return,
        };
        let items = list_items(items, &mut self.user, self.tab);
        let Some(i) = sel.index(items) else {
            return;
        };
        let Some(id) = items[i].target(dict) else {
            return;
        };
        let item = items[i].clone();
        self.open_item(&item, id);
    }

    fn nav_buttons(&mut self, ui: &mut Ui) {
        let mac = ui.ctx().os() == OperatingSystem::Mac;
        let can_back = self.nav.can_back(self.shown_place());
        let can_forward = self.nav.can_forward();
        let back = ui
            .add_enabled(can_back, egui::Button::new("‹"))
            .on_hover_text(if mac {
                "Back (Cmd+[ or Option+←)"
            } else {
                "Back (Alt+←)"
            });
        back.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, can_back, "Back"));
        let forward = ui
            .add_enabled(can_forward, egui::Button::new("›"))
            .on_hover_text(if mac {
                "Forward (Cmd+] or Option+→)"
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

    /// The search bar, with the Settings and About buttons on the right. (Enter is read in
    /// [`Self::frame_start`].)
    fn search_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            self.nav_buttons(ui);
            ui.add_space(4.0);
            let label = ui.label("Search:");
            // Room for the direction toggle and the two screen buttons.
            let reserve = 30.0 * ui.text_style_height(&egui::TextStyle::Body);
            let edit = egui::TextEdit::singleline(&mut self.search.query)
                .id(search_id())
                .hint_text("a word in either language")
                .desired_width((ui.available_width() - reserve).max(120.0));
            let resp = ui.add(edit).labelled_by(label.id);
            if self.frames == 1 {
                resp.request_focus();
            }
            if resp.changed() {
                self.tab = Tab::Results;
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
            ui.add_space(8.0);
            self.screen_buttons(ui);
        });
    }

    /// The Settings and About buttons (they open those screens).
    fn screen_buttons(&mut self, ui: &mut Ui) {
        for (screen, text, a11y) in [
            (Screen::Settings, "Settings", "Settings"),
            (Screen::About, "About", "About and licenses"),
        ] {
            let b = ui.selectable_label(self.screen == screen, text);
            b.widget_info(|| {
                WidgetInfo::selected(accesskit::Role::Button, true, self.screen == screen, a11y)
            });
            if b.clicked() {
                self.screen = if self.screen == screen {
                    Screen::Main
                } else {
                    screen
                };
            }
        }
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
                let items = list_items(&mut self.history, &mut self.user, Tab::History);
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
                if let Some(i) = lists::show(
                    ui,
                    "History",
                    items,
                    dict,
                    "No history yet.",
                    &mut self.history_sel,
                ) && let Some(id) = items[i].target(dict)
                {
                    action = LeftAction::Open(items[i].clone(), id);
                }
            }
            Tab::Favorites => {
                let items = list_items(&mut self.favorites, &mut self.user, Tab::Favorites);
                if let Some(i) = lists::show(
                    ui,
                    "Favorites",
                    items,
                    dict,
                    "No favorites yet.",
                    &mut self.favorites_sel,
                ) && let Some(id) = items[i].target(dict)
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

    /// The `user.db` and global-hotkey notices, each dismissable.
    fn status_line(&mut self, ui: &mut Ui) {
        if self.user.notice.is_none() && self.hotkey_notice.is_none() {
            return;
        }
        let mut dismiss = [false; 2];
        egui::Panel::bottom("status").show(ui, |ui| {
            for (i, notice) in [&self.user.notice, &self.hotkey_notice]
                .into_iter()
                .enumerate()
            {
                let Some(notice) = notice else { continue };
                ui.horizontal_wrapped(|ui| {
                    let x = ui.small_button("×").on_hover_text("Dismiss");
                    x.widget_info(|| {
                        WidgetInfo::labeled(accesskit::Role::Button, true, "Dismiss notice")
                    });
                    dismiss[i] = x.clicked();
                    ui.colored_label(ui.visuals().warn_fg_color, notice);
                });
            }
        });
        if dismiss[0] {
            self.user.notice = None;
        }
        if dismiss[1] {
            self.hotkey_notice = None;
        }
    }

    /// Why the update cannot start here, if it cannot: bench mode never goes online, and
    /// without a data dir there is nowhere to put the new DB.
    fn update_allowed(&self) -> Result<(), &'static str> {
        if self.bench.is_some() {
            Err("Off in bench mode.")
        } else if dict_core::data_dir().is_none() {
            Err("There is no data directory (no home directory) to put the dictionary in.")
        } else {
            Ok(())
        }
    }

    /// "Download and update": starts the worker (never in bench mode).
    fn start_update(&mut self, ctx: &egui::Context) {
        if self.update_allowed().is_err() {
            return;
        }
        let Some(dir) = dict_core::data_dir() else {
            return;
        };
        let ctx = ctx.clone();
        self.update
            .start(update::real_job(dir), move || ctx.request_repaint());
    }

    /// The worker built a new DB: close the old one, swap the new one in, open it, and
    /// rebuild everything that refers to the old DB's entry ids.
    ///
    /// The update always writes to `<data dir>/dict.db`, which is opened for this session.
    /// On the next start that file is found too, unless an explicit `--db`/`OPENDICT_DB`
    /// names another file (then [`update::location_notice`] says so): in
    /// `dict_core::locate_db`'s order the data dir comes before the copy bundled in the .app,
    /// "next to the executable" and "next to the .app", so a DB found there before the update
    /// is shadowed by the new one from now on. The bundled copy itself is never written: `live`
    /// is always the data dir's file, even when the DB in use was the bundled one.
    fn finish_update(&mut self, outcome: &updater::UpdateOutcome) {
        // Bench mode shows canned states only: its "Retry swap" must never rename anything
        // over the user's real `<data dir>/dict.db`.
        if self.bench.is_some() {
            self.update
                .swapped(SwapResult::SwapFailed("off in bench mode".into()));
            return;
        }
        let Some(dir) = dict_core::data_dir() else {
            self.update.swapped(SwapResult::SwapFailed(
                "there is no data directory to put the dictionary in".into(),
            ));
            return;
        };
        let live = dir.join(DB_FILE_NAME);
        let shown = self
            .entry
            .as_ref()
            .map(|s| (WordKey::of(&s.entry.summary), s.entry.summary.etym_no));
        // Nothing else holds a connection: the search, the entry on screen, the lists and the
        // About data keep only plain data (and entry ids), and take `&Dict` when they need it.
        let placeholder = Db::Missing(MissingDb {
            tried: Vec::new(),
            error: None,
            data_dir: None,
        });
        let old = std::mem::replace(&mut self.db, placeholder);
        let (db, swap) = swap_db(old, &outcome.staging, &live);
        self.db = db;
        let result = match swap {
            Swap::Replaced => {
                let (source, path) = self.explicit_db.clone().unzip();
                SwapResult::Done {
                    notice: update::location_notice(source, path.as_deref(), &live),
                }
            }
            Swap::RenameFailed(e) => SwapResult::SwapFailed(e),
            Swap::OpenFailed(e) => SwapResult::OpenFailed(e),
        };
        let replaced = !matches!(result, SwapResult::SwapFailed(_));
        self.update.swapped(result);
        if replaced {
            self.after_new_db(shown);
        }
    }

    /// After the DB changed: entry ids changed, so everything holding them is rebuilt. The
    /// back/forward stack is cleared (its visits hold ids; history and favorites are keyed
    /// by `WordKey` and survive). The query is run again, and the entry that was on screen
    /// (`shown`: its key and etymology number) is selected again if the new DB still has it:
    /// the same etymology if it is there, else the key's first one.
    fn after_new_db(&mut self, shown: Option<(WordKey, u32)>) {
        self.entry = None;
        self.entry_error = None;
        self.debounce.cancel();
        self.nav = NavStack::default();
        self.history = None;
        self.favorites = None;
        self.history_sel = ListSel::default();
        self.favorites_sel = ListSel::default();
        self.about = None;
        self.dict_rows = None;
        let mut search = Search::new(self.search.direction);
        search.query = std::mem::take(&mut self.search.query);
        self.search = search;
        let Db::Ready(dict) = &self.db else { return };
        self.search.refresh(dict);
        if let Some(id) =
            shown.and_then(|(k, etym)| user::resolve_etym(dict, &k, Some(etym)).ok().flatten())
        {
            self.search.select_id(id);
        }
        self.load_selected();
    }

    /// Per frame: the worker's progress, a finished build to swap in, the strip's elapsed
    /// time.
    fn poll_update(&mut self, ctx: &egui::Context) {
        if self.update.poll() {
            ctx.request_repaint();
        }
        if let Some(outcome) = self.update.pending_swap() {
            self.finish_update(&outcome);
            ctx.request_repaint();
        }
        if self.update.busy() {
            // The elapsed time in the strip.
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// The update's status strip (bottom, every screen) and its confirmation dialog.
    fn update_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.update.strip_visible() {
            let mut action = None;
            egui::Panel::bottom("update").show(ui, |ui| {
                ui.add_space(2.0);
                action = update::strip(ui, &self.update, Instant::now());
                ui.add_space(2.0);
            });
            match action {
                Some(StripAction::Cancel) => self.update.cancel(),
                Some(StripAction::Dismiss) => self.update.dismiss(),
                Some(StripAction::RetrySwap) => {
                    self.update.retry_swap();
                }
                None => {}
            }
            if action.is_some() {
                ctx.request_repaint();
            }
        }
        if self.update.confirming() {
            match update::confirm_dialog(&ctx, self.update_allowed()) {
                Some(true) => self.start_update(&ctx),
                Some(false) => self.update.close_confirm(),
                None => {}
            }
            if !self.update.confirming() {
                ctx.request_repaint();
            }
        }
    }

    /// The Settings or About screen: a bar with the way back, then the screen.
    fn screen_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("screen_bar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let back = ui
                    .button("‹ Dictionary")
                    .on_hover_text("Back to the dictionary (Esc)");
                back.widget_info(|| {
                    WidgetInfo::labeled(accesskit::Role::Button, true, "Back to the dictionary")
                });
                if back.clicked() {
                    self.screen = Screen::Main;
                }
                ui.add_space(8.0);
                self.screen_buttons(ui);
            });
            ui.add_space(4.0);
        });
        self.status_line(ui);
        self.update_ui(ui);
        let mac = ctx.os() == OperatingSystem::Mac;
        let mut action = None;
        egui::CentralPanel::default().show(ui, |ui| match self.screen {
            Screen::About => {
                if self.about.is_none()
                    && let Db::Ready(dict) = &self.db
                {
                    self.about = Some(AboutModel::build(dict));
                }
                about::show(ui, self.about.as_ref(), mac);
            }
            Screen::Settings => {
                if self.dict_rows.is_none()
                    && let Db::Ready(dict) = &self.db
                {
                    self.dict_rows = Some(about::dictionary_rows(dict));
                }
                let hotkey_default = if self.bench.is_some() {
                    String::new()
                } else {
                    default_hotkey().to_string()
                };
                let view = prefs::View {
                    theme: self.settings.theme(),
                    font: self.settings.font(),
                    sizes: self.sizes(),
                    ppp: self.ppp,
                    hotkey: self.hotkey.as_ref().map(|h| h.current().to_string()),
                    hotkey_default,
                    hotkey_enabled: self.bench.is_none(),
                    editor: &mut self.hotkey_editor,
                    dictionary: self.dict_rows.as_deref().unwrap_or_default(),
                    update_busy: self.update.busy(),
                };
                action = prefs::show(ui, view);
            }
            Screen::Main => {}
        });
        if let Some(a) = action {
            self.apply(&ctx, a);
            ctx.request_repaint();
        }
    }

    fn main_ui(&mut self, ui: &mut Ui, k: Keys) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let enter = self.main_keys(&ctx, k, now);

        egui::Panel::top("search_bar").show(ui, |ui| {
            ui.add_space(4.0);
            self.search_bar(ui);
            ui.add_space(4.0);
        });
        if self.screen != Screen::Main {
            // A screen button was clicked: it shows from the next frame.
            ctx.request_repaint();
        }
        // Query or direction changed: new results (cheap: lookup p95 < 1 ms).
        self.refresh(now);
        if enter {
            self.commit(Origin::Search);
            self.select_search_text(&ctx);
        }

        self.status_line(ui);
        self.update_ui(ui);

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
                self.select_search_text(&ctx);
            }
            LeftAction::Open(item, id) => {
                self.open_item(&item, id);
                self.select_search_text(&ctx);
            }
            LeftAction::ClearHistory => {
                self.user.clear_history();
                self.history = None;
                self.history_sel = ListSel::default();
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
            self.select_search_text(&ctx);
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

/// The direction `by` steps from `d` in [`Direction::ALL`], wrapping around.
fn step_direction(d: Direction, by: i32) -> Direction {
    let n = Direction::ALL.len() as i32;
    let at = Direction::ALL.iter().position(|&x| x == d).unwrap_or(0) as i32;
    Direction::ALL[(at + by).rem_euclid(n) as usize]
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frames += 1;
        let ctx = ui.ctx().clone();
        self.poll_update(&ctx);
        let keys = self.frame_start(&ctx);
        match (&self.db, self.screen) {
            (Db::Missing(_), _) => {
                self.update_ui(ui);
                let busy = self.update.busy();
                let mut download = false;
                if let Db::Missing(m) = &self.db {
                    egui::CentralPanel::default().show(ui, |ui| download = m.show(ui, busy));
                }
                if download && self.update.request() {
                    ctx.request_repaint();
                }
            }
            (Db::Ready(_), Screen::Main) => self.main_ui(ui, keys),
            (Db::Ready(_), _) => self.screen_ui(ui),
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
        if self.persist {
            self.settings.save(storage);
        }
    }

    /// Quitting during an update cancels it and waits briefly for the worker to clean up
    /// (see [`update::EXIT_WAIT`]); it never waits forever.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.update = Update::default();
    }

    /// Off in bench mode and with `OPENDICT_STATE_DIR=none`: then nothing is written to the
    /// storage at all (eframe flushes only a dirty storage).
    fn persist_egui_memory(&self) -> bool {
        self.persist
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_steps_wrap_around() {
        use Direction::{EnEs, EsEn, Synonyms};
        assert_eq!(step_direction(Synonyms, 1), EsEn);
        assert_eq!(step_direction(EsEn, 1), EnEs);
        assert_eq!(step_direction(EnEs, 1), Synonyms);
        assert_eq!(step_direction(Synonyms, -1), EnEs);
        assert_eq!(step_direction(EsEn, -1), Synonyms);
        assert_eq!(step_direction(EnEs, 3), EnEs);
        assert_eq!(step_direction(EnEs, -4), EsEn);
    }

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
        assert_eq!(m.tried[0].source, "--db flag");
        assert!(!m.tried[0].exists);
        assert_eq!(m.error, None);

        // A directory is not a candidate file: missing, as above.
        let Db::Missing(m) = open_db(Some(&dir)) else {
            panic!("opened a directory")
        };
        assert_eq!(
            (m.tried.len(), m.tried[0].exists, m.error),
            (1, false, None)
        );

        // A file that is not a dictionary: found, with the reason.
        let Db::Missing(m) = open_db(Some(&not_dict)) else {
            panic!("opened a non-SQLite file")
        };
        assert!(m.tried[0].exists);
        assert!(m.error.is_some(), "{m:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn lookup_first(d: &Dict, q: &str, dir: Direction) -> (EntryId, WordKey) {
        let res = d.lookup(q, dir).unwrap();
        let e = &res.hits.first().expect("a hit").entry;
        (e.id, WordKey::of(e))
    }

    /// The worker's result simulated: a second fixture DB (other entry ids) as the staging
    /// file. The swap replaces the live DB, the new one is open, the query runs again, and
    /// favorites and history resolve against it by their WordKey.
    #[test]
    fn swap_replaces_the_live_db_and_user_data_survives() {
        use crate::lists::ListItem;
        use crate::test_db::{dict_from, fixture_dict};

        let (live_dir, old) = fixture_dict("swap-live");
        let live = live_dir.0.join(DB_FILE_NAME);
        let (perro_old, perro) = lookup_first(&old, "perro", Direction::EsEn);
        let mut u = UserData::in_memory();
        assert!(u.set_favorite(&perro, true));
        u.push_history("perro", Direction::EsEn, &perro);

        // The "new" DB: without `casa`, so the ids after it move. (Some fixture lines are
        // deliberately not JSON: they stay.)
        let lines: Vec<String> = fixtures::kaikki::fixture_lines(None)
            .into_iter()
            .filter(|l| {
                !serde_json::from_str::<serde_json::Value>(l)
                    .is_ok_and(|v| v["word"] == "casa" && v["lang_code"] == "es")
            })
            .collect();
        let (new_dir, new) = dict_from("swap-new", lines);
        drop(new);
        let staging = live_dir.0.join("dict.db.new");
        std::fs::rename(new_dir.0.join(DB_FILE_NAME), &staging).unwrap();

        let (db, swap) = swap_db(Db::Ready(old), &staging, &live);
        assert_eq!(swap, Swap::Replaced);
        assert!(!staging.exists());
        let Db::Ready(dict) = db else {
            panic!("the new DB is not open")
        };
        assert_eq!(dict.path(), live.as_path());

        // The query again, on the new DB.
        let mut search = Search::new(Direction::EsEn);
        search.query = "perro".into();
        assert_eq!(search.refresh(&dict), Refresh::Changed);
        let row = search.selected_row().expect("perro is found");
        assert_ne!(row.id, perro_old, "the ids changed with the rebuild");
        assert_eq!(dict.entry(row.id).unwrap().summary.word, "perro");

        // Favorites and history resolve by WordKey.
        for mut item in u
            .favorites()
            .into_iter()
            .map(ListItem::from_favorite)
            .chain(u.history().into_iter().map(ListItem::from_history))
        {
            let id = item.target(&dict).expect("still resolves");
            assert_eq!(id, row.id);
        }
    }

    /// A failed rename (here: no staging file) reopens the old DB, unchanged.
    #[test]
    fn a_failed_swap_reopens_the_old_db() {
        let (live_dir, old) = crate::test_db::fixture_dict("swap-fail");
        let live = live_dir.0.join(DB_FILE_NAME);
        let (id, _) = lookup_first(&old, "perro", Direction::EsEn);
        let (db, swap) = swap_db(Db::Ready(old), &live_dir.0.join("dict.db.new"), &live);
        assert!(matches!(swap, Swap::RenameFailed(_)), "{swap:?}");
        let Db::Ready(dict) = db else {
            panic!("the old DB was not reopened")
        };
        assert_eq!(lookup_first(&dict, "perro", Direction::EsEn).0, id);

        // Without a DB before, the missing-DB screen stays.
        let m = MissingDb {
            tried: Vec::new(),
            error: Some("x".into()),
            data_dir: None,
        };
        let (db, swap) = swap_db(Db::Missing(m.clone()), &live_dir.0.join("nope"), &live);
        assert!(matches!(swap, Swap::RenameFailed(_)));
        assert!(matches!(db, Db::Missing(got) if got == m));
    }

    /// An app on the DB in `dir`, in bench mode: in-memory `user.db`, no global hotkey, no
    /// eframe storage.
    fn bench_app(dir: &crate::test_db::TempDir) -> App {
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let app = App::new(
            &cc,
            Some(&dir.0.join(DB_FILE_NAME)),
            Some(Bench::default()),
            None,
            false,
        );
        assert!(matches!(app.db, Db::Ready(_)));
        app
    }

    fn dict(app: &App) -> &Dict {
        let Db::Ready(d) = &app.db else {
            panic!("no DB")
        };
        d
    }

    fn shown_word(app: &App) -> String {
        app.entry
            .as_ref()
            .expect("an entry")
            .entry
            .summary
            .word
            .clone()
    }

    /// The History/Favorites selection stays on its item when the list reloads: opening the
    /// selected history item pushes a new row at the top, and removing a favorite above the
    /// selected one shifts the rows.
    #[test]
    fn list_selection_survives_reloads() {
        let (dir, d) = crate::test_db::fixture_dict("app-list-sel");
        drop(d);
        let mut app = bench_app(&dir);
        let (_, casa) = lookup_first(dict(&app), "casa", Direction::EsEn);
        let (_, perro) = lookup_first(dict(&app), "perro", Direction::EsEn);
        let (_, dog) = lookup_first(dict(&app), "dog", Direction::EnEs);
        app.user.push_history("dog", Direction::EnEs, &dog);
        app.user.push_history("perro", Direction::EsEn, &perro);
        app.user.push_history("casa", Direction::EsEn, &casa);

        // History [casa, perro, dog]: select perro, open it.
        app.tab = Tab::History;
        let items = list_items(&mut app.history, &mut app.user, Tab::History);
        app.history_sel.select(items, Some(1));
        app.open_selected_item();
        assert_eq!(shown_word(&app), "perro");
        assert!(app.history.is_none(), "a new row: the list is reloaded");
        let items = list_items(&mut app.history, &mut app.user, Tab::History);
        let words: Vec<&str> = items.iter().map(|i| i.key.word.as_str()).collect();
        assert_eq!(words, ["perro", "casa", "perro", "dog"]);
        let i = app.history_sel.index(items).expect("still selected");
        assert_eq!(items[i].key, perro, "not the row that moved into its place");
        // Enter again opens perro again, not casa.
        app.open_selected_item();
        assert_eq!(shown_word(&app), "perro");

        // Favorites: select the last one, then remove the first one from its entry.
        for k in [&casa, &perro, &dog] {
            app.user.set_favorite(k, true);
        }
        app.tab = Tab::Favorites;
        let items = list_items(&mut app.favorites, &mut app.user, Tab::Favorites);
        let last = items.last().expect("favorites").key.clone();
        let first = items[0].key.clone();
        app.favorites_sel.step(items, -1);
        let first_id = user::resolve(dict(&app), &first).unwrap().unwrap();
        app.show_entry(first_id, &[]);
        app.toggle_favorite();
        assert!(app.favorites.is_none());
        let items = list_items(&mut app.favorites, &mut app.user, Tab::Favorites);
        assert_eq!(items.len(), 2);
        let i = app.favorites_sel.index(items).expect("still selected");
        assert_eq!(items[i].key, last);
    }

    /// After a DB update the entry on screen is selected again with its own etymology, not
    /// the first etymology of its (word, pos).
    #[test]
    fn the_reselect_after_an_update_keeps_the_etymology() {
        use fixtures::kaikki::{entry, sense, to_line};
        let mut lines = fixtures::kaikki::fixture_lines(None);
        for (n, gloss) in [(1, "fox"), (2, "sly person")] {
            lines.push(to_line(
                &entry("es", "zorrete", "noun")
                    .etymology(n)
                    .sense(sense([gloss]))
                    .build(),
            ));
        }
        let (dir, d) = crate::test_db::dict_from("app-reselect-etym", lines);
        drop(d);
        let mut app = bench_app(&dir);
        app.search.direction = Direction::EsEn;
        app.search.query = "zorrete".into();
        app.refresh(0.0);
        let key = WordKey::of(&app.entry.as_ref().unwrap().entry.summary);
        let second = user::resolve_etym(dict(&app), &key, Some(2))
            .unwrap()
            .unwrap();
        assert!(app.search.select_id(second));
        app.load_selected();
        assert_eq!(app.entry.as_ref().unwrap().entry.summary.etym_no, 2);

        // The same DB stands in for the new one: only the reselect is tested here.
        app.after_new_db(Some((key, 2)));
        let s = app.entry.as_ref().expect("reselected");
        assert_eq!((s.id, s.entry.summary.etym_no), (second, 2));
        assert_eq!(app.search.selected_row().map(|r| r.id), Some(second));
    }

    /// Bench mode's canned "swap failed" strip: "Retry swap" never swaps anything in.
    #[test]
    fn bench_mode_never_swaps() {
        let (dir, d) = crate::test_db::fixture_dict("app-bench-swap");
        drop(d);
        let mut app = bench_app(&dir);
        let path = dict(&app).path().to_owned();
        app.update = Update::bench(BenchUpdate::SwapFailed);
        assert!(app.update.retry_swap());
        let outcome = app.update.pending_swap().expect("swapping");
        app.finish_update(&outcome);
        let update::State::SwapFailed { error, .. } = &app.update.state else {
            panic!("{}", app.update.state.name())
        };
        assert!(error.contains("bench"), "{error}");
        assert_eq!(dict(&app).path(), path, "the DB in use is unchanged");
    }

    /// "Update database…" ends hotkey recording, which would otherwise go on behind the
    /// confirmation dialog.
    #[test]
    fn update_request_ends_hotkey_recording() {
        let (dir, d) = crate::test_db::fixture_dict("app-update-capture");
        drop(d);
        let mut app = bench_app(&dir);
        app.screen = Screen::Settings;
        app.hotkey_editor.capturing = true;
        let ctx = egui::Context::default();
        app.apply(&ctx, prefs::Action::UpdateDatabase);
        assert!(app.update.confirming());
        assert!(!app.hotkey_editor.capturing);
    }

    /// A clicked English word that only has a reverse hit (a Spanish entry found through its
    /// gloss) opens that entry; its history row reopens it in the results again.
    #[test]
    fn a_clicked_reverse_hit_reopens_from_history() {
        use fixtures::kaikki::{entry, sense, to_line};
        let mut lines = fixtures::kaikki::fixture_lines(None);
        lines.push(to_line(
            &entry("es", "zzlebrel", "noun")
                .sense(sense(["wolfhoundish"]))
                .build(),
        ));
        let (dir, d) = crate::test_db::dict_from("app-reverse-history", lines);
        drop(d);
        let mut app = bench_app(&dir);
        // From a Spanish entry, an English link opens in EN→ES.
        app.search.direction = Direction::EsEn;
        app.follow(Link {
            target: "wolfhoundish".into(),
            lang: dict_core::Lang::En,
        });
        let row = app.search.selected_row().expect("a hit").clone();
        assert!(row.reverse, "only a reverse hit");
        assert_eq!(shown_word(&app), "zzlebrel");

        let items = list_items(&mut app.history, &mut app.user, Tab::History);
        let item = items[0].clone();
        assert_eq!(item.reopen_query(), "wolfhoundish");
        assert_eq!(item.direction, Some(Direction::EnEs));

        // Elsewhere, then the history item again: found in the results, and shown.
        app.follow(Link {
            target: "perro".into(),
            lang: dict_core::Lang::Es,
        });
        assert_eq!(shown_word(&app), "perro");
        let id = user::resolve(dict(&app), &item.key).unwrap().unwrap();
        app.open_item(&item, id);
        assert_eq!(shown_word(&app), "zzlebrel");
        assert_eq!(app.search.selected_row().map(|r| r.id), Some(row.id));

        // A clicked word with a primary hit is still recorded with an empty query.
        let items = list_items(&mut app.history, &mut app.user, Tab::History);
        let perro = items.iter().find(|i| i.key.word == "perro").unwrap();
        assert_eq!(perro.query, "");
    }
}
