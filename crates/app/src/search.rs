//! The search state: query, direction, ranked results and the selection, recomputed only
//! when the query or the direction changes. Plus the results list widget.

use dict_core::{Dict, Direction, EntryId, FormMatch, LookupResult, Tier};
use eframe::egui::{self, Sense, Ui, UiBuilder, WidgetInfo, accesskit};

/// One row of the results list.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// A ranked headword hit (or an EN→ES reverse hit, `reverse: true`).
    Entry(ResultRow),
    /// The caption above the EN→ES reverse hits.
    ReverseHeader,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResultRow {
    pub id: EntryId,
    /// `word (pos)` / `word (pos, etym. 2)`.
    pub heading: String,
    /// EN→ES reverse hit: shown below the primary hits, with less emphasis.
    pub reverse: bool,
    /// Tier 3: the inflected forms that led here (`fui` → `ir`).
    pub forms: Vec<FormMatch>,
    /// Shown under the heading. Known up front for form and full-text hits; otherwise the
    /// gloss of [`Self::snippet_sense`], read from the DB when the row first becomes visible.
    pub snippet: Option<String>,
    /// The 1-based sense whose gloss is the snippet.
    pub snippet_sense: u32,
}

/// The rows of a lookup result: hits, then (EN→ES) a caption and the reverse hits.
pub fn rows_of(res: &LookupResult) -> Vec<Row> {
    let mut rows: Vec<Row> = res
        .hits
        .iter()
        .map(|h| {
            let snippet = match h.tier {
                Tier::Form => Some(
                    h.forms
                        .iter()
                        .map(|f| format!("{}: {} {}", f.form, f.label(), h.entry.word))
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
                Tier::FullText => h.snippet.clone(),
                _ => None,
            };
            Row::Entry(ResultRow {
                id: h.entry.id,
                heading: h.entry.heading(),
                reverse: false,
                forms: h.forms.clone(),
                snippet,
                snippet_sense: 1,
            })
        })
        .collect();
    if !res.reverse.is_empty() {
        rows.push(Row::ReverseHeader);
        rows.extend(res.reverse.iter().map(|r| {
            Row::Entry(ResultRow {
                id: r.entry.id,
                heading: r.entry.heading(),
                reverse: true,
                forms: Vec::new(),
                snippet: None,
                snippet_sense: r.senses.first().copied().unwrap_or(1),
            })
        }));
    }
    rows
}

/// What [`Search::refresh`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// Nothing changed.
    Unchanged,
    /// New results; the selection may have changed.
    Changed,
}

#[derive(Debug, Default)]
pub struct Search {
    pub query: String,
    pub direction: Direction,
    pub rows: Vec<Row>,
    /// Index into [`Self::rows`] (always an [`Row::Entry`]).
    pub selected: Option<usize>,
    /// The error of the last lookup, if it failed.
    pub error: Option<String>,
    /// The (query, direction) that [`Self::rows`] belong to.
    computed: Option<(String, Direction)>,
    /// Keeps the selected row in view after every selection change.
    scroll: ListScroll,
}

/// Keeps a virtualized list's selected row in view after ↑/↓: remembers the scroll offset
/// and viewport height of the last frame, and scrolls only if the row is not fully visible.
#[derive(Debug, Default, Clone, Copy)]
pub struct ListScroll {
    offset: f32,
    view: f32,
    pending: bool,
}

impl ListScroll {
    /// The next [`Self::area`] brings the selected row into view.
    pub fn request(&mut self) {
        self.pending = true;
    }

    /// `area`, scrolled so that row `selected` (rows of height `row_h`, no spacing) is
    /// visible, if that was requested. The request stays pending until the list has been
    /// shown once (its view height is known).
    pub fn area(
        &mut self,
        area: egui::ScrollArea,
        selected: Option<usize>,
        row_h: f32,
    ) -> egui::ScrollArea {
        if self.view > 0.0
            && std::mem::take(&mut self.pending)
            && let Some(i) = selected
        {
            let top = i as f32 * row_h;
            if let Some(o) = crate::keys::scroll_into_view(self.offset, self.view, top, top + row_h)
            {
                return area.vertical_scroll_offset(o);
            }
        }
        area
    }

    pub fn record<R>(&mut self, out: &egui::scroll_area::ScrollAreaOutput<R>) {
        self.offset = out.state.clamped_offset().y;
        self.view = out.inner_rect.height();
    }
}

impl Search {
    pub fn new(direction: Direction) -> Self {
        Self {
            direction,
            ..Self::default()
        }
    }

