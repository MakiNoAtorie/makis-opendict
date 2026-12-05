//! [`Dict`]: an open, read-only `dict.db`, and its [`Meta`] (provenance and stats).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension as _};

use crate::Error;
use crate::schema::{SCHEMA_VERSION, meta_keys};

/// SQLite page cache: about 8 MB (SPEC "Performance targets"). Negative = KiB.
const CACHE_SIZE_KIB: i64 = -8192;
/// Prepared statements kept by `prepare_cached`.
const STATEMENT_CACHE: usize = 32;

/// An open `dict.db`.
///
/// Opened read-only with the URI flag `immutable=1`: SQLite takes no locks and creates no
/// `-wal`/`-shm` files, so the DB can live in a read-only location. The file must therefore
/// not change while it is open (the updater closes the `Dict` before swapping the file).
///
/// `Dict` is `Send` but not `Sync` (it owns one SQLite connection); keep it on one thread or
/// behind a mutex. All queries go through `prepare_cached`.
pub struct Dict {
    conn: Connection,
    path: PathBuf,
    meta: Meta,
}

impl std::fmt::Debug for Dict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dict")
            .field("path", &self.path)
            .field("schema_version", &self.meta.schema_version)
            .finish_non_exhaustive()
    }
}

impl Dict {
    /// Opens `path` read-only and checks `meta.schema_version`.
    ///
    /// Errors: [`Error::DbNotFound`] if there is no file, [`Error::NotADictionary`] if it is
    /// not SQLite or has no schema version, [`Error::IncompatibleSchema`] if the version is not
    /// [`SCHEMA_VERSION`].
    pub fn open(path: impl AsRef<Path>) -> Result<Dict, Error> {
        let path = path.as_ref();
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() => {}
            Ok(_) => {
                return Err(Error::NotADictionary {
                    path: path.to_owned(),
                    reason: "not a regular file".into(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::DbNotFound {
                    path: path.to_owned(),
                });
            }
            // Anything else (e.g. permissions): let SQLite report it.
            Err(_) => {}
        }
        let uri = immutable_uri(path);
        let conn = Connection::open_with_flags(
            &uri,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::from_connection(conn, path)
    }

    /// Applies the pragmas, checks the schema version and reads `meta`.
    pub(crate) fn from_connection(conn: Connection, path: &Path) -> Result<Dict, Error> {
        let not_dict = |reason: String| Error::NotADictionary {
            path: path.to_owned(),
            reason,
        };
        let version: Option<String> = match conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [meta_keys::SCHEMA_VERSION],
                |r| r.get(0),
            )
            .optional()
        {
            Ok(v) => v,
            Err(rusqlite::Error::SqliteFailure(e, msg))
                if matches!(e.code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) =>
            {
                return Err(not_dict(msg.unwrap_or_else(|| e.to_string())));
            }
            Err(rusqlite::Error::SqliteFailure(_, Some(msg))) if msg.contains("no such table") => {
                return Err(not_dict("no meta table".into()));
            }
            Err(e) => return Err(e.into()),
        };
        let version = version.ok_or_else(|| not_dict("no schema_version in meta".into()))?;
        let found: i64 = version
            .trim()
            .parse()
            .map_err(|_| not_dict(format!("schema_version {version:?} is not an integer")))?;
        if found != SCHEMA_VERSION {
            return Err(Error::IncompatibleSchema {
                path: path.to_owned(),
                found,
                expected: SCHEMA_VERSION,
            });
        }
        conn.pragma_update(None, "cache_size", CACHE_SIZE_KIB)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        // `PRAGMA mmap_size = N` returns the new value as a row (none for in-memory DBs).
        let _: Option<i64> = conn
            .query_row("PRAGMA mmap_size = 0", [], |r| r.get(0))
            .optional()?;
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
        let meta = Meta::load(&conn, found)?;
        Ok(Dict {
            conn,
            path: path.to_owned(),
            meta,
        })
    }

    /// The path this DB was opened from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The `meta` table: provenance of each source and import stats (for the About screen).
    pub fn meta(&self) -> &Meta {
        &self.meta
    }

    /// The underlying connection (read-only). For diagnostics and tools; the query API does
    /// not need it.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// `EXPLAIN QUERY PLAN` of each main query of the search API: `(name, plan lines)`.
    /// A debugging helper (`dict-cli plans`); the tests assert that none is a full scan.
    /// The `forms` queries are owned by [`crate::forms`] and are not listed.
    pub fn query_plans(&self) -> Result<Vec<(&'static str, Vec<String>)>, Error> {
        let mut out = Vec::new();
        for (name, sql) in crate::sql::ALL {
            let mut st = self.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
            let n = st.parameter_count();
            let params: Vec<rusqlite::types::Value> = (0..n)
                .map(|_| rusqlite::types::Value::Text("x".into()))
                .collect();
            let lines = st
                .query_map(rusqlite::params_from_iter(params), |r| {
                    r.get::<_, String>(3)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            out.push((*name, lines));
        }
        Ok(out)
    }
}

/// Builds `file:<percent-encoded absolute path>?immutable=1`.
fn immutable_uri(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    uri_from_absolute(abs.as_os_str().as_encoded_bytes())
}

/// [`immutable_uri`] of an already absolute path, as bytes.
fn uri_from_absolute(bytes: &[u8]) -> String {
    uri_from_absolute_for(bytes, cfg!(windows))
}

/// [`uri_from_absolute`] for a given platform family. Only on Windows is `\` a separator
/// (turned into `/`), and are verbatim paths (`\\?\C:\x`, `\\?\UNC\server\share\x`, as
/// returned by `std::fs::canonicalize`) turned back into their plain form first: SQLite's URI
/// parser would otherwise see `?` (percent-encoded) as part of the path and fail to open the
/// file. On Unix a backslash is an ordinary file-name byte and is percent-encoded.
fn uri_from_absolute_for(bytes: &[u8], windows: bool) -> String {
    let unverbatim: Vec<u8>;
    let bytes = if !windows {
        bytes
    } else if let Some(rest) = bytes.strip_prefix(br"\\?\UNC\") {
        unverbatim = [br"\\".as_slice(), rest].concat();
        &unverbatim[..]
    } else if let Some(rest) = bytes
        .strip_prefix(br"\\?\")
        .filter(|r| r.len() >= 2 && r[0].is_ascii_alphabetic() && r[1] == b':')
    {
        rest
    } else {
        bytes
    };
    let sep = |b: Option<&u8>| matches!(b, Some(b'/')) || (windows && matches!(b, Some(b'\\')));
    let mut s = String::with_capacity(bytes.len() + 24);
    s.push_str("file:");
    if sep(bytes.first()) && sep(bytes.get(1)) {
        // UNC (`\\server\share\x`) or `//x`: an empty authority (`file://`) keeps `server`
        // in the path; otherwise SQLite would read it as the URI authority and refuse it.
        s.push_str("//");
    } else if !sep(bytes.first()) {
        // Windows: `C:\x` -> `/C:/x`. A leading slash makes it an absolute URI path.
        s.push('/');
    }
    for &b in bytes {
        match b {
            b'\\' if windows => s.push('/'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                s.push(b as char)
            }
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s.push_str("?immutable=1");
    s
}

/// The `meta` table: `schema_version`, `source.<id>.<field>`, `stats.<name>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    /// `meta.schema_version`.
    pub schema_version: i64,
    rows: BTreeMap<String, String>,
}

impl Meta {
    fn load(conn: &Connection, schema_version: i64) -> Result<Meta, Error> {
        let mut st = conn.prepare("SELECT key, value FROM meta ORDER BY key")?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(Meta {
            schema_version,
            rows,
        })
    }

    /// The raw value of a key.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.rows.get(key).map(String::as_str)
    }

    /// Every row, sorted by key.
    pub fn rows(&self) -> &BTreeMap<String, String> {
        &self.rows
    }

    /// The data sources the DB was built from (`source.<id>.*`), sorted by id.
    pub fn sources(&self) -> Vec<SourceInfo> {
        let mut out: Vec<SourceInfo> = Vec::new();
        for (k, v) in self.rows.range("source.".to_owned()..) {
            let Some(rest) = k.strip_prefix("source.") else {
                break;
            };
            let Some((id, field)) = rest.split_once('.') else {
                continue;
            };
            if out.last().is_none_or(|s| s.id != id) {
                out.push(SourceInfo {
                    id: id.to_owned(),
                    fields: BTreeMap::new(),
                });
            }
            if let Some(s) = out.last_mut() {
                s.fields.insert(field.to_owned(), v.clone());
            }
        }
        out
    }

    /// Import statistics (`stats.<name>`), name without the prefix, sorted by name.
    pub fn stats(&self) -> impl Iterator<Item = (&str, &str)> {
        self.rows
            .range("stats.".to_owned()..)
            .map_while(|(k, v)| Some((k.strip_prefix("stats.")?, v.as_str())))
    }

    /// One statistic as a number, e.g. `stat("entries")`.
    pub fn stat(&self, name: &str) -> Option<i64> {
        self.get(&meta_keys::stat_key(name))?.parse().ok()
    }
}

/// One data source's provenance, from `source.<id>.<field>` rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceInfo {
    /// Source id, e.g. `kaikki-raw` or `oewn`.
    pub id: String,
    /// Every field, e.g. `name`, `license`, `url`, `homepage`, `attribution`, `sha256`,
    /// `fetched_at_unix`, `last_modified`, `status`.
    pub fields: BTreeMap<String, String>,
}

impl SourceInfo {
    /// A field's value.
    pub fn get(&self, field: &str) -> Option<&str> {
        self.fields.get(field).map(String::as_str)
    }
    /// Human name of the source.
    pub fn name(&self) -> Option<&str> {
        self.get("name")
    }
    /// License, e.g. `CC-BY-SA 4.0 + GFDL`.
    pub fn license(&self) -> Option<&str> {
        self.get("license")
    }
    /// Attribution line.
    pub fn attribution(&self) -> Option<&str> {
        self.get("attribution")
    }
    /// Project homepage.
    pub fn homepage(&self) -> Option<&str> {
        self.get("homepage")
    }
    /// Download URL.
    pub fn url(&self) -> Option<&str> {
        self.get("url")
    }
    /// Download time (Unix seconds), from the manifest.
    pub fn fetched_at_unix(&self) -> Option<i64> {
        self.get("fetched_at_unix")?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_escapes_and_is_absolute() {
        let u = immutable_uri(Path::new("/tmp/a b/c?d#e%f/dict.db"));
        assert_eq!(u, "file:/tmp/a%20b/c%3Fd%23e%25f/dict.db?immutable=1");
        let u = immutable_uri(Path::new("/tmp/año.db"));
        assert_eq!(u, "file:/tmp/a%C3%B1o.db?immutable=1");
        assert_eq!(
            uri_from_absolute_for(br"C:\Users\me\dict.db", true),
            "file:/C:/Users/me/dict.db?immutable=1"
        );
        assert_eq!(
            uri_from_absolute_for(br"\\server\share\dict.db", true),
            "file:////server/share/dict.db?immutable=1"
        );
        assert_eq!(
            uri_from_absolute_for(b"//net/dict.db", true),
            "file:////net/dict.db?immutable=1"
        );
        // Verbatim paths lose their `\\?\` prefix.
        assert_eq!(
            uri_from_absolute_for(br"\\?\C:\Users\me\dict.db", true),
            "file:/C:/Users/me/dict.db?immutable=1"
        );
        assert_eq!(
            uri_from_absolute_for(br"\\?\UNC\server\share\dict.db", true),
            "file:////server/share/dict.db?immutable=1"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_backslash_is_percent_encoded() {
        assert_eq!(
            uri_from_absolute(br"/tmp/a\b/dict.db"),
            "file:/tmp/a%5Cb/dict.db?immutable=1"
        );
        assert_eq!(
            uri_from_absolute_for(br"/tmp/\\?\C:\x", false),
            "file:/tmp/%5C%5C%3F%5CC:%5Cx?immutable=1"
        );
        let rel = immutable_uri(Path::new("dict.db"));
        assert!(rel.starts_with("file:/") && rel.ends_with("/dict.db?immutable=1"));
    }

    #[test]
    fn meta_sources_and_stats() {
        let rows: BTreeMap<String, String> = [
            ("schema_version", "1"),
            ("source.kaikki-raw.license", "CC-BY-SA 4.0 + GFDL"),
            ("source.kaikki-raw.name", "Wiktionary"),
            ("source.oewn.license", "CC-BY 4.0"),
            ("source.oewn.fetched_at_unix", "1700000000"),
            ("stats.entries", "68"),
            ("stats.forms", "82"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let m = Meta {
            schema_version: 1,
            rows,
        };
        let s = m.sources();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].id, "kaikki-raw");
        assert_eq!(s[0].name(), Some("Wiktionary"));
        assert_eq!(s[1].license(), Some("CC-BY 4.0"));
        assert_eq!(s[1].fetched_at_unix(), Some(1_700_000_000));
        assert_eq!(
            m.stats().collect::<Vec<_>>(),
            [("entries", "68"), ("forms", "82")]
        );
        assert_eq!(m.stat("entries"), Some(68));
    }
}
