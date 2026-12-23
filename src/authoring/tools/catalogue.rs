//! Provider-neutral model-tool schemas (DET-PAP-020).

use serde_json::{json, Value};

use crate::llm::ToolSpec;
use crate::plugins::authoring::SkillDiscoveryRoute;

/// REQ-PAP-042 / DET-PAP-199: make the captured plugin snapshot authoritative
/// in the function schema itself. Models cannot call an unavailable Skill name
/// merely because a generic string happened to satisfy JSON Schema.
pub fn configure_skill_tool_specs(specs: &mut Vec<ToolSpec>, skills: &[SkillDiscoveryRoute]) {
    let mut catalogue = skills
        .iter()
        .map(|skill| (skill.name.clone(), skill.description.clone()))
        .collect::<Vec<_>>();
    catalogue.sort_by(|left, right| left.0.cmp(&right.0));
    catalogue.dedup_by(|left, right| left.0 == right.0);
    if catalogue.is_empty() {
        specs.retain(|tool| !matches!(tool.name.as_str(), "use_skill" | "read_skill_file"));
        return;
    }
    let summary = catalogue
        .iter()
        .map(|(name, description)| format!("{name} — {description}"))
        .collect::<Vec<_>>()
        .join("; ");
    let names = serde_json::Value::Array(
        catalogue
            .into_iter()
            .map(|(name, _)| serde_json::Value::String(name))
            .collect(),
    );
    for tool in specs {
        let property = match tool.name.as_str() {
            "use_skill" => "name",
            "read_skill_file" => "skill",
            _ => continue,
        };
        let Some(slot) = tool
            .parameters
            .get_mut("properties")
            .and_then(Value::as_object_mut)
            .and_then(|properties| properties.get_mut(property))
        else {
            continue;
        };
        if slot.is_object() {
            slot["enum"] = names.clone();
        }
        if tool.name == "use_skill" {
            tool.description = format!(
                "Load the full instructions of one installed Skill when its purpose matches the request. Available this turn: {summary}. Returns that Skill's guidance and the names of bundled files, or an error if the captured plugin generation became stale."
            );
        }
    }
}

