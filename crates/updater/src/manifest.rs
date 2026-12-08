//! `data/sources.toml` (input) and `manifest.toml` (output) formats.
//!
//! `manifest.toml` is written next to the downloaded files (`data/raw/` for `xtask fetch`, the
//! work dir for [`crate::build_update`]); the importer copies it into `meta` for provenance.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Error, Source, Sources};

/// The filters a `[[source]]` may name.
pub(crate) const KNOWN_FILTERS: [&str; 1] = [crate::filter::KAIKKI_ES_EN];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSources {
    #[serde(rename = "source")]
    sources: Vec<RawSource>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    id: String,
    name: String,
    url: String,
    file: String,
    #[serde(default)]
    filter: Option<String>,
    license: String,
    homepage: String,
    attribution: String,
    used_for: Vec<String>,
}

/// `.part` and `.tmp` names belong to the downloader's and `Manifest::save`'s scratch files
/// (this also covers `manifest.toml.tmp`).
fn has_reserved_suffix(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    lower.ends_with(".part") || lower.ends_with(".tmp")
}

pub(crate) fn parse_sources(text: &str) -> Result<Sources, Error> {
    let raw: RawSources = toml::from_str(text).map_err(|e| Error::Sources(e.to_string()))?;
    let mut sources = Vec::with_capacity(raw.sources.len());
    for s in raw.sources {
        if let Some(f) = s.filter.as_deref()
            && !KNOWN_FILTERS.contains(&f)
        {
            return Err(Error::Sources(format!(
                "unknown filter `{f}` for source `{}`",
                s.id
            )));
        }
        // `file` is joined onto a directory: it must stay inside it.
        if s.file.is_empty()
            || s.file.contains(['/', '\\', ':'])
            || s.file == "."
            || s.file == ".."
            || s.file.eq_ignore_ascii_case("manifest.toml")
            || has_reserved_suffix(&s.file)
        {
            return Err(Error::Sources(format!(
                "source `{}`: `file` must be a plain file name, got `{}`",
                s.id, s.file
            )));
        }
        if sources
            .iter()
            .any(|o: &Source| o.id == s.id || o.file.eq_ignore_ascii_case(&s.file))
        {
            return Err(Error::Sources(format!(
                "duplicate source id or file: `{}`",
                s.id
            )));
        }
        sources.push(Source {
            id: s.id,
            name: s.name,
            url: s.url,
            file: s.file,
            filter: s.filter,
            license: s.license,
            homepage: s.homepage,
            attribution: s.attribution,
            used_for: s.used_for,
        });
    }
    Ok(Sources { sources })
}

/// `manifest.toml`: what was fetched, one `[[file]]` per source.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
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
    pub fn load(path: &Path) -> Result<Self, Error> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| Error::Io {
                path: path.to_owned(),
                source: io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::io(path, e)),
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
    /// The temp file is `<path>.tmp` (`manifest.toml.tmp`); it is removed if the write fails.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let text = toml::to_string_pretty(self).map_err(|e| Error::Io {
            path: path.to_owned(),
            source: io::Error::other(e.to_string()),
        })?;
        let tmp = Self::tmp_path(path);
        let write = || -> io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            // The data must reach the disk before the rename can.
            f.sync_all()
        };
        let res = write()
            .map_err(|e| Error::io(&tmp, e))
            .and_then(|()| fs::rename(&tmp, path).map_err(|e| Error::io(path, e)));
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    /// The temp file [`Manifest::save`] writes first.
    pub fn tmp_path(path: &Path) -> std::path::PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(".tmp");
        name.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch dir removed on drop (also when a test panics).
    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("updater-manifest-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl std::ops::Deref for TestDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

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
    fn embedded_sources_toml_parses() {
        let sources = Sources::embedded();
        let ids: Vec<_> = sources.sources.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["kaikki-raw", "oewn", "moby"]);
        assert_eq!(sources.sources[0].filter.as_deref(), Some("kaikki-es-en"));
        assert_eq!(sources.sources[0].file, "kaikki-es-en.jsonl.gz");
        assert!(sources.sources[1].filter.is_none());
        assert!(sources.sources[2].filter.is_none());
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
        let dir = TestDir::new("roundtrip");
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
        assert!(!Manifest::tmp_path(&path).exists());
    }

    #[test]
    fn tmp_path_appends_to_the_full_name() {
        assert_eq!(
            Manifest::tmp_path(Path::new("d/manifest.toml")),
            Path::new("d/manifest.toml.tmp")
        );
        assert_ne!(
            Manifest::tmp_path(Path::new("a.json")),
            Manifest::tmp_path(Path::new("a.toml"))
        );
    }

    const ONE: &str = r#"
[[source]]
id = "a"
name = "A"
url = "http://x/a"
file = "a.gz"
license = "L"
homepage = "H"
attribution = "T"
used_for = ["x"]
"#;

    #[test]
    fn parse_accepts_minimal_source() {
        let s = Sources::parse(ONE).unwrap();
        assert_eq!(s.sources.len(), 1);
        assert_eq!(s.sources[0].filter, None);
        assert_eq!(s.sources[0].used_for, ["x"]);
    }

    #[test]
    fn parse_rejects_bad_input() {
        let unknown_field = ONE.replace("used_for", "colour = \"red\"\nused_for");
        let unknown_filter = ONE.replace("used_for", "filter = \"nope\"\nused_for");
        let top_level = format!("extra = 1\n{ONE}");
        let path_file = ONE.replace("a.gz", "../a.gz");
        let duplicate = format!("{ONE}{ONE}");
        let missing = ONE.replace("license = \"L\"\n", "");
        for bad in [
            unknown_field,
            unknown_filter,
            top_level,
            path_file,
            duplicate,
            missing,
            "not toml [".to_owned(),
        ] {
            let err = Sources::parse(&bad).unwrap_err();
            assert!(matches!(err, Error::Sources(_)), "{bad}: {err}");
        }
    }

    #[test]
    fn parse_rejects_every_bad_file_name() {
        for file in [
            "",
            ".",
            "..",
            "a/b.gz",
            "a\\b.gz",
            "C:a.gz",
            "manifest.toml",
            "Manifest.TOML",
            "manifest.toml.tmp",
            "a.gz.part",
            "A.GZ.PART",
            "a.tmp",
        ] {
            // Escape for the TOML basic string.
            let text = ONE.replace("a.gz", &file.replace('\\', "\\\\"));
            let err = Sources::parse(&text).unwrap_err();
            assert!(matches!(err, Error::Sources(_)), "{file:?}: {err}");
        }
    }

    #[test]
    fn parse_rejects_duplicates_differing_only_in_case() {
        let second = ONE
            .replace("id = \"a\"", "id = \"b\"")
            .replace("a.gz", "A.GZ");
        let err = Sources::parse(&format!("{ONE}{second}")).unwrap_err();
        assert!(matches!(err, Error::Sources(_)), "{err}");
    }
}
