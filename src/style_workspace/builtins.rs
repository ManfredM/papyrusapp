//! Exact shipped-source counterparts and release reconciliation,
//! REQ-PAP-325 / DET-PAP-320.
use super::content::WorkspaceContent;
use super::{ItemContent, StyleSource, StyleWorkspaceError};
use crate::designs::{DesignCatalog, StyleShipment};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const DECISION: &str = "shipped-style-source-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProvenanceStyle {
    shipped_catalogue_key: String,
    source_style_id: String,
    style_id: String,
    source_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShipmentProvenance {
    decision: String,
    shipment_generation_id: String,
    source_elements: BTreeMap<String, String>,
    example_fingerprint: String,
    styles: Vec<ProvenanceStyle>,
}

pub(crate) struct ShipmentUpdate {
    pub content: WorkspaceContent,
    pub baseline: WorkspaceContent,
    pub provenance: Value,
    pub saved_style_ids: Vec<String>,
}

fn invalid(message: impl Into<String>) -> StyleWorkspaceError {
    StyleWorkspaceError::InvalidInput(message.into())
}

fn json_hash<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).expect("serializable shipped style source");
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn normalized_source(
    content: &WorkspaceContent,
    style_id: &str,
) -> Result<StyleSource, StyleWorkspaceError> {
    let mut source = content.source(style_id)?;
    for item in &mut source.items {
        item.revision = 0;
    }
    Ok(source)
}

fn style_fingerprint(
    content: &WorkspaceContent,
    style_id: &str,
) -> Result<String, StyleWorkspaceError> {
    let style = content
        .styles
        .get(style_id)
        .ok_or_else(|| invalid("shipped style source is missing"))?;
    Ok(json_hash(&(style, normalized_source(content, style_id)?)))
}

fn shipment_source(
    catalogue: &DesignCatalog,
) -> Result<(&StyleShipment, WorkspaceContent), StyleWorkspaceError> {
    let (shipment, raw) = catalogue
        .style_shipment()
        .ok_or_else(|| invalid("the shipped catalogue has no editable style source"))?;
    let source: WorkspaceContent = serde_json::from_str(raw)
        .map_err(|error| invalid(format!("invalid shipped workspace source: {error}")))?;
    source.validate()?;
    let mapped: BTreeSet<_> = shipment
        .styles
        .iter()
        .map(|style| style.source_style_id.as_str())
        .collect();
    if mapped.len() != shipment.styles.len()
        || mapped != source.styles.keys().map(String::as_str).collect()
    {
        return Err(invalid(
            "shipped workspace source must map every style exactly once",
        ));
    }
    let catalogue_info = catalogue
        .list()
        .into_iter()
        .map(|info| (info.name.clone(), info))
        .collect::<BTreeMap<_, _>>();
    for shipped in &shipment.styles {
        let source_style = &source.styles[&shipped.source_style_id];
        let package_info = &catalogue_info[&shipped.key];
        let compiled = source.source(&shipped.source_style_id)?;
        if source_style.label != package_info.label
            || source_style.description != package_info.description
            || compiled.css()?
                != catalogue
                    .css(&shipped.key)
                    .map_err(|error| invalid(error.to_string()))?
        {
            return Err(invalid(format!(
                "shipped editable source differs from package '{}'",
                shipped.key
            )));
        }
        let components = compiled.components()?;
        let package_components = catalogue
            .components(&shipped.key)
            .map_err(|error| invalid(error.to_string()))?;
        if components.len() != package_components.len()
            || components
                .iter()
                .zip(package_components)
                .any(|(left, right)| {
                    left.name != right.name
                        || left.description != right.description
                        || left.template != right.template
                        || left.interactive != right.interactive
                })
        {
            return Err(invalid(format!(
                "shipped editable components differ from package '{}'",
                shipped.key
            )));
        }
    }
    Ok((shipment, source))
}

pub(crate) fn validate_shipment(catalogue: &DesignCatalog) -> Result<(), StyleWorkspaceError> {
    shipment_source(catalogue).map(|_| ())
}

pub(crate) fn shipped_catalogue_keys_for_local_style(
    source_provenance: &Value,
    style_id: &str,
) -> Result<BTreeSet<String>, StyleWorkspaceError> {
    let provenance: ShipmentProvenance = serde_json::from_value(source_provenance.clone())
        .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
    if provenance.decision != DECISION {
        return Err(StyleWorkspaceError::Corrupt(
            "unknown shipped style provenance".into(),
        ));
    }
    Ok(provenance
        .styles
        .into_iter()
        .filter(|style| style.style_id == style_id)
        .map(|style| style.shipped_catalogue_key)
        .collect())
}