/// DET-PAP-020: the editing tools advertised to the model.
pub fn tool_specs() -> Vec<ToolSpec> {
    let id_param = json!({ "type": "string", "description": "copy the exact id from get_outline; never invent or increment" });
    let html_param = json!({ "type": "string", "description": "authored HTML fragment only (real tags, no native tool transport wrappers, markdown, code fences, or <html>/<body>; never entity-encode a whole fragment)" });
    vec![
        ToolSpec {
            name: "get_outline".into(),
            description: "List elements of the document as id, tag, nesting depth, and a text preview. Omit source_id and version for the open working document; pass source_id for a read-only referenced document, or pass version (integer >= 0) to inspect a signed historical version.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "optional referenced document source id" },
                "version": { "type": "integer", "minimum": 0, "description": "optional signed historical version number (read-only; cannot be combined with source_id)" },
                "after": { "type": "string", "description": "optional element id to continue a paged outline" }
            }, "required": [] }),
        },
        ToolSpec {
            name: "read_element".into(),
            description: "Return exact HTML of one element by id (optionally from a read-only referenced source_id, or from a signed historical version, or paged with offset).".into(),
            parameters: json!({ "type": "object", "properties": {
                "id": id_param,
                "source_id": { "type": "string", "description": "optional referenced document source id" },
                "version": { "type": "integer", "minimum": 0, "description": "optional signed historical version number (read-only; cannot be combined with source_id)" },
                "offset": { "type": "integer", "minimum": 0, "description": "optional pagination offset" }
            }, "required": ["id"] }),
        },
        // REQ-PAP-414 / DET-PAP-418 (issue #1687): go straight to the part a
        // question is about instead of paging through the outline.
        ToolSpec {
            name: "find_in_document".into(),
            description: "Search visible text, inline script and style code and attribute values (including <template>, marked as code: matches) in the open document—or in a signed historical version when version is passed—by phrase or all words.".into(),
            parameters: json!({ "type": "object", "properties": {
                "query": { "type": "string", "description": "words or phrase to find (1-256 chars)" },
                "version": { "type": "integer", "minimum": 0, "description": "optional signed historical version number (read-only)" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "max matches (default 10, max 20)" }
            }, "required": ["query"] }),
        },
        ToolSpec {
            name: "list_versions".into(),
            description: "List signed published versions (or received document line versions) of THIS document with timestamps, verification status, sharing provenance, handover boundaries, and whether the working draft has unpublished edits.".into(),
            parameters: json!({ "type": "object", "properties": {}, "required": [], "additionalProperties": false }),
        },
        ToolSpec {
            name: "compare_versions".into(),
            description: "Compare two states of THIS document offline (any published/received version number like \"0\" or \"current\" for the working draft) and return a plain-language structured diff of text, tables, images, styles, and interactive behavior.".into(),
            parameters: json!({ "type": "object", "properties": {
                "from": { "type": "string", "description": "baseline version number (e.g. \"0\") or \"current\"" },
                "to": { "type": "string", "description": "target version number (e.g. \"2\") or \"current\"" },
                "offset": { "type": "integer", "minimum": 0, "description": "optional byte offset to continue a paged comparison" }
            }, "required": ["from", "to"], "additionalProperties": false }),
        },
        ToolSpec {
            name: "create_version".into(),
            description: "Create (sign and freeze) a new immutable version (Version 0, Version 1, ...) of THIS document ONLY when the author explicitly asks to create, save, or publish a version. Does not lock editing or share the document. Commits any same-turn edits first so they are included. If there are no unpublished changes since the latest intact signed version, reports unchanged with that version number instead of creating a duplicate.".into(),
            parameters: json!({ "type": "object", "properties": {}, "required": [], "additionalProperties": false }),
        },
        ToolSpec {
            name: "read_chat_history".into(),
            description: "Return recent dialog turns when the user refers to earlier messages (\"like before\", \"as discussed\").".into(),
            parameters: json!({ "type": "object", "properties": {
                "count": { "type": "integer", "description": "most recent entries to return (default 10, max 50)" }
            }, "required": [] }),
        },
        super::super::questions::tool_spec(),
        ToolSpec {
            name: "list_directory".into(),
            description: "List subfolders/files (including file size in bytes and MIME type when known) or documents in an attached folder or kind=library_folder source.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached folder capability id" },
                "path": { "type": "string", "description": "relative directory path inside folder (empty for root)" }
            }, "required": ["source_id"] }),
        },
        ToolSpec {
            name: "file_read".into(),
            description: format!("Read a bounded byte or line slice from an attached plain-text file or referenced Papyrus document (not PDFs, images, or other binary files — use upload_file for those). Valid calls: {}. Capped at 256 KiB.", super::FILE_READ_VALID_ARGUMENTS),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached source capability id" },
                "path": { "type": "string", "description": "relative path in folder, or empty for managed file/reference" },
                "range_mode": { "type": "string", "enum": ["bytes", "lines"], "description": "bytes (0-based) or lines (1-based)" },
                "offset": { "type": "integer", "minimum": 0, "description": "0-based byte offset or 1-based line offset" },
                "count": { "type": "integer", "minimum": 1, "description": "number of bytes or lines to read" }
            }, "required": ["source_id", "path", "range_mode", "offset", "count"], "additionalProperties": false }),
        },
        ToolSpec {
            name: "line_count".into(),
            description: "Count lines in a readable text file or referenced Papyrus document without returning its contents. Binary files such as PDFs and images are refused; use upload_file to inspect them instead.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached source capability id" },
                "path": { "type": "string", "description": "relative folder path, or empty for managed file/reference" }
            }, "required": ["source_id", "path"], "additionalProperties": false }),
        },
        ToolSpec {
            name: "search_files".into(),
            description: "Search text contents and/or path patterns across attached text sources (omit source_id to search all attached sources). Returns matching files, line numbers, and snippets; binary files such as PDFs and images are skipped unread (use upload_file to inspect them).".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "optional source id; omit to search all attached sources" },
                "path": { "type": "string", "description": "optional subfolder inside one attached folder (omit when source_id is omitted)" },
                "query": { "type": "string", "description": "content text or pattern to find" },
                "name_pattern": { "type": "string", "description": "path substring or regex filter (not shell glob)" },
                "mode": { "type": "string", "enum": ["literal", "case_insensitive", "regex"], "description": "match mode (default literal)" },
                "context_lines": { "type": "integer", "description": "surrounding context lines per match" },
                "max_results": { "type": "integer", "description": "max matches to return" },
                "modified_after": { "type": "string", "description": "RFC 3339 minimum mtime" },
                "modified_before": { "type": "string", "description": "RFC 3339 maximum mtime" },
                "min_size": { "type": "integer", "description": "minimum byte size" },
                "max_size": { "type": "integer", "description": "maximum byte size" },
                "cursor": { "type": "string", "description": "pagination cursor from previous incomplete result" }
            }, "required": [] }),
        },
        ToolSpec {
            name: "list_components".into(),
            description: "List reusable components in the document's design system.".into(),
            parameters: json!({ "type": "object", "properties": {}, "required": [] }),
        },
        ToolSpec {
            name: "read_component".into(),
            description: "Return exact HTML template of one design component by name (prefer inspect_style).".into(),
            parameters: json!({ "type": "object", "properties": {
                "name": { "type": "string", "description": "component name from list_components" }
            }, "required": ["name"] }),
        },
        ToolSpec {
            name: "inspect_style".into(),
            description: "Inspect the document's active saved style and reusable components. Call with no arguments for style key, label, description, lengths, and component list; pass field='css', 'exampleHtml', or 'component' (with exact component name) for bounded source.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "field": { "type": "string", "enum": ["css", "exampleHtml", "component"] },
                    "name": { "type": "string", "description": "exact component name (valid only with field=component)" },
                    "offset": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 0, "maximum": 32768 }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "use_skill".into(),
            description: "Load the full instructions of an installed skill by name (the skills and their purposes are listed in your instructions). Call this when the user's request matches a skill, then follow the instructions it returns. Returns the skill's guidance and the names of any files it bundles.".into(),
            parameters: json!({ "type": "object", "properties": {
                "name": { "type": "string", "description": "skill name from the installed-skills list" }
            }, "required": ["name"] }),
        },
        ToolSpec {
            name: "read_skill_file".into(),
            description: "Return the contents of a file bundled with a skill (e.g. a template) — the file names come from use_skill.".into(),
            parameters: json!({ "type": "object", "properties": {
                "skill": { "type": "string", "description": "skill name" },
                "path": { "type": "string", "description": "the bundled file's path relative to the skill folder, e.g. \"templates/skeleton.html\"" }
            }, "required": ["skill", "path"] }),
        },
        ToolSpec {
            name: "replace_element".into(),
            description: "Replace element id in place with new HTML.".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        ToolSpec {
            name: "edit_script".into(),
            description: "Patch JavaScript inside inline <script> id using 1-32 unique exact old_code/new_code replacements atomically (read script first). Keep papyrus.state calls direct (get(), set(path,value), delete(path)).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": id_param,
                    "edits": {
                        "type": "array",
                        "description": "1 to 32 exact, non-overlapping replacements applied atomically",
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_code": { "type": "string", "description": "exact current JavaScript fragment; include context so it occurs once" },
                                "new_code": { "type": "string", "description": "replacement JavaScript; may be empty to delete" }
                            },
                            "required": ["old_code", "new_code"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["id", "edits"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "insert_before".into(),
            description: "Insert HTML as a sibling immediately before element id.".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        ToolSpec {
            name: "insert_after".into(),
            description: "Insert HTML as a sibling immediately after element id.".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        // REQ-PAP-020 / DET-PAP-020: root append has no inferred element target.
        ToolSpec {
            name: "append_document".into(),
            description: "Append HTML at the end of the document body (no id needed).".into(),
            parameters: json!({ "type": "object", "properties": { "html": html_param }, "required": ["html"], "additionalProperties": false }),
        },
        ToolSpec {
            name: "append_child".into(),
            description: "Append HTML as the last child inside container id (e.g. <tr> into <tbody> or <li> into <ul>).".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        ToolSpec {
            name: "delete_element".into(),
            description: "Delete element id.".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param }, "required": ["id"] }),
        },
        ToolSpec {
            name: "insert_image".into(),
            description: "Embed an attached picture (including SVG) or website capture directly into this document as a base64 data: URI using the same source_id and path (alt required) so the document remains self-contained. Do not generate or pass base64. Do not use file_read.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached source id or website capture source_id" },
                "path": { "type": "string", "description": "relative path in folder, or empty for managed file/capture" },
                "alt": { "type": "string", "description": "accessible description (required, non-empty)" },
                "id": { "type": "string", "description": "target element id; omit with position to append" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "placement relative to id" }
            }, "required": ["source_id", "alt"] }),
        },
        ToolSpec {
            name: "insert_image_from_url".into(),
            description: "Download and embed a public HTTPS image URL directly into the document as a base64 data: URI (alt required).".into(),
            parameters: json!({ "type": "object", "properties": {
                "url": { "type": "string", "description": "direct public HTTPS URL of the image" },
                "alt": { "type": "string", "description": "accessible description (required, non-empty)" },
                "id": { "type": "string", "description": "target element id; omit with position to append" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "placement relative to id" }
            }, "required": ["url", "alt"] }),
        },
        ToolSpec {
            name: "replace_document".into(),
            description: "Replace the entire document body with html (for empty docs or explicit full rewrites). For a large document, put only the opening part here and add the rest with append_document.".into(),
            parameters: json!({ "type": "object", "properties": { "html": html_param }, "required": ["html"] }),
        },
        crate::authoring::delivery_plan::tool_spec(),
        ToolSpec {
            name: "plan_work".into(),
            description: "When Several helpers tools are available: parallel helpers gather and prepare information; they do not write the live document. You may start by reading, searching and understanding the request. Call plan_work to assess independent research and analysis. independent_slices counts tasks that can run without each other's results, not pieces of writing or output sections. Reading, search, fact gathering and analysis should run in parallel whenever independent. If independent_slices is two or more, you must split:true and start report tasks. A single final section can still require many independent research tasks. Being able to do all tasks yourself is not a reason for split:false. split:false is only for inherently one job: exactly one independent slice and a non-empty reason. Dependent tasks wait for prerequisites. Report tasks have title and instruction, no anchors; they return findings, sources, or proposed edits and never write the live page. Once reports settle, one final writer consolidates them into a coherent document. Existing passages may be named so helpers can gather information about them; do not mint empty headings. Tasks are the work, not helper kinds.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "split": { "type": "boolean" },
                    "independent_slices": { "type": "integer", "minimum": 1 },
                    "reason": { "type": "string" },
                    "mode": { "type": "string", "enum": ["reports", "passages"] },
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "helper": { "type": "string" },
                                "title": { "type": "string" },
                                "instruction": { "type": "string" },
                                "anchors": { "type": "array", "items": { "type": "string" } },
                                "depends_on": { "type": "array", "items": { "type": "string" } },
                                "scope": { "type": "string", "enum": ["passages", "whole_document"] }
                            },
                            "required": ["instruction"]
                        }
                    }
                },
                "required": ["split", "independent_slices"]
            }),
        },
        ToolSpec {
            name: "assign_helpers".into(),
            description: "Start named helpers on durable passages of this document. Returns job ids immediately; do not wait for the helpers to finish. Helpers must already be on the roster (Writer, Tables, Pictures, or a name the author added). Completions arrive later as facts.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "jobs": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "helper": { "type": "string" },
                                "anchors": { "type": "array", "items": { "type": "string" } },
                                "instruction": { "type": "string" },
                                "depends_on": { "type": "array", "items": { "type": "string" } },
                                "scope": { "type": "string", "enum": ["passages", "whole_document"] }
                            },
                            "required": ["helper", "anchors", "instruction"]
                        }
                    }
                },
                "required": ["jobs"]
            }),
        },
        ToolSpec {
            name: "list_helper_jobs".into(),
            description: "List helper jobs currently on this document.".into(),
            parameters: json!({ "type": "object", "properties": {}, "required": [] }),
        },
        read_report_tool_spec(),
        ToolSpec {
            name: "apply_design".into(),
            description: "Switch THIS document's design (stylesheet) to a named catalog design without restructuring content (applied on turn finish).".into(),
            parameters: json!({ "type": "object", "properties": {
                "design": { "type": "string", "description": "catalog design name" }
            }, "required": ["design"] }),
        },
        // Issues #1484, #1515, #951, #1960 / REQ-PAP-386 / DET-PAP-381: what recipients may fill in or write in, and what stays locked in clones.
        ToolSpec {
            name: "set_reader_access".into(),
            description: "Open or lock document parts by outline id for recipients (open=true lets recipients edit/fill; open=false locks with data-papyrus-locked).".into(),
            parameters: json!({ "type": "object", "additionalProperties": false, "properties": {
                "ids": { "type": "array", "minItems": 1, "items": id_param.clone(), "description": "parts to open or lock by get_outline id" },
                "open": { "type": "boolean", "description": "true opens for recipients; false locks" },
                "slices": { "type": "array", "items": { "type": "string" }, "description": "optional papyrus.state root keys when opening fields" }
            }, "required": ["ids", "open"] }),
        },
        // Issue #1443 / REQ-PAP-369 / DET-PAP-367: rename THIS document only.
        ToolSpec {
            name: "rename_document".into(),
            description: "Rename THIS document (one line, max 200 characters; applied when this turn completes).".into(),
            parameters: json!({ "type": "object", "additionalProperties": false, "properties": {
                "title": { "type": "string", "description": "new title: one line, at most 200 characters" }
            }, "required": ["title"] }),
        },
        // Issue #2372 / REQ-PAP-470 / DET-PAP-494: create a new document with a
        // starting prompt handoff, strictly when explicitly asked by the user.
        ToolSpec {
            name: "create_document".into(),
            description: "Create a new empty document in this library and hand off a starting prompt to its conversation. ONLY call this tool when the user explicitly asks to create a new document (never proactively or for ordinary edits, summaries, or replies inside the current document). Applied when this turn completes; the new document opens and starts its conversation on prompt.".into(),
            parameters: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "title": { "type": "string", "description": "Title for the new document: one line, at most 200 characters." },
                    "prompt": { "type": "string", "description": "Self-contained starting prompt to inject as the first user message in the new document's conversation." },
                    "design": { "type": "string", "description": "Optional catalog design key; omit to use the identity's default style." },
                    "folder_id": { "type": "string", "description": "Optional library folder ID in this identity; omit for the library root." },
                    "attach_current_document": { "type": "boolean", "description": "Optional (default false): set true to attach the currently open document as an active read-only context source on the new document when the new document builds on it." },
                    "source_document_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional non-archived library document IDs in this identity to attach as active read-only context sources." },
                    "source_folder_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional library folder IDs in this identity to attach as active read-only context sources." }
                },
                "required": ["title", "prompt"]
            }),
        },
        // Issue #2380 / REQ-PAP-471 / DET-PAP-495: look up existing documents and
        // folders in this active library read-only.
        ToolSpec {
            name: "find_library_documents".into(),
            description: "Read-only lookup of documents and folders in this active library. Returns matching documents (with title, folder path, archived, and editability flags) and folders with exact IDs so you can disambiguate titles with ask_user, attach sources when asked, or hand off with open_document when explicitly asked. Use search_library instead when searching inside document text across libraries.".into(),
            parameters: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": { "type": "string", "description": "Optional case-insensitive title or folder substring filter; omit to list every document and folder in the active library." },
                    "folder_id": { "type": "string", "description": "Optional library folder ID to scope documents to that folder (or \"root\" for library root)." },
                    "include_archived": { "type": "boolean", "description": "Optional (default false): include archived documents." }
                },
                "required": []
            }),
        },
        // Issue #2380 / REQ-PAP-471 / DET-PAP-495: attach existing documents or
        // folders as read-only context sources on THIS document, explicitly only.
        ToolSpec {
            name: "attach_library_source".into(),
            description: "Attach existing non-archived library documents or folders from this identity as active read-only context sources (In context) on THIS document when this turn completes. ONLY call this tool when the user explicitly asks to attach, link, or pull in existing library documents or folders as context (never proactively). At least one of source_document_ids or source_folder_ids is required.".into(),
            parameters: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "source_document_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional non-archived library document IDs in this identity to attach as active read-only context sources on THIS document." },
                    "source_folder_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional library folder IDs in this identity to attach as active read-only context sources on THIS document." }
                },
                "required": []
            }),
        },
        // Issue #2380 / REQ-PAP-471 / DET-PAP-495: open or delegate to an existing
        // editable library document in foreground or background mode, explicitly only.
        ToolSpec {
            name: "open_document".into(),
            description: "Open another non-archived document in this library and optionally inject a starting prompt into its conversation (in the foreground or in the background). ONLY call this tool when the user explicitly asks to open, switch to, or hand work off to an existing document (never proactively). If a document title is ambiguous, use ask_user first to clarify. Use mode=\"background\" ONLY when the user explicitly asks to stay in this document or run the target prompt in the background (prompt is required for background mode). Applied cleanly when this turn completes.".into(),
            parameters: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "document_id": { "type": "string", "description": "Exact ID of an existing non-archived document in this active library (from find_library_documents or attached context sources; must not be the current document)." },
                    "prompt": { "type": "string", "description": "Optional self-contained prompt to submit immediately into the target document's conversation (required when mode=\"background\"; requires the target document to be editable and idle)." },
                    "mode": { "type": "string", "enum": ["open", "background"], "description": "Optional (default \"open\"): \"open\" switches the active view to the target document and submits prompt if given; \"background\" stays on the current document and runs prompt concurrently in the target document's chat." },
                    "attach_current_document": { "type": "boolean", "description": "Optional (default false): set true to attach the currently open document as an active read-only context source on the target document." },
                    "source_document_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional extra non-archived library document IDs in this identity to attach to the target document." },
                    "source_folder_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional library folder IDs in this identity to attach to the target document." }
                },
                "required": ["document_id"]
            }),
        },
        // Issue #1533 / REQ-PAP-406 / DET-PAP-409: the conversation records a
        // turn's outcome in the document's saved state.
        ToolSpec {
            name: "set_document_state".into(),
            description: "Update THIS document's saved papyrus.state key paths (values are written when this turn finishes and read by scripts with papyrus.state.get() on load; never edit <script data-papyrus-state>).".into(),
            parameters: json!({ "type": "object", "additionalProperties": false, "properties": {
                "operations": { "type": "array", "minItems": 1, "maxItems": 32, "description": "applied in order", "items": {
                    "type": "object", "additionalProperties": false, "properties": {
                        "op": { "type": "string", "enum": ["set", "delete"] },
                        "path": { "type": "array", "minItems": 1, "items": { "type": "string", "minLength": 1 }, "description": "key path, e.g. [\"cme\",\"points\"]" },
                        // OpenAI strict mode needs a typed schema (UT-PAP-221);
                        // nested objects are written key path by key path.
                        "value": { "description": "value for op=set (omit or null for delete; write objects one key path at a time)", "anyOf": [
                            { "type": "string" }, { "type": "number" }, { "type": "boolean" },
                            { "type": "array", "items": { "anyOf": [ { "type": "string" }, { "type": "number" }, { "type": "boolean" } ] } }
                        ] }
                    }, "required": ["op", "path"] } }
            }, "required": ["operations"] }),
        },
    ]
}

