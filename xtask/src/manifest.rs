//! `data/sources.toml` (input) and `data/raw/manifest.toml` (output) formats.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct Sources {
    #[serde(rename = "source")]
    pub sources: Vec<Source>,
}

/// One `[[source]]`. Fields not needed by fetch (name, license, ...) are still parsed so a
/// typo in `sources.toml` is caught, but only `id`, `url`, `file`, `filter` are used here.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub url: String,
    pub file: String,
    #[serde(default)]
    pub filter: Option<String>,
    pub license: String,
    pub homepage: String,
    pub attribution: String,
    pub used_for: Vec<String>,
}

pub fn load_sources(path: &Path) -> Result<Sources> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    #[serde(default, rename = "file")]
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub id: String,
    /// The source URL, or the local path when fetched with `--input`.
    pub url: String,
    pub file: String,
    pub fetched_at_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// SHA-256 (lowercase hex) and size of the upstream bytes, before any filtering.
    pub upstream_sha256: String,
    pub upstream_bytes: u64,
    /// SHA-256 (lowercase hex) and size of the stored file.
    pub sha256: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_kept: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_errors: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translations_dropped: Option<u64>,
}

impl Manifest {
    /// A missing file is an empty manifest; a corrupt one is an error.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Replace the entry with the same id (keeping its position) or append a new one.
    /// Entries for other ids are untouched.
    pub fn upsert(&mut self, entry: FileEntry) {
        match self.files.iter_mut().find(|f| f.id == entry.id) {
            Some(slot) => *slot = entry,
            None => self.files.push(entry),
        }
    }

    /// Remove the entry with this id. Returns whether there was one.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.files.len();
        self.files.retain(|f| f.id != id);
        self.files.len() != before
    }

    /// Write atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).context("serializing manifest")?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, bytes: u64) -> FileEntry {
        FileEntry {
            id: id.into(),
            url: format!("https://example.com/{id}"),
            file: format!("{id}.gz"),
            fetched_at_unix: 1_700_000_000,
            last_modified: Some("Mon, 01 Jan 2024 00:00:00 GMT".into()),
            upstream_sha256: "ab".repeat(32),
            upstream_bytes: 100,
            sha256: "cd".repeat(32),
            bytes,
            filter: None,
            lines_read: None,
            lines_kept: None,
            parse_errors: None,
            translations_dropped: None,
        }
    }

    #[test]
    fn real_sources_toml_parses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let sources = load_sources(&root.join("data/sources.toml")).unwrap();
        let ids: Vec<_> = sources.sources.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["kaikki-raw", "oewn"]);
        assert_eq!(sources.sources[0].filter.as_deref(), Some("kaikki-es-en"));
        assert_eq!(sources.sources[0].file, "kaikki-es-en.jsonl.gz");
        assert!(sources.sources[1].filter.is_none());
    }

    #[test]
    fn upsert_replaces_in_place_and_keeps_others() {
        let mut m = Manifest::default();
        m.upsert(entry("a", 1));
        m.upsert(entry("b", 2));
        m.upsert(entry("a", 3));
        assert_eq!(m.files.len(), 2);
        assert_eq!(m.files[0].id, "a");
        assert_eq!(m.files[0].bytes, 3);
        assert_eq!(m.files[1], entry("b", 2));
        assert!(m.remove("a"));
        assert!(!m.remove("a"));
        assert_eq!(m.files, [entry("b", 2)]);
    }

    #[test]
    fn save_load_roundtrip_and_missing_file() {
        let dir = std::env::temp_dir().join(format!("xtask-manifest-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("manifest.toml");
        assert_eq!(Manifest::load(&path).unwrap(), Manifest::default());

        let mut filtered = entry("kaikki-raw", 10);
        filtered.filter = Some("kaikki-es-en".into());
        filtered.lines_read = Some(5);
        filtered.lines_kept = Some(2);
        filtered.parse_errors = Some(0);
        filtered.translations_dropped = Some(7);
        let mut plain = entry("oewn", 20);
        plain.last_modified = None;

        let mut m = Manifest::default();
        m.upsert(filtered);
        m.upsert(plain);
        m.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[file]]"));
        assert!(!text.contains("last_modified = \"\""));
        assert_eq!(Manifest::load(&path).unwrap(), m);
        fs::remove_dir_all(&dir).unwrap();
    }
}
