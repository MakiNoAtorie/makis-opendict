//! Persisted settings (eframe `persistence`): the last direction, the font, the text size,
//! the theme and the global hotkey. Window size and position are persisted by eframe itself.
//!
//! Where eframe keeps its state ([`StateDir`]): `OPENDICT_STATE_DIR=<dir>` redirects it to
//! `<dir>/app.ron`; `OPENDICT_STATE_DIR=none` (or empty) turns persistence off. Bench mode
//! (`OPENDICT_BENCH=1`) never reads or writes the user's real state, with or without it.

use std::ffi::OsString;
use std::path::PathBuf;

use dict_core::Direction;
use serde::{Deserialize, Serialize};

use crate::fonts;
use crate::hotkey::{Hotkey, default_hotkey};
use crate::theme::ThemeChoice;

/// The eframe storage key.
pub const KEY: &str = "settings";

/// Stored as plain strings, so a renamed or removed value falls back to the default instead
/// of failing the whole load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// [`Direction::as_str`]: `es-en`, `en-es` or `syn`.
    pub direction: String,
    /// [`fonts::Font::key`].
    pub font: String,
    /// The wanted body text size in points; each font snaps it to one of its steps
    /// ([`fonts::Font::sizes`]).
    pub text_size: f32,
    /// [`ThemeChoice::as_str`]: `system`, `light` or `dark`.
    pub theme: String,
    /// The global "show the app" hotkey ([`Hotkey`]'s string form). Empty means the platform
    /// default ([`default_hotkey`]), so users who never changed it follow the default.
    pub hotkey: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            direction: Direction::default().as_str().to_owned(),
            font: fonts::DEFAULT_FONT.to_owned(),
            text_size: fonts::DEFAULT_TEXT_SIZE,
            theme: ThemeChoice::default().as_str().to_owned(),
            hotkey: String::new(),
        }
    }
}

impl Settings {
    /// The stored direction, or the default if it is unknown.
    pub fn direction(&self) -> Direction {
        self.direction.parse().unwrap_or_default()
    }

    pub fn set_direction(&mut self, d: Direction) {
        self.direction = d.as_str().to_owned();
    }

    /// The stored font (the default font if the key is unknown).
    pub fn font(&self) -> &'static fonts::Font {
        fonts::by_key(&self.font)
    }

    /// The wanted text size, or the default if the stored one is not a sane number.
    pub fn text_size(&self) -> f32 {
        if self.text_size.is_finite() && (4.0..=200.0).contains(&self.text_size) {
            self.text_size
        } else {
            fonts::DEFAULT_TEXT_SIZE
        }
    }

    /// The stored theme (System if unknown).
    pub fn theme(&self) -> ThemeChoice {
        self.theme.parse().unwrap_or_default()
    }

    pub fn set_theme(&mut self, t: ThemeChoice) {
        self.theme = t.as_str().to_owned();
    }

    /// The stored hotkey; the platform default if empty or unparsable.
    pub fn hotkey(&self) -> Hotkey {
        self.hotkey.parse().unwrap_or_else(|_| default_hotkey())
    }

    /// Stores `h`; the platform default is stored as "" (see [`Self::hotkey`]).
    pub fn set_hotkey(&mut self, h: &Hotkey) {
        self.hotkey = if *h == default_hotkey() {
            String::new()
        } else {
            h.to_string()
        };
    }

    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        storage
            .and_then(|s| eframe::get_value(s, KEY))
            .unwrap_or_default()
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, KEY, self);
    }
}

/// Where eframe's state file (`app.ron`: settings, window geometry, egui memory) lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateDir {
    /// eframe's platform default (macOS: `~/Library/Application Support/makis-opendict`).
    Default,
    /// `OPENDICT_STATE_DIR=<dir>`: `<dir>/app.ron`, read and written.
    Dir(PathBuf),
    /// Nothing is read or written.
    Off,
}

impl StateDir {
    /// From the value of `OPENDICT_STATE_DIR` (`None`: unset). Bench runs never use the
    /// default location: without a dir they run with persistence off.
    pub fn from_env(value: Option<OsString>, bench: bool) -> Self {
        match value {
            Some(v) if v.is_empty() || v == "none" => StateDir::Off,
            Some(v) => StateDir::Dir(PathBuf::from(v)),
            None if bench => StateDir::Off,
            None => StateDir::Default,
        }
    }

