//! Shared logical style content (REQ-PAP-315/325/326, DET-PAP-310/320/321).
//! This module owns content operations only, never conversation execution.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{ItemContent, StyleItem, StyleSource, StyleWorkspaceError};
use crate::document_store::history::SnapshotContent;

fn invalid(message: impl Into<String>) -> StyleWorkspaceError {
    StyleWorkspaceError::InvalidInput(message.into())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ContentStyle {
    pub label: String,
    pub description: String,
    pub catalogue_key: String,
    pub item_order: Vec<String>,
    pub foundation_order: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LogicalElement {
    pub id: String,
    pub label: String,
    /// Names, descriptions and source payloads remain authored per style.
    /// Every item's ID equals this logical ID; they cannot diverge on edit.
    pub definitions_by_style: BTreeMap<String, StyleItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WorkspaceContent {
    pub styles: BTreeMap<String, ContentStyle>,
    pub elements: Vec<LogicalElement>,
    pub example_html: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum ContentTarget {
    All(AllTarget),
    Styles(StyleTargets),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AllTarget {
    pub all: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StyleTargets {
    pub style_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FieldPatch {
    pub field: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum ContentOperation {
    UpdateElement {
        element_id: String,
        target: ContentTarget,
        patch: Option<Vec<FieldPatch>>,
        patches_by_style: Option<BTreeMap<String, Vec<FieldPatch>>>,
    },
    AddElement {
        local_key: String,
        label: String,
        target: ContentTarget,
        definitions_by_style: BTreeMap<String, ItemContent>,
    },
    RemoveElement {
        element_id: String,
        target: ContentTarget,
    },
    CreateStyle {
        label: String,
        description: Option<String>,
        local_key: Option<String>,
        copy_from_style_id: Option<String>,
        definitions: Option<BTreeMap<String, ItemContent>>,
        foundation_order: Option<Vec<String>>,
    },
    UpdateMetadata {
        style_id: String,
        label: String,
        description: String,
    },
    UpdateExample {
        html: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ContentEdit {
    pub expected_revision: u64,
    pub operations: Vec<ContentOperation>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContentChanges {
    pub style_ids: Vec<String>,
    pub element_ids: Vec<String>,
    pub created_ids: BTreeMap<String, String>,
    pub example_changed: bool,
}

fn kind(content: &ItemContent) -> u8 {
    match content {
        ItemContent::Foundation(_) => 0,
        ItemContent::Component(_) => 1,
        ItemContent::Graphic(_) => 2,
    }
}

impl WorkspaceContent {
    pub(crate) fn remove_style(&mut self, style_id: &str) -> Result<(), StyleWorkspaceError> {
        if !self.styles.contains_key(style_id) {
            return Err(invalid("unknown style ID"));
        }
        if self.styles.len() == 1 {
            return Err(StyleWorkspaceError::DependencyConflict(
                "the last remaining style cannot be deleted".into(),
            ));
        }
        self.styles.remove(style_id);
        for element in &mut self.elements {
            element.definitions_by_style.remove(style_id);
        }
        self.validate()
    }

    /// REQ-PAP-330 / DET-PAP-325: call-local counters are not authored changes.
    /// Apply this both to an atomic batch and to the final logical-turn result.
    pub(crate) fn restore_unchanged_revisions(&mut self, before: &Self) {
        for element in &mut self.elements {
            if let Some(previous) = before.elements.iter().find(|old| old.id == element.id) {
                for (id, item) in &mut element.definitions_by_style {
                    if let Some(old) = previous.definitions_by_style.get(id) {
                        if item.content == old.content
                            && item.name == old.name
                            && item.description == old.description
                        {
                            item.revision = old.revision;
                        }
                    }
                }
            }
        }
    }
    pub(crate) fn source(&self, style_id: &str) -> Result<StyleSource, StyleWorkspaceError> {
        let style = self
            .styles
            .get(style_id)
            .ok_or_else(|| invalid("unknown style ID"))?;
        let items = style
            .item_order
            .iter()
            .map(|id| {
                self.elements
                    .iter()
                    .find(|e| &e.id == id)
                    .and_then(|e| e.definitions_by_style.get(style_id))
                    .cloned()
                    .ok_or_else(|| invalid("missing logical element definition"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(StyleSource {
            items,
            foundation_order: style.foundation_order.clone(),
        })
    }

    pub(crate) fn validate(&self) -> Result<(), StyleWorkspaceError> {
        let styles: BTreeSet<_> = self.styles.keys().collect();
        let elements: BTreeSet<_> = self.elements.iter().map(|e| &e.id).collect();
        if elements.len() != self.elements.len() || elements.iter().any(|id| id.is_empty()) {
            return Err(invalid("duplicate or empty logical element ID"));
        }
        if styles.iter().any(|id| id.is_empty()) {
            return Err(invalid("empty style ID"));
        }
        for element in &self.elements {
            if styles.is_empty()
                || element.definitions_by_style.keys().collect::<BTreeSet<_>>() != styles
            {
                return Err(invalid(format!(
                    "element {} must define every style exactly once",
                    element.id
                )));
            }
            let mut common_kind = None;
            for item in element.definitions_by_style.values() {
                if item.id != element.id {
                    return Err(invalid("definition identity differs from logical element"));
                }
                let item_kind = kind(&item.content);
                if common_kind.is_some_and(|k| k != item_kind) {
                    return Err(invalid("logical element kinds differ between styles"));
                }
                common_kind = Some(item_kind);
            }
        }
        for (id, style) in &self.styles {
            if style.label.is_empty()
                || style.label.chars().count() > 120
                || style.description.chars().count() > 4000
            {
                return Err(invalid(
                    "style label or description is outside the supported bounds",
                ));
            }
            if style.item_order.len() != elements.len()
                || style.item_order.iter().collect::<BTreeSet<_>>() != elements
            {
                return Err(invalid(
                    "style order must contain every logical element exactly once",
                ));
            }
            let source = self.source(id)?;
            super::store::validate_content_source(&source)?;
            super::specimen::compile(&source, &self.example_for_style(id)?)?;
        }
        super::store::validate_content_sample(&self.example_html)?;
        Ok(())
    }

    /// Resolve persisted invocation IDs/aliases through the explicit element map.
    /// Only the transient compiler input is translated; authored example bytes stay intact.
    pub(crate) fn example_for_style(&self, style_id: &str) -> Result<String, StyleWorkspaceError> {
        if !self.styles.contains_key(style_id) {
            return Err(invalid("unknown style"));
        }
        lol_html::rewrite_str(
            &self.example_html,
            lol_html::RewriteStrSettings::new().append_element_content_handler(lol_html::element!(
                "[data-papyrus-component]",
                |node| {
                    let reference = node
                        .get_attribute("data-papyrus-component")
                        .unwrap_or_default();
                    let matches: Vec<_> = self
                        .elements
                        .iter()
                        .filter(|element| {
                            element.id == reference
                                || element
                                    .definitions_by_style
                                    .values()
                                    .any(|item| item.name == reference)
                        })
                        .collect();
                    if matches.len() != 1 {
                        return Err("shared example component is missing or ambiguous".into());
                    }
                    let item = &matches[0].definitions_by_style[style_id];
                    if matches!(item.content, ItemContent::Foundation(_)) {
                        return Err("example invocation cannot reference a foundation".into());
                    }
                    node.set_attribute("data-papyrus-component", &item.name)?;
                    node.set_attribute("data-papyrus-element", &matches[0].id)?;
                    Ok(())
                }
            )),
        )
        .map_err(|error| invalid(error.to_string()))
    }

    fn targets(
        &self,
        target: &ContentTarget,
        structural: bool,
        restricted: Option<&str>,
    ) -> Result<Vec<String>, StyleWorkspaceError> {
        let ids = match target {
            ContentTarget::All(AllTarget { all: true }) => self.styles.keys().cloned().collect::<Vec<_>>(),
            ContentTarget::All(_) => return Err(invalid("all must be true")),
            ContentTarget::Styles(target) if !structural => target.style_ids.clone(),
            ContentTarget::Styles(_) => return Err(invalid("adding or removing an element changes every style; clarify the structural request first")),
        };
        if ids.is_empty()
            || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
            || ids.iter().any(|id| !self.styles.contains_key(id))
        {
            return Err(invalid("targets must name existing unique styles"));
        }
        if restricted.is_some_and(|allowed| ids.iter().any(|id| id != allowed) || structural) {
            return Err(StyleWorkspaceError::OutOfScope(
                "the comment destination does not permit this edit".into(),
            ));
        }
        Ok(ids)
    }

    /// Validate a whole candidate; callers publish content and history atomically.
    pub(crate) fn edited(
        &self,
        current_revision: u64,
        edit: &ContentEdit,
        restricted: Option<&str>,
    ) -> Result<(Self, ContentChanges), StyleWorkspaceError> {
        if edit.expected_revision != current_revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        self.validate()?;
        let mut candidate = self.clone();
        let mut created_ids = BTreeMap::new();
        for op in &edit.operations {
            match op {
                ContentOperation::UpdateElement {
                    element_id,
                    target,
                    patch,
                    patches_by_style,
                } => {
                    let targets = candidate.targets(target, false, restricted)?;
                    if patch.is_some() == patches_by_style.is_some() {
                        return Err(invalid(
                            "supply exactly one common patch or per-style patch map",
                        ));
                    }
                    if let Some(map) = patches_by_style {
                        if map.keys().collect::<BTreeSet<_>>()
                            != targets.iter().collect::<BTreeSet<_>>()
                        {
                            return Err(invalid("patch map must exactly cover targets"));
                        }
                    }
                    let element = candidate
                        .elements
                        .iter_mut()
                        .find(|e| &e.id == element_id)
                        .ok_or_else(|| invalid("unknown logical element"))?;
                    for id in targets {
                        let item = element
                            .definitions_by_style
                            .get_mut(&id)
                            .ok_or_else(|| invalid("missing definition"))?;
                        patch_item(
                            item,
                            patch
                                .as_ref()
                                .unwrap_or_else(|| &patches_by_style.as_ref().unwrap()[&id]),
                        )?;
                    }
                }
                ContentOperation::AddElement {
                    local_key,
                    label,
                    target,
                    definitions_by_style,
                } => {
                    let targets = candidate.targets(target, true, restricted)?;
                    if local_key.is_empty() || created_ids.contains_key(local_key) {
                        return Err(invalid("creation local key must be unique and nonempty"));
                    }
                    if definitions_by_style.keys().collect::<BTreeSet<_>>()
                        != targets.iter().collect::<BTreeSet<_>>()
                    {
                        return Err(invalid("new element must supply every style definition"));
                    }
                    let id = super::store::new_id()?;
                    let mut definitions = BTreeMap::new();
                    for style_id in targets {
                        let content = definitions_by_style[&style_id].clone();
                        let style = candidate.styles.get_mut(&style_id).unwrap();
                        style.item_order.push(id.clone());
                        if matches!(content, ItemContent::Foundation(_)) {
                            style.foundation_order.push(id.clone());
                        }
                        definitions.insert(
                            style_id,
                            StyleItem {
                                id: id.clone(),
                                name: label.clone(),
                                description: String::new(),
                                revision: 1,
                                content,
                            },
                        );
                    }
                    created_ids.insert(local_key.clone(), id.clone());
                    candidate.elements.push(LogicalElement {
                        id,
                        label: label.clone(),
                        definitions_by_style: definitions,
                    });
                }
                ContentOperation::RemoveElement { element_id, target } => {
                    candidate.targets(target, true, restricted)?;
                    let at = candidate
                        .elements
                        .iter()
                        .position(|e| &e.id == element_id)
                        .ok_or_else(|| invalid("unknown logical element"))?;
                    candidate.elements.remove(at);
                    for style in candidate.styles.values_mut() {
                        style.item_order.retain(|id| id != element_id);
                        style.foundation_order.retain(|id| id != element_id);
                    }
                }
                ContentOperation::CreateStyle {
                    label,
                    description,
                    local_key,
                    copy_from_style_id,
                    definitions,
                    foundation_order,
                } => {
                    if restricted.is_some() {
                        return Err(StyleWorkspaceError::OutOfScope(
                            "a singleton comment cannot create another style".into(),
                        ));
                    }
                    let id = super::store::new_id()?;
                    let key = local_key.as_ref().unwrap_or(&id);
                    if key.is_empty() || created_ids.contains_key(key) {
                        return Err(invalid("creation local key must be unique and nonempty"));
                    }
                    let mut style = if let Some(source) = copy_from_style_id {
                        if definitions.is_some() || foundation_order.is_some() {
                            return Err(invalid(
                                "copy creation cannot also replace definitions/order",
                            ));
                        }
                        candidate
                            .styles
                            .get(source)
                            .cloned()
                            .ok_or_else(|| invalid("unknown source style"))?
                    } else {
                        let definitions = definitions.as_ref().ok_or_else(|| {
                            invalid("creation requires a source or complete definitions")
                        })?;
                        if definitions.keys().collect::<BTreeSet<_>>()
                            != candidate
                                .elements
                                .iter()
                                .map(|e| &e.id)
                                .collect::<BTreeSet<_>>()
                        {
                            return Err(invalid("new style must define every logical element"));
                        }
                        ContentStyle {
                            label: label.clone(),
                            description: String::new(),
                            catalogue_key: String::new(),
                            item_order: candidate.elements.iter().map(|e| e.id.clone()).collect(),
                            foundation_order: foundation_order.clone().ok_or_else(|| {
                                invalid("complete creation requires explicit foundation order")
                            })?,
                        }
                    };
                    style.label = label.clone();
                    if let Some(description) = description {
                        style.description = description.clone();
                    }
                    style.catalogue_key = format!("style-{id}");
                    candidate.styles.insert(id.clone(), style);
                    for element in &mut candidate.elements {
                        let mut definition = if let Some(source) = copy_from_style_id {
                            element.definitions_by_style[source].clone()
                        } else {
                            StyleItem {
                                id: element.id.clone(),
                                name: element.label.clone(),
                                description: String::new(),
                                revision: 1,
                                content: definitions.as_ref().unwrap()[&element.id].clone(),
                            }
                        };
                        definition.revision = 1;
                        element.definitions_by_style.insert(id.clone(), definition);
                    }
                    created_ids.insert(key.clone(), id.clone());
                }
                ContentOperation::UpdateMetadata {
                    style_id,
                    label,
                    description,
                } => {
                    if restricted.is_some_and(|allowed| allowed != style_id) {
                        return Err(StyleWorkspaceError::OutOfScope(
                            "foreign metadata target".into(),
                        ));
                    }
                    let style = candidate
                        .styles
                        .get_mut(style_id)
                        .ok_or_else(|| invalid("unknown style"))?;
                    style.label = label.clone();
                    style.description = description.clone();
                }
                ContentOperation::UpdateExample { html } => candidate.example_html = html.clone(),
            }
        }
        // A canceling pair of exact patches is a content no-op, including revisions.
        candidate.restore_unchanged_revisions(self);
        candidate.validate()?;
        let element_ids = self
            .elements
            .iter()
            .chain(&candidate.elements)
            .filter(|element| {
                self.elements.iter().find(|e| e.id == element.id)
                    != candidate.elements.iter().find(|e| e.id == element.id)
            })
            .map(|e| e.id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let style_ids = candidate
            .styles
            .keys()
            .filter(|id| {
                self.styles.get(*id) != candidate.styles.get(*id)
                    || self.source(id).ok() != candidate.source(id).ok()
            })
            .cloned()
            .collect();
        let example_changed = self.example_html != candidate.example_html;
        Ok((
            candidate,
            ContentChanges {
                style_ids,
                element_ids,
                created_ids,
                example_changed,
            },
        ))
    }
}

impl SnapshotContent for WorkspaceContent {
    fn validate_history(&self) -> Result<(), crate::store::StoreError> {
        self.validate()
            .map_err(|error| crate::store::StoreError::Corrupt(error.to_string()))
    }
}

fn patch_item(item: &mut StyleItem, patches: &[FieldPatch]) -> Result<(), StyleWorkspaceError> {
    let mut fields: BTreeMap<&str, Vec<&FieldPatch>> = BTreeMap::new();
    for patch in patches {
        fields.entry(&patch.field).or_default().push(patch);
    }
    let mut value = serde_json::to_value(&*item).map_err(|e| invalid(e.to_string()))?;
    for (field, patches) in fields {
        let slot = if matches!(field, "name" | "description") {
            value.get_mut(field)
        } else if matches!(
            field,
            "css"
                | "html"
                | "javascript"
                | "tokens"
                | "interactive"
                | "slots"
                | "variants"
                | "dependencies"
        ) {
            value
                .get_mut("definition")
                .and_then(|definition| definition.get_mut(field))
        } else {
            None
        }
        .ok_or_else(|| invalid("field is not editable for this element kind"))?;
        let source_field = slot.is_string();
        let mut text = if source_field {
            slot.as_str().unwrap().to_owned()
        } else {
            serde_json::to_string(slot).map_err(|e| invalid(e.to_string()))?
        };
        let mut edits = Vec::new();
        for patch in &patches {
            let start = if patch.old.is_empty() {
                if !text.is_empty() || patches.len() != 1 {
                    return Err(invalid("empty old text only matches one empty field"));
                }
                0
            } else {
                let matches = text.match_indices(&patch.old).collect::<Vec<_>>();
                if matches.len() != 1 {
                    return Err(invalid("exact patch must match source exactly once"));
                }
                matches[0].0
            };
            edits.push((start, start + patch.old.len(), &patch.new));
        }
        edits.sort_by_key(|entry| entry.0);
        if edits.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(invalid("exact patches overlap"));
        }
        for (start, end, replacement) in edits.into_iter().rev() {
            text.replace_range(start..end, replacement);
        }
        *slot = if source_field {
            serde_json::Value::String(text)
        } else {
            serde_json::from_str(&text)
                .map_err(|e| invalid(format!("structured patch must preserve valid JSON: {e}")))?
        };
    }
    let mut after: StyleItem = serde_json::from_value(value)
        .map_err(|e| invalid(format!("patch changes a declared field type: {e}")))?;
    if after != *item {
        after.revision = item
            .revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
    }
    *item = after;
    Ok(())
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;
