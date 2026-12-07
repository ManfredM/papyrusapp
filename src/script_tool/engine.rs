//! DET-PAP-439 (issue #1756): run one script in Monty and talk to the server
//! over the wire protocol. Compiled into the `papyrus-script` helper; in the
//! server library only for its unit tests, because Papyrus never runs a script
//! in its own process (DD-202).

use std::io::{self, BufRead, Read, Write};
use std::time::{Duration, Instant};

use monty::{MontyRun, RunProgress};
use monty_types::{
    CompileOptions, ExcType, ExtFunctionResult, MontyException, MontyObject, NameLookupResult,
    ObjectRef, PrintWriter, ResourceLimits, ResourceTracker,
};
use serde_json::{Map, Value};

use super::protocol::{self, FailureKind, FromHelper, Limits, ToHelper, PROTOCOL_VERSION};

/// Nesting beyond this depth in a value crossing the channel is refused (an
/// argument) or written as its `repr` (the result); it also stops a value
/// that contains itself.
const VALUE_DEPTH: usize = 128;

/// Maximum captured `print` output per script run (4 MiB, issue #1855).
const MAX_PRINTED_BYTES: usize = 4 << 20;

/// Maximum single JSON line accepted on the helper wire channel (64 MiB, issue #1855).
const MAX_IPC_LINE_BYTES: usize = 64 << 20;

fn read_bounded_line(
    input: &mut impl BufRead,
    max_bytes: usize,
) -> io::Result<Option<Result<String, String>>> {
    let mut bytes = Vec::new();
    let read = input
        .take((max_bytes as u64) + 1)
        .read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Ok(None);
    }
    if bytes.len() > max_bytes {
        return Ok(Some(Err(format!(
            "channel message exceeded {} MiB limit",
            max_bytes >> 20
        ))));
    }
    match String::from_utf8(bytes) {
        Ok(line) => Ok(Some(Ok(line))),
        Err(_) => Ok(Some(Err("channel message was not valid UTF-8".into()))),
    }
}

/// Read the start message, run the script, answer with `finished` or
/// `failed`. Returns the start message's limits so the caller can arm the
/// allocator before anything is allocated for the script; `Ok(None)` when the
/// input ended before a start message.
pub fn read_start(input: &mut impl BufRead) -> io::Result<Option<Result<Start, String>>> {
    let line = match read_bounded_line(input, MAX_IPC_LINE_BYTES)? {
        None => return Ok(None),
        Some(Err(message)) => return Ok(Some(Err(message))),
        Some(Ok(line)) => line,
    };
    Ok(Some(match protocol::decode::<ToHelper>(&line) {
        Ok(ToHelper::Start {
            protocol,
            script,
            functions,
            limits,
        }) if protocol == PROTOCOL_VERSION => Ok(Start {
            script,
            functions,
            limits,
        }),
        Ok(ToHelper::Start { protocol, .. }) => Err(format!(
            "protocol version {protocol} is not supported; this helper speaks version {PROTOCOL_VERSION}"
        )),
        Ok(_) => Err("the first message was not start".into()),
        Err(error) => Err(error),
    }))
}

pub struct Start {
    pub script: String,
    pub functions: Vec<String>,
    pub limits: Limits,
}

/// The whole helper conversation after `main` has armed its allocator.
#[cfg_attr(not(test), allow(dead_code))]
pub fn serve(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let start = match read_start(&mut input)? {
        None => return Ok(()),
        Some(Ok(start)) => start,
        Some(Err(message)) => {
            return send(
                &mut output,
                &FromHelper::Failed {
                    kind: FailureKind::Protocol,
                    message,
                    output: String::new(),
                },
            )
        }
    };
    let end = run(start, &mut input, &mut output)?;
    send(&mut output, &end)
}

fn send(output: &mut impl Write, message: &FromHelper) -> io::Result<()> {
    output.write_all(protocol::encode(message).as_bytes())?;
    output.flush()
}