pub(crate) fn shipped_catalogue_bindings(
    source_provenance: &Value,
) -> Result<Vec<(String, String)>, StyleWorkspaceError> {
    let provenance: ShipmentProvenance = serde_json::from_value(source_provenance.clone())
        .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
    if provenance.decision != DECISION {
        return Err(StyleWorkspaceError::Corrupt(
            "unknown shipped style provenance".into(),
        ));
    }
    Ok(provenance
        .styles
        .into_iter()
        .map(|style| (style.style_id, style.shipped_catalogue_key))
        .collect())
}

pub(crate) fn shipment_versions_for_local_styles(
    catalogue: &DesignCatalog,
    source_provenance: &Value,
) -> Result<BTreeMap<String, u32>, StyleWorkspaceError> {
    let provenance: ShipmentProvenance = serde_json::from_value(source_provenance.clone())
        .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
    let (shipment, _) = shipment_source(catalogue)?;
    if provenance.decision != DECISION
        || provenance.shipment_generation_id != shipment.generation_id
    {
        return Err(StyleWorkspaceError::Corrupt(
            "initial style provenance does not match the active shipment".into(),
        ));
    }
    let shipped_versions = shipment
        .styles
        .iter()
        .map(|style| (style.source_style_id.as_str(), style.saved_version))
        .collect::<BTreeMap<_, _>>();
    if shipped_versions.len() != provenance.styles.len() {
        return Err(StyleWorkspaceError::Corrupt(
            "initial shipment version mapping is incomplete".into(),
        ));
    }
    provenance
        .styles
        .iter()
        .map(|style| {
            let version = shipped_versions
                .get(style.source_style_id.as_str())
                .copied()
                .filter(|version| *version > 0)
                .ok_or_else(|| {
                    StyleWorkspaceError::Corrupt("initial shipment saved version is missing".into())
                })?;
            Ok((style.style_id.clone(), version))
        })
        .collect()
}

fn remap(
    source: &WorkspaceContent,
    shipment: &StyleShipment,
    style_ids: &BTreeMap<String, String>,
    element_ids: &BTreeMap<String, String>,
) -> Result<WorkspaceContent, StyleWorkspaceError> {
    let mut mapped = source.clone();
    mapped.styles.clear();
    for shipped in &shipment.styles {
        let local_id = style_ids
            .get(&shipped.source_style_id)
            .ok_or_else(|| invalid("missing local shipped-style identity"))?;
        let mut style = source.styles[&shipped.source_style_id].clone();
        style.catalogue_key = format!("style-{local_id}");
        style.item_order = style
            .item_order
            .iter()
            .map(|id| {
                element_ids
                    .get(id)
                    .cloned()
                    .ok_or_else(|| invalid("missing logical element mapping"))
            })
            .collect::<Result<_, _>>()?;
        style.foundation_order = style
            .foundation_order
            .iter()
            .map(|id| {
                element_ids
                    .get(id)
                    .cloned()
                    .ok_or_else(|| invalid("missing foundation mapping"))
            })
            .collect::<Result<_, _>>()?;
        mapped.styles.insert(local_id.clone(), style);
    }
    for element in &mut mapped.elements {
        let source_element_id = element.id.clone();
        element.id = element_ids
            .get(&source_element_id)
            .cloned()
            .ok_or_else(|| invalid("missing local logical element identity"))?;
        let definitions = std::mem::take(&mut element.definitions_by_style);
        for shipped in &shipment.styles {
            let local_style_id = &style_ids[&shipped.source_style_id];
            let mut item = definitions
                .get(&shipped.source_style_id)
                .cloned()
                .ok_or_else(|| invalid("shipped logical element lacks a style definition"))?;
            item.id = element.id.clone();
            if let ItemContent::Component(definition) | ItemContent::Graphic(definition) =
                &mut item.content
            {
                definition.dependencies = definition
                    .dependencies
                    .iter()
                    .map(|id| {
                        element_ids
                            .get(id)
                            .cloned()
                            .ok_or_else(|| invalid("missing dependency mapping"))
                    })
                    .collect::<Result<_, _>>()?;
            }
            element
                .definitions_by_style
                .insert(local_style_id.clone(), item);
        }
    }
    mapped.validate()?;
    Ok(mapped)
}

