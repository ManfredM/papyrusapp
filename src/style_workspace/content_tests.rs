use super::*;
use crate::document_store::history::{ContentHistory, HistoryKind};
use crate::style_workspace::{ComponentDefinition, Foundation, Variant};
use serde_json::json;

fn source(prefix: &str, size: u32) -> StyleSource {
    StyleSource {
        foundation_order: vec![format!("{prefix}-type")],
        items: vec![
            StyleItem {
                id: format!("{prefix}-type"),
                name: "Typography".into(),
                description: "Keep foundation description".into(),
                revision: 7,
                content: ItemContent::Foundation(Foundation {
                    css: format!("/* authored */\nh1{{font-size:{size}px;color:#abc}}\n"),
                    tokens: vec![],
                }),
            },
            StyleItem {
                id: format!("{prefix}-card"),
                name: format!("{prefix} note"),
                description: "Keep component description".into(),
                revision: 11,
                content: ItemContent::Component(ComponentDefinition {
                    html: "<aside data-x='1'>Text<script>window.original=1;</script></aside>\n"
                        .into(),
                    css: ".note { border: 2px solid; }".into(),
                    javascript: "window.extra = 2;".into(),
                    interactive: true,
                    slots: vec![
                        json!({"name":"items","type":"list","required":true,"minItems":1,"maxItems":9}),
                    ],
                    variants: vec![Variant {
                        name: "wide".into(),
                        css: ".wide{width:95%}".into(),
                    }],
                    dependencies: vec![format!("{prefix}-type")],
                }),
            },
        ],
    }
}

fn content_fixture_from_sources(
    originals: &BTreeMap<String, (ContentStyle, StyleSource)>,
    maps: &BTreeMap<String, BTreeMap<String, String>>,
    example: String,
) -> Result<WorkspaceContent, StyleWorkspaceError> {
    let mut c = WorkspaceContent {
        example_html: example,
        ..Default::default()
    };
    if originals.keys().collect::<Vec<_>>() != maps.keys().collect::<Vec<_>>() {
        return Err(StyleWorkspaceError::InvalidInput(
            "fixture style coverage".into(),
        ));
    }
    for (id, (metadata, source)) in originals {
        let map = &maps[id];
        if source.items.len() != map.len()
            || map
                .values()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != map.len()
        {
            return Err(StyleWorkspaceError::InvalidInput(
                "fixture element coverage".into(),
            ));
        }
        let mut style = metadata.clone();
        style.item_order = source.items.iter().map(|i| map[&i.id].clone()).collect();
        style.foundation_order = source
            .foundation_order
            .iter()
            .map(|i| map[i].clone())
            .collect();
        c.styles.insert(id.clone(), style);
        for original in &source.items {
            let mut item = original.clone();
            item.id = map[&item.id].clone();
            if let ItemContent::Component(d) | ItemContent::Graphic(d) = &mut item.content {
                d.dependencies = d.dependencies.iter().map(|i| map[i].clone()).collect();
            }
            if let Some(e) = c.elements.iter_mut().find(|e| e.id == item.id) {
                e.definitions_by_style.insert(id.clone(), item);
            } else {
                c.elements.push(LogicalElement {
                    id: item.id.clone(),
                    label: item.name.clone(),
                    definitions_by_style: BTreeMap::from([(id.clone(), item)]),
                });
            }
        }
    }
    c.validate()?;
    Ok(c)
}
type ContentFixture = (
    WorkspaceContent,
    BTreeMap<String, (ContentStyle, StyleSource)>,
    BTreeMap<String, BTreeMap<String, String>>,
);

fn fixture() -> ContentFixture {
    let mut originals = BTreeMap::new();
    let mut mappings = BTreeMap::new();
    for (id, size) in [("aurora", 16), ("editorial", 18)] {
        originals.insert(
            id.into(),
            (
                ContentStyle {
                    label: id.into(),
                    description: format!("{id} description"),
                    catalogue_key: format!("catalogue-{id}"),
                    item_order: vec![],
                    foundation_order: vec![],
                },
                source(id, size),
            ),
        );
        mappings.insert(
            id.into(),
            [
                (format!("{id}-type"), "type".into()),
                (format!("{id}-card"), "note".into()),
            ]
            .into(),
        );
    }
    (
        content_fixture_from_sources(&originals, &mappings, "<h1>Shared example</h1>".into())
            .unwrap(),
        originals,
        mappings,
    )
}

