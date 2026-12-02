//! Immutable source/sample compilation for both preview adapters (DET-PAP-322).
use super::{ItemContent, StyleItem, StyleSource, StyleWorkspaceError};
use lol_html::{element, rewrite_str, text, RewriteStrSettings};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::HashSet, rc::Rc};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpecimenScript {
    pub source: String,
    pub module: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompiledSpecimen {
    pub html: String,
    pub css: String,
    pub scripts: Vec<SpecimenScript>,
}
fn invalid(message: &str) -> StyleWorkspaceError {
    StyleWorkspaceError::InvalidInput(message.into())
}

/// The sample already supplies instantiated markup. Markers select behavior,
/// never substitute templates or modify the acknowledged sample.
pub fn compile(source: &StyleSource, html: &str) -> Result<CompiledSpecimen, StyleWorkspaceError> {
    let markers = Rc::new(RefCell::new(Vec::<(String, Option<String>)>::new()));
    let found = markers.clone();
    rewrite_str(
        html,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-papyrus-component]",
            move |el| {
                found.borrow_mut().push((
                    el.get_attribute("data-papyrus-component").unwrap(),
                    el.get_attribute("data-papyrus-variant"),
                ));
                Ok(())
            }
        )),
    )
    .map_err(|_| invalid("sample markers could not be parsed"))?;
    let mut done = HashSet::new();
    let mut visiting = HashSet::new();
    let mut ordered = Vec::new();
    fn visit<'a>(
        source: &'a StyleSource,
        id: &str,
        done: &mut HashSet<String>,
        visiting: &mut HashSet<String>,
        ordered: &mut Vec<&'a StyleItem>,
    ) -> Result<(), StyleWorkspaceError> {
        if done.contains(id) {
            return Ok(());
        }
        if !visiting.insert(id.into()) {
            return Err(invalid("component dependencies contain a cycle"));
        }
        let item = source
            .items
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| invalid("component dependency is missing"))?;
        if let ItemContent::Component(definition) | ItemContent::Graphic(definition) = &item.content
        {
            for dependency in &definition.dependencies {
                visit(source, dependency, done, visiting, ordered)?;
            }
        }
        visiting.remove(id);
        done.insert(id.into());
        ordered.push(item);
        Ok(())
    }
    for (name, variant) in markers.borrow().iter() {
        let matches: Vec<_> = source
            .items
            .iter()
            .filter(|item| {
                item.name == *name && !matches!(item.content, ItemContent::Foundation(_))
            })
            .collect();
        if matches.len() != 1 {
            return Err(invalid("sample component name is missing or ambiguous"));
        }
        let item = matches[0];
        if let Some(name) = variant {
            let definition = match &item.content {
                ItemContent::Component(d) | ItemContent::Graphic(d) => d,
                _ => unreachable!(),
            };
            if !definition.variants.iter().any(|v| v.name == *name) {
                return Err(invalid("sample component variant is missing"));
            }
        }
        visit(source, &item.id, &mut done, &mut visiting, &mut ordered)?;
    }
    let mut scripts = Vec::new();
    for item in ordered {
        if let ItemContent::Component(definition) | ItemContent::Graphic(definition) = &item.content
        {
            let captured = Rc::new(RefCell::new(Vec::<SpecimenScript>::new()));
            let active = Rc::new(RefCell::new(None::<usize>));
            let entries = captured.clone();
            let selected = active.clone();
            let chunks = captured.clone();
            let selected_text = active.clone();
            rewrite_str(
                &definition.html,
                RewriteStrSettings::new()
                    .append_element_content_handler(element!(
                        "script",
                        move |el: &mut lol_html::html_content::Element| {
                            if el.get_attribute("src").is_some() {
                                return Err("external component scripts cannot be rendered".into());
                            }
                            let kind = el
                                .get_attribute("type")
                                .unwrap_or_default()
                                .trim()
                                .to_ascii_lowercase();
                            let executable = matches!(
                                kind.as_str(),
                                "" | "text/javascript" | "application/javascript" | "module"
                            );
                            *selected.borrow_mut() = if executable {
                                let mut entries = entries.borrow_mut();
                                entries.push(SpecimenScript {
                                    source: String::new(),
                                    module: kind == "module",
                                });
                                Some(entries.len() - 1)
                            } else {
                                None
                            };
                            let selected = selected.clone();
                            el.on_end_tag(Box::new(move |_| {
                                *selected.borrow_mut() = None;
                                Ok(())
                            }))?;
                            Ok(())
                        }
                    ))
                    .append_element_content_handler(text!("script", move |chunk| {
                        if let Some(index) = *selected_text.borrow() {
                            chunks.borrow_mut()[index].source.push_str(chunk.as_str());
                        }
                        Ok(())
                    })),
            )
            .map_err(|_| {
                invalid("component scripts could not be assembled without external resources")
            })?;
            scripts.extend(captured.borrow().iter().cloned());
            if !definition.javascript.is_empty() {
                scripts.push(SpecimenScript {
                    source: definition.javascript.clone(),
                    module: false,
                });
            }
        }
    }
    Ok(CompiledSpecimen {
        html: html.into(),
        css: source.css()?,
        scripts,
    })
}

