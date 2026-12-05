//! The bundled fonts (SPEC "retro look"): only the chosen one is loaded, and it can be
//! switched at runtime ([`install`] again; egui applies it on the next frame).
//!
//! Text size (Ctrl/Cmd +/−, persisted as `Settings::text_size`, the wanted body size in
//! points): outline fonts step through [`OUTLINE_SIZES`]; pixel fonts only use sizes that are
//! whole multiples of their grid **in physical pixels** (`size_pt * pixels_per_point`), so at
//! 125 % scaling the 1× step of a 16 px font is 12.8 pt. The wanted size is snapped to the
//! nearest such step, so moving the window to a monitor with another scale re-snaps it.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

/// A bundled font.
pub struct Font {
    /// Persisted key (`Settings::font`) and `OPENDICT_FONT` value.
    pub key: &'static str,
    /// Display name (font picker).
    pub name: &'static str,
    pub bytes: &'static [u8],
    /// Pixel fonts: the grid size. They are sharp only at whole multiples of it, so every
    /// text size is one.
    pub grid: Option<f32>,
}

pub const FONTS: [Font; 5] = [
    Font {
        key: "dejavu",
        name: "DejaVu Sans Mono",
        bytes: include_bytes!("../assets/fonts/dejavu-sans-mono.ttf"),
        grid: None,
    },
    Font {
        key: "fixedsys",
        name: "Fixedsys Excelsior",
        bytes: include_bytes!("../assets/fonts/fixedsys-excelsior.ttf"),
        grid: Some(16.0),
    },
    Font {
        key: "unifont",
        name: "GNU Unifont",
        bytes: include_bytes!("../assets/fonts/unifont.otf"),
        grid: Some(16.0),
    },
    Font {
        key: "cozette",
        name: "Cozette",
        bytes: include_bytes!("../assets/fonts/cozette.ttf"),
        grid: Some(13.0),
    },
    Font {
        key: "iosevka",
        name: "Iosevka Term",
        bytes: include_bytes!("../assets/fonts/iosevka-term.ttf"),
        grid: None,
    },
];

/// The default font (SPEC: DejaVu Sans Mono).
pub const DEFAULT_FONT: &str = "dejavu";

/// The font with `key`, or the default for an unknown key.
pub fn by_key(key: &str) -> &'static Font {
    FONTS.iter().find(|f| f.key == key).unwrap_or(&FONTS[0])
}

/// Text sizes in points for a font: body text and the headword.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizes {
    pub body: f32,
    pub heading: f32,
}

/// The body sizes (points) outline fonts step through.
pub const OUTLINE_SIZES: [f32; 9] = [12.0, 13.0, 14.0, 16.0, 18.0, 20.0, 24.0, 28.0, 32.0];

/// The default wanted body size in points.
pub const DEFAULT_TEXT_SIZE: f32 = 16.0;

/// Pixel fonts: the largest body size offered, in points.
const MAX_PIXEL_PT: f32 = 48.0;

/// A text-size change (Ctrl/Cmd +, −, 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    In,
    Out,
    Reset,
}

impl Font {
    /// Pixel fonts: the grid multiple (in physical pixels) nearest to `wanted` points
    /// (a tie goes to the larger one), at least 1 and at most [`Self::max_multiple`].
    fn multiple(grid: f32, wanted: f32, ppp: f32) -> u32 {
        let k = (wanted * ppp / grid).round();
        if k.is_finite() && k >= 1.0 {
            // A float → int cast saturates; the result is clamped anyway.
            (k as u32).min(Self::max_multiple(grid, ppp))
        } else {
            1
        }
    }

    /// The largest multiple whose body size is at most [`MAX_PIXEL_PT`] (at least 1).
    fn max_multiple(grid: f32, ppp: f32) -> u32 {
        ((MAX_PIXEL_PT * ppp / grid).floor() as u32).max(1)
    }

    /// Index of the outline size nearest to `wanted` (a tie goes to the larger size).
    fn outline_index(wanted: f32) -> usize {
        let mut best = 0;
        for (i, s) in OUTLINE_SIZES.iter().enumerate() {
            if (s - wanted).abs() <= (OUTLINE_SIZES[best] - wanted).abs() {
                best = i;
            }
        }
        best
    }

    /// The sizes for a wanted body size of `wanted` points at `ppp` physical pixels per
    /// point. Pixel fonts: body `k × grid` physical pixels and headword `2k × grid`; outline
    /// fonts: the nearest [`OUTLINE_SIZES`] entry and 1.5× that for the headword.
    pub fn sizes(&self, wanted: f32, ppp: f32) -> Sizes {
        match self.grid {
            Some(g) => {
                let k = Self::multiple(g, wanted, ppp) as f32;
                Sizes {
                    body: k * g / ppp,
                    heading: 2.0 * k * g / ppp,
                }
            }
            None => {
                let body = OUTLINE_SIZES[Self::outline_index(wanted)];
                Sizes {
                    body,
                    heading: (body * 1.5).round(),
                }
            }
        }
    }

