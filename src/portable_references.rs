//! REQ-PAP-347 / DET-PAP-342: inert, integrity-bound reference metadata.
use crate::local_sources::reference_graph::ReferenceVersionState;
use crate::store::StoreError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const OPEN: &str =
    "<script type=\"application/papyrus-references+json\" data-papyrus-references>";
const MIME: &str = "application/papyrus-references+json";
const CLOSE: &str = "</script>";
const MAX_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub content_hash: String,
    pub version_state: ReferenceVersionState,
    pub publication_hash: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub id: String,
    pub document_id: String,
    pub author: String,
    pub title: String,
    pub usage: String,
    pub access: Option<Access>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub references: Vec<Reference>,
}
impl Default for Manifest {
    fn default() -> Self {
        Self {
            schema: 1,
            references: Vec::new(),
        }
    }
}
pub(crate) fn corrupt(message: impl ToString) -> StoreError {
    StoreError::Corrupt(format!("portable references: {}", message.to_string()))
}
pub(crate) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl Reference {
    pub fn key(&self) -> String {
        identity_key(&self.author, &self.document_id)
    }
}
pub(crate) fn identity_key(author: &str, document_id: &str) -> String {
    crate::ledger::content_hash(format!("{author}\0{document_id}").as_bytes())
}
impl Manifest {
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.schema != 1 || self.references.len() > 512 {
            return Err(corrupt("unsupported schema or reference count"));
        }
        let mut ids = BTreeSet::new();
        for r in &self.references {
            if !crate::store::valid_id(&r.id)
                || !ids.insert(&r.id)
                || !crate::store::valid_id(&r.document_id)
                || !digest(&r.author)
                || r.title.is_empty()
                || r.title.len() > 1024
                || !matches!(r.usage.as_str(), "used" | "parked")
            {
                return Err(corrupt("invalid or duplicate reference"));
            }
            if let Some(a) = &r.access {
                if !digest(&a.content_hash)
                    || a.publication_hash.as_ref().is_some_and(|h| !digest(h))
                    || !matches!(
                        a.version_state.kind.as_str(),
                        "initial" | "published" | "modified" | "received" | "invalid"
                    )
                {
                    return Err(corrupt("invalid access evidence"));
                }
            }
        }
        Ok(())
    }
}
/// Parse only the canonical spelling; alternate/duplicate MIME claims fail closed.
pub fn parse(html: &str) -> Result<Option<Manifest>, StoreError> {
    let Some(start) = html.find(OPEN) else {
        return if html.contains(MIME) {
            Err(corrupt("noncanonical reference block"))
        } else {
            Ok(None)
        };
    };
    if html.matches(MIME).count() != 1 {
        return Err(corrupt("duplicate reference block"));
    }
    let rest = &html[start + OPEN.len()..];
    let end = rest
        .find(CLOSE)
        .ok_or_else(|| corrupt("unterminated reference block"))?;
    if end > MAX_BYTES {
        return Err(corrupt("reference metadata exceeds size limit"));
    }
    let result: Manifest = serde_json::from_str(&rest[..end]).map_err(corrupt)?;
    result.validate()?;
    Ok(Some(result))
}
pub fn embed(canonical: &str, manifest: &Manifest) -> Result<String, StoreError> {
    manifest.validate()?;
    if canonical.contains(MIME) {
        return Err(corrupt("reference marker in authored content"));
    }
    let json = serde_json::to_string(manifest)
        .map_err(corrupt)?
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    if json.len() > MAX_BYTES {
        return Err(corrupt("reference metadata exceeds size limit"));
    }
    let at = canonical.rfind("</body>").unwrap_or(canonical.len());
    Ok(format!(
        "{}{OPEN}{json}{CLOSE}{}",
        &canonical[..at],
        &canonical[at..]
    ))
}
pub fn strip(html: &str) -> Result<String, StoreError> {
    if parse(html)?.is_none() {
        return Ok(html.to_string());
    }
    let start = html.find(OPEN).expect("parsed marker");
    let end = start
        + OPEN.len()
        + html[start + OPEN.len()..]
            .find(CLOSE)
            .expect("parsed close")
        + CLOSE.len();
    Ok(format!("{}{}", &html[..start], &html[end..]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        ledger::identity::NodeIdentity,
        ledger::{proof, Ledger},
    };
    pub(crate) fn fixture_reference() -> Reference {
        Reference {
            id: "source-37".into(),
            document_id: "target-42".into(),
            author: "ab".repeat(32),
            title: "Target </script><script>alert(1)</script> & Ω".into(),
            usage: "parked".into(),
            access: Some(Access {
                content_hash: "cd".repeat(32),
                version_state: ReferenceVersionState {
                    kind: "published".into(),
                    version: Some(17),
                },
                publication_hash: Some("ef".repeat(32)),
            }),
        }
    }
    pub(crate) fn signed(
        dir: &std::path::Path,
        id: &str,
        body: &str,
        manifest: Option<&Manifest>,
    ) -> (String, crate::ledger::LedgerEntry) {
        let key = dir.join("node.key");
        let identity = NodeIdentity::load_or_generate(&key).unwrap_or_else(|error| {
            panic!("{error}: {}", crate::private_fs::describe_access(&key))
        });
        let ledger = Ledger::new(dir.join("ledger.jsonl"));
        let html = format!("<!doctype html><html><head><title>{id}</title><style data-papyrus-design=\"plain\"></style></head><body data-papyrus-body>{body}</body></html>");
        let canonical = crate::share::canonical_html(&html);
        let canonical =
            manifest.map_or_else(|| canonical.clone(), |m| embed(&canonical, m).unwrap());
        let entry = ledger
            .record(
                &identity,
                id,
                canonical.as_bytes(),
                crate::store::now_rfc3339(),
            )
            .unwrap();
        (proof::embed(&canonical, &entry).unwrap(), entry)
    }
    #[test]
    fn ut_pap_630_portable_codec_preserves_fields_and_rejects_untrusted_metadata() {
        // CONFORMANCE: REQ-PAP-347 / UT-PAP-630
        // COUNTEREXAMPLE: a portable conversion drops full provenance or evidence, permits executable titles, or accepts ambiguous/oversized data.
        let manifest = Manifest {
            schema: 1,
            references: vec![fixture_reference()],
        };
        let encoded = embed("<body>body</body>", &manifest).unwrap();
        assert!(!encoded.contains("<script>alert"));
        let parsed = parse(&encoded).unwrap().unwrap();
        assert_eq!(parsed.schema, 1);
        assert_eq!(parsed.references.len(), 1);
        let r = &parsed.references[0];
        assert_eq!(r.id, "source-37");
        assert_eq!(r.document_id, "target-42");
        assert_eq!(r.author, "ab".repeat(32));
        assert_eq!(r.title, manifest.references[0].title);
        assert_eq!(r.usage, "parked");
        let a = r.access.as_ref().unwrap();
        assert_eq!(a.content_hash, "cd".repeat(32));
        assert_eq!(a.version_state.kind, "published");
        assert_eq!(a.version_state.version, Some(17));
        assert_eq!(a.publication_hash, Some("ef".repeat(32)));
        assert_eq!(strip(&encoded).unwrap(), "<body>body</body>");
        assert!(parse("<p>legacy</p>").unwrap().is_none());
        for kind in ["initial", "received", "modified", "invalid", "published"] {
            let mut m = manifest.clone();
            let a = m.references[0].access.as_mut().unwrap();
            a.version_state.kind = kind.into();
            a.version_state.version = None;
            a.publication_hash = None;
            let p = parse(&embed("x", &m).unwrap()).unwrap().unwrap();
            let a = p.references[0].access.as_ref().unwrap();
            assert_eq!(a.version_state.kind, kind);
            assert_eq!(a.version_state.version, None);
            assert_eq!(a.publication_hash, None);
        }
        let mut empty = manifest.clone();
        empty.references[0].access = None;
        empty.references[0].usage = "used".into();
        let parsed = parse(&embed("x", &empty).unwrap()).unwrap().unwrap();
        assert!(parsed.references[0].access.is_none());
        assert_eq!(parsed.references[0].usage, "used");
        assert!(parse(&embed("x", &Manifest::default()).unwrap())
            .unwrap()
            .unwrap()
            .references
            .is_empty());
        for bad in [
            format!("{encoded}{encoded}"),
            format!("{OPEN}{{}}"),
            format!("{OPEN}{{\"schema\":2,\"references\":[]}}{CLOSE}"),
            format!("{OPEN}{{\"schema\":1,\"references\":[],\"private\":1}}{CLOSE}"),
            format!("{OPEN}{}{CLOSE}", " ".repeat(MAX_BYTES + 1)),
            "<script type='application/papyrus-references+json'>{}</script>".into(),
        ] {
            assert!(parse(&bad).is_err());
        }
        let mut dup = manifest.clone();
        dup.references.push(dup.references[0].clone());
        assert!(embed("x", &dup).is_err());
        for field in ["id", "document_id", "author", "usage"] {
            let mut value = serde_json::to_value(&manifest).unwrap();
            value["references"][0][field] = serde_json::json!("../bad");
            assert!(parse(&format!("{OPEN}{value}{CLOSE}")).is_err(), "{field}");
        }
        for field in ["content_hash", "publication_hash"] {
            let mut value = serde_json::to_value(&manifest).unwrap();
            value["references"][0]["access"][field] = serde_json::json!("short");
            assert!(parse(&format!("{OPEN}{value}{CLOSE}")).is_err(), "{field}");
        }
        for pointer in [
            "/private",
            "/references/0/private",
            "/references/0/access/private",
            "/references/0/access/version_state/private",
        ] {
            let mut value = serde_json::to_value(&manifest).unwrap();
            let (parent, field) = pointer.rsplit_once('/').unwrap();
            value
                .pointer_mut(parent)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(field.into(), serde_json::json!(true));
            assert!(parse(&format!("{OPEN}{value}{CLOSE}")).is_err());
        }
        let mut invalid_kind = manifest.clone();
        invalid_kind.references[0]
            .access
            .as_mut()
            .unwrap()
            .version_state
            .kind = "invented".into();
        assert!(embed("x", &invalid_kind).is_err());
        let mut long = manifest.clone();
        long.references[0].title = "x".repeat(1025);
        assert!(embed("x", &long).is_err());
        let mut many = Manifest::default();
        for n in 0..513 {
            let mut r = fixture_reference();
            r.id = format!("source-{n}");
            many.references.push(r);
        }
        assert!(embed("x", &many).is_err());
        let dir = tempfile::tempdir().unwrap();
        let (artifact, _) = signed(dir.path(), "source", "<p>body</p>", Some(&manifest));
        assert_eq!(
            proof::verify_presented(artifact.as_bytes()).verdict,
            proof::Verdict::Verified
        );
        assert_eq!(
            proof::verify_presented(artifact.replace("target-42", "target-43").as_bytes()).verdict,
            proof::Verdict::Tampered
        );
    }
}
