//! `cargo xtask bundle`: build the macOS `.app` (universal binary, ad-hoc signed) and a
//! distributable zip under `target/dist/`.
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

const APP_NAME: &str = "makis-opendict";
const BUNDLE_ID: &str = "dev.makis.opendict";
const MIN_MACOS: &str = "13.0";
const TARGETS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
const NOTICES_REL: &str = "crates/app/assets/THIRD-PARTY-NOTICES.txt";
const ICON_REL: &str = "crates/app/assets/icon/AppIcon.icns";
const ICON_NAME: &str = "AppIcon";
const README_NAME: &str = "READ ME FIRST.txt";
const ABOUT_CMD: &str = "cargo about generate -m crates/app/Cargo.toml -c about.toml about.hbs -o crates/app/assets/THIRD-PARTY-NOTICES.txt";

#[derive(Args)]
pub struct BundleArgs {
    /// Reuse the release binaries already in target/<triple>/release instead of building.
    #[arg(long)]
    skip_build: bool,
}

pub fn run(root: &Path, args: &BundleArgs) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("`xtask bundle` needs macOS (lipo, codesign, ditto)");
    }
    let version = env!("CARGO_PKG_VERSION");
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let dist = target_dir.join("dist");

    // Check the inputs before the (long) build.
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

    fs::create_dir_all(&dist).with_context(|| format!("creating {}", dist.display()))?;
    let staging = Staging {
        app: dist.join(format!(".{APP_NAME}.app.tmp")),
        zip_dir: dist.join(".zip-staging.tmp"),
        zip: dist.join(format!(".{APP_NAME}-{version}-macos-universal.zip.tmp")),
    };
    staging.clean();
    let result = build(root, &target_dir, &dist, &staging, version, args.skip_build);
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
    skip_build: bool,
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
    let contents = staging.app.join("Contents");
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

    // 3. Sign (ad-hoc) and verify. Copied files can carry extended attributes (provenance,
    // quarantine); clear them so the zip has no `._*` AppleDouble entries.
    eprintln!("==> codesign");
    run_checked(
        Command::new("xattr").arg("-cr").arg(&staging.app),
        "xattr -cr",
    )?;
    run_checked(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(&staging.app),
        "codesign",
    )?;
    run_checked(
        Command::new("codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(&staging.app),
        "codesign --verify",
    )?;

    // 4. Zip: a staging dir with the app (ditto keeps the signature) and the readme.
    eprintln!("==> zip");
    let zip_app = staging.zip_dir.join(format!("{APP_NAME}.app"));
    fs::create_dir_all(&staging.zip_dir)?;
    run_checked(
        Command::new("ditto").arg(&staging.app).arg(&zip_app),
        "ditto (copy app)",
    )?;
    fs::write(staging.zip_dir.join(README_NAME), readme_text(version))?;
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

    // 5. Publish: everything succeeded, now replace the final paths.
    let final_app = dist.join(format!("{APP_NAME}.app"));
    let final_zip = dist.join(format!("{APP_NAME}-{version}-macos-universal.zip"));
    replace_dir(&staging.app, &final_app)?;
    fs::rename(&staging.zip, &final_zip)
        .with_context(|| format!("renaming zip to {}", final_zip.display()))?;
    eprintln!("==> {}", final_app.display());
    eprintln!("==> {}", final_zip.display());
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

fn readme_text(version: &str) -> String {
    format!(
        "makis-opendict {version} for macOS
==============================

Offline Spanish <-> English dictionary and English synonyms.

1. Move the app out of Downloads
   Drag makis-opendict.app into your Applications folder (or any other folder) BEFORE you
   open it for the first time. If you open it straight from Downloads, macOS runs it from a
   hidden read-only copy (\"App Translocation\"), and a dict.db placed next to the app is
   not found.

2. Open it the first time
   The app is signed ad-hoc, not notarized by Apple, so macOS will refuse to open it at
   first. Double-click it once and dismiss the warning, then open System Settings >
   Privacy & Security, scroll down and click \"Open Anyway\" next to the makis-opendict
   message, and confirm. (On macOS 13 and 14 you can instead right-click, or
   Control-click, the app, choose Open, and confirm.) This is needed only once.

3. Get the dictionary data (dict.db)
   The dictionary itself is not inside the app. Either:
   - put an existing dict.db into the app's data folder:
       ~/Library/Application Support/makis-opendict
     (or into the folder that contains makis-opendict.app), or
   - click \"Download dictionary...\" on the screen the app shows when it has no
     dictionary (later updates: Settings > \"Update database...\"). It downloads the open
     data (about 3 GB, streamed; about 1.5 GB of free disk space is needed) and builds
     dict.db in the data folder above. At typical server speeds this takes around an hour.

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
        let r = readme_text("0.1.0");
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
