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
    let id_param = json!({ "type": "string", "description": "copy the exact id from the current get_outline result; never invent or increment an id" });
    let html_param =
        json!({ "type": "string", "description": crate::authoring::prompt::AUTHORED_HTML_RULE });
    vec![
        ToolSpec {
            name: "get_outline".into(),
            description: "List every element of the document as id, tag, nesting depth and a short text preview. Call this first to see the document and to get element ids. Pass a kind=document source_id — or the source_id list_directory or search_files gave a document inside a kind=library_folder source — to outline a referenced document instead: its design is named, each block carries the line number file_read/search_files use, and its ids work with read_element on the same source_id. A referenced document is read-only.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "optional: a referenced document's source id, to see how THAT document is structured and styled; omit for the document being edited" },
                "after": { "type": "string", "description": "optional: continue a long outline after this element id, as the previous part's last line tells you" }
            }, "required": [] }),
        },
        ToolSpec {
            name: "read_element".into(),
            description: "Return the exact HTML of one element by id. With a kind=document source_id (including a document's source_id from a kind=library_folder source), the id comes from get_outline on that same reference and the result is the referenced document's markup — classes and structure intact, images as papyrus-image references you can copy into an editing tool to carry the part across (Papyrus restores the real bytes). The referenced document is read-only.".into(),
            parameters: json!({ "type": "object", "properties": {
                "id": id_param,
                "source_id": { "type": "string", "description": "optional: a referenced document's source id; omit for the document being edited" },
                "offset": { "type": "integer", "minimum": 0, "description": "optional: for a large element, the position of the next part, as the previous part's first line tells you" }
            }, "required": ["id"] }),
        },
        // REQ-PAP-414 / DET-PAP-418 (issue #1687): go straight to the part a
        // question is about instead of paging through the outline.
        ToolSpec {
            name: "find_in_document".into(),
            description: "Find the elements of the document being edited whose text contains a phrase or, failing that, all of its words (case and spacing ignored). Returns each match's id, tag and a short snippet, innermost elements only, in document order. It also searches script and style code and attribute values, marking such matches code: — that is how to find a constant, an id or a size in an interactive part. Use it to go straight to the part a question is about, then read_element for the full text.".into(),
            parameters: json!({ "type": "object", "properties": {
                "query": { "type": "string", "description": "the words or phrase to find, 1 to 256 characters" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "optional: how many matches to list (default 10, at most 20)" }
            }, "required": ["query"] }),
        },
        ToolSpec {
            name: "read_chat_history".into(),
            description: "Return the most recent entries of this document's dialog history (earlier user instructions and assistant replies). The conversation is NOT in your context - call this when the user refers to it (\"like before\", \"the same as last time\").".into(),
            parameters: json!({ "type": "object", "properties": {
                "count": { "type": "integer", "description": "how many of the most recent entries to return (default 10, max 50)" }
            }, "required": [] }),
        },
        ToolSpec {
            name: "list_directory".into(),
            description: "List one directory inside a folder the user attached to this chat. Use a folder source_id from the attached-sources section and a relative path. For a kind=library_folder source — a folder of the user's own Papyrus library — the entries are its subfolders and its documents, and each document carries a source_id that reads like a kind=document source with file_read, line_count, search_files, get_outline and read_element; the path is subfolder names joined by /. Managed file/image sources are read directly with file_read instead. Every access is disclosed to the user.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached folder capability id" },
                "path": { "type": "string", "description": "relative directory path inside the attached folder; empty means its root" }
            }, "required": ["source_id"] }),
        },
        ToolSpec {
            name: "file_read".into(),
            description: format!("Read a bounded byte or line range from an attached file. Use this for text and source contents, not visual inspection: file_read does not show what an image looks like. For a folder source, path is relative to that folder; for a managed file/image source, use an empty path or its display name; for a kind=document source — another of the user's own documents, referenced into this chat — use an empty path and you receive its text as the author sees it; a document inside a kind=library_folder source reads the same way with the source_id list_directory gave it. Valid complete calls: {}. Each result is capped at 256 KiB; continue with another call for large files. Every access is disclosed to the user.", super::FILE_READ_VALID_ARGUMENTS),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached source capability id" },
                "path": { "type": "string", "description": "relative file path inside the attached folder; empty for a managed file or a referenced document" },
                "range_mode": { "type": "string", "enum": ["bytes", "lines"], "description": "bytes for a zero-based byte offset; lines for a one-based line offset" },
                "offset": { "type": "integer", "minimum": 0, "description": "zero-based when range_mode=bytes; one-based when range_mode=lines" },
                "count": { "type": "integer", "minimum": 1, "description": "positive number of bytes or complete lines to return" }
            }, "required": ["source_id", "path", "range_mode", "offset", "count"], "additionalProperties": false }),
        },
        ToolSpec {
            name: "line_count".into(),
            description: "Count logical lines in one readable text file without returning its contents. Use this instead of paging through file_read merely to measure a file. For a folder source, path is relative to that folder; for a managed file source or kind=document reference, use an empty path or its display name. Empty text is 0 lines; each LF ends one line (including CRLF); a final non-empty segment counts as one line, while a trailing LF adds no empty line. Binary files are refused. Every access is disclosed to the user.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached source capability id" },
                "path": { "type": "string", "description": "relative file path inside the attached folder; empty for a managed file or referenced document" }
            }, "required": ["source_id", "path"], "additionalProperties": false }),
        },
        ToolSpec {
            name: "search_files".into(),
            description: "Find where something occurs across what the user attached to this chat, without reading it first. Attached sources are possible task context: search when a source name, type, or the user's request makes its contents plausibly relevant, even when the user did not repeat a filename. Do not search unrelated historical material. Omit source_id to search EVERY attached source at once — folders, files, referenced documents, and the documents of library folders — which is how to answer \"where is this mentioned?\" in one call; each match then names the source it came from. Give a source_id to search only that one; a kind=library_folder source searches all of its documents, and each match names that document's source_id. Give query to search contents, name_pattern to match paths, or both; add modified_after/min_size and similar to narrow by file facts. Returns each match with its line number and surrounding lines. Prefer this over listing directories and reading candidates whenever you are looking for something rather than reading something you already located. If the answer says it is incomplete, call again with the cursor it returned and the same arguments. Generated and hidden directories such as node_modules, build output and .git are not walked into; the result says how many were passed over, and naming one as path searches it. Every search is disclosed to the user.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached source capability id; omit to search every attached source at once" },
                "path": { "type": "string", "description": "relative directory to search inside one attached folder; empty means its root, and it must be omitted when no source_id is given" },
                "query": { "type": "string", "description": "what to find inside the files" },
                "name_pattern": { "type": "string", "description": "matched against the file's path relative to the folder, using the same mode as query. This is NOT a shell glob in any mode: \"**/notes*\" matches nothing. Use \"notes\" to match the name anywhere in the path, or mode=regex with an expression such as \"notes.*\\\\.md$\"" },
                "mode": { "type": "string", "enum": ["literal", "case_insensitive", "regex"], "description": "how query and name_pattern are matched; default literal, which treats | * . ( ) [ ] as ordinary characters. Alternation and wildcards need mode=regex — in literal mode \"cat|dog\" looks for the eleven characters c-a-t-|-d-o-g and finds nothing" },
                "context_lines": { "type": "integer", "description": "lines of context to return around each match" },
                "max_results": { "type": "integer", "description": "most matches to return in this call" },
                "modified_after": { "type": "string", "description": "only files modified at or after this RFC 3339 time" },
                "modified_before": { "type": "string", "description": "only files modified at or before this RFC 3339 time" },
                "min_size": { "type": "integer", "description": "only files of at least this many bytes" },
                "max_size": { "type": "integer", "description": "only files of at most this many bytes" },
                "cursor": { "type": "string", "description": "continue an incomplete search; pass the cursor from its result unchanged, with the same arguments" }
            }, "required": [] }),
        },
        ToolSpec {
            name: "list_components".into(),
            description: "List the reusable content elements (components) the document's design system defines, as name and purpose. Call this when the user asks for something the design might define (an info box, a figure, a title block, ...).".into(),
            parameters: json!({ "type": "object", "properties": {}, "required": [] }),
        },
        ToolSpec {
            name: "read_component".into(),
            description: "Return the HTML template of one design component by name. Instantiate it with the user's content using the editing tools — keep the template's structure and class attributes exactly, replace only the example text.".into(),
            parameters: json!({ "type": "object", "properties": {
                "name": { "type": "string", "description": "component name from list_components" }
            }, "required": ["name"] }),
        },
        ToolSpec {
            name: "inspect_style".into(),
            description: "Inspect the effective saved style selected by this document. Call with no arguments first for a compact overview of its key, label, description, CSS length, saved shared-example length and component metadata. Then request only the needed bounded source: field=css; field=exampleHtml; or field=component with a component name from the overview. Component source includes its exact HTML and embedded JavaScript. The call cannot select another style and never exposes unsaved style-workspace drafts. Offsets and lengths count Unicode characters.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "field": { "type": "string", "enum": ["css", "exampleHtml", "component"] },
                    "name": { "type": "string", "description": "exact component name from the overview; valid only with field=component" },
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
            description: "Replace the element with the given id with new HTML. Use this to edit one element (e.g. a single table cell or row) in place.".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        ToolSpec {
            name: "edit_script".into(),
            description: "Precisely edit executable JavaScript inside one inline <script> without rewriting the element. Read the script first. Supply 1 to 32 exact old_code/new_code replacements; each old_code must occur exactly once and replacements must not overlap. The complete call is atomic: stale, missing, ambiguous, unsafe, or invalid edits change nothing. Before giving a final answer, make every state access use only direct papyrus.state.get(), papyrus.state.set(path, value), or papyrus.state.delete(path) calls; an older form may be repaired across multiple tool steps.".into(),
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
                                "new_code": { "type": "string", "description": "replacement JavaScript; may be empty to delete the matched fragment" }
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
            description: "Insert new HTML immediately before the element with the given id (a sibling).".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        ToolSpec {
            name: "insert_after".into(),
            description: "Insert new HTML immediately after the element with the given id (a sibling).".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        // REQ-PAP-020 / DET-PAP-020: root append has no inferred element target.
        ToolSpec {
            name: "append_document".into(),
            description: "Append new HTML at the END of the document, after all existing top-level elements. Use this for a new paragraph or section at the document end, including an empty document. Preserves all existing content. No element id is needed. Do not use append_child on a heading to add a paragraph to the document.".into(),
            parameters: json!({ "type": "object", "properties": { "html": html_param }, "required": ["html"], "additionalProperties": false }),
        },
        ToolSpec {
            name: "append_child".into(),
            description: "Append new HTML as the last child INSIDE the element with the given id. Use this to add a row to a table (append a <tr> into the <tbody> or <table> id) or an item to a list.".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param, "html": html_param }, "required": ["id", "html"] }),
        },
        ToolSpec {
            name: "delete_element".into(),
            description: "Delete the element with the given id.".into(),
            parameters: json!({ "type": "object", "properties": { "id": id_param }, "required": ["id"] }),
        },
        ToolSpec {
            name: "insert_image".into(),
            description: "Use this tool to transfer a picture—including SVG—from an attached source or a website capture made in this turn directly into this document as a base64 data: URI. After locating/viewing an attached picture, call insert_image with the same source_id and path. After open_website or inspect_website, use the exact insert_image source_id and empty path returned with that capture; do not search folders for it. Do not use file_read to copy, page through, or reconstruct picture bytes: Papyrus reads the source locally, validates it, and embeds the real bytes itself. Do not generate or pass base64, and do not use an HTML editing tool to invent the image src. External image links and active or externally dependent SVG are refused, so the document remains self-contained. Nothing is transmitted anywhere. Works with every model. alt is required: describe what the picture shows for a reader who cannot see it.".into(),
            parameters: json!({ "type": "object", "properties": {
                "source_id": { "type": "string", "description": "attached source id, or the exact website capture source_id returned by open_website/inspect_website in this turn" },
                "path": { "type": "string", "description": "relative file path inside an attached folder; empty for a managed file/image source or website capture" },
                "alt": { "type": "string", "description": "what the picture shows (required, non-empty)" },
                "id": { "type": "string", "description": "element id from get_outline the placement is relative to; omit id and position to append at the end of the document" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "where relative to id: before/after as a sibling, append as its last child, or replace the element" }
            }, "required": ["source_id", "alt"] }),
        },
        ToolSpec {
            name: "insert_image_from_url".into(),
            description: "Download a picture from a direct public HTTPS image link, validate its real bytes, and insert it into this document as a base64 data: URI. Use this after web research provides an image URL. Papyrus performs the download; do not generate base64, headers, credentials, or HTML img markup. Private-network destinations, unsafe SVG, oversized files, and non-images are refused. alt is required: describe what the picture shows for a reader who cannot see it.".into(),
            parameters: json!({ "type": "object", "properties": {
                "url": { "type": "string", "description": "direct public HTTPS URL of the image" },
                "alt": { "type": "string", "description": "what the picture shows (required, non-empty)" },
                "id": { "type": "string", "description": "element id from get_outline the placement is relative to; omit id and position to append at the end" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "where relative to id" }
            }, "required": ["url", "alt"] }),
        },
        ToolSpec {
            name: "replace_document".into(),
            description: "Replace the entire document body with one complete HTML fragment in the html argument; no element id. Use for a brand-new/empty document or when the user explicitly requests replacing the entire document. For a large document, put only the opening part here and add the rest with append_document in further calls. For a targeted change, use replace_element instead.".into(),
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
            description: "Change THIS document's design (stylesheet) to a named catalog design — the same act as the design picker, applied when the turn completes and reversible by applying the previous design back. Honesty first: if the new design defines no components while this document uses pap-* classed elements, tell the user those will stop being styled BEFORE applying; a document carrying its own imported styling is refused, because its styling would keep winning. Never restructure the document as part of a design change — offer restructuring separately, with the ordinary editing tools. This never changes a referenced document.".into(),
            parameters: json!({ "type": "object", "properties": {
                "design": { "type": "string", "description": "catalog design name, e.g. from a referenced document's outline header" }
            }, "required": ["design"] }),
        },
        // Issues #1484, #1515, #951, #1960 / REQ-PAP-386 / DET-PAP-381: what recipients may fill in or write in, and what stays locked in clones.
        ToolSpec {
            name: "set_reader_access".into(),
            description: "Open parts of THIS document for its recipients, or lock them again. When the author shares this document, recipients can never change it; they can only write in the parts opened here and fill in their fields. ANY part can be opened or locked by its outline id: a paragraph, heading, list item, table cell, whole table, section, figure, field, or <script>. Opening a part lets recipients write their own text in it (for example a Notes paragraph or Answer cells) and fill in its fields; it needs no slices. Give slices only to name the top-level papyrus.state keys the part's fields write, when you know them from the document's scripts. Locking a part marks it `data-papyrus-locked` so everything in it stays fixed for recipients, fields included, and also stays non-editable in any clone of this document (while unmarked parts remain editable in clones). With no choice made, fields are open and all text is fixed; opening text never locks a field. In the original author's document this limits nothing; in a clone, inherited locks from the original author cannot be unlocked or modified.".into(),
            parameters: json!({ "type": "object", "additionalProperties": false, "properties": {
                "ids": { "type": "array", "minItems": 1, "items": id_param.clone(), "description": "the parts to open or lock, by their exact ids from get_outline" },
                "open": { "type": "boolean", "description": "true opens the parts for recipients; false locks them" },
                "slices": { "type": "array", "items": { "type": "string" }, "description": "optional when opening: the top-level papyrus.state keys these parts' fields write, e.g. [\"hours\"]; leave out for text" }
            }, "required": ["ids", "open"] }),
        },
        // Issue #1443 / REQ-PAP-369 / DET-PAP-367: rename THIS document only.
        ToolSpec {
            name: "rename_document".into(),
            description: "Rename THIS document — the same act as the author renaming it. Use it when the author asks for a new name, or when a document created for a request has a name that no longer says what it is. It never renames a referenced document or any other document. The new title applies when this turn completes; if the author renamed the document meanwhile, their name stays.".into(),
            parameters: json!({ "type": "object", "additionalProperties": false, "properties": {
                "title": { "type": "string", "description": "the new title: one line, at most 200 characters" }
            }, "required": ["title"] }),
        },
        // Issue #1533 / REQ-PAP-406 / DET-PAP-409: the conversation records a
        // turn's outcome in the document's saved state.
        ToolSpec {
            name: "set_document_state".into(),
            description: "Write values into THIS document's saved state: the values its own scripts read with papyrus.state.get() and write with papyrus.state.set(path, value) or papyrus.state.delete(path). Use it to record the outcome of a request the document's button sent to this conversation with papyrus.chat.send(text), under the key the document's script reads (for example set [\"cme\",\"submitted\"] to \"2026-11-12\"), and when the author asks to change a value a reader entered. Each operation sets or deletes one key path; all operations apply together or none does. Other keys keep their values, including those the reader entered meanwhile. The values are written when this turn finishes; the document then re-renders and its script shows them from papyrus.state.get() on load. Never edit the <script data-papyrus-state> element itself.".into(),
            parameters: json!({ "type": "object", "additionalProperties": false, "properties": {
                "operations": { "type": "array", "minItems": 1, "maxItems": 32, "description": "applied in order", "items": {
                    "type": "object", "additionalProperties": false, "properties": {
                        "op": { "type": "string", "enum": ["set", "delete"] },
                        "path": { "type": "array", "minItems": 1, "items": { "type": "string", "minLength": 1 }, "description": "the key path, e.g. [\"cme\",\"points\"]" },
                        // OpenAI strict mode needs a typed schema (UT-PAP-221);
                        // nested objects are written key path by key path.
                        "value": { "description": "the value to set with op set: text, a number, true/false, or a list of those; leave it out (or null) for op delete. Write an object one key path at a time", "anyOf": [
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
        description: "Crop an exact rectangular region from a raster picture already embedded in this document and insert the result at an existing element. Coordinates are source-image pixels. The original picture remains unchanged. Use a papyrus-image handle from get_outline or read_element; Papyrus resolves and processes the bytes locally. Do not pass base64 or image bytes.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "handle": { "type": "string", "description": "16-character handle from a papyrus-image reference" },
                "x": { "type": "integer", "minimum": 0, "description": "left edge in source-image pixels" },
                "y": { "type": "integer", "minimum": 0, "description": "top edge in source-image pixels" },
                "width": { "type": "integer", "minimum": 1, "description": "crop width in source-image pixels" },
                "height": { "type": "integer", "minimum": 1, "description": "crop height in source-image pixels" },
                "alt": { "type": "string", "description": "what the cropped picture shows (required, non-empty)" },
                "id": { "type": "string", "description": "existing target element id from get_outline" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "where to insert relative to the target" }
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
        description: "Prepare speaker-aware local listening for the next microphone capture in this conversation. Use when the author asks to listen to a meeting or conversation with speaker attribution. Downloads the local speaker model if needed. Does not start recording: tell the author to press the microphone, then Stop, review the timestamped transcript in the composer and Send it for document creation. Speaker labels identify session voices, not named people; timestamps are approximate and overlap may be uncertain. Ordinary microphone use remains dictation.".into(),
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
                "plan_work" | "assign_helpers" | "list_helper_jobs" | "plan_steps"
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
                    | "set_reader_access"
                    | "set_document_state"
                    | "plan_steps"
                    | "plan_work"
                    | "assign_helpers"
                    | "list_helper_jobs"
                    | "read_report"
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
    let purpose = if mime_types.iter().any(|mime| mime.starts_with("image/")) {
        "Use this tool to actually see an attached image: file_read does not reveal its appearance. Inspect a plausibly relevant attached image even when the user did not repeat its name, but do not inspect unrelated sources"
    } else {
        "Use this tool when native file-format understanding is useful; use search_files or file_read for searchable text"
    };
    ToolSpec {
        name: "upload_file".into(),
        description: format!(
            "Give this model one file from an attached source. {purpose}. For a managed file or image, use its source_id with an empty path or its display name; for a folder, use its source_id with a relative file path. {delivery}. Accepted MIME types: {}.",
            mime_types.join(", ")
        ),
        parameters: json!({ "type": "object", "properties": {
            "source_id": { "type": "string", "description": "attached source capability id (folder, managed file, or managed image)" },
            "path": { "type": "string", "description": "empty or the display name for a managed file/image; relative file path for a folder" }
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
            description: "Move the rendered document view to an element or a position, and report what is visible there. Use this to look at a part of the document you cannot currently see. Pass exactly one of id or position.".into(),
            parameters: json!({ "type": "object", "properties": {
                "id": { "type": "string", "description": "stable element id from get_outline" },
                "position": {
                    "description": "\"start\", \"end\", or a number giving a position through the document; numbers outside 0 to 1 are clamped and reported as clamped",
                    "oneOf": [
                        { "type": "string", "enum": ["start", "end"] },
                        { "type": "number" }
                    ]
                }
            } }),
        },
        ToolSpec {
            name: "inspect_viewport".into(),
            description: "Measure how the currently visible part of the document actually rendered: the position and size of each visible block, whether anything is clipped or overlapping, resolved text size, weight and colour, and any captured JavaScript runtime errors, unhandled promise rejections, or console warnings/errors (`script_diagnostics`). Use this to check how an edit came out — it reports real measured layout and live script diagnostics, not the HTML you wrote. It cannot judge how something looks aesthetically.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
    ]
}

/// REQ-PAP-439 / DET-PAP-455: advertised only when Document illustrations
/// is effectively enabled in Settings › Tools.
pub fn generate_illustration_tool_spec() -> ToolSpec {
    ToolSpec {
        name: "generate_illustration".into(),
        description: "Generate a custom illustration (or revise an existing document illustration) and embed it directly into the document as a self-contained image, returning its papyrus-image: handle. Pass edit_handle to revise an existing illustration, and/or pass up to 4 reference_handles from prior document illustrations to match style, palette, and character appearance. Omit id and position to append at the end of the document, or pass id and position (for example position \"replace\" on an existing img id) to place or replace an element. alt is required: describe what the illustration shows for a reader who cannot see it.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "prompt": { "type": "string", "description": "detailed visual description of the illustration to generate or edit" },
                "alt": { "type": "string", "description": "accessible description of what the illustration shows (required, non-empty)" },
                "id": { "type": "string", "description": "optional element id from get_outline to place relative to; omit id and position to append at the end" },
                "position": { "type": "string", "enum": ["before", "after", "append", "replace"], "description": "optional placement relative to id" },
                "aspect_ratio": { "type": "string", "enum": ["1:1", "3:2", "2:3", "4:3", "3:4", "16:9", "9:16"], "description": "optional output aspect ratio" },
                "edit_handle": { "type": "string", "description": "optional 16-hex papyrus-image handle of an existing document illustration to revise" },
                "reference_handles": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 4,
                    "description": "optional list of up to 4 16-hex papyrus-image handles from this document to match visual style and characters"
                }
            },
            "required": ["prompt", "alt"]
        }),
    }
}
