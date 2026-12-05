//! `cargo xtask ci`: the local CI gate (there is no GitHub CI).

use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

const WINDOWS_TARGET: &str = "x86_64-pc-windows-gnu";
const MINGW_GCC: &str = "x86_64-w64-mingw32-gcc";

/// Packages that must stay free of networking crates (the 100% offline guarantee, SPEC.md).
const OFFLINE_PACKAGES: &[&str] = &["app", "dict-cli", "dict-core", "importer"];

/// Crates that must never appear in the dependency tree of [`OFFLINE_PACKAGES`].
const NETWORK_DENYLIST: &[&str] = &[
    "ureq",
    "reqwest",
    "hyper",
    "hyper-util",
    "h2",
    "curl",
    "curl-sys",
    "isahc",
    "attohttpc",
    "surf",
    "tokio-tungstenite",
    "tungstenite",
    "rustls",
    "native-tls",
    "openssl",
    "openssl-sys",
    "webpki-roots",
    "quinn",
    "socket2",
    "tokio-rustls",
    "ehttp",
    "minreq",
    "tiny_http",
    "tiny-http",
    "http-client",
    "awc",
    "async-h1",
    "async-tls",
    "async-native-tls",
    "ureq-proto",
    "trust-dns-resolver",
    "hickory-resolver",
    "hickory-proto",
    "c-ares",
    "libcurl",
    "websocket",
];

/// Name prefixes of networking crate families (`hyper-rustls`, `tokio-native-tls`, ...). A crate
/// matches when its name is the prefix or starts with it plus `-` or `_`. Plain `tokio` is not
/// denied: it is only a wasm-target dependency of winit (`cargo tree --target all` lists it).
const NETWORK_PREFIXES: &[&str] = &[
    "hyper",
    "rustls",
    "openssl",
    "native-tls",
    "ureq",
    "reqwest",
    "curl",
    "tungstenite",
    "quinn",
    "tokio-",
    "isahc",
    "attohttpc",
];

/// The one crate allowed to do networking (checkpoint 7). Only `app` may depend on it, and
/// `app`'s tree is checked with it pruned.
const NETWORK_CRATE: &str = "updater";

struct Step {
    name: &'static str,
    args: &'static [&'static str],
}