/// REQ-PAP-249: appended only by a boundary that has proved the current
/// document contains an addressable crop source.
pub fn cut_and_paste_tool_spec() -> ToolSpec {
    ToolSpec {
        name: "cut_and_paste".into(),
        description: "Crop a rectangular region (source pixels) from an embedded papyrus-image handle and insert at element id; the original picture remains unchanged.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "handle": { "type": "string", "description": "16-char handle from papyrus-image reference" },
                "x": { "type": "integer", "minimum": 0, "description": "left edge in source pixels" },
                "y": { "type": "integer", "minimum": 0, "description": "top edge in source pixels" },
                "width": { "type": "integer", "minimum": 1, "description": "crop width in source pixels" },
                "height": { "type": "integer", "minimum": 1, "description": "crop height in source pixels" },
                "alt": { "type": "string", "description": "accessible description (required, non-empty)" },
                "id": { "type": "string", "description": "target element id from get_outline" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "placement relative to id" }
            },
            "required": ["handle", "x", "y", "width", "height", "alt", "id", "position"],
            "additionalProperties": false
        }),
    }
}

pub fn listening_tool_spec() -> Option<ToolSpec> {
    // Issue #1257: offered in every build now that listening ships.
    Some(ToolSpec {
        name: "prepare_listening".into(),
        description: "Prepare speaker-aware local listening for the next microphone capture (downloads local model if needed). Does not start recording; the user must press the microphone to begin.".into(),
        parameters: json!({"type":"object","properties":{},"additionalProperties":false}),
        })
}

