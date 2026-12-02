//! Authored source payloads and compiler projection (REQ-PAP-325 / DET-PAP-320).
use super::store::StyleWorkspaceError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StyleSource {
    pub items: Vec<StyleItem>,
    pub foundation_order: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StyleItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub revision: u64,
    #[serde(flatten)]
    pub content: ItemContent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "definition", rename_all = "camelCase")]
pub enum ItemContent {
    Foundation(Foundation),
    Component(ComponentDefinition),
    Graphic(ComponentDefinition),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Foundation {
    pub css: String,
    pub tokens: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentDefinition {
    pub html: String,
    pub css: String,
    pub javascript: String,
    pub interactive: bool,
    pub slots: Vec<serde_json::Value>,
    pub variants: Vec<Variant>,
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    pub name: String,
    pub css: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompiledComponent {
    pub name: String,
    pub description: String,
    pub template: String,
    pub interactive: bool,
}

impl StyleSource {
    pub fn css(&self) -> Result<String, StyleWorkspaceError> {
        let mut chunks = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for id in &self.foundation_order {
            let item = self
                .items
                .iter()
                .find(|item| item.id == *id)
                .ok_or_else(|| StyleWorkspaceError::Corrupt("missing foundation".into()))?;
            let ItemContent::Foundation(definition) = &item.content else {
                return Err(StyleWorkspaceError::Corrupt(
                    "foundation order references a component".into(),
                ));
            };
            if !seen.insert(id) {
                return Err(StyleWorkspaceError::Corrupt(
                    "duplicate foundation order".into(),
                ));
            }
            // Typed-token editing is admitted only when its compiler is implemented;
            // never silently publish a definition with omitted token output.
            if !definition.tokens.is_empty() {
                return Err(StyleWorkspaceError::InvalidInput(
                    "typed token compilation is not available yet".into(),
                ));
            }
            if !definition.css.is_empty() {
                chunks.push(definition.css.as_str());
            }
        }
        if seen.len()
            != self
                .items
                .iter()
                .filter(|item| matches!(item.content, ItemContent::Foundation(_)))
                .count()
        {
            return Err(StyleWorkspaceError::Corrupt(
                "incomplete foundation order".into(),
            ));
        }
        for item in &self.items {
            if let ItemContent::Component(definition) | ItemContent::Graphic(definition) =
                &item.content
            {
                if !definition.css.is_empty() {
                    chunks.push(&definition.css);
                }
                for variant in &definition.variants {
                    if !variant.css.is_empty() {
                        chunks.push(&variant.css);
                    }
                }
            }
        }
        Ok(chunks.join("\n"))
    }

    pub fn components(&self) -> Result<Vec<CompiledComponent>, StyleWorkspaceError> {
        self.items
            .iter()
            .filter_map(|item| match &item.content {
                ItemContent::Component(definition) | ItemContent::Graphic(definition) => {
                    Some((item, definition))
                }
                _ => None,
            })
            .map(|(item, definition)| {
                if definition
                    .javascript
                    .to_ascii_lowercase()
                    .contains("</script")
                {
                    return Err(StyleWorkspaceError::InvalidInput(
                        "javascript contains a script closing delimiter".into(),
                    ));
                }
                let template = if definition.javascript.is_empty() {
                    definition.html.clone()
                } else {
                    format!(
                        "{}\n<script>\n{}\n</script>",
                        definition.html, definition.javascript
                    )
                };
                Ok(CompiledComponent {
                    name: item.name.clone(),
                    description: item.description.clone(),
                    template,
                    interactive: definition.interactive,
                })
            })
            .collect()
    }
}
