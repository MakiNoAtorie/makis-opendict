//! Dev tasks: `cargo xtask ci`, `cargo xtask fetch`, `cargo xtask bench`, `cargo xtask gui-bench`, `cargo xtask smoke`, `cargo xtask bundle`, `cargo xtask dmg`, `cargo xtask icon`.

mod bench;
mod bundle;
mod ci;
mod dmg;
mod fetch;
mod gen_fixtures;
mod gui_bench;
mod icon;
mod smoke;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "xtask", about = "makis-opendict dev tasks")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the local CI gate: fmt, clippy, tests and the Windows cross-check.
    Ci,
    /// Download the raw data dumps listed in data/sources.toml into data/raw/.
    Fetch(fetch::FetchArgs),
    /// Generate fixture data (a fake `data/raw/`) for importer tests.
    GenFixtures(gen_fixtures::GenFixturesArgs),
    /// Run the lookup and autocomplete benchmark against a full dict.db (release builds only).
    Bench(bench::BenchArgs),
    /// Measure the GUI's cold start and idle memory (release build of `app` required).
    GuiBench(gui_bench::GuiBenchArgs),
    /// Opt-in smoke test: import a 1% sample of the real dumps and check a few lookups.
    Smoke(smoke::SmokeArgs),
    /// Build the macOS .app (universal, ad-hoc signed) and a zip under target/dist/. With --db
    /// the dictionary goes into the app and no zip is made.
    Bundle(bundle::BundleArgs),
    /// Build a drag-to-install .dmg (APFS, lzfse) of the app with the given dict.db inside.
    Dmg(dmg::DmgArgs),
    /// Render the app icon: crates/app/assets/icon/AppIcon.icns and icon-1024.png.
    Icon(icon::IconArgs),
}

/// The workspace root, derived from this crate's manifest dir (not the cwd).
fn workspace_root() -> Result<PathBuf> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .context("xtask manifest dir has no parent")
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let root = workspace_root()?;
    match cli.command {
        Command::Ci => ci::run(&root),
        Command::Fetch(args) => fetch::run(&root, &args),
        Command::GenFixtures(args) => gen_fixtures::run(&args),
        Command::Bench(args) => bench::run(&root, &args),
        Command::GuiBench(args) => gui_bench::run(&root, &args),
        Command::Smoke(args) => smoke::run(&root, &args),
        Command::Bundle(args) => bundle::run(&root, &args),
        Command::Dmg(args) => dmg::run(&root, &args),
        Command::Icon(args) => icon::run(&root, &args),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
