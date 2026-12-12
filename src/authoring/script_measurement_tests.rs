//! IT-PAP-377 (issues #1756, #199): how a script fares against a 40 MB CSV
//! through the real helper and the script bridge. Ignored in ordinary runs;
//! see the test plan entry for the command. Unix only (issue #1816): it reads
//! the helper's peak memory through `getrusage`.
#![cfg(unix)]

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::script_bridge::ScriptBridge;
use super::*;
use crate::script_tool::{self, ScriptHost, ScriptOutcome};

const ROWS: usize = 420_000;
const FILE: &str = "transactions.csv";
const CATEGORIES: [&str; 10] = [
    "groceries",
    "rent",
    "transport",
    "restaurants",
    "utilities",
    "insurance",
    "health",
    "travel",
    "salary",
    "refunds",
];
const MERCHANTS: [&str; 8] = [
    "Coop Bahnhof",
    "Migros Limmatplatz",
    "SBB Mobile",
    "Swisscom",
    "Helsana",
    "Hotel Bellevue",
    "Apotheke am Markt",
    "Landlord AG",
];
const WORDS: [&str; 12] = [
    "weekly", "shop", "monthly", "standing", "order", "card", "payment", "online", "refund",
    "travel", "booking", "invoice",
];

/// What the questions' answers must be, computed here.
#[derive(Default)]
struct Expected {
    rows: u64,
    total_cents: i64,
    count: Map<String, Value>,
    spend_cents: Map<String, Value>,
    largest_expense_cents: i64,
}

/// A deterministic bank export: no randomness between runs or machines.
fn generate_csv() -> (String, Expected) {
    let mut state: u64 = 0x1756_0199;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state >> 33
    };
    let mut csv = String::with_capacity(ROWS * 140);
    csv.push_str("date,category,merchant,amount,currency,reference,note\n");
    let mut expected = Expected::default();
    let mut counts = std::collections::BTreeMap::<&str, (i64, i64)>::new();
    for row in 0..ROWS {
        let category = CATEGORIES[(next() % CATEGORIES.len() as u64) as usize];
        let merchant = MERCHANTS[(next() % MERCHANTS.len() as u64) as usize];
        let magnitude = (next() % 250_000) as i64 + 1;
        let cents = if matches!(category, "salary" | "refunds") {
            magnitude * 4
        } else {
            -magnitude
        };
        let note: Vec<&str> = (0..(3 + next() % 6))
            .map(|_| WORDS[(next() % WORDS.len() as u64) as usize])
            .collect();
        let sign = if cents < 0 { "-" } else { "" };
        let _ = writeln!(
            csv,
            "2026-{:02}-{:02},{category},{merchant} {},{sign}{}.{:02},CHF,ref-{row:07},{}",
            1 + next() % 12,
            1 + next() % 28,
            1 + next() % 40,
            cents.abs() / 100,
            cents.abs() % 100,
            note.join(" ")
        );
        expected.rows += 1;
        expected.total_cents += cents;
        let entry = counts.entry(category).or_default();
        entry.0 += 1;
        entry.1 += cents;
        expected.largest_expense_cents = expected.largest_expense_cents.min(cents);
    }
    for (category, (count, spend)) in counts {
        expected.count.insert(category.into(), json!(count));
        expected.spend_cents.insert(category.into(), json!(spend));
    }
    (csv, expected)
}

/// Reads the whole file page by page: `file_read` by lines, continuing at
/// each answer's `next_start_line`, with `PAGE` run on each page's rows.
const PAGES: &str = r#"
import csv, json
start = 1
first = True
while True:
    page = json.loads(file_read(source_id="SOURCE", path="FILE", range_mode="lines", offset=start, count=100000))
    lines = page["content"].splitlines()
    if first:
        lines = lines[1:]
        first = False
PAGE
    if page["eof"]:
        break
    start = page["next_start_line"]
"#;

const ANSWER: &str = r#"
{"rows": rows, "total_cents": total, "count": count, "spend_cents": spend, "largest_expense_cents": largest}
"#;

