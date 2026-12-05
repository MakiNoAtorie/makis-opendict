//! The About & Licenses screen: the app, the data sources of the open `dict.db` (from its
//! `meta` table, so it always matches the DB in use), the DB itself, the keyboard shortcuts,
//! and the bundled fonts with their full license texts (SPEC checkpoint 6; OFL and MIT
//! require shipping them). The model is built once, when the screen is first opened; the
//! long license texts sit in collapsed sections, so a frame lays out only what is open.

use std::path::Path;
use std::time::UNIX_EPOCH;

use dict_core::Dict;
use eframe::egui::{self, RichText, Ui, UiBuilder, accesskit};

/// A bundled font's license, shown in full.
pub struct FontLicense {
    pub font: &'static str,
    pub license: &'static str,
    pub text: &'static str,
}

/// Every bundled font (see `fonts::FONTS`) and its license file.
pub const FONT_LICENSES: [FontLicense; 5] = [
    FontLicense {
        font: "DejaVu Sans Mono 2.37",
        license: "Bitstream Vera license + public-domain changes",
        text: include_str!("../assets/fonts/licenses/dejavu-sans-mono.txt"),
    },
    FontLicense {
        font: "Fixedsys Excelsior 3.02",
        license: "public domain / CC0 (stated in its README)",
        text: include_str!("../assets/fonts/licenses/fixedsys-excelsior-README.md"),
    },
    FontLicense {
        font: "GNU Unifont 18.0.02",
        license: "SIL OFL 1.1, or GPLv2+ with the font embedding exception",
        text: include_str!("../assets/fonts/licenses/unifont.txt"),
    },
    FontLicense {
        font: "Cozette 1.30.0",
        license: "MIT",
        text: include_str!("../assets/fonts/licenses/cozette.txt"),
    },
    FontLicense {
        font: "Iosevka Term 34.9.2",
        license: "SIL OFL 1.1",
        text: include_str!("../assets/fonts/licenses/iosevka.md"),
    },
];

/// Provenance of the font files (how the subsets were made).
pub const FONTS_MD: &str = include_str!("../assets/fonts/FONTS.md");

/// The keyboard shortcuts, as shown in About (the rules are in `crate::keys`).
pub fn key_lines(mac: bool) -> Vec<(&'static str, &'static str)> {
    let mut v = if mac {
        vec![
            // The font subsets have no ⌘/⌥ glyphs (U+2300 block), so the keys are spelled out.
            ("Cmd+L", "focus the search box"),
            ("↑ / ↓", "move through the results (or History / Favorites)"),
            ("Enter", "open the selected entry"),
            ("Cmd+[ / Cmd+]", "back / forward"),
            (
                "Option+← / Option+→",
                "back / forward, unless you are editing in the search box",
            ),
            (
                "Cmd++ / Cmd+− / Cmd+0",
                "text size bigger / smaller / default",
            ),
            ("Cmd+Shift+C", "copy the entry as plain text"),
            ("Esc", "leave the search box; close Settings / About"),
        ]
    } else {
        vec![
            ("Ctrl+L", "focus the search box"),
            ("↑ / ↓", "move through the results (or History / Favorites)"),
            ("Enter", "open the selected entry"),
            ("Alt+← / Alt+→", "back / forward"),
            (
                "Ctrl++ / Ctrl+− / Ctrl+0",
                "text size bigger / smaller / default",
            ),
            ("Ctrl+Shift+C", "copy the entry as plain text"),
            ("Esc", "leave the search box; close Settings / About"),
        ]
    };
    v.push(("Mouse back / forward", "back / forward"));
    v
}

/// One data source, as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceView {
    pub title: String,
    /// (label, value) rows; values are plain text (no clickable links: the app never goes
    /// online by itself).
    pub rows: Vec<(&'static str, String)>,
}

/// What the About screen shows about the open DB.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AboutModel {
    pub sources: Vec<SourceView>,
    pub db_rows: Vec<(&'static str, String)>,
    /// Whether a source is Wiktionary (via kaikki), which makes the DB share-alike.
    pub has_wiktionary: bool,
}

/// Whether `source` is Wiktionary (the English edition via kaikki.org / wiktextract).
fn is_wiktionary(source: &dict_core::SourceInfo) -> bool {
    let has = |s: Option<&str>| {
        s.is_some_and(|s| {
            let s = s.to_ascii_lowercase();
            s.contains("wiktionary") || s.contains("kaikki")
        })
    };
    has(Some(&source.id)) || has(source.name()) || has(source.url()) || has(source.homepage())
}

