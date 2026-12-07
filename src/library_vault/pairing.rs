//! Zero-knowledge browser/device pairing and 1-click handoff (REQ-PAP-446,
//! DET-PAP-467, issue #1964).
//!
//! Matches `web/vault-sync.js` WebCrypto formats so Desktop (`Settings → Vault`)
//! and Papyrus Web pair directly via Cloudflare Store without ever exposing
//! Vault keys or AI keys to the Store.

use std::collections::BTreeMap;

use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use hkdf::Hkdf;
use ring::{
    agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, ECDH_P256},
    rand::SystemRandom,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::keys::VaultKey;
use crate::secrets;

pub const PRODUCTION_WEB_ORIGIN: &str = "https://app.papyrusapp.net";
pub const WEB_URL_ENV: &str = "PAPYRUS_WEB_URL";
const SHORT_ALPHABET: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

#[derive(Serialize, Deserialize)]
struct PairingEnvelope {
    v: u8,
    iv: String,
    ct: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SecretBundle<'a> {
    vault_master_key_b64: String,
    provider_keys: BTreeMap<&'a str, String>,
}

fn development_build() -> bool {
    cfg!(any(test, debug_assertions, feature = "development-build"))
}

pub fn web_base_from(value: Option<&str>, development: bool) -> String {
    let Some(raw) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return PRODUCTION_WEB_ORIGIN.into();
    };
    if !development {
        return PRODUCTION_WEB_ORIGIN.into();
    }
    let Ok(url) = reqwest::Url::parse(raw) else {
        return PRODUCTION_WEB_ORIGIN.into();
    };
    let allowed = match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost")),
        _ => false,
    };
    if !allowed {
        return PRODUCTION_WEB_ORIGIN.into();
    }
    url.origin().ascii_serialization()
}