/// Each page's rows folded into the running answer.
const FOLD_PAGE: &str = r#"    for row in csv.reader(lines):
        cents = int(row[3].replace(".", ""))
        rows += 1
        total += cents
        count[row[1]] = count.get(row[1], 0) + 1
        spend[row[1]] = spend.get(row[1], 0) + cents
        if cents < largest:
            largest = cents"#;

const SETUP: &str = "rows = 0\ntotal = 0\ncount = {}\nspend = {}\nlargest = 0\n";

/// Streaming by bytes: `file_read` by byte range, which seeks instead of
/// counting lines from the top, carrying the cut-off last row to the next
/// page.
fn byte_streaming_script(source: &str) -> String {
    format!(
        r#"{SETUP}import csv, json
offset = 0
carry = ""
first = True
while True:
    page = json.loads(file_read(source_id="{source}", path="{FILE}", range_mode="bytes", offset=offset, count=262144))
    lines = (carry + page["content"]).split("\n")
    carry = lines.pop()
    if first:
        lines = lines[1:]
        first = False
{FOLD_PAGE}
    if page["eof"]:
        break
    offset = page["next_byte_offset"]
{ANSWER}"#
    )
}

/// Streaming by lines: aggregate each page and keep nothing of it.
fn streaming_script(source: &str) -> String {
    let page = FOLD_PAGE;
    format!(
        "{SETUP}{}{ANSWER}",
        PAGES
            .replace("SOURCE", source)
            .replace("FILE", FILE)
            .replace("PAGE\n", &format!("{page}\n"))
    )
}

/// Collect first: every row as a dict in one list, then aggregate.
fn collecting_script(source: &str) -> String {
    let page = r#"    for row in csv.reader(lines):
        collected.append({"date": row[0], "category": row[1], "merchant": row[2], "amount": row[3], "currency": row[4], "reference": row[5], "note": row[6]})"#;
    let aggregate = r#"
rows = 0
total = 0
count = {}
spend = {}
largest = 0
for entry in collected:
    cents = int(entry["amount"].replace(".", ""))
    rows += 1
    total += cents
    count[entry["category"]] = count.get(entry["category"], 0) + 1
    spend[entry["category"]] = spend.get(entry["category"], 0) + cents
    if cents < largest:
        largest = cents
"#;
    format!(
        "collected = []\n{}{aggregate}{ANSWER}",
        PAGES
            .replace("SOURCE", source)
            .replace("FILE", FILE)
            .replace("PAGE\n", &format!("{page}\n"))
    )
}

/// The bridge with a stopwatch: how long Papyrus spends answering calls.
struct Timed<'a, 'b> {
    bridge: &'a mut ScriptBridge<'b>,
    answering: Duration,
    calls: u64,
    bytes: u64,
}

#[async_trait::async_trait]
impl ScriptHost for Timed<'_, '_> {
    async fn call(
        &mut self,
        function: &str,
        arguments: Map<String, Value>,
    ) -> Result<String, String> {
        let started = Instant::now();
        let answer = self.bridge.call(function, arguments).await;
        self.answering += started.elapsed();
        self.calls += 1;
        if let Ok(text) = &answer {
            self.bytes += text.len() as u64;
        }
        answer
    }
}

/// The largest resident set of any child this process has reaped, in bytes.
fn children_peak_rss() -> u64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a valid out-pointer for getrusage.
    if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) } != 0 {
        return 0;
    }
    let peak = usage.ru_maxrss as u64;
    if cfg!(target_os = "macos") {
        peak
    } else {
        peak * 1024
    }
}

struct Run {
    name: &'static str,
    outcome: ScriptOutcome,
    wall: Duration,
    answering: Duration,
    calls: u64,
    bytes: u64,
    peak_rss: u64,
}

