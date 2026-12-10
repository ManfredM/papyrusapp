//! Detached PQC release checksum manifest signer and verifier CLI
//! (`REQ-PAP-080`, `DET-PAP-050`, issue #2219).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use papyrus_proof::hex_decode;
use papyrus_proof::release_sig::{
    derive_release_public_key_bundle, sign_release_manifest, verify_release_signature,
    ReleasePublicKeyBundle, ReleaseSignature,
};
use zeroize::Zeroizing;

fn read_seed_from_env(var_name: &str) -> Result<Zeroizing<[u8; 32]>, String> {
    let raw = Zeroizing::new(
        env::var(var_name).map_err(|_| format!("environment variable {var_name} is not set"))?,
    );
    let trimmed = raw.trim();
    if trimmed.len() != 64 {
        return Err(format!("{var_name} must be 64 hex chars (256-bit seed)"));
    }
    let bytes = Zeroizing::new(
        hex_decode(trimmed).map_err(|_| format!("{var_name} is not valid hexadecimal"))?,
    );
    let arr: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| format!("{var_name} must decode to 32 bytes"))?;
    Ok(Zeroizing::new(arr))
}

fn manifest_file_name(path: &Path) -> Result<String, String> {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "manifest path has no valid UTF-8 filename: {}",
                path.display()
            )
        })
}

fn next_arg(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let subcommand = args.next().ok_or_else(|| {
        "usage: papyrus-release-sign <public-key|sign|verify> [options]".to_string()
    })?;

    match subcommand.as_str() {
        "public-key" => {
            let mut seed_env: Option<String> = None;
            let mut out_path: Option<PathBuf> = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--seed-env" => seed_env = Some(next_arg(&mut args, "--seed-env")?),
                    "--out" => out_path = Some(PathBuf::from(next_arg(&mut args, "--out")?)),
                    other => return Err(format!("unknown argument for public-key: {other}")),
                }
            }
            let var_name = seed_env.ok_or("--seed-env is required")?;
            let seed = read_seed_from_env(&var_name)?;
            let bundle = derive_release_public_key_bundle(&seed);
            let mut encoded = serde_json::to_string_pretty(&bundle).map_err(|e| e.to_string())?;
            encoded.push('\n');
            if let Some(path) = out_path {
                fs::write(&path, encoded.as_bytes())
                    .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            } else {
                print!("{encoded}");
            }
            Ok(())
        }
        "sign" => {
            let mut version: Option<String> = None;
            let mut manifest_path: Option<PathBuf> = None;
            let mut seed_env: Option<String> = None;
            let mut out_path: Option<PathBuf> = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--version" => version = Some(next_arg(&mut args, "--version")?),
                    "--manifest" => {
                        manifest_path = Some(PathBuf::from(next_arg(&mut args, "--manifest")?))
                    }
                    "--seed-env" => seed_env = Some(next_arg(&mut args, "--seed-env")?),
                    "--out" => out_path = Some(PathBuf::from(next_arg(&mut args, "--out")?)),
                    other => return Err(format!("unknown argument for sign: {other}")),
                }
            }
            let version = version.ok_or("--version is required")?;
            let manifest_path = manifest_path.ok_or("--manifest is required")?;
            let seed_env = seed_env.ok_or("--seed-env is required")?;
            let out_path = out_path.ok_or("--out is required")?;

            let seed = read_seed_from_env(&seed_env)?;
            let manifest_bytes = fs::read(&manifest_path)
                .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
            let name = manifest_file_name(&manifest_path)?;
            let sig = sign_release_manifest(&seed, &version, &name, &manifest_bytes)
                .map_err(|e| e.to_string())?;
            let mut encoded = serde_json::to_string_pretty(&sig).map_err(|e| e.to_string())?;
            encoded.push('\n');
            fs::write(&out_path, encoded.as_bytes())
                .map_err(|e| format!("failed to write {}: {e}", out_path.display()))?;
            println!("signed {name} (version {version}, key_id {})", sig.key_id);
            Ok(())
        }
        "verify" => {
            let mut manifest_path: Option<PathBuf> = None;
            let mut sig_path: Option<PathBuf> = None;
            let mut pubkey_path: Option<PathBuf> = None;
            let mut version: Option<String> = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--manifest" => {
                        manifest_path = Some(PathBuf::from(next_arg(&mut args, "--manifest")?))
                    }
                    "--signature" => {
                        sig_path = Some(PathBuf::from(next_arg(&mut args, "--signature")?))
                    }
                    "--public-key" => {
                        pubkey_path = Some(PathBuf::from(next_arg(&mut args, "--public-key")?))
                    }
                    "--version" => version = Some(next_arg(&mut args, "--version")?),
                    other => return Err(format!("unknown argument for verify: {other}")),
                }
            }
            let manifest_path = manifest_path.ok_or("--manifest is required")?;
            let sig_path = sig_path.ok_or("--signature is required")?;
            let pubkey_path = pubkey_path.ok_or("--public-key is required")?;

            let manifest_bytes = fs::read(&manifest_path)
                .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
            let sig_bytes = fs::read(&sig_path)
                .map_err(|e| format!("failed to read {}: {e}", sig_path.display()))?;
            let pubkey_bytes = fs::read(&pubkey_path)
                .map_err(|e| format!("failed to read {}: {e}", pubkey_path.display()))?;

            let sig: ReleaseSignature = serde_json::from_slice(&sig_bytes)
                .map_err(|e| format!("invalid signature JSON {}: {e}", sig_path.display()))?;
            let pubkey: ReleasePublicKeyBundle = serde_json::from_slice(&pubkey_bytes)
                .map_err(|e| format!("invalid public key JSON {}: {e}", pubkey_path.display()))?;
            let name = manifest_file_name(&manifest_path)?;

            verify_release_signature(&name, &manifest_bytes, &sig, &pubkey, version.as_deref())
                .map_err(|e| e.to_string())?;
            println!(
                "verified {name} (version {}, alg {}, key_id {})",
                sig.version, sig.alg, sig.key_id
            );
            Ok(())
        }
        other => Err(format!("unknown subcommand: {other}")),
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("papyrus-release-sign: {err}");
        process::exit(1);
    }
}