pub fn web_app_base() -> String {
    web_base_from(
        std::env::var(WEB_URL_ENV).ok().as_deref(),
        development_build(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPairingInput {
    pub short_code: String,
    pub pk_commit: Option<String>,
}

fn is_b64url_43(s: &str) -> bool {
    s.len() == 43
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn parse_pairing_input(raw: &str) -> Result<ParsedPairingInput, String> {
    let trimmed = raw.trim();
    let (without_scheme, pk_commit) =
        if trimmed.len() >= 18 && trimmed[..18].eq_ignore_ascii_case("papyrus-pair://v1/") {
            let rest = &trimmed[18..];
            if let Some((left, frag)) = rest.split_once('#') {
                let Some(pk) = frag.trim().strip_prefix("pk=") else {
                    return Err("Invalid Vault pairing QR code.".into());
                };
                if !is_b64url_43(pk) {
                    return Err("Invalid Vault pairing QR code.".into());
                }
                (left, Some(pk.to_string()))
            } else {
                (rest, None)
            }
        } else {
            if trimmed.contains('#') {
                return Err("Invalid Vault pairing QR code.".into());
            }
            (trimmed, None)
        };
    let compact: String = without_scheme
        .to_uppercase()
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .collect();
    if compact.len() != 8 || !compact.chars().all(|c| SHORT_ALPHABET.contains(c)) {
        return Err(
            "Enter the 8-character pairing code shown in the other browser or device.".into(),
        );
    }
    Ok(ParsedPairingInput {
        short_code: format!("{}-{}", &compact[..4], &compact[4..]),
        pk_commit,
    })
}

pub fn normalize_short_code(raw: &str) -> Result<String, String> {
    parse_pairing_input(raw).map(|parsed| parsed.short_code)
}

pub fn pk_commitment(pub_key_b64u: &str) -> Result<String, String> {
    let raw = URL_SAFE_NO_PAD
        .decode(pub_key_b64u.trim())
        .map_err(|_| "Requester pairing key is invalid.".to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(Sha256::digest(&raw)))
}

fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn verify_pk_commitment(pub_key_b64u: &str, expected_commit: &str) -> Result<(), String> {
    let actual = pk_commitment(pub_key_b64u)?;
    if !constant_time_eq_str(&actual, expected_commit.trim()) {
        return Err(
            "Pairing public key did not match the QR code. Possible tampering — pairing cancelled."
                .into(),
        );
    }
    Ok(())
}

pub fn compute_sas_commit(
    pair_id: &str,
    short_code: &str,
    requester_pub_b64u: &str,
    approver_pub_b64u: &str,
    approver_nonce_b64u: &str,
) -> String {
    let msg = format!(
        "papyrus-pair-sas-commit-v1\0{pair_id}\0{short_code}\0{requester_pub_b64u}\0{approver_pub_b64u}\0{approver_nonce_b64u}"
    );
    URL_SAFE_NO_PAD.encode(Sha256::digest(msg.as_bytes()))
}

pub fn compute_sas_code(
    pair_id: &str,
    short_code: &str,
    requester_pub_b64u: &str,
    approver_pub_b64u: &str,
    requester_nonce_b64u: &str,
    approver_nonce_b64u: &str,
) -> String {
    let msg = format!(
        "papyrus-pair-sas-v1\0{pair_id}\0{short_code}\0{requester_pub_b64u}\0{approver_pub_b64u}\0{requester_nonce_b64u}\0{approver_nonce_b64u}"
    );
    let digest = Sha256::digest(msg.as_bytes());
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{:03}-{:03}", num / 1000, num % 1000)
}

pub fn build_secret_bundle(
    vault_key: &VaultKey,
    include_provider_keys: bool,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let mut provider_keys = BTreeMap::new();
    if include_provider_keys {
        for (provider, account) in secrets::PROVIDER_KEYS {
            if let Some(val) = secrets::get(account) {
                let clean = val.trim();
                if !clean.is_empty() {
                    provider_keys.insert(provider, clean.to_string());
                }
            }
        }
    }
    let bundle = SecretBundle {
        vault_master_key_b64: STANDARD.encode(vault_key.expose()),
        provider_keys,
    };
    serde_json::to_vec(&bundle)
        .map(Zeroizing::new)
        .map_err(|e| format!("Cannot serialize pairing bundle: {e}"))
}

pub fn generate_sas_approver_keypair() -> Result<(EphemeralPrivateKey, String, String), String> {
    let rng = SystemRandom::new();
    let priv_key = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|_| "Failed to generate pairing key.".to_string())?;
    let pub_key = priv_key
        .compute_public_key()
        .map_err(|_| "Failed to derive pairing public key.".to_string())?;
    let approver_pub_b64u = URL_SAFE_NO_PAD.encode(pub_key.as_ref());
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|e| format!("Random generator failed: {e}"))?;
    let approver_nonce_b64u = URL_SAFE_NO_PAD.encode(nonce);
    Ok((priv_key, approver_pub_b64u, approver_nonce_b64u))
}

pub fn seal_ecdh_pairing_with_key(
    priv_key: EphemeralPrivateKey,
    pair_id: &str,
    short_code: &str,
    requester_pub_b64u: &str,
    payload_json: &[u8],
) -> Result<String, String> {
    let req_pub_bytes = URL_SAFE_NO_PAD
        .decode(requester_pub_b64u.trim())
        .map_err(|_| "Requester pairing key is invalid.".to_string())?;
    let peer_pub = UnparsedPublicKey::new(&ECDH_P256, &req_pub_bytes);
    let aes_key_bytes = agreement::agree_ephemeral(priv_key, &peer_pub, |shared| {
        let salt = format!("papyrus-device-pair-v1\0{pair_id}");
        let hkdf = Hkdf::<Sha256>::new(Some(salt.as_bytes()), shared);
        let mut okm = Zeroizing::new([0u8; 32]);
        hkdf.expand(b"pairing-aes-gcm-256", &mut *okm)
            .expect("32 bytes is valid HKDF output length");
        okm
    })
    .map_err(|_| "Requester pairing key is not a valid P-256 key.".to_string())?;

    let mut iv = [0u8; 12];
    getrandom::fill(&mut iv).map_err(|e| format!("Random generator failed: {e}"))?;
    let aad = format!("papyrus-pair-payload-v1\0{pair_id}\0{short_code}");
    let cipher = Aes256Gcm::new_from_slice(&*aes_key_bytes).expect("AES-256 key size");
    let ct = cipher
        .encrypt(
            &Nonce::from(iv),
            Payload {
                msg: payload_json,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "Failed to encrypt pairing bundle.".to_string())?;
    serde_json::to_string(&PairingEnvelope {
        v: 1,
        iv: URL_SAFE_NO_PAD.encode(iv),
        ct: URL_SAFE_NO_PAD.encode(ct),
    })
    .map_err(|e| e.to_string())
}

pub fn seal_ecdh_pairing(
    pair_id: &str,
    short_code: &str,
    requester_pub_b64u: &str,
    payload_json: &[u8],
) -> Result<(String, String), String> {
    let (priv_key, approver_pub_b64u, _) = generate_sas_approver_keypair()?;
    let envelope = seal_ecdh_pairing_with_key(
        priv_key,
        pair_id,
        short_code,
        requester_pub_b64u,
        payload_json,
    )?;
    Ok((approver_pub_b64u, envelope))
}

pub fn browser_launch_url(
    web_url_env: Option<&str>,
    store_test_key_env: Option<&str>,
    development: bool,
) -> String {
    let mut url = web_base_from(web_url_env, development);
    if let Some(test_key) = crate::store_client::test_key_from(store_test_key_env, development) {
        url.push_str("#preview_key=");
        url.push_str(&test_key);
    }
    url
}

pub async fn open_browser_url(url: &str) -> Result<(), String> {
    const FAILED: &str = "Cannot open the system browser";
    let valid = (url.starts_with("https://") || url.starts_with("http://"))
        && !url.to_ascii_lowercase().contains("#connect=")
        && !url.chars().any(|c| c == '\0' || c.is_control());
    if !valid {
        return Err(FAILED.into());
    }
    #[cfg(target_os = "macos")]
    {
        let status = tokio::process::Command::new("/usr/bin/open")
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map_err(|_| FAILED.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(FAILED.into())
        }
    }
    #[cfg(target_os = "linux")]
    {
        let status = tokio::process::Command::new("xdg-open")
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map_err(|_| FAILED.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(FAILED.into())
        }
    }
    #[cfg(target_os = "windows")]
    {
        let target = url.to_owned();
        tokio::task::spawn_blocking(move || {
            use windows_sys::Win32::UI::Shell::{
                ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
            let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
            let file: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
            let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOASYNC;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.nShow = SW_SHOWNORMAL;
            if unsafe { ShellExecuteExW(&mut info) } != 0 {
                Ok(())
            } else {
                Err(FAILED.into())
            }
        })
        .await
        .map_err(|_| FAILED.to_string())?
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = url;
        Err(FAILED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_1154_ecdh_and_handoff_sealing_round_trip_and_rejects_bad_aad() {
        assert_eq!(normalize_short_code(" abcd efgh ").unwrap(), "ABCD-EFGH");
        assert_eq!(
            normalize_short_code("papyrus-pair://v1/abcd-efgh").unwrap(),
            "ABCD-EFGH"
        );
        assert_eq!(
            normalize_short_code("PAPYRUS-PAIR://V1/23456789").unwrap(),
            "2345-6789"
        );
        assert_eq!(normalize_short_code("2345-6789").unwrap(), "2345-6789");
        assert!(
            normalize_short_code("0000-1111").is_err(),
            "0 and 1 are excluded"
        );

        // Simulate requester P-256 ephemeral keypair
        let rng = SystemRandom::new();
        let req_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let req_pub_b64u = URL_SAFE_NO_PAD.encode(req_priv.compute_public_key().unwrap().as_ref());

        let vk = VaultKey::generate().unwrap();
        let bundle = build_secret_bundle(&vk, false).unwrap();
        let (approver_pub_b64u, envelope_json) =
            seal_ecdh_pairing("pair-1", "ABCD-EFGH", &req_pub_b64u, &bundle).unwrap();

        let approver_pub_bytes = URL_SAFE_NO_PAD.decode(&approver_pub_b64u).unwrap();
        let peer = UnparsedPublicKey::new(&ECDH_P256, &approver_pub_bytes);
        let aes_bytes = agreement::agree_ephemeral(req_priv, &peer, |shared| {
            let hk = Hkdf::<Sha256>::new(Some(b"papyrus-device-pair-v1\0pair-1"), shared);
            let mut okm = [0u8; 32];
            hk.expand(b"pairing-aes-gcm-256", &mut okm).unwrap();
            okm
        })
        .unwrap();

        let parsed: PairingEnvelope = serde_json::from_str(&envelope_json).unwrap();
        let iv: [u8; 12] = URL_SAFE_NO_PAD
            .decode(&parsed.iv)
            .unwrap()
            .try_into()
            .unwrap();
        let ct = URL_SAFE_NO_PAD.decode(&parsed.ct).unwrap();
        let cipher = Aes256Gcm::new_from_slice(&aes_bytes).unwrap();
        let plain = cipher
            .decrypt(
                &Nonce::from(iv),
                Payload {
                    msg: &ct,
                    aad: b"papyrus-pair-payload-v1\0pair-1\0ABCD-EFGH",
                },
            )
            .unwrap();
        assert_eq!(&plain, &*bundle);
        assert!(cipher
            .decrypt(
                &Nonce::from(iv),
                Payload {
                    msg: &ct,
                    aad: b"papyrus-pair-payload-v1\0pair-1\0WXYZ-2345",
                },
            )
            .is_err());

        // Browser launch URL retires #connect= secrets and gates PAPYRUS_STORE_TEST_KEY on development builds (issue #2019).
        assert_eq!(
            browser_launch_url(
                Some("http://127.0.0.1:8787"),
                Some("secret-preview-key"),
                false,
            ),
            PRODUCTION_WEB_ORIGIN
        );
        let dev_url = browser_launch_url(
            Some("http://127.0.0.1:8787"),
            Some("secret-preview-key"),
            true,
        );
        assert_eq!(
            dev_url,
            "http://127.0.0.1:8787#preview_key=secret-preview-key"
        );
        assert!(!dev_url.contains("#connect="));
    }

    #[tokio::test]
    async fn ut_pap_1154_open_browser_url_rejects_connect_fragment_secrets() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1154
        // COUNTEREXAMPLE: open_browser_url passes #connect= bearer secret fragments to the OS launcher.
        assert!(
            open_browser_url("https://app.papyrusapp.net/#connect=pair.claim.key")
                .await
                .is_err()
        );
        assert!(
            open_browser_url("https://app.papyrusapp.net/#CONNECT=pair.claim.key")
                .await
                .is_err()
        );
    }

    #[test]
    fn ut_pap_1154_pk_commitment_and_vaudenay_sas_reject_substitution() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1154
        // COUNTEREXAMPLE: substituted requester_public_key passes QR #pk= commitment
        // verification or derives an identical 6-digit SAS code.
        let rng = SystemRandom::new();
        let req_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let req_pub = URL_SAFE_NO_PAD.encode(req_priv.compute_public_key().unwrap().as_ref());
        let att_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let att_pub = URL_SAFE_NO_PAD.encode(att_priv.compute_public_key().unwrap().as_ref());

        let commit = pk_commitment(&req_pub).unwrap();
        assert_eq!(commit.len(), 43);
        let parsed =
            parse_pairing_input(&format!("papyrus-pair://v1/abcd-efgh#pk={commit}")).unwrap();
        assert_eq!(parsed.short_code, "ABCD-EFGH");
        assert_eq!(parsed.pk_commit.as_deref(), Some(commit.as_str()));
        assert!(verify_pk_commitment(&req_pub, &commit).is_ok());
        assert!(verify_pk_commitment(&att_pub, &commit).is_err());
        assert!(parse_pairing_input("papyrus-pair://v1/abcd-efgh#pk=short").is_err());
        assert!(parse_pairing_input("abcd-efgh#pk=anything").is_err());

        let sas_commit =
            compute_sas_commit("pair-1", "ABCD-EFGH", &req_pub, &att_pub, "nonceA-12345678");
        assert_eq!(sas_commit.len(), 43);
        let code_honest = compute_sas_code(
            "pair-1",
            "ABCD-EFGH",
            &req_pub,
            &att_pub,
            "nonceR-12345678",
            "nonceA-12345678",
        );
        assert_eq!(code_honest.len(), 7);
        assert_eq!(code_honest.as_bytes()[3], b'-');
        let code_mitm = compute_sas_code(
            "pair-1",
            "ABCD-EFGH",
            &att_pub,
            &att_pub,
            "nonceR-12345678",
            "nonceA-12345678",
        );
        assert_ne!(code_honest, code_mitm);
    }
}