/// DET-PAP-227 / issue #814: compose is the main conversation and keeps its
/// authorized writing catalogue, including source and viewport readers.
/// REQ-PAP-240 / DET-PAP-227 (issue #1659): settled helper reports are read
/// in parts, like a large element, instead of entering the context whole.
pub fn read_report_tool_spec() -> ToolSpec {
    ToolSpec {
        name: "read_report".into(),
        description: "Read a settled helper's report. The settled helpers come as a list of jobs with each report's size and sections, not the report text. Pass the job_id; a long report comes in parts within the reading limit, and each part says where the next one starts. To go straight to a section, pass its offset.".into(),
        parameters: json!({ "type": "object", "properties": {
            "job_id": { "type": "string", "description": "the job_id of a settled helper job" },
            "offset": { "type": "integer", "minimum": 0, "description": "optional: where to start — a section's offset, or the offset the previous part names" }
        }, "required": ["job_id"] }),
    }
}

pub fn compose_tool_specs(has_document_images: bool) -> Vec<ToolSpec> {
    let mut specs = tool_specs();
    specs.extend(listening_tool_spec());
    if has_document_images {
        specs.push(cut_and_paste_tool_spec());
    }
    specs.extend(inspection_tool_specs());
    specs
        .into_iter()
        .filter(|spec| {
            !matches!(
                spec.name.as_str(),
                "plan_work"
                    | "assign_helpers"
                    | "list_helper_jobs"
                    | "plan_steps"
                    | "ask_user"
                    | "create_document"
                    | "create_version"
                    | "find_library_documents"
                    | "attach_library_source"
                    | "open_document"
            )
        })
        .collect()
}

