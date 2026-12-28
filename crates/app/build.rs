//! Builds the standalone React frontend under `web/` for release profiles.
//!
//! Debug builds skip frontend compilation so `cargo build` and `cargo test`
//! do not require Node.js, pnpm, or `web/dist`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let web_dir = manifest_dir.join("../../web");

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

    println!("cargo::rustc-check-cfg=cfg(frontend_dev)");
    println!("cargo::rustc-check-cfg=cfg(frontend_embed)");

    let profile = env::var("PROFILE").unwrap_or_default();
    if profile != "release" {
        println!("cargo::rustc-cfg=frontend_dev");
        return;
    }

    // Clear stale artifacts before rebuilding so a failed build never reuses old output.
    let dist_dir = web_dir.join("dist");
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
    println!("cargo::rustc-cfg=frontend_embed");
}

fn run_pnpm(web_dir: &Path, args: &[&str]) {
    let pnpm = if cfg!(windows) { "pnpm.cmd" } else { "pnpm" };
    let output = Command::new(pnpm)
        .current_dir(web_dir)
        .args(args)
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "failed to execute `{pnpm} {}` in `{}`: {error}",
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
