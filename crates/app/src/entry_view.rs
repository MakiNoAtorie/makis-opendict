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
//!
//! Relations: the ES→EN and EN→ES directions show [`RelationView::Basic`] (synonyms and
//! antonyms, per sense and per group, as "syn:"/"ant:" lines). The Synonyms direction shows
//! [`RelationView::Full`] first: per meaning group a heading block, then one block per tier
//! ("Synonyms", "More specific", ...). A tier block shows its first [`TIER_PREVIEW`] terms and
//! a "+N more" seg; clicking it swaps in the block's full lines ([`Block::more`]), so a
//! collapsed tier lays out only those few links. A Same kind tier with no Synonyms and no More
//! specific tier next to it starts folded: only its heading and "+N more". Offensive terms
//! carry an unlinked "(offensive)" seg.

use dict_core::{
    Direction, Entry, FormMatch, GroupAnchor, Lang, OFFENSIVE_TAG, RelatedTerm, RelationGroup,
    RelationKind, RelationSource, RelationTier, RelationView, Translation,
};
use eframe::egui::{
    self, Color32, CursorIcon, Label, Margin, Rect, RichText, Sense, TextStyle, TextWrapMode, Ui,
    UiBuilder, WidgetInfo, accesskit, vec2,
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

/// How many terms a collapsed tier shows before its "+N more" seg.
pub const TIER_PREVIEW: usize = 15;

/// One widget in a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    pub style: SegStyle,
    pub link: Option<Link>,
    /// The "+N more" seg of a collapsed tier: a click expands its block. Holds its accessible
    /// name ("Show N more Synonyms terms").
    pub expand: Option<String>,
}

