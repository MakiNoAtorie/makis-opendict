//! The History and Favorites lists of the left panel. Items are keyed by [`WordKey`]; each
//! is resolved to an entry of the open `dict.db` (through `Dict::find_entries`) the first
//! time it becomes visible. Items whose word is gone after a rebuild stay listed, greyed out
//! and not clickable. A failed lookup is not remembered: the item is tried again next frame.
//!
//! The keyboard selection ([`ListSel`]) remembers the selected *item*, not a row index, so it
//! stays on the same item when the list is reloaded (a new history row at the top, a removed
//! favorite) and is gone when the item is.

use dict_core::{Dict, Direction, EntryId, Favorite, HistoryItem, Lang, WordKey};
use eframe::egui::{self, RichText, Sense, Ui, UiBuilder, WidgetInfo, accesskit};

use crate::search::ListScroll;
use crate::user::resolve;

/// The tabs of the left panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Results,
    History,
    Favorites,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Results, Tab::History, Tab::Favorites];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Results => "Results",
            Tab::History => "History",
            Tab::Favorites => "Favorites",
        }
    }
}

/// One row of the History or Favorites list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub key: WordKey,
    /// History: the search box text it was opened with (empty for a clicked word).
    /// Favorites: empty.
    pub query: String,
    /// History: the direction it was opened in. Favorites: `None` (the word's language
    /// decides, see [`crate::nav::direction_for`]).
    pub direction: Option<Direction>,
    /// The row text.
    pub text: String,
    /// History: the row's id in `user.db` (two rows may have the same key and query).
    /// Favorites: `None` (the key is unique).
    row: Option<i64>,
    /// The entry it opens: `None` until resolved, then `Some(None)` if the word is gone.
    /// A failed lookup leaves it `None`.
    target: Option<Option<EntryId>>,
}

/// What a [`ListItem`] opens in the open `dict.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Found(EntryId),
    /// The word is not in this dictionary (a rebuilt `dict.db`).
    Gone,
    /// The lookup failed; it is tried again next time.
    Failed,
}

/// What identifies a list item across reloads of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ItemId {
    row: Option<i64>,
    key: WordKey,
}

fn heading(k: &WordKey) -> String {
    format!("{} ({})", k.word, k.pos)
}

fn lang_label(l: Lang) -> &'static str {
    match l {
        Lang::Es => "ES",
        Lang::En => "EN",
    }
}

impl ListItem {
    pub fn from_history(h: HistoryItem) -> Self {
        let q = h.query.trim();
        let text = if q.is_empty() || dict_core::fold(q) == dict_core::fold(&h.key.word) {
            format!("{} · {}", heading(&h.key), h.direction.label())
        } else {
            format!("{q} → {} · {}", heading(&h.key), h.direction.label())
        };
        Self {
            text,
            query: h.query,
            direction: Some(h.direction),
            key: h.key,
            row: Some(h.id),
            target: None,
        }
    }

    pub fn from_favorite(f: Favorite) -> Self {
        Self {
            text: format!("{} · {}", heading(&f.key), lang_label(f.key.lang)),
            query: String::new(),
            direction: None,
            key: f.key,
            row: None,
            target: None,
        }
    }

    /// The entry this item opens in `dict`, if it can be opened now.
    pub fn target(&mut self, dict: &Dict) -> Option<EntryId> {
        match self.resolve(dict) {
            Target::Found(id) => Some(id),
            Target::Gone | Target::Failed => None,
        }
    }

    /// What this item opens in `dict`: found or gone are resolved once, then cached; a
    /// failed lookup is not cached.
    pub fn resolve(&mut self, dict: &Dict) -> Target {
        self.resolve_with(|k| resolve(dict, k))
    }

    fn resolve_with(
        &mut self,
        lookup: impl FnOnce(&WordKey) -> Result<Option<EntryId>, dict_core::Error>,
    ) -> Target {
        let found = match self.target {
            Some(t) => t,
            None => match lookup(&self.key) {
                Ok(t) => *self.target.insert(t),
                Err(_) => return Target::Failed,
            },
        };
        found.map_or(Target::Gone, Target::Found)
    }

    fn id(&self) -> ItemId {
        ItemId {
            row: self.row,
            key: self.key.clone(),
        }
    }

    fn is(&self, id: &ItemId) -> bool {
        self.row == id.row && self.key == id.key
    }