impl Run {
    fn json(&self) -> Value {
        let (status, detail) = match &self.outcome {
            ScriptOutcome::Finished { .. } => ("finished", String::new()),
            failed => (
                "failed",
                failed
                    .tool_text()
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("error: ")
                    .to_string(),
            ),
        };
        json!({
            "script": self.name,
            "status": status,
            "failure": detail,
            "wall_ms": self.wall.as_millis() as u64,
            "answering_calls_ms": self.answering.as_millis() as u64,
            "interpreter_and_channel_ms": self.wall.saturating_sub(self.answering).as_millis() as u64,
            "calls": self.calls,
            "bytes_returned_by_calls": self.bytes,
            "result_bytes_to_model": self.outcome.tool_text().len(),
            "helper_peak_rss_bytes_so_far": self.peak_rss,
        })
    }
}

fn machine() -> String {
    let brand = std::process::Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown CPU".into());
    format!(
        "{brand}, {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

#[tokio::test]
#[ignore = "measurement: run explicitly, see IT-PAP-377"]
async fn it_pap_377_large_csv_measurement() {
    // CONFORMANCE: REQ-PAP-431 / IT-PAP-377
    // COUNTEREXAMPLE: a script over a 40 MB file gives a wrong answer, runs
    // into a limit while streaming, or a memory failure comes back as a
    // plausible but wrong result.
    let (helper, build) = match std::env::var_os("PAPYRUS_MEASURE_HELPER") {
        Some(path) => {
            std::env::set_var(script_tool::HELPER_ENV, &path);
            (std::path::PathBuf::from(path), "PAPYRUS_MEASURE_HELPER")
        }
        None => (script_tool::use_built_helper(), "test build"),
    };

    let root = tempfile::tempdir().unwrap();
    let document_id = "doc-large-csv";
    let document_dir = root.path().join(document_id);
    crate::library_fs::create_dir(&document_dir).unwrap();
    crate::library_fs::write(document_dir.join("meta.json"), "{}").unwrap();
    let folder = root.path().join("exports");
    crate::library_fs::create_dir(&folder).unwrap();
    let generated = Instant::now();
    let (csv, expected) = generate_csv();
    let file_bytes = csv.len() as u64;
    crate::library_fs::write(folder.join(FILE), csv).unwrap();
    let generated = generated.elapsed();
    let store = LocalSourceStore::new(root.path().to_path_buf());
    let source = store.add(document_id, &folder).unwrap().sources.remove(0);
    let limits = SearchLimits::shipped();
    let specs = tool_specs();
    let functions = script_tool::handed_functions(&specs);
    let plugins = PluginAuthoringSnapshot::empty();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let initial = tools::annotate("<p>Exports</p>");
    let expected_result = json!({
        "rows": expected.rows,
        "total_cents": expected.total_cents,
        "count": expected.count,
        "spend_cents": expected.spend_cents,
        "largest_expense_cents": expected.largest_expense_cents,
    });

    let mut runs = Vec::new();
    for (name, script) in [
        ("streaming by lines", streaming_script(&source.id)),
        ("streaming by bytes", byte_streaming_script(&source.id)),
        ("collect first", collecting_script(&source.id)),
    ] {
        let mut working = initial.clone();
        let mut bridge = ScriptBridge {
            specs: &specs,
            advertised: &specs,
            local: false,
            domain: None,
            working: &mut working,
            initial_body: &initial,
            strict: false,
            history: &[],
            components: &[],
            plugins: &plugins,
            events: &events,
            read_tools: true,
            privacy_shield_active: false,
            sources: Some((&store, document_id, &limits)),
            library: None,
            calls: 0,
            write_attempted: false,
            edits: 0,
            nested_log: Vec::new(),
            tool_observations: Vec::new(),
        };
        let mut timed = Timed {
            bridge: &mut bridge,
            answering: Duration::ZERO,
            calls: 0,
            bytes: 0,
        };
        let started = Instant::now();
        let outcome = script_tool::run(&helper, &script, &functions, &mut timed).await;
        let wall = started.elapsed();
        while received.try_recv().is_ok() {}
        runs.push(Run {
            name,
            wall,
            answering: timed.answering,
            calls: timed.calls,
            bytes: timed.bytes,
            peak_rss: children_peak_rss(),
            outcome,
        });
    }

    // The answers: streaming must be right; collect-first right or a visible
    // memory failure.
    let ScriptOutcome::Finished { value, .. } = &runs[0].outcome else {
        panic!("streaming failed: {}", runs[0].outcome.tool_text());
    };
    assert_eq!(value, &expected_result, "streaming answer");
    let ScriptOutcome::Finished { value, .. } = &runs[1].outcome else {
        panic!("byte streaming failed: {}", runs[1].outcome.tool_text());
    };
    assert_eq!(value, &expected_result, "byte streaming answer");
    match &runs[2].outcome {
        ScriptOutcome::Finished { value, .. } => {
            assert_eq!(value, &expected_result, "collect-first answer")
        }
        failed => assert!(
            failed
                .tool_text()
                .starts_with("error: the script ran out of memory (256 MiB)"),
            "{}",
            failed.tool_text()
        ),
    }

    let report = json!({
        "schema_version": 1,
        "issue": [1756, 199],
        "test": "IT-PAP-377",
        "machine": machine(),
        "server_build": if cfg!(debug_assertions) { "debug" } else { "release" },
        "helper": {"build": build, "monty": "1.7.0", "limits": {
            "memory_bytes": script_tool::LIMITS.memory_bytes,
            "interpreter_seconds": script_tool::LIMITS.cpu_seconds,
            "recursion_depth": script_tool::LIMITS.recursion_depth,
        }},
        "file": {"rows": ROWS, "bytes": file_bytes, "generated_ms": generated.as_millis() as u64},
        "runs": runs.iter().map(Run::json).collect::<Vec<_>>(),
        "without_a_script": {
            "model_rounds": runs[0].calls + 1,
            "bytes_through_model_context": runs[0].bytes,
            "approximate_tokens": runs[0].bytes / 4,
        },
    });

    let mut markdown = String::new();
    let _ = writeln!(markdown, "# Large CSV through `run_script` (IT-PAP-377)\n");
    let _ = writeln!(
        markdown,
        "- Machine: {}\n- Server side (bridge, file reads): {} build\n- Helper: Monty 1.7.0, {build}; limits {} memory, {} s interpreter time, recursion {}\n- File: {ROWS} rows, {} ({file_bytes} bytes), generated in {} ms\n",
        report["machine"].as_str().unwrap(),
        report["server_build"].as_str().unwrap(),
        mib(script_tool::LIMITS.memory_bytes),
        script_tool::LIMITS.cpu_seconds,
        script_tool::LIMITS.recursion_depth,
        mib(file_bytes),
        generated.as_millis()
    );
    let _ = writeln!(
        markdown,
        "| Script | Outcome | Wall | Answering calls | Interpreter and channel | Calls | Bytes read | Result to model | Helper peak RSS (so far) |\n|---|---|---:|---:|---:|---:|---:|---:|---:|"
    );
    for run in &runs {
        let row = run.json();
        let _ = writeln!(
            markdown,
            "| {} | {}{} | {} ms | {} ms | {} ms | {} | {} | {} bytes | {} |",
            run.name,
            row["status"].as_str().unwrap(),
            row["failure"]
                .as_str()
                .filter(|text| !text.is_empty())
                .map(|text| format!(" ({text})"))
                .unwrap_or_default(),
            row["wall_ms"],
            row["answering_calls_ms"],
            row["interpreter_and_channel_ms"],
            run.calls,
            mib(run.bytes),
            row["result_bytes_to_model"],
            mib(run.peak_rss)
        );
    }
    let _ = writeln!(
        markdown,
        "\nWithout a script the same questions take {} model rounds and pass about {} ({} tokens at four bytes a token) through the model's context; with a streaming script they take one round and {} bytes.",
        runs[0].calls + 1,
        mib(runs[0].bytes),
        runs[0].bytes / 4,
        runs[0].outcome.tool_text().len()
    );
    println!("{markdown}");
    if let Some(dir) = std::env::var_os("PAPYRUS_EVIDENCE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::write(
            dir.join("issue-1756-large-csv.json"),
            serde_json::to_string_pretty(&report).unwrap() + "\n",
        )
        .unwrap();
        std::fs::write(dir.join("issue-1756-large-csv.md"), markdown).unwrap();
    }
}