/// The "Built" row: the importer's `built_at` meta key (Unix seconds) when present, else the
/// file's modification time, labelled as what it is.
fn built_row(built_at: Option<&str>, mtime: Option<i64>) -> Option<(&'static str, String)> {
    match built_at.and_then(|v| v.trim().parse::<i64>().ok()) {
        Some(t) => Some(("Built", ymd(t))),
        None => mtime.map(|t| ("File modified", ymd(t))),
    }
}

/// `YYYY-MM-DD` (UTC) of Unix seconds.
pub fn ymd(unix: i64) -> String {
    // Howard Hinnant's days-to-civil algorithm.
    let z = unix.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `1234567` → `1,234,567`.
fn thousands(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

impl AboutModel {
    /// Reads the `meta` of `dict` and the DB file's modification time (once).
    pub fn build(dict: &Dict) -> Self {
        let meta = dict.meta();
        let source_infos = meta.sources();
        let has_wiktionary = source_infos.iter().any(is_wiktionary);
        let sources = source_infos
            .into_iter()
            .map(|s| {
                let mut rows = Vec::new();
                let mut push = |label, v: Option<&str>| {
                    if let Some(v) = v.filter(|v| !v.is_empty()) {
                        rows.push((label, v.to_owned()));
                    }
                };
                push("License", s.license());
                push("Attribution", s.attribution());
                push("Homepage", s.homepage());
                push("Downloaded from", s.url());
                push("Dump date", s.get("last_modified"));
                if let Some(t) = s.fetched_at_unix() {
                    rows.push(("Fetched", ymd(t)));
                }
                SourceView {
                    title: s.name().unwrap_or(&s.id).to_owned(),
                    rows,
                }
            })
            .collect();
        let mut db_rows = vec![
            ("File", dict.path().display().to_string()),
            ("Schema version", meta.schema_version.to_string()),
        ];
        db_rows.extend(built_row(meta.get("built_at"), modified_unix(dict.path())));
        for (label, stat) in [
            ("Entries", "entries"),
            ("Senses", "senses"),
            ("Examples", "examples"),
            ("Translations", "translations"),
            ("Synonyms & antonyms", "relations"),
            ("Inflected forms", "forms"),
        ] {
            if let Some(n) = meta.stat(stat) {
                db_rows.push((label, thousands(n)));
            }
        }
        Self {
            sources,
            db_rows,
            has_wiktionary,
        }
    }
}

/// The Settings screen's "Dictionary" rows: the file, when it was built (as on the About
/// screen), its size and the sources' dump dates.
pub fn dictionary_rows(dict: &Dict) -> Vec<(&'static str, String)> {
    let mut rows = vec![("File", dict.path().display().to_string())];
    rows.extend(built_row(
        dict.meta().get("built_at"),
        modified_unix(dict.path()),
    ));
    if let Ok(m) = std::fs::metadata(dict.path()) {
        rows.push(("Size", crate::update::bytes_text(m.len())));
    }
    for s in dict.meta().sources() {
        if let Some(d) = s.get("last_modified").filter(|d| !d.is_empty()) {
            let name = s.name().unwrap_or(&s.id).to_owned();
            rows.push(("Data from", format!("{name}: {d}")));
        }
    }
    rows
}

fn modified_unix(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    i64::try_from(t.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(
        RichText::new(title)
            .strong()
            .color(ui.visuals().hyperlink_color),
    );
    ui.separator();
}

fn rows(ui: &mut Ui, id: &str, rows: &[(&str, String)]) {
    egui::Grid::new(id).num_columns(2).show(ui, |ui| {
        for (label, value) in rows {
            ui.weak(*label);
            ui.add(egui::Label::new(value.as_str()).wrap());
            ui.end_row();
        }
    });
}

/// Draws the screen. `model`: `None` when no DB is open.
pub fn show(ui: &mut Ui, model: Option<&AboutModel>, mac: bool) {
    egui::ScrollArea::vertical()
        .id_salt("about")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.scope_builder(
                UiBuilder::new()
                    .accessibility_label("About and licenses")
                    .accessibility_role(accesskit::Role::Document),
                |ui| body(ui, model, mac),
            );
        });
}

fn body(ui: &mut Ui, model: Option<&AboutModel>, mac: bool) {
    ui.heading("makis-opendict");
    ui.label(format!(
        "Version {} · offline Spanish ↔ English dictionary and English synonyms",
        env!("CARGO_PKG_VERSION")
    ));
    ui.label(
        "App code: MIT OR Apache-2.0. The app never goes online by itself: everything it \
         shows comes from dict.db and the bundled fonts.",
    );

    section(ui, "Data sources");
    match model {
        Some(m) if !m.sources.is_empty() => {
            for (i, s) in m.sources.iter().enumerate() {
                ui.label(RichText::new(&s.title).strong());
                rows(ui, &format!("source-{i}"), &s.rows);
                ui.add_space(6.0);
            }
            if m.has_wiktionary {
                ui.label(
                    "dict.db is derived from Wiktionary, so a distributed dict.db is licensed \
                     CC BY-SA 4.0 (share-alike).",
                );
            }
        }
        Some(_) => {
            ui.weak("This dict.db records no sources.");
        }
        None => {
            ui.weak("No dictionary is open.");
        }
    }

    if let Some(m) = model {
        section(ui, "Database");
        rows(ui, "db", &m.db_rows);
    }

    section(ui, "Keys");
    egui::Grid::new("keys").num_columns(2).show(ui, |ui| {
        for (k, what) in key_lines(mac) {
            ui.label(RichText::new(k).strong());
            ui.label(what);
            ui.end_row();
        }
    });
    ui.weak(
        "On keyboard layouts where [ and ] need Option (e.g. Latin American), use the \
         Option-arrows or the mouse buttons for back / forward.",
    );

    section(ui, "Fonts");
    ui.label("The bundled fonts and their licenses (click to show the full text):");
    for f in &FONT_LICENSES {
        egui::CollapsingHeader::new(format!("{} — {}", f.font, f.license))
            .id_salt(f.font)
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(f.text).monospace()).wrap());
            });
    }
    egui::CollapsingHeader::new("Font files: provenance (FONTS.md)")
        .id_salt("fonts-md")
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(FONTS_MD).monospace()).wrap());
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_numbers() {
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(951_782_400), "2000-02-29");
        assert_eq!(ymd(1_796_471_229), "2026-12-05");
        assert_eq!(ymd(-86_400), "1969-12-31");
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_607_418), "1,607,418");
        assert_eq!(thousands(-1234), "-1,234");
    }

    /// Every bundled font has its license text, and the texts are real (not empty stubs).
    #[test]
    fn every_font_ships_its_license() {
        assert_eq!(FONT_LICENSES.len(), crate::fonts::FONTS.len());
        for f in &crate::fonts::FONTS {
            let first = f.name.split_whitespace().next().unwrap();
            assert!(
                FONT_LICENSES.iter().any(|l| l.font.starts_with(first)),
                "{}",
                f.name
            );
        }
        for l in &FONT_LICENSES {
            assert!(l.text.len() > 500, "{}", l.font);
        }
        assert!(FONT_LICENSES[2].text.contains("SIL OPEN FONT LICENSE"));
        assert!(
            FONT_LICENSES[3]
                .text
                .contains("Permission is hereby granted")
        );
        assert!(FONTS_MD.contains("pyftsubset"));
    }

    #[test]
    fn model_of_the_fixture_db() {
        let (_d, dict) = crate::test_db::fixture_dict("about-model");
        let m = AboutModel::build(&dict);
        assert!(!m.sources.is_empty(), "{m:?}");
        for s in &m.sources {
            assert!(s.rows.iter().any(|(l, _)| *l == "License"), "{s:?}");
        }
        assert!(m.db_rows.iter().any(|(l, _)| *l == "Entries"), "{m:?}");
        // "Built" once the importer records `built_at`, else the file's mtime.
        assert!(
            m.db_rows
                .iter()
                .any(|(l, _)| *l == "Built" || *l == "File modified"),
            "{m:?}"
        );
        assert!(m.has_wiktionary, "{m:?}");
    }

    #[test]
    fn built_row_prefers_the_meta_key() {
        let mtime = Some(1_796_471_229); // 2026-12-05
        assert_eq!(
            built_row(Some("951782400"), mtime),
            Some(("Built", "2000-02-29".to_owned()))
        );
        for bad in [None, Some(""), Some("yesterday")] {
            assert_eq!(
                built_row(bad, mtime),
                Some(("File modified", "2026-12-05".to_owned())),
                "{bad:?}"
            );
        }
        assert_eq!(built_row(None, None), None);
    }

    #[test]
    fn only_wiktionary_sources_trigger_the_share_alike_note() {
        let source = |id: &str, name: &str| dict_core::SourceInfo {
            id: id.to_owned(),
            fields: [("name".to_owned(), name.to_owned())].into(),
        };
        assert!(is_wiktionary(&source(
            "kaikki-raw",
            "Wiktionary (English edition), extracted by kaikki.org"
        )));
        assert!(is_wiktionary(&source("x", "Wiktionary")));
        assert!(!is_wiktionary(&source("oewn", "Open English WordNet 2025")));
    }

    /// The whole screen lays out headless (with every section open would be slow; closed is
    /// the default).
    #[test]
    fn the_screen_draws() {
        let (_d, dict) = crate::test_db::fixture_dict("about-draw");
        let m = AboutModel::build(&dict);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            ctx.run_ui(egui::RawInput::default(), |ui| show(ui, Some(&m), true))
                .drop_without_applying_deltas();
        }
    }
}
