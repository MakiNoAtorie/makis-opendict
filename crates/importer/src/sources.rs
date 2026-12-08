//! Source metadata for `meta`: the embedded `data/sources.toml` (the single source of truth,
//! needed offline by the app) and the optional `data_dir/manifest.toml` written by
//! `xtask fetch`.

use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;

use crate::Error;

/// `data/sources.toml`, embedded at build time.
pub const SOURCES_TOML: &str = include_str!("../../../data/sources.toml");

/// Id of the kaikki raw-dump source in `sources.toml`.
pub const KAIKKI_ID: &str = "kaikki-raw";

/// Id of the Open English WordNet source in `sources.toml`.
pub const OEWN_ID: &str = "oewn";

/// Id of the Moby Thesaurus source in `sources.toml`.
pub const MOBY_ID: &str = "moby";

/// The `sources.toml` fields copied into `meta` as `source.<id>.<field>`.
const SOURCE_FIELDS: [&str; 5] = ["name", "url", "license", "homepage", "attribution"];

#[derive(Debug, Deserialize)]
struct SourcesFile {
    source: Vec<toml::Table>,
}

/// One `[[source]]` entry: its id, the file it is stored as, and all its fields.
#[derive(Debug, Clone)]
pub struct Source {
    pub id: String,
    pub file: String,
    fields: toml::Table,
}

/// Parses the embedded `sources.toml`.
pub fn sources() -> Vec<Source> {
    let parsed: SourcesFile =
        toml::from_str(SOURCES_TOML).expect("embedded data/sources.toml is valid");
    parsed
        .source
        .into_iter()
        .map(|t| Source {
            id: t["id"].as_str().expect("source.id").to_owned(),
            file: t["file"].as_str().expect("source.file").to_owned(),
            fields: t,
        })
        .collect()
}

/// The source with this id. Panics if the embedded file lacks it (a build-time invariant).
pub fn source(id: &str) -> Source {
    sources()
        .into_iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("source {id} in data/sources.toml"))
}

fn value_to_string(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => s.clone(),
        toml::Value::Array(a) => a.iter().map(value_to_string).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

/// `meta` rows for the sources this import used: the `sources.toml` fields and, for each,
/// every field of its `manifest.toml` entry (`source.<id>.<field>`; the manifest's `url`
/// becomes `fetched_url`). A missing manifest, or a
/// source absent from it, is recorded as `source.<id>.manifest = missing`.
///
/// A manifest field whose key is already taken (a `sources.toml` field such as `license`,
/// `manifest`, or `fetched_url` next to `url`) is an [`Error::Manifest`]: `meta.key` is the
/// primary key, so it would otherwise fail the INSERT at the end of the import. The caller
/// runs this before the long pass, so a bad manifest fails fast.
pub fn source_meta(data_dir: &Path, used: &[Source]) -> Result<Vec<(String, String)>, Error> {
    let path = data_dir.join("manifest.toml");
    let manifest = load_manifest(&path)?;
    let mut rows = Vec::new();
    for s in used {
        let mut taken: BTreeSet<String> = BTreeSet::new();
        for f in SOURCE_FIELDS {
            if let Some(v) = s.fields.get(f) {
                taken.insert(f.to_owned());
                rows.push((key(&s.id, f), value_to_string(v)));
            }
        }
        taken.insert("manifest".to_owned());
        let entry = manifest
            .iter()
            .find(|t| t.get("id").and_then(toml::Value::as_str) == Some(&s.id));
        match entry {
            Some(t) => {
                rows.push((key(&s.id, "manifest"), "present".into()));
                for (k, v) in t {
                    // `url` would collide with the sources.toml field: the manifest's is what
                    // was actually fetched (a local path for `fetch --input`).
                    let field = match k.as_str() {
                        "id" => continue,
                        "url" => "fetched_url",
                        k => k,
                    };
                    if !taken.insert(field.to_owned()) {
                        return Err(Error::Manifest {
                            path,
                            message: format!(
                                "[[file]] id = \"{}\": field `{k}` would overwrite meta key `{}`",
                                s.id,
                                key(&s.id, field)
                            ),
                        });
                    }
                    rows.push((key(&s.id, field), value_to_string(v)));
                }
            }
            None => rows.push((key(&s.id, "manifest"), "missing".into())),
        }
    }
    Ok(rows)
}

fn key(id: &str, field: &str) -> String {
    dict_core::meta_keys::source_key(id, field)
}

#[derive(Debug, Default, Deserialize)]
struct Manifest {
    #[serde(default)]
    file: Vec<toml::Table>,
}

fn load_manifest(path: &Path) -> Result<Vec<toml::Table>, Error> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::io(path, e)),
    };
    let m: Manifest = toml::from_str(&text).map_err(|e| Error::Manifest {
        path: path.to_owned(),
        message: e.to_string(),
    })?;
    Ok(m.file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_sources_parse() {
        let all = sources();
        assert!(all.iter().any(|s| s.id == KAIKKI_ID));
        assert_eq!(source(KAIKKI_ID).file, "kaikki-es-en.jsonl.gz");
        assert_eq!(source(OEWN_ID).file, "english-wordnet-2025.xml.gz");
    }

    /// A scratch data dir, removed on drop.
    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(name: &str, manifest: &str) -> Self {
            let p = std::env::temp_dir()
                .join(format!("importer-sources-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("manifest.toml"), manifest).unwrap();
            Self(p)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn manifest_fields_are_prefixed_and_url_renamed() {
        let d = Dir::new(
            "ok",
            "[[file]]\nid = \"oewn\"\nurl = \"/x\"\nsha256 = \"ab\"\n",
        );
        let rows = source_meta(&d.0, &[source(OEWN_ID)]).unwrap();
        let get = |k: &str| rows.iter().find(|r| r.0 == k).map(|r| r.1.as_str());
        assert_eq!(get("source.oewn.fetched_url"), Some("/x"));
        assert_eq!(get("source.oewn.sha256"), Some("ab"));
        assert_eq!(get("source.oewn.manifest"), Some("present"));
        assert!(get("source.oewn.url").unwrap().starts_with("https://"));
        let mut keys: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        keys.sort_unstable();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n, "duplicate keys");
    }

    #[test]
    fn colliding_manifest_fields_are_rejected() {
        for field in ["license", "name", "manifest", "fetched_url"] {
            let d = Dir::new(
                field,
                &format!("[[file]]\nid = \"oewn\"\nurl = \"/x\"\n{field} = \"v\"\n"),
            );
            let r = source_meta(&d.0, &[source(OEWN_ID)]);
            assert!(
                matches!(&r, Err(Error::Manifest { message, .. }) if message.contains(field)),
                "{field}: {r:?}"
            );
        }
        // Fields sources.toml has but does not copy into meta (`file`, `used_for`) are fine.
        let d = Dir::new("file", "[[file]]\nid = \"oewn\"\nfile = \"f.gz\"\n");
        assert!(source_meta(&d.0, &[source(OEWN_ID)]).is_ok());
    }
}
