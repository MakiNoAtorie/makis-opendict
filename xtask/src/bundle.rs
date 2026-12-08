//! `cargo xtask bundle`: build the macOS `.app` (universal binary, ad-hoc signed) and a
//! distributable zip under `target/dist/`.
//!
//! With `--db <path>` the dictionary is copied into the app (`Contents/Resources/dict.db`)
//! before signing, so the signature seals it. That app is for the dmg (`cargo xtask dmg`): no
//! zip is made then, because the no-DB zip is the small distribution and a 480 MB zip would
//! only be a second, worse copy of the dmg. The published `target/dist/makis-opendict.app`
//! does contain the DB in that case.
//!
//! Failure invariants: everything is built in staging paths next to the final ones
//! (`.makis-opendict.app.tmp`, `.zip-staging.tmp`, `*.zip.tmp`). The final `.app` and zip are
//! only replaced after signing, verification and zipping have all succeeded, and the staging
//! paths are removed on every exit, so an error leaves the previous bundle and zip untouched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::Args;

pub const APP_NAME: &str = "makis-opendict";
const BUNDLE_ID: &str = "dev.makis.opendict";
const MIN_MACOS: &str = "13.0";
const TARGETS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
const NOTICES_REL: &str = "crates/app/assets/THIRD-PARTY-NOTICES.txt";
const ICON_REL: &str = "crates/app/assets/icon/AppIcon.icns";
const ICON_NAME: &str = "AppIcon";
pub const README_NAME: &str = "READ ME FIRST.txt";
const ABOUT_CMD: &str = "cargo about generate -m crates/app/Cargo.toml -c about.toml about.hbs -o crates/app/assets/THIRD-PARTY-NOTICES.txt";

#[derive(Args)]
pub struct BundleArgs {
    /// Reuse the release binaries already in target/<triple>/release instead of building.
    #[arg(long)]
    pub skip_build: bool,
    /// Put this dict.db into the app (Contents/Resources/dict.db). The file must open as a
    /// dictionary with Spanish and English entries. No zip is made in this mode.
    #[arg(long, value_name = "PATH")]
    pub db: Option<PathBuf>,
}

/// Where the build output goes.
pub struct Paths {
    pub target_dir: PathBuf,
    pub dist: PathBuf,
}

impl Paths {
    pub fn locate(root: &Path) -> Self {
        let target_dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("target"));
        let dist = target_dir.join("dist");
        Paths { target_dir, dist }
    }
}

pub fn require_macos(what: &str) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("`xtask {what}` needs macOS (lipo, codesign, ditto, hdiutil)");
    }
    Ok(())
}

/// Check the inputs that are cheap to check, before the (long) build.
pub fn check_inputs(root: &Path, db: Option<&Path>) -> Result<()> {
    let notices = root.join(NOTICES_REL);
    if !notices.is_file() {
        bail!(
            "{} is missing. Generate it with:\n  {ABOUT_CMD}",
            notices.display()
        );
    }

    let icon = root.join(ICON_REL);
    if !icon.is_file() {
        bail!(
            "{} is missing. Generate it with:\n  cargo xtask icon",
            icon.display()
        );
    }
    if let Some(db) = db {
        validate_db(db)?;
    }
    Ok(())
}

pub fn run(root: &Path, args: &BundleArgs) -> Result<()> {
    require_macos("bundle")?;
    let version = env!("CARGO_PKG_VERSION");
    let Paths { target_dir, dist } = Paths::locate(root);
    check_inputs(root, args.db.as_deref())?;

    fs::create_dir_all(&dist).with_context(|| format!("creating {}", dist.display()))?;
    let staging = Staging {
        app: dist.join(format!(".{APP_NAME}.app.tmp")),
        zip_dir: dist.join(".zip-staging.tmp"),
        zip: dist.join(format!(".{APP_NAME}-{version}-macos-universal.zip.tmp")),
    };
    staging.clean();
    let result = build(root, &target_dir, &dist, &staging, version, args);
    staging.clean();
    result
}

