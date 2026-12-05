//! Finding `dict.db` (SPEC "Architecture → DB location").
//!
//! Order:
//! 1. the `--db <path>` flag,
//! 2. the `OPENDICT_DB` environment variable,
//! 3. `dict.db` in the platform data dir ([`data_dir`]),
//! 4. if the executable sits in a macOS bundle (`X.app/Contents/MacOS/<exe>`), the copy bundled
//!    inside the app: `X.app/Contents/Resources/dict.db`,
//! 5. `dict.db` next to the executable,
//! 6. if the executable sits in a macOS bundle, `dict.db` in the folder that contains the
//!    `.app`.
//!
//! The data dir comes before the bundled copy, so a database downloaded by the in-app update
//! replaces the bundled one on the next start. The bundled copy is only read (the DB is
//! opened read-only and `immutable`), so a read-only `.app` is fine.
//!
//! The bundle checks ([`app_bundle_dir`], [`app_bundle_parent`]) look only at the shape of the
//! executable's path, with no `cfg(target_os)`: they add nothing for any path that is not a
//! bundle path, and they can be tested on every OS.
//!
//! An explicit choice is authoritative: if the flag is given, it is the only candidate; if
//! not, a non-empty `OPENDICT_DB` is the only candidate. A typo in an explicit path then
//! shows up as a missing DB instead of silently opening some other DB. Without either, the
//! data dir, the bundled copy, the executable's dir and the bundle's parent are tried in that
//! order, and the first existing file wins.
//!
//! A symlink to the bundle's executable (e.g. from `/usr/local/bin`) is resolved first, so the
//! bundle is found from it too ([`search_exe`]).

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
    /// The copy inside the running `.app` bundle, `Contents/Resources/dict.db` (macOS).
    Bundled,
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
            CandidateSource::Bundled => "inside the app (bundled)",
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
        std::env::current_exe()
            .ok()
            .map(|e| search_exe(e, &|p| p.canonicalize().ok())),
        &|p| p.is_file(),
    )
}

/// The executable path to search from. On macOS `current_exe` is the path the program was
/// started by, so a symlink to the app's executable (`/usr/local/bin/x` ->
/// `X.app/Contents/MacOS/x`) would hide the bundle: if `exe` is not a bundle path but its
/// resolved path (`resolve`) is, the resolved path is used. Otherwise `exe` is kept as given.
pub(crate) fn search_exe(exe: PathBuf, resolve: &dyn Fn(&Path) -> Option<PathBuf>) -> PathBuf {
    if app_bundle_dir(&exe).is_some() {
        return exe;
    }
    match resolve(&exe) {
        Some(r) if app_bundle_dir(&r).is_some() => r,
        _ => exe,
    }
}

/// For an executable at `<dir>/X.app/Contents/MacOS/<exe>`, returns `<dir>/X.app`. `None` for
/// any other path (the `.app` must be exactly two levels above the executable's directory,
/// through `Contents/MacOS`).
pub(crate) fn app_bundle_dir(exe: &Path) -> Option<&Path> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let is_app = app
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && app.file_stem().is_some();
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && is_app).then_some(app)
}

/// For an executable at `<dir>/X.app/Contents/MacOS/<exe>`, returns `<dir>`: the folder that
/// contains the bundle. `None` for any other path.
pub(crate) fn app_bundle_parent(exe: &Path) -> Option<PathBuf> {
    app_bundle_dir(exe)?.parent().map(Path::to_owned)
}

