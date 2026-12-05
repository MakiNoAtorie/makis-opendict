//! The retro look (SPEC "UI: retro look"): a warm paper/amber light theme and a
//! near-black/amber dark theme as egui [`Visuals`]. No hue in 180°–260° anywhere (every blue
//! egui default is overridden), hard 1 px borders, no shadows, corner radius ≤ 2.
//!
//! The theme follows the OS by default ([`ThemeChoice::System`], egui's
//! `ThemePreference::System`, updated live by eframe); Settings can fix it to Light or Dark.
//! New UI draws only with colors from these visuals, so `no_blue_anywhere` covers it.

use eframe::egui::{
    self, Color32, CornerRadius, Shadow, Stroke, Theme, ThemePreference, Visuals,
    style::{Selection, WidgetVisuals},
};

/// The colors of one theme. Everything in [`visuals`] is derived from these.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Window and panel background.
    pub bg: Color32,
    /// Slightly set-off background: text edit, selected list rows' neighbours, stripes.
    pub bg_alt: Color32,
    /// Background of hovered widgets.
    pub bg_hover: Color32,
    /// Normal text.
    pub text: Color32,
    /// Secondary text: tags, labels, examples, reverse hits.
    pub weak: Color32,
    /// Accent: headwords, sense numbers, selection, focus, links.
    pub accent: Color32,
    /// Borders and separators.
    pub border: Color32,
    /// Background of selected text and the selected result.
    pub selection_bg: Color32,
    /// Text on [`Self::selection_bg`].
    pub selection_text: Color32,
    /// Errors (missing-DB screen).
    pub error: Color32,
}

/// Light: paper `#F4E9D0`, ink `#3B2A12`, amber accent `#B8650A`.
pub const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xF4, 0xE9, 0xD0),
    bg_alt: Color32::from_rgb(0xFB, 0xF4, 0xE4),
    bg_hover: Color32::from_rgb(0xE9, 0xD9, 0xB4),
    text: Color32::from_rgb(0x3B, 0x2A, 0x12),
    weak: Color32::from_rgb(0x7A, 0x60, 0x3C),
    accent: Color32::from_rgb(0xB8, 0x65, 0x0A),
    border: Color32::from_rgb(0x8C, 0x6E, 0x44),
    selection_bg: Color32::from_rgb(0xE8, 0xBE, 0x78),
    selection_text: Color32::from_rgb(0x3B, 0x2A, 0x12),
    error: Color32::from_rgb(0xA8, 0x2A, 0x14),
};

/// Dark: near-black `#14110D`, amber `#F0B54A`, secondary `#9C7A3C`.
pub const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x14, 0x11, 0x0D),
    bg_alt: Color32::from_rgb(0x0B, 0x09, 0x07),
    bg_hover: Color32::from_rgb(0x2A, 0x22, 0x16),
    text: Color32::from_rgb(0xF0, 0xB5, 0x4A),
    weak: Color32::from_rgb(0x9C, 0x7A, 0x3C),
    accent: Color32::from_rgb(0xFF, 0xD2, 0x7A),
    border: Color32::from_rgb(0x6B, 0x54, 0x2A),
    selection_bg: Color32::from_rgb(0x5A, 0x44, 0x1E),
    selection_text: Color32::from_rgb(0xFF, 0xE2, 0xA8),
    error: Color32::from_rgb(0xE8, 0x6A, 0x4A),
};

/// Square-ish corners: SPEC allows at most 2 px.
const RADIUS: CornerRadius = CornerRadius::same(2);

fn widget(fill: Color32, border: Color32, fg: Color32) -> WidgetVisuals {
    WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0, border),
        corner_radius: RADIUS,
        fg_stroke: Stroke::new(1.0, fg),
        expansion: 0.0,
    }
}

