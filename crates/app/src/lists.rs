//! The History and Favorites lists of the left panel. Items are keyed by [`WordKey`]; each
//! is resolved to an entry of the open `dict.db` (through `Dict::find_entries`) the first
//! time it becomes visible. Items whose word is gone after a rebuild stay listed, greyed out
//! and not clickable.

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
    /// The entry it opens: `None` until resolved, then `Some(None)` if the word is gone.
    target: Option<Option<EntryId>>,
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
            target: None,
        }
    }

    pub fn from_favorite(f: Favorite) -> Self {
        Self {
            text: format!("{} · {}", heading(&f.key), lang_label(f.key.lang)),
            query: String::new(),
            direction: None,
            key: f.key,
            target: None,
        }
    }

    /// The entry this item opens in `dict` (resolved once, then cached).
    pub fn target(&mut self, dict: &Dict) -> Option<EntryId> {
        *self.target.get_or_insert_with(|| resolve(dict, &self.key))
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

/// The keyboard selection of a History/Favorites list (↑/↓ move it, Enter opens it).
#[derive(Debug, Default, Clone, Copy)]
pub struct ListSel {
    pub selected: Option<usize>,
    scroll: ListScroll,
}

impl ListSel {
    /// Moves the selection `by` items of `n` and scrolls it into view.
    pub fn step(&mut self, n: usize, by: i32) {
        self.selected = crate::keys::step(self.selected, n, by);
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
    let selected = sel.selected.filter(|&s| s < n);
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
                            let present = item.target(dict).is_some();
                            if row_ui(ui, item, i, present, selected == Some(i), row_h) {
                                clicked = Some(i);
                            }
                        }
                    });
            sel.scroll.record(&out);
        },
    );
    if clicked.is_some() {
        sel.selected = clicked;
    }
    clicked
}

/// One row; returns true if it was clicked.
fn row_ui(ui: &mut Ui, item: &ListItem, i: usize, present: bool, selected: bool, h: f32) -> bool {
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
    let a11y = if present {
        item.text.clone()
    } else {
        format!("{} (not in this dictionary)", item.text)
    };
    resp.widget_info(|| WidgetInfo::selected(accesskit::Role::ListItem, present, selected, &a11y));
    if !present {
        resp.on_hover_text("not in this dictionary");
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
        assert_eq!(sel.selected, Some(0), "a click also selects");
        sel.step(items.len(), 1);
        assert_eq!(sel.selected, Some(0));
        sel.selected = None;
        sel.step(items.len(), -1);
        assert_eq!(sel.selected, Some(0));
    }
}
