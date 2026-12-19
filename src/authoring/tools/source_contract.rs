//! DET-PAP-299: one captured active-source contract for prompt, schema, and dispatch.

use serde_json::Value;

use crate::llm::ToolSpec;
use crate::sources::catalogue::{ChatSource, ChatSources};

/// Anthropic/OpenAI enum budgets stay honest: above this, keep a string and
/// rely on server authorization instead of silently truncating access.
const ENUM_LIMIT: usize = 32;

fn ids_matching(sources: &[ChatSource], pred: impl Fn(&ChatSource) -> bool) -> Vec<String> {
    sources
        .iter()
        .filter(|source| pred(source))
        .map(|source| source.id.clone())
        .collect()
}

fn constrain_source_id(spec: &mut ToolSpec, ids: &[String]) {
    if ids.is_empty() || ids.len() > ENUM_LIMIT {
        return;
    }
    let Some(properties) = spec
        .parameters
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let Some(source_id) = properties.get_mut("source_id") else {
        return;
    };
    if !source_id.is_object() {
        return;
    }
    source_id["enum"] = Value::Array(ids.iter().cloned().map(Value::String).collect());
}

/// DET-PAP-301: how an attempted source_id relates to the captured snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdMatch {
    pub class: &'static str,
    pub source_kind: Option<String>,
}

fn tool_accepts_kind(tool: &str, source: &ChatSource) -> bool {
    match tool {
        "list_directory" => source.is_folder() || source.is_library_folder(),
        "get_outline" | "read_element" => source.is_document(),
        "file_read" | "line_count" => !source.is_library_folder(),
        "search_files" => true,
        "insert_image" | "upload_file" => source.is_on_disk() || source.is_managed_file(),
        _ => source.is_document() || source.is_on_disk() || source.is_managed_file(),
    }
}

/// Classify an attempted id without returning the raw unauthorized value.
pub fn classify_source_id(
    tool: &str,
    attempted: Option<&str>,
    active: &ChatSources,
    attached: Option<&ChatSources>,
) -> SourceIdMatch {
    let Some(id) = attempted.filter(|value| !value.is_empty()) else {
        return SourceIdMatch {
            class: "omitted",
            source_kind: None,
        };
    };
    // Issue #1434 / DD-173: a document reached through a library folder is
    // classed as the document it resolves to, by its folder source.
    if let Some((folder, _)) = id.split_once('/') {
        if let Some(parent) = active
            .sources
            .iter()
            .find(|source| source.id == folder && source.is_library_folder())
        {
            let accepts = matches!(
                tool,
                "file_read" | "line_count" | "search_files" | "get_outline" | "read_element"
            );
            return SourceIdMatch {
                class: if accepts { "authorized" } else { "wrong_kind" },
                source_kind: Some(
                    if accepts {
                        "document"
                    } else {
                        parent.kind.as_str()
                    }
                    .into(),
                ),
            };
        }
    }
    if let Some(source) = active.sources.iter().find(|source| source.id == id) {
        let kind = Some(source.kind.clone());
        if tool_accepts_kind(tool, source) {
            return SourceIdMatch {
                class: "authorized",
                source_kind: kind,
            };
        }
        return SourceIdMatch {
            class: "wrong_kind",
            source_kind: kind,
        };
    }
    if attached.is_some_and(|state| state.sources.iter().any(|source| source.id == id)) {
        return SourceIdMatch {
            class: "parked_closed",
            source_kind: None,
        };
    }
    SourceIdMatch {
        class: "unknown",
        source_kind: None,
    }
}