    /// The search box text to reopen it with: the stored query, or the word.
    pub fn reopen_query(&self) -> String {
        if self.query.trim().is_empty() {
            self.key.word.clone()
        } else {
            self.query.clone()
        }
    }
}

/// The keyboard selection of a History/Favorites list (↑/↓ move it, Enter opens it). It
/// holds the selected item's identity, so it follows the item when the list is reloaded.
#[derive(Debug, Default, Clone)]
pub struct ListSel {
    selected: Option<ItemId>,
    scroll: ListScroll,
}

impl ListSel {
    /// The row of the selected item in `items`, if it is there.
    pub fn index(&self, items: &[ListItem]) -> Option<usize> {
        let id = self.selected.as_ref()?;
        items.iter().position(|it| it.is(id))
    }

    /// Selects row `i` of `items` (nothing if it is out of range).
    pub fn select(&mut self, items: &[ListItem], i: Option<usize>) {
        self.selected = i.and_then(|i| items.get(i)).map(ListItem::id);
    }

    /// Moves the selection `by` rows of `items` and scrolls it into view.
    pub fn step(&mut self, items: &[ListItem], by: i32) {
        let next = crate::keys::step(self.index(items), items.len(), by);
        self.select(items, next);
        self.scroll.request();
    }
}

/// A virtualized list of items, labelled `label` for accessibility. Returns the index of
/// the clicked item (only items that resolve to an entry can be clicked), which also becomes
/// the selection.
pub fn show(
    ui: &mut Ui,
    label: &str,
    items: &mut [ListItem],
    dict: &Dict,
    empty: &str,
    sel: &mut ListSel,
) -> Option<usize> {
    if items.is_empty() {
        ui.weak(empty);
        return None;
    }
    let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
    let mut clicked = None;
    let n = items.len();
    let selected = sel.index(items);
    ui.scope_builder(
        UiBuilder::new()
            .accessibility_label(label)
            .accessibility_role(accesskit::Role::List),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let area = egui::ScrollArea::vertical()
                .id_salt(label)
                .auto_shrink([false, false]);
            let out =
                sel.scroll
                    .area(area, selected, row_h)
                    .show_rows(ui, row_h, n, |ui, range| {
                        for i in range {
                            let item = &mut items[i];
                            let target = item.resolve(dict);
                            if row_ui(ui, item, i, target, selected == Some(i), row_h) {
                                clicked = Some(i);
                            }
                        }
                    });
            sel.scroll.record(&out);
        },
    );
    if clicked.is_some() {
        sel.select(items, clicked);
    }
    clicked
}

