//! Reads the Papyrus Desktop application version from the repository root
//! `Cargo.toml` so `crates/papyrus-web-wasm` reports the exact same
//! `PAPYRUS_APP_VERSION` on `/api/node` without manual duplication (REQ-PAP-444,
//! DET-PAP-463).

use std::{env, fs, path::PathBuf};

fn parse_package_version(manifest_text: &str) -> Result<String, String> {
    let mut in_package = false;
    for raw_line in manifest_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some((key, rest)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "version" {
            continue;
        }
        let value_part = rest.trim();
        let Some(after_open) = value_part.strip_prefix('"') else {
            return Err(format!("expected quoted version string, got: {value_part}"));
        };
        let Some((version, _)) = after_open.split_once('"') else {
            return Err(format!("unterminated quoted version string: {value_part}"));
        };
        if !is_valid_semver(version) {
            return Err(format!(
                "invalid SemVer in root Cargo.toml [package].version: {version:?}"
            ));
        }
        return Ok(version.to_string());
    }
    Err("missing [package] version in root Cargo.toml".to_string())
}

fn is_valid_semver(version: &str) -> bool {
    let core = version.split(['-', '+']).next().unwrap_or("");
    let mut parts = core.split('.');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(maj), Some(min), Some(pat), None)
            if !maj.is_empty()
                && !min.is_empty()
                && !pat.is_empty()
                && maj.bytes().all(|b| b.is_ascii_digit())
                && min.bytes().all(|b| b.is_ascii_digit())
                && pat.bytes().all(|b| b.is_ascii_digit())
    )
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root_cargo = manifest_dir.join("../../Cargo.toml");
    println!("cargo:rerun-if-changed={}", root_cargo.display());

    let contents = fs::read_to_string(&root_cargo).unwrap_or_else(|err| {
        panic!(
            "failed to read root Cargo.toml at {}: {err}",
            root_cargo.display()
        )
    });
    let version = parse_package_version(&contents).unwrap_or_else(|err| {
        panic!(
            "failed to resolve PAPYRUS_APP_VERSION from {}: {err}",
            root_cargo.display()
        )
    });

    println!("cargo:rustc-env=PAPYRUS_APP_VERSION={version}");
}
