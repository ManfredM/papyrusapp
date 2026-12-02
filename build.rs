use std::{fmt::Write as _, path::PathBuf, process::Command};

#[path = "build_support/branch_identity.rs"]
mod branch_identity;

fn git_output(arguments: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git").args(arguments).output().ok()?;
    output.status.success().then_some(output.stdout)
}

fn watch_git_path(arguments: &[&str]) {
    let Some(output) = git_output(arguments) else {
        return;
    };
    let Ok(path) = std::str::from_utf8(&output) else {
        return;
    };
    let path = PathBuf::from(path.trim_end_matches(['\r', '\n']));
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn main() {
    let symbolic = git_output(&["symbolic-ref", "--quiet", "--short", "HEAD"]);
    let commit = git_output(&["rev-parse", "--verify", "--short=12", "HEAD"]);
    let branch = branch_identity::resolve_outputs(symbolic.as_deref(), commit.as_deref());
    println!("cargo:rustc-env=PAPYRUS_BUILD_BRANCH={branch}");
    // Issue #1047: all checkouts share one Cargo target (scripts/cargo-cache.sh),
    // and Cargo only re-checks the HEAD paths the last run recorded. Rerun
    // whenever a different checkout invokes the build.
    println!("cargo:rerun-if-env-changed=PAPYRUS_BUILD_CHECKOUT");

    // Worktrees keep HEAD outside the shared .git directory. Ask Git for the
    // real paths so switching or advancing this branch invalidates the build.
    watch_git_path(&["rev-parse", "--path-format=absolute", "--git-path", "HEAD"]);
    if let Some(reference) = git_output(&["symbolic-ref", "--quiet", "HEAD"])
        .and_then(|value| String::from_utf8(value).ok())
    {
        let reference = reference.trim_end_matches(['\r', '\n']);
        watch_git_path(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            reference,
        ]);
    }

    bundle_release_notes();
}

/// REQ-PAP-391 / DET-PAP-390 / DD-190 (issue #1531): embed the owner-approved
/// release inputs of every release after 0.17.0, unchanged, for What's new.
fn bundle_release_notes() {
    const FLOOR: (u64, u64, u64) = (0, 17, 0);
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest directory"));
    let directory = root.join("website").join("releases");
    println!("cargo:rerun-if-changed={}", directory.display());
    let parse = |text: &str| -> Option<(u64, u64, u64)> {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != 3
            || parts
                .iter()
                .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        Some((
            parts[0].parse().ok()?,
            parts[1].parse().ok()?,
            parts[2].parse().ok()?,
        ))
    };
    let mut releases = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&directory) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(version) = name.strip_suffix(".txt") else {
                continue;
            };
            let Some(parsed) = parse(version) else {
                continue;
            };
            let json = directory.join(format!("{version}.json"));
            if parsed > FLOOR && json.is_file() {
                releases.push((parsed, version.to_string(), entry.path(), json));
            }
        }
    }
    releases.sort();
    let mut source = String::from("pub(super) static BUNDLED: &[(&str, &str, &str)] = &[\n");
    for (_, version, text, json) in &releases {
        println!("cargo:rerun-if-changed={}", text.display());
        println!("cargo:rerun-if-changed={}", json.display());
        writeln!(
            source,
            "    ({version:?}, include_str!({:?}), include_str!({:?})),",
            text.display().to_string(),
            json.display().to_string()
        )
        .unwrap();
    }
    source.push_str("];\n");
    let out =
        PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("whats_new_releases.rs");
    std::fs::write(out, source).expect("write whats_new_releases.rs");
}
