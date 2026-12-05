//! Persisted settings (eframe `persistence`): the last direction and the font. Window size
//! and position are persisted by eframe itself.

use dict_core::Direction;
use serde::{Deserialize, Serialize};

use crate::fonts;

/// The eframe storage key.
pub const KEY: &str = "settings";

/// Stored as plain strings, so a renamed or removed value falls back to the default instead
/// of failing the whole load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// [`Direction::as_str`]: `es-en`, `en-es` or `syn`.
    pub direction: String,
    /// [`fonts::Font::key`].
    pub font: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            direction: Direction::default().as_str().to_owned(),
            font: fonts::DEFAULT_FONT.to_owned(),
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

    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        storage
            .and_then(|s| eframe::get_value(s, KEY))
            .unwrap_or_default()
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, KEY, self);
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
        s.save(&mut st);
        let back = Settings::load(Some(&st));
        assert_eq!(back, s);
        assert_eq!(back.direction(), Direction::Synonyms);
        assert_eq!(back.font().key, "cozette");
    }

    #[test]
    fn unknown_or_garbled_values_fall_back() {
        let mut st = MemStorage::default();
        eframe::Storage::set_string(
            &mut st,
            KEY,
            "(direction: \"klingon\", font: \"comic-sans\")".into(),
        );
        let s = Settings::load(Some(&st));
        assert_eq!(s.direction(), Direction::EsEn);
        assert_eq!(s.font().key, fonts::DEFAULT_FONT);
        // A missing field takes its default; garbage gives the defaults.
        eframe::Storage::set_string(&mut st, KEY, "(direction: \"en-es\")".into());
        assert_eq!(Settings::load(Some(&st)).direction(), Direction::EnEs);
        assert_eq!(Settings::load(Some(&st)).font, fonts::DEFAULT_FONT);
        eframe::Storage::set_string(&mut st, KEY, "not ron".into());
        assert_eq!(Settings::load(Some(&st)), Settings::default());
    }
}
