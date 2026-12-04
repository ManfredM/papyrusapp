//! Atomic partial mutation semantics for authored document state (DET-PAP-161).

pub(crate) mod entered;

/// One ordinary document-state mutation. The enum is the wire contract as well
/// as the server-side input: there is deliberately no root/replace variant and
/// no field capable of carrying a complete snapshot.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum StateOperation {
    Set {
        path: Vec<String>,
        value: serde_json::Value,
    },
    Delete {
        path: Vec<String>,
    },
}

impl StateOperation {
    pub(crate) fn path(&self) -> &[String] {
        match self {
            StateOperation::Set { path, .. } | StateOperation::Delete { path } => path,
        }
    }

    /// The top-level state key this operation writes (REQ-PAP-383).
    pub(crate) fn first(&self) -> &str {
        self.path().first().map(String::as_str).unwrap_or("")
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let path = self.path();
        if path.is_empty() {
            return Err("state path must contain at least one key".to_string());
        }
        if path.iter().any(|segment| segment.is_empty()) {
            return Err("state path keys must not be empty".to_string());
        }
        Ok(())
    }
}

fn state_object(
    value: &mut serde_json::Value,
) -> Result<&mut serde_json::Map<String, serde_json::Value>, String> {
    value
        .as_object_mut()
        .ok_or_else(|| "state path cannot traverse a non-object value".to_string())
}

fn set_path(
    current: &mut serde_json::Value,
    path: &[String],
    value: serde_json::Value,
) -> Result<(), String> {
    let object = state_object(current)?;
    if path.len() == 1 {
        object.insert(path[0].clone(), value);
        return Ok(());
    }
    let child = object
        .entry(path[0].clone())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    set_path(child, &path[1..], value)
}

fn delete_path(current: &mut serde_json::Value, path: &[String]) -> Result<(), String> {
    let object = state_object(current)?;
    if path.len() == 1 {
        object.remove(&path[0]);
        return Ok(());
    }
    let Some(child) = object.get_mut(&path[0]) else {
        return Ok(());
    };
    delete_path(child, &path[1..])
}

/// Apply one validated operation to a defensive copy of `current`.
pub(crate) fn apply_one(
    current: &serde_json::Value,
    operation: &StateOperation,
) -> Result<serde_json::Value, String> {
    if !current.is_object() {
        return Err("stored document state must be a JSON object".to_string());
    }
    operation.validate()?;
    let mut next = current.clone();
    match operation {
        StateOperation::Set { path, value } => set_path(&mut next, path, value.clone())?,
        StateOperation::Delete { path } => delete_path(&mut next, path)?,
    }
    Ok(next)
}

/// Apply a non-empty ordered operation batch to a defensive copy of
/// authoritative state. A later invalid operation cannot expose a prefix.
pub(crate) fn apply_operations(
    current: &serde_json::Value,
    operations: &[StateOperation],
) -> Result<serde_json::Value, String> {
    if operations.is_empty() {
        return Err("state update must contain at least one operation".to_string());
    }
    if !current.is_object() {
        return Err("stored document state must be a JSON object".to_string());
    }
    let mut next = current.clone();
    for operation in operations {
        operation.validate()?;
        match operation {
            StateOperation::Set { path, value } => set_path(&mut next, path, value.clone())?,
            StateOperation::Delete { path } => delete_path(&mut next, path)?,
        }
    }
    Ok(next)
}