fn edit(
    content: &WorkspaceContent,
    operations: serde_json::Value,
    restricted: Option<&str>,
) -> Result<(WorkspaceContent, ContentChanges), StyleWorkspaceError> {
    let input =
        serde_json::from_value(json!({"expectedRevision":42,"operations":operations})).unwrap();
    content.edited(42, &input, restricted)
}

#[test]
fn ut_pap_597_style_removal_preserves_complete_coverage_and_last_style() {
    // CONFORMANCE: REQ-PAP-313 / UT-PAP-597
    // COUNTEREXAMPLE: removing a style leaves an orphan definition or permits
    // deleting the final complete style, making the workspace unrenderable.
    let (mut content, _, _) = fixture();
    content.remove_style("aurora").unwrap();
    assert_eq!(
        content
            .styles
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["editorial"]
    );
    assert!(content.elements.iter().all(|element| {
        element
            .definitions_by_style
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            == vec!["editorial"]
    }));
    let before = content.clone();
    assert!(matches!(
        content.remove_style("editorial"),
        Err(StyleWorkspaceError::DependencyConflict(_))
    ));
    assert_eq!(content, before);
    assert!(matches!(
        content.remove_style("missing"),
        Err(StyleWorkspaceError::InvalidInput(_))
    ));
    assert_eq!(content, before);
}

#[test]
fn ut_pap_585_canonical_projection_preserves_every_authored_field() {
    // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
    // COUNTEREXAMPLE: mapping by display name drops differently named equivalent
    // components, rewrites inline scripts, loses false/empty fields or dependencies.
    let (content, originals, mappings) = fixture();
    for id in ["aurora", "editorial"] {
        let projected = content.source(id).unwrap();
        let original = &originals[id].1;
        assert_eq!(content.styles[id].label, id);
        assert_eq!(content.styles[id].description, format!("{id} description"));
        assert_eq!(content.styles[id].catalogue_key, format!("catalogue-{id}"));
        assert_eq!(projected.foundation_order, vec!["type"]);
        assert_eq!(projected.items.len(), 2);
        assert_eq!(projected.items[0].id, "type");
        assert_eq!(projected.items[0].name, "Typography");
        assert_eq!(
            projected.items[0].description,
            "Keep foundation description"
        );
        assert_eq!(projected.items[0].revision, 7);
        assert_eq!(projected.items[0].content, original.items[0].content);
        assert_eq!(projected.css().unwrap(), original.css().unwrap());
        assert_eq!(projected.items[1].id, "note");
        assert_eq!(projected.items[1].name, format!("{id} note"));
        assert_eq!(projected.items[1].description, "Keep component description");
        assert_eq!(projected.items[1].revision, 11);
        let ItemContent::Component(def) = &projected.items[1].content else {
            panic!("kind lost")
        };
        assert_eq!(
            def.html,
            "<aside data-x='1'>Text<script>window.original=1;</script></aside>\n"
        );
        assert_eq!(def.css, ".note { border: 2px solid; }");
        assert_eq!(def.javascript, "window.extra = 2;");
        assert!(def.interactive);
        assert_eq!(def.slots[0]["name"], "items");
        assert_eq!(def.slots[0]["type"], "list");
        assert_eq!(def.slots[0]["required"], true);
        assert_eq!(def.slots[0]["minItems"], 1);
        assert_eq!(def.slots[0]["maxItems"], 9);
        assert_eq!(def.variants[0].name, "wide");
        assert_eq!(def.variants[0].css, ".wide{width:95%}");
        assert_eq!(def.dependencies, vec!["type"]);
    }
    assert_eq!(content.example_html, "<h1>Shared example</h1>");
    let mut empty = originals.clone();
    for (_, source) in empty.values_mut() {
        let ItemContent::Component(def) = &mut source.items[1].content else {
            unreachable!()
        };
        def.interactive = false;
        def.html.clear();
        def.css.clear();
        def.javascript.clear();
        def.slots.clear();
        def.variants.clear();
        def.dependencies.clear();
    }
    let zero = content_fixture_from_sources(&empty, &mappings, String::new()).unwrap();
    for id in ["aurora", "editorial"] {
        let projected = zero.source(id).unwrap();
        let ItemContent::Component(def) = &projected.items[1].content else {
            unreachable!()
        };
        assert!(!def.interactive);
        assert_eq!(def.html, "");
        assert_eq!(def.css, "");
        assert_eq!(def.javascript, "");
        assert!(def.slots.is_empty());
        assert!(def.variants.is_empty());
        assert!(def.dependencies.is_empty());
    }
    assert!(serde_json::from_value::<WorkspaceContent>(serde_json::Value::Null).is_err());
    for failure in ["style", "missing", "collision", "kind"] {
        let mut maps = mappings.clone();
        let mut sources = originals.clone();
        match failure {
            "style" => {
                maps.remove("editorial");
            }
            "missing" => {
                maps.get_mut("editorial").unwrap().remove("editorial-card");
            }
            "collision" => {
                maps.get_mut("editorial")
                    .unwrap()
                    .insert("editorial-card".into(), "type".into());
            }
            _ => {
                if let ItemContent::Component(def) =
                    sources.get("editorial").unwrap().1.items[1].content.clone()
                {
                    sources.get_mut("editorial").unwrap().1.items[1].content =
                        ItemContent::Graphic(def);
                }
            }
        }
        assert!(
            content_fixture_from_sources(&sources, &maps, String::new()).is_err(),
            "{failure}"
        );
    }
    assert_eq!(originals["aurora"].1, source("aurora", 16));
}

