//! The entry view: a view model built once per shown entry ([`EntryModel::build`]), drawn
//! with only the visible blocks laid out ([`EntryView::show`]).
//!
//! The model is a list of [`Block`]s (header, a sense, one translation group, one inflection
//! row, ...). Each block is a list of [`Line`]s; a line is laid out with
//! `ui.horizontal_wrapped`, one widget per [`Seg`]. Words of glosses and examples are one seg
//! each, and so are terms (translations, synonyms, forms): those segs carry a [`Link`] (the
//! lookup a click starts, with the word's language from context: a gloss is English, an
//! example is in the entry's language and its translation in the other one).
//!
//! Virtualization: block heights are estimated from their text length until a block has been
//! laid out once; only the blocks that intersect the viewport are laid out each frame.

use dict_core::{Direction, Entry, FormMatch, Lang, Relation, RelationSource, Translation};
use eframe::egui::{
    self, Color32, CursorIcon, Label, Margin, Rect, RichText, Sense, TextStyle, TextWrapMode, Ui,
    UiBuilder, accesskit, vec2,
};

/// A lookup a click on a word starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub target: String,
    pub lang: Lang,
}

/// How a seg is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegStyle {
    /// The headword (heading size).
    Headword,
    /// Accent color: sense numbers, section titles, lemmas.
    Accent,
    /// Normal text.
    Normal,
    /// Secondary text: tags, labels, examples.
    Weak,
}

/// One widget in a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    pub style: SegStyle,
    pub link: Option<Link>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// Indent level (0 or 1).
    pub indent: u8,
    pub segs: Vec<Seg>,
}

impl Line {
    fn new(indent: u8) -> Self {
        Self {
            indent,
            segs: Vec::new(),
        }
    }

    fn plain(mut self, text: impl Into<String>, style: SegStyle) -> Self {
        let text = text.into();
        if !text.is_empty() {
            self.segs.push(Seg {
                text,
                style,
                link: None,
            });
        }
        self
    }

    /// Each whitespace-separated word of `text` as its own seg, linked to a lookup of the
    /// word without its surrounding punctuation.
    fn words(mut self, text: &str, style: SegStyle, lang: Lang) -> Self {
        for w in text.split_whitespace() {
            self.segs.push(Seg {
                text: w.to_owned(),
                style,
                link: link_target(w).map(|target| Link { target, lang }),
            });
        }
        self
    }

    /// `term (tags), term, ...`: each term one linked seg (multi-word terms stay whole).
    fn terms<'a>(mut self, items: impl IntoIterator<Item = (&'a str, String)>, lang: Lang) -> Self {
        let mut any = false;
        for (term, tags) in items {
            if any {
                self.push_comma();
            }
            any = true;
            self.segs.push(Seg {
                text: term.to_owned(),
                style: SegStyle::Normal,
                link: Some(Link {
                    target: term.to_owned(),
                    lang,
                }),
            });
            if !tags.is_empty() {
                self.segs.push(Seg {
                    text: format!("({tags})"),
                    style: SegStyle::Weak,
                    link: None,
                });
            }
        }
        self
    }

    fn push_comma(&mut self) {
        if let Some(last) = self.segs.last_mut() {
            last.text.push(',');
        }
    }

    /// Characters including one space per seg: for the height estimate.
    fn chars(&self) -> usize {
        self.segs.iter().map(|s| s.text.chars().count() + 1).sum()
    }
}

/// A unit of layout (and of virtualization).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The block's name in the accessibility tree.
    pub label: String,
    pub lines: Vec<Line>,
    /// Extra space above the block, in body rows (section breaks).
    pub gap: Gap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    None,
    /// Half a row (between senses).
    Small,
    /// A row and a separator line (before a section title).
    Section,
}

/// The view model of one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryModel {
    /// `word (pos)`, for the accessibility label of the whole view.
    pub title: String,
    pub blocks: Vec<Block>,
}

fn other(lang: Lang) -> Lang {
    match lang {
        Lang::Es => Lang::En,
        Lang::En => Lang::Es,
    }
}

