//! Grok-private context primitives (DET-PAP-269/270/271, issue #659).
//!
//! These values never belong in a document package or a visible chat projection.

use super::{LlmError, TokenUsage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

// Former wire/journal threshold retained only for regression fixtures.
#[cfg(test)]
pub const MAX_STATE_BYTES: usize = 32 * 1024 * 1024;

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;

pub(super) fn protocol(message: &str) -> LlmError {
    LlmError::Protocol(format!("Grok context: {message}"))
}

pub fn digest(value: &impl Serialize) -> Result<String, LlmError> {
    let bytes = serde_json::to_vec(value).map_err(|_| protocol("cannot encode state"))?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub fn affinity_key() -> Result<String, LlmError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| protocol("cannot create cache affinity"))?;
    // RFC 4122 version/variant bits. The key contains no identifying input.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Retain every output field, including fields unknown to this client. Shape
/// validation is not permission to project provider-private content to users.
pub fn private_output(response: &Value) -> Result<Vec<Value>, LlmError> {
    let output = response
        .get("output")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| protocol("missing or empty output"))?;
    for item in output {
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| protocol("invalid output item"))?;
        if kind == "function_call" {
            for field in ["call_id", "name"] {
                if item
                    .get(field)
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                {
                    return Err(protocol("incomplete function call"));
                }
            }
            let arguments = item
                .get("arguments")
                .and_then(Value::as_str)
                .ok_or_else(|| protocol("missing function arguments"))?;
            let parsed: Value = serde_json::from_str(arguments)
                .map_err(|_| protocol("invalid function arguments"))?;
            if !parsed.is_object() {
                return Err(protocol("function arguments are not an object"));
            }
        }
    }
    Ok(output.clone())
}

#[derive(Debug, Clone)]
pub struct Compaction {
    pub output: Vec<Value>,
    pub usage: Option<TokenUsage>,
}

pub fn parse_compaction(response: &Value) -> Result<Compaction, LlmError> {
    if response.get("object").and_then(Value::as_str) != Some("response.compaction")
        || response
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Err(protocol("invalid compaction envelope"));
    }
    let output = private_output(response)?;
    if output.len() != 1 || output[0]["type"] != "compaction" {
        return Err(protocol("expected exactly one compaction item"));
    }
    for field in ["id", "encrypted_content"] {
        if output[0]
            .get(field)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err(protocol("incomplete compaction item"));
        }
    }
    if let Some(usage) = response.get("usage") {
        if !usage.is_object() {
            return Err(protocol("invalid compaction usage"));
        }
        for field in [
            "input_tokens",
            "output_tokens",
            "total_tokens",
            "cached_tokens",
            "dropped_message_count",
        ] {
            if usage.get(field).is_some_and(|v| v.as_u64().is_none()) {
                return Err(protocol("invalid compaction token count"));
            }
        }
        for (details, count) in [
            ("input_tokens_details", "cached_tokens"),
            ("output_tokens_details", "reasoning_tokens"),
        ] {
            if let Some(value) = usage.get(details) {
                if !value.is_object() || value.get(count).is_some_and(|v| v.as_u64().is_none()) {
                    return Err(protocol("invalid compaction token details"));
                }
            }
        }
    }
    Ok(Compaction {
        output,
        usage: super::parse_usage(response),
    })
}

/// REQ-PAP-352: this is request telemetry in bytes, never a token estimate.
pub fn input_bound(input: &impl Serialize) -> Result<u64, LlmError> {
    Ok(serde_json::to_vec(input)
        .map_err(|_| protocol("cannot measure input"))?
        .len() as u64)
}

