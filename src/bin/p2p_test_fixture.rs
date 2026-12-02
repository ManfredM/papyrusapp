//! Development fixture for REQ-PAP-068 / DET-PAP-040.
//!
//! Creates a genuinely separate persistent node identity, one normal Papyrus
//! document owned by it, and a frozen signed artifact that introduces the same
//! identity as a `papyrus/artifact/1` endpoint. Nothing touches the developer's
//! primary Papyrus data directory.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use papyrus::designs::DesignCatalog;
use papyrus::ledger::identity::NodeIdentity;
use papyrus::ledger::proof::{self, Verdict};
use papyrus::ledger::{Ledger, PeerIntroduction};
use papyrus::p2p::{INTRODUCTION_VERSION, PROTOCOL};
use papyrus::store::{now_rfc3339, DocumentStore};

const ARTIFACT_NAME: &str = "alice-introduction.html";

fn main() -> anyhow::Result<()> {
    let root = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/p2p-test-peer"));
    let port = std::env::args()
        .nth(2)
        .map(|value| value.parse::<u16>())
        .transpose()
        .context("test-peer port must be an integer from 1 to 65535")?
        .unwrap_or(7421);

    fs::create_dir_all(&root)
        .with_context(|| format!("cannot create fixture directory {}", root.display()))?;
    let root = fs::canonicalize(&root)
        .with_context(|| format!("cannot resolve fixture directory {}", root.display()))?;
    let data = root.join("data");
    fs::create_dir_all(&data)?;

    let identity = NodeIdentity::load_or_generate(&data.join("node.key"))
        .context("cannot create the separate test identity")?;
    let fingerprint = identity.fingerprint();
    let artifact_path = root.join(ARTIFACT_NAME);

    let (document_id, artifact_index) = if artifact_path.exists() {
        read_existing_fixture(&artifact_path, &fingerprint)?
    } else {
        create_fixture(&data, &artifact_path, &identity)?
    };

    write_config(&root, &data, port)?;
    println!("P2P test peer ready");
    println!("Identity:  {fingerprint}");
    println!("Document:  {document_id}");
    println!("Version:   {artifact_index}");
    println!("Artifact:  {}", artifact_path.display());
    println!("Port:      {port}");
    Ok(())
}

fn create_fixture(
    data: &Path,
    artifact_path: &Path,
    identity: &NodeIdentity,
) -> anyhow::Result<(String, u64)> {
    let designs =
        DesignCatalog::load(Path::new("designs")).map_err(|error| anyhow!(error.to_string()))?;
    let design = designs.default_design();
    let css = designs
        .css(design)
        .map_err(|error| anyhow!(error.to_string()))?;
    let store = DocumentStore::new(data.join("documents"), identity.fingerprint())?;
    let meta = store.create("Hello from Alice (P2P test peer)", design, css)?;
    let body = format!(
        r#"<article><p class="eyebrow">P2P TEST DOCUMENT</p><h1>Hello from a second Papyrus identity</h1><p>This document was created and signed by a separate local Papyrus node.</p><dl><dt>Author fingerprint</dt><dd><code>{}</code></dd><dt>Purpose</dt><dd>Use this file with <strong>Add peer from document</strong>, name the peer “Alice”, then test direct sharing while the test-peer process remains running.</dd></dl></article>"#,
        identity.fingerprint()
    );
    store.update(&meta.id, None, Some(&body), css, None)?;

    let standalone = store.standalone_html(&meta.id)?;
    let canonical = papyrus::share::canonical_html(&standalone);
    let ledger = Ledger::new(data.join("ledger.jsonl"));
    let entry = ledger.record_with_peer(
        identity,
        &meta.id,
        canonical.as_bytes(),
        now_rfc3339(),
        Some(PeerIntroduction {
            version: INTRODUCTION_VERSION,
            protocol: PROTOCOL.to_string(),
            endpoint: identity.fingerprint(),
        }),
    )?;
    let artifact = proof::embed(&canonical, &entry)?;
    store.write_published(&meta.id, entry.index, &artifact)?;
    fs::write(artifact_path, artifact)?;
    Ok((meta.id, entry.index))
}

fn read_existing_fixture(path: &Path, fingerprint: &str) -> anyhow::Result<(String, u64)> {
    let bytes = fs::read(path)?;
    let presented = proof::verify_presented(&bytes);
    if presented.verdict != Verdict::Verified {
        return Err(anyhow!(
            "existing fixture artifact is not verified: {}",
            presented.detail
        ));
    }
    let entry = presented
        .entry
        .ok_or_else(|| anyhow!("verified fixture omitted its proof entry"))?;
    if entry.author != fingerprint
        || entry.peer.as_ref().map(|peer| peer.endpoint.as_str()) != Some(fingerprint)
    {
        return Err(anyhow!(
            "existing fixture artifact does not belong to the persisted test identity"
        ));
    }
    Ok((entry.document_id, entry.index))
}

fn write_config(root: &Path, data: &Path, port: u16) -> anyhow::Result<()> {
    let config = format!(
        "server:\n  port: {port}\n  data_dir: {}\n\nllm:\n  label: Local Ollama · P2P test peer\n  provider: ollama\n  model: llama3.2\n  url: http://127.0.0.1:11434\n  web_search: false\n  tool_loop:\n    max_iterations: 10\n    max_identical_calls: 3\n    max_stale_reads: 3\n    max_no_progress_writes: 3\n\nediting:\n  strict_html: false\n\nsources:\n  search:\n    max_directories: 5000\n    max_files: 20000\n    max_bytes: 67108864\n    max_file_bytes: 8388608\n    max_matches: 200\n    max_elapsed_ms: 3000\n    max_result_bytes: 131072\n    max_line_bytes: 512\n    max_context_lines: 5\n    max_pattern_bytes: 1024\n    max_pattern_program_bytes: 1048576\n",
        serde_yaml::to_string(&data.display().to_string())?.trim()
    );
    fs::write(root.join("papyrus.yaml"), config)?;
    Ok(())
}