/// The lookup target of a word: without leading/trailing punctuation. `None` if nothing is
/// left (`—`, `·`, `(1)` keeps `1`).
pub fn link_target(word: &str) -> Option<String> {
    let t = word.trim_matches(|c: char| !c.is_alphanumeric());
    (!t.is_empty()).then(|| t.to_owned())
}

fn tags_label(tags: &[String]) -> String {
    dict_core::describe_tags(tags)
}

fn translation_items(ts: &[Translation]) -> impl Iterator<Item = (&str, String)> {
    ts.iter().map(|t| (t.term.as_str(), tags_label(&t.tags)))
}

fn relation_lines(lines: &mut Vec<Line>, kind: &str, rels: &[Relation], lang: Lang, indent: u8) {
    for source in [RelationSource::Wiktionary, RelationSource::Oewn] {
        let terms: Vec<(&str, String)> = rels
            .iter()
            .filter(|r| r.source == source)
            .map(|r| (r.term.as_str(), String::new()))
            .collect();
        if !terms.is_empty() {
            lines.push(
                Line::new(indent)
                    .plain(format!("{kind} ({}):", source.label()), SegStyle::Weak)
                    .terms(terms, lang),
            );
        }
    }
}

impl EntryModel {
    /// Builds the view of `e`. `forms`: the inflected forms that led to it (the selected
    /// hit's [`FormMatch`]es), shown as "fui: 1st pers. sing. preterite of ir". In the
    /// Synonyms direction the synonym groups come right after the header.
    pub fn build(e: &Entry, forms: &[FormMatch], dir: Direction) -> Self {
        let s = &e.summary;
        let lang = s.lang;
        let mut blocks = Vec::new();

        // Header: headword, part of speech, IPA.
        let mut pos = s.pos.clone();
        if s.etym_no != 0 {
            pos.push_str(&format!(", etym. {}", s.etym_no));
        }
        let mut lines = vec![
            Line::new(0)
                .plain(&s.word, SegStyle::Headword)
                .plain(format!("({pos})"), SegStyle::Weak),
        ];
        if let Some(ipa) = e.ipa.as_deref().filter(|i| !i.is_empty()) {
            lines.push(Line::new(0).plain(ipa, SegStyle::Normal));
        }
        blocks.push(Block {
            label: format!("{} ({pos})", s.word),
            lines,
            gap: Gap::None,
        });

        // How the query reached this lemma.
        if !forms.is_empty() {
            let lines = forms
                .iter()
                .map(|f| {
                    Line::new(0)
                        .plain(format!("{}:", f.form), SegStyle::Normal)
                        .plain(f.label(), SegStyle::Weak)
                        .plain(&s.word, SegStyle::Accent)
                })
                .collect();
            blocks.push(Block {
                label: "Inflected form".into(),
                lines,
                gap: Gap::Small,
            });
        }

        let relations = relation_blocks(e, lang);
        if dir == Direction::Synonyms {
            blocks.extend(relations.iter().cloned());
            if !relations.is_empty() {
                blocks.push(section("Senses"));
            }
        }

        for sense in &e.senses {
            let mut first = Line::new(0).plain(format!("{}.", sense.number), SegStyle::Accent);
            if !sense.tags.is_empty() {
                first = first.plain(format!("({})", tags_label(&sense.tags)), SegStyle::Weak);
            }
            // Glosses are English in both languages' entries.
            let mut lines = vec![first.words(&sense.gloss, SegStyle::Normal, Lang::En)];
            for ex in &sense.examples {
                let mut l =
                    Line::new(1)
                        .plain("·", SegStyle::Weak)
                        .words(&ex.text, SegStyle::Weak, lang);
                if let Some(t) = &ex.translation {
                    l = l
                        .plain("—", SegStyle::Weak)
                        .words(t, SegStyle::Weak, other(lang));
                }
                lines.push(l);
            }
            if !sense.translations.is_empty() {
                let tl = sense.translations[0].lang;
                lines.push(
                    Line::new(1)
                        .plain(format!("{tl}:"), SegStyle::Weak)
                        .terms(translation_items(&sense.translations), tl),
                );
            }
            relation_lines(&mut lines, "syn", &sense.synonyms, lang, 1);
            relation_lines(&mut lines, "ant", &sense.antonyms, lang, 1);
            blocks.push(Block {
                label: format!("Sense {}: {}", sense.number, sense.gloss),
                lines,
                gap: Gap::Small,
            });
        }

        if !e.unmatched_translations.is_empty() {
            blocks.push(section("Translations"));
            for g in &e.unmatched_translations {
                let tl = g.translations.first().map_or(other(lang), |t| t.lang);
                let mut l = Line::new(0);
                if let Some(label) = &g.label {
                    l = l.plain(format!("{label}:"), SegStyle::Weak);
                }
                blocks.push(Block {
                    label: g.label.clone().unwrap_or_else(|| "Translations".into()),
                    lines: vec![l.terms(translation_items(&g.translations), tl)],
                    gap: Gap::None,
                });
            }
        }

        if dir != Direction::Synonyms {
            blocks.extend(relations);
        }

        if !e.inflections.is_empty() {
            blocks.push(section("Forms"));
            for i in &e.inflections {
                blocks.push(Block {
                    label: i.label.clone(),
                    lines: vec![
                        Line::new(0)
                            .plain(format!("{}:", i.label), SegStyle::Weak)
                            .terms(i.forms.iter().map(|f| (f.as_str(), String::new())), lang),
                    ],
                    gap: Gap::None,
                });
            }
        }

        EntryModel {
            title: s.heading(),
            blocks,
        }
    }
}

