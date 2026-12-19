//! REQ-PAP-430 / REQ-PAP-431 / SYS-PAP-238 (issue #1756): the model runs a
//! Python script that calls Papyrus tools. The script runs in Monty inside a
//! separate `papyrus-script` helper process (DD-202); every call it makes comes
//! back over the channel of DET-PAP-438 and runs through the tool loop's own
//! gates and dispatch (DET-PAP-440).

#[cfg(test)]
mod engine;
pub mod protocol;
pub mod runner;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::llm::ToolSpec;
pub use protocol::{FailureKind, Limits};
pub use runner::{run, ScriptHost};

pub const TOOL: &str = "run_script";

/// DD-203: resource limits, not work limits.
pub const LIMITS: Limits = Limits {
    memory_bytes: 256 << 20,
    cpu_seconds: 300,
    recursion_depth: 1000,
};

/// DET-PAP-440 (slice 1): the reading tools a script may call — the edited
/// or a referenced document, attached files and folders, and the Library —
/// in the order a script is handed them.
pub const SCRIPT_CALLABLE: [&str; 9] = [
    "get_outline",
    "read_element",
    "find_in_document",
    "list_directory",
    "file_read",
    "line_count",
    "search_files",
    "search_library",
    "read_library_context",
];

/// DET-PAP-440 (issue #2318): override — `0` disables `run_script` for all
/// models (used by test harnesses and comparative benchmarks); `1` or unset
/// enables it for every tool-capable model.
pub const OPT_IN_ENV: &str = "PAPYRUS_SCRIPT_TOOL";

/// Serialises the tests that set `PAPYRUS_SCRIPT_TOOL`.
#[cfg(test)]
pub(crate) static OPT_IN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// DET-PAP-440 (issue #2318): whether `run_script` is enabled, given the
/// override's value. Enabled for all models unless explicitly forced off
/// with `0`.
pub fn enabled_with(override_value: Option<&str>, _model: &str) -> bool {
    !matches!(override_value, Some("0"))
}

/// DET-PAP-440: whether `run_script` is enabled for `model` now. In this
/// crate's own tests an unset override counts as `0`, so fixture tests opt
/// in explicitly when they exercise `run_script`.
pub fn enabled_for(model: &str) -> bool {
    let value = std::env::var(OPT_IN_ENV).ok();
    let value = if cfg!(test) {
        Some(value.as_deref().unwrap_or("0"))
    } else {
        value.as_deref()
    };
    enabled_with(value, model)
}
pub const HELPER_ENV: &str = "PAPYRUS_SCRIPT_HELPER";

fn helper_file_name() -> &'static str {
    if cfg!(windows) {
        "papyrus-script.exe"
    } else {
        "papyrus-script"
    }
}

/// DET-PAP-440 / DET-PAP-038 (issue #1845): `PAPYRUS_SCRIPT_HELPER` when test
/// overrides are permitted and it names a file, else `papyrus-script` beside
/// the running executable.
pub fn helper_executable() -> Option<PathBuf> {
    if crate::secrets::test_overrides_permitted() {
        if let Some(path) = std::env::var_os(HELPER_ENV).map(PathBuf::from) {
            return path.is_file().then_some(path);
        }
    }
    let path = std::env::current_exe()
        .ok()?
        .parent()?
        .join(helper_file_name());
    path.is_file().then_some(path)
}

/// Tests: point `PAPYRUS_SCRIPT_HELPER` at the helper Cargo built into the
/// target directory, which is an ancestor of the test executable's directory.
#[cfg(test)]
pub(crate) fn use_built_helper() -> PathBuf {
    let exe = std::env::current_exe().expect("test executable");
    let path = exe
        .ancestors()
        .skip(1)
        .take(6)
        .map(|dir| dir.join(helper_file_name()))
        .find(|path| path.is_file())
        .expect("papyrus-script is not built; run `cargo build --no-default-features --bin papyrus-script` first");
    std::env::set_var(HELPER_ENV, &path);
    path
}

/// DET-PAP-443 (DD-204): the element editing tools a script may call, in the
/// order a script is handed them.
pub const SCRIPT_EDITS: [&str; 8] = [
    "replace_element",
    "insert_before",
    "insert_after",
    "append_child",
    "append_document",
    "delete_element",
    "edit_script",
    "cut_and_paste",
];

/// DET-PAP-442: the function a script finds connected tools with.
pub const SEARCH_TOOLS: &str = "search_tools";

/// DET-PAP-199: every MCP tool's external name begins with this.
const MCP_PREFIX: &str = "mcp__";