fn example_for(
    name: &str,
    folders: &[String],
    documents: &[String],
    readable_ids: &[String],
) -> Option<String> {
    match name {
        "get_outline" | "read_element" => documents.first().map(|id| {
            format!(
                " Example: {{\"source_id\":\"{id}\"}} targets that referenced document; omit source_id for the document being edited. Titles and library document ids are not source ids."
            )
        }),
        "file_read" => readable_ids.first().map(|id| {
            format!(
                " Example: {{\"source_id\":\"{id}\",\"path\":\"\",\"range_mode\":\"lines\",\"offset\":1,\"count\":20}} reads attached text; titles and library document ids are not source ids."
            )
        }),
        "search_files" => Some(
            " Example: omit source_id to search every attached source; pass one attached source id to search only that source.".into(),
        ),
        "list_directory" => folders.first().map(|id| {
            format!(" Example: {{\"source_id\":\"{id}\",\"path\":\"\"}} lists that attached folder's root.")
        }),
        _ => None,
    }
}

/// REQ-PAP-306 / DET-PAP-299: derive advertised source tools from the same
/// in-context snapshot the prompt lists.
pub fn configure_source_tool_specs(
    specs: &mut Vec<ToolSpec>,
    sources: &ChatSources,
    readable: bool,
) {
    let folders = ids_matching(&sources.sources, |source| {
        source.is_folder() || source.is_library_folder()
    });
    // Issue #1434: a library folder's documents have ids derived at each
    // access, so the reading tools cannot be held to a fixed list of ids.
    let open_ids = sources.sources.iter().any(ChatSource::is_library_folder);
    let documents = if readable {
        ids_matching(&sources.sources, ChatSource::is_document)
    } else {
        Vec::new()
    };
    let text_readable_ids: Vec<String> = if readable {
        sources
            .sources
            .iter()
            .filter(|source| !source.is_known_binary_file())
            .map(|source| source.id.clone())
            .collect()
    } else {
        Vec::new()
    };
    let placeable = ids_matching(&sources.sources, |source| {
        source.is_on_disk() || source.is_managed_file()
    });

    if folders.is_empty() || !readable {
        specs.retain(|spec| spec.name != "list_directory");
    }
    // Issue #1713 / #2382 / DET-PAP-299: with nothing attached (or only
    // known-binary standalone files such as PDFs/images) every plain-text
    // reader call could only be refused; the edited document is searched with
    // find_in_document and binary attachments use upload_file/insert_image.
    if !readable || text_readable_ids.is_empty() {
        specs.retain(|spec| {
            !matches!(
                spec.name.as_str(),
                "file_read" | "line_count" | "search_files"
            )
        });
    }

    let generation = sources.generation;
    for spec in specs {
        match spec.name.as_str() {
            "list_directory" => constrain_source_id(spec, &folders),
            "file_read" | "line_count" | "search_files" if !open_ids => {
                constrain_source_id(spec, &text_readable_ids)
            }
            "get_outline" | "read_element" if !open_ids => constrain_source_id(spec, &documents),
            "file_read" | "line_count" | "search_files" | "get_outline" | "read_element" => {}
            "insert_image" | "upload_file" => constrain_source_id(spec, &placeable),
            _ => continue,
        }
        if !spec.description.contains("source generation") {
            spec.description = format!(
                "{} Attached-source generation for this turn: {generation}.",
                spec.description
            );
        }
        if !spec.description.contains("Example:") {
            if let Some(example) = example_for(&spec.name, &folders, &documents, &text_readable_ids)
            {
                spec.description.push_str(&example);
            }
        }
    }
}

/// CONFORMANCE: REQ-PAP-426 / UT-PAP-1070
/// DET-PAP-432: a local engine reads its tools first and can reuse that read
/// only while they are byte-identical. The result therefore depends on the
/// model and on whether anything is attached, never on which sources, their
/// ids or their generation. Dispatch still resolves every `source_id`.
pub fn configure_local_source_tool_specs(
    specs: &mut Vec<ToolSpec>,
    readable: bool,
    attached: bool,
) {
    // Issue #1713 / DET-PAP-299 stays: no reader that could only refuse.
    if !readable || !attached {
        specs.retain(|spec| {
            !matches!(
                spec.name.as_str(),
                "list_directory" | "file_read" | "line_count" | "search_files"
            )
        });
    }
}

