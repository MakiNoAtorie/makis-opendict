//! `cargo xtask dmg --db <path>`: a drag-to-install `.dmg` with the `.app` (dictionary bundled
//! inside it), an `Applications` symlink and the READ ME, at
//! `target/dist/makis-opendict-<version>-macos-universal.dmg`.
//!
//! The image is `-fs APFS -format ULFO` (lzfse, macOS 10.11+; the app targets 13+). There is no
//! custom background or window layout: that needs Finder AppleScript, which is out of scope
//! for v0.
//!
//! Failure invariants: the app, the image and the mount point are all built in hidden staging
//! paths under `target/dist/` (`.dmg-staging.tmp`, `.*.tmp.dmg`, `.dmg-mount.tmp`). The image is
//! verified (`hdiutil verify`), then mounted read-only and checked (codesign of the app inside,
//! the DB present with the expected size, the symlink and the README), and only then renamed
//! over the final path. So on any error the previous `.dmg` is untouched, the staging paths are
//! removed, and nothing stays mounted (the mount is held by a guard that detaches on drop).

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Args;

use crate::bundle::{self, APP_NAME, Paths, README_NAME};

const VOLUME_NAME: &str = "makis-opendict";

#[derive(Args)]
pub struct DmgArgs {
    /// The dict.db to put into the app. It must open as a dictionary with Spanish and English
    /// entries.
    #[arg(long, value_name = "PATH")]
    db: PathBuf,
    /// Reuse the release binaries already in target/<triple>/release instead of building.
    #[arg(long)]
    skip_build: bool,
}

pub fn run(root: &Path, args: &DmgArgs) -> Result<()> {
    bundle::require_macos("dmg")?;
    let version = env!("CARGO_PKG_VERSION");
    let Paths { target_dir, dist } = Paths::locate(root);
    bundle::check_inputs(root, Some(&args.db))?;

    fs::create_dir_all(&dist).with_context(|| format!("creating {}", dist.display()))?;
    let work = Work::new(&dist, version);
    work.clean();
    let result = build(root, &target_dir, &dist, &work, version, args);
    work.clean();
    result
}

/// The hidden paths a dmg build uses.
struct Work {
    /// The folder `hdiutil` turns into the image.
    dir: PathBuf,
    /// The image under construction; it ends in `.dmg` because `hdiutil create` appends it
    /// otherwise.
    tmp_dmg: PathBuf,
    /// Where the finished image is mounted for checking.
    mount: PathBuf,
}

impl Work {
    fn new(dist: &Path, version: &str) -> Self {
        Work {
            dir: dist.join(".dmg-staging.tmp"),
            tmp_dmg: dist.join(format!(".{APP_NAME}-{version}-macos-universal.tmp.dmg")),
            mount: dist.join(".dmg-mount.tmp"),
        }
    }

    /// Remove everything a previous (possibly killed) run left. A stale mount is detached
    /// first; the mount dir is removed non-recursively, so a mount we failed to detach is never
    /// emptied.
    fn clean(&self) {
        if self.mount.exists() {
            let _ = detach(&self.mount, true);
            let _ = fs::remove_dir(&self.mount);
        }
        let _ = fs::remove_dir_all(&self.dir);
        let _ = fs::remove_file(&self.tmp_dmg);
    }
}

fn build(
    root: &Path,
    target_dir: &Path,
    dist: &Path,
    work: &Work,
    version: &str,
    args: &DmgArgs,
) -> Result<()> {
    // 1. The folder: the signed app (built in place, no copy of the ~480 MB DB), the symlink
    // and the readme.
    fs::create_dir_all(&work.dir)?;
    let app = work.dir.join(format!("{APP_NAME}.app"));
    bundle::build_app(
        root,
        target_dir,
        &app,
        version,
        args.skip_build,
        Some(&args.db),
    )?;
    make_applications_link(&work.dir)?;
    fs::write(
        work.dir.join(README_NAME),
        bundle::readme_text(version, true),
    )?;
    let db_size = fs::metadata(&args.db)
        .with_context(|| format!("reading {}", args.db.display()))?
        .len();

    // 2. The image, then the checks on the image itself.
    eprintln!("==> hdiutil create");
    run_checked(
        Command::new("hdiutil").args(create_args(&work.dir, &work.tmp_dmg)),
        "hdiutil create",
    )?;
    eprintln!("==> hdiutil verify");
    run_checked(
        Command::new("hdiutil").arg("verify").arg(&work.tmp_dmg),
        "hdiutil verify",
    )?;

    eprintln!("==> mounting to check the contents");
    let mounted = Mount::attach(&work.tmp_dmg, &work.mount)?;
    check_mounted(&work.mount, db_size)?;
    mounted.detach()?;
    let _ = fs::remove_dir(&work.mount);

    // 3. Publish: everything succeeded, replace the final path (rename is atomic).
    let final_dmg = dist.join(format!("{APP_NAME}-{version}-macos-universal.dmg"));
    fs::rename(&work.tmp_dmg, &final_dmg)
        .with_context(|| format!("renaming the image to {}", final_dmg.display()))?;
    let size = fs::metadata(&final_dmg)?.len();
    eprintln!("==> {} ({:.1} MB)", final_dmg.display(), size as f64 / 1e6);
    Ok(())
}