fn mcp_names(specs: &[ToolSpec]) -> impl Iterator<Item = &str> {
    specs
        .iter()
        .map(|spec| spec.name.as_str())
        .filter(|name| name.starts_with(MCP_PREFIX))
}

/// The functions a script is handed this turn: the reading tools the turn
/// offers, in `SCRIPT_CALLABLE` order, its element editing tools in
/// `SCRIPT_EDITS` order, then its MCP tools and, with them, `search_tools`
/// (DET-PAP-440, DET-PAP-442, DET-PAP-443).
pub fn handed_functions(specs: &[ToolSpec]) -> Vec<String> {
    let mut functions: Vec<String> = SCRIPT_CALLABLE
        .iter()
        .chain(SCRIPT_EDITS.iter())
        .filter(|name| specs.iter().any(|spec| spec.name == **name))
        .map(|name| name.to_string())
        .collect();
    let before = functions.len();
    functions.extend(mcp_names(specs).map(String::from));
    if functions.len() > before {
        functions.push(SEARCH_TOOLS.into());
    }
    functions
}

/// DET-PAP-440: `name(required, …, optional=None, …)` from the tool's own
/// parameter schema, so the signature a script sees never drifts from it.
fn signature(spec: &ToolSpec) -> String {
    let parameters = &spec.parameters;
    let required: Vec<&str> = parameters["required"]
        .as_array()
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let optional = parameters["properties"]
        .as_object()
        .into_iter()
        .flat_map(|properties| properties.keys())
        .filter(|name| !required.contains(&name.as_str()))
        .map(|name| format!("{name}=None"));
    let arguments: Vec<String> = required
        .iter()
        .map(|name| name.to_string())
        .chain(optional)
        .collect();
    format!("{}({})", spec.name, arguments.join(", "))
}

/// DET-PAP-440 (issue #2327): the exact closed list of pure-compute Python
/// standard-library modules implemented by the pinned Monty engine.
pub const SCRIPT_STDLIB_MODULES: [&str; 21] = [
    "json",
    "csv",
    "re",
    "math",
    "statistics",
    "decimal",
    "collections",
    "itertools",
    "functools",
    "datetime",
    "bisect",
    "copy",
    "dataclasses",
    "fnmatch",
    "hashlib",
    "base64",
    "binascii",
    "random",
    "tomllib",
    "typing",
    "unicodedata",
];

/// DET-PAP-440: the specification, for the functions this turn hands a script.
pub fn tool_spec(specs: &[ToolSpec]) -> ToolSpec {
    let listed = SCRIPT_CALLABLE
        .iter()
        .filter_map(|name| specs.iter().find(|spec| spec.name == *name))
        .map(signature)
        .collect::<Vec<_>>()
        .join(", ");
    let modules = SCRIPT_STDLIB_MODULES.join(", ");
    // IT-PAP-377: what makes totals over a large file come out right.
    let large_files = if specs.iter().any(|spec| spec.name == "file_read") {
        r#" To answer from a file too large for one call, read it page by page with file_read(range_mode="lines"), starting at offset=1 and continuing at each result's next_start_line until eof is true: line pages always hold whole lines of text, while byte pages cut rows and can arrive as base64. Parse each page's content with the csv module, never by splitting on commas, and update running totals on every page instead of collecting the rows, because a script has 256 MiB of memory. Add money with decimal.Decimal or as integer cents, never as floats."#
    } else {
        ""
    };
    let binary_note = if specs.iter().any(|spec| {
        matches!(
            spec.name.as_str(),
            "file_read" | "line_count" | "search_files"
        )
    }) {
        " PDFs, images, and other binary files cannot be read with file_read, line_count, or search_files; inspect them outside run_script with upload_file."
    } else {
        ""
    };
    let edits = SCRIPT_EDITS
        .iter()
        .filter_map(|name| specs.iter().find(|spec| spec.name == *name))
        .map(signature)
        .collect::<Vec<_>>()
        .join(", ");
    let editing = if edits.is_empty() {
        " Do not use it to write or change the document; use the editing tools for that."
            .to_string()
    } else {
        format!(
            " Editing functions, which change this document exactly like the editing tools, in the order the script calls them: {edits}. Each returns that tool's text result as a str. Their changes are saved with the rest of this turn's edits, and if the script fails, every change it made is undone. Use them to change existing content you read and compute; write new content that needs no reading or computing with the editing tools directly."
        )
    };
    let connected = match mcp_names(specs).count() {
        0 => String::new(),
        count => {
            let (noun, verb) = if count == 1 {
                ("tool", "is a function")
            } else {
                ("tools", "are functions")
            };
            format!(
                " The {count} connected {noun} of this conversation (named mcp__…) {verb} too: call {SEARCH_TOOLS}(query=...) to find them by purpose; it returns JSON with each match's name, description, input_schema and read_only. Call a connected tool with its input_schema's fields as keyword arguments; it returns the tool's text. A connected tool that changes something in another service does change it."
            )
        }
    };
    ToolSpec {
        name: TOOL.into(),
        description: format!(
            "Run a short Python script that calls Papyrus's tools as functions: reading this document, documents and files attached to the chat and the Library, and, where listed, editing this document. Use it when an answer needs many reads, or counting and arithmetic over what they return: one script replaces many tool calls, and only the script's result comes back to you, not what each call returned. Functions available, called with keyword arguments exactly like the tools: {listed}. Each returns that tool's text result as a str; a tool error raises RuntimeError with its message.{large_files}{binary_note}{connected} The value of the script's last expression is returned to you as JSON, together with anything it printed. The Python is a subset: only built-ins and these standard-library modules exist: {modules}. No other standard-library modules exist, pandas, numpy and other packages do not exist, and there is no file, network or system access.{editing}"
        ),
        parameters: json!({
            "type": "object",
            "properties": {
                "script": { "type": "string", "description": "the Python source to run" }
            },
            "required": ["script"],
            "additionalProperties": false,
        }),
    }
}