    /// The new wanted size after a zoom step. The result is itself a step of this font, so
    /// [`Self::sizes`] maps it to itself.
    pub fn zoom(&self, wanted: f32, ppp: f32, z: Zoom) -> f32 {
        match (self.grid, z) {
            (_, Zoom::Reset) => self.sizes(DEFAULT_TEXT_SIZE, ppp).body,
            (Some(g), _) => {
                let k = Self::multiple(g, wanted, ppp);
                let k = if z == Zoom::In {
                    (k + 1).min(Self::max_multiple(g, ppp))
                } else {
                    k.saturating_sub(1).max(1)
                };
                k as f32 * g / ppp
            }
            (None, _) => {
                let i = Self::outline_index(wanted);
                let i = if z == Zoom::In {
                    (i + 1).min(OUTLINE_SIZES.len() - 1)
                } else {
                    i.saturating_sub(1)
                };
                OUTLINE_SIZES[i]
            }
        }
    }
}

/// Loads only `font`, as the first (and only) family of Proportional and Monospace, and sets
/// the text sizes. egui's built-in fonts are not loaded (`FontDefinitions::empty`): they cost
/// memory and the font atlas would hold glyphs of two faces.
pub fn install(ctx: &egui::Context, font: &Font, sizes: Sizes) {
    let mut defs = FontDefinitions::empty();
    defs.font_data.insert(
        font.key.to_owned(),
        FontData::from_static(font.bytes).into(),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        defs.families
            .entry(family)
            .or_default()
            .insert(0, font.key.to_owned());
    }
    ctx.set_fonts(defs);
    apply_sizes(ctx, sizes);
}

