//! Finding `dict.db` (SPEC "Architecture → DB location").
//!
//! Order:
//! 1. the `--db <path>` flag,
//! 2. the `OPENDICT_DB` environment variable,
//! 3. `dict.db` in the platform data dir ([`data_dir`]),
//! 4. `dict.db` next to the executable.
//!
//! An explicit choice is authoritative: if the flag is given, it is the only candidate; if
//! not, a non-empty `OPENDICT_DB` is the only candidate. A typo in an explicit path then
//! shows up as a missing DB instead of silently opening some other DB. Without either, the
//! data dir and then the executable's dir are tried, and the first existing file wins.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The DB file name searched for in the data dir and next to the executable.
pub const DB_FILE_NAME: &str = "dict.db";

/// The environment variable naming the DB path.
pub const DB_ENV_VAR: &str = "OPENDICT_DB";

/// The application name given to `directories::ProjectDirs::from("", "", APP_DIR_NAME)`.
///
/// Data dir per platform:
/// - macOS: `~/Library/Application Support/makis-opendict`
/// - Windows: `%LOCALAPPDATA%\makis-opendict\data` (local, not roaming: the DB is ~0.5 GB)
/// - Linux: `$XDG_DATA_HOME/makis-opendict` (`~/.local/share/makis-opendict`)
///
/// `user.db` (checkpoint 5) should use the same `ProjectDirs` ([`project_dirs`]).
pub const APP_DIR_NAME: &str = "makis-opendict";

/// The app's platform directories, or `None` if the home dir cannot be determined.
pub fn project_dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("", "", APP_DIR_NAME)
}

/// The platform data dir that holds `dict.db` (see [`APP_DIR_NAME`]).
pub fn data_dir() -> Option<PathBuf> {
    project_dirs().map(|d| d.data_local_dir().to_owned())
}

/// Where a [`Candidate`] path came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateSource {
    /// The `--db` command-line flag.
    Flag,
    /// The `OPENDICT_DB` environment variable.
    Env,
    /// The platform data dir.
    DataDir,
    /// The directory of the running executable.
    ExeDir,
}

impl CandidateSource {
    /// Short human description, e.g. for the missing-DB screen.
    pub fn describe(self) -> &'static str {
        match self {
            CandidateSource::Flag => "--db flag",
            CandidateSource::Env => "OPENDICT_DB environment variable",
            CandidateSource::DataDir => "data directory",
            CandidateSource::ExeDir => "next to the executable",
        }
    }
}

/// One path that was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub source: CandidateSource,
    pub path: PathBuf,
    /// Whether a file existed there when checked.
    pub exists: bool,
}

/// The result of [`locate_db`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbLocation {
    /// The DB to open, if one was found.
    pub found: Option<PathBuf>,
    /// Every candidate checked, in order (up to and including the one found).
    pub tried: Vec<Candidate>,
}

/// Finds `dict.db` in the SPEC order (see the module docs).
pub fn locate_db(cli_flag: Option<&Path>) -> DbLocation {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_owned));
    locate_db_in(
        cli_flag,
        std::env::var_os(DB_ENV_VAR),
        data_dir(),
        exe_dir,
        &|p| p.is_file(),
    )
}

/// [`locate_db`] with its inputs made explicit (for tests).
pub(crate) fn locate_db_in(
    cli_flag: Option<&Path>,
    env: Option<OsString>,
    data_dir: Option<PathBuf>,
    exe_dir: Option<PathBuf>,
    is_file: &dyn Fn(&Path) -> bool,
) -> DbLocation {
    let mut candidates: Vec<(CandidateSource, PathBuf)> = Vec::new();
    if let Some(p) = cli_flag {
        candidates.push((CandidateSource::Flag, p.to_owned()));
    } else if let Some(e) = env.filter(|e| !e.is_empty()) {
        candidates.push((CandidateSource::Env, PathBuf::from(e)));
    } else {
        if let Some(d) = data_dir {
            candidates.push((CandidateSource::DataDir, d.join(DB_FILE_NAME)));
        }
        if let Some(d) = exe_dir {
            candidates.push((CandidateSource::ExeDir, d.join(DB_FILE_NAME)));
        }
    }
    let mut tried = Vec::new();
    for (source, path) in candidates {
        let exists = is_file(&path);
        tried.push(Candidate {
            source,
            path: path.clone(),
            exists,
        });
        if exists {
            return DbLocation {
                found: Some(path),
                tried,
            };
        }
    }
    DbLocation { found: None, tried }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        flag: Option<&str>,
        env: Option<&str>,
        existing: &[&str],
    ) -> (Option<PathBuf>, Vec<(CandidateSource, String, bool)>) {
        let loc = locate_db_in(
            flag.map(Path::new),
            env.map(OsString::from),
            Some(PathBuf::from("/data")),
            Some(PathBuf::from("/exe")),
            &|p| existing.iter().any(|e| Path::new(e) == p),
        );
        let tried = loc
            .tried
            .into_iter()
            .map(|c| (c.source, c.path.to_string_lossy().into_owned(), c.exists))
            .collect();
        (loc.found, tried)
    }

    #[test]
    fn flag_is_authoritative() {
        let (found, tried) = run(Some("/x.db"), Some("/env.db"), &["/data/dict.db"]);
        assert_eq!(found, None);
        assert_eq!(tried, [(CandidateSource::Flag, "/x.db".into(), false)]);
        let (found, _) = run(Some("/x.db"), None, &["/x.db"]);
        assert_eq!(found, Some(PathBuf::from("/x.db")));
    }

    #[test]
    fn env_is_authoritative_when_set() {
        let (found, tried) = run(None, Some("/env.db"), &["/data/dict.db"]);
        assert_eq!(found, None);
        assert_eq!(tried, [(CandidateSource::Env, "/env.db".into(), false)]);
        // An empty variable counts as unset.
        let (found, _) = run(None, Some(""), &["/data/dict.db"]);
        assert_eq!(found, Some(PathBuf::from("/data/dict.db")));
    }

    #[test]
    fn data_dir_then_exe_dir() {
        let (found, tried) = run(None, None, &["/exe/dict.db"]);
        assert_eq!(found, Some(PathBuf::from("/exe/dict.db")));
        assert_eq!(
            tried,
            [
                (CandidateSource::DataDir, "/data/dict.db".into(), false),
                (CandidateSource::ExeDir, "/exe/dict.db".into(), true),
            ]
        );
        let (found, tried) = run(None, None, &["/data/dict.db", "/exe/dict.db"]);
        assert_eq!(found, Some(PathBuf::from("/data/dict.db")));
        assert_eq!(tried.len(), 1);
        let (found, tried) = run(None, None, &[]);
        assert_eq!(found, None);
        assert_eq!(tried.len(), 2);
    }

    #[test]
    fn project_dir_name() {
        if let Some(d) = data_dir() {
            assert!(d.to_string_lossy().contains(APP_DIR_NAME), "{d:?}");
        }
    }
}
