//! Signed passive Agent Plugins 1.0.0 skill packages for the Papyrus Store
//! (REQ-PAP-456, REQ-PAP-457, REQ-PAP-080, DET-PAP-480, issue #2177, #2220).
//!
//! Enforces `papyrus-skill-package-v2` (hybrid `Ed25519 + ML-DSA-65`) and
//! legacy `papyrus-skill-package-v1` (Ed25519-only read compatibility) shared
//! with `store/src/skill_verifier.mjs`.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use papyrus_proof::{
    hex_decode, verify_pq_payload, ProofSuite, ML_DSA_65_PK_BYTES, ML_DSA_65_SIG_BYTES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    ledger::identity::NodeIdentity,
    plugins::{
        package::validate_manifest,
        skills::{format::read_frontmatter_str, SkillCatalog, SkillResourceKind},
    },
};

// Earmarked for future removal (#2261): legacy Ed25519-only skill package format.
pub const SKILL_PACKAGE_FORMAT_V1: &str = "papyrus-skill-package-v1";
pub const SKILL_PACKAGE_FORMAT: &str = "papyrus-skill-package-v2";
pub const SKILL_PACKAGE_ALG_V2: &str = "ed25519+ml-dsa-65";
pub const SKILL_PACKAGE_V2_CTX: &[u8] = b"papyrus-skill-package-v2";
pub const MAX_SKILL_PACKAGE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_SKILL_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_SKILL_PACKAGE_FILES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillPackageVerdict {
    Verified,
    Tampered,
    BadSignature,
    Malformed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPackageSummary {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPackageFile {
    pub path: String,
    pub content_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedSkillPackage {
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    pub plugin_name: String,
    pub version_index: u64,
    pub title: String,
    pub timestamp: String,
    pub author: String,
    pub public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_public_key: Option<String>,
    pub files: Vec<SkillPackageFile>,
    pub content_hash: String,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSkillFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPackageVerification {
    pub verdict: SkillPackageVerdict,
    pub author: String,
    pub plugin_name: String,
    pub version_index: u64,
    pub title: String,
    pub timestamp: String,
    pub content_hash: String,
    pub skills: Vec<SkillPackageSummary>,
    pub files: Vec<DecodedSkillFile>,
}

fn malformed() -> SkillPackageVerification {
    SkillPackageVerification {
        verdict: SkillPackageVerdict::Malformed,
        author: String::new(),
        plugin_name: String::new(),
        version_index: 0,
        title: String::new(),
        timestamp: String::new(),
        content_hash: String::new(),
        skills: Vec::new(),
        files: Vec::new(),
    }
}

pub(crate) fn valid_skill_slug(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 || value.contains("--") {
        return false;
    }
    let bytes = value.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.starts_with('.')
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn valid_subpath(subpath: &str) -> bool {
    let segments: Vec<&str> = subpath.split('/').collect();
    (1..=4).contains(&segments.len()) && segments.into_iter().all(valid_segment)
}

fn valid_timestamp(ts: &str) -> bool {
    !ts.is_empty() && ts.len() <= 64 && ts.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn valid_hex_len(value: &str, expected_bytes: usize) -> bool {
    value.len() == expected_bytes * 2
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn canonical_payload_v1(
    plugin_name: &str,
    version_index: u64,
    title: &str,
    timestamp: &str,
    author: &str,
    files: &[(&str, String)],
) -> String {
    let mut lines = Vec::with_capacity(7 + files.len());
    lines.push(SKILL_PACKAGE_FORMAT_V1.to_string());
    lines.push(plugin_name.to_string());
    lines.push(version_index.to_string());
    lines.push(title.to_string());
    lines.push(timestamp.to_string());
    lines.push(author.to_string());
    lines.push(files.len().to_string());
    for (path, digest) in files {
        lines.push(format!("{path}\t{digest}"));
    }
    lines.join("\n")
}

fn canonical_payload_v2(
    plugin_name: &str,
    version_index: u64,
    title: &str,
    timestamp: &str,
    author: &str,
    pq_public_key: &str,
    files: &[(&str, String)],
) -> String {
    let mut lines = Vec::with_capacity(9 + files.len());
    lines.push(SKILL_PACKAGE_FORMAT.to_string());
    lines.push(SKILL_PACKAGE_ALG_V2.to_string());
    lines.push(plugin_name.to_string());
    lines.push(version_index.to_string());
    lines.push(title.to_string());
    lines.push(timestamp.to_string());
    lines.push(author.to_string());
    lines.push(pq_public_key.to_string());
    lines.push(files.len().to_string());
    for (path, digest) in files {
        lines.push(format!("{path}\t{digest}"));
    }
    lines.join("\n")
}

fn validate_plugin_json_bytes(bytes: &[u8], expected_name: &str) -> bool {
    let validation = crate::plugins::package::manifest::validate_manifest_bytes(bytes);
    if !validation.is_valid() {
        return false;
    }
    if validation
        .diagnostics
        .iter()
        .any(|d| d.code == "manifest.unknown_field")
    {
        return false;
    }
    validation
        .manifest
        .is_some_and(|manifest| manifest.name == expected_name)
}

/// Build and sign a `papyrus-skill-package-v1` JSON envelope from an installed
/// or local passive Agent Plugins 1.0.0 skill directory.
pub fn build_signed_skill_package(
    plugin_root: &Path,
    identity: &NodeIdentity,
    version_index: u64,
    title: &str,
    timestamp: &str,
) -> Result<Vec<u8>, String> {
    if version_index == 0 {
        return Err("version_index must be at least 1".into());
    }
    let clean_title = title.trim();
    if clean_title.is_empty()
        || clean_title.chars().count() > 300
        || clean_title.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("title must be 1-300 non-control characters".into());
    }
    if !valid_timestamp(timestamp) {
        return Err("timestamp must be a non-empty ASCII timestamp".into());
    }
    let canonical_root = plugin_root
        .canonicalize()
        .map_err(|error| format!("cannot resolve plugin folder: {error}"))?;
    if !canonical_root.is_dir() {
        return Err("plugin folder is not a directory".into());
    }
    if canonical_root.join("mcp.json").exists() {
        return Err("plugins with MCP servers cannot be offered as skills".into());
    }
    let manifest_validation = validate_manifest(&canonical_root);
    if !manifest_validation.is_valid() {
        return Err("plugin.json is invalid".into());
    }
    if manifest_validation
        .diagnostics
        .iter()
        .any(|d| d.code == "manifest.unknown_field")
    {
        return Err("plugin.json contains unsupported fields".into());
    }
    let manifest = manifest_validation
        .manifest
        .ok_or_else(|| "plugin.json is missing".to_string())?;
    if !valid_skill_slug(&manifest.name) {
        return Err("plugin name must be lowercase letters, digits, or single hyphens".into());
    }

    let catalog = SkillCatalog::discover(
        &canonical_root,
        "offer-check",
        "offer-content",
        &manifest.name,
        manifest.version.clone(),
        true,
        &BTreeSet::new(),
    )
    .map_err(|error| error.to_string())?;
    if !catalog.diagnostics().is_empty() {
        return Err("plugin skill directory contains invalid entries".into());
    }
    if catalog.descriptors().is_empty() {
        return Err("plugin must contain at least one skill".into());
    }
    for skill in catalog.descriptors() {
        if !skill.valid {
            return Err(format!("skill '{}' is invalid", skill.directory_id));
        }
        if skill
            .resources
            .iter()
            .any(|res| res.kind == SkillResourceKind::Script)
        {
            return Err(format!(
                "skill '{}' includes scripts, which are not allowed in the Store",
                skill.directory_id
            ));
        }
        for res in &skill.resources {
            if !matches!(
                res.kind,
                SkillResourceKind::Reference | SkillResourceKind::Asset
            ) {
                return Err(format!(
                    "skill '{}' contains unsupported file '{}'",
                    skill.directory_id, res.relative_path
                ));
            }
            let Some((_, subpath)) = res.relative_path.split_once('/') else {
                return Err(format!("invalid resource path '{}'", res.relative_path));
            };
            if !valid_subpath(subpath) {
                return Err(format!("invalid resource path '{}'", res.relative_path));
            }
        }
    }

    let mut entries = BTreeMap::<String, Vec<u8>>::new();
    let plugin_json_path = canonical_root.join("plugin.json");
    let plugin_json_meta = crate::library_fs::symlink_metadata(&plugin_json_path)
        .map_err(|error| format!("cannot inspect plugin.json: {error}"))?;
    if plugin_json_meta.file_type().is_symlink() {
        return Err("symlinks are not allowed in Store skill packages".into());
    }
    entries.insert(
        "plugin.json".into(),
        crate::library_fs::read(&plugin_json_path)
            .map_err(|error| format!("cannot read plugin.json: {error}"))?,
    );

    let readme_path = canonical_root.join("README.md");
    if readme_path.exists() {
        let meta = crate::library_fs::symlink_metadata(&readme_path)
            .map_err(|error| format!("cannot inspect README.md: {error}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("README.md must be a regular non-symlink file".into());
        }
        let bytes = crate::library_fs::read(&readme_path)
            .map_err(|error| format!("cannot read README.md: {error}"))?;
        if std::str::from_utf8(&bytes).is_err() {
            return Err("README.md must be valid UTF-8".into());
        }
        entries.insert("README.md".into(), bytes);
    }

    for skill in catalog.descriptors() {
        let skill_dir = canonical_root.join("skills").join(&skill.directory_id);
        let skill_md_path = skill_dir.join("SKILL.md");
        if crate::library_fs::symlink_metadata(&skill_md_path)
            .map_err(|error| format!("cannot inspect SKILL.md: {error}"))?
            .file_type()
            .is_symlink()
        {
            return Err("symlinks are not allowed in Store skill packages".into());
        }
        let skill_md_bytes = crate::library_fs::read(&skill_md_path)
            .map_err(|error| format!("cannot read SKILL.md: {error}"))?;
        entries.insert(
            format!("skills/{}/SKILL.md", skill.directory_id),
            skill_md_bytes,
        );
        for res in &skill.resources {
            let res_path = skill_dir.join(&res.relative_path);
            let meta = crate::library_fs::symlink_metadata(&res_path)
                .map_err(|error| format!("cannot inspect '{}': {error}", res.relative_path))?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(format!(
                    "resource '{}' must be a regular non-symlink file",
                    res.relative_path
                ));
            }
            let bytes = crate::library_fs::read(&res_path)
                .map_err(|error| format!("cannot read '{}': {error}", res.relative_path))?;
            if res.kind == SkillResourceKind::Reference && std::str::from_utf8(&bytes).is_err() {
                return Err(format!(
                    "reference '{}' must be valid UTF-8",
                    res.relative_path
                ));
            }
            entries.insert(
                format!("skills/{}/{}", skill.directory_id, res.relative_path),
                bytes,
            );
        }
    }

    if entries.len() < 2 || entries.len() > MAX_SKILL_PACKAGE_FILES {
        return Err(format!(
            "Store skill packages must hold between 2 and {MAX_SKILL_PACKAGE_FILES} files"
        ));
    }
    let mut total_bytes = 0usize;
    for (path, bytes) in &entries {
        if bytes.len() > MAX_SKILL_FILE_BYTES {
            return Err(format!("file '{path}' exceeds 1 MiB limit"));
        }
        total_bytes = total_bytes
            .checked_add(bytes.len())
            .ok_or_else(|| "skill package size overflow".to_string())?;
        if total_bytes > MAX_SKILL_PACKAGE_BYTES {
            return Err("skill package exceeds 5 MiB limit".into());
        }
    }

    let author = identity.fingerprint();
    let public_key = URL_SAFE_NO_PAD.encode(identity.public_key().as_bytes());
    let file_digests: Vec<(&str, String)> = entries
        .iter()
        .map(|(path, bytes)| (path.as_str(), sha256_hex(bytes)))
        .collect();
    let pq_public_key = identity.ml_dsa_65_public_key_hex();
    let canonical = canonical_payload_v2(
        &manifest.name,
        version_index,
        clean_title,
        timestamp,
        &author,
        &pq_public_key,
        &file_digests,
    );
    let content_hash = sha256_hex(canonical.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(identity.sign(canonical.as_bytes()).to_bytes());
    let (_, pq_signature) = identity
        .sign_pq(
            ProofSuite::HybridMlDsa65,
            canonical.as_bytes(),
            SKILL_PACKAGE_V2_CTX,
        )
        .map_err(|error| error.to_string())?;
    let files = entries
        .into_iter()
        .map(|(path, bytes)| SkillPackageFile {
            path,
            content_b64: STANDARD.encode(bytes),
        })
        .collect();

    let envelope = SignedSkillPackage {
        format: SKILL_PACKAGE_FORMAT.into(),
        alg: Some(SKILL_PACKAGE_ALG_V2.into()),
        plugin_name: manifest.name,
        version_index,
        title: clean_title.to_string(),
        timestamp: timestamp.to_string(),
        author,
        public_key,
        pq_public_key: Some(pq_public_key),
        files,
        content_hash,
        signature,
        pq_signature: Some(pq_signature),
    };
    let encoded = serde_json::to_vec(&envelope).map_err(|error| error.to_string())?;
    if encoded.len() > MAX_SKILL_PACKAGE_BYTES {
        return Err("encoded skill package exceeds 5 MiB limit".into());
    }
    Ok(encoded)
}

/// Verify an untrusted `papyrus-skill-package-v2` (or legacy `v1`) JSON payload.
pub fn verify_signed_skill_package(bytes: &[u8]) -> SkillPackageVerification {
    if bytes.is_empty() || bytes.len() > MAX_SKILL_PACKAGE_BYTES {
        return malformed();
    }
    let Ok(json_text) = std::str::from_utf8(bytes) else {
        return malformed();
    };
    let Ok(pkg) = serde_json::from_str::<SignedSkillPackage>(json_text) else {
        return malformed();
    };
    let is_v2 = match pkg.format.as_str() {
        SKILL_PACKAGE_FORMAT => true,
        SKILL_PACKAGE_FORMAT_V1 => false,
        _ => return malformed(),
    };
    if !valid_skill_slug(&pkg.plugin_name) {
        return malformed();
    }
    let pq_pair: Option<(String, Vec<u8>, Vec<u8>)> = if is_v2 {
        let Some(alg) = pkg.alg.as_deref() else {
            return malformed();
        };
        if alg != SKILL_PACKAGE_ALG_V2 {
            return malformed();
        }
        let (Some(pq_pk_hex), Some(pq_sig_hex)) =
            (pkg.pq_public_key.as_deref(), pkg.pq_signature.as_deref())
        else {
            return malformed();
        };
        if !valid_hex_len(pq_pk_hex, ML_DSA_65_PK_BYTES)
            || !valid_hex_len(pq_sig_hex, ML_DSA_65_SIG_BYTES)
        {
            return malformed();
        }
        let (Ok(pq_pk_bytes), Ok(pq_sig_bytes)) = (hex_decode(pq_pk_hex), hex_decode(pq_sig_hex))
        else {
            return malformed();
        };
        Some((pq_pk_hex.to_string(), pq_pk_bytes, pq_sig_bytes))
    } else {
        if !matches!(pkg.alg.as_deref(), None | Some("ed25519"))
            || pkg.pq_public_key.is_some()
            || pkg.pq_signature.is_some()
        {
            return malformed();
        }
        None
    };
    if pkg.version_index == 0 {
        return malformed();
    }
    let clean_title = pkg.title.trim();
    if clean_title.is_empty()
        || clean_title.chars().count() > 300
        || pkg.title.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return malformed();
    }
    if !valid_timestamp(&pkg.timestamp)
        || !valid_hex64(&pkg.author)
        || !valid_hex64(&pkg.content_hash)
    {
        return malformed();
    }
    let Ok(pk_vec) = URL_SAFE_NO_PAD.decode(&pkg.public_key) else {
        return malformed();
    };
    let Ok(pk_bytes) = <[u8; 32]>::try_from(pk_vec.as_slice()) else {
        return malformed();
    };
    let pk_hex = crate::store::hex(&pk_bytes);
    if pk_hex != pkg.author {
        return malformed();
    }
    let Ok(verifying_key) = VerifyingKey::from_bytes(&pk_bytes) else {
        return malformed();
    };
    let Ok(sig_vec) = URL_SAFE_NO_PAD.decode(&pkg.signature) else {
        return malformed();
    };
    let Ok(sig_bytes) = <[u8; 64]>::try_from(sig_vec.as_slice()) else {
        return malformed();
    };
    if !(2..=MAX_SKILL_PACKAGE_FILES).contains(&pkg.files.len()) {
        return malformed();
    }

    let mut prev_path: Option<&str> = None;
    let mut total_bytes = 0usize;
    let mut has_plugin_json = false;
    let mut skill_dirs = BTreeSet::<String>::new();
    let mut resource_dirs = Vec::<String>::new();
    let mut skills = Vec::<SkillPackageSummary>::new();
    let mut decoded_files = Vec::<DecodedSkillFile>::with_capacity(pkg.files.len());
    let mut file_digests = Vec::<(&str, String)>::with_capacity(pkg.files.len());

    for entry in &pkg.files {
        if let Some(prev) = prev_path {
            if !(prev < entry.path.as_str()) {
                return malformed();
            }
        }
        prev_path = Some(entry.path.as_str());
        let Ok(file_bytes) = STANDARD.decode(&entry.content_b64) else {
            return malformed();
        };
        if file_bytes.len() > MAX_SKILL_FILE_BYTES {
            return malformed();
        }
        let Some(next_total) = total_bytes.checked_add(file_bytes.len()) else {
            return malformed();
        };
        total_bytes = next_total;
        if total_bytes > MAX_SKILL_PACKAGE_BYTES {
            return malformed();
        }

        if entry.path == "plugin.json" {
            if !validate_plugin_json_bytes(&file_bytes, &pkg.plugin_name) {
                return malformed();
            }
            has_plugin_json = true;
        } else if entry.path == "README.md" {
            if std::str::from_utf8(&file_bytes).is_err() {
                return malformed();
            }
        } else if let Some(rest) = entry.path.strip_prefix("skills/") {
            let Some((dir, inner)) = rest.split_once('/') else {
                return malformed();
            };
            if !valid_skill_slug(dir) {
                return malformed();
            }
            if inner == "SKILL.md" {
                let Ok(text) = std::str::from_utf8(&file_bytes) else {
                    return malformed();
                };
                let parsed = read_frontmatter_str(Path::new(&entry.path), text);
                if !parsed.valid() || parsed.name.as_deref() != Some(dir) {
                    return malformed();
                }
                let Some(description) = parsed.description else {
                    return malformed();
                };
                skill_dirs.insert(dir.to_string());
                skills.push(SkillPackageSummary {
                    name: dir.to_string(),
                    description,
                });
            } else if let Some(subpath) = inner.strip_prefix("references/") {
                if !valid_subpath(subpath) || std::str::from_utf8(&file_bytes).is_err() {
                    return malformed();
                }
                resource_dirs.push(dir.to_string());
            } else if let Some(subpath) = inner.strip_prefix("assets/") {
                if !valid_subpath(subpath) {
                    return malformed();
                }
                resource_dirs.push(dir.to_string());
            } else {
                return malformed();
            }
        } else {
            return malformed();
        }

        file_digests.push((entry.path.as_str(), sha256_hex(&file_bytes)));
        decoded_files.push(DecodedSkillFile {
            path: entry.path.clone(),
            bytes: file_bytes,
        });
    }

    if !has_plugin_json || skills.is_empty() {
        return malformed();
    }
    if resource_dirs.iter().any(|dir| !skill_dirs.contains(dir)) {
        return malformed();
    }

    let canonical = match pq_pair.as_ref() {
        Some((pq_pk_hex, _, _)) => canonical_payload_v2(
            &pkg.plugin_name,
            pkg.version_index,
            &pkg.title,
            &pkg.timestamp,
            &pkg.author,
            pq_pk_hex,
            &file_digests,
        ),
        None => canonical_payload_v1(
            &pkg.plugin_name,
            pkg.version_index,
            &pkg.title,
            &pkg.timestamp,
            &pkg.author,
            &file_digests,
        ),
    };
    let computed_hash = sha256_hex(canonical.as_bytes());
    let verdict = if computed_hash != pkg.content_hash {
        SkillPackageVerdict::Tampered
    } else if verifying_key
        .verify(canonical.as_bytes(), &Signature::from_bytes(&sig_bytes))
        .is_err()
        || pq_pair
            .as_ref()
            .is_some_and(|(_, pq_pk_bytes, pq_sig_bytes)| {
                !verify_pq_payload(
                    ProofSuite::HybridMlDsa65,
                    pq_pk_bytes,
                    canonical.as_bytes(),
                    SKILL_PACKAGE_V2_CTX,
                    pq_sig_bytes,
                )
            })
    {
        SkillPackageVerdict::BadSignature
    } else {
        SkillPackageVerdict::Verified
    };

    SkillPackageVerification {
        verdict,
        author: pkg.author,
        plugin_name: pkg.plugin_name,
        version_index: pkg.version_index,
        title: clean_title.to_string(),
        timestamp: pkg.timestamp,
        content_hash: pkg.content_hash,
        skills,
        files: decoded_files,
    }
}

/// Write verified files into a clean destination folder for `PluginService` staging.
pub fn extract_verified_package(
    verified: &SkillPackageVerification,
    destination: &Path,
) -> Result<(), String> {
    if verified.verdict != SkillPackageVerdict::Verified {
        return Err("cannot extract unverified skill package".into());
    }
    crate::library_fs::create_dir_all(destination)
        .map_err(|error| format!("cannot create staging directory: {error}"))?;
    for file in &verified.files {
        let relative = Path::new(&file.path);
        if relative.is_absolute()
            || relative
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(format!("unsafe file path '{}'", file.path));
        }
        let target = destination.join(relative);
        if let Some(parent) = target.parent() {
            crate::library_fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create folder '{}': {error}", parent.display()))?;
        }
        crate::library_fs::write(&target, &file.bytes)
            .map_err(|error| format!("cannot write '{}': {error}", file.path))?;
    }
    Ok(())
}

/// Extracted human-readable entry for one `SKILL.md` in a verified Store skill package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDefinitionEntry {
    pub name: String,
    pub description: String,
    pub path: String,
    pub body_markdown: String,
}

/// Extracted bundled supporting file (`references/*`, `assets/*`, `README.md`, or `plugin.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDefinitionFile {
    pub path: String,
    pub kind: String,
    pub text: Option<String>,
    pub size_bytes: usize,
}

/// Verified, client-inspectable contents of a Store skill package (REQ-PAP-457, DET-PAP-480).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDefinitionView {
    pub plugin_name: String,
    pub version_index: u64,
    pub title: String,
    pub author: String,
    pub skills: Vec<SkillDefinitionEntry>,
    pub files: Vec<SkillDefinitionFile>,
}

/// Strip a leading YAML frontmatter block (`--- ... ---`) and leading blank lines from Markdown.
fn strip_frontmatter(raw: &str) -> &str {
    let rest = if let Some(after) = raw.strip_prefix("---\r\n") {
        after
    } else if let Some(after) = raw.strip_prefix("---\n") {
        after
    } else {
        return raw;
    };
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim_end_matches(&['\r', '\n'][..]) == "---" {
            return rest[offset..].trim_start_matches(&['\r', '\n'][..]);
        }
    }
    raw
}

fn classify_skill_file(path: &str) -> &'static str {
    if path == "plugin.json" {
        "manifest"
    } else if path == "README.md" {
        "readme"
    } else if path.contains("/references/") {
        "reference"
    } else {
        "asset"
    }
}

