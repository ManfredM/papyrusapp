//! Content-only wire schemas and projections (REQ-PAP-315 / DET-PAP-310).
use super::{content::ContentEdit, StyleWorkspaceError};
use crate::llm::ToolSpec;
use serde_json::{json, Map, Value};

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn array(items: Value) -> Value {
    json!({"type":"array","items":items})
}
fn string() -> Value {
    json!({"type":"string"})
}
fn operation(name: &str, mut properties: Value, required: &[&str]) -> Value {
    properties["op"] = json!({"type":"string","enum":[name]});
    let required: Vec<_> = std::iter::once("op")
        .chain(required.iter().copied())
        .collect();
    object(properties, &required)
}

pub(crate) fn edit_spec() -> ToolSpec {
    let strings = array(string());
    let patch = array(object(
        json!({"field":string(),"old":string(),"new":string()}),
        &["field", "old", "new"],
    ));
    let all = object(json!({"all":{"type":"boolean","enum":[true]}}), &["all"]);
    let target = json!({"anyOf":[all.clone(),object(json!({"styleIds":strings}), &["styleIds"])]});
    let slot = object(
        json!({"name":string(),"type":{"type":"string","enum":["text","number","boolean","list"]},
        "required":{"type":"boolean"},"minItems":{"type":["integer","null"],"minimum":0},"maxItems":{"type":["integer","null"],"minimum":0}}),
        &["name", "type", "required", "minItems", "maxItems"],
    );
    let component = object(
        json!({"html":string(),"css":string(),"javascript":string(),"interactive":{"type":"boolean"},
        "slots":array(slot),"variants":array(object(json!({"name":string(),"css":string()}), &["name","css"])),"dependencies":strings}),
        &[
            "html",
            "css",
            "javascript",
            "interactive",
            "slots",
            "variants",
            "dependencies",
        ],
    );
    let foundation = object(
        json!({"css":string(),"tokens":{"type":"array","items":{"type":"string"},"maxItems":0}}),
        &["css", "tokens"],
    );
    let content = json!({"anyOf":[
        object(json!({"kind":{"type":"string","enum":["foundation"]},"definition":foundation}), &["kind","definition"]),
        object(json!({"kind":{"type":"string","enum":["component","graphic"]},"definition":component}), &["kind","definition"])
    ]});
    let by_style = array(object(
        json!({"styleId":string(),"content":content}),
        &["styleId", "content"],
    ));
    let definitions = array(object(
        json!({"elementId":string(),"content":content}),
        &["elementId", "content"],
    ));
    let operations = json!({"anyOf":[
        operation("updateElement",json!({"elementId":string(),"target":target,"patch":patch}), &["elementId","target","patch"]),
        operation("updateElement",json!({"elementId":string(),"target":target,"patchesByStyle":array(object(json!({"styleId":string(),"patch":patch}), &["styleId","patch"]))}), &["elementId","target","patchesByStyle"]),
        operation("addElement",json!({"localKey":string(),"label":string(),"target":all,"definitionsByStyle":by_style}), &["localKey","label","target","definitionsByStyle"]),
        operation("removeElement",json!({"elementId":string(),"target":all}), &["elementId","target"]),
        operation("createStyle",json!({"label":string(),"description":{"type":["string","null"]},"localKey":{"type":["string","null"]},"copyFromStyleId":string()}), &["label","copyFromStyleId"]),
        operation("createStyle",json!({"label":string(),"description":{"type":["string","null"]},"localKey":{"type":["string","null"]},"definitions":definitions,"foundationOrder":strings}), &["label","definitions","foundationOrder"]),
        operation("updateMetadata",json!({"styleId":string(),"label":string(),"description":string()}), &["styleId","label","description"]),
        operation("updateExample",json!({"html":string()}), &["html"])
    ]});
    ToolSpec {
        name:"edit_content".into(),
        description:"Atomically edit complete workspace content at expectedRevision. Targets are explicit all:true or styleIds. Add/remove elements affect all styles and require complete definitions. Patches use exact inspected field/old/new; structured fields use compact JSON. Runtime-ID maps use entry arrays: patchesByStyle=[{styleId,patch}], definitionsByStyle=[{styleId,content}], definitions=[{elementId,content}]. Duplicate IDs refuse. Content supplies kind and every definition field. Create a style by copying a named source or supplying every logical definition plus foundationOrder. Returned createdIds are editable in the next call. Save/Discard and history are owner actions, not tool operations.".into(),
        parameters:object(json!({"expectedRevision":{"type":"integer","minimum":0},"operations":array(operations)}), &["expectedRevision","operations"]),
    }
}

