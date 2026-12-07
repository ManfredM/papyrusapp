//! REQ-PAP-427 / DET-PAP-433 / DET-PAP-434 (issues #1787, #1866):
//! One-time atomic upgrade from positional model ids (`m0`, `m1`, …),
//! legacy per-provider keys, and global Ambient listening models into
//! stable references and per-identity `ModelChoice` records.
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The receipt in the data directory; its presence makes a run a no-op.
pub const RECEIPT: &str = "model-selection-migration.json";
/// The installed configuration as it was before the first reconciliation of
/// a version with stable references (written by `prepare_app_bundle`).
pub const BEFORE_RECONCILE: &str = "papyrus.before-model-references.yaml";

/// `mN` -> stable reference, in the numbering `bootstrap.rs` used before #1787.
pub type Table = BTreeMap<String, String>;

static TABLE: OnceLock<Table> = OnceLock::new();

/// One configured row as `(provider, model)`.
pub type Row = (String, String);

const RETIRED_GLOBAL_PREFS: [&str; 9] = [
    "papyrus-model",
    "papyrus-openai-mode",
    "papyrus-anthropic-mode",
    "papyrus-gemini-mode",
    "papyrus-openai-reasoning-effort",
    "papyrus-anthropic-reasoning-effort",
    "papyrus-gemini-reasoning-effort",
    "ambient.feedback_model",
    "ambient.revision_model",
];

/// DET-PAP-433: primary `m0`, alternatives `m1…` in file order, before any
/// platform filtering; each with the reference of the same row.
pub fn table_for(rows: &[Row]) -> Table {
    let references = super::references_for_rows(rows);
    references
        .into_iter()
        .enumerate()
        .map(|(index, reference)| (format!("m{index}"), reference.to_string()))
        .collect()
}

/// `Some(new)` for a positional id, `None` for anything else (kept as is).
pub fn rewrite_id(table: &Table, value: &str) -> Option<String> {
    let digits = value.strip_prefix('m')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(
        table
            .get(value)
            .cloned()
            .unwrap_or_else(|| format!("retired/{value}")),
    )
}

/// DET-PAP-433: the table of the completed migration, for stores whose
/// records are immutable (style workspace revisions) and translated on read.
pub fn translate(value: &str) -> Option<String> {
    rewrite_id(TABLE.get()?, value)
}