/// Optional maintenance scheduling based only on measured retained usage.
pub fn should_compact(capacity: Option<u64>, measured: bool, tokens: u64) -> bool {
    measured
        && capacity
            .filter(|n| *n > 0)
            .is_some_and(|n| u128::from(tokens) * 10 >= u128::from(n) * 7)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub endpoint: String,
    pub account: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Cleanup {
    pub scope: Scope,
    pub responses: Vec<String>,
    pub files: Vec<String>,
    pub attempts: u64,
    pub uncertain: bool,
    pub last_outcome: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub version: u32,
    pub scope: Scope,
    pub affinity: String,
    pub epoch: u64,
    pub active: bool,
    pub head: Option<String>,
    pub responses: Vec<String>,
    pub files: Vec<String>,
    pub input: Vec<Value>,
    pub history_count: usize,
    pub history_digest: String,
    pub instructions_digest: String,
    pub context_tokens: u64,
    /// Legacy journals may contain byte estimates; do not trust them as measurements.
    #[serde(default)]
    pub context_measured: bool,
    pub compacted_tokens: Option<u64>,
    pub in_flight: bool,
    pub uncertain: bool,
    pub cleanup: Vec<Cleanup>,
}

impl Context {
    pub fn new(scope: Scope) -> Result<Self, LlmError> {
        Ok(Self {
            version: 1,
            scope,
            affinity: affinity_key()?,
            epoch: 0,
            active: true,
            head: None,
            responses: Vec::new(),
            files: Vec::new(),
            input: Vec::new(),
            history_count: 0,
            history_digest: digest(&Vec::<Value>::new())?,
            instructions_digest: String::new(),
            context_tokens: 0,
            context_measured: false,
            compacted_tokens: None,
            in_flight: false,
            uncertain: false,
            cleanup: Vec::new(),
        })
    }

    /// Must be saved before deletion is attempted. IDs move, never disappear.
    pub fn invalidate(&mut self) -> Result<(), LlmError> {
        let epoch = self
            .epoch
            .checked_add(1)
            .ok_or_else(|| protocol("epoch exhausted"))?;
        if !self.responses.is_empty() || !self.files.is_empty() || self.in_flight || self.uncertain
        {
            self.cleanup.push(Cleanup {
                scope: self.scope.clone(),
                responses: std::mem::take(&mut self.responses),
                files: std::mem::take(&mut self.files),
                attempts: 0,
                uncertain: self.uncertain || self.in_flight,
                last_outcome: None,
            });
        }
        self.epoch = epoch;
        self.active = false;
        self.head = None;
        self.input.clear();
        self.compacted_tokens = None;
        self.context_tokens = 0;
        self.context_measured = false;
        self.in_flight = false;
        self.uncertain = false;
        Ok(())
    }

    pub fn source_digest(&self) -> Result<String, LlmError> {
        digest(&(&self.scope, self.epoch, &self.input))
    }

    pub fn replace_compacted(
        &mut self,
        expected: &str,
        compacted: &Compaction,
    ) -> Result<(), LlmError> {
        if !self.active || self.in_flight || self.source_digest()? != expected {
            return Err(protocol("compaction source changed"));
        }
        // Prepare on a clone so every refusal is byte-for-byte atomic.
        let mut next = self.clone();
        // REQ-PAP-274: opaque context may still refer to these attachments.
        let files = std::mem::take(&mut next.files);
        next.invalidate()?;
        next.active = true;
        next.files = files;
        next.input = compacted.output.clone();
        // Compaction output usage does not measure the preserved instructions.
        next.context_tokens = 0;
        next.context_measured = false;
        next.compacted_tokens = compacted.usage.as_ref().and_then(|u| u.output);
        *self = next;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Option<Self>, LlmError> {
        let mut file = match crate::library_fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(protocol("cannot read saved context")),
        };
        use std::io::Read;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| protocol("cannot read saved context"))?;
        let state: Self =
            serde_json::from_slice(&bytes).map_err(|_| protocol("invalid saved context"))?;
        if state.version != 1 {
            return Err(protocol("unsupported saved context version"));
        }
        Ok(Some(state))
    }

    pub fn save(&self, path: &Path) -> Result<(), LlmError> {
        use std::io::Write;
        let bytes = serde_json::to_vec(self).map_err(|_| protocol("cannot encode context"))?;
        let directory = path
            .parent()
            .ok_or_else(|| protocol("invalid context path"))?;
        crate::library_fs::create_dir_all(directory)
            .map_err(|_| protocol("cannot create context directory"))?;
        let temporary_path = directory.join(format!(".{}.tmp", affinity_key()?));
        let mut options = crate::library_fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut temporary = options
            .open(&temporary_path)
            .map_err(|_| protocol("cannot stage context"))?;
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&temporary_path)
            .map_err(|_| protocol("cannot stage context"))?;
        let saved = temporary
            .write_all(&bytes)
            .and_then(|_| temporary.sync_all())
            .and_then(|_| crate::library_fs::rename(&temporary_path, path));
        if saved.is_err() {
            let _ = crate::library_fs::remove_file(&temporary_path);
            return Err(protocol("cannot persist context"));
        }
        crate::library_fs::sync_path(directory)
            .map_err(|_| protocol("cannot sync context directory"))
    }
}