/// The egui [`Visuals`] of a palette. Starts from egui's light/dark defaults and overrides
/// every color in them (the `no_blue_anywhere` test walks all of them).
pub fn visuals(p: &Palette, dark: bool) -> Visuals {
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.weak);
    v.widgets.noninteractive = widget(p.bg, p.border, p.text);
    v.widgets.inactive = widget(p.bg_alt, p.border, p.text);
    v.widgets.hovered = widget(p.bg_hover, p.accent, p.text);
    v.widgets.active = widget(p.selection_bg, p.accent, p.selection_text);
    v.widgets.open = widget(p.bg_hover, p.border, p.text);

    v.selection = Selection {
        bg_fill: p.selection_bg,
        stroke: Stroke::new(1.0, p.accent),
    };
    v.ime_composition.active_underline_stroke = Stroke::new(2.0, p.accent);
    v.ime_composition.inactive_underline_stroke = Stroke::new(1.0, p.weak);
    v.text_cursor.stroke = Stroke::new(2.0, p.accent);
    v.text_cursor.blink = false; // a blinking cursor repaints twice a second, forever

    v.hyperlink_color = p.accent;
    v.faint_bg_color = p.bg_alt;
    v.extreme_bg_color = p.bg_alt;
    v.text_edit_bg_color = Some(p.bg_alt);
    v.code.bg_color = p.bg_alt;
    v.code.stroke = Stroke::new(1.0, p.border);
    v.code.text_color = Some(p.text);
    v.code.corner_radius = RADIUS;
    v.warn_fg_color = p.accent;
    v.error_fg_color = p.error;

    v.window_corner_radius = RADIUS;
    v.window_shadow = Shadow::NONE;
    v.window_fill = p.bg;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.menu_corner_radius = RADIUS;
    v.panel_fill = p.bg;
    v.popup_shadow = Shadow::NONE;

    v.grid.stripe_fill = Some(p.bg_alt);
    v.table.stripe_fill = Some(p.bg_alt);
    v.table.header_fill = p.bg_hover;
    v.table.hovered_row_fill = Some(p.bg_hover);
    v.table.selected_row_fill = Some(p.selection_bg);
    v.table.outer_stroke = Stroke::new(1.0, p.border);
    v.table.corner_radius = RADIUS;
    v.table.header_stroke = Stroke::new(1.0, p.border);
    v.table.row_stroke = Stroke::new(1.0, p.border);
    v.table.resize_stroke = Some(Stroke::new(1.0, p.accent));
    v
}

/// The theme setting (Settings screen): follow the OS (default), or a fixed theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];

    /// The persisted form.
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeChoice::System => "system",
            ThemeChoice::Light => "light",
            ThemeChoice::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "Follow the system",
            ThemeChoice::Light => "Light",
            ThemeChoice::Dark => "Dark",
        }
    }

    /// egui's preference: `System` follows the OS live (eframe reports theme changes).
    pub fn preference(self) -> ThemePreference {
        match self {
            ThemeChoice::System => ThemePreference::System,
            ThemeChoice::Light => ThemePreference::Light,
            ThemeChoice::Dark => ThemePreference::Dark,
        }
    }
}

impl std::str::FromStr for ThemeChoice {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|t| t.as_str() == s).ok_or(())
    }
}

/// Installs both themes and applies `choice` (by default egui follows the OS theme).
pub fn install(ctx: &egui::Context, choice: ThemeChoice) {
    ctx.set_visuals_of(Theme::Light, visuals(&LIGHT, false));
    ctx.set_visuals_of(Theme::Dark, visuals(&DARK, true));
    ctx.set_theme(choice.preference());
}

#[cfg(test)]
pub(crate) mod tests {
    use eframe::egui::epaint::{ClippedShape, Shape};

    use super::*;

    /// Hue in degrees and chroma (max − min channel, 0–255) of an unmultiplied sRGB color.
    fn hue_chroma([r, g, b]: [u8; 3]) -> (f32, u8) {
        let (rf, gf, bf) = (f32::from(r), f32::from(g), f32::from(b));
        let max = rf.max(gf).max(bf);
        let min = rf.min(gf).min(bf);
        let c = max - min;
        if c == 0.0 {
            return (0.0, 0);
        }
        let h = if max == rf {
            ((gf - bf) / c).rem_euclid(6.0)
        } else if max == gf {
            (bf - rf) / c + 2.0
        } else {
            (rf - gf) / c + 4.0
        };
        (h * 60.0, c as u8)
    }