pub fn unique_tool_specs(specs: Vec<ToolSpec>) -> Vec<ToolSpec> {
    let mut seen = std::collections::HashSet::new();
    specs
        .into_iter()
        .filter(|spec| seen.insert(spec.name.clone()))
        .collect()
}

/// DET-PAP-227 / issue #814: helpers gather and prepare information. They keep
/// authorized readers and submit_report; they do not receive live-document
/// mutation, including submit_changes.
pub fn helper_tool_specs() -> Vec<ToolSpec> {
    let mut specs: Vec<ToolSpec> = tool_specs()
        .into_iter()
        .filter(|spec| {
            !matches!(
                spec.name.as_str(),
                "replace_element"
                    | "edit_script"
                    | "insert_before"
                    | "insert_after"
                    | "append_child"
                    | "append_document"
                    | "delete_element"
                    | "replace_document"
                    | "insert_image"
                    | "insert_image_from_url"
                    | "generate_illustration"
                    | "cut_and_paste"
                    | "apply_design"
                    | "rename_document"
                    | "create_document"
                    | "find_library_documents"
                    | "attach_library_source"
                    | "open_document"
                    | "set_reader_access"
                    | "set_document_state"
                    | "plan_steps"
                    | "plan_work"
                    | "assign_helpers"
                    | "list_helper_jobs"
                    | "read_report"
                    | "list_versions"
                    | "compare_versions"
                    | "create_version"
                    | "ask_user"
            )
        })
        .collect();
    specs.extend(inspection_tool_specs());
    specs.push(ToolSpec {
        name: "submit_report".into(),
        description: "Submit this task's report: facts, critique, notes, suggested wording, or proposed edits. Parallel helpers gather and prepare information. You do not write the live document. The main conversation writes it from every report.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "report": { "type": "string", "minLength": 1, "maxLength": 80000 }
            },
            "required": ["report"]
        }),
    });
    specs
}