#[test]
fn ut_pap_575_bulk_and_targeted_edits_are_atomic() {
    // CONFORMANCE: REQ-PAP-315 / UT-PAP-575
    // COUNTEREXAMPLE: second-target failure leaves Aurora changed, or a targeted
    // value patch changes Editorial or the logical element set.
    let (before, _, _) = fixture();
    let patch = json!({"op":"updateElement","elementId":"type","target":{"all":true},"patch":[{"field":"css","old":"color:#abc","new":"color:#def"}]});
    let (after, changes) = edit(&before, json!([patch]), None).unwrap();
    for id in ["aurora", "editorial"] {
        assert!(after
            .source(id)
            .unwrap()
            .css()
            .unwrap()
            .contains("color:#def"));
    }
    assert_eq!(changes.style_ids, vec!["aurora", "editorial"]);
    assert_eq!(changes.element_ids, vec!["type"]);
    assert!(changes.created_ids.is_empty());
    assert!(!changes.example_changed);
    let (targeted,changes)=edit(&before,json!([{"op":"updateElement","elementId":"type","target":{"styleIds":["aurora"]},"patch":[{"field":"css","old":"16px","new":"20px"}]}]),Some("aurora")).unwrap();
    assert!(targeted
        .source("aurora")
        .unwrap()
        .css()
        .unwrap()
        .contains("20px"));
    assert_eq!(
        targeted.source("editorial").unwrap(),
        before.source("editorial").unwrap()
    );
    assert_eq!(targeted.elements.len(), before.elements.len());
    assert_eq!(changes.style_ids, vec!["aurora"]);
    assert!(edit(&before,json!([{"op":"updateElement","elementId":"type","target":{"all":true},"patch":[{"field":"css","old":"16px","new":"20px"}]}]),None).is_err());
    assert_eq!(before.source("aurora").unwrap().items[0].revision, 7);
    for target in [
        json!({"all":true}),
        json!({"styleIds":["editorial"]}),
        json!({"styleIds":["aurora","aurora"]}),
        json!({"styleIds":["missing"]}),
        json!({"all":false}),
    ] {
        assert!(edit(&before,json!([{"op":"updateElement","elementId":"type","target":target,"patch":[{"field":"css","old":"color:#abc","new":"color:#def"}]}]),Some("aurora")).is_err());
    }
    let noop = json!([{"op":"updateElement","elementId":"type","target":{"all":true},"patch":[{"field":"css","old":"color:#abc","new":"color:#abc"}]}]);
    let (unchanged, changes) = edit(&before, noop, None).unwrap();
    assert_eq!(unchanged, before);
    assert!(changes.style_ids.is_empty());
    assert!(changes.element_ids.is_empty());
    let stale: ContentEdit =
        serde_json::from_value(json!({"expectedRevision":41,"operations":[]})).unwrap();
    assert!(matches!(
        before.edited(42, &stale, None),
        Err(StyleWorkspaceError::StaleRevision)
    ));
}

