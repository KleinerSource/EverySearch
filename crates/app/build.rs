//! Build script embedding PE icon/version resources and baking `EVERYSEARCH_*` metadata.

#![expect(
    clippy::panic,
    reason = "build script failures must halt compilation with a clear message"
)]

use std::path::PathBuf;

fn env_or(name: &str, default: impl FnOnce() -> String) -> String {
    println!("cargo:rerun-if-env-changed={name}");
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(default)
}

fn git_commit() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "--short=8", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(String::new, |o| {
            String::from_utf8_lossy(&o.stdout).trim().to_owned()
        })
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let version = env_or("EVERYSEARCH_VERSION", || {
        std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned())
    });
    let channel = env_or("EVERYSEARCH_CHANNEL", || "dev".to_owned());
    let commit = env_or("EVERYSEARCH_COMMIT", git_commit);
    let repo = env_or("EVERYSEARCH_RELEASES_REPO", || {
        "KleinerSource/EverySearch".to_owned()
    });

    println!("cargo:rustc-env=EVERYSEARCH_VERSION={version}");
    println!("cargo:rustc-env=EVERYSEARCH_CHANNEL={channel}");
    println!("cargo:rustc-env=EVERYSEARCH_COMMIT={commit}");
    println!("cargo:rustc-env=EVERYSEARCH_RELEASES_REPO={repo}");

    let git_head = manifest.join("../../.git/HEAD");
    if git_head.exists() {
        println!("cargo:rerun-if-changed={}", git_head.display());
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = manifest.join("../../assets/everysearch.ico");
    println!("cargo:rerun-if-changed=everysearch.rc");
    println!("cargo:rerun-if-changed={}", icon.display());

    let numbers: Vec<u32> = version
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|n| n.parse().unwrap_or(0))
        .chain(std::iter::repeat(0))
        .take(4)
        .collect();
    let file_version = numbers
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let template = std::fs::read_to_string(manifest.join("everysearch.rc"))
        .unwrap_or_else(|err| panic!("cannot read everysearch.rc: {err}"));
    let rc = template
        .replace("@ICON@", &icon.display().to_string().replace('\\', "/"))
        .replace("@FILEVERSION@", &file_version)
        .replace("@VERSION@", &version);
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default()).join("everysearch.rc");
    std::fs::write(&out, rc)
        .unwrap_or_else(|err| panic!("cannot write {}: {err}", out.display()));

    if let Err(err) = embed_resource::compile(&out, embed_resource::NONE).manifest_optional() {
        panic!("cannot compile Windows resource everysearch.rc: {err}");
    }
}
