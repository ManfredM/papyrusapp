//! Standalone document-migration tool (DET-PAP-025, DD-025).
//!
//! Converts an old flat-file document store —
//!   `documents/<slug>.html` + `<slug>.meta.json` (+ `<slug>.chat.json`)
//! — into the current package layout —
//!   `documents/<id>/{document.html, meta.json, chat.json}`
//! where `id = <node8>-<rand>` is combined with this node's identity
//! (REQ-PAP-044). Each document keeps its content, design, timestamps and
//! archive flag; `meta.json` gains the `id` and the full authoring `node`
//! fingerprint. Already-migrated package directories are skipped (idempotent).
//!
//! This is deliberately NOT part of the server: while the project is in
//! development the server reads only the new layout, and conversion is a
//! separate, explicit step. Usage:
//!
//!     cargo run --bin migrate_documents -- [<data-dir>]   (default ./data)

use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

use papyrus::ledger::identity::NodeIdentity;
use papyrus::store::DocumentMeta;

/// The old flat metadata shape (keyed by a human slug).
#[derive(Deserialize)]
struct OldMeta {
    title: String,
    design: String,
    created: String,
    modified: String,
    #[serde(default)]
    archived: bool,
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data"));
    let docs = data_dir.join("documents");
    if !docs.is_dir() {
        eprintln!(
            "no documents directory at {} — nothing to migrate",
            docs.display()
        );
        return Ok(());
    }

    // The node identity supplies the `<node8>` id prefix and the `node` field.
    let identity = NodeIdentity::load_or_generate(&data_dir.join("node.key"))?;
    let node = identity.fingerprint();
    let node8: String = node.chars().take(8).collect();

    let mut entries: Vec<_> = fs::read_dir(&docs)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());

    let (mut migrated, mut skipped) = (0u32, 0u32);
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            skipped += 1; // already a package directory
            continue;
        }
        let fname = entry.file_name();
        let name = fname.to_string_lossy();
        let Some(slug) = name.strip_suffix(".meta.json") else {
            continue; // not a flat metadata file
        };
        let html = docs.join(format!("{slug}.html"));
        if !html.exists() {
            eprintln!("skip '{slug}': metadata present but no {slug}.html");
            continue;
        }

        let old: OldMeta = serde_json::from_str(&fs::read_to_string(&path)?)
            .map_err(|e| format!("'{slug}.meta.json': {e}"))?;

        // Mint a node-combined id and lay out the package directory.
        let mut buf = [0u8; 16];
        getrandom::fill(&mut buf).expect("OS random number generator unavailable");
        let id = format!("{node8}-{}", hex(&buf));
        let dest = docs.join(&id);
        fs::create_dir_all(&dest)?;

        fs::rename(&html, dest.join("document.html"))?;
        let meta = DocumentMeta {
            handovers: Vec::new(),
            inherited_locks: Vec::new(),
            id: id.clone(),
            node: node.clone(),
            title: old.title,
            design: old.design,
            created: old.created,
            modified: old.modified,
            archived: old.archived,
            immutable: false,
            pedigree: None,
            waiting_drop: None,
            returned_drop: None,
        };
        fs::write(dest.join("meta.json"), serde_json::to_string_pretty(&meta)?)?;
        fs::remove_file(&path)?;

        let chat = docs.join(format!("{slug}.chat.json"));
        if chat.exists() {
            fs::rename(&chat, dest.join("chat.json"))?;
        }

        println!("migrated  {slug:<28} -> {id}   ({})", meta.title);
        migrated += 1;
    }

    println!("\nDone: {migrated} document(s) migrated, {skipped} package director(y/ies) skipped.");
    Ok(())
}