#[test]
fn ut_pap_586_creation_and_structure_have_complete_style_coverage() {
    // CONFORMANCE: REQ-PAP-326 / UT-PAP-586
    // CONFORMANCE: REQ-PAP-315 / UT-PAP-575
    // COUNTEREXAMPLE: creation omits a logical element or structural singleton
    // deletion silently changes all styles; dependent deletion is accepted.
    let (before, _, _) = fixture();
    let (created, result) = edit(
        &before,
        json!([{"op":"createStyle","label":"Quiet","copyFromStyleId":"editorial"}]),
        None,
    )
    .unwrap();
    assert_eq!(created.styles.len(), 3);
    assert_eq!(result.created_ids.len(), 1);
    let id = result.created_ids.values().next().unwrap();
    assert_eq!(created.styles[id].label, "Quiet");
    assert_eq!(created.styles[id].description, "editorial description");
    assert_eq!(created.styles[id].catalogue_key, format!("style-{id}"));
    assert_eq!(created.styles[id].item_order, vec!["type", "note"]);
    assert_eq!(created.styles[id].foundation_order, vec!["type"]);
    for element in &created.elements {
        assert_eq!(element.definitions_by_style.len(), 3);
        assert_eq!(element.definitions_by_style[id].id, element.id);
        assert_eq!(element.definitions_by_style[id].revision, 1);
        assert_eq!(
            element.definitions_by_style[id].content,
            element.definitions_by_style["editorial"].content
        );
    }
    assert_eq!(
        created.source("editorial").unwrap(),
        before.source("editorial").unwrap()
    );
    let (again,_)=edit(&created,json!([{"op":"updateElement","elementId":"type","target":{"styleIds":[id]},"patch":[{"field":"css","old":"18px","new":"21px"}]}]),None).unwrap();
    assert!(again.source(id).unwrap().css().unwrap().contains("21px"));
    let definition =
        json!({"kind":"foundation","definition":{"css":".new{padding:1px}","tokens":[]}});
    let add = json!({"op":"addElement","localKey":"new","label":"Spacing","target":{"all":true},"definitionsByStyle":{"aurora":definition,"editorial":definition}});
    let (added, result) = edit(&before, json!([add]), None).unwrap();
    let element_id = &result.created_ids["new"];
    assert_eq!(result.style_ids, vec!["aurora", "editorial"]);
    assert_eq!(result.element_ids, vec![element_id.clone()]);
    for id in ["aurora", "editorial"] {
        let source = added.source(id).unwrap();
        assert_eq!(source.items.len(), 3);
        assert_eq!(source.foundation_order, vec!["type", element_id]);
    }
    assert!(edit(&before,json!([{"op":"addElement","localKey":"new","label":"Spacing","target":{"all":true},"definitionsByStyle":{"aurora":definition}}]),None).is_err());
    assert!(edit(
        &added,
        json!([{"op":"removeElement","elementId":element_id,"target":{"styleIds":["aurora"]}}]),
        None
    )
    .is_err());
    assert!(edit(
        &before,
        json!([{"op":"removeElement","elementId":"type","target":{"all":true}}]),
        None
    )
    .is_err());
    let (removed, _) = edit(
        &added,
        json!([{"op":"removeElement","elementId":element_id,"target":{"all":true}}]),
        None,
    )
    .unwrap();
    assert_eq!(removed, before);
    let mut history = ContentHistory::default();
    history.append(before.clone(), added.clone(), HistoryKind::Assistant);
    assert_eq!(history.step(&added, false).unwrap(), before);
    assert_eq!(history.step(&before, true).unwrap(), added);
}