/// What a click in the entry view asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Clicked {
    /// Look up a word (handed to the app).
    Link(Link),
    /// Expand the tier block that was clicked (handled by the view).
    Expand,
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
                expand: None,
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
                expand: None,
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
                expand: None,
            });
            if !tags.is_empty() {
                self.segs.push(Seg {
                    text: format!("({tags})"),
                    style: SegStyle::Weak,
                    link: None,
                    expand: None,
                });
            }
        }
        self
    }

    /// The "+N more" seg that expands the collapsed tier `heading`.
    fn more(mut self, n: usize, heading: &str) -> Self {
        self.segs.push(Seg {
            text: format!("+{n} more"),
            style: SegStyle::Accent,
            link: None,
            expand: Some(format!("Show {n} more {heading} terms")),
        });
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
    /// A collapsed tier: the full lines, swapped in for `lines` when "+N more" is clicked.
    pub more: Option<Vec<Line>>,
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

/// The Basic view's lines of a group: `syn (Wiktionary): …`, `syn (WordNet): …`, then the
/// same for `ant` (`with_source`), or plain `syn: …` / `ant: …`.
fn basic_relation_lines(
    lines: &mut Vec<Line>,
    g: &RelationGroup,
    lang: Lang,
    indent: u8,
    with_source: bool,
) {
    for (kind, name) in [
        (RelationKind::Synonym, "syn"),
        (RelationKind::Antonym, "ant"),
    ] {
        let Some(tier) = g.tier(kind) else { continue };
        let term_items = |src: Option<RelationSource>| -> Vec<(&str, String)> {
            tier.terms
                .iter()
                .filter(|r| src.is_none_or(|s| r.source == s))
                .map(term_item)
                .collect()
        };
        if with_source {
            for source in [RelationSource::Wiktionary, RelationSource::Oewn] {
                let terms = term_items(Some(source));
                if !terms.is_empty() {
                    lines.push(
                        Line::new(indent)
                            .plain(format!("{name} ({}):", source.label()), SegStyle::Weak)
                            .terms(terms, lang),
                    );
                }
            }
        } else {
            lines.push(
                Line::new(indent)
                    .plain(format!("{name}:"), SegStyle::Weak)
                    .terms(term_items(None), lang),
            );
        }
    }
}

/// A term and its tag text: "offensive" for an offensive term.
fn term_item(r: &RelatedTerm) -> (&str, String) {
    let tag = if r.offensive { OFFENSIVE_TAG } else { "" };
    (r.term.as_str(), tag.to_owned())
}

/// The line of a tier with at most `limit` terms (all if `None`), then "+N more" for the
/// rest.
fn tier_line(heading: &str, tier: &RelationTier, lang: Lang, limit: Option<usize>) -> Line {
    let n = tier.terms.len();
    let shown = limit.map_or(n, |l| l.min(n));
    let line = Line::new(1)
        .plain(format!("{heading}:"), SegStyle::Weak)
        .terms(tier.terms[..shown].iter().map(term_item), lang);
    if shown < n {
        line.more(n - shown, heading)
    } else {
        line
    }
}

/// Whether the Same kind tier `tier` of `g` starts folded (SPEC "Display"): the group has no
/// Synonyms or Close in meaning tier and no More specific tier, so it is only a side note.
fn starts_folded(g: &RelationGroup, tier: &RelationTier) -> bool {
    tier.kind == RelationKind::Sibling
        && g.tier(RelationKind::Synonym).is_none()
        && g.tier(RelationKind::Narrower).is_none()
}

/// A tier's block: collapsed to [`TIER_PREVIEW`] terms if it has more (a folded tier: to no
/// terms), with the full line kept in [`Block::more`].
fn tier_block(g: &RelationGroup, tier: &RelationTier, title: &str, lang: Lang) -> Block {
    let heading = g.tier_heading(tier);
    let preview = if starts_folded(g, tier) {
        0
    } else {
        TIER_PREVIEW
    };
    Block {
        label: format!("{heading}: {title}"),
        lines: vec![tier_line(heading, tier, lang, Some(preview))],
        gap: Gap::None,
        more: (tier.terms.len() > preview).then(|| vec![tier_line(heading, tier, lang, None)]),
    }
}

/// A group's heading line: `1. gloss`, `[Wiktionary] label`, `[WordNet] definition`, or the
/// Moby title. Labels and glosses are English.
fn group_heading(g: &RelationGroup) -> Line {
    let label = g.label.as_deref().unwrap_or_default();
    match g.anchor {
        GroupAnchor::Sense(n) => Line::new(0).plain(format!("{n}."), SegStyle::Accent).words(
            label,
            SegStyle::Normal,
            Lang::En,
        ),
        GroupAnchor::MobyUnattached => Line::new(0).plain(g.title(), SegStyle::Normal),
        GroupAnchor::Wiktionary | GroupAnchor::WordNet => {
            let source = if g.anchor == GroupAnchor::Wiktionary {
                RelationSource::Wiktionary
            } else {
                RelationSource::Oewn
            };
            Line::new(0)
                .plain(format!("[{}]", source.label()), SegStyle::Weak)
                .words(label, SegStyle::Normal, Lang::En)
        }
    }
}

/// Synonyms direction: the section title, then per meaning group a heading block and one
/// block per tier.
fn full_relation_blocks(groups: &[RelationGroup], lang: Lang) -> Vec<Block> {
    if groups.is_empty() {
        return Vec::new();
    }
    let mut out = vec![section("Synonyms and related words")];
    for g in groups {
        let title = g.title();
        out.push(Block {
            label: title.clone(),
            lines: vec![group_heading(g)],
            gap: Gap::Small,
            more: None,
        });
        out.extend(g.tiers.iter().map(|t| tier_block(g, t, &title, lang)));
    }
    out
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
            more: None,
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
                more: None,
            });
        }

        // Relations attached to a sense are shown with the sense (Basic) or among the meaning
        // groups at the top (Full); the others in their own section.
        let view = RelationView::of(dir);
        let groups = e.relation_groups_in(view);
        if view == RelationView::Full {
            let full = full_relation_blocks(&groups, lang);
            if !full.is_empty() {
                blocks.extend(full);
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
            if view == RelationView::Basic
                && let Some(g) = groups
                    .iter()
                    .find(|g| g.anchor == GroupAnchor::Sense(sense.number))
            {
                basic_relation_lines(&mut lines, g, lang, 1, true);
            }
            blocks.push(Block {
                label: format!("Sense {}: {}", sense.number, sense.gloss),
                lines,
                gap: Gap::Small,
                more: None,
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
                    more: None,
                });
            }
        }

        if view == RelationView::Basic {
            blocks.extend(basic_relation_blocks(&groups, lang));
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
                    more: None,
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
        more: None,
    }
}

