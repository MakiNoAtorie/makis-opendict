//! Source metadata for `meta`: the embedded `data/sources.toml` (the single source of truth,
//! needed offline by the app) and the optional `data_dir/manifest.toml` written by
//! `xtask fetch`.

use std::path::Path;

use serde::Deserialize;

use crate::Error;

/// `data/sources.toml`, embedded at build time.
pub const SOURCES_TOML: &str = include_str!("../../../data/sources.toml");

/// Id of the kaikki raw-dump source in `sources.toml`.
pub const KAIKKI_ID: &str = "kaikki-raw";

/// Id of the Open English WordNet source in `sources.toml`.
pub const OEWN_ID: &str = "oewn";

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
pub fn source_meta(data_dir: &Path, used: &[Source]) -> Result<Vec<(String, String)>, Error> {
    let manifest = load_manifest(&data_dir.join("manifest.toml"))?;
    let mut rows = Vec::new();
    for s in used {
        for f in SOURCE_FIELDS {
            if let Some(v) = s.fields.get(f) {
                rows.push((key(&s.id, f), value_to_string(v)));
            }
        }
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
}