fn section(title: &str) -> Block {
    Block {
        label: title.to_owned(),
        lines: vec![Line::new(0).plain(title, SegStyle::Accent)],
        gap: Gap::Section,
    }
}

/// The section title plus one block per synonym/antonym group not attached to a sense.
fn relation_blocks(e: &Entry, lang: Lang) -> Vec<Block> {
    if e.relation_groups.is_empty() {
        return Vec::new();
    }
    let mut out = vec![section("Synonyms and antonyms")];
    for g in &e.relation_groups {
        let mut head = Line::new(0).plain(format!("[{}]", g.source.label()), SegStyle::Weak);
        if let Some(l) = &g.label {
            // Wiktionary sense labels and OEWN definitions are English.
            head = head.words(l, SegStyle::Normal, Lang::En);
        }
        let mut lines = vec![head];
        for (kind, terms) in [("syn:", &g.synonyms), ("ant:", &g.antonyms)] {
            if !terms.is_empty() {
                lines.push(
                    Line::new(1)
                        .plain(kind, SegStyle::Weak)
                        .terms(terms.iter().map(|t| (t.as_str(), String::new())), lang),
                );
            }
        }
        out.push(Block {
            label: format!(
                "{} {}",
                g.source.label(),
                g.label.as_deref().unwrap_or("synonyms")
            ),
            lines,
            gap: Gap::Small,
        });
    }
    out
}

/// An [`EntryModel`] plus its layout state.
pub struct EntryView {
    pub model: EntryModel,
    /// Measured block heights (incl. the gap); `None` until the block was laid out at the
    /// current width and font metrics.
    heights: Vec<Option<f32>>,
    /// The content width the heights were measured at.
    width: f32,
    /// The font metrics (row height, char width) the heights were measured with: a font or
    /// text-size switch invalidates them like a width change.
    metrics_key: (f32, f32),
    /// Scroll back to the top on the next frame (a new entry).
    reset_scroll: bool,
}

impl EntryView {
    pub fn new(model: EntryModel) -> Self {
        let n = model.blocks.len();
        Self {
            model,
            heights: vec![None; n],
            width: 0.0,
            metrics_key: (0.0, 0.0),
            reset_scroll: true,
        }
    }

