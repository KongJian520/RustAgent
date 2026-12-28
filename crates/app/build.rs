//! Builds the standalone React frontend under `web/` for release profiles.
//!
//! Debug builds skip frontend compilation so `cargo build` and `cargo test`
//! do not require Node.js, pnpm, or `web/dist`.
//!
//! The `web/` directory is located by walking up from `CARGO_MANIFEST_DIR`
//! to the workspace root (a `Cargo.toml` containing `[workspace]`), rather
//! than assuming a fixed directory depth.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let web_dir = find_web_dir(&manifest_dir);
    let dist_dir = web_dir.join("dist");

    // Watch the frontend inputs so changes trigger a rebuild of this script.
    for entry in [
        "index.html",
        "package.json",
        "pnpm-lock.yaml",
        "pnpm-workspace.yaml",
        "postcss.config.js",
        "tailwind.config.js",
        "tsconfig.json",
        "vite.config.ts",
        "src",
    ] {
        println!("cargo:rerun-if-changed={}", web_dir.join(entry).display());
    }
    println!("cargo:rerun-if-env-changed=PROFILE");

    println!("cargo::rustc-check-cfg=cfg(frontend_dev)");
    println!("cargo::rustc-check-cfg=cfg(frontend_embed)");

    let profile = env::var("PROFILE").unwrap_or_default();
    if profile != "release" {
        println!("cargo::rustc-cfg=frontend_dev");
        return;
    }

    // Clear stale artifacts before rebuilding so a failed build never reuses old output.
    if dist_dir.exists() {
        fs::remove_dir_all(&dist_dir).unwrap_or_else(|error| {
            panic!(
                "failed to remove stale frontend dist `{}`: {error}",
                dist_dir.display()
            );
        });
    }

    run_pnpm(&web_dir, &["install", "--frozen-lockfile"]);
    run_pnpm(&web_dir, &["build"]);

    // Make sure the build actually produced something embeddable.
    let index = dist_dir.join("index.html");
    assert!(
        index.is_file(),
        "frontend build succeeded but `{}` is missing; check vite `build.outDir`",
        index.display()
    );

    // Expose the dist path to Rust code so sources don't re-derive it.
    println!("cargo::rustc-env=FRONTEND_DIST={}", dist_dir.display());
    println!("cargo::rustc-cfg=frontend_embed");
}

/// Locate the `web/` directory by walking up from `CARGO_MANIFEST_DIR`.
///
/// Prefers the workspace root (a `Cargo.toml` with a `[workspace]` section),
/// and falls back to the first ancestor containing `web/package.json`.
fn find_web_dir(manifest_dir: &Path) -> PathBuf {
    if let Some(root) = manifest_dir.ancestors().find(|dir| {
        fs::read_to_string(dir.join("Cargo.toml")).is_ok_and(|text| {
            text.lines()
                .any(|line| line.trim_start().starts_with("[workspace]"))
        })
    }) {
        let web = root.join("web");
        if web.join("package.json").is_file() {
            return web;
        }
    }

    manifest_dir
        .ancestors()
        .map(|dir| dir.join("web"))
        .find(|web| web.join("package.json").is_file())
        .unwrap_or_else(|| {
            panic!(
                "failed to locate `web/` (with package.json) from `{}`",
                manifest_dir.display()
            )
        })
}

fn run_pnpm(web_dir: &Path, args: &[&str]) {
    let pnpm = if cfg!(windows) { "pnpm.cmd" } else { "pnpm" };
    let output = Command::new(pnpm)
        .current_dir(web_dir)
        .args(args)
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "failed to execute `{pnpm} {}` in `{}`: {error}\n\
                 (is pnpm installed and on PATH?)",
                args.join(" "),
                web_dir.display()
            );
        });

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "`{pnpm} {}` failed with status {}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
            args.join(" "),
            output.status
        );
    }
}
