//! Build script embedding PE version metadata into `es.exe`.

#![expect(
    clippy::panic,
    reason = "build script failures must halt compilation with a clear message"
)]

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=EVERYSEARCH_VERSION");
    let version = std::env::var("EVERYSEARCH_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned())
        });
    println!("cargo:rustc-env=EVERYSEARCH_VERSION={version}");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-changed=es.rc");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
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

    let template = std::fs::read_to_string(manifest.join("es.rc"))
        .unwrap_or_else(|err| panic!("cannot read es.rc: {err}"));
    let rc = template
        .replace("@FILEVERSION@", &file_version)
        .replace("@VERSION@", &version);
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default()).join("es.rc");
    std::fs::write(&out, rc)
        .unwrap_or_else(|err| panic!("cannot write {}: {err}", out.display()));

    if let Err(err) = embed_resource::compile(&out, embed_resource::NONE).manifest_optional() {
        panic!("cannot compile Windows resource es.rc: {err}");
    }
}