/// DET-PAP-440: while the development override is set, name the model and
/// whether the tool was offered, so a qualification run (DET-PAP-448) records
/// the name the enablement uses.
pub fn log_offer(model: &str, offered: bool) {
    if std::env::var_os(OPT_IN_ENV).is_some() {
        let verdict = if offered { "offered" } else { "not offered" };
        eprintln!("[papyrus] run_script for {model}: {verdict}");
    }
}

/// DET-PAP-440: `run_script`, when it is enabled for `model`, the helper is
/// present and at least one callable tool is advertised.
pub fn offered_spec(specs: &[ToolSpec], model: &str) -> Option<ToolSpec> {
    if !enabled_for(model) {
        return None;
    }
    helper_executable()?;
    let functions = handed_functions(specs);
    (!functions.is_empty()).then(|| tool_spec(specs))
}

/// How a script ended.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptOutcome {
    Finished {
        value: Value,
        output: String,
    },
    Failed {
        kind: FailureKind,
        message: String,
        output: String,
    },
}

impl ScriptOutcome {
    pub fn failed(kind: FailureKind, message: impl Into<String>) -> Self {
        ScriptOutcome::Failed {
            kind,
            message: message.into(),
            output: String::new(),
        }
    }

    /// DET-PAP-440: the `run_script` tool result the model reads.
    pub fn tool_text(&self) -> String {
        self.tool_text_with_edits(0)
    }

    /// DET-PAP-443: the tool text, saying how many document edits the script
    /// made — kept when it finished, undone when it failed.
    pub fn tool_text_with_edits(&self, edits: u64) -> String {
        match self {
            ScriptOutcome::Finished { value, output } => {
                let mut result = serde_json::Map::new();
                result.insert("result".into(), value.clone());
                if !output.is_empty() {
                    result.insert("printed".into(), Value::String(output.clone()));
                }
                if edits > 0 {
                    result.insert("edits".into(), Value::from(edits));
                }
                Value::Object(result).to_string()
            }
            ScriptOutcome::Failed {
                kind,
                message,
                output,
            } => {
                let phrase = match kind {
                    FailureKind::Syntax => "is not Python that Papyrus can run",
                    FailureKind::Exception => "raised an exception",
                    FailureKind::Memory => "ran out of memory (256 MiB)",
                    FailureKind::Time => "computed for longer than 300 seconds",
                    FailureKind::Recursion => "recursed too deeply",
                    FailureKind::Protocol => "helper stopped unexpectedly",
                };
                let mut text = format!("error: the script {phrase}\n{message}");
                if edits > 0 {
                    let (noun, verb) = if edits == 1 {
                        ("edit", "was")
                    } else {
                        ("edits", "were")
                    };
                    text.push_str(&format!(
                        "\nIts {edits} {noun} to the document {verb} undone."
                    ));
                }
                if !output.is_empty() {
                    text.push_str("\nPrinted before the failure:\n");
                    text.push_str(output);
                }
                text
            }
        }
    }
}