    /// Runs the lookup if the query or the direction changed since the last call, and
    /// selects the first hit.
    pub fn refresh(&mut self, dict: &Dict) -> Refresh {
        let key = (self.query.clone(), self.direction);
        if self.computed.as_ref() == Some(&key) {
            return Refresh::Unchanged;
        }
        self.computed = Some(key);
        match dict.lookup(&self.query, self.direction) {
            Ok(res) => {
                self.rows = rows_of(&res);
                self.error = None;
            }
            Err(e) => {
                self.rows.clear();
                self.error = Some(e.to_string());
            }
        }
        self.select_first();
        Refresh::Changed
    }

    pub fn selected_row(&self) -> Option<&ResultRow> {
        match self.selected.and_then(|i| self.rows.get(i)) {
            Some(Row::Entry(r)) => Some(r),
            _ => None,
        }
    }

    /// Selects the first hit (or nothing if there is none) and scrolls it into view.
    pub fn select_first(&mut self) {
        self.selected = self.rows.iter().position(|r| matches!(r, Row::Entry(_)));
        self.scroll.request();
    }

    /// Moves the selection `by` hits (↑/↓), skipping the reverse-hits caption, and scrolls
    /// it into view. Returns whether the selection changed.
    pub fn move_selection(&mut self, by: i32) -> bool {
        let hits: Vec<usize> = (0..self.rows.len())
            .filter(|&i| matches!(self.rows[i], Row::Entry(_)))
            .collect();
        let at = self
            .selected
            .and_then(|s| hits.iter().position(|&i| i == s));
        let Some(next) = crate::keys::step(at, hits.len(), by).map(|p| hits[p]) else {
            return false;
        };
        self.scroll.request();
        let changed = self.selected != Some(next);
        self.selected = Some(next);
        changed
    }

    /// Selects the first row of entry `id` (a primary hit before a reverse one) and scrolls
    /// it into view. Returns false, and clears the selection, if no row has it.
    pub fn select_id(&mut self, id: EntryId) -> bool {
        self.selected = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::Entry(e) if e.id == id));
        self.scroll.request();
        self.selected.is_some()
    }

    /// Fills in the snippets of `range` that are still missing.
    fn load_snippets(&mut self, dict: &Dict, range: std::ops::Range<usize>) {
        for row in &mut self.rows[range] {
            if let Row::Entry(r) = row
                && r.snippet.is_none()
            {
                r.snippet = Some(
                    dict.sense_gloss(r.id, r.snippet_sense)
                        .ok()
                        .flatten()
                        .map(|g| {
                            if r.reverse {
                                format!("{}. {g}", r.snippet_sense)
                            } else {
                                g
                            }
                        })
                        .unwrap_or_default(),
                );
            }
        }
    }

    /// The results list: virtualized rows of heading + snippet. Returns true if the user
    /// selected another row.
    pub fn show_list(&mut self, ui: &mut Ui, dict: &Dict) -> bool {
        let text_h = ui.text_style_height(&egui::TextStyle::Body);
        let pad = 3.0;
        let row_h = 2.0 * text_h + 2.0 * pad;
        let mut clicked = None;
        let n = self.rows.len();
        let selected = self.selected;
        let mut scroll = self.scroll;
        ui.scope_builder(
            UiBuilder::new()
                .accessibility_label("Results")
                .accessibility_role(accesskit::Role::List),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let area = egui::ScrollArea::vertical()
                    .id_salt("results")
                    .auto_shrink([false, false]);
                let out =
                    scroll
                        .area(area, selected, row_h)
                        .show_rows(ui, row_h, n, |ui, range| {
                            self.load_snippets(dict, range.clone());
                            for i in range {
                                if let Some(new) =
                                    row_ui(ui, &self.rows[i], i, selected == Some(i), row_h, pad)
                                {
                                    clicked = Some(new);
                                }
                            }
                        });
                scroll.record(&out);
            },
        );
        self.scroll = scroll;
        if n == 0 && !self.query.trim().is_empty() {
            ui.weak("No results.");
        }
        match clicked {
            Some(i) if Some(i) != self.selected => {
                self.selected = Some(i);
                true
            }
            _ => false,
        }
    }
}

