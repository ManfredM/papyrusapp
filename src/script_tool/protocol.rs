//! DET-PAP-438 (issue #1756): the script channel's wire protocol, version 1.
//!
//! One JSON object per line on the helper's standard input (server → helper)
//! and standard output (helper → server). Compiled into the server library and,
//! through `#[path]`, into the `papyrus-script` helper, so both ends share one
//! definition.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const PROTOCOL_VERSION: u32 = 1;

/// DD-203: the resource limits a script runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub memory_bytes: u64,
    pub cpu_seconds: u64,
    pub recursion_depth: u32,
}

/// Server → helper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToHelper {
    Start {
        protocol: u32,
        script: String,
        functions: Vec<String>,
        limits: Limits,
    },
    Result {
        id: u64,
        value: String,
    },
    Error {
        id: u64,
        message: String,
    },
}

/// Why a script did not finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Syntax,
    Exception,
    Memory,
    Time,
    Recursion,
    Protocol,
}

/// Helper → server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FromHelper {
    Call {
        id: u64,
        function: String,
        arguments: Map<String, Value>,
    },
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

/// One message as one line, newline included. JSON escapes every line break
/// inside strings, so the encoding never contains a bare `\n` but the last.
pub fn encode<T: Serialize>(message: &T) -> String {
    let mut line = serde_json::to_string(message).expect("protocol messages always serialize");
    line.push('\n');
    line
}

pub fn decode<'a, T: Deserialize<'a>>(line: &'a str) -> Result<T, String> {
    serde_json::from_str(line.trim_end_matches(['\n', '\r']))
        .map_err(|error| format!("not a valid message: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round<T>(message: T, expected: Value)
    where
        T: Serialize + for<'a> Deserialize<'a> + PartialEq + std::fmt::Debug,
    {
        let line = encode(&message);
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1, "one line: {line}");
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value, expected);
        assert_eq!(decode::<T>(&line).unwrap(), message);
    }

    #[test]
    fn ut_pap_1099_wire_protocol_round_trip() {
        // CONFORMANCE: REQ-PAP-430 / UT-PAP-1099
        // COUNTEREXAMPLE: a failure kind encoded as "Memory", call arguments
        // carried as a string, or a message spread over two lines.
        let limits = Limits {
            memory_bytes: 268_435_456,
            cpu_seconds: 300,
            recursion_depth: 1000,
        };
        round(
            ToHelper::Start {
                protocol: 1,
                script: "x = 1\nx".into(),
                functions: vec!["get_outline".into(), "find_in_document".into()],
                limits,
            },
            json!({"type": "start", "protocol": 1, "script": "x = 1\nx",
                   "functions": ["get_outline", "find_in_document"],
                   "limits": {"memory_bytes": 268435456, "cpu_seconds": 300, "recursion_depth": 1000}}),
        );
        round(
            ToHelper::Result {
                id: 3,
                value: "a\nb".into(),
            },
            json!({"type": "result", "id": 3, "value": "a\nb"}),
        );
        round(
            ToHelper::Error {
                id: 4,
                message: "unknown id".into(),
            },
            json!({"type": "error", "id": 4, "message": "unknown id"}),
        );
        let mut arguments = Map::new();
        arguments.insert("query".into(), json!("invoices"));
        arguments.insert("limit".into(), json!(5));
        round(
            FromHelper::Call {
                id: 1,
                function: "find_in_document".into(),
                arguments,
            },
            json!({"type": "call", "id": 1, "function": "find_in_document",
                   "arguments": {"query": "invoices", "limit": 5}}),
        );
        round(
            FromHelper::Finished {
                value: json!({"count": 3, "ids": ["p1", "p2"]}),
                output: "done\n".into(),
            },
            json!({"type": "finished", "value": {"count": 3, "ids": ["p1", "p2"]}, "output": "done\n"}),
        );
        for (kind, wire) in [
            (FailureKind::Syntax, "syntax"),
            (FailureKind::Exception, "exception"),
            (FailureKind::Memory, "memory"),
            (FailureKind::Time, "time"),
            (FailureKind::Recursion, "recursion"),
            (FailureKind::Protocol, "protocol"),
        ] {
            round(
                FromHelper::Failed {
                    kind,
                    message: "m".into(),
                    output: "o".into(),
                },
                json!({"type": "failed", "kind": wire, "message": "m", "output": "o"}),
            );
        }

        assert!(decode::<FromHelper>("[1, 2]").is_err());
        assert!(decode::<FromHelper>("{\"type\": \"hello\"}").is_err());
        assert!(
            decode::<FromHelper>("{\"type\": \"call\", \"id\": 1, \"function\": \"f\"}").is_err()
        );
        assert!(decode::<FromHelper>(
            "{\"type\": \"call\", \"id\": 1, \"function\": \"f\", \"arguments\": \"x\"}"
        )
        .is_err());
        assert!(decode::<ToHelper>("{\"type\": \"result\", \"id\": 1}").is_err());
        assert!(decode::<ToHelper>("not json").is_err());
    }
}