/// DET-PAP-433: the rows of a `papyrus.yaml` text, primary first, as the
/// configuration numbers them; `None` when it cannot be read as one.
pub fn rows_of_yaml(text: &str) -> Option<Vec<Row>> {
    let document: serde_yaml::Value = serde_yaml::from_str(text).ok()?;
    let llm = document.get("llm")?;
    let alternatives = llm
        .get("alternatives")
        .and_then(serde_yaml::Value::as_sequence)
        .cloned()
        .unwrap_or_default();
    std::iter::once(llm)
        .chain(alternatives.iter())
        .map(|row| {
            crate::config::model_config_identity(row)
                .map(|(provider, model)| (provider.to_owned(), model.to_owned()))
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A receipt existed; nothing was read or written.
    AlreadyDone,
    /// The stores were rewritten (the paths that changed) and the receipt written.
    Migrated(Vec<PathBuf>),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Receipt {
    schema: u32,
    completed_at: String,
    table: Table,
}

/// DET-PAP-433 / DET-PAP-434: run the migration for `data_dir` with the
/// configuration rows as numbered before #1787. Any failure before the first
/// rename leaves every file unchanged and writes no receipt.
pub fn run(data_dir: &Path, rows: &[Row]) -> Result<Outcome, String> {
    let receipt_path = data_dir.join(RECEIPT);
    match crate::library_fs::read(&receipt_path) {
        Ok(bytes) => {
            let receipt: Receipt = serde_json::from_slice(&bytes)
                .map_err(|_| format!("{} is invalid", receipt_path.display()))?;
            let _ = TABLE.set(receipt.table);
            return Ok(Outcome::AlreadyDone);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot read {}: {error}", receipt_path.display())),
    }
    let table = table_for(rows);
    let plan = plan(data_dir, &table)?;
    let changed = apply(&plan)?;
    let receipt = Receipt {
        schema: 1,
        completed_at: time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
        table: table.clone(),
    };
    write_now(
        &receipt_path,
        &serde_json::to_vec_pretty(&receipt).expect("receipt serializes"),
    )?;
    let _ = TABLE.set(table);
    Ok(Outcome::Migrated(changed))
}

fn map_ref(table: &Table, raw: &str) -> String {
    rewrite_id(table, raw).unwrap_or_else(|| raw.to_owned())
}

fn migrate_writing_profile(table: &Table, value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    if let Some(model) = obj.get("model").and_then(Value::as_str) {
        let mapped = map_ref(table, model);
        let is_auto = super::ModelRef::parse(&mapped).is_ok_and(|r| r.is_auto());
        let mut next = serde_json::Map::new();
        next.insert("model".into(), Value::String(mapped));
        if is_auto {
            if let Some(route) = obj
                .get("route")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "automatic")
            {
                next.insert("route".into(), Value::String(route.to_owned()));
            }
        }
        if let Some(thinking) = obj
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            next.insert("thinking".into(), Value::String(thinking.to_owned()));
        }
        return Some(Value::Object(next));
    }
    let model_id = obj.get("modelId").and_then(Value::as_str)?.trim();
    if model_id.is_empty() {
        return None;
    }
    let mapped = map_ref(table, model_id);
    let is_auto = super::ModelRef::parse(&mapped).is_ok_and(|r| r.is_auto());
    let mut next = serde_json::Map::new();
    next.insert("model".into(), Value::String(mapped));
    if is_auto {
        if let Some(route) = obj
            .get("routeMode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "automatic")
        {
            next.insert("route".into(), Value::String(route.to_owned()));
        }
    }
    if let Some(thinking) = obj
        .get("thinkingEffort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        next.insert("thinking".into(), Value::String(thinking.to_owned()));
    }
    Some(Value::Object(next))
}

fn migrate_function_choice(table: &Table, value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    if let Some(model) = obj.get("model").and_then(Value::as_str) {
        let mut next = serde_json::Map::new();
        next.insert("model".into(), Value::String(map_ref(table, model)));
        if let Some(thinking) = obj
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            next.insert("thinking".into(), Value::String(thinking.to_owned()));
        }
        return Some(Value::Object(next));
    }
    let raw_id = obj.get("id").and_then(Value::as_str)?.trim();
    if raw_id.is_empty() {
        return None;
    }
    let mapped = map_ref(table, raw_id);
    let model = if mapped.contains('/') {
        mapped
    } else if let Some(provider) = obj
        .get("provider")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        format!("{provider}/{mapped}")
    } else {
        mapped
    };
    let mut next = serde_json::Map::new();
    next.insert("model".into(), Value::String(model));
    if let Some(thinking) = obj
        .get("thinking")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        next.insert("thinking".into(), Value::String(thinking.to_owned()));
    }
    Some(Value::Object(next))
}

fn extract_global_ambient_models(
    preferences: &Value,
    table: &Table,
) -> (Option<Value>, Option<Value>) {
    let Some(obj) = preferences.as_object() else {
        return (None, None);
    };
    let parse_key = |key: &str| -> Option<Value> {
        let raw = obj.get(key)?.as_str()?;
        let parsed: Value = serde_json::from_str(raw).ok()?;
        migrate_function_choice(table, &parsed)
    };
    (
        parse_key("ambient.feedback_model"),
        parse_key("ambient.revision_model"),
    )
}