struct Staging {
    app: PathBuf,
    zip_dir: PathBuf,
    zip: PathBuf,
}

impl Staging {
    fn clean(&self) {
        let _ = fs::remove_dir_all(&self.app);
        let _ = fs::remove_dir_all(&self.zip_dir);
        let _ = fs::remove_file(&self.zip);
    }
}

fn build(
    root: &Path,
    target_dir: &Path,
    dist: &Path,
    staging: &Staging,
    version: &str,
    args: &BundleArgs,
) -> Result<()> {
    build_app(
        root,
        target_dir,
        &staging.app,
        version,
        args.skip_build,
        args.db.as_deref(),
    )?;
    let with_db = args.db.is_some();

    // 4. Zip: a staging dir with the app (ditto keeps the signature) and the readme. Not with
    // a bundled DB: that distribution is the dmg.
    let final_zip = dist.join(format!("{APP_NAME}-{version}-macos-universal.zip"));
    if !with_db {
        eprintln!("==> zip");
        let zip_app = staging.zip_dir.join(format!("{APP_NAME}.app"));
        fs::create_dir_all(&staging.zip_dir)?;
        run_checked(
            Command::new("ditto").arg(&staging.app).arg(&zip_app),
            "ditto (copy app)",
        )?;
        fs::write(
            staging.zip_dir.join(README_NAME),
            readme_text(version, false),
        )?;
        run_checked(
            Command::new("ditto")
                .args(["-c", "-k", "--norsrc"])
                .arg(&staging.zip_dir)
                .arg(&staging.zip),
            "ditto -c -k",
        )?;
        // The copy inside the zip must verify too.
        run_checked(
            Command::new("codesign")
                .args(["--verify", "--strict"])
                .arg(&zip_app),
            "codesign --verify (zip copy)",
        )?;
    }

    // 5. Publish: everything succeeded, now replace the final paths.
    let final_app = dist.join(format!("{APP_NAME}.app"));
    replace_dir(&staging.app, &final_app)?;
    eprintln!("==> {}", final_app.display());
    if !with_db {
        fs::rename(&staging.zip, &final_zip)
            .with_context(|| format!("renaming zip to {}", final_zip.display()))?;
        eprintln!("==> {}", final_zip.display());
    } else {
        eprintln!("==> no zip (bundled DB: use `cargo xtask dmg`)");
    }
    Ok(())
}