/// For an executable inside a bundle, the bundled DB: `X.app/Contents/Resources/dict.db`.
pub(crate) fn bundled_db_path(exe: &Path) -> Option<PathBuf> {
    Some(
        app_bundle_dir(exe)?
            .join("Contents")
            .join("Resources")
            .join(DB_FILE_NAME),
    )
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
            if let Some(p) = bundled_db_path(&exe) {
                candidates.push((CandidateSource::Bundled, p));
            }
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
    fn bundle_paths() {
        let exe = Path::new("/Apps/My Dict.app/Contents/MacOS/prog");
        assert_eq!(app_bundle_dir(exe), Some(Path::new("/Apps/My Dict.app")));
        assert_eq!(
            bundled_db_path(exe),
            Some(PathBuf::from(
                "/Apps/My Dict.app/Contents/Resources/dict.db"
            ))
        );
        assert_eq!(bundled_db_path(Path::new("/usr/bin/prog")), None);
        assert_eq!(
            bundled_db_path(Path::new("/Maki.app/Contents/Resources/x")),
            None
        );
    }

    #[test]
    fn bundled_copy_is_between_data_dir_and_exe_dir() {
        let exe = "/Apps/My Dict.app/Contents/MacOS/prog";
        let bundled = "/Apps/My Dict.app/Contents/Resources/dict.db";
        let exe_dir = "/Apps/My Dict.app/Contents/MacOS/dict.db";
        // Nothing exists: all four places are listed, in order.
        let (found, tried) = run_exe(None, None, exe, &[]);
        assert_eq!(found, None);
        assert_eq!(
            tried,
            [
                (CandidateSource::DataDir, "/data/dict.db".into(), false),
                (CandidateSource::Bundled, bundled.into(), false),
                (CandidateSource::ExeDir, exe_dir.into(), false),
                (CandidateSource::AppBundleDir, "/Apps/dict.db".into(), false),
            ]
        );
        // Bundled copy present: it is found, and the search stops there.
        let (found, tried) = run_exe(None, None, exe, &[bundled, exe_dir, "/Apps/dict.db"]);
        assert_eq!(found, Some(PathBuf::from(bundled)));
        assert_eq!(tried.len(), 2);
        assert!(tried[1].2);
        // Bundled copy absent: falls through to the executable's dir, then the .app's folder.
        let (found, _) = run_exe(None, None, exe, &[exe_dir, "/Apps/dict.db"]);
        assert_eq!(found, Some(PathBuf::from(exe_dir)));
        let (found, tried) = run_exe(None, None, exe, &["/Apps/dict.db"]);
        assert_eq!(found, Some(PathBuf::from("/Apps/dict.db")));
        assert_eq!(tried.len(), 4);
        // The data dir wins over the bundled copy (an in-app update replaces it).
        let (found, tried) = run_exe(None, None, exe, &["/data/dict.db", bundled]);
        assert_eq!(found, Some(PathBuf::from("/data/dict.db")));
        assert_eq!(tried.len(), 1);
        // Explicit choices stay authoritative, even inside a bundle.
        let (found, tried) = run_exe(Some("/x.db"), None, exe, &[bundled, "/Apps/dict.db"]);
        assert_eq!(found, None);
        assert_eq!(tried, [(CandidateSource::Flag, "/x.db".into(), false)]);
        let (found, tried) = run_exe(None, Some("/env.db"), exe, &[bundled]);
        assert_eq!(found, None);
        assert_eq!(tried, [(CandidateSource::Env, "/env.db".into(), false)]);
        // A plain path adds no bundle candidates.
        assert_eq!(run(None, None, &[]).1.len(), 2);
    }

    #[test]
    fn symlinked_executable_resolves_to_its_bundle() {
        let bundle_exe = PathBuf::from("/Applications/X.app/Contents/MacOS/x");
        let link = PathBuf::from("/usr/local/bin/x");
        let to_bundle = |_: &Path| Some(bundle_exe.clone());
        // A symlink into a bundle: the bundle's path is used.
        assert_eq!(search_exe(link.clone(), &to_bundle), bundle_exe);
        // A symlink to a plain file, or one that cannot be resolved: kept as given.
        let plain = |_: &Path| Some(PathBuf::from("/opt/x/bin/x"));
        assert_eq!(search_exe(link.clone(), &plain), link);
        assert_eq!(search_exe(link.clone(), &|_| None), link);
        // A bundle path is not resolved at all (e.g. a translocated or symlinked .app).
        let never = |_: &Path| -> Option<PathBuf> { panic!("resolved a bundle path") };
        assert_eq!(search_exe(bundle_exe.clone(), &never), bundle_exe);
        // An .app inside another .app: the innermost bundle is the one that runs.
        let inner = Path::new("/A.app/Contents/Helpers/B.app/Contents/MacOS/b");
        assert_eq!(
            app_bundle_dir(inner),
            Some(Path::new("/A.app/Contents/Helpers/B.app"))
        );
        assert_eq!(
            bundled_db_path(Path::new("/A.app/Contents/MacOS/a")),
            Some(PathBuf::from("/A.app/Contents/Resources/dict.db"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn real_symlink_into_a_bundle_is_resolved() {
        // A unit test has no `CARGO_TARGET_TMPDIR`: a temp dir, removed at the end.
        let base = std::env::temp_dir().join(format!("locate-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let macos = base.join("X.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::create_dir_all(base.join("bin")).unwrap();
        std::fs::write(macos.join("x"), "").unwrap();
        let link = base.join("bin/x");
        std::os::unix::fs::symlink(macos.join("x"), &link).unwrap();
        let got = search_exe(link, &|p| p.canonicalize().ok());
        assert!(
            got.ends_with("X.app/Contents/MacOS/x") && app_bundle_dir(&got).is_some(),
            "{got:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn project_dir_name() {
        if let Some(d) = data_dir() {
            assert!(d.to_string_lossy().contains(APP_DIR_NAME), "{d:?}");
        }
    }
}