/// Every file that changes, with its new bytes. Nothing is written here.
fn plan(data_dir: &Path, table: &Table) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let mut plan = Vec::new();
    let prefs_path = data_dir.join("ui-preferences.json");
    let prefs_value = read_json(&prefs_path)?;
    let (global_ambient_feedback, global_ambient_revision) = prefs_value
        .as_ref()
        .map(|v| extract_global_ambient_models(v, table))
        .unwrap_or((None, None));

    if let Some(mut prefs) = prefs_value {
        if rewrite_preferences(table, &mut prefs) {
            plan.push((
                prefs_path,
                serde_json::to_vec(&prefs).expect("json serializes"),
            ));
        }
    }

    let local_sel_path = data_dir.join(".local-model-selection.json");
    if let Some(mut local_sel) = read_json(&local_sel_path)? {
        if rewrite_array(table, &mut local_sel) {
            plan.push((
                local_sel_path,
                serde_json::to_vec(&local_sel).expect("json serializes"),
            ));
        }
    }

    for profile in profiles(data_dir)? {
        let prep_path = profile.join("library-preparation.json");
        if let Some(mut prep) = read_json(&prep_path)? {
            if rewrite_preparation(&mut prep, table) {
                plan.push((
                    prep_path,
                    serde_json::to_vec(&prep).expect("json serializes"),
                ));
            }
        }

        let lib_ws_path = profile.join("library-workspaces").join("workspace.json");
        if let Some(mut lib_ws) = read_json(&lib_ws_path)? {
            if rewrite_library_workspace(&mut lib_ws, table) {
                plan.push((
                    lib_ws_path,
                    serde_json::to_vec(&lib_ws).expect("json serializes"),
                ));
            }
        }

        if global_ambient_feedback.is_some() || global_ambient_revision.is_some() {
            let ambient_path = profile.join("ambient-settings.json");
            let mut ambient = read_json(&ambient_path)?.unwrap_or_else(|| json!({}));
            if let Some(obj) = ambient.as_object_mut() {
                let mut changed = false;
                if !obj.contains_key("model") {
                    if let Some(m) = &global_ambient_feedback {
                        obj.insert("model".into(), m.clone());
                        changed = true;
                    }
                }
                if !obj.contains_key("revision_model") {
                    if let Some(m) = &global_ambient_revision {
                        obj.insert("revision_model".into(), m.clone());
                        changed = true;
                    }
                }
                if changed {
                    plan.push((
                        ambient_path,
                        serde_json::to_vec(&ambient).expect("json serializes"),
                    ));
                }
            }
        }
    }
    Ok(plan)
}

fn rewrite_preparation(prep: &mut Value, table: &Table) -> bool {
    let Some(obj) = prep.as_object_mut() else {
        return false;
    };
    let legacy_thinking = obj
        .remove("thinking")
        .and_then(|v| v.as_str().map(str::to_owned));
    let had_thinking = legacy_thinking.is_some();
    let Some(model_val) = obj.get("model").cloned() else {
        return had_thinking;
    };
    if model_val.is_null() {
        return had_thinking;
    }
    if let Some(mut migrated) = migrate_function_choice(table, &model_val) {
        if let (Some(t), Some(mobj)) = (legacy_thinking.as_deref(), migrated.as_object_mut()) {
            if !t.trim().is_empty() && !mobj.contains_key("thinking") {
                mobj.insert("thinking".into(), Value::String(t.trim().to_owned()));
            }
        }
        let changed = had_thinking || migrated != model_val;
        if changed {
            obj.insert("model".into(), migrated);
        }
        return changed;
    }
    had_thinking
}

fn rewrite_library_workspace(ws: &mut Value, table: &Table) -> bool {
    let Some(selection) = ws.pointer_mut("/view/model_selection") else {
        return false;
    };
    if selection.is_null() {
        return false;
    }
    if let Some(migrated) = migrate_writing_profile(table, selection) {
        if migrated != *selection {
            *selection = migrated;
            return true;
        }
    }
    false
}

fn rewrite_preferences(table: &Table, preferences: &mut Value) -> bool {
    let Some(values) = preferences.as_object_mut() else {
        return false;
    };
    let mut changed = false;

    for key in RETIRED_GLOBAL_PREFS {
        if values.remove(key).is_some() {
            changed = true;
        }
    }
    let retired_thinking_keys: Vec<String> = values
        .keys()
        .filter(|k| k.starts_with("papyrus-thinking-level:"))
        .cloned()
        .collect();
    for key in retired_thinking_keys {
        values.remove(&key);
        changed = true;
    }

    for (key, text) in values.iter_mut() {
        let Some(raw) = text.as_str() else { continue };
        let replacement = match key.as_str() {
            "papyrus-ollama-cloud-models" => rewrite_json_text(raw, |v| rewrite_array(table, v)),
            key if key.starts_with("papyrus-workspace:") => {
                rewrite_json_text(raw, |v| rewrite_workspace(table, v))
            }
            _ => None,
        };
        if let Some(replacement) = replacement {
            *text = Value::String(replacement);
            changed = true;
        }
    }
    changed
}