/// One results row; returns its index if it was clicked.
fn row_ui(ui: &mut Ui, row: &Row, i: usize, selected: bool, h: f32, pad: f32) -> Option<usize> {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
    let inner = rect.shrink2(egui::vec2(4.0, pad));
    match row {
        Row::ReverseHeader => {
            let mut child = ui.new_child(UiBuilder::new().max_rect(inner));
            child.add_space(h - 2.0 * pad - child.text_style_height(&egui::TextStyle::Body));
            child.weak("Spanish glosses:");
            None
        }
        Row::Entry(r) => {
            let id = ui.scope_id().with(("row", i));
            let resp = ui.interact(rect, id, Sense::click());
            let v = ui.visuals();
            if selected {
                ui.painter().rect_filled(rect, 0.0, v.selection.bg_fill);
            } else if resp.hovered() {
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
            let (strong, weak) = if r.reverse {
                (v.weak_text_color(), v.weak_text_color())
            } else if selected {
                (v.widgets.active.fg_stroke.color, v.weak_text_color())
            } else {
                (v.strong_text_color(), v.weak_text_color())
            };
            let snippet = r.snippet.as_deref().unwrap_or("");
            let mut child = ui.new_child(UiBuilder::new().max_rect(inner));
            child.add(
                egui::Label::new(egui::RichText::new(&r.heading).color(strong))
                    .selectable(false)
                    .truncate(),
            );
            child.add(
                egui::Label::new(egui::RichText::new(snippet).color(weak))
                    .selectable(false)
                    .truncate(),
            );
            resp.widget_info(|| {
                WidgetInfo::selected(
                    accesskit::Role::ListItem,
                    true,
                    selected,
                    format!("{}: {snippet}", r.heading),
                )
            });
            resp.clicked().then_some(i)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dict_core::{EntrySummary, Hit, Lang, ReverseHit};

    /// Every way the selection changes asks the list to scroll to it; the request waits until
    /// the list has a view height, then scrolls once.
    #[test]
    fn selection_changes_scroll_the_list() {
        let mut s = Search::new(Direction::EsEn);
        let hit = |id| {
            Row::Entry(ResultRow {
                id: EntryId(id),
                heading: String::new(),
                reverse: false,
                forms: Vec::new(),
                snippet: None,
                snippet_sense: 1,
            })
        };
        s.rows = vec![hit(1), hit(2), hit(3)];
        for change in [
            Search::select_first as fn(&mut Search),
            |s: &mut Search| {
                s.select_id(EntryId(1));
            },
            |s: &mut Search| {
                s.move_selection(1);
            },
        ] {
            s.scroll = ListScroll::default();
            change(&mut s);
            assert!(s.scroll.pending);
        }

        let area = || egui::ScrollArea::vertical();
        let mut sc = ListScroll::default();
        sc.request();
        // Not shown yet (no view height): still pending.
        let _ = sc.area(area(), Some(30), 10.0);
        assert!(sc.pending);
        sc.view = 100.0;
        sc.offset = 0.0;
        let _ = sc.area(area(), Some(30), 10.0);
        assert!(!sc.pending, "used once the view height is known");
    }

    fn summary(id: i64, word: &str) -> EntrySummary {
        EntrySummary {
            id: EntryId(id),
            lang: Lang::Es,
            word: word.into(),
            pos: "verb".into(),
            etym_no: 0,
            n_senses: 3,
        }
    }

    #[test]
    fn rows_of_forms_fulltext_and_reverse() {
        let res = LookupResult {
            query: "fui".into(),
            direction: Direction::EnEs,
            hits: vec![
                Hit {
                    entry: summary(1, "ir"),
                    tier: Tier::Form,
                    forms: vec![FormMatch {
                        form: "fui".into(),
                        tag_sets: vec![vec![
                            "first-person".into(),
                            "preterite".into(),
                            "singular".into(),
                        ]],
                    }],
                    snippet: None,
                },
                Hit {
                    entry: summary(2, "x"),
                    tier: Tier::FullText,
                    forms: vec![],
                    snippet: Some("a gloss".into()),
                },
                Hit {
                    entry: summary(3, "y"),
                    tier: Tier::Prefix,
                    forms: vec![],
                    snippet: None,
                },
            ],
            reverse: vec![ReverseHit {
                entry: summary(4, "perro"),
                senses: vec![2, 3],
            }],
        };
        let rows = rows_of(&res);
        assert_eq!(rows.len(), 5);

        // ↑/↓ skip the reverse-hits caption and stop at the ends.
        let mut s = Search::new(Direction::EnEs);
        s.rows = rows.clone();
        s.select_first();
        assert!(!s.move_selection(-1));
        assert_eq!(s.selected, Some(0));
        assert!(s.move_selection(2));
        assert_eq!(s.selected, Some(2));
        assert!(s.move_selection(1));
        assert_eq!(s.selected, Some(4), "the caption (row 3) is skipped");
        assert!(!s.move_selection(1));
        assert!(s.move_selection(-1));
        assert_eq!(s.selected, Some(2));
        s.rows.clear();
        s.selected = None;
        assert!(!s.move_selection(1));
        let Row::Entry(r) = &rows[0] else { panic!() };
        assert_eq!(r.heading, "ir (verb)");
        assert_eq!(
            r.snippet.as_deref(),
            Some("fui: 1st pers. sing. preterite of ir")
        );
        let Row::Entry(r) = &rows[1] else { panic!() };
        assert_eq!(r.snippet.as_deref(), Some("a gloss"));
        let Row::Entry(r) = &rows[2] else { panic!() };
        assert_eq!((r.snippet.as_deref(), r.snippet_sense), (None, 1));
        assert_eq!(rows[3], Row::ReverseHeader);
        let Row::Entry(r) = &rows[4] else { panic!() };
        assert!(r.reverse);
        assert_eq!(r.snippet_sense, 2);
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Entry(_))).count(),
            4
        );
    }
}