/// Project a verified `papyrus-skill-package-v1` bundle into readable instructions and bundled files.
pub fn extract_skill_definition(verified: &SkillPackageVerification) -> SkillDefinitionView {
    let mut skills = Vec::with_capacity(verified.skills.len());
    let mut skill_paths = BTreeSet::new();
    for skill in &verified.skills {
        let path = format!("skills/{}/SKILL.md", skill.name);
        let body_markdown = verified
            .files
            .iter()
            .find(|file| file.path == path)
            .and_then(|file| std::str::from_utf8(&file.bytes).ok())
            .map(strip_frontmatter)
            .unwrap_or_default()
            .to_string();
        skill_paths.insert(path.clone());
        skills.push(SkillDefinitionEntry {
            name: skill.name.clone(),
            description: skill.description.clone(),
            path,
            body_markdown,
        });
    }
    let files = verified
        .files
        .iter()
        .filter(|file| !skill_paths.contains(&file.path))
        .map(|file| SkillDefinitionFile {
            path: file.path.clone(),
            kind: classify_skill_file(&file.path).to_string(),
            text: std::str::from_utf8(&file.bytes).ok().map(str::to_string),
            size_bytes: file.bytes.len(),
        })
        .collect();
    SkillDefinitionView {
        plugin_name: verified.plugin_name.clone(),
        version_index: verified.version_index,
        title: verified.title.clone(),
        author: verified.author.clone(),
        skills,
        files,
    }
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Render a paper-and-ink Store card picture HTML for `library_thumbnails::render_picture`.
pub fn render_skill_card_html(
    title: &str,
    author_name: &str,
    version_index: u64,
    summary: &str,
    skills: &[SkillPackageSummary],
) -> String {
    let commands = skills
        .iter()
        .take(4)
        .map(|skill| {
            format!(
                "<div class=\"cmd\"><span class=\"slash\">/{}</span><span class=\"desc\">{}</span></div>",
                escape_html(&skill.name),
                escape_html(&skill.description),
            )
        })
        .collect::<Vec<_>>()
        .join("");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
        *{{box-sizing:border-box;margin:0;padding:0}}\
        body{{width:424px;height:600px;padding:34px 30px;background:#faf8f4;color:#1e1c18;\
        font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;flex-direction:column;justify-content:space-between;}}\
        .eyebrow{{font-size:12px;letter-spacing:.08em;text-transform:uppercase;color:#6c655a;font-weight:600;margin-bottom:10px;}}\
        h1{{font-size:26px;line-height:1.2;font-weight:700;margin-bottom:12px;color:#181612;}}\
        .summary{{font-size:14px;line-height:1.5;color:#413c34;margin-bottom:18px;}}\
        .commands{{border-top:1px solid #e4dfd5;padding-top:14px;display:flex;flex-direction:column;gap:10px;}}\
        .cmd{{background:#f2eee6;border:1px solid #dfd9cd;border-radius:8px;padding:10px 12px;}}\
        .slash{{display:block;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:14px;font-weight:700;color:#27538a;margin-bottom:4px;}}\
        .desc{{display:block;font-size:12px;line-height:1.4;color:#4a443b;}}\
        .foot{{border-top:1px solid #e4dfd5;padding-top:12px;font-size:12px;color:#6c655a;display:flex;justify-content:space-between;}}\
        </style></head><body>\
        <div><div class=\"eyebrow\">Papyrus Skill</div><h1>{}</h1><p class=\"summary\">{}</p><div class=\"commands\">{}</div></div>\
        <div class=\"foot\"><span>{}</span><span>v{}</span></div></body></html>",
        escape_html(title),
        escape_html(summary),
        commands,
        escape_html(author_name),
        version_index,
    )
}

/// Render a safe, read-only, HTML-escaped owner review preview of a verified
/// Store skill package (every file path and text file visible, no active script).
pub fn render_skill_review_html(verified: &SkillPackageVerification) -> String {
    let skills_html = verified
        .skills
        .iter()
        .map(|skill| {
            format!(
                "<li><code>/{}</code> — {}</li>",
                escape_html(&skill.name),
                escape_html(&skill.description)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let files_html = verified
        .files
        .iter()
        .map(|file| {
            let body = match std::str::from_utf8(&file.bytes) {
                Ok(text) => format!("<pre>{}</pre>", escape_html(text)),
                Err(_) => format!(
                    "<p class=\"muted\">Binary asset ({} bytes)</p>",
                    file.bytes.len()
                ),
            };
            format!(
                "<section class=\"file\"><h3>{}</h3>{}</section>",
                escape_html(&file.path),
                body
            )
        })
        .collect::<Vec<_>>()
        .join("");

    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
        body{{margin:0;padding:24px;background:#faf8f4;color:#1e1c18;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;line-height:1.5;}}\
        h1{{font-size:20px;margin:0 0 6px;}}h2{{font-size:15px;margin:18px 0 8px;}}h3{{font-size:13px;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;margin:0 0 8px;color:#27538a;}}\
        .meta{{font-size:13px;color:#5a544a;margin:0 0 14px;}}\
        .file{{background:#fff;border:1px solid #dfd9cd;border-radius:8px;padding:12px 14px;margin-bottom:12px;}}\
        pre{{white-space:pre-wrap;word-break:break-word;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;line-height:1.45;margin:0;}}\
        .muted{{font-size:12px;color:#6c655a;margin:0;}}\
        </style></head><body>\
        <h1>{}</h1>\
        <p class=\"meta\">Plugin <code>{}</code> · Version {} · Signed by <code>{}</code></p>\
        <h2>Skills</h2><ul>{}</ul>\
        <h2>Package files ({})</h2>{}\
        </body></html>",
        escape_html(&verified.title),
        escape_html(&verified.plugin_name),
        verified.version_index,
        escape_html(&verified.author),
        skills_html,
        verified.files.len(),
        files_html,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_identity() -> (tempfile::TempDir, NodeIdentity) {
        let dir = tempfile::tempdir().unwrap();
        let id = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        (dir, id)
    }

    fn write_sample_plugin(root: &Path, name: &str) {
        std::fs::create_dir_all(root.join("skills/ste/references")).unwrap();
        std::fs::write(
            root.join("plugin.json"),
            serde_json::to_vec(&serde_json::json!({
                "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
                "name": name,
                "version": "1.0.0",
                "description": "STE skill"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            root.join("skills/ste/SKILL.md"),
            "---\nname: ste\ndescription: Write in Simplified Technical English.\n---\n\n# STE\n\nUse active voice.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("skills/ste/references/writing-rules.md"),
            "# Rules\n\nKeep sentences short.\n",
        )
        .unwrap();
    }

    #[test]
    fn ut_pap_1199_signed_skill_package_roundtrip_and_rejections() {
        // CONFORMANCE: REQ-PAP-456 / UT-PAP-1199
        // COUNTEREXAMPLE: tampered file bytes verify, bad signatures verify, mcp.json
        // or scripts/ are packed/accepted, or <script> tags render unescaped in review preview.
        let (_dir, id) = test_identity();
        let pkg_dir = tempfile::tempdir().unwrap();
        write_sample_plugin(pkg_dir.path(), "simplified-technical-english");

        let bytes = build_signed_skill_package(
            pkg_dir.path(),
            &id,
            1,
            "Simplified Technical English (/ste)",
            "2026-12-08T10:00:00Z",
        )
        .unwrap();
        let verified = verify_signed_skill_package(&bytes);
        assert_eq!(verified.verdict, SkillPackageVerdict::Verified);
        assert_eq!(verified.plugin_name, "simplified-technical-english");
        assert_eq!(verified.version_index, 1);
        assert_eq!(verified.author, id.fingerprint());
        assert_eq!(verified.skills.len(), 1);
        assert_eq!(verified.skills[0].name, "ste");

        // Tampered file content without hash update -> Tampered
        let mut parsed: SignedSkillPackage = serde_json::from_slice(&bytes).unwrap();
        parsed.files[2].content_b64 = STANDARD.encode(b"# Tampered\n");
        let tampered_bytes = serde_json::to_vec(&parsed).unwrap();
        assert_eq!(
            verify_signed_skill_package(&tampered_bytes).verdict,
            SkillPackageVerdict::Tampered
        );

        // Bad signature -> BadSignature
        let mut forged: SignedSkillPackage = serde_json::from_slice(&bytes).unwrap();
        let first = forged.signature.as_bytes()[0];
        let flipped = if first == b'A' { 'B' } else { 'A' };
        forged.signature = format!("{flipped}{}", &forged.signature[1..]);
        let forged_bytes = serde_json::to_vec(&forged).unwrap();
        assert_eq!(
            verify_signed_skill_package(&forged_bytes).verdict,
            SkillPackageVerdict::BadSignature
        );

        // Disallowed mcp.json and scripts/ are refused when building
        let with_mcp = tempfile::tempdir().unwrap();
        write_sample_plugin(with_mcp.path(), "with-mcp");
        std::fs::write(with_mcp.path().join("mcp.json"), "{}").unwrap();
        assert!(
            build_signed_skill_package(with_mcp.path(), &id, 1, "Bad", "2026-12-08T10:00:00Z")
                .is_err()
        );

        let with_script = tempfile::tempdir().unwrap();
        write_sample_plugin(with_script.path(), "with-script");
        std::fs::create_dir_all(with_script.path().join("skills/ste/scripts")).unwrap();
        std::fs::write(
            with_script.path().join("skills/ste/scripts/run.sh"),
            "#!/bin/sh\n",
        )
        .unwrap();
        assert!(build_signed_skill_package(
            with_script.path(),
            &id,
            1,
            "Bad",
            "2026-12-08T10:00:00Z"
        )
        .is_err());

        // HTML escaping in review preview
        let xss_dir = tempfile::tempdir().unwrap();
        write_sample_plugin(xss_dir.path(), "xss-test");
        std::fs::write(
            xss_dir.path().join("skills/ste/SKILL.md"),
            "---\nname: ste\ndescription: <script>alert(1)</script>\n---\n\n<script>evil()</script>\n",
        )
        .unwrap();
        let xss_bytes = build_signed_skill_package(
            xss_dir.path(),
            &id,
            1,
            "<script>title()</script>",
            "2026-12-08T10:00:00Z",
        )
        .unwrap();
        let xss_verified = verify_signed_skill_package(&xss_bytes);
        assert_eq!(xss_verified.verdict, SkillPackageVerdict::Verified);
        let preview_html = render_skill_review_html(&xss_verified);
        assert!(!preview_html.contains("<script>"));
        assert!(preview_html.contains("&lt;script&gt;evil()&lt;/script&gt;"));
    }

    #[test]
    fn ut_pap_1199_ste_example_plugin_valid_and_packable() {
        // CONFORMANCE: REQ-PAP-457 / UT-PAP-1199
        // COUNTEREXAMPLE: the /ste example plugin fails discovery, misses a reference guide,
        // or cannot be packed into a verified papyrus-skill-package-v1 bundle.
        let root = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/simplified-technical-english");
        assert!(!root.join("mcp.json").exists());
        let catalog = SkillCatalog::discover(
            &root,
            "ste-inst",
            "ste-content",
            "simplified-technical-english",
            Some("1.0.0".into()),
            true,
            &BTreeSet::from(["ste".to_string()]),
        )
        .unwrap();
        assert!(catalog.diagnostics().is_empty());
        assert_eq!(catalog.descriptors().len(), 1);
        let ste = &catalog.descriptors()[0];
        assert_eq!(ste.name.as_deref(), Some("ste"));
        assert!(ste.valid && ste.effective_enabled);
        let refs: Vec<&str> = ste
            .resources
            .iter()
            .map(|r| r.relative_path.as_str())
            .collect();
        assert_eq!(
            refs,
            [
                "references/rewrite-checklist.md",
                "references/word-substitutions.md",
                "references/writing-rules.md",
            ]
        );
        let activated = catalog.activate(&ste.route, "ste-content").unwrap();
        assert!(activated
            .instructions
            .contains("Simplified Technical English"));

        let (_dir, id) = test_identity();
        let packed = build_signed_skill_package(
            &root,
            &id,
            1,
            "Simplified Technical English (/ste)",
            "2026-12-08T10:00:00Z",
        )
        .unwrap();
        let verified = verify_signed_skill_package(&packed);
        assert_eq!(verified.verdict, SkillPackageVerdict::Verified);
        assert_eq!(verified.plugin_name, "simplified-technical-english");
        assert_eq!(verified.skills[0].name, "ste");
    }

    #[test]
    fn ut_pap_1199_skill_definition_extracts_instructions_and_references() {
        // CONFORMANCE: REQ-PAP-457 / UT-PAP-1199
        // COUNTEREXAMPLE: extract_skill_definition leaks YAML frontmatter into body_markdown,
        // omits bundled references/manifest, or fabricates UTF-8 text for binary assets.
        let (_dir, id) = test_identity();
        let pkg_dir = tempfile::tempdir().unwrap();
        write_sample_plugin(pkg_dir.path(), "ste-preview");
        std::fs::write(pkg_dir.path().join("README.md"), "# Readme\n\nOverview.\n").unwrap();
        let asset_dir = pkg_dir.path().join("skills/ste/assets");
        std::fs::create_dir_all(&asset_dir).unwrap();
        let png_bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x00, 0xff];
        std::fs::write(asset_dir.join("badge.png"), &png_bytes).unwrap();

        let bytes = build_signed_skill_package(
            pkg_dir.path(),
            &id,
            1,
            "STE Preview",
            "2026-12-08T10:00:00Z",
        )
        .unwrap();
        let verified = verify_signed_skill_package(&bytes);
        assert_eq!(verified.verdict, SkillPackageVerdict::Verified);

        let view = extract_skill_definition(&verified);
        assert_eq!(view.plugin_name, "ste-preview");
        assert_eq!(view.skills.len(), 1);
        assert_eq!(view.skills[0].name, "ste");
        assert_eq!(view.skills[0].path, "skills/ste/SKILL.md");
        assert!(!view.skills[0].body_markdown.starts_with("---"));
        assert!(view.skills[0].body_markdown.contains("# STE"));
        assert!(view.skills[0].body_markdown.contains("Use active voice."));

        let ref_file = view
            .files
            .iter()
            .find(|f| f.path == "skills/ste/references/writing-rules.md")
            .unwrap();
        assert_eq!(ref_file.kind, "reference");
        assert_eq!(
            ref_file.text.as_deref(),
            Some("# Rules\n\nKeep sentences short.\n")
        );
        let manifest = view.files.iter().find(|f| f.path == "plugin.json").unwrap();
        assert_eq!(manifest.kind, "manifest");
        assert!(manifest.text.is_some());
        let readme = view.files.iter().find(|f| f.path == "README.md").unwrap();
        assert_eq!(readme.kind, "readme");
        let binary = view
            .files
            .iter()
            .find(|f| f.path == "skills/ste/assets/badge.png")
            .unwrap();
        assert_eq!(binary.kind, "asset");
        assert_eq!(binary.text, None);
        assert_eq!(binary.size_bytes, png_bytes.len());
    }

    #[test]
    fn ut_pap_1218_skill_package_v2_hybrid_signatures_and_v1_compat() {
        // CONFORMANCE: REQ-PAP-080 / UT-PAP-1218
        // COUNTEREXAMPLE: `build_signed_skill_package` emits v1 without ML-DSA-65, a corrupted
        // ML-DSA-65 signature still yields `Verified`, or hybrid fields are accepted on v1.
        let (_dir, id) = test_identity();
        let pkg_dir = tempfile::tempdir().unwrap();
        write_sample_plugin(pkg_dir.path(), "hybrid-skill");
        let bytes = build_signed_skill_package(
            pkg_dir.path(),
            &id,
            1,
            "Hybrid Skill",
            "2026-12-10T10:00:00Z",
        )
        .unwrap();
        let mut envelope: SignedSkillPackage = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(envelope.format, SKILL_PACKAGE_FORMAT);
        assert_eq!(envelope.alg.as_deref(), Some(SKILL_PACKAGE_ALG_V2));
        assert!(envelope.pq_public_key.is_some());
        assert!(envelope.pq_signature.is_some());
        assert_eq!(
            verify_signed_skill_package(&bytes).verdict,
            SkillPackageVerdict::Verified
        );

        // Corrupt ML-DSA-65 signature -> BadSignature.
        let mut bad_pq_sig = envelope.clone();
        let mut sig = bad_pq_sig.pq_signature.clone().unwrap();
        let replacement = if sig.starts_with('a') { "b" } else { "a" };
        sig.replace_range(0..1, replacement);
        bad_pq_sig.pq_signature = Some(sig);
        assert_eq!(
            verify_signed_skill_package(&serde_json::to_vec(&bad_pq_sig).unwrap()).verdict,
            SkillPackageVerdict::BadSignature
        );

        // Downgrade v2 to v1 while retaining PQ fields -> Malformed.
        envelope.format = SKILL_PACKAGE_FORMAT_V1.into();
        assert_eq!(
            verify_signed_skill_package(&serde_json::to_vec(&envelope).unwrap()).verdict,
            SkillPackageVerdict::Malformed
        );

        // Clean legacy v1 payload remains accepted for transition compatibility.
        let canonical_v1 = canonical_payload_v1(
            &envelope.plugin_name,
            envelope.version_index,
            &envelope.title,
            &envelope.timestamp,
            &envelope.author,
            &envelope
                .files
                .iter()
                .map(|f| {
                    (
                        f.path.as_str(),
                        sha256_hex(&STANDARD.decode(&f.content_b64).unwrap()),
                    )
                })
                .collect::<Vec<_>>(),
        );
        let legacy = SignedSkillPackage {
            format: SKILL_PACKAGE_FORMAT_V1.into(),
            alg: None,
            plugin_name: envelope.plugin_name,
            version_index: envelope.version_index,
            title: envelope.title,
            timestamp: envelope.timestamp,
            author: envelope.author,
            public_key: envelope.public_key,
            pq_public_key: None,
            files: envelope.files,
            content_hash: sha256_hex(canonical_v1.as_bytes()),
            signature: URL_SAFE_NO_PAD.encode(id.sign(canonical_v1.as_bytes()).to_bytes()),
            pq_signature: None,
        };
        assert_eq!(
            verify_signed_skill_package(&serde_json::to_vec(&legacy).unwrap()).verdict,
            SkillPackageVerdict::Verified
        );
    }
}