/// A document workspace envelope: `profiles` and `newDocumentDefault` converted
/// to `ModelChoice` records.
fn rewrite_workspace(table: &Table, envelope: &mut Value) -> bool {
    let mut changed = false;
    if let Some(profiles) = envelope.get_mut("profiles").and_then(Value::as_object_mut) {
        for profile in profiles.values_mut() {
            if let Some(migrated) = migrate_writing_profile(table, profile) {
                if migrated != *profile {
                    *profile = migrated;
                    changed = true;
                }
            }
        }
    }
    if let Some(default) = envelope.get_mut("newDocumentDefault") {
        if let Some(migrated) = migrate_writing_profile(table, default) {
            if migrated != *default {
                *default = migrated;
                changed = true;
            }
        }
    }
    changed
}

fn rewrite_json_text(raw: &str, rewrite: impl FnOnce(&mut Value) -> bool) -> Option<String> {
    let mut value: Value = serde_json::from_str(raw).ok()?;
    rewrite(&mut value).then(|| serde_json::to_string(&value).expect("json serializes"))
}

fn rewrite_array(table: &Table, array: &mut Value) -> bool {
    let Some(items) = array.as_array_mut() else {
        return false;
    };
    let mut changed = false;
    for item in items {
        if let Some(replacement) = item.as_str().and_then(|id| rewrite_id(table, id)) {
            *item = Value::String(replacement);
            changed = true;
        }
    }
    changed
}

fn read_json(path: &Path) -> Result<Option<Value>, String> {
    match crate::library_fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| format!("{} is not valid JSON", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

fn profiles(data_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let root = crate::identities::profiles_directory(data_dir);
    let entries = match crate::library_fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("cannot list {}: {error}", root.display())),
    };
    let mut profiles = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot list {}: {error}", root.display()))?;
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            profiles.push(entry.path());
        }
    }
    profiles.sort();
    Ok(profiles)
}

/// Write every file to a temporary sibling, then rename them all. A failure
/// while preparing removes the temporaries and leaves the stores unchanged.
fn apply(plan: &[(PathBuf, Vec<u8>)]) -> Result<Vec<PathBuf>, String> {
    let mut prepared = Vec::new();
    for (path, bytes) in plan {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temporary = temporary_for(path);
        if let Err(error) = write_private(&temporary, bytes) {
            for (temporary, _) in &prepared {
                let _ = crate::library_fs::remove_file(temporary);
            }
            let _ = crate::library_fs::remove_file(&temporary);
            return Err(error);
        }
        prepared.push((temporary, path.clone()));
    }
    for (temporary, path) in &prepared {
        crate::library_fs::rename(temporary, path)
            .map_err(|error| format!("cannot replace {}: {error}", path.display()))?;
    }
    Ok(prepared.into_iter().map(|(_, path)| path).collect())
}

fn temporary_for(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("store");
    path.with_file_name(format!(".{name}.model-references.tmp"))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    #[cfg(test)]
    if FAIL_WRITE.with(|fail| fail.borrow().as_deref() == path.file_name().and_then(|n| n.to_str()))
    {
        return Err(format!("cannot write {}: injected failure", path.display()));
    }
    let write_outcome = (|| -> std::io::Result<()> {
        crate::library_fs::ensure_write(path)?;
        let mut options = crate::library_fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(path)?;
        #[cfg(windows)]
        crate::private_fs::owner_only_file(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        crate::private_fs::owner_only_file(path)?;
        Ok(())
    })();
    write_outcome.map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn write_now(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = temporary_for(path);
    write_private(&temporary, bytes)?;
    crate::library_fs::rename(&temporary, path)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

#[cfg(test)]
thread_local! {
    /// The temporary file name whose write fails (UT-PAP-1094 step 6).
    pub(crate) static FAIL_WRITE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}