/// Identical source/sample/runtime document for browser evidence and visible specimens.
pub fn document_html(compiled: &CompiledSpecimen, appearance: &str) -> String {
    use base64::Engine;
    let css = base64::engine::general_purpose::STANDARD.encode(compiled.css.as_bytes());
    let scripts = serde_json::to_string(&compiled.scripts)
        .unwrap()
        .replace('<', "\\u003c");
    format!("<!doctype html><html data-papyrus-appearance=\"{appearance}\"><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; connect-src 'none'; object-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'; script-src 'unsafe-inline'; style-src data: 'unsafe-inline'; img-src data:; font-src data:\"><style>html{{color-scheme:only {appearance};background-color:Canvas;color:CanvasText}}</style><link rel=\"stylesheet\" href=\"data:text/css;base64,{css}\"></head><body data-papyrus-body><script>{}</script>{}<script type=\"application/json\" id=\"style-specimen-scripts\">{scripts}</script><script>{}</script></body></html>",include_str!("../../static/document-state-runtime.js"),compiled.html,include_str!("../../static/style-specimen-runtime.js"))
}

#[cfg(test)]
mod tests {
    use super::super::{ComponentDefinition, Foundation, Variant};
    use super::*;
    fn component(
        id: &str,
        name: &str,
        dependencies: Vec<String>,
        html: &str,
        js: &str,
    ) -> StyleItem {
        StyleItem {
            id: id.into(),
            name: name.into(),
            description: "component".into(),
            revision: 7,
            content: ItemContent::Component(ComponentDefinition {
                html: html.into(),
                css: format!(".{id}{{color:red}}"),
                javascript: js.into(),
                interactive: true,
                slots: vec![],
                variants: vec![Variant {
                    name: "wide".into(),
                    css: ".wide{width:100%}".into(),
                }],
                dependencies,
            }),
        }
    }
    fn fixture_source() -> StyleSource {
        StyleSource{foundation_order:vec!["F".into()],items:vec![StyleItem{id:"F".into(),name:"Base".into(),description:"base".into(),revision:3,content:ItemContent::Foundation(Foundation{css:"body{color:green}".into(),tokens:vec![]})},component("D","Dependency",vec!["F".into()],"<script>/* keep */\nwindow.order=['D'];</script>",""),component("C","Card",vec!["D".into()],"<script type='module'>window.module = true;</script><script type='application/json'>{\"data\":true}</script>","window.order.push('C');"),component("U","Unused",vec![],"<script>throw new Error('unused');</script>","")]}
    }
    #[test]
    fn ut_pap_587_specimen_dependency_script_assembly() {
        // CONFORMANCE: REQ-PAP-327 / UT-PAP-587
        // COUNTEREXAMPLE: duplicate markers execute scripts twice, unreferenced scripts run, templates overwrite sample text or dependency order changes.
        let source = fixture_source();
        let before = source.clone();
        let html="<section data-papyrus-component='Card' data-papyrus-variant='wide'>Actual &amp; example</section><section data-papyrus-component='Card'>Second</section>";
        let result = compile(&source, html).unwrap();
        assert_eq!(result.html, html);
        assert_eq!(result.css, source.css().unwrap());
        assert_eq!(result.scripts.len(), 3);
        assert_eq!(
            result.scripts[0],
            SpecimenScript {
                source: "/* keep */\nwindow.order=['D'];".into(),
                module: false
            }
        );
        assert_eq!(
            result.scripts[1],
            SpecimenScript {
                source: "window.module = true;".into(),
                module: true
            }
        );
        assert_eq!(
            result.scripts[2],
            SpecimenScript {
                source: "window.order.push('C');".into(),
                module: false
            }
        );
        assert_eq!(source, before);
        let plain = compile(&source, "<p>Unmarked</p>").unwrap();
        assert!(plain.scripts.is_empty());
        assert_eq!(plain.html, "<p>Unmarked</p>");
        assert_eq!(plain.css, result.css);
    }
    #[test]
    fn ut_pap_587_specimen_refuses_unknown_or_external_behavior() {
        // CONFORMANCE: REQ-PAP-327 / UT-PAP-587
        // COUNTEREXAMPLE: unknown component/variant silently yields a successful substitute, a cycle loops, or an external script grants network access.
        let mut source = fixture_source();
        for html in [
            "<div data-papyrus-component='Missing'></div>",
            "<div data-papyrus-component='Card' data-papyrus-variant='missing'></div>",
        ] {
            assert!(compile(&source, html).is_err());
        }
        let html = "<div data-papyrus-component='Card'></div>";
        let ItemContent::Component(d) = &mut source.items[1].content else {
            unreachable!()
        };
        d.dependencies = vec!["C".into()];
        assert!(compile(&source, html).is_err());
        let mut source = fixture_source();
        let ItemContent::Component(d) = &mut source.items[2].content else {
            unreachable!()
        };
        d.html = "<script src='https://example.invalid/code.js'></script>".into();
        assert!(compile(&source, html).is_err());
    }
}