/// Build the universal app at `app` (which must not exist yet; its parent must), sign it and
/// verify the signature. With `db`, the dictionary goes into `Contents/Resources/dict.db`
/// before signing. Leaves a half-built `app` behind on error: the caller owns that path.
pub fn build_app(
    root: &Path,
    target_dir: &Path,
    app: &Path,
    version: &str,
    skip_build: bool,
    db: Option<&Path>,
) -> Result<()> {
    // 1. Build both architectures.
    if !skip_build {
        for target in TARGETS {
            eprintln!("==> building app for {target}");
            let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let status = Command::new(cargo)
                .current_dir(root)
                .env("MACOSX_DEPLOYMENT_TARGET", MIN_MACOS)
                .args(["build", "--release", "--locked", "-p", "app", "--target"])
                .arg(target)
                .status()
                .context("running cargo build")?;
            if !status.success() {
                bail!("cargo build for {target} failed ({status})");
            }
        }
    }

    // 2. Lay out the bundle.
    let contents = app.join("Contents");
    let macos_dir = contents.join("MacOS");
    let res_dir = contents.join("Resources");
    fs::create_dir_all(&macos_dir)?;
    fs::create_dir_all(res_dir.join("licenses/fonts"))?;

    let exe = macos_dir.join(APP_NAME);
    eprintln!("==> lipo");
    let mut lipo = Command::new("lipo");
    lipo.arg("-create");
    for target in TARGETS {
        let bin = target_dir.join(target).join("release/app");
        if !bin.is_file() {
            bail!("missing {} (run without --skip-build)", bin.display());
        }
        lipo.arg(bin);
    }
    lipo.arg("-output").arg(&exe);
    run_checked(&mut lipo, "lipo -create")?;
    let archs = output_of(Command::new("lipo").arg("-archs").arg(&exe), "lipo -archs")?;
    for want in ["x86_64", "arm64"] {
        if !archs.split_whitespace().any(|a| a == want) {
            bail!("universal binary lacks {want} (lipo -archs: {archs})");
        }
    }
    // Both slices must target the minimum macOS the Info.plist states. Cargo does not rebuild
    // when only MACOSX_DEPLOYMENT_TARGET changes, so a binary last built by a plain
    // `cargo build --target ...` would be reused here with the toolchain's default minos.
    let build = output_of(
        Command::new("vtool").arg("-show-build").arg(&exe),
        "vtool -show-build",
    )?;
    let minos: Vec<&str> = build
        .lines()
        .filter_map(|l| l.trim().strip_prefix("minos "))
        .map(str::trim)
        .collect();
    if minos.len() != TARGETS.len() || minos.iter().any(|m| *m != MIN_MACOS) {
        bail!(
            "expected minos {MIN_MACOS} in both slices, vtool says {minos:?}. Run \
             `cargo clean --release -p app --target <triple>` for both targets, then bundle again"
        );
    }

    fs::write(contents.join("Info.plist"), info_plist(version))?;

    let fonts = root.join("crates/app/assets/fonts");
    let lic_fonts = res_dir.join("licenses/fonts");
    copy_dir_files(&fonts.join("licenses"), &lic_fonts)?;
    copy_file(&fonts.join("FONTS.md"), &lic_fonts.join("FONTS.md"))?;
    for name in ["LICENSE-MIT", "LICENSE-APACHE"] {
        copy_file(&root.join(name), &res_dir.join(name))?;
    }
    copy_file(
        &root.join(ICON_REL),
        &res_dir.join(format!("{ICON_NAME}.icns")),
    )?;
    copy_file(
        &root.join(NOTICES_REL),
        &res_dir.join("THIRD-PARTY-NOTICES.txt"),
    )?;

    if let Some(db) = db {
        eprintln!("==> copying {} into the app", db.display());
        let dest = res_dir.join(dict_core::DB_FILE_NAME);
        let want = fs::metadata(db)
            .with_context(|| format!("reading {}", db.display()))?
            .len();
        copy_file(db, &dest)?;
        let got = fs::metadata(&dest)?.len();
        if got != want {
            bail!("copied dict.db is {got} bytes, the source is {want}");
        }
    }

    // 3. Sign (ad-hoc) and verify. Copied files can carry extended attributes (provenance,
    // quarantine); clear them so the zip has no `._*` AppleDouble entries.
    eprintln!("==> codesign");
    run_checked(Command::new("xattr").arg("-cr").arg(app), "xattr -cr")?;
    run_checked(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(app),
        "codesign",
    )?;
    run_checked(
        Command::new("codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(app),
        "codesign --verify",
    )?;
    Ok(())
}

/// Move `from` to `to`, replacing an existing directory. The old one is parked aside first and
/// restored if the rename fails.
fn replace_dir(from: &Path, to: &Path) -> Result<()> {
    let mut parked = to.as_os_str().to_owned();
    parked.push(".old.tmp");
    let parked = PathBuf::from(parked);
    let _ = fs::remove_dir_all(&parked);
    let had_old = to.exists();
    if had_old {
        fs::rename(to, &parked).with_context(|| format!("moving aside {}", to.display()))?;
    }
    if let Err(err) = fs::rename(from, to) {
        if had_old {
            let _ = fs::rename(&parked, to);
        }
        return Err(err).with_context(|| format!("renaming bundle to {}", to.display()));
    }
    let _ = fs::remove_dir_all(&parked);
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    fs::copy(from, to)
        .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
    Ok(())
}

/// Copy every regular file of `from` (not recursive) into `to`.
fn copy_dir_files(from: &Path, to: &Path) -> Result<()> {
    let mut count = 0;
    for entry in fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            copy_file(&entry.path(), &to.join(entry.file_name()))?;
            count += 1;
        }
    }
    if count == 0 {
        bail!("no files in {}", from.display());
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

fn output_of(cmd: &mut Command, what: &str) -> Result<String> {
    let out = cmd.output().with_context(|| format!("running {what}"))?;
    if !out.status.success() {
        bail!(
            "{what} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// The bundle's `Info.plist` as XML text.
fn info_plist(version: &str) -> String {
    let strings = [
        ("CFBundleName", APP_NAME),
        ("CFBundleDisplayName", APP_NAME),
        ("CFBundleIdentifier", BUNDLE_ID),
        ("CFBundleExecutable", APP_NAME),
        ("CFBundleShortVersionString", version),
        ("CFBundleVersion", version),
        ("CFBundleIconFile", ICON_NAME),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleInfoDictionaryVersion", "6.0"),
        ("LSMinimumSystemVersion", MIN_MACOS),
        ("LSApplicationCategoryType", "public.app-category.reference"),
    ];
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    for (key, value) in strings {
        out.push_str(&format!(
            "\t<key>{}</key>\n\t<string>{}</string>\n",
            xml_escape(key),
            xml_escape(value)
        ));
    }
    out.push_str("\t<key>NSHighResolutionCapable</key>\n\t<true/>\n</dict>\n</plist>\n");
    out
}

/// Check that `path` is a usable dictionary before it goes into the app: it must open (SQLite,
/// the schema version we read) and have entries in both languages. Opens read-only; the file is
/// not modified.
pub fn validate_db(path: &Path) -> Result<()> {
    let dict = dict_core::Dict::open(path)
        .with_context(|| format!("{} is not a usable dict.db", path.display()))?;
    for (lang, name) in [("es", "Spanish"), ("en", "English")] {
        let has: bool = dict
            .connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM entries WHERE lang = ?1)",
                [lang],
                |r| r.get(0),
            )
            .with_context(|| format!("reading {}", path.display()))?;
        if !has {
            bail!("{} has no {name} entries", path.display());
        }
    }
    Ok(())
}

/// The text of `READ ME FIRST.txt`. `bundled_db`: the app contains `dict.db` (the dmg), so
/// nothing has to be downloaded.
pub fn readme_text(version: &str, bundled_db: bool) -> String {
    let step1 = if bundled_db {
        "1. Install
   Drag makis-opendict.app onto the Applications folder in this window, then eject the disk
   image (the eject button next to it in the Finder sidebar). Open the app from Applications,
   not from the disk image."
    } else {
        "1. Move the app out of Downloads
   Drag makis-opendict.app into your Applications folder (or any other folder) BEFORE you
   open it for the first time. If you open it straight from Downloads, macOS runs it from a
   hidden read-only copy (\"App Translocation\"), and a dict.db placed next to the app is
   not found."
    };
    let step3 = if bundled_db {
        "3. The dictionary
   The dictionary data (dict.db) is already inside the app, so there is nothing to download
   and the app works offline from the first start. Later, Settings > \"Update database...\"
   downloads fresh open data (about 3 GB, streamed; about 2 GB of free disk space is
   needed; at typical server speeds this takes around an hour) and builds a new dict.db in
   the data folder:
       ~/Library/Application Support/makis-opendict
   The app uses the copy in the data folder from then on, in place of the one inside the
   app. The same holds for a dict.db already in that folder (from an earlier version): the
   app uses it instead of the one inside the app. Delete it to use the bundled one again."
    } else {
        "3. Get the dictionary data (dict.db)
   The dictionary itself is not inside the app. Either:
   - put an existing dict.db into the app's data folder:
       ~/Library/Application Support/makis-opendict
     (or into the folder that contains makis-opendict.app), or
   - click \"Download dictionary...\" on the screen the app shows when it has no
     dictionary (later updates: Settings > \"Update database...\"). It downloads the open
     data (about 3 GB, streamed; about 2 GB of free disk space is needed) and builds
     dict.db in the data folder above. At typical server speeds this takes around an hour."
    };
    format!(
        "makis-opendict {version} for macOS
==============================

Offline Spanish <-> English dictionary and English synonyms.

{step1}

2. Open it the first time
   The app is signed ad-hoc, not notarized by Apple, so macOS will refuse to open it at
   first. Double-click it once and dismiss the warning, then open System Settings >
   Privacy & Security, scroll down and click \"Open Anyway\" next to the makis-opendict
   message, and confirm. (On macOS 13 and 14 you can instead right-click, or
   Control-click, the app, choose Open, and confirm.) This is needed only once.

{step3}

Licenses
   The licenses of the dictionary data are shown in the app's About screen. The licenses of
   the app, its fonts and the third-party code it uses are in the app bundle, under
   makis-opendict.app/Contents/Resources (right-click the app, Show Package Contents).
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::Stdio;

    /// The `<string>` text (or the next tag, for `<true/>`) following `<key>name</key>`.
    fn value_of<'a>(plist: &'a str, key: &str) -> &'a str {
        let marker = format!("<key>{key}</key>");
        let rest = plist
            .split_once(&marker)
            .unwrap_or_else(|| panic!("missing key {key}"))
            .1
            .trim_start();
        if let Some(r) = rest.strip_prefix("<string>") {
            r.split_once("</string>").unwrap().0
        } else {
            rest.split_once('>').map(|(t, _)| t).unwrap()
        }
    }

    #[test]
    fn plist_has_required_keys() {
        let p = info_plist("1.2.3");
        assert_eq!(value_of(&p, "CFBundleName"), "makis-opendict");
        assert_eq!(value_of(&p, "CFBundleDisplayName"), "makis-opendict");
        assert_eq!(value_of(&p, "CFBundleIdentifier"), "dev.makis.opendict");
        assert_eq!(value_of(&p, "CFBundleExecutable"), "makis-opendict");
        assert_eq!(value_of(&p, "CFBundleShortVersionString"), "1.2.3");
        assert_eq!(value_of(&p, "CFBundleVersion"), "1.2.3");
        assert_eq!(value_of(&p, "CFBundlePackageType"), "APPL");
        assert_eq!(value_of(&p, "LSMinimumSystemVersion"), "13.0");
        assert_eq!(
            value_of(&p, "LSApplicationCategoryType"),
            "public.app-category.reference"
        );
        assert_eq!(value_of(&p, "NSHighResolutionCapable"), "<true/");
        assert_eq!(value_of(&p, "CFBundleIconFile"), "AppIcon");
    }

    #[test]
    fn plist_escapes_values() {
        let p = info_plist("1.0<&>\"'");
        assert!(p.contains("<string>1.0&lt;&amp;&gt;&quot;&apos;</string>"));
        assert!(!p.contains("1.0<&"));
    }

    #[test]
    fn plist_is_well_formed() {
        let p = info_plist("0.1.0");
        assert_eq!(p.matches("<key>").count(), p.matches("</key>").count());
        assert_eq!(
            p.matches("<string>").count(),
            p.matches("</string>").count()
        );
        assert_eq!(p.matches("<dict>").count(), 1);
        assert_eq!(p.matches("</dict>").count(), 1);
        assert!(p.trim_end().ends_with("</plist>"));
        if cfg!(target_os = "macos") {
            let mut child = Command::new("plutil")
                .args(["-lint", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(p.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "plutil: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn readme_mentions_key_steps() {
        let r = readme_text("0.1.0", false);
        for needle in [
            "Applications",
            "Open Anyway",
            "Application Support/makis-opendict",
            "Download dictionary",
            "Update database",
            "3 GB",
            "About screen",
        ] {
            assert!(r.contains(needle), "readme lacks {needle}");
        }
    }

    /// The READ ME's download and disk figures are the ones the app's update dialog shows.
    #[test]
    fn readme_figures_match_the_update_dialog() {
        let gb = |bytes: u64| (bytes as f64 / 1e9).round() as u64;
        let want = format!(
            "about {} GB, streamed; about {} GB of free disk space",
            gb(updater::APPROX_DOWNLOAD_BYTES),
            gb(updater::APPROX_DISK_NEEDED_BYTES)
        );
        for bundled in [false, true] {
            // The text wraps lines, so compare with whitespace collapsed.
            let r = readme_text("0.1.0", bundled)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                r.contains(&want),
                "bundled={bundled}: no {want:?} in the READ ME"
            );
        }
    }

    #[test]
    fn readme_with_bundled_db_says_no_download() {
        let r = readme_text("0.1.0", true);
        for needle in [
            "already inside the app",
            "nothing to download",
            "already in that folder",
            "Update database",
            "Application Support/makis-opendict",
            "Open Anyway",
            "Applications",
            "About screen",
        ] {
            assert!(r.contains(needle), "readme lacks {needle}");
        }
        for banned in ["Download dictionary", "Translocation", "not inside the app"] {
            assert!(!r.contains(banned), "bundled readme still has {banned}");
        }
        // The no-DB text keeps its download instructions.
        let plain = readme_text("0.1.0", false);
        assert!(plain.contains("not inside the app"));
        assert!(plain.contains("Download dictionary"));
        assert_ne!(r, plain);
    }

    #[test]
    fn validate_db_accepts_dictionary_and_rejects_the_rest() {
        let base =
            std::env::temp_dir().join(format!("xtask-bundle-validate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let good = base.join("good.db");
        make_db(&good, &["es", "en"]);
        validate_db(&good).unwrap();

        // Only one language.
        let es_only = base.join("es-only.db");
        make_db(&es_only, &["es"]);
        let err = format!("{:#}", validate_db(&es_only).unwrap_err());
        assert!(err.contains("no English entries"), "{err}");

        // Not a database at all.
        let junk = base.join("junk.db");
        fs::write(&junk, "this is not sqlite, just some text padding it out").unwrap();
        assert!(validate_db(&junk).is_err());

        // Missing file, and a directory.
        assert!(validate_db(&base.join("absent.db")).is_err());
        assert!(validate_db(&base).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    /// A minimal dictionary file with one entry per given language.
    pub(crate) fn make_db(path: &Path, langs: &[&str]) {
        let conn = rusqlite::Connection::open(path).unwrap();
        dict_core::create_dict_schema(&conn).unwrap();
        for (i, lang) in langs.iter().enumerate() {
            conn.execute(
                "INSERT INTO entries(id, lang, word, word_fold, pos, n_senses) \
                 VALUES (?1, ?2, 'casa', 'casa', 'noun', 1)",
                (i as i64 + 1, lang),
            )
            .unwrap();
        }
    }

    #[test]
    fn replace_dir_swaps_and_keeps_old_on_missing_source() {
        let base = std::env::temp_dir().join(format!("xtask-bundle-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let old = base.join("x.app");
        let new = base.join(".x.app.tmp");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("v"), "old").unwrap();

        // Source missing: the old bundle must survive.
        assert!(replace_dir(&new, &old).is_err());
        assert_eq!(fs::read_to_string(old.join("v")).unwrap(), "old");

        fs::create_dir_all(&new).unwrap();
        fs::write(new.join("v"), "new").unwrap();
        replace_dir(&new, &old).unwrap();
        assert_eq!(fs::read_to_string(old.join("v")).unwrap(), "new");
        assert!(!new.exists());
        let _ = fs::remove_dir_all(&base);
    }
}