/// ES→EN / EN→ES: the section title plus one block per synonym/antonym group not attached
/// to a sense.
fn basic_relation_blocks(groups: &[RelationGroup], lang: Lang) -> Vec<Block> {
    let mut groups = groups
        .iter()
        .filter(|g| !matches!(g.anchor, GroupAnchor::Sense(_)))
        .peekable();
    if groups.peek().is_none() {
        return Vec::new();
    }
    let mut out = vec![section("Synonyms and antonyms")];
    for g in groups {
        let mut lines = vec![group_heading(g)];
        basic_relation_lines(&mut lines, g, lang, 1, false);
        out.push(Block {
            label: g.title(),
            lines,
            gap: Gap::Small,
            more: None,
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
        let mut expand = None;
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
                match r.inner {
                    Some(Clicked::Link(l)) => clicked = Some(l),
                    Some(Clicked::Expand) => expand = Some(i),
                    None => {}
                }
            }
            y += h;
        }
        if let Some(i) = expand {
            remeasured |= self.expand(i);
        }
        if remeasured {
            // Positions below a re-measured block moved: lay out again with the real heights.
            ui.ctx().request_repaint();
        }
        clicked
    }
}

impl EntryView {
    /// Expands the collapsed tier block `i` (its "+N more" was clicked): its full lines replace
    /// the preview, and its height is measured again. `false` if it was not collapsed.
    fn expand(&mut self, i: usize) -> bool {
        let Some(full) = self.model.blocks.get_mut(i).and_then(|b| b.more.take()) else {
            return false;
        };
        self.model.blocks[i].lines = full;
        self.heights[i] = None;
        true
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

fn block_ui(ui: &mut Ui, block: &Block, m: &Metrics) -> Option<Clicked> {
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

/// How a seg wraps: a single word, or the "+N more" seg, never breaks inside (the wrapping
/// layout moves it to the next row); a multi-word term or gloss may.
fn wrap_mode(seg: &Seg) -> TextWrapMode {
    if seg.expand.is_none() && seg.text.contains(char::is_whitespace) {
        TextWrapMode::Wrap
    } else {
        TextWrapMode::Extend
    }
}

fn seg_ui(ui: &mut Ui, seg: &Seg) -> Option<Clicked> {
    let color = color_of(ui, seg.style);
    let mut rich = RichText::new(&seg.text).color(color);
    if seg.style == SegStyle::Headword {
        rich = rich.text_style(TextStyle::Heading);
    }
    let mut label = Label::new(rich).selectable(false).wrap_mode(wrap_mode(seg));
    let clickable = seg.link.is_some() || seg.expand.is_some();
    if clickable {
        label = label.sense(Sense::click());
    }
    let resp = ui.add(label);
    if !clickable {
        return None;
    }
    if let Some(name) = &seg.expand {
        resp.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, true, name));
    }
    if resp.hovered() {
        let r = resp.rect;
        ui.painter()
            .hline(r.x_range(), r.bottom() - 1.0, egui::Stroke::new(1.0, color));
        ui.set_cursor_icon(CursorIcon::PointingHand);
    }
    if !resp.clicked() {
        return None;
    }
    Some(match &seg.link {
        Some(l) => Clicked::Link(l.clone()),
        None => Clicked::Expand,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dict_core::{
        EntryId, EntrySummary, Example, Inflection, MOBY_UNATTACHED_TITLE, Sense as DSense,
        TranslationGroup,
    };

    fn rel(term: &str, kind: RelationKind, source: RelationSource) -> RelatedTerm {
        RelatedTerm {
            term: term.into(),
            kind,
            source,
            offensive: false,
        }
    }

    /// A group with `terms` sorted into tiers (in tier order, term order kept), as the
    /// loader builds it.
    fn group(anchor: GroupAnchor, label: Option<&str>, terms: Vec<RelatedTerm>) -> RelationGroup {
        let tiers = RelationKind::TIERS
            .iter()
            .filter_map(|&k| {
                let ts: Vec<RelatedTerm> = terms
                    .iter()
                    .filter(|r| r.kind.tier() == k)
                    .cloned()
                    .collect();
                (!ts.is_empty()).then_some(RelationTier { kind: k, terms: ts })
            })
            .collect();
        RelationGroup {
            anchor,
            label: label.map(str::to_owned),
            tiers,
        }
    }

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
        let syn = |t| rel(t, RelationKind::Synonym, RelationSource::Wiktionary);
        Entry {
            summary: summary(Lang::Es, "casa", "noun"),
            ipa: Some("/ˈkasa/".into()),
            relation_groups: vec![group(
                GroupAnchor::Sense(1),
                Some(&s1.gloss),
                vec![syn("hogar"), syn("domicilio")],
            )],
            senses: vec![s1, sense(2, "company")],
            unmatched_translations: vec![],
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
        let wn = RelationSource::Oewn;
        let relation_groups = vec![
            group(
                GroupAnchor::Sense(1),
                Some(&s1.gloss),
                vec![
                    rel("cat", RelationKind::Antonym, wn),
                    // Not in the Basic view: shown only in the Synonyms direction.
                    rel("puppy", RelationKind::Narrower, RelationSource::Wiktionary),
                ],
            ),
            group(
                GroupAnchor::WordNet,
                Some("a domesticated canid"),
                vec![
                    rel("domestic dog", RelationKind::Synonym, wn),
                    rel("Canis familiaris", RelationKind::Synonym, wn),
                    rel("hound", RelationKind::Similar, wn),
                    rel("pooch", RelationKind::Synonym, RelationSource::Moby),
                    rel("canine", RelationKind::Broader, wn),
                ],
            ),
            group(
                GroupAnchor::MobyUnattached,
                None,
                vec![rel("cur", RelationKind::Synonym, RelationSource::Moby)],
            ),
        ];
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
            relation_groups,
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
        // Only syn and ant from OEWN and Wiktionary: no `puppy` (narrower), no similar, Moby
        // or broader terms, no unattached Moby group.
        assert_eq!(s.lines.len(), 3);
        assert_eq!(text(&s.lines[2]), "ant (WordNet): cat");
        // Multi-word terms are one link.
        assert_eq!(
            links(&m.blocks[3].lines[0]),
            [("perro macho".into(), Lang::Es)]
        );
        assert_eq!(m.blocks[5].lines.len(), 2);
        assert_eq!(
            text(&m.blocks[5].lines[1]),
            "syn: domestic dog, Canis familiaris"
        );
        assert_eq!(m.blocks[5].label, "[WordNet] a domesticated canid");

        // Synonyms direction: every tier of every meaning group, right after the header;
        // the sense keeps no relation lines of its own.
        let m = EntryModel::build(&en_entry(), &[], Direction::Synonyms);
        let all: Vec<Vec<String>> = m
            .blocks
            .iter()
            .map(|b| b.lines.iter().map(text).collect())
            .collect();
        assert_eq!(
            all,
            [
                vec!["dog (noun, etym. 2)"],
                vec!["Synonyms and related words"],
                vec!["1. A mammal."],
                vec!["More specific: puppy"],
                vec!["Antonyms: cat"],
                vec!["[WordNet] a domesticated canid"],
                vec!["Synonyms: domestic dog, Canis familiaris, hound, pooch"],
                vec!["More general: canine"],
                vec![MOBY_UNATTACHED_TITLE],
                vec!["Synonyms: cur"],
                vec!["Senses"],
                vec!["1. A mammal.", "es: perro (masc.), can"],
                vec!["Translations"],
                vec!["male canine: perro macho"],
            ]
        );
        // Every term is one English lookup link; blocks carry a11y labels.
        assert_eq!(
            links(&m.blocks[6].lines[0]),
            [
                ("domestic dog".into(), Lang::En),
                ("Canis familiaris".into(), Lang::En),
                ("hound".into(), Lang::En),
                ("pooch".into(), Lang::En),
            ]
        );
        assert_eq!(
            m.blocks[6].label,
            "Synonyms: [WordNet] a domesticated canid"
        );
        assert_eq!(m.blocks[8].label, MOBY_UNATTACHED_TITLE);
        assert_eq!(m.blocks[3].label, "More specific: 1. A mammal.");
        assert!(m.blocks.iter().all(|b| b.more.is_none()));
    }

    fn many_terms(n: usize) -> RelationTier {
        RelationTier {
            kind: RelationKind::Narrower,
            terms: (0..n)
                .map(|i| {
                    rel(
                        &format!("w{i}"),
                        RelationKind::Narrower,
                        RelationSource::Moby,
                    )
                })
                .collect(),
        }
    }

    /// A WordNet group holding just `tier`.
    fn only(tier: RelationTier) -> RelationGroup {
        RelationGroup {
            anchor: GroupAnchor::WordNet,
            label: Some("g".into()),
            tiers: vec![tier],
        }
    }

    /// The tier block of the only tier of a group holding `tier`.
    fn block_of(tier: RelationTier) -> Block {
        let g = only(tier);
        tier_block(&g, &g.tiers[0], "g", Lang::En)
    }

    #[test]
    fn long_tiers_show_a_preview_and_more() {
        // At the limit: everything, no "+N more".
        let b = block_of(many_terms(TIER_PREVIEW));
        assert_eq!(links(&b.lines[0]).len(), TIER_PREVIEW);
        assert!(b.lines[0].segs.iter().all(|s| s.expand.is_none()));
        assert!(b.more.is_none());

        // One over: the first 15 terms and "+1 more".
        let b = block_of(many_terms(TIER_PREVIEW + 1));
        assert_eq!(links(&b.lines[0]).len(), TIER_PREVIEW);
        assert_eq!(b.lines[0].segs.last().unwrap().text, "+1 more");
        assert_eq!(links(&b.more.as_ref().unwrap()[0]).len(), TIER_PREVIEW + 1);

        // Over it: the first 15 terms, then "+5 more"; the full line is kept.
        let b = block_of(many_terms(20));
        let line = &b.lines[0];
        let targets: Vec<String> = links(line).into_iter().map(|l| l.0).collect();
        let first: Vec<String> = (0..TIER_PREVIEW).map(|i| format!("w{i}")).collect();
        assert_eq!(targets, first);
        let last = line.segs.last().unwrap();
        assert_eq!(last.text, "+5 more");
        assert!(last.expand.is_some() && last.link.is_none());
        assert_eq!(
            last.expand.as_deref(),
            Some("Show 5 more More specific terms")
        );
        assert_eq!(line.segs.iter().filter(|s| s.expand.is_some()).count(), 1);
        let full = b.more.as_ref().unwrap();
        assert_eq!(links(&full[0]).len(), 20);
        assert!(full[0].segs.iter().all(|s| s.expand.is_none()));
        assert_eq!(b.label, "More specific: g");
    }

    #[test]
    fn expanding_a_tier_swaps_in_its_full_lines() {
        let mut e = en_entry();
        e.relation_groups[1].tiers[0] = RelationTier {
            kind: RelationKind::Synonym,
            ..many_terms(40)
        };
        let mut view = EntryView::new(EntryModel::build(&e, &[], Direction::Synonyms));
        let i = view
            .model
            .blocks
            .iter()
            .position(|b| b.more.is_some())
            .unwrap();
        assert_eq!(links(&view.model.blocks[i].lines[0]).len(), TIER_PREVIEW);
        view.heights[i] = Some(10.0);
        assert!(view.expand(i));
        assert_eq!(links(&view.model.blocks[i].lines[0]).len(), 40);
        assert!(view.model.blocks[i].more.is_none());
        assert!(view.heights[i].is_none(), "re-measured after expanding");
        // A second click (or a block that never was collapsed) changes nothing.
        assert!(!view.expand(i));
        assert!(!view.expand(0));
        // A new view of the entry starts collapsed again.
        let view = EntryView::new(EntryModel::build(&e, &[], Direction::Synonyms));
        assert!(view.model.blocks[i].more.is_some());
    }

    /// A tier of `n` terms of `kind` from `source`.
    fn tier_of(kind: RelationKind, source: RelationSource, n: usize) -> RelationTier {
        RelationTier {
            kind,
            terms: (0..n)
                .map(|i| rel(&format!("{kind:?}{i}"), kind, source))
                .collect(),
        }
    }

    #[test]
    fn same_kind_starts_folded_only_without_synonyms_and_more_specific() {
        let wn = RelationSource::Oewn;
        let sib = || tier_of(RelationKind::Sibling, wn, 3);
        let folded = |tiers: Vec<RelationTier>| -> bool {
            let g = RelationGroup {
                anchor: GroupAnchor::WordNet,
                label: Some("g".into()),
                tiers,
            };
            let t = g.tier(RelationKind::Sibling).unwrap();
            let b = tier_block(&g, t, "g", Lang::En);
            if starts_folded(&g, t) {
                assert_eq!(text(&b.lines[0]), "Same kind: +3 more");
                assert!(links(&b.lines[0]).is_empty());
                let full = b.more.as_ref().unwrap();
                assert_eq!(links(&full[0]).len(), 3);
                true
            } else {
                assert_eq!(links(&b.lines[0]).len(), 3);
                assert!(b.more.is_none());
                false
            }
        };
        assert!(folded(vec![sib()]));
        assert!(folded(vec![
            sib(),
            tier_of(RelationKind::Broader, wn, 2),
            tier_of(RelationKind::Antonym, wn, 1),
        ]));
        assert!(!folded(vec![tier_of(RelationKind::Synonym, wn, 1), sib()]));
        // Close in meaning (a Moby-only Synonyms tier) counts as a Synonyms tier.
        assert!(!folded(vec![
            tier_of(RelationKind::Synonym, RelationSource::Moby, 1),
            sib()
        ]));
        assert!(!folded(vec![tier_of(RelationKind::Narrower, wn, 1), sib()]));
        // Only Same kind tiers fold.
        let g = only(tier_of(RelationKind::Broader, wn, 5));
        assert!(!starts_folded(&g, &g.tiers[0]));
        // The accessible name of the folded tier's link.
        let g = only(sib());
        let b = tier_block(&g, &g.tiers[0], "g", Lang::En);
        let more = b.lines[0].segs.last().unwrap();
        assert_eq!(more.expand.as_deref(), Some("Show 3 more Same kind terms"));
    }

    #[test]
    fn close_in_meaning_and_offensive_marks() {
        let mut e = en_entry();
        // A Moby-only Synonyms tier in a WordNet group; one offensive term.
        let mut slur = rel("slur", RelationKind::Synonym, RelationSource::Moby);
        slur.offensive = true;
        e.relation_groups = vec![group(
            GroupAnchor::WordNet,
            Some("a domesticated canid"),
            vec![
                rel("pooch", RelationKind::Synonym, RelationSource::Moby),
                slur,
            ],
        )];
        let m = EntryModel::build(&e, &[], Direction::Synonyms);
        let b = &m.blocks[3];
        assert_eq!(
            text(&b.lines[0]),
            "Close in meaning: pooch, slur (offensive)"
        );
        assert_eq!(b.label, "Close in meaning: [WordNet] a domesticated canid");
        // The mark is its own unlinked seg: the lookup target stays the bare term.
        assert_eq!(
            links(&b.lines[0]),
            [("pooch".into(), Lang::En), ("slur".into(), Lang::En)]
        );
        let mark = b.lines[0].segs.last().unwrap();
        assert_eq!(mark.text, "(offensive)");
        assert!(mark.link.is_none() && mark.expand.is_none());
        // The Basic view marks them too.
        let mut e = en_entry();
        let mut bad = rel("curr", RelationKind::Synonym, RelationSource::Oewn);
        bad.offensive = true;
        e.relation_groups = vec![group(
            GroupAnchor::WordNet,
            Some("d"),
            vec![
                rel("hound", RelationKind::Synonym, RelationSource::Oewn),
                bad,
            ],
        )];
        let m = EntryModel::build(&e, &[], Direction::EnEs);
        assert_eq!(
            text(m.blocks.last().unwrap().lines.last().unwrap()),
            "syn: hound, curr (offensive)"
        );
    }

    #[test]
    fn more_never_breaks_across_lines() {
        let more = Line::new(0).more(12, "Synonyms").segs.remove(0);
        assert!(more.text.contains(' '));
        assert_eq!(wrap_mode(&more), TextWrapMode::Extend);
        // Multi-word terms and glosses may wrap; single words never do.
        let seg = |t: &str| Seg {
            text: t.into(),
            style: SegStyle::Normal,
            link: None,
            expand: None,
        };
        assert_eq!(wrap_mode(&seg("Canis familiaris")), TextWrapMode::Wrap);
        assert_eq!(wrap_mode(&seg("(offensive)")), TextWrapMode::Extend);
        assert_eq!(wrap_mode(&seg("hound,")), TextWrapMode::Extend);
    }

    #[test]
    fn more_has_an_accessible_name() {
        let more = Line::new(0).more(5, "Synonyms").segs.remove(0);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            seg_ui(ui, &more);
        });
        let update = out.platform_output.accesskit_update.clone().unwrap();
        let node = update
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Show 5 more Synonyms terms"))
            .map(|(_, n)| n.role());
        out.drop_without_applying_deltas();
        assert_eq!(node, Some(accesskit::Role::Button));
    }

    #[test]
    fn clicking_more_in_the_view_expands_the_tier_and_remeasures() {
        // `x: +3 more` on one row; a click lands on the seg, not on `x:`.
        let block = Block {
            label: "Synonyms: g".into(),
            lines: vec![Line::new(0).plain("x:", SegStyle::Weak).more(3, "Synonyms")],
            gap: Gap::None,
            more: Some(vec![Line::new(0).plain("x: a b c", SegStyle::Weak)]),
        };
        let mut view = EntryView::new(EntryModel {
            title: "t".into(),
            blocks: vec![block],
        });
        let viewport = Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let got = crate::test_db::click_at(vec2(60.0, 5.0), |ui| view.show_blocks(ui, viewport));
        // An expand is handled by the view and is not a lookup.
        assert_eq!(got, None);
        assert!(view.model.blocks[0].more.is_none(), "expanded");
        assert_eq!(text(&view.model.blocks[0].lines[0]), "x: a b c");
        assert!(view.heights[0].is_none(), "measured again after expanding");
        // The next frame measures the new lines.
        pass(&egui::Context::default(), |ui| {
            view.show_blocks(ui, viewport);
        });
        assert!(view.heights[0].is_some());
    }

    #[test]
    fn clicking_a_seg() {
        // "+N more" asks the view to expand; a term asks for a lookup; plain text nothing.
        let more = Line::new(0).more(5, "Synonyms").segs.remove(0);
        let got = crate::test_db::click_at(vec2(5.0, 5.0), |ui| seg_ui(ui, &more));
        assert_eq!(got, Some(Clicked::Expand));
        let term = Line::new(0)
            .terms([("dog", String::new())], Lang::En)
            .segs
            .remove(0);
        let got = crate::test_db::click_at(vec2(5.0, 5.0), |ui| seg_ui(ui, &term));
        assert_eq!(
            got,
            Some(Clicked::Link(Link {
                target: "dog".into(),
                lang: Lang::En
            }))
        );
        let plain = Line::new(0).plain("syn:", SegStyle::Weak).segs.remove(0);
        let got = crate::test_db::click_at(vec2(5.0, 5.0), |ui| seg_ui(ui, &plain));
        assert_eq!(got, None);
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
