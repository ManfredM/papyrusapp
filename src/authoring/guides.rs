//! Pull-based specialized authoring guides (REQ-PAP-455 / DET-PAP-479, issue #2152).
//! Keeps niche domain contracts out of the opening prompt while delivering the
//! exact shared verbatim rules on demand.

use crate::llm::{ToolCall, ToolSpec};
use serde_json::json;

use super::prompt::{
    AUTHORING_EXPERT_RULE, DOCUMENT_CHAT_RULE, DOCUMENT_STATE_RULE, EMBED_IMAGES_RULE,
    LAYOUT_INSPECTION_RULE, PARALLEL_LANGUAGE_RULE, PURE_JS_RULE, STYLE_INSPECTION_RULE,
    WRITE_IN_PARTS_RULE,
};

pub(crate) const TOOL: &str = "read_guide";
pub(crate) const TOPICS: &[&str] = &[
    "interactive-state",
    "parallel-languages",
    "images-and-media",
    "layout-and-styles",
];

const CROP_PRESENCE: &str = "Where cut_and_paste is available, it means this document contains a crop-capable raster picture: use";
const CROP_LOCAL: &str = "cut_and_paste works only when this document contains a crop-capable raster picture, which a papyrus-image reference shows: use";
const UPLOAD_PRIVACY_NOTE: &str = "Use upload_file only when native file input is useful. For a hosted model, Papyrus separately asks the user before sending the named file to its provider; local read or symbolic-link approval is not upload approval. For a model running inside Papyrus, the file stays on this machine and no transmission approval is needed.";

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.into(),
        description: "Load complete authoring rules for a specialized topic before authoring in that area: 'interactive-state' (forms/checklists/papyrus.state/papyrus.chat/JS), 'parallel-languages' (lang + data-papyrus-parallel leaf linking), 'images-and-media' (papyrus-image/upload/crop/illustrations), or 'layout-and-styles' (style/viewport inspection & multi-part writes).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "topic": {
                    "type": "string",
                    "enum": TOPICS,
                }
            },
            "required": ["topic"],
            "additionalProperties": false,
        }),
    }
}

pub(crate) fn guide_for(topic: &str, local_crop: bool) -> Option<String> {
    match topic {
        "interactive-state" => Some(format!(
            "{PURE_JS_RULE}\n\n{DOCUMENT_STATE_RULE}\n\n{DOCUMENT_CHAT_RULE}"
        )),
        "parallel-languages" => Some(PARALLEL_LANGUAGE_RULE.to_string()),
        "images-and-media" => {
            let embed = if local_crop {
                EMBED_IMAGES_RULE.replacen(CROP_PRESENCE, CROP_LOCAL, 1)
            } else {
                EMBED_IMAGES_RULE.to_string()
            };
            Some(format!("{embed}\n\n{UPLOAD_PRIVACY_NOTE}"))
        }
        "layout-and-styles" => Some(format!(
            "{AUTHORING_EXPERT_RULE}\n\n{STYLE_INSPECTION_RULE}\n\n{LAYOUT_INSPECTION_RULE}\n\n{WRITE_IN_PARTS_RULE}"
        )),
        _ => None,
    }
}

pub(crate) fn dispatch(call: &ToolCall, local_crop: bool) -> String {
    let Some(obj) = call.arguments.as_object() else {
        return format!(
            "error: read_guide expects a JSON object with 'topic'. Available topics: {}.",
            TOPICS.join(", ")
        );
    };
    if obj.len() != 1 {
        return format!(
            "error: read_guide accepts only 'topic'. Available topics: {}.",
            TOPICS.join(", ")
        );
    }
    let Some(topic) = obj.get("topic").and_then(|value| value.as_str()) else {
        return format!(
            "error: read_guide requires string 'topic'. Available topics: {}.",
            TOPICS.join(", ")
        );
    };
    guide_for(topic, local_crop).unwrap_or_else(|| {
        format!(
            "error: unknown guide topic '{topic}'. Available topics: {}.",
            TOPICS.join(", ")
        )
    })
}