/// The search state and the entry model against a small DB imported from the generated
/// fixtures (as in dict-cli's golden tests).
#[cfg(test)]
mod fixture_db {
    use dict_core::{Direction, EntryId};

    use super::{Refresh, Row, Search};
    use crate::entry_view::EntryModel;

    fn fixture_dict() -> (crate::test_db::TempDir, dict_core::Dict) {
        crate::test_db::fixture_dict("search-test")
    }

    /// A click on a row's text (the second row's heading) selects it: the row text must not
    /// be a selectable label, which would take the click.
    #[test]
    fn a_click_on_the_row_text_selects_it() {
        let (_d, d) = crate::test_db::fixture_dict("search-click");
        let mut s = Search::new(Direction::EsEn);
        s.query = "fui".into();
        s.refresh(&d);
        assert!(s.rows.len() >= 2, "{:?}", headings(&s));
        let row_h = {
            let ctx = eframe::egui::Context::default();
            let mut h = 0.0;
            ctx.run_ui(Default::default(), |ui| {
                h = 2.0 * ui.text_style_height(&eframe::egui::TextStyle::Body) + 6.0;
            })
            .drop_without_applying_deltas();
            h
        };
        let changed = crate::test_db::click_at(eframe::egui::vec2(10.0, row_h * 1.5), |ui| {
            s.show_list(ui, &d)
        });
        assert!(changed);
        assert_eq!(s.selected, Some(1));
    }

    fn headings(s: &Search) -> Vec<String> {
        s.rows
            .iter()
            .map(|r| match r {
                Row::Entry(r) => format!("{}{}", if r.reverse { "~" } else { "" }, r.heading),
                Row::ReverseHeader => "--".into(),
            })
            .collect()
    }

    #[test]
    fn search_and_entry_against_fixture_db() {
        let (_dir, d) = fixture_dict();
        let mut s = Search::new(Direction::EsEn);
        assert_eq!(s.refresh(&d), Refresh::Changed);
        assert!(s.rows.is_empty() && s.selected.is_none());
        assert_eq!(s.refresh(&d), Refresh::Unchanged);

        // fui → ir and ser, labelled with the form; the first is selected.
        s.query = "fui".into();
        assert_eq!(s.refresh(&d), Refresh::Changed);
        let h = headings(&s);
        assert!(h.iter().any(|x| x.starts_with("ir (")), "{h:?}");
        assert!(h.iter().any(|x| x.starts_with("ser (")), "{h:?}");
        let row = s.selected_row().unwrap();
        assert!(
            row.snippet.as_deref().unwrap().starts_with("fui: "),
            "{row:?}"
        );
        let e = d.entry(row.id).unwrap();
        let m = EntryModel::build(&e, &row.forms, s.direction);
        assert!(m.blocks[1].label == "Inflected form");

        // Same query, other direction: recomputed. EN→ES dog: primary hits, then the
        // Spanish reverse hit perro, after the caption.
        s.query = "dog".into();
        s.direction = Direction::EnEs;
        assert_eq!(s.refresh(&d), Refresh::Changed);
        let h = headings(&s);
        assert_eq!(
            h[..2],
            ["dog (noun, etym. 1)", "dog (verb, etym. 1)"],
            "{h:?}"
        );
        assert_eq!(h[2..], ["--", "~perro (noun)"], "{h:?}");
        // Snippets of plain hits are loaded lazily from the DB.
        s.load_snippets(&d, 0..s.rows.len());
        let Row::Entry(r) = &s.rows[3] else { panic!() };
        assert!(r.snippet.as_deref().unwrap().starts_with("1. "), "{r:?}");
        let Row::Entry(r) = &s.rows[0] else { panic!() };
        assert!(!r.snippet.as_deref().unwrap().is_empty());

        // Back/forward reselects a row by entry id.
        let Row::Entry(verb) = &s.rows[1] else {
            panic!()
        };
        let verb = verb.id;
        assert!(s.select_id(verb));
        assert_eq!(
            (s.selected, s.selected_row().map(|r| r.id)),
            (Some(1), Some(verb))
        );
        assert!(!s.select_id(EntryId(-1)));
        assert!(s.selected.is_none());
        // A clicked word visits the first hit even when the query did not change.
        s.select_first();
        assert_eq!(s.selected, Some(0));

        // No hits: nothing selected.
        s.query = "xyzzy".into();
        s.refresh(&d);
        assert!(s.rows.is_empty() && s.selected_row().is_none());
    }
}