#[test]
fn ut_pap_575_structural_batch_resolves_real_references_in_either_order() {
    // CONFORMANCE: REQ-PAP-315 / UT-PAP-575
    // CONFORMANCE: REQ-PAP-316 / UT-PAP-576
    // COUNTEREXAMPLE: prose mentioning an element prevents deletion, while an
    // actual marker is left dangling; atomic resolution depends on operation order.
    let (mut before, _, _) = fixture();
    before.example_html = "<p>note is ordinary prose.</p>".into();
    let remove = json!({"op":"removeElement","elementId":"note","target":{"all":true}});
    let (removed, changes) = edit(&before, json!([remove]), None).unwrap();
    assert_eq!(removed.example_html, before.example_html);
    assert_eq!(
        json!(changes),
        json!({"styleIds":["aurora","editorial"],"elementIds":["note"],"createdIds":{},"exampleChanged":false})
    );
    for reference in ["note", "aurora note", "editorial note"] {
        before.example_html = format!("<aside data-papyrus-component='{reference}' data-papyrus-variant='wide'>Keep example</aside>");
        before.validate().unwrap();
        for id in ["aurora", "editorial"] {
            let runtime = before.example_for_style(id).unwrap();
            assert!(runtime.contains(&format!("data-papyrus-component=\"{id} note\"")));
            assert!(runtime.contains("Keep example"));
            // CONFORMANCE: REQ-PAP-320 / UT-PAP-580
            // COUNTEREXAMPLE: the rendered invocation loses its stable logical identity or rewrites authored sample bytes.
            assert!(runtime.contains("data-papyrus-element=\"note\""));
            assert_eq!(before.example_html,format!("<aside data-papyrus-component='{reference}' data-papyrus-variant='wide'>Keep example</aside>"));
        }
        assert!(edit(&before, json!([remove]), None).is_err());
        let replace = json!({"op":"updateExample","html":"<p>Replacement</p>"});
        let (a, a_changes) = edit(&before, json!([remove, replace]), None).unwrap();
        let (b, b_changes) = edit(&before, json!([replace, remove]), None).unwrap();
        assert_eq!(a, b);
        assert_eq!(json!(a_changes), json!(b_changes));
        assert_eq!(
            json!(a_changes),
            json!({"styleIds":["aurora","editorial"],"elementIds":["note"],"createdIds":{},"exampleChanged":true})
        );
        assert!(before.example_html.contains(reference));
    }
    let (before, _, _) = fixture();
    let (after,changes) = edit(&before,json!([
        {"op":"updateElement","elementId":"type","target":{"all":true},"patch":[{"field":"css","old":"#abc","new":"#123"}]},
        {"op":"updateElement","elementId":"type","target":{"all":true},"patch":[{"field":"css","old":"#123","new":"#abc"}]}
    ]),None).unwrap();
    assert_eq!(after, before);
    assert_eq!(
        json!(changes),
        json!({"styleIds":[],"elementIds":[],"createdIds":{},"exampleChanged":false})
    );
}

#[test]
fn ut_pap_586_complete_creation_bootstrap_metadata_and_empty_example() {
    // CONFORMANCE: REQ-PAP-326 / UT-PAP-586
    // CONFORMANCE: REQ-PAP-316 / UT-PAP-576
    // COUNTEREXAMPLE: explicit-map creation omits fields or elements, cannot
    // bootstrap an empty workspace, or an empty example changes style definitions.
    let empty = WorkspaceContent::default();
    let (one,changes)=edit(&empty,json!([{"op":"createStyle","localKey":"first","label":"First","description":"Authored","definitions":{},"foundationOrder":[]}]),None).unwrap();
    let id = &changes.created_ids["first"];
    assert_eq!(
        one.styles[id],
        ContentStyle {
            label: "First".into(),
            description: "Authored".into(),
            catalogue_key: format!("style-{id}"),
            item_order: vec![],
            foundation_order: vec![]
        }
    );
    assert!(one.elements.is_empty());
    assert_eq!(one.example_html, "");
    assert_eq!(
        json!(changes),
        json!({"styleIds":[id],"elementIds":[],"createdIds":{"first":id},"exampleChanged":false})
    );
    let (before, _, _) = fixture();
    let definitions: BTreeMap<_, _> = before
        .elements
        .iter()
        .map(|e| {
            (
                e.id.clone(),
                e.definitions_by_style["aurora"].content.clone(),
            )
        })
        .collect();
    let request = json!({"op":"createStyle","localKey":"full","label":"New","description":"Exact description","definitions":definitions,"foundationOrder":["type"]});
    let (created, changes) = edit(&before, json!([request]), None).unwrap();
    let id = &changes.created_ids["full"];
    for element in &created.elements {
        assert_eq!(
            element.definitions_by_style[id],
            StyleItem {
                id: element.id.clone(),
                name: element.label.clone(),
                description: String::new(),
                revision: 1,
                content: definitions[&element.id].clone()
            }
        );
    }
    assert_eq!(created.styles[id].description, "Exact description");
    for invalid in [
        json!({"definitions":{}}),
        json!({"foundationOrder":[]}),
        json!({"copyFromStyleId":"aurora"}),
    ] {
        let mut bad = request.clone();
        for (key, value) in invalid.as_object().unwrap() {
            bad[key] = value.clone();
        }
        assert!(edit(&before, json!([bad]), None).is_err());
    }
    let (after,changes)=edit(&before,json!([{"op":"updateMetadata","styleId":"aurora","label":"A new name","description":"New description"},{"op":"updateExample","html":""}]),Some("aurora")).unwrap();
    assert_eq!(after.styles["aurora"].label, "A new name");
    assert_eq!(after.styles["aurora"].description, "New description");
    assert_eq!(after.elements, before.elements);
    assert_eq!(after.example_html, "");
    assert_eq!(after.styles["editorial"], before.styles["editorial"]);
    assert_eq!(
        json!(changes),
        json!({"styleIds":["aurora"],"elementIds":[],"createdIds":{},"exampleChanged":true})
    );
}