/// DET-PAP-227 / issue #814: helper readers follow the actual model's
/// file-upload capability and the originating session's native-browser flag.
/// Live-document mutation stays off the helper role.
pub fn helper_tool_specs_with_capabilities(
    file_upload: Option<&crate::config::FileUploadCapability>,
    in_process: bool,
    native_website_browser: bool,
) -> Vec<ToolSpec> {
    helper_tool_specs_with_native_capabilities(
        file_upload,
        in_process,
        native_website_browser,
        false,
    )
}

pub fn helper_tool_specs_with_native_capabilities(
    file_upload: Option<&crate::config::FileUploadCapability>,
    in_process: bool,
    native_website_browser: bool,
    native_document_screenshot: bool,
) -> Vec<ToolSpec> {
    let mut specs = helper_tool_specs();
    if let Some(capability) = file_upload {
        specs.push(upload_tool_spec(&capability.mime_types, in_process));
        if capability
            .mime_types
            .iter()
            .any(|mime| mime.starts_with("image/"))
        {
            specs.push(view_image_tool_spec(in_process));
        }
        if native_website_browser && capability.mime_types.iter().any(|mime| mime == "image/png") {
            specs.extend(website_tool_specs());
        }
        if native_document_screenshot
            && capability.mime_types.iter().any(|mime| mime == "image/png")
        {
            specs.push(screenshot_document_tool_spec(in_process));
        }
    }
    // REQ-PAP-088 (issue #1195): the reading tools stay for every model.
    unique_tool_specs(specs)
}

