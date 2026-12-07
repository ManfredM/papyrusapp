//! Vault QR / pairing URI validation for PapyrusMobile (`REQ-PAP-446`,
//! `DET-PAP-467`, `UT-PAP-1154`).
use serde::{Deserialize, Serialize};

const SHORT_ALPHABET: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const PRODUCTION_WEB_ORIGIN: &str = "https://app.papyrusapp.net";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VaultPairingUri {
    ShortCode {
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pk_commit: Option<String>,
    },
    Handoff {
        web_origin: String,
        pair_id: String,
        claim_secret: String,
        key_b64u: String,
        preview_key: Option<String>,
    },
}

fn is_b64url_token(s: &str, min_len: usize) -> bool {
    s.len() >= min_len
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl VaultPairingUri {
    pub fn parse(raw: &str) -> Result<Self, &'static str> {
        Self::parse_with_policy(raw, cfg!(debug_assertions))
    }

    pub fn parse_with_policy(raw: &str, allow_local_dev: bool) -> Result<Self, &'static str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 1024 {
            return Err("Invalid Vault pairing QR code");
        }
        if let Some(rest) = trimmed.strip_prefix("papyrus-pair://v1/").or_else(|| {
            (trimmed.len() >= 18 && trimmed[..18].eq_ignore_ascii_case("papyrus-pair://v1/"))
                .then(|| &trimmed[18..])
        }) {
            let (code_part, pk_commit) = match rest.split_once('#') {
                Some((left, frag)) => {
                    let Some(pk) = frag.trim().strip_prefix("pk=") else {
                        return Err("Invalid Vault pairing QR code");
                    };
                    if pk.len() != 43
                        || !pk
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    {
                        return Err("Invalid Vault pairing QR code");
                    }
                    (left, Some(pk.to_string()))
                }
                None => (rest, None),
            };
            let compact: String = code_part
                .to_ascii_uppercase()
                .chars()
                .filter(|c| *c != '-' && !c.is_whitespace())
                .collect();
            if compact.len() != 8 || !compact.chars().all(|c| SHORT_ALPHABET.contains(c)) {
                return Err("Invalid Vault pairing short code");
            }
            return Ok(Self::ShortCode {
                code: format!("{}-{}", &compact[..4], &compact[4..]),
                pk_commit,
            });
        }

        let parsed = url::Url::parse(trimmed).map_err(|_| "Unsupported Vault pairing URI")?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("Invalid handoff origin");
        }
        if parsed.query().is_some() || parsed.path() != "/" {
            return Err("Unsupported Vault pairing URI");
        }
        let origin = match parsed.scheme() {
            "https" => {
                let Some(host) = parsed.host_str() else {
                    return Err("Invalid handoff origin");
                };
                if !allow_local_dev {
                    if !host.eq_ignore_ascii_case("app.papyrusapp.net") || parsed.port().is_some() {
                        return Err("Untrusted handoff origin refused");
                    }
                    PRODUCTION_WEB_ORIGIN.to_string()
                } else {
                    parsed.origin().ascii_serialization()
                }
            }
            "http" => {
                if !allow_local_dev
                    || !matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
                {
                    return Err("Insecure handoff origin refused");
                }
                parsed.origin().ascii_serialization()
            }
            _ => return Err("Unsupported handoff scheme"),
        };

        let Some(raw_fragment) = parsed.fragment() else {
            return Err("Unsupported Vault pairing URI");
        };
        let Some(fragment) = raw_fragment.strip_prefix("connect=") else {
            return Err("Unsupported Vault pairing URI");
        };
        let mut amp_parts = fragment.split('&');
        let connect_part = amp_parts.next().unwrap_or("");
        let segs: Vec<&str> = connect_part.split('.').collect();
        if segs.len() != 3
            || !is_b64url_token(segs[0], 8)
            || !is_b64url_token(segs[1], 16)
            || !is_b64url_token(segs[2], 32)
        {
            return Err("Malformed handoff connect fragment");
        }
        let mut preview_key = None;
        for param in amp_parts {
            if let Some(val) = param.strip_prefix("preview_key=") {
                if !val.is_empty()
                    && val.len() <= 128
                    && val.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
                    })
                {
                    preview_key = Some(val.to_string());
                } else {
                    return Err("Malformed preview key");
                }
            }
        }
        Ok(Self::Handoff {
            web_origin: origin,
            pair_id: segs[0].to_string(),
            claim_secret: segs[1].to_string(),
            key_b64u: segs[2].to_string(),
            preview_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_1154_companion_parses_short_code_and_handoff_uris_and_rejects_invalid() {
        assert_eq!(
            VaultPairingUri::parse("papyrus-pair://v1/abcd-efgh").unwrap(),
            VaultPairingUri::ShortCode {
                code: "ABCD-EFGH".into(),
                pk_commit: None,
            }
        );
        let sample_commit = "abcdefghijklmnopqrstuvwxyz0123456789_-ABCDE";
        assert_eq!(sample_commit.len(), 43);
        assert_eq!(
            VaultPairingUri::parse(&format!("papyrus-pair://v1/abcd-efgh#pk={sample_commit}"))
                .unwrap(),
            VaultPairingUri::ShortCode {
                code: "ABCD-EFGH".into(),
                pk_commit: Some(sample_commit.into()),
            }
        );
        assert!(VaultPairingUri::parse("papyrus-pair://v1/abcd-efgh#pk=short").is_err());
        assert!(VaultPairingUri::parse("papyrus-pair://v1/abcd-efgh#other=abc").is_err());
        assert_eq!(
            VaultPairingUri::parse("https://app.papyrusapp.net/#connect=pairId1234.claimSecret1234567890.keyMaterial12345678901234567890123456")
                .unwrap(),
            VaultPairingUri::Handoff {
                web_origin: "https://app.papyrusapp.net".into(),
                pair_id: "pairId1234".into(),
                claim_secret: "claimSecret1234567890".into(),
                key_b64u: "keyMaterial12345678901234567890123456".into(),
                preview_key: None,
            }
        );
        assert!(VaultPairingUri::parse("http://evil.example/#connect=pairId1234.claimSecret1234567890.keyMaterial12345678901234567890123456").is_err());
        assert!(VaultPairingUri::parse("papyrus-pair://v1/0000-1111").is_err());
        assert!(VaultPairingUri::parse("https://app.papyrusapp.net/other").is_err());

        // CONFORMANCE: REQ-PAP-277 / UT-PAP-1154
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1154
        // COUNTEREXAMPLE: userinfo authority spoofing, non-root paths, query smuggling, or non-production origins pass release-mode VaultPairingUri validation.
        let valid_frag = "pairId1234.claimSecret1234567890.keyMaterial12345678901234567890123456";
        assert_eq!(
            VaultPairingUri::parse_with_policy(
                &format!("https://app.papyrusapp.net#connect={valid_frag}"),
                false
            )
            .unwrap(),
            VaultPairingUri::Handoff {
                web_origin: "https://app.papyrusapp.net".into(),
                pair_id: "pairId1234".into(),
                claim_secret: "claimSecret1234567890".into(),
                key_b64u: "keyMaterial12345678901234567890123456".into(),
                preview_key: None,
            }
        );
        // Local dev allows explicit localhost / 127.0.0.1 HTTP, while release pins strictly.
        assert!(VaultPairingUri::parse_with_policy(
            &format!("http://127.0.0.1:8787/#connect={valid_frag}"),
            true
        )
        .is_ok());
        assert!(VaultPairingUri::parse_with_policy(
            &format!("http://127.0.0.1:8787/#connect={valid_frag}"),
            false
        )
        .is_err());

        let attack_uris = [
            format!("https://app.papyrusapp.net@evil.example/#connect={valid_frag}"),
            format!("https://user:pass@app.papyrusapp.net/#connect={valid_frag}"),
            format!("https://app.papyrusapp.net.evil.example/#connect={valid_frag}"),
            format!("https://app.papyrusapp.net:8443/#connect={valid_frag}"),
            format!("http://app.papyrusapp.net/#connect={valid_frag}"),
            format!("https://evil.example/#connect={valid_frag}"),
            format!("https://app.papyrusapp.net/?x=1#connect={valid_frag}"),
            format!("https://app.papyrusapp.net/other#connect={valid_frag}"),
        ];
        for uri in attack_uris {
            assert!(
                VaultPairingUri::parse_with_policy(&uri, false).is_err(),
                "release policy must reject {uri}"
            );
        }
        assert!(
            VaultPairingUri::parse_with_policy(
                &format!("https://app.papyrusapp.net@evil.example/#connect={valid_frag}"),
                true
            )
            .is_err(),
            "dev policy must also reject userinfo authority spoofing"
        );
    }
}