/// Sets the text styles to `sizes` (after a text-size change or a new `pixels_per_point`).
pub fn apply_sizes(ctx: &egui::Context, sizes: Sizes) {
    ctx.all_styles_mut(|style| {
        for (text_style, id) in &mut style.text_styles {
            let (size, family) = match text_style {
                TextStyle::Heading => (sizes.heading, FontFamily::Proportional),
                TextStyle::Monospace => (sizes.body, FontFamily::Monospace),
                // Small stays at the body size: pixel fonts cannot go below one grid step.
                _ => (sizes.body, FontFamily::Proportional),
            };
            *id = FontId::new(size, family);
        }
        // One text row plus a little air, so wrapped rows of words are evenly spaced.
        style.spacing.interact_size.y = sizes.body + 4.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_lookup_falls_back() {
        for (i, f) in FONTS.iter().enumerate() {
            assert!(FONTS[i + 1..].iter().all(|g| g.key != f.key));
            assert_eq!(by_key(f.key).key, f.key);
        }
        assert_eq!(by_key("nope").key, DEFAULT_FONT);
    }

    /// SPEC "retro look": every bundled font covers Spanish, IPA and the Greek letters IPA
    /// uses, plus the symbols the UI draws (direction labels, back/forward, list rows, the
    /// notice's dismiss button, the text-size buttons; the favorite toggle is ASCII because no
    /// subset has ★/☆). Checked on the installed font alone (no egui default fonts to fall
    /// back on).
    #[test]
    fn every_font_covers_spanish_and_ipa() {
        const REQUIRED: &str = "ñüÑÜ¿¡áéíóúÁÉÍÓÚ€ɲʎɾβθðɣʝʃʒŋˈˌːəɪʊɛɔæɑʌ‹›→←↑↓↔·×−©–—…“”";
        // The About screen also draws the third-party notices verbatim.
        let notices = crate::about::THIRD_PARTY_NOTICES
            .chars()
            .filter(|c| !c.is_ascii());
        for f in &FONTS {
            let ctx = egui::Context::default();
            let sizes = f.sizes(DEFAULT_TEXT_SIZE, 1.0);
            install(&ctx, f, sizes);
            // The new font definitions take effect at the start of the next pass.
            ctx.run_ui(egui::RawInput::default(), |_| {})
                .drop_without_applying_deltas();
            let id = FontId::new(sizes.body, FontFamily::Proportional);
            let missing: String = ctx.fonts_mut(|fonts| {
                REQUIRED
                    .chars()
                    .chain(notices.clone())
                    .filter(|&c| !fonts.has_glyph(&id, c))
                    .collect()
            });
            assert!(missing.is_empty(), "{}: no glyph for {missing:?}", f.key);
        }
    }

    /// `size_pt * ppp` is a whole multiple (≥ 1) of `grid`, within float rounding.
    fn on_grid(size: f32, ppp: f32, grid: f32) -> bool {
        let k = size * ppp / grid;
        k >= 0.999 && (k - k.round()).abs() < 1e-3
    }

    const PPPS: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

    #[test]
    fn pixel_fonts_use_whole_grid_multiples_in_physical_pixels() {
        for f in &FONTS {
            let Some(g) = f.grid else { continue };
            for ppp in PPPS {
                let mut wanted = 0.5;
                while wanted < 80.0 {
                    let s = f.sizes(wanted, ppp);
                    for size in [s.body, s.heading] {
                        assert!(on_grid(size, ppp, g), "{} at {ppp}: {size}", f.key);
                    }
                    wanted += 0.7;
                }
            }
        }
    }

    #[test]
    fn pixel_steps_at_common_scales() {
        let fixedsys = by_key("fixedsys");
        // 100 %: 16 pt = 16 px. 125 %: the 1× step is 12.8 pt (16 px), not 16 pt (20 px).
        assert_eq!(fixedsys.sizes(16.0, 1.0).body, 16.0);
        assert_eq!(fixedsys.sizes(16.0, 1.25).body, 12.8);
        // 150 %: 16 pt is 1.5 grid steps; the tie goes to 2× (21.33 pt = 32 px).
        assert!((fixedsys.sizes(16.0, 1.5).body * 1.5 - 32.0).abs() < 1e-3);
        // Retina: 16 pt = 32 px = 2×.
        assert_eq!(fixedsys.sizes(16.0, 2.0).body, 16.0);
        // Cozette (13 px grid): the nearest multiple to 16 pt is 13 pt at 1.0 and at 2.0.
        assert_eq!(by_key("cozette").sizes(16.0, 1.0).body, 13.0);
        assert_eq!(by_key("cozette").sizes(16.0, 2.0).body, 13.0);
        // Never below 1×.
        assert_eq!(fixedsys.sizes(1.0, 1.0).body, 16.0);
        assert_eq!(fixedsys.sizes(f32::NAN, 1.0).body, 16.0);
    }

    #[test]
    fn zoom_steps_pixel_fonts_by_grid_multiples() {
        for f in FONTS.iter().filter(|f| f.grid.is_some()) {
            let g = f.grid.unwrap();
            for ppp in PPPS {
                let one = f.zoom(1.0, ppp, Zoom::Out);
                assert!((one * ppp - g).abs() < 1e-3, "{}: 1× at {ppp}", f.key);
                let two = f.zoom(one, ppp, Zoom::In);
                assert!((two * ppp - 2.0 * g).abs() < 1e-3, "{}: 2× at {ppp}", f.key);
                assert_eq!(f.zoom(two, ppp, Zoom::Out), one);
                // A step maps to itself.
                assert_eq!(f.sizes(two, ppp).body, two);
                // Out stops at 1×, In stops at the cap.
                assert_eq!(f.zoom(one, ppp, Zoom::Out), one);
                let mut s = one;
                for _ in 0..50 {
                    s = f.zoom(s, ppp, Zoom::In);
                }
                assert!(s <= MAX_PIXEL_PT && on_grid(s, ppp, g), "{}: {s}", f.key);
                assert_eq!(
                    f.zoom(s, ppp, Zoom::Reset),
                    f.sizes(DEFAULT_TEXT_SIZE, ppp).body
                );
            }
        }
    }

    #[test]
    fn zoom_steps_outline_fonts_through_the_list() {
        let f = by_key("dejavu");
        assert_eq!(f.sizes(16.0, 1.25).body, 16.0);
        assert_eq!(f.sizes(16.0, 1.25).heading, 24.0);
        assert_eq!(f.sizes(15.0, 1.0).body, 16.0); // a tie goes to the larger size
        assert_eq!(f.sizes(12.8, 1.0).body, 13.0); // a size from a pixel font
        assert_eq!(f.zoom(16.0, 1.0, Zoom::In), 18.0);
        assert_eq!(f.zoom(16.0, 1.0, Zoom::Out), 14.0);
        assert_eq!(f.zoom(32.0, 1.0, Zoom::In), 32.0);
        assert_eq!(f.zoom(12.0, 1.0, Zoom::Out), 12.0);
        assert_eq!(f.zoom(28.0, 2.0, Zoom::Reset), 16.0);
        for s in OUTLINE_SIZES {
            assert_eq!(f.sizes(s, 1.5).body, s);
        }
    }
}