pub fn upload_tool_spec(mime_types: &[String], in_process: bool) -> ToolSpec {
    let delivery = if in_process {
        "The file is handed to this model inside Papyrus, stays on this machine, and needs no transmission approval"
    } else {
        "The user must approve transmission before any bytes leave Papyrus"
    };
    let has_image = mime_types.iter().any(|mime| mime.starts_with("image/"));
    let has_pdf = mime_types.iter().any(|mime| mime == "application/pdf");
    let purpose = match (has_image, has_pdf) {
        (true, true) => {
            "Use this tool to inspect attached PDFs and to actually see an attached image: file_read, line_count, and search_files cannot read PDFs or reveal an image's appearance (native file-format understanding). Inspect a plausibly relevant attached image or PDF even when the user did not repeat its name, but do not inspect unrelated sources"
        }
        (true, false) => {
            "Use this tool to actually see an attached image: file_read does not reveal its appearance. Inspect a plausibly relevant attached image even when the user did not repeat its name, but do not inspect unrelated sources"
        }
        (false, true) => {
            "Use this tool to inspect attached PDFs and other supported binary files when native file-format understanding is useful: file_read, line_count, and search_files cannot read PDFs; use search_files or file_read for plain text"
        }
        (false, false) => {
            "Use this tool when native file-format understanding is useful; use search_files or file_read for searchable text"
        }
    };
    ToolSpec {
        name: "upload_file".into(),
        description: format!(
            "Give this model one file from an attached source. {purpose}. For a managed file or image, use its source_id with an empty path or its display name; for a folder, use its source_id with a relative file path. When uploading a multi-page PDF on a local vision model, you may pass optional 1-based start_page and end_page bounds to read long PDFs in page ranges. {delivery}. Accepted MIME types: {}.",
            mime_types.join(", ")
        ),
        parameters: json!({ "type": "object", "properties": {
            "source_id": { "type": "string", "description": "attached source capability id (folder, managed file, or managed image)" },
            "path": { "type": "string", "description": "empty or the display name for a managed file/image; relative file path for a folder" },
            "start_page": { "type": "integer", "minimum": 1, "description": "optional 1-based first PDF page to render on local vision models" },
            "end_page": { "type": "integer", "minimum": 1, "description": "optional 1-based inclusive last PDF page to render on local vision models" }
        }, "required": ["source_id", "path"] }),
    }
}