    /// Every `[u8; 4]` array in a serialized value: that is how `Color32` serializes. The
    /// path names the field, for the failure message.
    fn colors(v: &serde_json::Value, path: &str, out: &mut Vec<(String, [u8; 4])>) {
        match v {
            serde_json::Value::Array(a) => {
                let bytes: Vec<u8> = a
                    .iter()
                    .filter_map(|x| x.as_u64().and_then(|n| u8::try_from(n).ok()))
                    .collect();
                if a.len() == 4 && bytes.len() == 4 {
                    out.push((path.to_owned(), [bytes[0], bytes[1], bytes[2], bytes[3]]));
                } else {
                    for (i, x) in a.iter().enumerate() {
                        colors(x, &format!("{path}[{i}]"), out);
                    }
                }
            }
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    colors(x, &format!("{path}.{k}"), out);
                }
            }
            _ => {}
        }
    }

    /// Chroma at or below this (out of 255) counts as grey: the largest channel differs from
    /// the smallest by at most ~3 %, too little for any hue to be visible, while the hue of
    /// such near-greys swings wildly with rounding (e.g. egui's `from_additive_luminance`).
    /// Every palette color has a chroma of 30 or more, so real colors are always checked.
    const GREY_CHROMA: u8 = 8;

    #[test]
    fn no_blue_anywhere() {
        for (name, p, dark) in [("light", &LIGHT, false), ("dark", &DARK, true)] {
            let v = serde_json::to_value(visuals(p, dark)).unwrap();
            let mut found = Vec::new();
            colors(&v, name, &mut found);
            assert!(
                found.len() > 30,
                "{name}: only {} colors found",
                found.len()
            );
            let found: Vec<(String, Color32)> = found
                .into_iter()
                .map(|(path, c)| {
                    (
                        path,
                        Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3]),
                    )
                })
                .collect();
            assert_no_blue(&found, name);
        }
    }

    /// Fails for any visible, non-grey color with a hue in 180°–260°. `label` names the
    /// set in the failure message.
    pub(crate) fn assert_no_blue(colors: &[(String, Color32)], label: &str) {
        for (path, color) in colors {
            let [r, g, b, a] = color.to_srgba_unmultiplied();
            if a == 0 {
                continue;
            }
            let (hue, chroma) = hue_chroma([r, g, b]);
            if chroma <= GREY_CHROMA {
                continue;
            }
            assert!(
                !(180.0..=260.0).contains(&hue),
                "{label}: {path} = {color:?} has hue {hue:.0}° (chroma {chroma})"
            );
        }
    }

    /// The colors of painted shapes (fills, strokes, text), for checking what a piece of UI
    /// really draws with [`assert_no_blue`].
    pub(crate) fn shape_colors(shapes: &[ClippedShape], out: &mut Vec<(String, Color32)>) {
        fn walk(s: &Shape, out: &mut Vec<(String, Color32)>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                Shape::Rect(r) => {
                    out.push(("rect.fill".into(), r.fill));
                    out.push(("rect.stroke".into(), r.stroke.color));
                }
                Shape::Circle(c) => {
                    out.push(("circle.fill".into(), c.fill));
                    out.push(("circle.stroke".into(), c.stroke.color));
                }
                Shape::LineSegment { stroke, .. } => out.push(("line".into(), stroke.color)),
                Shape::Path(p) => out.push(("path.fill".into(), p.fill)),
                Shape::Text(t) => {
                    out.push(("text.fallback".into(), t.fallback_color));
                    if let Some(c) = t.override_text_color {
                        out.push(("text.override".into(), c));
                    }
                    for s in &t.galley.job.sections {
                        out.push((format!("text {:?}", t.galley.job.text), s.format.color));
                    }
                }
                Shape::Mesh(m) => {
                    out.extend(m.vertices.iter().map(|v| ("mesh".to_owned(), v.color)));
                }
                _ => {}
            }
        }
        for c in shapes {
            walk(&c.shape, out);
        }
    }

    #[test]
    fn the_walk_sees_egui_defaults_as_blue() {
        // Guards the walk itself: egui's own defaults have blue selection and links.
        let v = serde_json::to_value(Visuals::light()).unwrap();
        let mut found = Vec::new();
        colors(&v, "default", &mut found);
        assert!(found.iter().any(|(_, c)| {
            let (h, ch) = hue_chroma([c[0], c[1], c[2]]);
            ch > GREY_CHROMA && (180.0..=260.0).contains(&h)
        }));
    }

    #[test]
    fn hard_edges() {
        for (p, dark) in [(&LIGHT, false), (&DARK, true)] {
            let v = visuals(p, dark);
            assert_eq!(v.window_shadow, Shadow::NONE);
            assert_eq!(v.popup_shadow, Shadow::NONE);
            for w in [
                v.widgets.noninteractive,
                v.widgets.inactive,
                v.widgets.hovered,
                v.widgets.active,
                v.widgets.open,
            ] {
                assert!(w.corner_radius.nw <= 2 && w.corner_radius.se <= 2);
                assert!((1.0..=2.0).contains(&w.bg_stroke.width));
            }
            assert!(v.window_corner_radius.nw <= 2 && v.menu_corner_radius.nw <= 2);
        }
    }

    #[test]
    fn theme_choice_round_trips() {
        for t in ThemeChoice::ALL {
            assert_eq!(t.as_str().parse::<ThemeChoice>(), Ok(t));
        }
        assert!("plaid".parse::<ThemeChoice>().is_err());
        assert_eq!(ThemeChoice::default().preference(), ThemePreference::System);
        // A fixed choice is applied to the context.
        let ctx = egui::Context::default();
        install(&ctx, ThemeChoice::Dark);
        assert_eq!(ctx.theme(), Theme::Dark);
        install(&ctx, ThemeChoice::Light);
        assert_eq!(ctx.theme(), Theme::Light);
    }

    #[test]
    fn hue_math() {
        assert_eq!(hue_chroma([255, 0, 0]).0, 0.0);
        assert_eq!(hue_chroma([0, 0, 255]).0, 240.0);
        assert_eq!(hue_chroma([0, 255, 255]).0, 180.0);
        assert_eq!(hue_chroma([7, 7, 7]).1, 0);
    }
}