/// One row; returns true if it was clicked.
fn row_ui(ui: &mut Ui, item: &ListItem, i: usize, target: Target, selected: bool, h: f32) -> bool {
    let present = matches!(target, Target::Found(_));
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
    let id = ui.scope_id().with(("item", i));
    let sense = if present {
        Sense::click()
    } else {
        Sense::hover()
    };
    let resp = ui.interact(rect, id, sense);
    let v = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, 0.0, v.selection.bg_fill);
    } else if present && resp.hovered() {
        ui.painter()
            .rect_filled(rect, 0.0, v.widgets.hovered.bg_fill);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            0.0,
            v.selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    let color = if present {
        v.text_color()
    } else {
        v.weak_text_color()
    };
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(egui::vec2(4.0, 3.0))));
    child.add(
        egui::Label::new(RichText::new(&item.text).color(color))
            .selectable(false)
            .truncate(),
    );
    let why = match target {
        Target::Found(_) => None,
        Target::Gone => Some("not in this dictionary"),
        Target::Failed => Some("could not be looked up"),
    };
    let a11y = match why {
        None => item.text.clone(),
        Some(why) => format!("{} ({why})", item.text),
    };
    resp.widget_info(|| WidgetInfo::selected(accesskit::Role::ListItem, present, selected, &a11y));
    if let Some(why) = why {
        resp.on_hover_text(why);
        return false;
    }
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(lang: Lang, word: &str, pos: &str) -> WordKey {
        WordKey {
            lang,
            word: word.into(),
            pos: pos.into(),
        }
    }

    #[test]
    fn item_texts_and_reopen_queries() {
        let h = |q: &str| {
            ListItem::from_history(HistoryItem {
                id: 1,
                query: q.into(),
                direction: Direction::EsEn,
                key: key(Lang::Es, "ir", "verb"),
                ts: 0,
            })
        };
        let it = h("fui");
        assert_eq!(it.text, "fui → ir (verb) · ES→EN");
        assert_eq!(it.reopen_query(), "fui");
        assert_eq!(it.direction, Some(Direction::EsEn));
        // A clicked word (empty query) or the word itself: no arrow.
        assert_eq!(h("").text, "ir (verb) · ES→EN");
        assert_eq!(h("").reopen_query(), "ir");
        assert_eq!(h(" IR ").text, "ir (verb) · ES→EN");

        let f = ListItem::from_favorite(Favorite {
            key: key(Lang::En, "dog", "noun"),
            added_ts: 0,
        });
        assert_eq!(f.text, "dog (noun) · EN");
        assert_eq!((f.direction, f.reopen_query()), (None, "dog".to_owned()));
    }

    /// Found and gone are cached; a failed lookup is not (it is tried again).
    #[test]
    fn a_failed_lookup_is_not_cached() {
        let mut it = ListItem::from_favorite(Favorite {
            key: key(Lang::Es, "casa", "noun"),
            added_ts: 0,
        });
        let fail = |_: &WordKey| Err(dict_core::Error::EntryNotFound(EntryId(0)));
        assert_eq!(it.resolve_with(fail), Target::Failed);
        assert_eq!(
            it.resolve_with(|_| Ok(Some(EntryId(7)))),
            Target::Found(EntryId(7))
        );
        assert_eq!(it.resolve_with(fail), Target::Found(EntryId(7)), "cached");

        let mut gone = it.clone();
        gone.target = None;
        assert_eq!(gone.resolve_with(|_| Ok(None)), Target::Gone);
        assert_eq!(gone.resolve_with(|_| Ok(Some(EntryId(1)))), Target::Gone);
    }

    fn hist(id: i64, word: &str) -> ListItem {
        ListItem::from_history(HistoryItem {
            id,
            query: word.into(),
            direction: Direction::EsEn,
            key: key(Lang::Es, word, "noun"),
            ts: 0,
        })
    }

    /// The selection follows its item when the list is reloaded with rows added above it or
    /// removed, and is gone with its item.
    #[test]
    fn the_selection_follows_its_item_across_reloads() {
        let items = vec![hist(3, "casa"), hist(2, "perro"), hist(1, "gato")];
        let mut sel = ListSel::default();
        sel.step(&items, 1);
        sel.step(&items, 1);
        assert_eq!(sel.index(&items), Some(1));

        // A new row for perro (another id, the same key and query) at the top.
        let reloaded = vec![
            hist(4, "perro"),
            hist(3, "casa"),
            hist(2, "perro"),
            hist(1, "gato"),
        ];
        assert_eq!(
            sel.index(&reloaded),
            Some(2),
            "still the row that was selected"
        );
        sel.step(&reloaded, 1);
        assert_eq!(reloaded[sel.index(&reloaded).unwrap()].key.word, "gato");

        // Favorites: a removed item above the selection.
        let fav = |w: &str| {
            ListItem::from_favorite(Favorite {
                key: key(Lang::Es, w, "noun"),
                added_ts: 0,
            })
        };
        let favs = vec![fav("a"), fav("b"), fav("c")];
        let mut sel = ListSel::default();
        sel.select(&favs, Some(2));
        let fewer = vec![fav("b"), fav("c")];
        assert_eq!(sel.index(&fewer), Some(1));
        // The selected item removed: nothing is selected, Enter opens nothing.
        assert_eq!(sel.index(&[fav("a"), fav("b")]), None);
        // Cleared list.
        assert_eq!(sel.index(&[]), None);
        sel.step(&[], 1);
        assert_eq!(sel.index(&favs), None);
    }
}

/// Favorites and history against two fixture DBs with different entry ids: the second one is
/// built without the lines of Spanish `casa` and English `bank`, so the entries sorted after
/// them (`perro`, `dog`) get other ids (ids are assigned in sorted order), and `casa` is gone.
#[cfg(test)]
mod rebuild {
    use dict_core::{Direction, Lang, WordKey};

    use super::ListItem;
    use crate::test_db::{dict_from, fixture_dict};
    use crate::user::UserData;

