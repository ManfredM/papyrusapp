//! Structured helper change records (DET-PAP-226).

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    FillEmpty,
    CorrectFact,
    Reword,
    Structure,
    Caption,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChangeEdit {
    Replace { html: String },
    InsertBefore { html: String },
    InsertAfter { html: String },
    AppendChild { html: String },
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ChangeRecord {
    pub target: String,
    pub edit: ChangeEdit,
    pub expected_generation: u64,
    pub intent: Intent,
    pub because: String,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeRecordError {
    MissingField(&'static str),
    EmptyBecause,
    UnknownIntent,
    UnknownEdit,
    HtmlRequired,
    InvalidTarget,
    InvalidDependsOn,
}

/// DET-PAP-226: convert wire JSON, asserting every field. A zero-value object
/// is refused rather than defaulted. Mode A jobs report; they do not parse
/// placeholder HTML targets.
pub fn parse_change_record(value: &Value) -> Result<ChangeRecord, ChangeRecordError> {
    parse_change_record_inner(value)
}

fn parse_change_record_inner(value: &Value) -> Result<ChangeRecord, ChangeRecordError> {
    let obj = value
        .as_object()
        .ok_or(ChangeRecordError::MissingField("record"))?;
    let target = obj
        .get("target")
        .and_then(Value::as_str)
        .ok_or(ChangeRecordError::MissingField("target"))?
        .trim()
        .to_string();
    let target = if target.is_empty() || crate::tools::valid_anchor(&target) {
        target
    } else {
        return Err(ChangeRecordError::InvalidTarget);
    };
    let expected_generation = obj
        .get("expected_generation")
        .and_then(Value::as_u64)
        .ok_or(ChangeRecordError::MissingField("expected_generation"))?;
    let intent = parse_intent(
        obj.get("intent")
            .and_then(Value::as_str)
            .ok_or(ChangeRecordError::MissingField("intent"))?,
    )?;
    let because = obj
        .get("because")
        .and_then(Value::as_str)
        .ok_or(ChangeRecordError::MissingField("because"))?
        .trim()
        .to_string();
    if because.is_empty() || because.chars().count() > 280 {
        return Err(ChangeRecordError::EmptyBecause);
    }
    let depends_on = match obj.get("depends_on") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                let a = item
                    .as_str()
                    .ok_or(ChangeRecordError::InvalidDependsOn)?
                    .to_string();
                if !crate::tools::valid_anchor(&a) {
                    return Err(ChangeRecordError::InvalidDependsOn);
                }
                out.push(a);
            }
            out
        }
        Some(_) => return Err(ChangeRecordError::InvalidDependsOn),
    };
    let edit = parse_edit(
        obj.get("edit")
            .ok_or(ChangeRecordError::MissingField("edit"))?,
    )?;
    Ok(ChangeRecord {
        target,
        edit,
        expected_generation,
        intent,
        because,
        depends_on,
    })
}

fn parse_intent(value: &str) -> Result<Intent, ChangeRecordError> {
    match value {
        "fill_empty" => Ok(Intent::FillEmpty),
        "correct_fact" => Ok(Intent::CorrectFact),
        "reword" => Ok(Intent::Reword),
        "structure" => Ok(Intent::Structure),
        "caption" => Ok(Intent::Caption),
        _ => Err(ChangeRecordError::UnknownIntent),
    }
}

fn parse_edit(value: &Value) -> Result<ChangeEdit, ChangeRecordError> {
    let obj = value.as_object().ok_or(ChangeRecordError::UnknownEdit)?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or(ChangeRecordError::UnknownEdit)?;
    let html = obj.get("html").and_then(Value::as_str);
    match op {
        "delete" => Ok(ChangeEdit::Delete),
        "replace" => Ok(ChangeEdit::Replace {
            html: required_html(html)?,
        }),
        "insert_before" => Ok(ChangeEdit::InsertBefore {
            html: required_html(html)?,
        }),
        "insert_after" => Ok(ChangeEdit::InsertAfter {
            html: required_html(html)?,
        }),
        "append_child" => Ok(ChangeEdit::AppendChild {
            html: required_html(html)?,
        }),
        _ => Err(ChangeRecordError::UnknownEdit),
    }
}

