//! Registered board selections; REQ-PAP-320 / DET-PAP-315.
use super::*;
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisterPreview {
    pub request_id: String,
    pub style_id: String,
    pub item_id: Option<String>,
    pub expected_style_revision: u64,
    pub expected_sample_revision: u64,
    pub appearance: String,
    pub viewport: Viewport,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectionEvidence {
    pub preview_id: String,
    pub frame_generation: u64,
    pub anchor_id: String,
    pub anchor_path: Vec<u32>,
    #[serde(default)]
    pub element_id: Option<String>,
    pub start_offset: u32,
    pub end_offset: u32,
    pub quoted_text: String,
    pub bounds: Bounds,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectPreview {
    pub request_id: String,
    pub evidence: SelectionEvidence,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewOrigin {
    pub selection_token: String,
    pub destination: Destination,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Destination {
    Style,
    All,
}
#[derive(Default)]
pub(super) struct Registry {
    frames: BTreeMap<String, Frame>,
    tokens: BTreeMap<String, Token>,
}
struct Frame {
    active: bool,
    w: String,
    style: String,
    revision: u64,
    sample_id: String,
    sample_revision: u64,
    appearance: String,
    preview: Value,
    request: String,
    hash: String,
    result: Value,
}
struct Token {
    w: String,
    frame: String,
    context: Value,
    used: bool,
    request: String,
    hash: String,
}
impl Registry {
    fn current<'a>(&'a self, s: &Snapshot, id: &str) -> Result<&'a Frame, StyleWorkspaceError> {
        let f = self
            .frames
            .get(id)
            .filter(|f| f.w == s.workspace.id)
            .ok_or(StyleWorkspaceError::NotFound)?;
        if !f.active {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        let draft = s.draft.as_ref().ok_or(StyleWorkspaceError::NotFound)?;
        if !draft.content.styles.contains_key(&f.style)
            || draft.revision != f.revision
            || f.sample_id != s.workspace.id
            || f.sample_revision != draft.revision
        {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        Ok(f)
    }
    pub(super) fn admit(
        &self,
        s: &Snapshot,
        origin: &PreviewOrigin,
    ) -> Result<(Vec<String>, Value), StyleWorkspaceError> {
        let t = self
            .tokens
            .get(&origin.selection_token)
            .filter(|t| t.w == s.workspace.id)
            .ok_or(StyleWorkspaceError::NotFound)?;
        if t.used {
            return Err(StyleWorkspaceError::IdempotencyConflict);
        }
        let f = self.current(s, &t.frame)?;
        if !s.workspace.comments_enabled {
            return Err(StyleWorkspaceError::OutOfScope(
                "preview comments are disabled".into(),
            ));
        }
        let ids = if origin.destination == Destination::Style {
            vec![f.style.clone()]
        } else {
            s.draft
                .as_ref()
                .ok_or(StyleWorkspaceError::NotFound)?
                .content
                .styles
                .keys()
                .cloned()
                .collect()
        };
        Ok((
            ids.clone(),
            json!({"destination":origin.destination,"styleIds":ids,"selection":t.context}),
        ))
    }
    pub(super) fn consume(&mut self, origin: &PreviewOrigin) {
        if let Some(t) = self.tokens.get_mut(&origin.selection_token) {
            t.used = true;
        }
    }
}
impl StyleWorkspaceStore {
    pub fn register_preview(
        &self,
        w: &str,
        input: RegisterPreview,
    ) -> Result<Envelope<Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace");
        let s = self.require(w)?;
        if input.item_id.is_some() {
            return Err(StyleWorkspaceError::InvalidInput(
                "board preview requires itemId null".into(),
            ));
        }
        if !["light", "dark"].contains(&input.appearance.as_str())
            || input.viewport.width == 0
            || input.viewport.height == 0
            || input.viewport.width > 16384
            || input.viewport.height > 16384
        {
            return Err(StyleWorkspaceError::InvalidInput(
                "invalid preview appearance or viewport".into(),
            ));
        }
        let draft = s.draft.as_ref().ok_or(StyleWorkspaceError::NotFound)?;
        if !draft.content.styles.contains_key(&input.style_id) {
            return Err(StyleWorkspaceError::NotFound);
        }
        if draft.revision != input.expected_style_revision
            || draft.revision != input.expected_sample_revision
        {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        let mut registry = self.previews.lock().expect("previews");
        let hash = hash_json(&input);
        if let Some((id, prior)) = registry
            .frames
            .iter()
            .find(|(_, f)| f.w == w && f.request == input.request_id)
        {
            if prior.hash != hash {
                return Err(StyleWorkspaceError::IdempotencyConflict);
            }
            registry.current(&s, id)?;
            return Ok(Envelope::ok(
                Some(input.request_id),
                s.workspace.revision,
                prior.result.clone(),
            ));
        }
        let compiled = super::super::specimen::compile(
            &draft.content.source(&input.style_id)?,
            &draft.content.example_for_style(&input.style_id)?,
        )?;
        let html = super::super::specimen::document_html(&compiled, &input.appearance);
        let id = new_id()?;
        let generation = 1u64;
        let preview = json!({"previewId":id,"workspaceId":w,"styleId":input.style_id,"itemId":null,"styleRevision":draft.revision,"sampleId":w,"sampleRevision":draft.revision,"appearance":input.appearance,"viewport":input.viewport,"offsetY":0,"frameGeneration":generation,"status":"loading","runtimeRevision":1,"lastUsableEvidenceId":null});
        let result = json!({"preview":preview,"renderRequestId":new_id()?,"html":html});
        if registry.frames.len() >= 1024 {
            return Err(StyleWorkspaceError::LimitExceeded);
        }
        for f in registry.frames.values_mut() {
            if f.w == w && f.style == input.style_id && f.appearance == input.appearance {
                f.active = false;
            }
        }
        registry.frames.insert(
            id,
            Frame {
                active: true,
                w: w.into(),
                style: input.style_id,
                revision: draft.revision,
                sample_id: w.into(),
                sample_revision: draft.revision,
                appearance: input.appearance,
                preview,
                request: input.request_id.clone(),
                hash,
                result: result.clone(),
            },
        );
        Ok(Envelope::ok(
            Some(input.request_id),
            s.workspace.revision,
            result,
        ))
    }
    pub fn select_preview(
        &self,
        w: &str,
        input: SelectPreview,
    ) -> Result<Envelope<Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace");
        let s = self.require(w)?;
        let e = &input.evidence;
        if e.anchor_path.len() > 64
            || e.anchor_path.iter().any(|i| *i > 1_000_000)
            || e.quoted_text.chars().count() > 8000
            || e.anchor_id.chars().count() > 1024
        {
            return Err(StyleWorkspaceError::LimitExceeded);
        }
        if e.start_offset > e.end_offset
            || e.end_offset > 1_000_000
            || [e.bounds.x, e.bounds.y, e.bounds.width, e.bounds.height]
                .iter()
                .any(|v| !v.is_finite())
            || e.bounds.width < 0.0
            || e.bounds.height < 0.0
        {
            return Err(StyleWorkspaceError::InvalidInput(
                "invalid selection evidence".into(),
            ));
        }
        let mut registry = self.previews.lock().expect("previews");
        let f = registry.current(&s, &e.preview_id)?;
        if e.frame_generation != 1 {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        if !s.workspace.comments_enabled {
            return Err(StyleWorkspaceError::OutOfScope(
                "preview comments are disabled".into(),
            ));
        }
        if let Some(element) = &e.element_id {
            if !s.draft.as_ref().is_some_and(|d| {
                d.content
                    .elements
                    .iter()
                    .any(|candidate| &candidate.id == element)
            }) {
                return Err(StyleWorkspaceError::OutOfScope(
                    "unknown logical element in preview selection".into(),
                ));
            }
        }
        let context = json!({"preview":f.preview,"evidence":e});
        let hash = hash_json(&input);
        if let Some((id, t)) = registry
            .tokens
            .iter()
            .find(|(_, t)| t.w == w && t.request == input.request_id)
        {
            if t.hash != hash {
                return Err(StyleWorkspaceError::IdempotencyConflict);
            }
            if t.used {
                return Err(StyleWorkspaceError::IdempotencyConflict);
            }
            return Ok(Envelope::ok(
                Some(input.request_id),
                s.workspace.revision,
                json!({"selectionToken":id,"context":t.context}),
            ));
        }
        if registry.tokens.len() >= 4096 {
            return Err(StyleWorkspaceError::LimitExceeded);
        }
        let id = new_id()?;
        registry.tokens.insert(
            id.clone(),
            Token {
                w: w.into(),
                frame: e.preview_id.clone(),
                context: context.clone(),
                used: false,
                request: input.request_id.clone(),
                hash,
            },
        );
        Ok(Envelope::ok(
            Some(input.request_id),
            s.workspace.revision,
            json!({"selectionToken":id,"context":context}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authoring::content::ConversationContentAdapter;
    use std::sync::Arc;
    fn fixture() -> (tempfile::TempDir, Arc<StyleWorkspaceStore>, Value) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(StyleWorkspaceStore::new(tmp.path()).unwrap());
        let catalogue = DesignCatalog::load(Path::new("designs")).unwrap();
        let view = store
            .open_content(&catalogue, "open".into())
            .unwrap()
            .data
            .unwrap();
        let view = store
            .content_preferences(
                view["id"].as_str().unwrap(),
                "comments".into(),
                view["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, Some(true), None, None),
            )
            .unwrap()
            .data
            .unwrap();
        (tmp, store, view)
    }
    fn registration(store: &StyleWorkspaceStore, view: &Value, appearance: &str) -> Value {
        store
            .register_preview(
                view["id"].as_str().unwrap(),
                RegisterPreview {
                    request_id: new_id().unwrap(),
                    style_id: view["styles"][0]["id"].as_str().unwrap().into(),
                    item_id: None,
                    expected_style_revision: view["revision"].as_u64().unwrap(),
                    expected_sample_revision: view["revision"].as_u64().unwrap(),
                    appearance: appearance.into(),
                    viewport: Viewport {
                        width: 700,
                        height: 500,
                    },
                },
            )
            .unwrap()
            .data
            .unwrap()
    }
    fn evidence(preview: &Value) -> SelectionEvidence {
        SelectionEvidence {
            preview_id: preview["preview"]["previewId"].as_str().unwrap().into(),
            frame_generation: 1,
            anchor_id: "title".into(),
            element_id: None,
            anchor_path: vec![0],
            start_offset: 0,
            end_offset: 5,
            quoted_text: "Title".into(),
            bounds: Bounds {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 30.0,
            },
        }
    }
    fn selected(store: &StyleWorkspaceStore, view: &Value, preview: &Value) -> Value {
        store
            .select_preview(
                view["id"].as_str().unwrap(),
                SelectPreview {
                    request_id: new_id().unwrap(),
                    evidence: evidence(preview),
                },
            )
            .unwrap()
            .data
            .unwrap()
    }
    #[test]
    fn ut_pap_580_canonical_preview_descriptor_and_single_use_grant() {
        // CONFORMANCE: REQ-PAP-320 / UT-PAP-580
        // CONFORMANCE: REQ-PAP-314 / UT-PAP-574
        // COUNTEREXAMPLE: an old style record supplies the descriptor, a singleton
        // gets all-style authority, a consumed token starts a second session, or
        // authored workspace source is serialized into implicit model context.
        for destination in [Destination::Style, Destination::All] {
            for appearance in ["light", "dark"] {
                let (_tmp, store, view) = fixture();
                let w = view["id"].as_str().unwrap();
                let revision = view["revision"].as_u64().unwrap();
                let before = store.require(w).unwrap();
                let draft = before.draft.as_ref().unwrap();
                let id = view["styles"][0]["id"].as_str().unwrap();
                let preview = registration(&store, &view, appearance);
                let token = selected(&store, &view, &preview);
                let preview_id = preview["preview"]["previewId"].as_str().unwrap();
                assert!(!preview_id.is_empty());
                assert!(!preview["renderRequestId"].as_str().unwrap().is_empty());
                assert_eq!(
                    preview["preview"],
                    json!({"previewId":preview_id,"workspaceId":w,"styleId":id,"itemId":null,"styleRevision":revision,"sampleId":w,"sampleRevision":revision,"appearance":appearance,"viewport":{"width":700,"height":500},"offsetY":0,"frameGeneration":1,"status":"loading","runtimeRevision":1,"lastUsableEvidenceId":null})
                );
                let compiled = super::super::super::specimen::compile(
                    &draft.content.source(id).unwrap(),
                    &draft.content.example_for_style(id).unwrap(),
                )
                .unwrap();
                assert_eq!(
                    preview["html"],
                    super::super::super::specimen::document_html(&compiled, appearance)
                );
                assert_eq!(
                    token["context"],
                    json!({"preview":preview["preview"],"evidence":evidence(&preview)})
                );
                let origin = PreviewOrigin {
                    selection_token: token["selectionToken"].as_str().unwrap().into(),
                    destination: destination.clone(),
                };
                let session = store
                    .begin_content_session(
                        w,
                        revision,
                        None,
                        Some(origin.clone()),
                        Arc::new(|| true),
                    )
                    .unwrap();
                let ids = if destination == Destination::Style {
                    vec![id.to_owned()]
                } else {
                    draft.content.styles.keys().cloned().collect()
                };
                let context: Value = serde_json::from_str(&session.context()).unwrap();
                assert_eq!(
                    context,
                    json!({"workspaceRevision":revision,"commentContext":{"destination":destination,"styleIds":ids,"selection":token["context"]}})
                );
                assert!(!session.context().contains("exampleHtml"));
                let restriction = if destination == Destination::Style {
                    id
                } else {
                    "all workspace styles"
                };
                assert!(session
                    .instructions()
                    .contains(&format!("Authorized write restriction: {restriction}")));
                assert_eq!(session.helper_snapshot().context(), session.context());
                assert_eq!(
                    hash_json(store.require(w).unwrap().draft.as_ref().unwrap()),
                    hash_json(draft)
                );
                drop(session);
                assert!(matches!(
                    store.begin_content_session(w, revision, None, Some(origin), Arc::new(|| true)),
                    Err(StyleWorkspaceError::IdempotencyConflict)
                ));
                assert!(store.require(w).unwrap().workspace.active_turn_id.is_none());
            }
        }
    }
    #[test]
    fn ut_pap_580_canonical_stale_foreign_disabled_and_invalid_evidence() {
        // CONFORMANCE: REQ-PAP-320 / UT-PAP-580
        // COUNTEREXAMPLE: changed content, a replacement frame, disabled comments,
        // or a foreign/restarted registry admits stale evidence and creates a lease.
        for branch in [
            "revision",
            "frame",
            "disabled",
            "workspace",
            "restart",
            "bounds",
            "generation",
            "element",
        ] {
            let (tmp, store, view) = fixture();
            let w = view["id"].as_str().unwrap();
            let revision = view["revision"].as_u64().unwrap();
            let preview = registration(&store, &view, "light");
            let mut selection = evidence(&preview);
            match branch {
                "revision" => {
                    let mut snapshot = store.require(w).unwrap();
                    snapshot.draft.as_mut().unwrap().revision += 1;
                    store.commit(snapshot).unwrap();
                }
                "frame" => {
                    registration(&store, &view, "light");
                }
                "disabled" => {
                    store
                        .content_preferences(
                            w,
                            "off".into(),
                            revision,
                            ContentPreferenceChanges::new(None, Some(false), None, None),
                        )
                        .unwrap();
                }
                "bounds" => selection.bounds.width = -1.0,
                "generation" => selection.frame_generation = 2,
                "element" => selection.element_id = Some("unknown-logical-id".into()),
                _ => {}
            }
            let input = SelectPreview {
                request_id: "invalid".into(),
                evidence: selection,
            };
            let result = if branch == "restart" {
                StyleWorkspaceStore::new(tmp.path())
                    .unwrap()
                    .select_preview(w, input)
            } else {
                store.select_preview(if branch == "workspace" { "foreign" } else { w }, input)
            };
            assert!(result.is_err(), "{branch}");
            assert!(store.require(w).unwrap().workspace.active_turn_id.is_none());
        }
    }
    #[test]
    fn ut_pap_580_canonical_element_identity_and_conflicting_origins() {
        // CONFORMANCE: REQ-PAP-320 / UT-PAP-580
        // COUNTEREXAMPLE: a valid logical identity is lost, conflicting origins
        // broaden scope, or rejecting an origin consumes its usable selection.
        let (_tmp, store, view) = fixture();
        let w = view["id"].as_str().unwrap();
        let revision = view["revision"].as_u64().unwrap();
        let preview = registration(&store, &view, "light");
        let mut e = evidence(&preview);
        e.element_id = Some(
            view["content"]["elements"][0]["id"]
                .as_str()
                .unwrap()
                .into(),
        );
        let token = store
            .select_preview(
                w,
                SelectPreview {
                    request_id: "element".into(),
                    evidence: e.clone(),
                },
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(token["context"]["evidence"], json!(e));
        let origin = PreviewOrigin {
            selection_token: token["selectionToken"].as_str().unwrap().into(),
            destination: Destination::Style,
        };
        assert!(matches!(
            store.begin_content_session(
                w,
                revision,
                Some(view["styles"][0]["id"].as_str().unwrap().into()),
                Some(origin.clone()),
                Arc::new(|| true)
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert!(store.require(w).unwrap().workspace.active_turn_id.is_none());
        let session = store
            .begin_content_session(w, revision, None, Some(origin), Arc::new(|| true))
            .unwrap();
        assert!(session.context().contains(e.element_id.as_ref().unwrap()));
    }
}
