//! The bundled fonts (SPEC "retro look"): only the chosen one is loaded, and it can be
//! switched at runtime ([`install`] again; egui applies it on the next frame).

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

/// A bundled font.
pub struct Font {
    /// Persisted key (`Settings::font`) and `OPENDICT_FONT` value.
    pub key: &'static str,
    /// Display name (font picker, checkpoint 6).
    #[allow(dead_code)] // used by the font picker (checkpoint 6)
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

impl Font {
    /// Body size 16 (pixel fonts: one grid step) and a headword size of two grid steps for
    /// pixel fonts, 1.5× for outline fonts. Text-size steps (Ctrl/Cmd +/−) come later.
    pub fn sizes(&self) -> Sizes {
        match self.grid {
            Some(g) => Sizes {
                body: g,
                heading: 2.0 * g,
            },
            None => Sizes {
                body: 16.0,
                heading: 24.0,
            },
        }
    }
}

/// Loads only `font`, as the first (and only) family of Proportional and Monospace. egui's
/// built-in fonts are not loaded (`FontDefinitions::empty`): they cost memory and the font
/// atlas would hold glyphs of two faces.
pub fn install(ctx: &egui::Context, font: &Font) {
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
    let sizes = font.sizes();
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
    /// notice's dismiss button; the favorite toggle is ASCII because no subset has ★/☆).
    /// Checked on the installed font alone (no egui default fonts to fall back on).
    #[test]
    fn every_font_covers_spanish_and_ipa() {
        const REQUIRED: &str = "ñüÑÜ¿¡áéíóúÁÉÍÓÚ€ɲʎɾβθðɣʝʃʒŋˈˌːəɪʊɛɔæɑʌ‹›→←·×";
        for f in &FONTS {
            let ctx = egui::Context::default();
            install(&ctx, f);
            // The new font definitions take effect at the start of the next pass.
            ctx.run_ui(egui::RawInput::default(), |_| {})
                .drop_without_applying_deltas();
            let id = FontId::new(f.sizes().body, FontFamily::Proportional);
            let missing: String = ctx.fonts_mut(|fonts| {
                REQUIRED
                    .chars()
                    .filter(|&c| !fonts.has_glyph(&id, c))
                    .collect()
            });
            assert!(missing.is_empty(), "{}: no glyph for {missing:?}", f.key);
        }
    }

    #[test]
    fn pixel_fonts_use_whole_grid_multiples() {
        for f in &FONTS {
            if let Some(g) = f.grid {
                let s = f.sizes();
                for size in [s.body, s.heading] {
                    assert_eq!((size / g).fract(), 0.0, "{}: {size}", f.key);
                }
            }
        }
    }
}
