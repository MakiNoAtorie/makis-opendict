//! Finding `dict.db` (SPEC "Architecture → DB location").
//!
//! Order:
//! 1. the `--db <path>` flag,
//! 2. the `OPENDICT_DB` environment variable,
//! 3. `dict.db` in the platform data dir ([`data_dir`]),
//! 4. `dict.db` next to the executable,
//! 5. if the executable sits in a macOS bundle (`X.app/Contents/MacOS/<exe>`), `dict.db` in the
//!    folder that contains the `.app`.
//!
//! The bundle check ([`app_bundle_parent`]) looks only at the shape of the executable's path,
//! with no `cfg(target_os)`: it adds nothing for any path that is not a bundle path, and it
//! can be tested on every OS.
//!
//! An explicit choice is authoritative: if the flag is given, it is the only candidate; if
//! not, a non-empty `OPENDICT_DB` is the only candidate. A typo in an explicit path then
//! shows up as a missing DB instead of silently opening some other DB. Without either, the
//! data dir, the executable's dir and the bundle's parent are tried in that order, and the
//! first existing file wins.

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
    /// The folder that contains the running `.app` bundle (macOS).
    AppBundleDir,
}

impl CandidateSource {
    /// Short human description, e.g. for the missing-DB screen.
    pub fn describe(self) -> &'static str {
        match self {
            CandidateSource::Flag => "--db flag",
            CandidateSource::Env => "OPENDICT_DB environment variable",
            CandidateSource::DataDir => "data directory",
            CandidateSource::ExeDir => "next to the executable",
            CandidateSource::AppBundleDir => "next to the .app bundle",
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
    locate_db_in(
        cli_flag,
        std::env::var_os(DB_ENV_VAR),
        data_dir(),
        std::env::current_exe().ok(),
        &|p| p.is_file(),
    )
}

/// For an executable at `<dir>/X.app/Contents/MacOS/<exe>`, returns `<dir>`: the folder that
/// contains the bundle. `None` for any other path (the `.app` must be exactly two levels
/// above the executable's directory, through `Contents/MacOS`).
pub(crate) fn app_bundle_parent(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let is_app = app
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && app.file_stem().is_some();
    if macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && is_app {
        app.parent().map(Path::to_owned)
    } else {
        None
    }
}

/// [`locate_db`] with its inputs made explicit (for tests). `exe` is the executable's path.
pub(crate) fn locate_db_in(
    cli_flag: Option<&Path>,
    env: Option<OsString>,
    data_dir: Option<PathBuf>,
    exe: Option<PathBuf>,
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
        if let Some(exe) = exe {
            if let Some(d) = exe.parent() {
                candidates.push((CandidateSource::ExeDir, d.join(DB_FILE_NAME)));
            }
            if let Some(d) = app_bundle_parent(&exe) {
                candidates.push((CandidateSource::AppBundleDir, d.join(DB_FILE_NAME)));
            }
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
        run_exe(flag, env, "/exe/prog", existing)
    }

    fn run_exe(
        flag: Option<&str>,
        env: Option<&str>,
        exe: &str,
        existing: &[&str],
    ) -> (Option<PathBuf>, Vec<(CandidateSource, String, bool)>) {
        let loc = locate_db_in(
            flag.map(Path::new),
            env.map(OsString::from),
            Some(PathBuf::from("/data")),
            Some(PathBuf::from(exe)),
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
    fn bundle_parent_detection() {
        let p = |s: &str| app_bundle_parent(Path::new(s));
        assert_eq!(
            p("/Applications/Maki.app/Contents/MacOS/makis-opendict"),
            Some(PathBuf::from("/Applications"))
        );
        assert_eq!(
            p("/Users/me/My Dict/Maki's Dict.app/Contents/MacOS/the app"),
            Some(PathBuf::from("/Users/me/My Dict"))
        );
        assert_eq!(p("/Maki.app/Contents/MacOS/x"), Some(PathBuf::from("/")));
        // Not a bundle.
        assert_eq!(p("/usr/local/bin/makis-opendict"), None);
        assert_eq!(p("/target/release/app"), None);
        assert_eq!(p("makis-opendict"), None);
        // `.app` not directly above `Contents/MacOS`.
        assert_eq!(p("/Maki.app/Contents/Resources/x"), None);
        assert_eq!(p("/Maki.app/MacOS/x"), None);
        assert_eq!(p("/Maki.app/Contents/MacOS/sub/x"), None);
        assert_eq!(p("/Maki.app/Other/Contents/MacOS/x"), None);
        assert_eq!(p("/Maki/Contents/MacOS/x"), None);
        assert_eq!(p("/.app/Contents/MacOS/x"), None);
    }

    #[test]
    fn bundle_dir_is_tried_after_exe_dir() {
        let exe = "/Apps/My Dict.app/Contents/MacOS/prog";
        let (found, tried) = run_exe(None, None, exe, &["/Apps/dict.db"]);
        assert_eq!(found, Some(PathBuf::from("/Apps/dict.db")));
        assert_eq!(
            tried,
            [
                (CandidateSource::DataDir, "/data/dict.db".into(), false),
                (
                    CandidateSource::ExeDir,
                    "/Apps/My Dict.app/Contents/MacOS/dict.db".into(),
                    false
                ),
                (CandidateSource::AppBundleDir, "/Apps/dict.db".into(), true),
            ]
        );
        // Next to the executable still wins over the bundle's parent.
        let (found, tried) = run_exe(
            None,
            None,
            exe,
            &["/Apps/My Dict.app/Contents/MacOS/dict.db", "/Apps/dict.db"],
        );
        assert_eq!(
            found,
            Some(PathBuf::from("/Apps/My Dict.app/Contents/MacOS/dict.db"))
        );
        assert_eq!(tried.len(), 2);
        // Explicit choices stay authoritative, even inside a bundle.
        let (found, tried) = run_exe(Some("/x.db"), None, exe, &["/Apps/dict.db"]);
        assert_eq!(found, None);
        assert_eq!(tried.len(), 1);
        // A plain path adds no bundle candidate.
        assert_eq!(run(None, None, &[]).1.len(), 2);
    }

    #[test]
    fn project_dir_name() {
        if let Some(d) = data_dir() {
            assert!(d.to_string_lossy().contains(APP_DIR_NAME), "{d:?}");
        }
    }
}