pub(crate) fn counterparts(
    catalogue: &DesignCatalog,
    _fallback_example_html: String,
) -> Result<(WorkspaceContent, Value, BTreeMap<String, u32>), StyleWorkspaceError> {
    let (shipment, source) = shipment_source(catalogue)?;
    let style_ids = shipment
        .styles
        .iter()
        .map(|style| Ok((style.source_style_id.clone(), super::store::new_id()?)))
        .collect::<Result<BTreeMap<_, _>, StyleWorkspaceError>>()?;
    let element_ids = source
        .elements
        .iter()
        .map(|element| Ok((element.id.clone(), super::store::new_id()?)))
        .collect::<Result<BTreeMap<_, _>, StyleWorkspaceError>>()?;
    let content = remap(&source, shipment, &style_ids, &element_ids)?;
    let styles = shipment
        .styles
        .iter()
        .map(|style| {
            let style_id = style_ids[&style.source_style_id].clone();
            Ok(ProvenanceStyle {
                shipped_catalogue_key: style.key.clone(),
                source_style_id: style.source_style_id.clone(),
                source_fingerprint: style_fingerprint(&content, &style_id)?,
                style_id,
            })
        })
        .collect::<Result<Vec<_>, StyleWorkspaceError>>()?;
    let provenance = ShipmentProvenance {
        decision: DECISION.into(),
        shipment_generation_id: shipment.generation_id.clone(),
        source_elements: element_ids,
        example_fingerprint: json_hash(&content.example_html),
        styles,
    };
    let versions = shipment
        .styles
        .iter()
        .map(|style| {
            if style.saved_version == 0 {
                return Err(invalid("shipped saved version must be positive"));
            }
            Ok((
                style_ids[&style.source_style_id].clone(),
                style.saved_version,
            ))
        })
        .collect::<Result<BTreeMap<_, _>, StyleWorkspaceError>>()?;
    Ok((
        content,
        serde_json::to_value(provenance)
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?,
        versions,
    ))
}

