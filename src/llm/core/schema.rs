//! Provider-independent validation of model tool arguments against the local
//! tool contract. Provider adapters may project schemas for wire compatibility,
//! but they neither own nor weaken this authorization boundary.

use serde_json::Value;

use super::ToolSpec;

/// Validate one closed provider argument object against the untouched local
/// tool contract before any authoring dispatcher can observe it.
pub(crate) fn validate_tool_arguments(spec: &ToolSpec, arguments: &Value) -> Result<(), String> {
    validate_schema_value(&spec.parameters, arguments, "$input")
}

fn value_has_type(value: &Value, kind: &str) -> bool {
    match kind {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "string" => value.is_string(),
        _ => false,
    }
}

fn validate_schema_value(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let object = schema
        .as_object()
        .ok_or_else(|| format!("{path}: schema is not an object"))?;
    if let Some(expected) = object.get("type") {
        let valid = match expected {
            Value::String(kind) => value_has_type(value, kind),
            Value::Array(kinds) => kinds
                .iter()
                .filter_map(Value::as_str)
                .any(|kind| value_has_type(value, kind)),
            _ => false,
        };
        if !valid {
            return Err(format!("{path}: value has the wrong type"));
        }
    }
    if let Some(constant) = object.get("const") {
        if value != constant {
            return Err(format!("{path}: value does not match const"));
        }
    }
    if let Some(choices) = object.get("enum").and_then(Value::as_array) {
        if !choices.contains(value) {
            return Err(format!("{path}: value is not in enum"));
        }
    }
    if let Some(choices) = object.get("anyOf").and_then(Value::as_array) {
        if !choices
            .iter()
            .any(|choice| validate_schema_value(choice, value, path).is_ok())
        {
            return Err(format!("{path}: value matches no anyOf branch"));
        }
    }
    if let Some(choices) = object.get("oneOf").and_then(Value::as_array) {
        if choices
            .iter()
            .filter(|choice| validate_schema_value(choice, value, path).is_ok())
            .count()
            != 1
        {
            return Err(format!(
                "{path}: value does not match exactly one oneOf branch"
            ));
        }
    }
    if let Some(map) = value.as_object() {
        let properties = object
            .get("properties")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(required) = object.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(name) {
                    return Err(format!("{path}: missing required property '{name}'"));
                }
            }
        }
        for (name, child) in map {
            if let Some(child_schema) = properties.get(name) {
                validate_schema_value(child_schema, child, &format!("{path}.{name}"))?;
            } else if object.get("additionalProperties") == Some(&Value::Bool(false)) {
                return Err(format!("{path}: unexpected property '{name}'"));
            } else if let Some(additional) = object
                .get("additionalProperties")
                .filter(|additional| additional.is_object())
            {
                validate_schema_value(additional, child, &format!("{path}.{name}"))?;
            }
        }
        if let Some(minimum) = object.get("minProperties").and_then(Value::as_u64) {
            if map.len() < minimum as usize {
                return Err(format!("{path}: too few properties"));
            }
        }
        if let Some(maximum) = object.get("maxProperties").and_then(Value::as_u64) {
            if map.len() > maximum as usize {
                return Err(format!("{path}: too many properties"));
            }
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(schema) = object.get("items") {
            for (index, item) in items.iter().enumerate() {
                validate_schema_value(schema, item, &format!("{path}[{index}]"))?;
            }
        }
        if let Some(minimum) = object.get("minItems").and_then(Value::as_u64) {
            if items.len() < minimum as usize {
                return Err(format!("{path}: too few items"));
            }
        }
        if let Some(maximum) = object.get("maxItems").and_then(Value::as_u64) {
            if items.len() > maximum as usize {
                return Err(format!("{path}: too many items"));
            }
        }
        if object.get("uniqueItems") == Some(&Value::Bool(true)) {
            for (index, item) in items.iter().enumerate() {
                if items[..index].contains(item) {
                    return Err(format!("{path}: duplicate array item"));
                }
            }
        }
    }
    if let Some(text) = value.as_str() {
        let length = text.chars().count();
        if object
            .get("minLength")
            .and_then(Value::as_u64)
            .is_some_and(|minimum| length < minimum as usize)
        {
            return Err(format!("{path}: string is too short"));
        }
        if object
            .get("maxLength")
            .and_then(Value::as_u64)
            .is_some_and(|maximum| length > maximum as usize)
        {
            return Err(format!("{path}: string is too long"));
        }
        if let Some(pattern) = object.get("pattern").and_then(Value::as_str) {
            let regex = regex::Regex::new(pattern)
                .map_err(|error| format!("{path}: invalid schema pattern: {error}"))?;
            if !regex.is_match(text) {
                return Err(format!("{path}: string does not match pattern"));
            }
        }
    }
    if let Some(number) = value.as_f64() {
        if object
            .get("minimum")
            .and_then(Value::as_f64)
            .is_some_and(|minimum| number < minimum)
        {
            return Err(format!("{path}: number is below minimum"));
        }
        if object
            .get("maximum")
            .and_then(Value::as_f64)
            .is_some_and(|maximum| number > maximum)
        {
            return Err(format!("{path}: number is above maximum"));
        }
        if object
            .get("exclusiveMinimum")
            .and_then(Value::as_f64)
            .is_some_and(|minimum| number <= minimum)
        {
            return Err(format!("{path}: number is below exclusiveMinimum"));
        }
        if object
            .get("exclusiveMaximum")
            .and_then(Value::as_f64)
            .is_some_and(|maximum| number >= maximum)
        {
            return Err(format!("{path}: number is above exclusiveMaximum"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ut_pap_385_provider_independent_validation_owns_local_contract() {
        // CONFORMANCE: REQ-PAP-265 / UT-PAP-385
        // COUNTEREXAMPLE: provider-neutral validation accepts a missing
        // required property or rejects the complete locally valid object.
        let spec = ToolSpec {
            name: "local_contract".into(),
            description: String::new(),
            parameters: json!({
                "type": "object",
                "properties": {"required_value": {"type": "string"}},
                "required": ["required_value"],
                "additionalProperties": false
            }),
        };

        assert!(validate_tool_arguments(&spec, &json!({"required_value":"present"})).is_ok());
        assert_eq!(
            validate_tool_arguments(&spec, &json!({})).unwrap_err(),
            "$input: missing required property 'required_value'"
        );
    }
}