    fn is_one_of(line: &str, drop: &[(&str, &str)]) -> bool {
        serde_json::from_str::<serde_json::Value>(line).is_ok_and(|v| {
            drop.iter()
                .any(|(lang, word)| v["word"] == *word && v["lang_code"] == *lang)
        })
    }

    fn key(d: &dict_core::Dict, q: &str, dir: Direction) -> (dict_core::EntryId, WordKey) {
        let res = d.lookup(q, dir).unwrap();
        let e = &res.hits.first().expect("a hit").entry;
        assert_eq!(e.word, q);
        (e.id, WordKey::of(e))
    }

    #[test]
    fn favorites_and_history_survive_a_rebuild() {
        let (_d1, old) = fixture_dict("rebuild-old");
        let lines: Vec<String> = fixtures::kaikki::fixture_lines(None)
            .into_iter()
            .filter(|l| !is_one_of(l, &[("es", "casa"), ("en", "bank")]))
            .collect();
        let (_d2, new) = dict_from("rebuild-new", lines);

        let (perro_old, perro) = key(&old, "perro", Direction::EsEn);
        let (_, casa) = key(&old, "casa", Direction::EsEn);
        let (dog_old, dog) = key(&old, "dog", Direction::EnEs);
        assert_eq!(perro.lang, Lang::Es);

        let mut u = UserData::in_memory();
        for k in [&perro, &casa, &dog] {
            assert!(u.set_favorite(k, true));
        }
        u.push_history("perr", Direction::EsEn, &perro);
        u.push_history("casa", Direction::EsEn, &casa);

        // Against the old DB everything resolves, to the old ids.
        let mut favs: Vec<ListItem> = u
            .favorites()
            .into_iter()
            .map(ListItem::from_favorite)
            .collect();
        assert_eq!(favs.len(), 3);
        for f in &mut favs {
            assert!(f.target(&old).is_some(), "{f:?}");
        }

        // Against the rebuilt DB (fresh items: the resolution is cached per item).
        let mut favs: Vec<ListItem> = u
            .favorites()
            .into_iter()
            .map(ListItem::from_favorite)
            .collect();
        let mut by_word = |w: &str| {
            let f = favs.iter_mut().find(|f| f.key.word == w).unwrap();
            f.target(&new)
        };
        let perro_new = by_word("perro").expect("perro survives");
        let dog_new = by_word("dog").expect("dog survives");
        assert_eq!(by_word("casa"), None, "casa is gone: listed, greyed out");
        // The ids really changed, and the keys found the same words.
        assert_ne!(perro_new, perro_old);
        assert_ne!(dog_new, dog_old);
        assert_eq!(new.entry(perro_new).unwrap().summary.word, "perro");
        assert_eq!(new.entry(dog_new).unwrap().summary.word, "dog");

        let mut hist: Vec<ListItem> = u
            .history()
            .into_iter()
            .map(ListItem::from_history)
            .collect();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].key, casa);
        assert_eq!(hist[0].target(&new), None);
        assert_eq!(hist[1].target(&new), Some(perro_new));
        assert_eq!(hist[1].reopen_query(), "perr");
    }
}

/// Clicks on a row's text (not just on its padding) open the item: the row text must not be
/// a selectable label, which would take the click.
#[cfg(test)]
mod click {
    use dict_core::{Direction, WordKey};
    use eframe::egui::vec2;

    use super::{ListItem, ListSel, show};
    use crate::test_db::{click_at, fixture_dict};

    #[test]
    fn a_click_on_the_row_text_opens_the_item() {
        let (_d, dict) = fixture_dict("lists-click");
        let res = dict.lookup("perro", Direction::EsEn).unwrap();
        let key = WordKey::of(&res.hits[0].entry);
        let mut items = vec![ListItem::from_favorite(dict_core::Favorite {
            key,
            added_ts: 0,
        })];
        // 10 px in: on the first letters of the row text.
        let mut sel = ListSel::default();
        let clicked = click_at(vec2(10.0, 10.0), |ui| {
            show(ui, "Favorites", &mut items, &dict, "none", &mut sel)
        });
        assert_eq!(clicked, Some(0));
        assert_eq!(sel.index(&items), Some(0), "a click also selects");
        sel.step(&items, 1);
        assert_eq!(sel.index(&items), Some(0));
        sel.select(&items, None);
        sel.step(&items, -1);
        assert_eq!(sel.index(&items), Some(0));
    }
}