/// REQ-PAP-163: advertised only when the selected model's capability declares
/// at least one `image/*` type — looking at a picture is a transmission, and a
/// model that cannot receive one is told so plainly instead.
pub fn view_image_tool_spec(in_process: bool) -> ToolSpec {
    let delivery = if in_process {
        "The image is handed to you inside Papyrus, stays on this machine, and needs no transmission approval."
    } else {
        "The user must approve before the image is sent to you."
    };
    ToolSpec {
        name: "view_image".into(),
        description: format!("Actually look at one of the document's images: pass its papyrus-image handle from get_outline or read_element and the image is delivered to you as a real image input. {delivery} Use only when you genuinely need to see the picture — the reference alone tells you where it is and what it shows."),
        parameters: json!({ "type": "object", "properties": {
            "handle": { "type": "string", "description": "the image's handle, e.g. papyrus-image:1f2e3d4c5b6a7988 (anything after the handle is ignored)" }
        }, "required": ["handle"] }),
    }
}

/// REQ-PAP-272: tools backed by the native, off-screen website browser. The
/// HTTP route advertises these only after the native host's protocol handshake
/// and an image-capable model selection have both been observed.
pub fn website_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "open_website".into(),
            description: "Open a public HTTPS website in Papyrus' isolated, invisible browser and receive a screenshot of its first viewport. The user approves this capability once for the chat; do not ask them to approve individual sites.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "public HTTPS URL to open" }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "inspect_website".into(),
            description: "Move the already-open isolated website to a deterministic vertical position and receive a new screenshot. Use start, end, or a fraction from 0 to 1.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "position": {
                        "oneOf": [
                            { "type": "string", "enum": ["start", "end"] },
                            { "type": "number", "minimum": 0, "maximum": 1 }
                        ]
                    }
                },
                "required": ["position"],
                "additionalProperties": false
            }),
        },
    ]
}

/// REQ-PAP-438 / DET-PAP-453: advertised only when the selected model declares
/// `image/png` AND a native screenshot host has registered for this session.
pub fn screenshot_document_tool_spec(in_process: bool) -> ToolSpec {
    let delivery = if in_process {
        "The screenshot is handed to you inside Papyrus, stays on this machine, and needs no transmission approval."
    } else {
        "The user must approve before the screenshot is sent to you."
    };
    ToolSpec {
        name: "screenshot_document".into(),
        description: format!(
            "Capture a real PNG screenshot of the rendered document in the live canvas so you can visually inspect layout, typography, styling, charts, and interactive rendering. Omit both arguments to capture the currently visible viewport, or pass at most one of id or position to scroll there first and then capture. {delivery} Read-only: never alters document content, selection, or focus."
        ),
        parameters: json!({ "type": "object", "properties": {
            "id": { "type": "string", "description": "optional: stable element id from get_outline to scroll into view before capturing" },
            "position": {
                "description": "optional: \"start\", \"end\", or a number giving a position through the document to scroll to before capturing; numbers outside 0 to 1 are clamped and reported as clamped",
                "oneOf": [
                    { "type": "string", "enum": ["start", "end"] },
                    { "type": "number" }
                ]
            }
        } }),
    }
}

/// DET-PAP-072: inspection tools. Advertised unconditionally — they carry no
/// image and need no `file_upload` capability, so they work identically on a
/// local model that drops image parts.
pub fn inspection_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "scroll_document".into(),
            description: "Scroll the rendered document to element id or position ('start', 'end', or 0..1) and report what is visible.".into(),
            parameters: json!({ "type": "object", "properties": {
                "id": { "type": "string", "description": "stable element id from get_outline" },
                "position": {
                    "description": "\"start\", \"end\", or 0..1 position fraction",
                    "oneOf": [
                        { "type": "string", "enum": ["start", "end"] },
                        { "type": "number" }
                    ]
                }
            } }),
        },
        ToolSpec {
            name: "inspect_viewport".into(),
            description: "Measure rendered layout geometry, clipping/overlap, typography, and live JS script_diagnostics in the visible viewport.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
    ]
}

/// REQ-PAP-439 / DET-PAP-455: advertised only when Document illustrations
/// is effectively enabled in Settings › Tools.
pub fn generate_illustration_tool_spec() -> ToolSpec {
    ToolSpec {
        name: "generate_illustration".into(),
        description: "Generate or revise a custom illustration (edit_handle / up to 4 reference_handles) and embed it directly into the document (alt required).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "prompt": { "type": "string", "description": "visual description of the illustration to generate or edit" },
                "alt": { "type": "string", "description": "accessible description (required, non-empty)" },
                "id": { "type": "string", "description": "optional element id to place relative to" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "optional placement relative to id" },
                "aspect_ratio": { "type": "string", "enum": ["1:1", "3:2", "2:3", "4:3", "3:4", "16:9", "9:16"], "description": "optional aspect ratio" },
                "edit_handle": { "type": "string", "description": "optional 16-hex papyrus-image handle to revise" },
                "reference_handles": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 4,
                    "description": "optional list of up to 4 16-hex papyrus-image handles to match style"
                }
            },
            "required": ["prompt", "alt"]
        }),
    }
}
