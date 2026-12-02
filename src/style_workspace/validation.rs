use super::{ItemContent, StyleSource, StyleWorkspaceError};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
fn invalid(s: &str) -> StyleWorkspaceError {
    StyleWorkspaceError::InvalidInput(s.into())
}
fn safe_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|c| c.is_ascii_lowercase())
        && bytes.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

fn validate_slots(slots: &[Value]) -> Result<(), StyleWorkspaceError> {
    let mut names = HashSet::new();
    for slot in slots {
        let fields = slot
            .as_object()
            .ok_or_else(|| invalid("slot must be an object"))?;
        if fields.len() != 5
            || !["name", "type", "required", "minItems", "maxItems"]
                .iter()
                .all(|key| fields.contains_key(*key))
        {
            return Err(invalid("invalid slot fields"));
        }
        let name = slot["name"]
            .as_str()
            .filter(|name| safe_name(name))
            .ok_or_else(|| invalid("invalid slot name"))?;
        if !names.insert(name) {
            return Err(invalid("duplicate slot name"));
        }
        if !slot["required"].is_boolean() {
            return Err(invalid("slot required must be boolean"));
        }
        let kind = slot["type"]
            .as_str()
            .ok_or_else(|| invalid("invalid slot type"))?;
        if !matches!(kind, "text" | "number" | "boolean" | "list") {
            return Err(invalid("invalid slot type"));
        }
        for key in ["minItems", "maxItems"] {
            if !slot[key].is_null() && (kind != "list" || slot[key].as_u64().is_none()) {
                return Err(invalid("invalid slot bounds"));
            }
        }
        if let (Some(min), Some(max)) = (slot["minItems"].as_u64(), slot["maxItems"].as_u64()) {
            if min > max {
                return Err(invalid("slot bounds are reversed"));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_source(source: &StyleSource) -> Result<(), StyleWorkspaceError> {
    source.css()?;
    source.components()?;
    let ids: HashSet<_> = source.items.iter().map(|i| i.id.as_str()).collect();
    if ids.len() != source.items.len() {
        return Err(invalid("duplicate item ID"));
    }
    let mut names = HashSet::new();
    let mut edges = BTreeMap::new();
    for item in &source.items {
        let definition = match &item.content {
            ItemContent::Foundation(_) => continue,
            ItemContent::Component(d) | ItemContent::Graphic(d) => d,
        };
        validate_slots(&definition.slots)?;
        let mut variants = HashSet::new();
        for variant in &definition.variants {
            if !safe_name(&variant.name) || !variants.insert(&variant.name) {
                return Err(invalid("invalid or duplicate variant name"));
            }
        }
        if !names.insert(&item.name) {
            return Err(StyleWorkspaceError::DependencyConflict(
                "component and graphic names must be unique".into(),
            ));
        }
        let mut dependencies = HashSet::new();
        for dependency in &definition.dependencies {
            if dependency == &item.id
                || !ids.contains(dependency.as_str())
                || !dependencies.insert(dependency.as_str())
            {
                return Err(StyleWorkspaceError::DependencyConflict(
                    "invalid item dependency".into(),
                ));
            }
        }
        edges.insert(item.id.as_str(), &definition.dependencies);
    }
    fn visit<'a>(
        id: &'a str,
        edges: &BTreeMap<&'a str, &'a Vec<String>>,
        visiting: &mut HashSet<&'a str>,
        done: &mut HashSet<&'a str>,
    ) -> bool {
        if done.contains(id) {
            return true;
        }
        if !visiting.insert(id) {
            return false;
        }
        if let Some(dependencies) = edges.get(id) {
            for dependency in *dependencies {
                if !visit(dependency, edges, visiting, done) {
                    return false;
                }
            }
        }
        visiting.remove(id);
        done.insert(id);
        true
    }
    let mut done = HashSet::new();
    for id in &ids {
        if !visit(id, &edges, &mut HashSet::new(), &mut done) {
            return Err(StyleWorkspaceError::DependencyConflict(
                "cyclic item dependency".into(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_html(html: &str) -> Result<(), StyleWorkspaceError> {
    if html.len() > 1024 * 1024 {
        return Err(StyleWorkspaceError::LimitExceeded);
    }
    use html5ever::tokenizer::{BufferQueue, Token, TokenSink, TokenSinkResult, Tokenizer};
    struct Check(std::cell::Cell<bool>);
    impl TokenSink for Check {
        type Handle = ();
        fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
            match token {
                Token::TagToken(tag) => {
                    if [
                        "script", "style", "link", "base", "meta", "object", "embed", "iframe",
                    ]
                    .contains(&tag.name.as_ref())
                    {
                        self.0.set(true);
                    }
                    for attr in tag.attrs {
                        let name: &str = &attr.name.local;
                        let value = attr
                            .value
                            .chars()
                            .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
                            .collect::<String>()
                            .to_ascii_lowercase();
                        if name.starts_with("on")
                            || name == "style"
                            || value.starts_with("javascript:")
                        {
                            self.0.set(true);
                        }
                    }
                }
                Token::ParseError(_) => self.0.set(true),
                _ => {}
            }
            TokenSinkResult::Continue
        }
    }
    let queue = BufferQueue::default();
    queue.push_back(html.into());
    let tokenizer = Tokenizer::new(Check(std::cell::Cell::new(false)), Default::default());
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    if tokenizer.sink.0.get() {
        Err(invalid("sample contains forbidden or invalid markup"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn ut_pap_585_canonical_validation_retains_dependency_and_slot_refusals() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: deleting legacy mutation code also deletes validation,
        // allowing duplicate IDs, cycles, ambiguous names or malformed authored slots.
        let item = |id: &str| json!({"id":id,"name":id,"description":"Authored description","revision":9,"kind":"component","definition":{"html":"<aside>Exact source</aside>","css":"aside{color:#123456}","javascript":"window.example=7;","interactive":true,"slots":[{"name":"items","type":"list","required":true,"minItems":1,"maxItems":3}],"variants":[{"name":"wide","css":"aside{width:90%}"}],"dependencies":[]}});
        let good = json!({"items":[item("alpha"),item("beta")],"foundationOrder":[]});
        let source: StyleSource = serde_json::from_value(good.clone()).unwrap();
        validate_source(&source).unwrap();
        assert_eq!(serde_json::to_value(&source).unwrap(), good);
        for branch in [
            "id",
            "name",
            "self",
            "unknown",
            "duplicate_dependency",
            "cycle",
            "variant",
            "duplicate_variant",
            "slot_fields",
            "slot_name",
            "duplicate_slot",
            "slot_required",
            "slot_type",
            "slot_bounds",
            "reversed_bounds",
        ] {
            let mut value = good.clone();
            let d = &mut value["items"][0]["definition"];
            match branch {
                "id" => value["items"][1]["id"] = json!("alpha"),
                "name" => value["items"][1]["name"] = json!("alpha"),
                "self" => d["dependencies"] = json!(["alpha"]),
                "unknown" => d["dependencies"] = json!(["missing"]),
                "duplicate_dependency" => d["dependencies"] = json!(["beta", "beta"]),
                "cycle" => {
                    d["dependencies"] = json!(["beta"]);
                    value["items"][1]["definition"]["dependencies"] = json!(["alpha"]);
                }
                "variant" => d["variants"][0]["name"] = json!("INVALID"),
                "duplicate_variant" => {
                    d["variants"] = json!([{"name":"wide","css":"a{}"},{"name":"wide","css":"b{}"}])
                }
                "slot_fields" => {
                    d["slots"][0].as_object_mut().unwrap().remove("required");
                }
                "slot_name" => d["slots"][0]["name"] = json!("Invalid"),
                "duplicate_slot" => {
                    let slot = d["slots"][0].clone();
                    d["slots"].as_array_mut().unwrap().push(slot);
                }
                "slot_required" => d["slots"][0]["required"] = json!("yes"),
                "slot_type" => d["slots"][0]["type"] = json!("unknown"),
                "slot_bounds" => d["slots"][0]["minItems"] = json!(-1),
                "reversed_bounds" => d["slots"][0]["minItems"] = json!(4),
                _ => unreachable!(),
            }
            let candidate: StyleSource = serde_json::from_value(value).unwrap();
            assert!(validate_source(&candidate).is_err(), "{branch}");
            assert_eq!(serde_json::to_value(&source).unwrap(), good);
        }
    }
    #[test]
    fn ut_pap_576_example_validation_has_no_style_override_channel() {
        // CONFORMANCE: REQ-PAP-316 / UT-PAP-576
        // COUNTEREXAMPLE: old sample-tool removal permits scripts, inline style or active embedded content in the shared example.
        for html in [
            "",
            "<h1>Exact title</h1><p>Plain text.</p>",
            "<section data-papyrus-component='alpha'>Example</section>",
        ] {
            validate_html(html).unwrap();
        }
        for html in [
            "<script>run()</script>",
            "<style>p{color:red}</style>",
            "<p style='color:red'>Text</p>",
            "<p onclick='run()'>Text</p>",
            "<iframe src='x'></iframe>",
            "<a href='java script:run()'>Text</a>",
        ] {
            assert!(validate_html(html).is_err(), "{html}");
        }
        assert!(matches!(
            validate_html(&"x".repeat(1024 * 1024 + 1)),
            Err(StyleWorkspaceError::LimitExceeded)
        ));
    }
}