/// Convert only the documented map-entry fields. Each entry is already checked
/// against the exact local schema; duplicate keys refuse instead of overwriting.
pub(crate) fn decode_edit(arguments: &Value) -> Result<ContentEdit, StyleWorkspaceError> {
    let invalid = |message: String| StyleWorkspaceError::InvalidInput(message);
    crate::llm::validate_tool_arguments(&edit_spec(), arguments).map_err(invalid)?;
    let mut input = arguments.clone();
    for operation in input["operations"]
        .as_array_mut()
        .expect("validated operations")
    {
        for (field, id_field, value_field) in [
            ("patchesByStyle", "styleId", "patch"),
            ("definitionsByStyle", "styleId", "content"),
            ("definitions", "elementId", "content"),
        ] {
            let Some(entries) = operation.get(field) else {
                continue;
            };
            let mut map = Map::new();
            for entry in entries.as_array().expect("validated map entries") {
                let id = entry[id_field].as_str().expect("validated map ID");
                if map.insert(id.into(), entry[value_field].clone()).is_some() {
                    return Err(invalid(format!("duplicate {id_field} in {field}")));
                }
            }
            operation[field] = Value::Object(map);
        }
    }
    serde_json::from_value(input).map_err(|e| invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_fields(actual: &Value, expected: &Value, path: &str) {
        match expected {
            Value::Object(fields) => {
                assert_eq!(
                    actual.as_object().unwrap().keys().collect::<Vec<_>>(),
                    fields.keys().collect::<Vec<_>>(),
                    "{path}: exact keys"
                );
                for (key, value) in fields {
                    assert_fields(&actual[key], value, &format!("{path}.{key}"));
                }
            }
            Value::Array(items) => {
                assert_eq!(
                    actual.as_array().unwrap().len(),
                    items.len(),
                    "{path}: length"
                );
                for (i, value) in items.iter().enumerate() {
                    assert_fields(&actual[i], value, &format!("{path}[{i}]"));
                }
            }
            _ => assert_eq!(actual, expected, "{path}: exact value"),
        }
    }

    #[test]
    fn ut_pap_575_operation_wire_preserves_all_branches_and_fields() {
        // CONFORMANCE: REQ-PAP-315 / UT-PAP-575
        // COUNTEREXAMPLE: provider projection omits an operation property,
        // duplicate IDs overwrite an earlier definition, or false/empty fields vanish.
        let patch = json!([{"field":"css","old":"red","new":"blue"}]);
        let foundation = json!({"kind":"foundation","definition":{"css":"/* Keep */ h1{color:red}","tokens":[]}});
        let mut cases = vec![
            (
                json!({"op":"updateElement","elementId":"new-id","target":{"all":true},"patch":patch}),
                json!({"op":"updateElement","elementId":"new-id","target":{"all":true},"patch":patch,"patchesByStyle":null}),
            ),
            (
                json!({"op":"updateElement","elementId":"new-id","target":{"styleIds":["new-style"]},"patchesByStyle":[{"styleId":"new-style","patch":patch}]}),
                json!({"op":"updateElement","elementId":"new-id","target":{"styleIds":["new-style"]},"patch":null,"patchesByStyle":{"new-style":patch}}),
            ),
            (
                json!({"op":"addElement","localKey":"new-key","label":"New element","target":{"all":true},"definitionsByStyle":[{"styleId":"new-style","content":foundation}]}),
                json!({"op":"addElement","localKey":"new-key","label":"New element","target":{"all":true},"definitionsByStyle":{"new-style":foundation}}),
            ),
            (
                json!({"op":"removeElement","elementId":"new-id","target":{"all":true}}),
                json!({"op":"removeElement","elementId":"new-id","target":{"all":true}}),
            ),
            (
                json!({"op":"createStyle","label":"Copied","description":"Copied description","localKey":"copy","copyFromStyleId":"new-style"}),
                json!({"op":"createStyle","label":"Copied","description":"Copied description","localKey":"copy","copyFromStyleId":"new-style","definitions":null,"foundationOrder":null}),
            ),
            (
                json!({"op":"createStyle","label":"Empty","definitions":[],"foundationOrder":[]}),
                json!({"op":"createStyle","label":"Empty","description":null,"localKey":null,"copyFromStyleId":null,"definitions":{},"foundationOrder":[]}),
            ),
            (
                json!({"op":"updateMetadata","styleId":"new-style","label":"Renamed","description":""}),
                json!({"op":"updateMetadata","styleId":"new-style","label":"Renamed","description":""}),
            ),
            (
                json!({"op":"updateExample","html":""}),
                json!({"op":"updateExample","html":""}),
            ),
        ];
        for kind in ["component", "graphic"] {
            for full in [true, false] {
                let content = json!({"kind":kind,"definition":{
                    "html":if full {"<aside data-a='9'>Exact</aside>"} else {""},"css":if full {"aside{color:#abc}"} else {""},
                    "javascript":if full {"window.authored=7;"} else {""},"interactive":full,
                    "slots":if full {json!([{"name":"items","type":"list","required":true,"minItems":1,"maxItems":8},{"name":"caption","type":"text","required":false,"minItems":null,"maxItems":null}])} else {json!([])},
                    "variants":if full {json!([{"name":"wide","css":"aside{width:91%}"}])} else {json!([])},
                    "dependencies":if full {json!(["foundation"])} else {json!([])}
                }});
                cases.push((json!({"op":"createStyle","label":"Fresh","definitions":[{"elementId":"new-element","content":content}],"foundationOrder":[]}),
                    json!({"op":"createStyle","label":"Fresh","description":null,"localKey":null,"copyFromStyleId":null,"definitions":{"new-element":content},"foundationOrder":[]})));
            }
        }
        for (operation, expected) in &cases {
            let input = json!({"expectedRevision":47,"operations":[operation]});
            let decoded = decode_edit(&input).unwrap();
            assert_eq!(decoded.expected_revision, 47);
            assert_eq!(decoded.operations.len(), 1);
            assert_fields(
                &serde_json::to_value(&decoded.operations[0]).unwrap(),
                expected,
                "operation",
            );
            let mut unknown = input.clone();
            unknown["operations"][0]["surprise"] = json!(true);
            assert!(
                decode_edit(&unknown).is_err(),
                "unknown field in {}",
                operation["op"]
            );
        }
        for field in ["patchesByStyle", "definitionsByStyle", "definitions"] {
            let mut duplicate = cases
                .iter()
                .find(|(value, _)| {
                    value
                        .get(field)
                        .is_some_and(|v| v.as_array().is_some_and(|v| !v.is_empty()))
                })
                .unwrap()
                .0
                .clone();
            let entries = duplicate[field].as_array_mut().unwrap();
            entries.push(entries[0].clone());
            assert!(
                decode_edit(&json!({"expectedRevision":47,"operations":[duplicate]}))
                    .unwrap_err()
                    .to_string()
                    .contains("duplicate")
            );
        }
        for bad in [
            json!({"op":"removeElement","elementId":"x","target":{"styleIds":["a"]}}),
            json!({"op":"updateElement","elementId":"x","target":{"all":false},"patch":patch}),
            json!({"op":"createStyle","label":"x","definitions":[],"foundationOrder":[],"copyFromStyleId":"a"}),
            json!({"op":"addElement","localKey":"x","label":"x","target":{"all":true},"definitionsByStyle":[{"styleId":"s","content":{"kind":"foundation","definition":{"css":""}}}]}),
            json!({"op":"updateExample","html":false}),
            json!({"op":"unknown"}),
        ] {
            assert!(decode_edit(&json!({"expectedRevision":47,"operations":[bad]})).is_err());
        }
        assert!(decode_edit(&Value::Null).is_err());
    }
}