    /// Draws the entry; returns the link the user clicked, if any.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Link> {
        let mut clicked = None;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("entry")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        let label = format!("Entry: {}", self.model.title);
        ui.scope_builder(
            UiBuilder::new()
                .accessibility_label(label)
                .accessibility_role(accesskit::Role::Article),
            |ui| {
                scroll.show_viewport(ui, |ui, viewport| {
                    clicked = self.show_blocks(ui, viewport);
                });
            },
        );
        clicked
    }

    fn show_blocks(&mut self, ui: &mut Ui, viewport: Rect) -> Option<Link> {
        let width = ui.available_width();
        let m = Metrics::of(ui);
        let key = (m.row, m.char_w);
        if (width - self.width).abs() > 0.5 || key != self.metrics_key {
            self.width = width;
            self.metrics_key = key;
            self.heights.iter_mut().for_each(|h| *h = None);
        }
        let est: Vec<f32> = self
            .model
            .blocks
            .iter()
            .zip(&self.heights)
            .map(|(b, h)| h.unwrap_or_else(|| m.estimate(b, width)))
            .collect();
        ui.set_height(est.iter().sum::<f32>());
        let origin = ui.max_rect().min;
        let mut y = 0.0;
        let mut clicked = None;
        let mut remeasured = false;
        for (i, block) in self.model.blocks.iter().enumerate() {
            let h = est[i];
            if y + h >= viewport.min.y && y <= viewport.max.y {
                let rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(width, h.max(1.0)));
                let r = ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(rect)
                        .id_salt(("block", i))
                        .accessibility_label(block.label.clone()),
                    |ui| block_ui(ui, block, &m),
                );
                let real = r.response.rect.height();
                if self.heights[i].is_none_or(|old| (old - real).abs() > 0.5) {
                    remeasured |= (real - h).abs() > 0.5;
                    self.heights[i] = Some(real);
                }
                if let Some(l) = r.inner {
                    clicked = Some(l);
                }
            }
            y += h;
        }
        if remeasured {
            // Positions below a re-measured block moved: lay out again with the real heights.
            ui.ctx().request_repaint();
        }
        clicked
    }
}

/// Font metrics for layout and the height estimate.
struct Metrics {
    row: f32,
    heading_row: f32,
    char_w: f32,
    indent: f32,
    small_gap: f32,
}

impl Metrics {
    fn of(ui: &Ui) -> Self {
        let body = TextStyle::Body.resolve(ui.style());
        let row = ui
            .spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&TextStyle::Body));
        let char_w = ui.fonts_mut(|f| f.glyph_width(&body, 'M')).max(1.0);
        Self {
            row,
            heading_row: ui.text_style_height(&TextStyle::Heading),
            char_w,
            indent: 3.0 * char_w,
            small_gap: (row / 2.0).round(),
        }
    }

    fn gap(&self, g: Gap) -> f32 {
        match g {
            Gap::None => 0.0,
            Gap::Small => self.small_gap,
            Gap::Section => self.row,
        }
    }

    /// Rows needed by each line at `width`, from its length (monospace fonts make this
    /// close; the real height replaces it once the block was laid out).
    fn estimate(&self, b: &Block, width: f32) -> f32 {
        let mut h = self.gap(b.gap);
        for l in &b.lines {
            let avail = (width - f32::from(l.indent) * self.indent).max(self.char_w);
            let per_row = (avail / self.char_w).floor().max(1.0);
            let rows = (l.chars() as f32 / per_row).ceil().max(1.0);
            let first = if l.segs.iter().any(|s| s.style == SegStyle::Headword) {
                self.heading_row
            } else {
                self.row
            };
            h += first + (rows - 1.0) * self.row;
        }
        h
    }
}

fn color_of(ui: &Ui, style: SegStyle) -> Color32 {
    let v = ui.visuals();
    match style {
        SegStyle::Headword | SegStyle::Accent => v.hyperlink_color,
        SegStyle::Normal => v.text_color(),
        SegStyle::Weak => v.weak_text_color(),
    }
}

fn block_ui(ui: &mut Ui, block: &Block, m: &Metrics) -> Option<Link> {
    ui.spacing_mut().item_spacing.y = 0.0;
    match block.gap {
        Gap::None => {}
        Gap::Small => ui.add_space(m.small_gap),
        Gap::Section => {
            let half = m.row / 2.0;
            ui.add_space(half);
            let y = ui.cursor().top();
            let x = ui.max_rect().x_range();
            let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
            ui.painter().hline(x, y.round() + 0.5, stroke);
            ui.add_space(m.row - half);
        }
    }
    let mut clicked = None;
    for line in &block.lines {
        let indent = f32::from(line.indent) * m.indent;
        egui::Frame::NONE
            .inner_margin(Margin {
                left: indent as i8,
                ..Margin::ZERO
            })
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(m.char_w, 0.0);
                    for seg in &line.segs {
                        if let Some(l) = seg_ui(ui, seg) {
                            clicked = Some(l);
                        }
                    }
                });
            });
    }
    clicked
}