#[test]
fn ut_pap_575_empty_source_and_structured_definition_patches() {
    // CONFORMANCE: REQ-PAP-315 / UT-PAP-575
    // COUNTEREXAMPLE: empty JavaScript/CSS fields cannot be authored, relationship
    // edits lose slots/variants, or a JSON string is accepted instead of a boolean.
    let (mut before, _, _) = fixture();
    for item in before.elements[1].definitions_by_style.values_mut() {
        let ItemContent::Component(definition) = &mut item.content else {
            unreachable!()
        };
        definition.javascript.clear();
        definition.css.clear();
    }
    let op = |field: &str, old: &str, new: &str| json!({"op":"updateElement","elementId":"note","target":{"all":true},"patch":[{"field":field,"old":old,"new":new}]});
    let (after, changes) = edit(
        &before,
        json!([
            op("javascript", "", "window.newCode = 1;"),
            op("css", "", ".note{color:blue}"),
            op("interactive", "true", "false"),
            op("dependencies", "[\"type\"]", "[]"),
            op("slots", "9", "12"),
            op("variants", "95%", "90%"),
            op(
                "description",
                "Keep component description",
                "New description"
            )
        ]),
        None,
    )
    .unwrap();
    for id in ["aurora", "editorial"] {
        let old = &before.elements[1].definitions_by_style[id];
        let item = &after.elements[1].definitions_by_style[id];
        assert_eq!(item.id, old.id);
        assert_eq!(item.name, old.name);
        assert_eq!(item.description, "New description");
        assert_eq!(item.revision, old.revision + 7);
        let ItemContent::Component(definition) = &item.content else {
            unreachable!()
        };
        let ItemContent::Component(original) = &old.content else {
            unreachable!()
        };
        assert_eq!(definition.html, original.html);
        assert_eq!(definition.javascript, "window.newCode = 1;");
        assert_eq!(definition.css, ".note{color:blue}");
        assert!(!definition.interactive);
        assert!(definition.dependencies.is_empty());
        assert_eq!(
            definition.slots,
            vec![json!({"name":"items","type":"list","required":true,"minItems":1,"maxItems":12})]
        );
        assert_eq!(
            definition.variants,
            vec![Variant {
                name: "wide".into(),
                css: ".wide{width:90%}".into()
            }]
        );
    }
    assert_eq!(
        json!(changes),
        json!({"styleIds":["aurora","editorial"],"elementIds":["note"],"createdIds":{},"exampleChanged":false})
    );
    for (field, old, new) in [
        ("interactive", "true", "\"false\""),
        ("dependencies", "[\"type\"]", "null"),
        ("id", "note", "other"),
        ("kind", "component", "graphic"),
        ("revision", "11", "12"),
        ("html", "", "extra"),
    ] {
        assert!(
            edit(&before, json!([op(field, old, new)]), None).is_err(),
            "accepted forbidden {field} patch"
        );
    }
    let (noop, changes) = edit(&before, json!([op("javascript", "", "")]), None).unwrap();
    assert_eq!(noop, before);
    assert!(changes.style_ids.is_empty());
    let (removed,_)=edit(&before,json!([
        {"op":"removeElement","elementId":"type","target":{"all":true}},op("dependencies","[\"type\"]","[]")
    ]),None).unwrap();
    assert_eq!(removed.elements.len(), 1);
    assert_eq!(removed.elements[0].id, "note");
}