pub(crate) fn reconcile(
    content: &WorkspaceContent,
    baseline: &WorkspaceContent,
    provenance: &Value,
    catalogue: &DesignCatalog,
) -> Result<Option<ShipmentUpdate>, StyleWorkspaceError> {
    let mut provenance: ShipmentProvenance =
        match serde_json::from_value::<ShipmentProvenance>(provenance.clone()) {
            Ok(value) if value.decision == DECISION => value,
            _ => return Ok(None),
        };
    let (shipment, source) = shipment_source(catalogue)?;
    if source
        .elements
        .iter()
        .map(|element| element.id.as_str())
        .collect::<BTreeSet<_>>()
        != provenance
            .source_elements
            .keys()
            .map(String::as_str)
            .collect()
    {
        return Err(StyleWorkspaceError::DependencyConflict(
            "shipped logical element structure changed; local definitions were preserved".into(),
        ));
    }
    let style_ids = provenance
        .styles
        .iter()
        .map(|style| (style.source_style_id.clone(), style.style_id.clone()))
        .collect::<BTreeMap<_, _>>();
    if shipment
        .styles
        .iter()
        .map(|style| style.source_style_id.as_str())
        .collect::<BTreeSet<_>>()
        != style_ids.keys().map(String::as_str).collect()
    {
        return Err(StyleWorkspaceError::DependencyConflict(
            "shipped style structure changed; local definitions were preserved".into(),
        ));
    }
    let shipped = remap(&source, shipment, &style_ids, &provenance.source_elements)?;
    let mut next_content = content.clone();
    let mut next_baseline = baseline.clone();
    let mut saved_style_ids = Vec::new();
    let mut changed = false;
    for next in &mut provenance.styles {
        if !shipment.styles.iter().any(|style| {
            style.source_style_id == next.source_style_id && style.key == next.shipped_catalogue_key
        }) {
            return Err(StyleWorkspaceError::DependencyConflict(
                "shipped style mapping changed; local definitions were preserved".into(),
            ));
        }
        let desired = style_fingerprint(&shipped, &next.style_id)?;
        if desired == next.source_fingerprint {
            continue;
        }
        if !content.styles.contains_key(&next.style_id) {
            if !baseline.styles.contains_key(&next.style_id) {
                next.source_fingerprint = desired;
                changed = true;
            }
            continue;
        }
        let current_matches =
            style_fingerprint(content, &next.style_id)? == next.source_fingerprint;
        let saved = baseline.styles.contains_key(&next.style_id);
        let baseline_matches =
            !saved || style_fingerprint(baseline, &next.style_id)? == next.source_fingerprint;
        if !current_matches || !baseline_matches {
            continue;
        }
        next_content.styles.insert(
            next.style_id.clone(),
            shipped.styles[&next.style_id].clone(),
        );
        for element in &mut next_content.elements {
            let definition = shipped
                .elements
                .iter()
                .find(|candidate| candidate.id == element.id)
                .and_then(|candidate| candidate.definitions_by_style.get(&next.style_id))
                .cloned()
                .ok_or_else(|| invalid("shipped update lacks a mapped definition"))?;
            element
                .definitions_by_style
                .insert(next.style_id.clone(), definition);
        }
        if saved {
            next_baseline.styles.insert(
                next.style_id.clone(),
                shipped.styles[&next.style_id].clone(),
            );
            for element in &mut next_baseline.elements {
                let definition = shipped
                    .elements
                    .iter()
                    .find(|candidate| candidate.id == element.id)
                    .and_then(|candidate| candidate.definitions_by_style.get(&next.style_id))
                    .cloned()
                    .ok_or_else(|| invalid("shipped update lacks a saved definition"))?;
                element
                    .definitions_by_style
                    .insert(next.style_id.clone(), definition);
            }
            saved_style_ids.push(next.style_id.clone());
        }
        next.source_fingerprint = desired;
        changed = true;
    }
    if json_hash(&content.example_html) == provenance.example_fingerprint {
        let desired = json_hash(&shipped.example_html);
        if desired != provenance.example_fingerprint {
            next_content.example_html = shipped.example_html.clone();
            if json_hash(&baseline.example_html) == provenance.example_fingerprint {
                next_baseline.example_html = shipped.example_html.clone();
            }
            provenance.example_fingerprint = desired;
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    next_content.validate()?;
    next_baseline.validate()?;
    provenance.shipment_generation_id = shipment.generation_id.clone();
    Ok(Some(ShipmentUpdate {
        content: next_content,
        baseline: next_baseline,
        provenance: serde_json::to_value(provenance)
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?,
        saved_style_ids,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_585_complete_builtin_counterparts() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: a shipped package differs by one field, IDs are not
        // remapped consistently, Electric Pop is omitted, or a counterpart is incomplete.
        let catalogue = DesignCatalog::load(std::path::Path::new("designs")).unwrap();
        let (content, provenance, versions) =
            counterparts(&catalogue, "ignored fallback".into()).unwrap();
        assert_eq!(content.styles.len(), 7);
        assert_eq!(content.elements.len(), 11);
        assert_eq!(
            content
                .styles
                .values()
                .map(|style| style.label.as_str())
                .collect::<BTreeSet<_>>(),
            [
                "Arctic Current",
                "Electric Pop",
                "Midnight Gold",
                "Nordic Paper",
                "Quiet Archive",
                "Vermilion Press",
                "Violet Orbit",
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(provenance["decision"], DECISION);
        assert_eq!(provenance["styles"].as_array().unwrap().len(), 7);
        assert_eq!(versions.len(), 7);
        for (id, style) in &content.styles {
            assert_eq!(
                versions[id],
                if style.label == "Arctic Current" {
                    4
                } else {
                    3
                }
            );
        }
        for entry in provenance["styles"].as_array().unwrap() {
            let id = entry["styleId"].as_str().unwrap();
            let key = entry["shippedCatalogueKey"].as_str().unwrap();
            let style = &content.styles[id];
            assert_eq!(style.catalogue_key, format!("style-{id}"));
            assert_eq!(
                content.source(id).unwrap().css().unwrap(),
                catalogue.css(key).unwrap()
            );
            let compiled = content.source(id).unwrap().components().unwrap();
            assert_eq!(compiled.len(), 7);
            assert_eq!(
                compiled
                    .iter()
                    .map(|component| &component.name)
                    .collect::<Vec<_>>(),
                catalogue
                    .components(key)
                    .unwrap()
                    .iter()
                    .map(|component| &component.name)
                    .collect::<Vec<_>>()
            );
        }
        let (another, _, _) = counterparts(&catalogue, String::new()).unwrap();
        assert!(content
            .styles
            .keys()
            .all(|id| !another.styles.contains_key(id)));
        assert!(content
            .elements
            .iter()
            .all(|element| another.elements.iter().all(|other| other.id != element.id)));
    }

    #[test]
    fn ut_pap_585_shipment_updates_only_exact_unaltered_sources() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: a release overwrites one locally authored byte,
        // allocates a version for an unsaved style, or reapplies the same update.
        let catalogue = DesignCatalog::load(std::path::Path::new("designs")).unwrap();
        let (mut content, provenance, _) = counterparts(&catalogue, String::new()).unwrap();
        let saved_baseline = content.clone();
        let baseline = WorkspaceContent {
            example_html: content.example_html.clone(),
            ..WorkspaceContent::default()
        };
        let plain = content
            .styles
            .iter()
            .find(|(_, style)| style.label == "Nordic Paper")
            .map(|(id, _)| id.clone())
            .unwrap();
        let editorial = content
            .styles
            .iter()
            .find(|(_, style)| style.label == "Vermilion Press")
            .map(|(id, _)| id.clone())
            .unwrap();
        content.styles.get_mut(&editorial).unwrap().description = "Local Editorial".into();
        let revised = catalogue
            .revised_shipment_for_test(
                "plain",
                "Shipped Plain revision 2",
                "\n/* shipped plain revision 2 */",
            )
            .revised_shipment_for_test(
                "editorial",
                "Shipped Editorial revision 2",
                "\n/* shipped editorial revision 2 */",
            );
        let update = reconcile(&content, &baseline, &provenance, &revised)
            .unwrap()
            .expect("Plain is eligible");
        assert_eq!(
            update.content.styles[&plain].description,
            "Shipped Plain revision 2"
        );
        assert!(update
            .content
            .source(&plain)
            .unwrap()
            .css()
            .unwrap()
            .ends_with("/* shipped plain revision 2 */"));
        assert_eq!(
            update.content.styles[&editorial].description,
            "Local Editorial"
        );
        assert!(update.saved_style_ids.is_empty());
        assert!(reconcile(
            &update.content,
            &update.baseline,
            &update.provenance,
            &revised
        )
        .unwrap()
        .is_none());

        let saved_update = reconcile(&content, &saved_baseline, &provenance, &revised)
            .unwrap()
            .expect("saved Plain is eligible");
        assert_eq!(saved_update.saved_style_ids, std::slice::from_ref(&plain));
        assert_eq!(
            saved_update.content.styles[&editorial].description,
            "Local Editorial"
        );
        assert_eq!(
            saved_update.baseline.styles[&editorial],
            saved_baseline.styles[&editorial]
        );
        let mut broken = provenance.clone();
        let source_elements = broken["sourceElements"].as_object_mut().unwrap();
        let first = source_elements.keys().next().unwrap().clone();
        source_elements.remove(&first);
        assert!(matches!(
            reconcile(&saved_baseline, &saved_baseline, &broken, &revised),
            Err(StyleWorkspaceError::DependencyConflict(_))
        ));
    }

    #[test]
    fn ut_pap_597_deleted_shipment_counterpart_is_not_recreated() {
        // CONFORMANCE: REQ-PAP-331 / UT-PAP-591
        // CONFORMANCE: REQ-PAP-313 / UT-PAP-597
        // COUNTEREXAMPLE: a newer shipment recreates a deliberately deleted
        // saved style or any of its shared-element definitions.
        let catalogue = DesignCatalog::load(std::path::Path::new("designs")).unwrap();
        let (mut content, provenance, _) = counterparts(&catalogue, String::new()).unwrap();
        let plain = content
            .styles
            .iter()
            .find(|(_, style)| style.label == "Nordic Paper")
            .map(|(id, _)| id.clone())
            .unwrap();
        content.remove_style(&plain).unwrap();
        let revised = catalogue.revised_shipment_for_test(
            "plain",
            "Shipped Plain revision 2",
            "\n/* shipped plain revision 2 */",
        );
        let update = reconcile(&content, &content, &provenance, &revised)
            .unwrap()
            .expect("shipment fingerprint advances without recreating deletion");
        assert!(!update.content.styles.contains_key(&plain));
        assert!(!update.baseline.styles.contains_key(&plain));
        assert!(update.saved_style_ids.is_empty());
        assert!(update
            .content
            .elements
            .iter()
            .all(|element| !element.definitions_by_style.contains_key(&plain)));
    }
}