fn make_applications_link(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/Applications", dir.join("Applications"))
            .context("creating the Applications symlink")
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        bail!("the dmg needs a unix host")
    }
}

/// The `hdiutil create` arguments for `src` (a folder) to `out`.
fn create_args(src: &Path, out: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["create", "-volname", VOLUME_NAME, "-srcfolder"]
        .map(OsString::from)
        .into();
    args.push(src.into());
    args.extend(["-fs", "APFS", "-format", "ULFO", "-ov"].map(OsString::from));
    args.push(out.into());
    args
}

/// Check the mounted image: the layout, the DB inside the app, and the app's signature.
fn check_mounted(mount: &Path, db_size: u64) -> Result<()> {
    check_layout(mount, db_size)?;
    run_checked(
        Command::new("codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(mount.join(format!("{APP_NAME}.app"))),
        "codesign --verify (app inside the image)",
    )
}

/// The file-level checks of a mounted (or staged) image folder.
fn check_layout(root: &Path, db_size: u64) -> Result<()> {
    let app = root.join(format!("{APP_NAME}.app"));
    let exe = app.join("Contents/MacOS").join(APP_NAME);
    if !exe.is_file() {
        bail!("the image has no {}", exe.display());
    }
    let db = app.join("Contents/Resources").join(dict_core::DB_FILE_NAME);
    let got = fs::metadata(&db)
        .with_context(|| format!("the image has no {}", db.display()))?
        .len();
    if got != db_size {
        bail!("dict.db in the image is {got} bytes, expected {db_size}");
    }
    let link = root.join("Applications");
    match fs::read_link(&link) {
        Ok(t) if t == Path::new("/Applications") => {}
        Ok(t) => bail!("Applications links to {}, not /Applications", t.display()),
        Err(e) => bail!("the image has no Applications symlink: {e}"),
    }
    if !root.join(README_NAME).is_file() {
        bail!("the image has no {README_NAME}");
    }
    Ok(())
}

/// A mounted disk image. Dropping it detaches (forcing if need be), so an error between
/// `attach` and the explicit `detach` cannot leave the image mounted.
struct Mount {
    point: PathBuf,
    attached: bool,
}

impl Mount {
    fn attach(image: &Path, point: &Path) -> Result<Mount> {
        fs::create_dir_all(point).with_context(|| format!("creating {}", point.display()))?;
        let out = Command::new("hdiutil")
            .args([
                "attach",
                "-readonly",
                "-nobrowse",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(point)
            .arg(image)
            .output()
            .context("running hdiutil attach")?;
        if !out.status.success() {
            let _ = fs::remove_dir(point);
            bail!(
                "hdiutil attach failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(Mount {
            point: point.to_owned(),
            attached: true,
        })
    }

    /// Detach and report failure (unlike the drop, which cannot).
    fn detach(mut self) -> Result<()> {
        eprintln!("==> detaching");
        let result = detach_retrying(&self.point);
        if result.is_ok() {
            self.attached = false;
        }
        result
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        if self.attached {
            let _ = detach_retrying(&self.point);
        }
    }
}

/// `hdiutil detach` can fail with "resource busy" right after codesign or Spotlight touched the
/// volume: retry a few times, then force.
fn detach_retrying(point: &Path) -> Result<()> {
    for _ in 0..4 {
        if detach(point, false).is_ok() {
            return Ok(());
        }
        sleep(Duration::from_secs(1));
    }
    detach(point, true)
}

fn detach(point: &Path, force: bool) -> Result<()> {
    let mut cmd = Command::new("hdiutil");
    cmd.arg("detach");
    if force {
        cmd.arg("-force");
    }
    let out = cmd.arg(point).output().context("running hdiutil detach")?;
    if !out.status.success() {
        bail!(
            "hdiutil detach {} failed ({}): {}",
            point.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

fn run_checked(cmd: &mut Command, what: &str) -> Result<()> {
    let status = cmd.status().with_context(|| format!("running {what}"))?;
    if !status.success() {
        bail!("{what} failed ({status})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrap {
        #[command(flatten)]
        args: DmgArgs,
    }

    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-dmg-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn db_is_required_and_skip_build_is_optional() {
        assert!(Wrap::try_parse_from(["dmg"]).is_err());
        assert!(Wrap::try_parse_from(["dmg", "--db"]).is_err());
        let w = Wrap::try_parse_from(["dmg", "--db", "/x/dict.db"]).unwrap();
        assert_eq!(w.args.db, Path::new("/x/dict.db"));
        assert!(!w.args.skip_build);
        let w = Wrap::try_parse_from(["dmg", "--skip-build", "--db", "d.db"]).unwrap();
        assert!(w.args.skip_build);
    }

    #[test]
    fn create_args_ask_for_apfs_lzfse() {
        let a: Vec<String> = create_args(Path::new("/s"), Path::new("/o.dmg"))
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            a,
            [
                "create",
                "-volname",
                "makis-opendict",
                "-srcfolder",
                "/s",
                "-fs",
                "APFS",
                "-format",
                "ULFO",
                "-ov",
                "/o.dmg"
            ]
        );
    }

    #[test]
    fn work_paths_are_hidden_and_the_image_tmp_ends_in_dmg() {
        let w = Work::new(Path::new("/d"), "1.2.3");
        assert_eq!(w.tmp_dmg.extension().unwrap(), "dmg");
        for p in [&w.dir, &w.tmp_dmg, &w.mount] {
            assert!(p.file_name().unwrap().to_string_lossy().starts_with('.'));
        }
        assert!(
            w.tmp_dmg
                .to_string_lossy()
                .contains("makis-opendict-1.2.3-macos-universal")
        );
    }

    /// Lay out a folder like the one the dmg is made from.
    #[cfg(unix)]
    fn fake_folder(dir: &Path, db: &[u8]) {
        let app = dir.join("makis-opendict.app/Contents");
        fs::create_dir_all(app.join("MacOS")).unwrap();
        fs::create_dir_all(app.join("Resources")).unwrap();
        fs::write(app.join("MacOS/makis-opendict"), "bin").unwrap();
        fs::write(app.join("Resources/dict.db"), db).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/Applications", dir.join("Applications")).unwrap();
        fs::write(dir.join(README_NAME), "hi").unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn layout_check_accepts_a_complete_folder_and_names_what_is_missing() {
        let dir = scratch("layout");
        fake_folder(&dir, b"12345");
        check_layout(&dir, 5).unwrap();

        let err = check_layout(&dir, 6).unwrap_err().to_string();
        assert!(err.contains("5 bytes, expected 6"), "{err}");

        fs::remove_file(dir.join(README_NAME)).unwrap();
        assert!(
            check_layout(&dir, 5)
                .unwrap_err()
                .to_string()
                .contains("READ ME")
        );

        fs::remove_file(dir.join("Applications")).unwrap();
        std::os::unix::fs::symlink("/tmp", dir.join("Applications")).unwrap();
        assert!(
            check_layout(&dir, 5)
                .unwrap_err()
                .to_string()
                .contains("not /Applications")
        );
        fs::remove_file(dir.join("Applications")).unwrap();
        assert!(
            check_layout(&dir, 5)
                .unwrap_err()
                .to_string()
                .contains("no Applications symlink")
        );

        fs::remove_file(dir.join("makis-opendict.app/Contents/Resources/dict.db")).unwrap();
        assert!(
            check_layout(&dir, 5)
                .unwrap_err()
                .to_string()
                .contains("dict.db")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The real `hdiutil` round trip on a tiny folder: create (APFS, ULFO), verify, mount
    /// read-only, and check that dropping the guard detaches even without an explicit detach.
    #[test]
    #[cfg(target_os = "macos")]
    fn tiny_image_mounts_checks_and_always_detaches() {
        let base = scratch("roundtrip");
        let src = base.join("src");
        fs::create_dir_all(&src).unwrap();
        fake_folder(&src, b"12345");
        let dmg = base.join("t.dmg");
        let mount = base.join("mnt");

        run_checked(
            Command::new("hdiutil").args(create_args(&src, &dmg)),
            "hdiutil create",
        )
        .unwrap();
        run_checked(Command::new("hdiutil").arg("verify").arg(&dmg), "verify").unwrap();

        // Explicit detach.
        let m = Mount::attach(&dmg, &mount).unwrap();
        check_layout(&mount, 5).unwrap();
        // The volume is read-only.
        assert!(fs::write(mount.join("new"), "x").is_err());
        m.detach().unwrap();
        assert!(!mount.join(README_NAME).exists(), "still mounted");
        fs::remove_dir(&mount).unwrap();

        // Detach by drop, as after an error in between.
        {
            let _m = Mount::attach(&dmg, &mount).unwrap();
            assert!(mount.join(README_NAME).exists());
            let failed: Result<()> = check_layout(&mount, 999);
            assert!(failed.is_err());
        }
        assert!(!mount.join(README_NAME).exists(), "guard did not detach");
        fs::remove_dir(&mount).unwrap();
        let _ = fs::remove_dir_all(&base);
    }
}