    /// The value for `NativeOptions::persistence_path` (eframe 0.38 treats it as the state
    /// *file*). `Off` points at a file that does not exist; since the app then writes
    /// nothing to its storage (see [`Self::persists`]), eframe never creates it.
    pub fn persistence_path(&self) -> Option<PathBuf> {
        match self {
            StateDir::Default => None,
            StateDir::Dir(d) => Some(d.join("app.ron")),
            StateDir::Off => Some(
                std::env::temp_dir()
                    .join("makis-opendict-no-state")
                    .join(format!("{}.ron", std::process::id())),
            ),
        }
    }

    /// Whether anything is written: window geometry, egui memory and the settings.
    pub fn persists(&self) -> bool {
        !matches!(self, StateDir::Off)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct MemStorage(HashMap<String, String>);

    impl eframe::Storage for MemStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn round_trip_through_eframe_storage() {
        let mut st = MemStorage::default();
        assert_eq!(Settings::load(Some(&st)), Settings::default());
        assert_eq!(Settings::load(None), Settings::default());
        let mut s = Settings::default();
        s.set_direction(Direction::Synonyms);
        s.font = "cozette".into();
        s.text_size = 26.0;
        s.set_theme(ThemeChoice::Dark);
        s.hotkey = "Ctrl+Shift+F5".into();
        s.save(&mut st);
        let back = Settings::load(Some(&st));
        assert_eq!(back, s);
        assert_eq!(back.direction(), Direction::Synonyms);
        assert_eq!(back.font().key, "cozette");
        assert_eq!(back.text_size(), 26.0);
        assert_eq!(back.theme(), ThemeChoice::Dark);
        assert_eq!(back.hotkey, "Ctrl+Shift+F5");
    }

    #[test]
    fn unknown_or_garbled_values_fall_back() {
        let mut st = MemStorage::default();
        eframe::Storage::set_string(
            &mut st,
            KEY,
            "(direction: \"klingon\", font: \"comic-sans\", theme: \"plaid\", text_size: -3.0)"
                .into(),
        );
        let s = Settings::load(Some(&st));
        assert_eq!(s.direction(), Direction::Synonyms);
        assert_eq!(s.font().key, fonts::DEFAULT_FONT);
        assert_eq!(s.theme(), ThemeChoice::System);
        assert_eq!(s.text_size(), fonts::DEFAULT_TEXT_SIZE);
        // A missing field takes its default (settings from CP5 have no theme, size, hotkey);
        // garbage gives the defaults.
        eframe::Storage::set_string(&mut st, KEY, "(direction: \"en-es\")".into());
        let s = Settings::load(Some(&st));
        assert_eq!(s.direction(), Direction::EnEs);
        assert_eq!(s.font, fonts::DEFAULT_FONT);
        assert_eq!(s.text_size, fonts::DEFAULT_TEXT_SIZE);
        assert_eq!((s.theme(), s.hotkey.as_str()), (ThemeChoice::System, ""));
        eframe::Storage::set_string(&mut st, KEY, "not ron".into());
        assert_eq!(Settings::load(Some(&st)), Settings::default());
    }

    #[test]
    fn hotkey_falls_back_to_the_default() {
        let mut s = Settings::default();
        assert_eq!(s.hotkey(), default_hotkey());
        s.hotkey = "nonsense".into();
        assert_eq!(s.hotkey(), default_hotkey());
        let h: Hotkey = "Ctrl+Shift+F5".parse().unwrap();
        s.set_hotkey(&h);
        assert_eq!(s.hotkey(), h);
        s.set_hotkey(&default_hotkey());
        assert_eq!(s.hotkey, "");
    }

    #[test]
    fn state_dir_from_env() {
        use StateDir::*;
        let v = |s: &str| Some(OsString::from(s));
        assert_eq!(StateDir::from_env(None, false), Default);
        assert_eq!(StateDir::from_env(None, true), Off);
        assert_eq!(StateDir::from_env(v("none"), false), Off);
        assert_eq!(StateDir::from_env(v(""), false), Off);
        assert_eq!(
            StateDir::from_env(v("/tmp/x"), true),
            Dir(PathBuf::from("/tmp/x"))
        );
        assert_eq!(Default.persistence_path(), None);
        assert_eq!(
            Dir(PathBuf::from("/tmp/x")).persistence_path(),
            Some(PathBuf::from("/tmp/x/app.ron"))
        );
        let off = Off.persistence_path().unwrap();
        assert!(off.starts_with(std::env::temp_dir()) && !off.exists());
        assert!(!Off.persists() && Default.persists());
    }
}