/// Run one script; every `call` goes out on `output` and its answer is read
/// from `input`. Returns the final `finished` or `failed` message.
pub fn run(
    start: Start,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> io::Result<FromHelper> {
    let mut printed = String::new();
    let failed = |kind, message: String, printed: &mut String| FromHelper::Failed {
        kind,
        message,
        output: std::mem::take(printed),
    };
    let cpu_budget = Duration::from_secs(start.limits.cpu_seconds);
    let mut cumulative_cpu = Duration::ZERO;
    let limits = ResourceLimits {
        max_memory: Some(start.limits.memory_bytes as usize),
        max_feed_duration: Some(cpu_budget),
        max_recursion_depth: start.limits.recursion_depth as usize,
        // DD-203 / REQ-PAP-352: calls are not counted.
        max_suspensions: usize::MAX,
        ..ResourceLimits::default()
    };
    let runner = match MontyRun::new(
        start.script,
        "script.py",
        start.functions.clone(),
        CompileOptions::default(),
    ) {
        Ok(runner) => runner,
        Err(error) => return Ok(failed(kind_of(&error), error.to_string(), &mut printed)),
    };
    let inputs = start
        .functions
        .iter()
        .map(|name| MontyObject::function(name.clone(), None))
        .collect();
    let feed_started = Instant::now();
    let mut progress = runner.start(
        inputs,
        ResourceTracker::new(limits),
        PrintWriter::CollectString(&mut printed, Some(MAX_PRINTED_BYTES)),
    );
    cumulative_cpu = cumulative_cpu.saturating_add(feed_started.elapsed());
    let mut next_id: u64 = 1;
    loop {
        let step = match progress {
            Err(error) => return Ok(failed(kind_of(&error), error.to_string(), &mut printed)),
            Ok(step) => step,
        };
        if cumulative_cpu >= cpu_budget {
            return Ok(failed(
                FailureKind::Time,
                format!(
                    "TimeoutError: script exceeded {}s cumulative CPU budget",
                    start.limits.cpu_seconds
                ),
                &mut printed,
            ));
        }
        progress = match step {
            RunProgress::Complete(value) => {
                return Ok(FromHelper::Finished {
                    value: result_json(value.as_ref(), 0),
                    output: printed,
                })
            }
            RunProgress::FunctionCall(mut call) => {
                let name = call.function_name.clone();
                let answer = if !start.functions.contains(&name) {
                    // Only handed functions can be called; anything else is the
                    // script's own mistake.
                    ExtFunctionResult::Error(MontyException::new(
                        ExcType::NameError,
                        Some(format!("name '{name}' is not defined")),
                    ))
                } else if call.args.arg(0).is_some() {
                    ExtFunctionResult::Error(MontyException::new(
                        ExcType::TypeError,
                        Some(format!(
                            "{name}() takes keyword arguments only, for example {name}(query=...)"
                        )),
                    ))
                } else {
                    match arguments_json(&name, &call.args) {
                        Err(error) => ExtFunctionResult::Error(error),
                        Ok(arguments) => {
                            let id = next_id;
                            next_id += 1;
                            send(
                                output,
                                &FromHelper::Call {
                                    id,
                                    function: name.clone(),
                                    arguments,
                                },
                            )?;
                            match read_answer(input, id)? {
                                Ok(Ok(value)) => {
                                    ExtFunctionResult::Return(MontyObject::string(value))
                                }
                                Ok(Err(message)) => ExtFunctionResult::Error(MontyException::new(
                                    ExcType::RuntimeError,
                                    Some(format!("{name}: {message}")),
                                )),
                                Err(message) => {
                                    return Ok(failed(FailureKind::Protocol, message, &mut printed))
                                }
                            }
                        }
                    }
                };
                let remaining = cpu_budget.saturating_sub(cumulative_cpu);
                if remaining.is_zero() {
                    return Ok(failed(
                        FailureKind::Time,
                        format!(
                            "TimeoutError: script exceeded {}s cumulative CPU budget",
                            start.limits.cpu_seconds
                        ),
                        &mut printed,
                    ));
                }
                call.tracker_mut().set_max_feed_duration(remaining);
                let feed_started = Instant::now();
                let next = call.resume(
                    answer,
                    PrintWriter::CollectString(&mut printed, Some(MAX_PRINTED_BYTES)),
                );
                cumulative_cpu = cumulative_cpu.saturating_add(feed_started.elapsed());
                next
            }
            RunProgress::OsCall(call) => {
                // No files, environment, processes or unknown modules: the
                // same answer a sandbox with nothing mounted gives.
                let answer = call.function_call.no_handler_result();
                let feed_started = Instant::now();
                let next = call.resume(
                    answer,
                    PrintWriter::CollectString(&mut printed, Some(MAX_PRINTED_BYTES)),
                );
                cumulative_cpu = cumulative_cpu.saturating_add(feed_started.elapsed());
                next
            }
            RunProgress::NameLookup(lookup) => {
                let feed_started = Instant::now();
                let next = lookup.resume(
                    NameLookupResult::Undefined,
                    PrintWriter::CollectString(&mut printed, Some(MAX_PRINTED_BYTES)),
                );
                cumulative_cpu = cumulative_cpu.saturating_add(feed_started.elapsed());
                next
            }
            RunProgress::ResolveFutures(_) => {
                return Ok(failed(
                    FailureKind::Protocol,
                    "the script waited for a future Papyrus never creates".into(),
                    &mut printed,
                ))
            }
        };
    }
}

/// The answer to call `id`: `Ok(Ok(text))`, `Ok(Err(tool error))`, or
/// `Err(protocol failure)`.
fn read_answer(
    input: &mut impl BufRead,
    id: u64,
) -> io::Result<Result<Result<String, String>, String>> {
    let line = match read_bounded_line(input, MAX_IPC_LINE_BYTES)? {
        None => return Ok(Err("the server closed the channel before answering".into())),
        Some(Err(message)) => return Ok(Err(message)),
        Some(Ok(line)) => line,
    };
    Ok(match protocol::decode::<ToHelper>(&line) {
        Ok(ToHelper::Result {
            id: answered,
            value,
        }) if answered == id => Ok(Ok(value)),
        Ok(ToHelper::Error {
            id: answered,
            message,
        }) if answered == id => Ok(Err(message)),
        Ok(ToHelper::Result { id: answered, .. }) | Ok(ToHelper::Error { id: answered, .. }) => {
            Err(format!(
                "the server answered call {answered} while call {id} was open"
            ))
        }
        Ok(ToHelper::Start { .. }) => Err("a second start message arrived".into()),
        Err(error) => Err(error),
    })
}

fn kind_of(error: &MontyException) -> FailureKind {
    match error.exc_type() {
        ExcType::SyntaxError => FailureKind::Syntax,
        ExcType::MemoryError => FailureKind::Memory,
        ExcType::TimeoutError => FailureKind::Time,
        ExcType::RecursionError => FailureKind::Recursion,
        _ => FailureKind::Exception,
    }
}

fn arguments_json(
    function: &str,
    args: &monty_types::CallArgs,
) -> Result<Map<String, Value>, MontyException> {
    let mut object = Map::new();
    for (key, value) in args.kwargs() {
        let Some(key) = key.as_str() else {
            return Err(MontyException::new(
                ExcType::TypeError,
                Some(format!("{function}() keywords must be strings")),
            ));
        };
        let converted = argument_json(value, 0).ok_or_else(|| {
            MontyException::new(
                ExcType::TypeError,
                Some(format!(
                    "{function}() argument '{key}' must be None, a bool, number, string, list, tuple or dict with string keys, not {}",
                    value.type_name()
                )),
            )
        })?;
        object.insert(key.to_string(), converted);
    }
    Ok(object)
}

/// A value that has a JSON form; `None` when it has none.
fn argument_json(value: ObjectRef<'_>, depth: usize) -> Option<Value> {
    if depth > VALUE_DEPTH {
        return None;
    }
    match value.type_name() {
        "NoneType" => Some(Value::Null),
        "bool" => value.as_bool().map(Value::Bool),
        "int" => value.as_int().map(Value::from),
        "float" => value
            .as_float()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
        "str" => value.as_str().map(|text| Value::String(text.to_string())),
        "list" | "tuple" => value
            .items()?
            .into_iter()
            .map(|item| argument_json(item, depth + 1))
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
        "dict" => value
            .pairs()?
            .into_iter()
            .map(|(key, item)| Some((key.as_str()?.to_string(), argument_json(item, depth + 1)?)))
            .collect::<Option<Map<_, _>>>()
            .map(Value::Object),
        _ => None,
    }
}

/// The script's result: its JSON form where it has one, else its `repr`.
fn result_json(value: ObjectRef<'_>, depth: usize) -> Value {
    if depth <= VALUE_DEPTH {
        match value.type_name() {
            "list" | "tuple" => {
                if let Some(items) = value.items() {
                    return Value::Array(
                        items
                            .into_iter()
                            .map(|item| result_json(item, depth + 1))
                            .collect(),
                    );
                }
            }
            "dict" => {
                if let Some(pairs) = value.pairs() {
                    if pairs.iter().all(|(key, _)| key.as_str().is_some()) {
                        return Value::Object(
                            pairs
                                .into_iter()
                                .map(|(key, item)| {
                                    (
                                        key.as_str().unwrap_or_default().to_string(),
                                        result_json(item, depth + 1),
                                    )
                                })
                                .collect(),
                        );
                    }
                }
            }
            _ => {
                if let Some(converted) = argument_json(value, depth) {
                    return converted;
                }
            }
        }
    }
    Value::String(repr_text(value))
}

/// A value's `repr`. A value the interpreter could not hand over as data
/// arrives as a `repr` node already; its text is unwrapped from `Repr('…')`.
fn repr_text(value: ObjectRef<'_>) -> String {
    let repr = value.py_repr();
    if value.type_name() == "repr" {
        if let Some(text) = repr
            .strip_prefix("Repr(")
            .and_then(|rest| rest.strip_suffix(')'))
            .and_then(python_string_literal)
        {
            return text;
        }
    }
    repr
}

/// The text of a Python string literal as `repr` writes one.
fn python_string_literal(literal: &str) -> Option<String> {
    let quote = literal.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let inner = literal.strip_prefix(quote)?.strip_suffix(quote)?;
    let mut text = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        let escaped = chars.next()?;
        let mut hex = |digits: usize| -> Option<char> {
            let code: String = (0..digits).map(|_| chars.next()).collect::<Option<_>>()?;
            char::from_u32(u32::from_str_radix(&code, 16).ok()?)
        };
        text.push(match escaped {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'x' => hex(2)?,
            'u' => hex(4)?,
            'U' => hex(8)?,
            other => other,
        });
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    fn limits() -> Limits {
        Limits {
            memory_bytes: 256 << 20,
            cpu_seconds: 300,
            recursion_depth: 1000,
        }
    }

    /// Run `script` against a scripted server that answers the calls in
    /// order; returns the helper's messages.
    fn converse(
        script: &str,
        functions: &[&str],
        answers: &[ToHelper],
        limits: Limits,
    ) -> Vec<FromHelper> {
        let mut input = protocol::encode(&ToHelper::Start {
            protocol: PROTOCOL_VERSION,
            script: script.into(),
            functions: functions.iter().map(|name| name.to_string()).collect(),
            limits,
        });
        for answer in answers {
            input.push_str(&protocol::encode(answer));
        }
        let mut output = Vec::new();
        serve(Cursor::new(input.into_bytes()), &mut output).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| protocol::decode::<FromHelper>(line).unwrap())
            .collect()
    }

    fn finished(messages: &[FromHelper]) -> (Value, String) {
        match messages.last().unwrap() {
            FromHelper::Finished { value, output } => (value.clone(), output.clone()),
            other => panic!("not finished: {other:?}"),
        }
    }

    fn failure(messages: &[FromHelper]) -> (FailureKind, String, String) {
        match messages.last().unwrap() {
            FromHelper::Failed {
                kind,
                message,
                output,
            } => (*kind, message.clone(), output.clone()),
            other => panic!("not failed: {other:?}"),
        }
    }

    #[test]
    fn ut_pap_1100_engine_suspends_and_resumes() {
        // CONFORMANCE: REQ-PAP-430 / UT-PAP-1100
        // COUNTEREXAMPLE: positional arguments sent as a list, a tool error that
        // ends the script instead of raising RuntimeError where it can be
        // caught, or None returned instead of the last expression.
        let script = r#"
first = find_in_document(query="invoice", limit=2)
assert isinstance(first, str)
try:
    find_in_document(query="missing")
    caught = None
except RuntimeError as error:
    caught = str(error)
print("lines:", len(first.splitlines()))
{"first": first, "caught": caught, "pair": (1, 2.5, None, True)}
"#;
        let messages = converse(
            script,
            &["find_in_document"],
            &[
                ToHelper::Result {
                    id: 1,
                    value: "2 elements match\np1 <p> invoice".into(),
                },
                ToHelper::Error {
                    id: 2,
                    message: "query must not be empty".into(),
                },
            ],
            limits(),
        );
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert_eq!(
            messages[0],
            FromHelper::Call {
                id: 1,
                function: "find_in_document".into(),
                arguments: json!({"query": "invoice", "limit": 2})
                    .as_object()
                    .unwrap()
                    .clone(),
            }
        );
        assert_eq!(
            messages[1],
            FromHelper::Call {
                id: 2,
                function: "find_in_document".into(),
                arguments: json!({"query": "missing"}).as_object().unwrap().clone(),
            }
        );
        let (value, output) = finished(&messages);
        assert_eq!(
            value,
            json!({
                "first": "2 elements match\np1 <p> invoice",
                "caught": "find_in_document: query must not be empty",
                "pair": [1, 2.5, null, true],
            })
        );
        assert_eq!(output, "lines: 2\n");

        // Positional arguments never cross the channel.
        let messages = converse(
            "try:\n    find_in_document('x')\nexcept TypeError as e:\n    r = str(e)\nr",
            &["find_in_document"],
            &[],
            limits(),
        );
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(
            finished(&messages).0,
            json!("find_in_document() takes keyword arguments only, for example find_in_document(query=...)")
        );

        // An argument without a JSON form raises TypeError in the script.
        let messages = converse(
            "try:\n    find_in_document(query={1, 2})\nexcept TypeError as e:\n    r = str(e)\nr",
            &["find_in_document"],
            &[],
            limits(),
        );
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            finished(&messages)
                .0
                .as_str()
                .unwrap()
                .contains("argument 'query' must be"),
            "{messages:?}"
        );

        // A function not handed to the script does not exist in it.
        let messages = converse(
            "try:\n    insert_after(id='p1', html='<p>x</p>')\nexcept NameError as e:\n    r = 'NameError'\nr",
            &["find_in_document"],
            &[],
            limits(),
        );
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(finished(&messages).0, json!("NameError"));

        // A value without a JSON form comes back as its repr.
        let messages = converse("{1, 2} if False else range(3)", &[], &[], limits());
        assert_eq!(finished(&messages).0, json!("range(0, 3)"));
        let messages = converse("[{'a', }, b'it\\'s\\n']", &[], &[], limits());
        assert_eq!(finished(&messages).0, json!(["{'a'}", "b\"it's\\n\""]));
    }

    #[test]
    fn ut_pap_1101_engine_failure_kinds() {
        // CONFORMANCE: REQ-PAP-431 / UT-PAP-1101
        // COUNTEREXAMPLE: a script that reads a host file, a runaway loop that
        // never ends, or a failure that comes back without its kind and output.
        let (kind, message, _) = failure(&converse("def broken(:\n  pass", &[], &[], limits()));
        assert_eq!(kind, FailureKind::Syntax, "{message}");

        let (kind, message, output) = failure(&converse(
            "print('before')\nraise ValueError('bad total')",
            &[],
            &[],
            limits(),
        ));
        assert_eq!(kind, FailureKind::Exception);
        assert!(
            message.contains("ValueError") && message.contains("bad total"),
            "{message}"
        );
        assert!(message.contains("line 2"), "{message}");
        assert_eq!(output, "before\n");

        let (kind, message, _) = failure(&converse(
            "def f(n):\n    return f(n + 1)\nf(0)",
            &[],
            &[],
            limits(),
        ));
        assert_eq!(kind, FailureKind::Recursion, "{message}");

        let (kind, message, _) = failure(&converse(
            "while True:\n    pass",
            &[],
            &[],
            Limits {
                cpu_seconds: 1,
                ..limits()
            },
        ));
        assert_eq!(kind, FailureKind::Time, "{message}");

        for script in [
            "open('/etc/hosts').read()",
            "import os\nos.listdir('/')",
            "import numpy",
            "import subprocess",
        ] {
            let messages = converse(script, &[], &[], limits());
            assert_eq!(messages.len(), 1, "{script}: {messages:?}");
            let (kind, message, _) = failure(&messages);
            assert_eq!(kind, FailureKind::Exception, "{script}: {message}");
        }

        // The protocol is checked at both ends.
        let mut output = Vec::new();
        serve(
            Cursor::new(
                "{\"type\":\"start\",\"protocol\":2,\"script\":\"1\",\"functions\":[],\"limits\":{\"memory_bytes\":1,\"cpu_seconds\":1,\"recursion_depth\":10}}\n",
            ),
            &mut output,
        )
        .unwrap();
        let reply: FromHelper = protocol::decode(std::str::from_utf8(&output).unwrap()).unwrap();
        assert!(
            matches!(
                reply,
                FromHelper::Failed {
                    kind: FailureKind::Protocol,
                    ..
                }
            ),
            "{reply:?}"
        );

        let messages = converse(
            "get_outline()",
            &["get_outline"],
            &[ToHelper::Result {
                id: 9,
                value: "x".into(),
            }],
            limits(),
        );
        let (kind, message, _) = failure(&messages);
        assert_eq!(kind, FailureKind::Protocol);
        assert!(message.contains("call 9 while call 1"), "{message}");

        // What the model reads for each kind.
        for (kind, phrase) in [
            (
                FailureKind::Syntax,
                "error: the script is not Python that Papyrus can run",
            ),
            (
                FailureKind::Exception,
                "error: the script raised an exception",
            ),
            (
                FailureKind::Memory,
                "error: the script ran out of memory (256 MiB)",
            ),
            (
                FailureKind::Time,
                "error: the script computed for longer than 300 seconds",
            ),
            (
                FailureKind::Recursion,
                "error: the script recursed too deeply",
            ),
            (
                FailureKind::Protocol,
                "error: the script helper stopped unexpectedly",
            ),
        ] {
            let text = crate::script_tool::ScriptOutcome::Failed {
                kind,
                message: "the message".into(),
                output: "printed\n".into(),
            }
            .tool_text();
            assert_eq!(
                text,
                format!("{phrase}\nthe message\nPrinted before the failure:\nprinted\n")
            );
        }
        assert_eq!(
            crate::script_tool::ScriptOutcome::Failed {
                kind: FailureKind::Exception,
                message: "m".into(),
                output: String::new(),
            }
            .tool_text(),
            "error: the script raised an exception\nm"
        );
    }

    #[test]
    fn ut_pap_1101_cumulative_cpu_and_print_bounds() {
        // CONFORMANCE: REQ-PAP-430 / UT-PAP-1101
        // COUNTEREXAMPLE: a script resets its CPU budget on every host call suspension and runs past cpu_seconds, or unbounded print() accumulates unlimited heap output.
        let mut answers = Vec::new();
        for id in 1..=20 {
            answers.push(ToHelper::Result {
                id,
                value: "ok".into(),
            });
        }
        // Each slice spins ~120ms (< 1s max_feed_duration), then calls get_outline() to suspend; across 20 slices (~2.4s) it must trip cpu_seconds: 1!
        let script = [
            "for _ in range(20):",
            "    x = 0",
            "    for i in range(600000):",
            "        x += i",
            "    get_outline()",
            "x",
        ]
        .join("\n");
        let messages = converse(
            &script,
            &["get_outline"],
            &answers,
            Limits {
                cpu_seconds: 1,
                ..limits()
            },
        );
        let (kind, message, _) = failure(&messages);
        assert_eq!(
            kind,
            FailureKind::Time,
            "cumulative CPU across suspensions must enforce cpu_seconds: {message}"
        );

        let printed_msgs = converse("print('p' * (6 * 1024 * 1024))\n42", &[], &[], limits());
        let (kind, _, out) = failure(&printed_msgs);
        assert_eq!(
            kind,
            FailureKind::Memory,
            "exceeding MAX_PRINTED_BYTES must fail with Memory"
        );
        assert!(
            out.len() <= MAX_PRINTED_BYTES,
            "captured print output must be bounded to 4 MiB, got {}",
            out.len()
        );
    }

    #[test]
    fn ut_pap_1101_set_max_feed_duration_decrements_across_resumes() {
        // CONFORMANCE: REQ-PAP-431 / UT-PAP-1101
        // COUNTEREXAMPLE: FunctionCall::resume keeps the initial 1s max_feed_duration
        // instead of decrementing it to the remaining CPU budget, allowing a final
        // infinite loop slice to run a full extra cpu_seconds before timing out.
        use std::io::{self, BufReader, Read, Write};
        use std::sync::{mpsc, Arc, Mutex};

        #[derive(Default)]
        struct Shared {
            spin_started: Option<Instant>,
            compute_elapsed: Duration,
            last_resume: Option<Instant>,
        }

        struct ScriptWriter {
            shared: Arc<Mutex<Shared>>,
            pending_out: Vec<u8>,
            tx: mpsc::Sender<Vec<u8>>,
            next_id: u64,
        }

        impl Write for ScriptWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.pending_out.extend_from_slice(buf);
                while let Some(pos) = self.pending_out.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = self.pending_out.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    if let Ok(FromHelper::Call { id, .. }) = protocol::decode::<FromHelper>(&line) {
                        assert_eq!(id, self.next_id);
                        self.next_id += 1;
                        let mut guard = self.shared.lock().unwrap();
                        if let Some(resumed) = guard.last_resume.take() {
                            guard.compute_elapsed =
                                guard.compute_elapsed.saturating_add(resumed.elapsed());
                        }
                        let answer = if guard.compute_elapsed >= Duration::from_millis(550) {
                            guard.spin_started = Some(Instant::now());
                            "spin".to_string()
                        } else {
                            guard.last_resume = Some(Instant::now());
                            "again".to_string()
                        };
                        let encoded = protocol::encode(&ToHelper::Result { id, value: answer });
                        self.tx.send(encoded.into_bytes()).unwrap();
                    }
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        struct RxReader {
            rx: mpsc::Receiver<Vec<u8>>,
            buf: Vec<u8>,
            pos: usize,
        }

        impl Read for RxReader {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                while self.pos >= self.buf.len() {
                    match self.rx.recv() {
                        Ok(chunk) => {
                            self.buf = chunk;
                            self.pos = 0;
                        }
                        Err(_) => return Ok(0),
                    }
                }
                let n = (self.buf.len() - self.pos).min(out.len());
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        let script = [
            "while True:",
            "    x = 0",
            "    for i in range(250000):",
            "        x += i",
            "    if get_outline() == 'spin':",
            "        while True:",
            "            pass",
        ]
        .join("\n");
        let shared = Arc::new(Mutex::new(Shared {
            last_resume: Some(Instant::now()),
            ..Default::default()
        }));
        let (tx, rx) = mpsc::channel();
        let mut reader = BufReader::new(RxReader {
            rx,
            buf: Vec::new(),
            pos: 0,
        });
        let mut writer = ScriptWriter {
            shared: shared.clone(),
            pending_out: Vec::new(),
            tx,
            next_id: 1,
        };
        let outcome = run(
            Start {
                script,
                functions: vec!["get_outline".into()],
                limits: Limits {
                    cpu_seconds: 1,
                    ..limits()
                },
            },
            &mut reader,
            &mut writer,
        )
        .unwrap();
        let spin_duration = shared
            .lock()
            .unwrap()
            .spin_started
            .expect("must have entered final spin slice")
            .elapsed();
        match outcome {
            FromHelper::Failed { kind, .. } => assert_eq!(kind, FailureKind::Time),
            other => panic!("expected Timeout failure, got {other:?}"),
        }
        assert!(
            spin_duration < Duration::from_millis(650),
            "post-resume infinite loop must abort within remaining ~450ms budget, took {spin_duration:?}"
        );
    }
}
