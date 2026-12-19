//! Unified document version timeline, verified historical snapshot loader, and
//! received PedigreeRoot line aggregator (REQ-PAP-467, DET-PAP-491).

use std::collections::HashMap;
use std::fmt;

use serde::Serialize;

use crate::document_diff::{diff_documents, DiffInput, StructuredDiff};
use crate::identities::IdentityRuntime;
use crate::ledger::proof::{verify_presented, Verdict};
use crate::ledger::{verify_document, LedgerEntry, LedgerError};
use crate::shares::{ShareChannel, ShareRecord};
use crate::store::StoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactStatus {
    Intact,
    Absent,
    Corrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerShareInfo {
    pub identity: String,
    pub label: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DownloadShareInfo {
    pub directory: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmailShareInfo {
    pub at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VersionShareSummary {
    pub peer_count: usize,
    pub peers: Vec<PeerShareInfo>,
    pub download_count: usize,
    pub downloads: Vec<DownloadShareInfo>,
    pub email_count: usize,
    pub emails: Vec<EmailShareInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoverSummary {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_version: Option<u64>,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VersionSummary {
    pub version: u64,
    pub index: u64,
    pub timestamp: String,
    pub author: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_label: Option<String>,
    pub own_node: bool,
    pub content_hash: String,
    pub proof_schema: u32,
    pub proof_algorithm: String,
    pub proof_strength: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pq_fingerprint: Option<String>,
    pub artifact_status: ArtifactStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_detail: Option<String>,
    pub shares: VersionShareSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    pub handover_boundary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VersionTimeline {
    pub document_id: String,
    pub kind: String,
    pub immutable: bool,
    pub working_draft_modified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_floor: Option<u64>,
    pub handovers: Vec<HandoverSummary>,
    pub versions: Vec<VersionSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionSelector {
    Current,
    Version(u64),
}

impl VersionSelector {
    pub fn parse(raw: &str) -> Result<Self, VersionError> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("current") {
            return Ok(Self::Current);
        }
        let version = trimmed
            .parse::<u64>()
            .map_err(|_| VersionError::BadRequest(format!("invalid version selector '{raw}'")))?;
        Ok(Self::Version(version))
    }

    pub fn label(self) -> String {
        match self {
            Self::Current => "Working draft".into(),
            Self::Version(v) => format!("Version {v}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoadedVersion {
    pub selector: VersionSelector,
    pub label: String,
    pub title: String,
    pub design: String,
    pub body_html: String,
    pub standalone_html: String,
    pub summary: Option<VersionSummary>,
}

#[derive(Debug)]
pub enum VersionError {
    NotFound(String),
    Corrupt(String),
    BadRequest(String),
    Store(StoreError),
    Ledger(LedgerError),
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(msg) => f.write_str(msg),
            Self::Corrupt(msg) => f.write_str(msg),
            Self::BadRequest(msg) => f.write_str(msg),
            Self::Store(err) => err.fmt(f),
            Self::Ledger(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for VersionError {}

impl From<StoreError> for VersionError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound => Self::NotFound("document not found".into()),
            other => Self::Store(other),
        }
    }
}

impl From<LedgerError> for VersionError {
    fn from(err: LedgerError) -> Self {
        Self::Ledger(err)
    }
}

fn author_label_for(ctx: &IdentityRuntime, fingerprint: &str) -> Option<String> {
    if fingerprint == ctx.identity.fingerprint() {
        return None;
    }
    if let Ok(Some(author)) = ctx.authors.get(fingerprint) {
        return Some(author.label);
    }
    if let Some(p2p) = &ctx.p2p {
        if let Ok(peers) = p2p.store().list_peers() {
            if let Some(peer) = peers.into_iter().find(|p| p.identity == fingerprint) {
                return Some(peer.label);
            }
        }
    }
    None
}

fn peer_label_lookup(ctx: &IdentityRuntime) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    if let Some(p2p) = &ctx.p2p {
        if let Ok(peers) = p2p.store().list_peers() {
            for peer in peers {
                labels.insert(peer.identity, peer.label);
            }
        }
    }
    labels
}

fn summarize_shares(
    records: &[ShareRecord],
    peer_labels: &HashMap<String, String>,
) -> VersionShareSummary {
    let mut summary = VersionShareSummary::default();
    for record in records {
        match record.channel {
            ShareChannel::Peer => {
                if let Some(peer) = &record.peer {
                    let label = peer_labels
                        .get(peer)
                        .cloned()
                        .unwrap_or_else(|| format!("{}…", &peer[..peer.len().min(8)]));
                    summary.peers.push(PeerShareInfo {
                        identity: peer.clone(),
                        label,
                        at: record.at.clone(),
                    });
                }
            }
            ShareChannel::Download => {
                if let Some(dir) = &record.directory {
                    summary.downloads.push(DownloadShareInfo {
                        directory: dir.clone(),
                        at: record.at.clone(),
                    });
                }
            }
            ShareChannel::Email => {
                summary.emails.push(EmailShareInfo {
                    at: record.at.clone(),
                });
            }
        }
    }
    summary.peer_count = summary.peers.len();
    summary.download_count = summary.downloads.len();
    summary.email_count = summary.emails.len();
    summary
}

fn entry_summary(
    ctx: &IdentityRuntime,
    entry: &LedgerEntry,
    version: u64,
    artifact: (ArtifactStatus, Option<String>),
    shares: VersionShareSummary,
    package_id: Option<String>,
    handover_boundary: bool,
) -> VersionSummary {
    let (artifact_status, artifact_detail) = artifact;
    let own_node = entry.author == ctx.identity.fingerprint();
    let author_label = author_label_for(ctx, &entry.author);
    VersionSummary {
        version,
        index: entry.index,
        timestamp: entry.timestamp.clone(),
        author: entry.author.clone(),
        author_label,
        own_node,
        content_hash: entry.content_hash.clone(),
        proof_schema: u32::from(entry.proof_schema()),
        proof_algorithm: entry.proof_algorithm().to_string(),
        proof_strength: entry.proof_strength().to_string(),
        pq_fingerprint: entry.pq_fingerprint(),
        artifact_status,
        artifact_detail,
        shares,
        package_id,
        handover_boundary,
    }
}

fn verify_authored_artifact(
    ctx: &IdentityRuntime,
    doc_id: &str,
    entry: &LedgerEntry,
) -> Result<(ArtifactStatus, Option<String>, Option<String>), VersionError> {
    match ctx.store.read_published(doc_id, entry.index) {
        Err(StoreError::NotFound) => Ok((
            ArtifactStatus::Absent,
            Some(
                "This version is recorded in the ledger, but its artifact is not stored locally."
                    .into(),
            ),
            None,
        )),
        Err(err) => Err(VersionError::Store(err)),
        Ok(html) => {
            let presented = verify_presented(html.as_bytes());
            if presented.verdict != Verdict::Verified {
                return Ok((
                    ArtifactStatus::Corrupt,
                    Some(format!(
                        "Stored artifact verification failed: {}",
                        presented.detail
                    )),
                    None,
                ));
            }
            let Some(embedded) = presented.entry else {
                return Ok((
                    ArtifactStatus::Corrupt,
                    Some("Stored artifact is missing its proof entry.".into()),
                    None,
                ));
            };
            if embedded.index != entry.index
                || embedded.document_id != entry.document_id
                || embedded.content_hash != entry.content_hash
                || embedded.author != entry.author
            {
                return Ok((
                    ArtifactStatus::Corrupt,
                    Some("Stored artifact proof does not match the ledger record.".into()),
                    None,
                ));
            }
            Ok((ArtifactStatus::Intact, None, Some(html)))
        }
    }
}

type ReceivedLinePackage = (
    crate::store::DocumentMeta,
    Option<LedgerEntry>,
    ArtifactStatus,
    Option<String>,
    Option<String>,
);

fn received_line_packages(
    ctx: &IdentityRuntime,
    meta: &crate::store::DocumentMeta,
) -> Result<Vec<ReceivedLinePackage>, VersionError> {
    let Some(pedigree) = &meta.pedigree else {
        return Ok(Vec::new());
    };
    let target_line = pedigree.root.line_author().to_string();
    let target_doc_id = pedigree.root.document_id.clone();

    let mut matched = Vec::new();
    for candidate in ctx.store.list()? {
        if !candidate.immutable {
            continue;
        }
        let Some(cand_ped) = &candidate.pedigree else {
            continue;
        };
        if cand_ped.root.line_author() != target_line || cand_ped.root.document_id != target_doc_id
        {
            continue;
        }
        let doc = ctx.store.read(&candidate.id)?;
        let Some(raw) = doc.source_html else {
            matched.push((
                doc.meta,
                None,
                ArtifactStatus::Absent,
                Some("Received artifact is missing.".into()),
                None,
            ));
            continue;
        };
        let presented = verify_presented(raw.as_bytes());
        if presented.verdict != Verdict::Verified {
            matched.push((
                doc.meta,
                presented.entry,
                ArtifactStatus::Corrupt,
                Some(format!(
                    "Received artifact verification failed: {}",
                    presented.detail
                )),
                None,
            ));
            continue;
        }
        let entry = presented.entry.expect("verified proof has entry");
        matched.push((
            doc.meta,
            Some(entry),
            ArtifactStatus::Intact,
            None,
            Some(raw),
        ));
    }
    matched.sort_by(|a, b| {
        let va =
            a.1.as_ref()
                .map(LedgerEntry::display_version)
                .or_else(|| a.0.pedigree.as_ref().and_then(|p| p.root.version))
                .unwrap_or(0);
        let vb =
            b.1.as_ref()
                .map(LedgerEntry::display_version)
                .or_else(|| b.0.pedigree.as_ref().and_then(|p| p.root.version))
                .unwrap_or(0);
        va.cmp(&vb)
            .then_with(|| {
                let ta =
                    a.1.as_ref()
                        .map(|e| e.timestamp.as_str())
                        .unwrap_or(a.0.created.as_str());
                let tb =
                    b.1.as_ref()
                        .map(|e| e.timestamp.as_str())
                        .unwrap_or(b.0.created.as_str());
                ta.cmp(tb)
            })
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    Ok(matched)
}

fn extract_design(canonical: &str, fallback: &str) -> String {
    let marker = "data-papyrus-design=\"";
    canonical
        .split_once(marker)
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(design, _)| design.to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn unpack_artifact_content(
    artifact: &str,
    fallback_title: &str,
    fallback_design: &str,
) -> Result<(String, String, String), VersionError> {
    let canonical = crate::ledger::proof::strip(artifact)
        .map_err(|err| VersionError::Corrupt(err.to_string()))?
        .ok_or_else(|| VersionError::Corrupt("artifact is missing proof block".into()))?
        .0;
    let stripped = crate::portable_references::strip(&canonical)
        .map_err(|err| VersionError::Corrupt(err.to_string()))?;
    let authored = crate::share::authored_html(&stripped);
    let body_html = crate::document_store::render::received_body(&authored);
    let title = crate::document_store::render::received_title(&authored)
        .unwrap_or_else(|| fallback_title.to_string());
    let design = extract_design(&authored, fallback_design);
    Ok((title, design, body_html))
}

pub fn timeline_for_document(
    ctx: &IdentityRuntime,
    id: &str,
) -> Result<VersionTimeline, VersionError> {
    let doc = ctx.store.read(id)?;
    let peer_labels = peer_label_lookup(ctx);
    let share_records = ctx
        .shares
        .for_document(&doc.meta.id)
        .map_err(|err| VersionError::Corrupt(err.to_string()))?;
    let mut shares_by_version: HashMap<u64, Vec<ShareRecord>> = HashMap::new();
    for record in share_records {
        shares_by_version
            .entry(record.version)
            .or_default()
            .push(record);
    }

    if doc.meta.immutable {
        let packages = received_line_packages(ctx, &doc.meta)?;
        let mut versions = Vec::new();
        for (pkg_meta, maybe_entry, status, detail, _) in packages {
            let pkg_shares = ctx
                .shares
                .for_document(&pkg_meta.id)
                .map_err(|err| VersionError::Corrupt(err.to_string()))?;
            if let Some(entry) = maybe_entry {
                let ver = entry.display_version();
                let share_summary = summarize_shares(&pkg_shares, &peer_labels);
                versions.push(entry_summary(
                    ctx,
                    &entry,
                    ver,
                    (status, detail),
                    share_summary,
                    Some(pkg_meta.id.clone()),
                    false,
                ));
            } else if let Some(ped) = pkg_meta.pedigree {
                let ver = ped.root.version.unwrap_or(0);
                let share_summary = summarize_shares(&pkg_shares, &peer_labels);
                let author_label = author_label_for(ctx, &ped.root.node);
                versions.push(VersionSummary {
                    version: ver,
                    index: 0,
                    timestamp: ped.recorded_at,
                    author: ped.root.node.clone(),
                    author_label,
                    own_node: ped.root.node == ctx.identity.fingerprint(),
                    content_hash: ped.root.content_hash,
                    proof_schema: 0,
                    proof_algorithm: String::new(),
                    proof_strength: String::new(),
                    pq_fingerprint: None,
                    artifact_status: status,
                    artifact_detail: detail,
                    shares: share_summary,
                    package_id: Some(pkg_meta.id),
                    handover_boundary: false,
                });
            }
        }
        let latest_version = versions.last().map(|v| v.version);
        let document_id = doc
            .meta
            .pedigree
            .as_ref()
            .map(|p| p.root.document_id.clone())
            .unwrap_or_else(|| doc.meta.id.clone());
        return Ok(VersionTimeline {
            document_id,
            kind: "received_line".into(),
            immutable: true,
            working_draft_modified: false,
            latest_version,
            version_floor: None,
            handovers: Vec::new(),
            versions,
        });
    }

    let entries = ctx.ledger.versions_for(&doc.meta.id)?;
    let version_floor = crate::handover::version_floor(&doc.meta.handovers);
    let handovers: Vec<HandoverSummary> = doc
        .meta
        .handovers
        .iter()
        .map(|h| HandoverSummary {
            from: h.from.clone(),
            to: h.to.clone(),
            last_version: h.last_version,
            timestamp: h.timestamp.clone(),
        })
        .collect();
    let mut marked_handover = false;
    let mut versions = Vec::with_capacity(entries.len());
    for (entry, version) in &entries {
        let (status, detail, _) = verify_authored_artifact(ctx, &doc.meta.id, entry)?;
        let handover_boundary =
            !marked_handover && version_floor.is_some_and(|floor| *version >= floor);
        if handover_boundary {
            marked_handover = true;
        }
        let share_summary = shares_by_version
            .get(version)
            .map(|list| summarize_shares(list, &peer_labels))
            .unwrap_or_default();
        versions.push(entry_summary(
            ctx,
            entry,
            *version,
            (status, detail),
            share_summary,
            None,
            handover_boundary,
        ));
    }

    let latest_version = entries.last().map(|(_, v)| *v);
    let working_draft_modified = match entries.last() {
        None => false,
        Some((latest_entry, _)) => {
            let standalone = ctx.store.standalone_html(&doc.meta.id)?;
            let canonical = ctx
                .sources
                .canonical_with_references(&doc.meta.id, &standalone)
                .map_err(|err| VersionError::Corrupt(err.to_string()))?;
            verify_document(canonical.as_bytes(), latest_entry).is_err()
        }
    };

    Ok(VersionTimeline {
        document_id: doc.meta.id,
        kind: "authored".into(),
        immutable: false,
        working_draft_modified,
        latest_version,
        version_floor,
        handovers,
        versions,
    })
}

pub fn load_version(
    ctx: &IdentityRuntime,
    id: &str,
    selector: VersionSelector,
) -> Result<LoadedVersion, VersionError> {
    let doc = ctx.store.read(id)?;
    let peer_labels = peer_label_lookup(ctx);

    match selector {
        VersionSelector::Current => {
            if doc.meta.immutable {
                return Err(VersionError::BadRequest(
                    "received immutable documents have no editable working draft; select a version number".into(),
                ));
            }
            let standalone_html = ctx.store.standalone_html(&doc.meta.id)?;
            Ok(LoadedVersion {
                selector,
                label: selector.label(),
                title: doc.meta.title,
                design: doc.meta.design,
                body_html: doc.body_html,
                standalone_html,
                summary: None,
            })
        }
        VersionSelector::Version(version) => {
            if doc.meta.immutable {
                let packages = received_line_packages(ctx, &doc.meta)?;
                let found = packages.into_iter().find(|(pkg_meta, entry, _, _, _)| {
                    entry
                        .as_ref()
                        .map(LedgerEntry::display_version)
                        .or_else(|| pkg_meta.pedigree.as_ref().and_then(|p| p.root.version))
                        == Some(version)
                });
                let Some((pkg_meta, maybe_entry, status, detail, maybe_raw)) = found else {
                    return Err(VersionError::NotFound(format!(
                        "Version {version} does not exist for this document"
                    )));
                };
                match status {
                    ArtifactStatus::Absent => {
                        return Err(VersionError::NotFound(detail.unwrap_or_else(|| {
                            format!("Version {version} is not stored locally")
                        })));
                    }
                    ArtifactStatus::Corrupt => {
                        return Err(VersionError::Corrupt(detail.unwrap_or_else(|| {
                            format!("Version {version} failed verification")
                        })));
                    }
                    ArtifactStatus::Intact => {}
                }
                let raw = maybe_raw.ok_or_else(|| {
                    VersionError::NotFound(format!("Version {version} is not stored locally"))
                })?;
                let entry = maybe_entry
                    .ok_or_else(|| VersionError::Corrupt("missing verified entry".into()))?;
                let (title, design, body_html) =
                    unpack_artifact_content(&raw, &pkg_meta.title, &pkg_meta.design)?;
                let pkg_shares = ctx
                    .shares
                    .for_document(&pkg_meta.id)
                    .map_err(|err| VersionError::Corrupt(err.to_string()))?;
                let summary = entry_summary(
                    ctx,
                    &entry,
                    version,
                    (ArtifactStatus::Intact, None),
                    summarize_shares(&pkg_shares, &peer_labels),
                    Some(pkg_meta.id),
                    false,
                );
                return Ok(LoadedVersion {
                    selector,
                    label: selector.label(),
                    title,
                    design,
                    body_html,
                    standalone_html: raw,
                    summary: Some(summary),
                });
            }

            let Some((entry, resolved_version)) =
                ctx.ledger.entry_for_version(&doc.meta.id, version)?
            else {
                return Err(VersionError::NotFound(format!(
                    "Version {version} does not exist for this document"
                )));
            };
            let (status, detail, maybe_html) = verify_authored_artifact(ctx, &doc.meta.id, &entry)?;
            match status {
                ArtifactStatus::Absent => {
                    return Err(VersionError::NotFound(detail.unwrap_or_else(|| {
                        format!("Version {version} is not stored locally")
                    })));
                }
                ArtifactStatus::Corrupt => {
                    return Err(VersionError::Corrupt(detail.unwrap_or_else(|| {
                        format!("Version {version} failed verification")
                    })));
                }
                ArtifactStatus::Intact => {}
            }
            let raw = maybe_html.ok_or_else(|| {
                VersionError::NotFound(format!("Version {version} is not stored locally"))
            })?;
            let (title, design, body_html) =
                unpack_artifact_content(&raw, &doc.meta.title, &doc.meta.design)?;
            let share_records: Vec<ShareRecord> = ctx
                .shares
                .for_document(&doc.meta.id)
                .map_err(|err| VersionError::Corrupt(err.to_string()))?
                .into_iter()
                .filter(|r| r.version == resolved_version)
                .collect();
            let version_floor = crate::handover::version_floor(&doc.meta.handovers);
            let handover_boundary = version_floor.is_some_and(|floor| resolved_version >= floor);
            let summary = entry_summary(
                ctx,
                &entry,
                resolved_version,
                (ArtifactStatus::Intact, None),
                summarize_shares(&share_records, &peer_labels),
                None,
                handover_boundary,
            );
            Ok(LoadedVersion {
                selector,
                label: selector.label(),
                title,
                design,
                body_html,
                standalone_html: raw,
                summary: Some(summary),
            })
        }
    }
}

pub fn diff_versions(
    ctx: &IdentityRuntime,
    id: &str,
    from: VersionSelector,
    to: VersionSelector,
) -> Result<StructuredDiff, VersionError> {
    diff_versions_with_rendered_current(ctx, id, from, to, None)
}

pub fn diff_versions_with_rendered_current(
    ctx: &IdentityRuntime,
    id: &str,
    from: VersionSelector,
    to: VersionSelector,
    current_rendered_html: Option<&str>,
) -> Result<StructuredDiff, VersionError> {
    let loaded_from = load_version(ctx, id, from)?;
    let loaded_to = load_version(ctx, id, to)?;
    let to_body = if matches!(to, VersionSelector::Current) {
        crate::tools::annotate(&loaded_to.body_html)
    } else {
        loaded_to.body_html
    };
    let rendered_clean = current_rendered_html
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(diff_documents(
        &DiffInput {
            label: loaded_from.label,
            title: loaded_from.title,
            design: loaded_from.design,
            body_html: loaded_from.body_html,
            rendered_body_html: if matches!(from, VersionSelector::Current)
                && loaded_from.summary.is_none()
            {
                rendered_clean.clone()
            } else {
                None
            },
        },
        &DiffInput {
            label: loaded_to.label,
            title: loaded_to.title,
            design: loaded_to.design,
            body_html: to_body,
            rendered_body_html: if matches!(to, VersionSelector::Current)
                && loaded_to.summary.is_none()
            {
                rendered_clean
            } else {
                None
            },
        },
    ))
}

/// Format a document's version timeline cleanly for `list_versions` model tool output.
pub fn format_timeline_for_model(timeline: &VersionTimeline) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Document: {} (kind: {}, immutable: {}, working_draft_modified: {})",
        timeline.document_id, timeline.kind, timeline.immutable, timeline.working_draft_modified
    ));
    if timeline.versions.is_empty() {
        lines.push("No published versions yet.".into());
        return lines.join("\n");
    }
    for v in &timeline.versions {
        let mut tags = Vec::new();
        match v.artifact_status {
            ArtifactStatus::Intact => tags.push("intact".into()),
            ArtifactStatus::Absent => tags.push("not stored locally".into()),
            ArtifactStatus::Corrupt => tags.push("damaged".into()),
        }
        if v.handover_boundary {
            tags.push("handover boundary".into());
        }
        if let Some(label) = &v.author_label {
            tags.push(format!("by {label}"));
        } else if v.own_node {
            tags.push("by you".into());
        }
        if !v.shares.peers.is_empty() {
            let names: Vec<_> = v.shares.peers.iter().map(|p| p.label.as_str()).collect();
            tags.push(format!("shared with {}", names.join(", ")));
        }
        if v.shares.download_count > 0 {
            tags.push(format!("downloaded {}", v.shares.download_count));
        }
        if v.shares.email_count > 0 {
            tags.push(format!("email prepared {}", v.shares.email_count));
        }
        lines.push(format!(
            "- Version {} ({}) [{}]",
            v.version,
            v.timestamp,
            tags.join("; ")
        ));
    }
    if timeline.working_draft_modified {
        lines.push("- Working draft (current, has unpublished edits)".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handover::HandoverStatement;
    use crate::identities::{IdentityRegistry, Transport};
    use crate::ledger::identity::NodeIdentity;
    use crate::store::DocumentMeta;
    use std::sync::Arc;

    async fn publish_test_doc(
        ctx: &IdentityRuntime,
        doc_id: &str,
        title: &str,
        design: &str,
        body: &str,
        floor: Option<u64>,
    ) -> LedgerEntry {
        let meta = match ctx.store.read_meta(doc_id) {
            Ok(mut existing) => {
                existing.title = title.into();
                existing.design = design.into();
                existing
            }
            Err(_) => DocumentMeta {
                id: doc_id.into(),
                node: ctx.identity.fingerprint(),
                title: title.into(),
                design: design.into(),
                created: "2026-12-10T10:00:00Z".into(),
                modified: "2026-12-10T10:00:00Z".into(),
                archived: false,
                immutable: false,
                pedigree: None,
                handovers: Vec::new(),
                inherited_locks: Vec::new(),
                waiting_drop: None,
                returned_drop: None,
            },
        };
        ctx.store.write_document(&meta, body, "body{}").unwrap();
        let standalone = ctx.store.standalone_html(doc_id).unwrap();
        let entry = ctx
            .ledger
            .record_with_peer_after_version_floor(
                &ctx.identity,
                doc_id,
                standalone.as_bytes(),
                "2026-12-10T10:05:00Z".into(),
                None,
                crate::ledger::DocumentVersionExpectation::Any,
                floor,
            )
            .unwrap();
        let embedded = crate::ledger::proof::embed(&standalone, &entry).unwrap();
        ctx.store
            .write_published(doc_id, entry.index, &embedded)
            .unwrap();
        entry
    }

    // CONFORMANCE: REQ-PAP-467 / UT-PAP-1249
    // COUNTEREXAMPLE: missing or tampered versions vanish from the timeline, load_version returns tampered HTML, or share records attach to the wrong version.
    #[tokio::test]
    async fn ut_pap_1249_authored_timeline_shares_and_integrity() {
        let dir = tempfile::tempdir().unwrap();
        let reg = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let ctx = reg.current();
        let doc_id = "11111111-11111111111111111111111111111111";

        let v0 = publish_test_doc(&ctx, doc_id, "Plan", "editorial", "<p>v0</p>", Some(0)).await;
        let v1 = publish_test_doc(&ctx, doc_id, "Plan", "editorial", "<p>v1</p>", None).await;
        let v2 = publish_test_doc(&ctx, doc_id, "Plan", "editorial", "<p>v2</p>", None).await;

        // Add handover metadata marking floor 1, plus share records on v0 and v2.
        let mut meta = ctx.store.read_meta(doc_id).unwrap();
        let peer_dir = tempfile::tempdir().unwrap();
        let prior_author =
            NodeIdentity::load_or_generate(&peer_dir.path().join("prior.key")).unwrap();
        let peer_fp = "a".repeat(64);
        meta.handovers.push(
            HandoverStatement::sign(
                &prior_author,
                doc_id,
                &ctx.identity.fingerprint(),
                None,
                crate::handover::LastPublication {
                    version: Some(0),
                    content_hash: None,
                },
                "2026-12-10T10:01:00Z".into(),
            )
            .unwrap(),
        );
        ctx.store
            .write_document(&meta, "<p>working draft</p>", "body{}")
            .unwrap();

        ctx.shares
            .record_peer(doc_id, 0, v0.index, &peer_fp)
            .unwrap();
        ctx.shares
            .record_download(doc_id, 2, v2.index, "/tmp/out")
            .unwrap();
        ctx.shares.record_email(doc_id, 2, v2.index).unwrap();

        // Remove v1 artifact (#127 purge simulation) and tamper v2 artifact.
        std::fs::remove_file(ctx.store.published_path(doc_id, v1.index).unwrap()).unwrap();
        std::fs::write(
            ctx.store.published_path(doc_id, v2.index).unwrap(),
            b"<html>tampered</html>",
        )
        .unwrap();

        let timeline = timeline_for_document(&ctx, doc_id).unwrap();
        assert_eq!(timeline.kind, "authored");
        assert!(!timeline.immutable);
        assert!(timeline.working_draft_modified);
        assert_eq!(timeline.versions.len(), 3);
        assert_eq!(timeline.versions[0].artifact_status, ArtifactStatus::Intact);
        assert_eq!(timeline.versions[0].shares.peer_count, 1);
        assert_eq!(timeline.versions[1].artifact_status, ArtifactStatus::Absent);
        assert!(timeline.versions[1].handover_boundary);
        assert_eq!(
            timeline.versions[2].artifact_status,
            ArtifactStatus::Corrupt
        );
        assert_eq!(timeline.versions[2].shares.download_count, 1);
        assert_eq!(timeline.versions[2].shares.email_count, 1);

        let loaded0 = load_version(&ctx, doc_id, VersionSelector::Version(0)).unwrap();
        assert!(
            loaded0.body_html.contains(">v0</p>"),
            "{}",
            loaded0.body_html
        );
        assert!(!loaded0.body_html.contains("v1"), "{}", loaded0.body_html);
        assert!(matches!(
            load_version(&ctx, doc_id, VersionSelector::Version(1)),
            Err(VersionError::NotFound(_))
        ));
        assert!(matches!(
            load_version(&ctx, doc_id, VersionSelector::Version(2)),
            Err(VersionError::Corrupt(_))
        ));
    }

    // CONFORMANCE: REQ-PAP-467 / UT-PAP-1250
    // COUNTEREXAMPLE: unrelated received documents appear in the timeline, handed-over signers split the line, or versions are unsorted.
    #[tokio::test]
    async fn ut_pap_1250_received_pedigree_line_timeline() {
        let dir = tempfile::tempdir().unwrap();
        let reg = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let ctx = reg.current();
        let sender_a_dir = tempfile::tempdir().unwrap();
        let sender_b_dir = tempfile::tempdir().unwrap();
        let sender_a =
            NodeIdentity::load_or_generate(&sender_a_dir.path().join("node.key")).unwrap();
        let sender_b =
            NodeIdentity::load_or_generate(&sender_b_dir.path().join("node.key")).unwrap();
        let sender_a_ledger = crate::ledger::Ledger::new(sender_a_dir.path().join("ledger.jsonl"));
        let sender_b_ledger = crate::ledger::Ledger::new(sender_b_dir.path().join("ledger.jsonl"));

        let line_doc_id = "22222222-22222222222222222222222222222222";
        let other_doc_id = "33333333-33333333333333333333333333333333";

        let make_signed = |ledger: &crate::ledger::Ledger,
                           signer: &NodeIdentity,
                           doc_id: &str,
                           body: &str,
                           floor: Option<u64>,
                           chain: &[crate::handover::HandoverStatement]| {
            let meta = DocumentMeta {
                id: doc_id.into(),
                node: signer.fingerprint(),
                title: "Shared Brief".into(),
                design: "editorial".into(),
                created: "2026-12-10T10:00:00Z".into(),
                modified: "2026-12-10T10:00:00Z".into(),
                archived: false,
                immutable: false,
                pedigree: None,
                handovers: chain.to_vec(),
                inherited_locks: Vec::new(),
                waiting_drop: None,
                returned_drop: None,
            };
            let standalone =
                crate::document_store::render::render_standalone(&meta, body, "body{}");
            let canonical = crate::share::canonical_html_with_handovers(&standalone, chain);
            let entry = ledger
                .record_with_peer_after_version_floor(
                    signer,
                    doc_id,
                    canonical.as_bytes(),
                    "2026-12-10T10:03:00Z".into(),
                    None,
                    crate::ledger::DocumentVersionExpectation::Any,
                    floor,
                )
                .unwrap();
            let embedded = crate::ledger::proof::embed(&canonical, &entry).unwrap();
            (embedded, entry)
        };

        let (art_v0, entry0) = make_signed(
            &sender_a_ledger,
            &sender_a,
            line_doc_id,
            "<p>First version</p>",
            Some(0),
            &[],
        );
        let handover = HandoverStatement::sign(
            &sender_a,
            line_doc_id,
            &sender_b.fingerprint(),
            None,
            crate::handover::LastPublication {
                version: Some(entry0.display_version()),
                content_hash: Some(entry0.content_hash.clone()),
            },
            "2026-12-10T10:04:00Z".into(),
        )
        .unwrap();
        let (art_v1, _) = make_signed(
            &sender_b_ledger,
            &sender_b,
            line_doc_id,
            "<p>Second handed-over version</p>",
            Some(1),
            &[handover],
        );
        let (art_other, _) = make_signed(
            &sender_b_ledger,
            &sender_b,
            other_doc_id,
            "<p>Unrelated</p>",
            Some(0),
            &[],
        );

        let pkg0 = ctx
            .store
            .import_received(art_v0.as_bytes(), "editorial", "body{}")
            .unwrap();
        let pkg1 = ctx
            .store
            .import_received(art_v1.as_bytes(), "editorial", "body{}")
            .unwrap();
        let _pkg_other = ctx
            .store
            .import_received(art_other.as_bytes(), "editorial", "body{}")
            .unwrap();

        let timeline = timeline_for_document(&ctx, &pkg0.id).unwrap();
        assert_eq!(timeline.kind, "received_line");
        assert!(timeline.immutable);
        assert!(!timeline.working_draft_modified);
        assert_eq!(timeline.versions.len(), 2);
        assert_eq!(timeline.versions[0].version, 0);
        assert_eq!(timeline.versions[0].author, sender_a.fingerprint());
        assert_eq!(
            timeline.versions[0].package_id.as_deref(),
            Some(pkg0.id.as_str())
        );
        assert_eq!(timeline.versions[1].version, 1);
        assert_eq!(timeline.versions[1].author, sender_b.fingerprint());
        assert_eq!(
            timeline.versions[1].package_id.as_deref(),
            Some(pkg1.id.as_str())
        );

        let diff = diff_versions(
            &ctx,
            &pkg0.id,
            VersionSelector::Version(0),
            VersionSelector::Version(1),
        )
        .unwrap();
        assert!(!diff.identical);
        assert!(
            diff.rendered_diff_html.contains("First")
                && diff.rendered_diff_html.contains("Second handed-over"),
            "{}",
            diff.rendered_diff_html
        );
    }

    // CONFORMANCE: REQ-PAP-467 / UT-PAP-1251
    // COUNTEREXAMPLE: version-scoped reads leak current working draft content, version + source_id is accepted, or tampered versions are readable by tools.
    #[tokio::test]
    async fn ut_pap_1251_assistant_version_tools() {
        use crate::authoring::local_tools::is_deferred;
        use crate::authoring::tool_specs;
        use crate::authoring::turn::{dispatch_version_tool, ActiveVersionView, VersionContext};
        use crate::llm::ToolCall;

        let specs = tool_specs();
        let list_spec = specs.iter().find(|s| s.name == "list_versions").unwrap();
        let cmp_spec = specs.iter().find(|s| s.name == "compare_versions").unwrap();
        assert!(is_deferred(list_spec));
        assert!(is_deferred(cmp_spec));

        let dir = tempfile::tempdir().unwrap();
        let reg = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let ctx = reg.current();
        let doc_id = "44444444-44444444444444444444444444444444";

        let _v0 = publish_test_doc(
            &ctx,
            doc_id,
            "Contract",
            "editorial",
            "<h1>Terms</h1><p>Original clause alpha.</p>",
            Some(0),
        )
        .await;
        let v1 = publish_test_doc(
            &ctx,
            doc_id,
            "Contract",
            "editorial",
            "<h1>Terms</h1><p>Revised clause beta.</p>",
            None,
        )
        .await;
        let mut meta = ctx.store.read_meta(doc_id).unwrap();
        meta.title = "Contract Final".into();
        ctx.store
            .write_document(
                &meta,
                "<h1>Terms</h1><p>Working draft clause gamma.</p>",
                "body{}",
            )
            .unwrap();
        // Tamper v1 artifact on disk.
        std::fs::write(
            ctx.store.published_path(doc_id, v1.index).unwrap(),
            b"<html>broken</html>",
        )
        .unwrap();

        let active_view = ActiveVersionView {
            viewing_version: Some(0),
            compare_from: None,
            compare_to: None,
        };
        assert!(active_view
            .prompt_note()
            .unwrap()
            .contains("viewing Version 0"));
        let vctx = VersionContext {
            runtime: ctx.as_ref(),
            document_id: doc_id,
            live_conversations: None,
        };
        let call = |name: &str, arguments: serde_json::Value| ToolCall {
            id: "1".into(),
            name: name.into(),
            arguments,
            meta: None,
        };

        let listed = dispatch_version_tool(
            &call("list_versions", serde_json::json!({})),
            Some(&vctx),
            false,
        )
        .unwrap();
        assert!(
            listed.contains("Version 0") && listed.contains("Working draft"),
            "{listed}"
        );

        let compared = dispatch_version_tool(
            &call(
                "compare_versions",
                serde_json::json!({"from": "0", "to": "current"}),
            ),
            Some(&vctx),
            false,
        )
        .unwrap();
        assert!(
            compared.contains("Original clause alpha")
                && compared.contains("Working draft clause gamma"),
            "{compared}"
        );

        let outline_v0 = dispatch_version_tool(
            &call("get_outline", serde_json::json!({"version": 0})),
            Some(&vctx),
            false,
        )
        .unwrap();
        assert!(
            outline_v0.contains("Original clause alpha")
                && !outline_v0.contains("Working draft clause gamma"),
            "{outline_v0}"
        );

        let read_v0 = dispatch_version_tool(
            &call(
                "read_element",
                serde_json::json!({"id": "p2", "version": 0}),
            ),
            Some(&vctx),
            false,
        )
        .unwrap();
        assert!(
            read_v0.contains("Original clause alpha") && !read_v0.contains("Working draft"),
            "{read_v0}"
        );

        let found_v0 = dispatch_version_tool(
            &call(
                "find_in_document",
                serde_json::json!({"query": "alpha", "version": 0}),
            ),
            Some(&vctx),
            false,
        )
        .unwrap();
        assert!(found_v0.contains("Original clause alpha"), "{found_v0}");

        let rejected_mix = dispatch_version_tool(
            &call(
                "get_outline",
                serde_json::json!({"version": 0, "source_id": "doc-2"}),
            ),
            Some(&vctx),
            false,
        )
        .unwrap();
        assert!(
            rejected_mix.starts_with("error:") && rejected_mix.contains("source_id"),
            "{rejected_mix}"
        );

        let rejected_corrupt = dispatch_version_tool(
            &call(
                "read_element",
                serde_json::json!({"id": "p1", "version": 1}),
            ),
            Some(&vctx),
            false,
        )
        .unwrap();
        assert!(rejected_corrupt.starts_with("error:"), "{rejected_corrupt}");

        // Without version arg, get_outline passes through (returns None).
        assert!(dispatch_version_tool(
            &call("get_outline", serde_json::json!({})),
            Some(&vctx),
            false
        )
        .is_none());
    }
}