const STEPS: &[Step] = &[
    Step {
        name: "fmt",
        args: &["fmt", "--all", "--check"],
    },
    Step {
        name: "clippy",
        args: &[
            "clippy",
            "--locked",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    },
    Step {
        name: "test",
        args: &["test", "--locked", "--workspace"],
    },
    Step {
        name: "clippy (windows-gnu cross-check)",
        args: &[
            "clippy",
            "--locked",
            "--workspace",
            "--all-targets",
            "--target",
            WINDOWS_TARGET,
            "--",
            "-D",
            "warnings",
        ],
    },
];

pub fn run(root: &Path) -> Result<()> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));

    // Fail early (before running the slow steps) if step 4 cannot work.
    check_windows_prereqs(root)?;

    let total = STEPS.len();
    let mut timings: Vec<(&str, Duration)> = Vec::new();
    let started = Instant::now();

    eprintln!();
    eprintln!(
        "==> [0/{total}] offline guarantee (no networking crates in app, dict-cli, dict-core, importer)"
    );
    let t = Instant::now();
    check_offline(&cargo, root)?;
    eprintln!("    ok ({:.1}s)", t.elapsed().as_secs_f64());
    timings.push(("offline guarantee", t.elapsed()));

    for (i, step) in STEPS.iter().enumerate() {
        eprintln!();
        eprintln!("==> [{}/{}] {}", i + 1, total, step.name);
        eprintln!("    cargo {}", step.args.join(" "));
        let t = Instant::now();
        let status = Command::new(&cargo)
            .args(step.args)
            .current_dir(root)
            .status()
            .with_context(|| format!("failed to launch {}", cargo.to_string_lossy()))?;
        let elapsed = t.elapsed();
        if !status.success() {
            bail!(
                "step {}/{} ({}) FAILED after {:.1}s ({status})",
                i + 1,
                total,
                step.name,
                elapsed.as_secs_f64()
            );
        }
        eprintln!("    ok ({:.1}s)", elapsed.as_secs_f64());
        timings.push((step.name, elapsed));
    }

    eprintln!();
    eprintln!("==> CI PASSED");
    for (name, d) in &timings {
        eprintln!("    {:<36} {:>7.1}s", name, d.as_secs_f64());
    }
    eprintln!(
        "    {:<36} {:>7.1}s",
        "total",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

fn cargo_tree(cargo: &OsStr, root: &Path, pkg: &str, extra: &[&str]) -> Result<String> {
    let out = Command::new(cargo)
        .args([
            "tree",
            "--locked",
            "-p",
            pkg,
            "--target",
            "all",
            "-e",
            "normal,build",
        ])
        .args(extra)
        .args(["--prefix", "none", "--format", "{p}"])
        .current_dir(root)
        .output()
        .context("failed to run `cargo tree`")?;
    if !out.status.success() {
        bail!(
            "`cargo tree -p {pkg}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn check_offline(cargo: &OsStr, root: &Path) -> Result<()> {
    let mut violations = Vec::new();
    for pkg in OFFLINE_PACKAGES {
        let tree = cargo_tree(cargo, root, pkg, &[])?;
        let names: Vec<&str> = tree
            .lines()
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        // Only `app` may depend on the network crate (for the in-app update), and its tree is
        // checked with that crate pruned. Every other package must not depend on it at all.
        let tree = if names.contains(&NETWORK_CRATE) {
            if *pkg != "app" {
                violations.push(format!(
                    "package `{pkg}` depends on the network crate `{NETWORK_CRATE}`"
                ));
                continue;
            }
            cargo_tree(cargo, root, pkg, &["--prune", NETWORK_CRATE])?
        } else {
            tree
        };
        for krate in denied_crates(&tree, NETWORK_DENYLIST, NETWORK_PREFIXES) {
            violations.push(format!(
                "package `{pkg}` depends on networking crate `{krate}`"
            ));
        }
    }
    if !violations.is_empty() {
        bail!(
            "offline guarantee violated (the app must never touch the network):\n  {}",
            violations.join("\n  ")
        );
    }
    Ok(())
}

/// Parse `cargo tree --prefix none --format "{p}"` output (lines like
/// `name v1.2.3 (/path)` or `name v1.2.3 (*)`) and return the sorted, deduplicated crate
/// names that are in `denylist` or match one of the name `prefixes`.
fn denied_crates(tree_output: &str, denylist: &[&str], prefixes: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = tree_output
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| denylist.contains(name) || has_denied_prefix(name, prefixes))
        .map(str::to_owned)
        .collect();
    found.sort();
    found.dedup();
    found
}

fn has_denied_prefix(name: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| {
        name.strip_prefix(p)
            .is_some_and(|rest| p.ends_with('-') || rest.is_empty() || rest.starts_with(['-', '_']))
    })
}

fn check_windows_prereqs(root: &Path) -> Result<()> {
    if find_in_path(MINGW_GCC).is_none() {
        bail!(
            "`{MINGW_GCC}` not found on PATH, needed for the Windows cross-check. \
             Install it with: brew install mingw-w64"
        );
    }
    let out = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .current_dir(root)
        .output()
        .context("failed to run `rustup target list --installed` (is rustup installed?)")?;
    if !out.status.success() {
        bail!(
            "`rustup target list --installed` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let installed = String::from_utf8_lossy(&out.stdout);
    if !installed.lines().any(|l| l.trim() == WINDOWS_TARGET) {
        bail!(
            "rust target `{WINDOWS_TARGET}` is not installed. \
             Install it with: rustup target add {WINDOWS_TARGET}"
        );
    }
    Ok(())
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path).find_map(|dir| {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(windows) {
            let exe = dir.join(format!("{program}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
app v0.1.0 (/work/crates/app)
dict-core v0.1.0 (/work/crates/dict-core)
rusqlite v0.43.0
hyper v1.4.0
hyper-util v0.1.7
ureq v3.5.2 (*)
rustls v0.23.1
my-ureq-helper v0.1.0
h2 v0.4.0
hyper v1.4.0 (*)
";

    #[test]
    fn finds_denied_crates_exactly() {
        assert_eq!(
            denied_crates(SAMPLE, NETWORK_DENYLIST, NETWORK_PREFIXES),
            ["h2", "hyper", "hyper-util", "rustls", "ureq"]
        );
    }

    #[test]
    fn clean_tree_has_no_matches() {
        let clean = "app v0.1.0 (/x)\nrusqlite v0.43.0\neframe v0.38.0\n\n";
        assert!(denied_crates(clean, NETWORK_DENYLIST, NETWORK_PREFIXES).is_empty());
        assert!(denied_crates("", NETWORK_DENYLIST, NETWORK_PREFIXES).is_empty());
    }

    #[test]
    fn finds_crates_missing_from_the_exact_list() {
        let tree = "\
minreq v2.12.0
tiny_http v0.12.0
hyper-rustls v0.27.0
tokio-native-tls v0.3.1
rustls-pemfile v2.0.0
rustls-webpki v0.103.0
ureq-proto v0.4.0
curl-sys v0.4.0
";
        assert_eq!(
            denied_crates(tree, NETWORK_DENYLIST, NETWORK_PREFIXES),
            [
                "curl-sys",
                "hyper-rustls",
                "minreq",
                "rustls-pemfile",
                "rustls-webpki",
                "tiny_http",
                "tokio-native-tls",
                "ureq-proto"
            ]
        );
    }

    #[test]
    fn similar_names_and_plain_tokio_are_not_denied() {
        // `tokio` is a wasm-only dependency of winit; `curly`/`hypertext`/`surface` are unrelated.
        let tree = "tokio v1.54.1\ncurly v1\nhypertext v1\nsurface v1\nquick-xml v0.3\n";
        assert_eq!(
            denied_crates(tree, NETWORK_DENYLIST, NETWORK_PREFIXES),
            Vec::<String>::new()
        );
    }

    #[test]
    fn cargo_steps_are_locked() {
        for step in STEPS.iter().filter(|s| s.args[0] != "fmt") {
            assert!(step.args.contains(&"--locked"), "{}", step.name);
        }
    }
}