/// DET-PAP-301: bounded local source-call diagnostics without private contents.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SourceCallDiagnostic {
    pub v: u8,
    pub provider: String,
    pub model: String,
    pub operation: String,
    pub reason: String,
    pub advertised_generation: u64,
    pub current_generation: u64,
    pub source_kind: Option<String>,
    pub id_match: String,
    pub recovery_attempt: u8,
    pub outcome: String,
}

const DIAGNOSTIC_RING: usize = 64;
static DIAGNOSTICS: std::sync::Mutex<Vec<SourceCallDiagnostic>> = std::sync::Mutex::new(Vec::new());

pub fn record_source_call_diagnostic(diag: SourceCallDiagnostic) {
    if crate::debug_enabled() {
        if let Ok(encoded) = serde_json::to_string(&diag) {
            eprintln!("[papyrus-debug] source-call {encoded}");
        }
    }
    if let Ok(mut ring) = DIAGNOSTICS.lock() {
        ring.push(diag);
        let extra = ring.len().saturating_sub(DIAGNOSTIC_RING);
        if extra > 0 {
            ring.drain(..extra);
        }
    }
}

#[cfg(test)]
pub fn take_recent_source_diagnostics() -> Vec<SourceCallDiagnostic> {
    DIAGNOSTICS
        .lock()
        .map(|mut ring| ring.drain(..).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authoring::tool_specs;
    use serde_json::json;

    fn source(id: &str, kind: &str) -> ChatSource {
        ChatSource {
            id: id.into(),
            name: id.into(),
            path: format!("/{id}"),
            in_context: true,
            kind: kind.into(),
            mime_type: None,
            size: None,
            digest: None,
            origin: None,
            ingestion_key: None,
            available: None,
            unavailable_reason: None,
        }
    }

    fn names(specs: &[ToolSpec]) -> Vec<&str> {
        specs.iter().map(|spec| spec.name.as_str()).collect()
    }

    /// CONFORMANCE: REQ-PAP-426 / UT-PAP-1070
    /// COUNTEREXAMPLE: an id, a generation or an example reaches a local
    /// tool, the list depends on which sources are attached, or a reader is
    /// offered with nothing attached.
    #[test]
    fn ut_pap_1070_local_source_tools_are_independent_of_sources() {
        const READERS: [&str; 4] = ["list_directory", "file_read", "line_count", "search_files"];
        let plain = tool_specs();
        let mut attached = tool_specs();
        configure_local_source_tool_specs(&mut attached, true, true);
        let mut again = tool_specs();
        configure_local_source_tool_specs(&mut again, true, true);
        assert_eq!(
            attached.len(),
            plain.len(),
            "nothing is dropped when something is attached"
        );
        for (index, spec) in attached.iter().enumerate() {
            assert_eq!(spec.name, plain[index].name);
            assert_eq!(spec.description, plain[index].description, "{}", spec.name);
            assert_eq!(spec.parameters, plain[index].parameters, "{}", spec.name);
            assert_eq!(spec.name, again[index].name);
            assert_eq!(spec.description, again[index].description);
            assert_eq!(spec.parameters, again[index].parameters);
            assert!(!spec.description.contains("generation"), "{}", spec.name);
            assert!(!spec.description.contains("Example:"), "{}", spec.name);
            assert!(
                spec.parameters["properties"]["source_id"]
                    .get("enum")
                    .is_none(),
                "{} constrains source_id",
                spec.name
            );
        }
        let listed = names(&attached);
        for name in READERS.iter().chain(["get_outline", "read_element"].iter()) {
            assert!(
                listed.contains(name),
                "{name} is offered with something attached"
            );
        }

        // The hosted contract for the same tools is what REQ-PAP-306 says.
        let mut hosted = tool_specs();
        let sources = ChatSources {
            generation: 7,
            sources: vec![source("doc-1", "document"), source("file-1", "file")],
        };
        configure_source_tool_specs(&mut hosted, &sources, true);
        let read = hosted.iter().find(|spec| spec.name == "file_read").unwrap();
        assert!(read.description.contains("generation for this turn: 7"));
        assert!(read.parameters["properties"]["source_id"]["enum"].is_array());
        let outline = hosted
            .iter()
            .find(|spec| spec.name == "get_outline")
            .unwrap();
        assert!(outline.description.contains("Example:"));
        assert!(
            !names(&hosted).contains(&"list_directory"),
            "no folder is attached"
        );

        // Nothing attached: exactly the four readers go, the rest is untouched.
        let mut empty = tool_specs();
        configure_local_source_tool_specs(&mut empty, true, false);
        let kept: Vec<&ToolSpec> = plain
            .iter()
            .filter(|spec| !READERS.contains(&spec.name.as_str()))
            .collect();
        assert_eq!(empty.len(), kept.len());
        assert_eq!(
            plain.len() - kept.len(),
            READERS.len(),
            "all four exist to be removed"
        );
        for (spec, original) in empty.iter().zip(kept) {
            assert_eq!(spec.name, original.name);
            assert_eq!(spec.description, original.description);
            assert_eq!(spec.parameters, original.parameters);
        }

        // A model that may not read gets no reader, attached or not.
        for attached in [true, false] {
            let mut unreadable = tool_specs();
            configure_local_source_tool_specs(&mut unreadable, false, attached);
            let listed = names(&unreadable);
            for name in READERS {
                assert!(
                    !listed.contains(&name),
                    "{name} offered to a model that may not read"
                );
            }
            assert_eq!(unreadable.len(), plain.len() - READERS.len());
        }
    }

    #[test]
    fn ut_pap_551_source_contract_prunes_and_constrains_ids() {
        // CONFORMANCE: REQ-PAP-306 / UT-PAP-551
        // COUNTEREXAMPLE: list_directory remains advertised without a folder,
        // or source_id accepts an id that is not in the captured snapshot.
        let mut specs = tool_specs();
        let sources = ChatSources {
            generation: 9,
            sources: vec![source("doc-1", "document"), source("file-1", "file")],
        };
        configure_source_tool_specs(&mut specs, &sources, true);
        let listed = names(&specs);
        assert!(!listed.contains(&"list_directory"), "no folder is attached");
        assert!(listed.contains(&"file_read"));
        assert!(listed.contains(&"search_files"));
        let outline = specs
            .iter()
            .find(|spec| spec.name == "get_outline")
            .unwrap();
        assert_eq!(
            outline.parameters["properties"]["source_id"]["enum"],
            json!(["doc-1"])
        );
        let read = specs.iter().find(|spec| spec.name == "file_read").unwrap();
        let ids = read.parameters["properties"]["source_id"]["enum"]
            .as_array()
            .unwrap();
        assert!(ids.contains(&json!("doc-1")));
        assert!(ids.contains(&json!("file-1")));
        assert!(!ids.contains(&json!("missing")));
        assert!(read.description.contains("generation for this turn: 9"));
        assert!(outline.description.contains("Example:"));
        assert!(outline.description.contains("doc-1"));
        assert!(
            !outline.description.contains("Quarterly"),
            "examples use capability ids, not titles"
        );
        let required = read.parameters["required"].as_array().unwrap();
        assert!(required.iter().any(|value| value == "source_id"));
    }

    #[test]
    fn ut_pap_1061_no_sources_offers_no_source_readers() {
        // CONFORMANCE: REQ-PAP-306 / UT-PAP-1061
        // COUNTEREXAMPLE: a chat with nothing attached is offered search_files,
        // so the model's search of the edited document is refused as not
        // attached; or the readers disappear once a source is attached.
        let mut specs = tool_specs();
        configure_source_tool_specs(
            &mut specs,
            &ChatSources {
                generation: 1,
                sources: Vec::new(),
            },
            true,
        );
        let listed = names(&specs);
        for gone in ["file_read", "line_count", "search_files", "list_directory"] {
            assert!(!listed.contains(&gone), "{gone} offered with no source");
        }
        for kept in [
            "get_outline",
            "read_element",
            "find_in_document",
            "insert_image",
        ] {
            assert!(listed.contains(&kept), "{kept} missing with no source");
        }

        let mut specs = tool_specs();
        let sources = ChatSources {
            generation: 2,
            sources: vec![source("file-1", "file")],
        };
        configure_source_tool_specs(&mut specs, &sources, true);
        for reader in ["file_read", "line_count", "search_files"] {
            let spec = specs
                .iter()
                .find(|spec| spec.name == reader)
                .unwrap_or_else(|| panic!("{reader} missing with a file attached"));
            assert_eq!(
                spec.parameters["properties"]["source_id"]["enum"],
                json!(["file-1"]),
                "{reader} source ids"
            );
        }
        let search = specs
            .iter()
            .find(|spec| spec.name == "search_files")
            .unwrap();
        let required = search.parameters["required"].as_array().unwrap();
        assert!(!required.iter().any(|value| value == "source_id"));
    }

    #[test]
    fn ut_pap_551_oversized_catalogue_keeps_string_ids() {
        // CONFORMANCE: REQ-PAP-306 / UT-PAP-551
        // COUNTEREXAMPLE: an oversized catalogue silently drops authorized ids
        // or emits an empty enum.
        let mut specs = tool_specs();
        let sources = ChatSources {
            generation: 2,
            sources: (0..ENUM_LIMIT + 1)
                .map(|index| source(&format!("src-{index}"), "file"))
                .collect(),
        };
        configure_source_tool_specs(&mut specs, &sources, true);
        let read = specs.iter().find(|spec| spec.name == "file_read").unwrap();
        assert!(
            read.parameters["properties"]["source_id"]
                .get("enum")
                .is_none(),
            "oversized catalogues stay free-form strings and keep server checks"
        );
    }

    #[test]
    fn ut_pap_551_insert_image_survives_unread_scope() {
        // CONFORMANCE: REQ-PAP-306 / UT-PAP-551
        // COUNTEREXAMPLE: insert_image is removed merely because file reading
        // is unavailable, or list_directory remains advertised.
        let mut specs = tool_specs();
        let sources = ChatSources {
            generation: 4,
            sources: vec![source("file-1", "file"), source("folder-1", "folder")],
        };
        configure_source_tool_specs(&mut specs, &sources, false);
        let listed = names(&specs);
        assert!(!listed.contains(&"list_directory"));
        assert!(!listed.contains(&"file_read"));
        assert!(listed.contains(&"insert_image"));
        let insert = specs
            .iter()
            .find(|spec| spec.name == "insert_image")
            .unwrap();
        let ids = insert.parameters["properties"]["source_id"]["enum"]
            .as_array()
            .unwrap();
        assert!(ids.contains(&json!("file-1")));
        assert!(ids.contains(&json!("folder-1")));
    }

    #[test]
    fn ut_pap_551_search_files_source_id_stays_optional() {
        // CONFORMANCE: REQ-PAP-306 / UT-PAP-551
        // COUNTEREXAMPLE: all-source search is lost because source_id becomes
        // required once an enum is attached.
        let mut specs = tool_specs();
        configure_source_tool_specs(
            &mut specs,
            &ChatSources {
                generation: 1,
                sources: vec![source("doc-1", "document"), source("file-1", "file")],
            },
            true,
        );
        let search = specs
            .iter()
            .find(|spec| spec.name == "search_files")
            .unwrap();
        let required = search.parameters["required"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            !required.iter().any(|value| value == "source_id"),
            "omitting source_id remains all-source search"
        );
        assert!(search.description.contains("omit source_id"));
        let outline = specs
            .iter()
            .find(|spec| spec.name == "get_outline")
            .unwrap();
        assert_eq!(
            outline.parameters["properties"]["source_id"]["enum"],
            json!(["doc-1"])
        );
    }

    #[test]
    fn ut_pap_554_classify_source_id_does_not_echo_unauthorized_ids() {
        // CONFORMANCE: REQ-PAP-307 / UT-PAP-554
        // COUNTEREXAMPLE: parked or unknown ids are classified as authorized,
        // or the classifier returns the raw unauthorized id.
        let active = ChatSources {
            generation: 3,
            sources: vec![source("doc-1", "document")],
        };
        let mut parked = source("parked-1", "folder");
        parked.in_context = false;
        let attached = ChatSources {
            generation: 3,
            sources: vec![source("doc-1", "document"), parked],
        };
        assert_eq!(
            classify_source_id("get_outline", None, &active, Some(&attached)).class,
            "omitted"
        );
        let authorized = classify_source_id("get_outline", Some("doc-1"), &active, Some(&attached));
        assert_eq!(authorized.class, "authorized");
        assert_eq!(authorized.source_kind.as_deref(), Some("document"));
        assert_eq!(
            classify_source_id("list_directory", Some("doc-1"), &active, Some(&attached)).class,
            "wrong_kind"
        );
        let parked_closed =
            classify_source_id("file_read", Some("parked-1"), &active, Some(&attached));
        assert_eq!(parked_closed.class, "parked_closed");
        assert!(parked_closed.source_kind.is_none());
        let unknown = classify_source_id("file_read", Some("invented"), &active, Some(&attached));
        assert_eq!(unknown.class, "unknown");
        assert!(unknown.source_kind.is_none());
    }

    fn assembled_image_catalogue() -> Vec<ToolSpec> {
        let capability = crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        };
        let mut specs = crate::authoring::tool_specs();
        specs.extend(crate::authoring::inspection_tool_specs());
        specs.push(crate::authoring::upload_tool_spec(
            &capability.mime_types,
            false,
        ));
        specs.push(crate::authoring::view_image_tool_spec(false));
        specs
    }

    #[test]
    fn ut_pap_551_view_image_stays_handle_based_when_a_managed_image_is_attached() {
        // CONFORMANCE: REQ-PAP-306 / UT-PAP-551
        // COUNTEREXAMPLE: attaching a managed image fabricates typeless
        // view_image.source_id so OpenAI strict conversion fails locally.
        let image = source("img-1", "image");
        let file = source("file-1", "file");
        let folder = source("folder-1", "folder");
        let document = source("doc-1", "document");
        let cases: &[(&str, Vec<ChatSource>)] = &[
            ("none", vec![]),
            ("image", vec![image.clone()]),
            ("file", vec![file.clone()]),
            ("folder", vec![folder.clone()]),
            ("document", vec![document.clone()]),
            (
                "mixed",
                vec![
                    image.clone(),
                    file.clone(),
                    folder.clone(),
                    document.clone(),
                ],
            ),
        ];
        for (label, attached) in cases {
            let mut specs = assembled_image_catalogue();
            configure_source_tool_specs(
                &mut specs,
                &ChatSources {
                    generation: 4,
                    sources: attached.clone(),
                },
                true,
            );
            let view = specs
                .iter()
                .find(|spec| spec.name == "view_image")
                .unwrap_or_else(|| panic!("{label}: view_image remains advertised"));
            let properties = view.parameters["properties"].as_object().unwrap();
            assert!(
                properties.get("handle").is_some(),
                "{label}: view_image stays handle-based"
            );
            assert!(
                properties.get("source_id").is_none(),
                "{label}: view_image must not gain source_id: {}",
                view.parameters
            );
            assert_eq!(view.parameters["required"], json!(["handle"]));
            let upload = specs
                .iter()
                .find(|spec| spec.name == "upload_file")
                .unwrap();
            assert_eq!(
                upload.parameters["properties"]["source_id"]["type"], "string",
                "{label}: upload_file.source_id stays a typed string"
            );
            let required = upload.parameters["required"].as_array().unwrap();
            assert!(required.iter().any(|value| value == "source_id"));
        }
        let mut overflow = assembled_image_catalogue();
        configure_source_tool_specs(
            &mut overflow,
            &ChatSources {
                generation: 5,
                sources: (0..ENUM_LIMIT + 1)
                    .map(|index| source(&format!("img-{index}"), "image"))
                    .collect(),
            },
            true,
        );
        let upload = overflow
            .iter()
            .find(|spec| spec.name == "upload_file")
            .unwrap();
        assert!(
            upload.parameters["properties"]["source_id"]
                .get("enum")
                .is_none(),
            "oversized catalogues keep upload_file.source_id a free-form string"
        );
        let view = overflow
            .iter()
            .find(|spec| spec.name == "view_image")
            .unwrap();
        assert!(view.parameters["properties"].get("source_id").is_none());
    }

    #[test]
    fn ut_pap_551_known_binary_sources_excluded_from_text_readers() {
        // CONFORMANCE: REQ-PAP-306 / UT-PAP-551
        // COUNTEREXAMPLE: a PDF or raster image standalone source appears in
        // file_read/line_count/search_files enums or keeps plain-text readers
        // advertised in a binary-only chat.
        let with_mime = |id: &str, kind: &str, name: &str, mime: Option<&str>| ChatSource {
            id: id.into(),
            name: name.into(),
            path: format!("/{id}"),
            in_context: true,
            kind: kind.into(),
            mime_type: mime.map(str::to_owned),
            size: Some(128),
            digest: None,
            origin: None,
            ingestion_key: None,
            available: None,
            unavailable_reason: None,
        };

        let mixed = ChatSources {
            generation: 11,
            sources: vec![
                with_mime("folder-1", "folder", "docs", None),
                with_mime("pdf-1", "file", "spec.pdf", Some("application/pdf")),
                with_mime("img-1", "image", "diagram.png", Some("image/png")),
                with_mime("txt-1", "file", "notes.txt", Some("text/plain")),
                with_mime("svg-1", "image", "icon.svg", Some("image/svg+xml")),
                with_mime("raw-1", "disk_file", "README", None),
            ],
        };
        let mut specs = assembled_image_catalogue();
        configure_source_tool_specs(&mut specs, &mixed, true);
        for reader in ["file_read", "line_count", "search_files"] {
            let spec = specs
                .iter()
                .find(|spec| spec.name == reader)
                .unwrap_or_else(|| panic!("{reader} missing in mixed chat"));
            let ids = spec.parameters["properties"]["source_id"]["enum"]
                .as_array()
                .unwrap();
            assert!(!ids.contains(&json!("pdf-1")), "{reader} must exclude PDF");
            assert!(!ids.contains(&json!("img-1")), "{reader} must exclude PNG");
            assert!(ids.contains(&json!("folder-1")));
            assert!(ids.contains(&json!("txt-1")));
            assert!(ids.contains(&json!("svg-1")));
            assert!(ids.contains(&json!("raw-1")));
        }
        let upload_ids = specs
            .iter()
            .find(|spec| spec.name == "upload_file")
            .unwrap()
            .parameters["properties"]["source_id"]["enum"]
            .as_array()
            .unwrap();
        assert!(upload_ids.contains(&json!("pdf-1")));
        assert!(upload_ids.contains(&json!("img-1")));

        // Binary-only chat (PDF + PNG only): plain-text readers omitted, upload/insert kept.
        let binary_only = ChatSources {
            generation: 12,
            sources: vec![
                with_mime("pdf-1", "file", "spec.pdf", Some("application/pdf")),
                with_mime("disk-pdf", "disk_file", "deck.pdf", None),
                with_mime("img-1", "image", "diagram.png", Some("image/png")),
            ],
        };
        let mut binary_specs = assembled_image_catalogue();
        configure_source_tool_specs(&mut binary_specs, &binary_only, true);
        let offered = names(&binary_specs);
        for omitted in ["file_read", "line_count", "search_files", "list_directory"] {
            assert!(
                !offered.contains(&omitted),
                "{omitted} must be omitted on binary-only snapshot"
            );
        }
        for kept in ["upload_file", "insert_image", "get_outline", "read_element"] {
            assert!(
                offered.contains(&kept),
                "{kept} must stay on binary-only snapshot"
            );
        }
    }
}