fn required_html(html: Option<&str>) -> Result<String, ChangeRecordError> {
    match html {
        Some(h) if !h.is_empty() => Ok(h.to_string()),
        _ => Err(ChangeRecordError::HtmlRequired),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TARGET: &str = "aaaaaaaaaaaaaaaa";
    const DEP: &str = "bbbbbbbbbbbbbbbb";

    fn full_record(op: &str, html: Option<&str>, intent: &str) -> serde_json::Value {
        let mut edit = json!({ "op": op });
        if let Some(html) = html {
            edit["html"] = json!(html);
        }
        json!({
            "target": TARGET,
            "edit": edit,
            "expected_generation": 7u64,
            "intent": intent,
            "because": "the caption named the wrong city",
            "depends_on": [DEP],
        })
    }

    #[test]
    fn ut_pap_329_change_record_preserves_every_field() {
        // CONFORMANCE: REQ-PAP-242 / UT-PAP-329
        // COUNTEREXAMPLE: because or depends_on is dropped, or a missing intent
        // becomes Reword.
        let replace = parse_change_record(&full_record("replace", Some("<p>Hi</p>"), "reword"))
            .expect("replace");
        assert_eq!(replace.target, TARGET, "field target");
        assert_eq!(replace.expected_generation, 7, "field expected_generation");
        assert_eq!(replace.intent, Intent::Reword, "field intent");
        assert_eq!(
            replace.because, "the caption named the wrong city",
            "field because"
        );
        assert_eq!(
            replace.depends_on,
            vec![DEP.to_string()],
            "field depends_on"
        );
        assert_eq!(
            replace.edit,
            ChangeEdit::Replace {
                html: "<p>Hi</p>".into()
            },
            "field edit.replace"
        );

        for (op, intent, expect) in [
            (
                "insert_before",
                "fill_empty",
                ChangeEdit::InsertBefore {
                    html: "<p>Hi</p>".into(),
                },
            ),
            (
                "insert_after",
                "correct_fact",
                ChangeEdit::InsertAfter {
                    html: "<p>Hi</p>".into(),
                },
            ),
            (
                "append_child",
                "structure",
                ChangeEdit::AppendChild {
                    html: "<p>Hi</p>".into(),
                },
            ),
            ("delete", "caption", ChangeEdit::Delete),
        ] {
            let html = if op == "delete" {
                None
            } else {
                Some("<p>Hi</p>")
            };
            let parsed = parse_change_record(&full_record(op, html, intent)).expect(op);
            assert_eq!(parsed.edit, expect, "field edit.{op}");
            match intent {
                "fill_empty" => assert_eq!(parsed.intent, Intent::FillEmpty),
                "correct_fact" => assert_eq!(parsed.intent, Intent::CorrectFact),
                "structure" => assert_eq!(parsed.intent, Intent::Structure),
                "caption" => assert_eq!(parsed.intent, Intent::Caption),
                _ => {}
            }
        }

        assert_eq!(
            parse_change_record(&json!({})).unwrap_err(),
            ChangeRecordError::MissingField("target")
        );
        let mut zero = full_record("replace", Some(""), "reword");
        zero["because"] = json!("");
        zero["expected_generation"] = json!(0);
        assert_eq!(
            parse_change_record(&zero).unwrap_err(),
            ChangeRecordError::EmptyBecause
        );
        let mut missing_intent = full_record("replace", Some("<p>Hi</p>"), "reword");
        missing_intent.as_object_mut().unwrap().remove("intent");
        assert_eq!(
            parse_change_record(&missing_intent).unwrap_err(),
            ChangeRecordError::MissingField("intent")
        );
        assert!(matches!(
            parse_change_record(&full_record("replace", Some("<p>Hi</p>"), "rewrite")),
            Err(ChangeRecordError::UnknownIntent)
        ));
        assert_eq!(
            parse_change_record(&full_record("replace", Some(""), "reword")).unwrap_err(),
            ChangeRecordError::HtmlRequired
        );
        let mut placeholder = full_record("replace", Some("<p>Hi</p>"), "reword");
        placeholder["target"] = json!("document");
        placeholder["depends_on"] = json!([]);
        assert_eq!(
            parse_change_record(&placeholder).unwrap_err(),
            ChangeRecordError::InvalidTarget
        );
        let mut null_depends = full_record("replace", Some("<p>Hi</p>"), "reword");
        null_depends["depends_on"] = serde_json::Value::Null;
        let parsed = parse_change_record(&null_depends).expect("null depends_on");
        assert!(
            parsed.depends_on.is_empty(),
            "null depends_on is an empty list, not InvalidDependsOn"
        );
    }
}

#[cfg(test)]
#[test]
fn ut_pap_334_proposed_records_preserve_every_wire_field_and_variant() {
    // CONFORMANCE: REQ-PAP-242 / UT-PAP-334
    // COUNTEREXAMPLE: joined proposals omit an edit, rewrite an intent, invent a zero-value field, or lose dependencies/reasons.
    use serde_json::json;
    for (op, edit) in [
        (
            "replace",
            ChangeEdit::Replace {
                html: "<p>sentinel</p>".into(),
            },
        ),
        (
            "insert_before",
            ChangeEdit::InsertBefore {
                html: "<p>sentinel</p>".into(),
            },
        ),
        (
            "insert_after",
            ChangeEdit::InsertAfter {
                html: "<p>sentinel</p>".into(),
            },
        ),
        (
            "append_child",
            ChangeEdit::AppendChild {
                html: "<p>sentinel</p>".into(),
            },
        ),
        ("delete", ChangeEdit::Delete),
    ] {
        for (intent_name, intent) in [
            ("fill_empty", Intent::FillEmpty),
            ("correct_fact", Intent::CorrectFact),
            ("reword", Intent::Reword),
            ("structure", Intent::Structure),
            ("caption", Intent::Caption),
        ] {
            for generation in [0, 42] {
                let deps = if generation == 0 {
                    vec![]
                } else {
                    vec!["bbbbbbbbbbbbbbbb".to_string()]
                };
                let record = ChangeRecord {
                    target: "aaaaaaaaaaaaaaaa".into(),
                    edit: edit.clone(),
                    expected_generation: generation,
                    intent: intent.clone(),
                    because: "Reason sentinel".into(),
                    depends_on: deps.clone(),
                };
                let wire = serde_json::to_value(&record).unwrap();
                let edit = if op == "delete" {
                    json!({"op":op})
                } else {
                    json!({"op":op,"html":"<p>sentinel</p>"})
                };
                assert_eq!(
                    wire,
                    json!({"target":"aaaaaaaaaaaaaaaa","edit":edit,"expected_generation":generation,"intent":intent_name,"because":"Reason sentinel","depends_on":deps})
                );
                assert_eq!(parse_change_record(&wire).unwrap(), record);
            }
        }
    }
}