fn seg_ui(ui: &mut Ui, seg: &Seg) -> Option<Link> {
    let color = color_of(ui, seg.style);
    let mut rich = RichText::new(&seg.text).color(color);
    if seg.style == SegStyle::Headword {
        rich = rich.text_style(TextStyle::Heading);
    }
    // Single words never break inside: the wrapping layout moves them to the next row.
    let wrap = if seg.text.contains(char::is_whitespace) {
        TextWrapMode::Wrap
    } else {
        TextWrapMode::Extend
    };
    let mut label = Label::new(rich).selectable(false).wrap_mode(wrap);
    if seg.link.is_some() {
        label = label.sense(Sense::click());
    }
    let resp = ui.add(label);
    let link = seg.link.as_ref()?;
    if resp.hovered() {
        let r = resp.rect;
        ui.painter()
            .hline(r.x_range(), r.bottom() - 1.0, egui::Stroke::new(1.0, color));
        ui.set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked().then(|| link.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dict_core::{
        EntryId, EntrySummary, Example, Inflection, RelationGroup, Sense as DSense,
        TranslationGroup,
    };

    fn text(l: &Line) -> String {
        l.segs
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn links(l: &Line) -> Vec<(String, Lang)> {
        l.segs
            .iter()
            .filter_map(|s| s.link.as_ref().map(|k| (k.target.clone(), k.lang)))
            .collect()
    }

    fn sense(n: u32, gloss: &str) -> DSense {
        DSense {
            number: n,
            gloss: gloss.into(),
            tags: vec![],
            examples: vec![],
            translations: vec![],
            gloss_terms: vec![],
            synonyms: vec![],
            antonyms: vec![],
        }
    }

    fn summary(lang: Lang, word: &str, pos: &str) -> EntrySummary {
        EntrySummary {
            id: EntryId(1),
            lang,
            word: word.into(),
            pos: pos.into(),
            etym_no: 0,
            n_senses: 1,
        }
    }

    fn es_entry() -> Entry {
        let mut s1 = sense(1, "house, home;");
        s1.tags = vec!["masculine".into(), "colloquial".into()];
        s1.examples = vec![Example {
            text: "Mi casa.".into(),
            translation: Some("My house.".into()),
        }];
        s1.synonyms = vec![
            Relation {
                term: "hogar".into(),
                label: None,
                source: RelationSource::Wiktionary,
            },
            Relation {
                term: "domicilio".into(),
                label: None,
                source: RelationSource::Wiktionary,
            },
        ];
        Entry {
            summary: summary(Lang::Es, "casa", "noun"),
            ipa: Some("/ˈkasa/".into()),
            senses: vec![s1, sense(2, "company")],
            unmatched_translations: vec![],
            relation_groups: vec![],
            inflections: vec![Inflection {
                tags: vec!["plural".into()],
                label: "pl.".into(),
                forms: vec!["casas".into()],
            }],
        }
    }

    #[test]
    fn es_entry_blocks() {
        let m = EntryModel::build(&es_entry(), &[], Direction::EsEn);
        assert_eq!(m.title, "casa (noun)");
        let texts: Vec<Vec<String>> = m
            .blocks
            .iter()
            .map(|b| b.lines.iter().map(text).collect())
            .collect();
        assert_eq!(
            texts,
            [
                vec!["casa (noun)", "/ˈkasa/"],
                vec![
                    "1. (masc. colloquial) house, home;",
                    "· Mi casa. — My house.",
                    "syn (Wiktionary): hogar, domicilio",
                ],
                vec!["2. company"],
                vec!["Forms"],
                vec!["pl.: casas"],
            ]
        );
        // The headword is not a link; gloss words are English, example words Spanish then
        // English, synonyms and forms Spanish. Punctuation is not part of the target.
        assert!(links(&m.blocks[0].lines[0]).is_empty());
        let s = &m.blocks[1];
        assert_eq!(
            links(&s.lines[0]),
            [("house".into(), Lang::En), ("home".into(), Lang::En)]
        );
        assert_eq!(
            links(&s.lines[1]),
            [
                ("Mi".into(), Lang::Es),
                ("casa".into(), Lang::Es),
                ("My".into(), Lang::En),
                ("house".into(), Lang::En),
            ]
        );
        assert_eq!(
            links(&s.lines[2]),
            [("hogar".into(), Lang::Es), ("domicilio".into(), Lang::Es)]
        );
        assert_eq!(links(&m.blocks[4].lines[0]), [("casas".into(), Lang::Es)]);
        assert_eq!(m.blocks[3].gap, Gap::Section);
        assert_eq!(m.blocks[1].label, "Sense 1: house, home;");
    }

    #[test]
    fn form_of_line() {
        let f = FormMatch {
            form: "fui".into(),
            tag_sets: vec![vec![
                "first-person".into(),
                "indicative".into(),
                "preterite".into(),
                "singular".into(),
            ]],
        };
        let mut e = es_entry();
        e.summary.word = "ir".into();
        e.summary.pos = "verb".into();
        let m = EntryModel::build(&e, &[f], Direction::EsEn);
        assert_eq!(
            text(&m.blocks[1].lines[0]),
            "fui: 1st pers. sing. preterite indicative of ir"
        );
    }

    fn en_entry() -> Entry {
        let mut s1 = sense(1, "A mammal.");
        s1.translations = vec![
            Translation {
                term: "perro".into(),
                lang: Lang::Es,
                tags: vec!["masculine".into()],
                label: Some("animal".into()),
            },
            Translation {
                term: "can".into(),
                lang: Lang::Es,
                tags: vec![],
                label: Some("animal".into()),
            },
        ];
        s1.antonyms = vec![Relation {
            term: "cat".into(),
            label: None,
            source: RelationSource::Oewn,
        }];
        Entry {
            summary: EntrySummary {
                etym_no: 2,
                ..summary(Lang::En, "dog", "noun")
            },
            ipa: None,
            senses: vec![s1],
            unmatched_translations: vec![TranslationGroup {
                label: Some("male canine".into()),
                translations: vec![Translation {
                    term: "perro macho".into(),
                    lang: Lang::Es,
                    tags: vec![],
                    label: Some("male canine".into()),
                }],
            }],
            relation_groups: vec![RelationGroup {
                source: RelationSource::Oewn,
                label: Some("a domesticated canid".into()),
                synonyms: vec!["domestic dog".into(), "Canis familiaris".into()],
                antonyms: vec![],
            }],
            inflections: vec![],
        }
    }

    #[test]
    fn en_entry_blocks_and_synonyms_order() {
        let m = EntryModel::build(&en_entry(), &[], Direction::EnEs);
        let first_lines: Vec<String> = m.blocks.iter().map(|b| text(&b.lines[0])).collect();
        assert_eq!(
            first_lines,
            [
                "dog (noun, etym. 2)",
                "1. A mammal.",
                "Translations",
                "male canine: perro macho",
                "Synonyms and antonyms",
                "[WordNet] a domesticated canid",
            ]
        );
        let s = &m.blocks[1];
        assert_eq!(text(&s.lines[1]), "es: perro (masc.), can");
        assert_eq!(
            links(&s.lines[1]),
            [("perro".into(), Lang::Es), ("can".into(), Lang::Es)]
        );
        assert_eq!(text(&s.lines[2]), "ant (WordNet): cat");
        // Multi-word terms are one link.
        assert_eq!(
            links(&m.blocks[3].lines[0]),
            [("perro macho".into(), Lang::Es)]
        );
        assert_eq!(
            text(&m.blocks[5].lines[1]),
            "syn: domestic dog, Canis familiaris"
        );

        // Synonyms direction: the groups move up, right after the header.
        let m = EntryModel::build(&en_entry(), &[], Direction::Synonyms);
        let first_lines: Vec<String> = m.blocks.iter().map(|b| text(&b.lines[0])).collect();
        assert_eq!(
            first_lines,
            [
                "dog (noun, etym. 2)",
                "Synonyms and antonyms",
                "[WordNet] a domesticated canid",
                "Senses",
                "1. A mammal.",
                "Translations",
                "male canine: perro macho",
            ]
        );
    }

    /// A huge entry: 400 senses of 1–4 rows each.
    fn huge_view() -> EntryView {
        let mut e = es_entry();
        e.senses = (1..=400)
            .map(|n| sense(n, &"word ".repeat(10 + (n as usize % 4) * 30)))
            .collect();
        EntryView::new(EntryModel::build(&e, &[], Direction::EsEn))
    }

    /// Runs one headless egui pass with an 800×400 screen.
    fn pass(ctx: &egui::Context, f: impl FnMut(&mut Ui)) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 400.0))),
            ..Default::default()
        };
        ctx.run_ui(input, f).drop_without_applying_deltas();
    }

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let f = &crate::fonts::FONTS[0];
        crate::fonts::install(&ctx, f, f.sizes(crate::fonts::DEFAULT_TEXT_SIZE, 1.0));
        ctx
    }

    #[test]
    fn only_visible_blocks_are_laid_out() {
        let ctx = test_ctx();
        let mut view = huge_view();
        let n = view.model.blocks.len();
        for _ in 0..3 {
            pass(&ctx, |ui| {
                view.show(ui);
            });
        }
        let measured: Vec<usize> = (0..n).filter(|&i| view.heights[i].is_some()).collect();
        assert!(!measured.is_empty());
        assert_eq!(measured[0], 0, "the header is on screen");
        assert!(
            measured.len() < 30,
            "{} of {n} blocks laid out",
            measured.len()
        );

        // A viewport far down lays out blocks there, not the ones above.
        let mut view = huge_view();
        let mut est_top = 0.0;
        pass(&ctx, |ui| {
            let viewport = Rect::from_min_size(egui::pos2(0.0, 20_000.0), vec2(800.0, 400.0));
            view.show_blocks(ui, viewport);
            let m = Metrics::of(ui);
            est_top = m.estimate(&view.model.blocks[0], view.width);
        });
        let measured: Vec<usize> = (0..n).filter(|&i| view.heights[i].is_some()).collect();
        assert!(!measured.is_empty() && measured[0] > 50, "{measured:?}");
        assert!(measured.len() < 30, "{measured:?}");
        assert!(est_top > 0.0);
    }

    #[test]
    fn a_font_switch_remeasures() {
        let ctx = test_ctx();
        let mut view = huge_view();
        // Measure every block.
        pass(&ctx, |ui| {
            let viewport = Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 100_000.0));
            view.show_blocks(ui, viewport);
        });
        assert!(view.heights.iter().all(Option::is_some));
        let before = view.heights[1].unwrap();
        // A pixel font at its grid size: another row height and char width.
        let f = crate::fonts::by_key("cozette");
        crate::fonts::install(&ctx, f, f.sizes(crate::fonts::DEFAULT_TEXT_SIZE, 1.0));
        for _ in 0..2 {
            pass(&ctx, |ui| {
                view.show(ui);
            });
        }
        assert_ne!(view.heights[1].unwrap(), before);
        // Blocks off screen were dropped, not kept at the old font's heights.
        let n = view.heights.len();
        assert!(view.heights[n - 1].is_none());
    }

    #[test]
    fn estimates_are_close_to_real_heights() {
        let ctx = test_ctx();
        let mut view = huge_view();
        let mut ests = Vec::new();
        pass(&ctx, |ui| {
            let viewport = Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 100_000.0));
            view.show_blocks(ui, viewport);
            let m = Metrics::of(ui);
            ests = view
                .model
                .blocks
                .iter()
                .map(|b| m.estimate(b, view.width))
                .collect();
        });
        for (i, est) in ests.iter().enumerate() {
            let real = view.heights[i].unwrap();
            assert!(
                (real - est).abs() <= real * 0.5 + 1.0,
                "block {i}: estimate {est} vs real {real}"
            );
        }
    }

    #[test]
    fn link_targets_drop_punctuation() {
        assert_eq!(link_target("dog;").as_deref(), Some("dog"));
        assert_eq!(link_target("¿Qué?").as_deref(), Some("Qué"));
        assert_eq!(link_target("(of"), Some("of".into()));
        assert_eq!(link_target("well-known,").as_deref(), Some("well-known"));
        assert_eq!(link_target("—"), None);
        assert_eq!(link_target("·"), None);
    }
}
