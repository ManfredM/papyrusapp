//! Immutable identity-local authoring catalogue; REQ-PAP-317 / DET-PAP-312.
use super::*;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IdentityDefaultStyleOption {
    pub key: String,
    pub label: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IdentityDefaultStyleView {
    pub default_style: String,
    pub explicit: bool,
    pub styles: Vec<IdentityDefaultStyleOption>,
}

/// Read-only default-style projection from the shipped catalogue for an
/// uninitialized identity profile (zero filesystem writes).
pub fn shipped_default_style_view(shipped: &DesignCatalog) -> IdentityDefaultStyleView {
    let default_style = shipped.default_design().to_owned();
    let mut styles = shipped
        .list()
        .into_iter()
        .map(|entry| IdentityDefaultStyleOption {
            is_default: entry.name == default_style,
            key: entry.name,
            label: entry.label,
        })
        .collect::<Vec<_>>();
    styles.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.key.cmp(&right.key))
    });
    IdentityDefaultStyleView {
        default_style,
        explicit: false,
        styles,
    }
}

fn project_default_style_view(
    snapshot: &Snapshot,
    shipped: &DesignCatalog,
) -> Result<IdentityDefaultStyleView, StyleWorkspaceError> {
    let draft = snapshot
        .draft
        .as_ref()
        .ok_or(StyleWorkspaceError::NotFound)?;
    let eligible_ids: BTreeSet<&str> = draft
        .content
        .styles
        .keys()
        .filter(|id| draft.published_versions.contains_key(*id))
        .map(String::as_str)
        .collect();
    let mut entries = eligible_ids
        .iter()
        .map(|id| {
            let style = draft.baseline.styles.get(*id).ok_or_else(|| {
                StyleWorkspaceError::Corrupt("saved default style baseline is missing".into())
            })?;
            Ok((style.catalogue_key.clone(), style.label.clone()))
        })
        .collect::<Result<Vec<_>, StyleWorkspaceError>>()?;

    let (default_style, explicit) = if let Some(style_id) =
        snapshot.workspace.default_style_id.as_ref()
    {
        if !draft.published_versions.contains_key(style_id) {
            return Err(StyleWorkspaceError::Corrupt(
                "default style has no published version".into(),
            ));
        }
        let style = draft
            .baseline
            .styles
            .get(style_id)
            .filter(|_| draft.content.styles.contains_key(style_id))
            .ok_or_else(|| StyleWorkspaceError::Corrupt("default style is missing".into()))?;
        (style.catalogue_key.clone(), true)
    } else {
        let bindings =
            crate::style_workspace::builtins::shipped_catalogue_bindings(&draft.source_provenance)?;
        let shipped_default = shipped.default_design();
        let counterpart = bindings
            .into_iter()
            .find(|(local_id, shipped_key)| {
                shipped_key == shipped_default && eligible_ids.contains(local_id.as_str())
            })
            .and_then(|(local_id, _)| draft.baseline.styles.get(&local_id))
            .map(|style| style.catalogue_key.clone());
        if let Some(key) = counterpart {
            (key, false)
        } else {
            let fallback_label = shipped
                .list()
                .into_iter()
                .find(|entry| entry.name == shipped_default)
                .map(|entry| entry.label)
                .unwrap_or_else(|| shipped_default.to_owned());
            if !entries.iter().any(|(key, _)| key == shipped_default) {
                entries.push((shipped_default.to_owned(), fallback_label));
            }
            (shipped_default.to_owned(), false)
        }
    };

    let mut styles = entries
        .into_iter()
        .map(|(key, label)| IdentityDefaultStyleOption {
            is_default: key == default_style,
            key,
            label,
        })
        .collect::<Vec<_>>();
    styles.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.key.cmp(&right.key))
    });
    Ok(IdentityDefaultStyleView {
        default_style,
        explicit,
        styles,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    style_id: String,
    catalogue_key: String,
    version: u32,
    package_hash: String,
    source_hash: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    generation_id: String,
    catalogue_revision: u64,
    previous_generation_id: Option<String>,
    transaction_id: String,
    workspace_id: String,
    save_request_id: String,
    workspace_revision_before_save: u64,
    entries: Vec<Entry>,
    versions: Vec<Value>,
    deleted_ids: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pointer {
    generation_id: String,
    manifest_hash: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Package {
    label: String,
    description: String,
    css: String,
    components: Vec<crate::designs::Component>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SaveIntent {
    generation_id: String,
    previous_generation_id: Option<String>,
    transaction_id: String,
    request_id: String,
    payload_hash: String,
    catalogue_revision: u64,
    result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft_after: Option<draft::WorkspaceDraft>,
}
struct Generation {
    manifest: Manifest,
    records: BTreeMap<String, StyleRecord>,
    packages: BTreeMap<String, Package>,
}
fn bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, StyleWorkspaceError> {
    serde_json::to_vec(value).map_err(|e| StyleWorkspaceError::Corrupt(e.to_string()))
}
fn digest(value: &[u8]) -> String {
    Sha256::digest(value)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, StyleWorkspaceError> {
    serde_json::from_slice(&fs::read(path)?)
        .map_err(|e| StyleWorkspaceError::Corrupt(e.to_string()))
}
pub(super) fn safe_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}
fn package(style: &StyleRecord) -> Result<Package, StyleWorkspaceError> {
    let source = style
        .source
        .as_ref()
        .ok_or_else(|| StyleWorkspaceError::InvalidInput("missing style source".into()))?;
    Ok(Package {
        label: style.label.clone(),
        description: style.description.clone(),
        css: source.css()?,
        components: source
            .components()?
            .into_iter()
            .map(|c| crate::designs::Component {
                name: c.name,
                description: c.description,
                template: c.template,
                interactive: c.interactive,
            })
            .collect(),
    })
}
pub(super) struct CatalogueSnapshot {
    shipped: std::sync::Arc<DesignCatalog>,
    pointers: Vec<Option<Vec<u8>>>,
    catalogue: std::sync::Arc<DesignCatalog>,
}

impl StyleWorkspaceStore {
    fn published_catalogue_unlocked(
        &self,
        shipped: &DesignCatalog,
    ) -> Result<DesignCatalog, StyleWorkspaceError> {
        let mut snapshot = shipped.clone();
        if let Some(draft) = self.load_active()?.and_then(|active| active.draft) {
            snapshot.set_saved_example_html(draft.baseline.example_html);
        }
        let mut known = snapshot
            .list()
            .into_iter()
            .map(|entry| entry.name)
            .collect::<BTreeSet<_>>();
        let mut generation = self.read_generation()?;
        let mut seen = BTreeSet::new();
        while let Some(current) = generation {
            let prior = current.manifest.previous_generation_id.clone();
            for (key, package) in current.packages {
                if known.insert(key.clone()) {
                    snapshot
                        .add_published(
                            key,
                            package.label,
                            package.description,
                            package.css,
                            package.components,
                        )
                        .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
                }
            }
            generation = match prior {
                Some(id) if seen.insert(id.clone()) => Some(self.read_generation_named(&id, None)?),
                Some(_) => {
                    return Err(StyleWorkspaceError::Corrupt(
                        "catalogue generation cycle".into(),
                    ))
                }
                None => None,
            };
        }
        Ok(snapshot)
    }

    fn catalogue_root(&self) -> PathBuf {
        self.root.join("catalogue")
    }
    fn read_generation_named(
        &self,
        generation_id: &str,
        expected_manifest_hash: Option<&str>,
    ) -> Result<Generation, StyleWorkspaceError> {
        if !safe_id(generation_id) {
            return Err(StyleWorkspaceError::Corrupt(
                "invalid catalogue pointer".into(),
            ));
        }
        let dir = self
            .catalogue_root()
            .join("generations")
            .join(generation_id);
        let raw = fs::read(dir.join("manifest.json"))?;
        if expected_manifest_hash.is_some_and(|expected| digest(&raw) != expected) {
            return Err(StyleWorkspaceError::Corrupt(
                "catalogue manifest hash mismatch".into(),
            ));
        }
        let manifest: Manifest = serde_json::from_slice(&raw)
            .map_err(|e| StyleWorkspaceError::Corrupt(e.to_string()))?;
        if manifest.schema_version != 1
            || manifest.generation_id != generation_id
            || manifest
                .previous_generation_id
                .as_ref()
                .is_some_and(|id| !safe_id(id))
        {
            return Err(StyleWorkspaceError::Corrupt(
                "catalogue generation mismatch".into(),
            ));
        }
        let mut records = BTreeMap::new();
        let mut packages = BTreeMap::new();
        let mut prior = None;
        for entry in &manifest.entries {
            if !safe_id(&entry.style_id)
                || entry.version == 0
                || prior
                    .as_ref()
                    .is_some_and(|key: &String| key >= &entry.catalogue_key)
            {
                return Err(StyleWorkspaceError::Corrupt(
                    "invalid catalogue entry/order".into(),
                ));
            }
            prior = Some(entry.catalogue_key.clone());
            let source = fs::read(dir.join(format!("{}.source.json", entry.style_id)))?;
            let compiled = fs::read(dir.join(format!("{}.package.json", entry.style_id)))?;
            if digest(&source) != entry.source_hash || digest(&compiled) != entry.package_hash {
                return Err(StyleWorkspaceError::Corrupt(
                    "catalogue artifact hash mismatch".into(),
                ));
            }
            let record: StyleRecord = serde_json::from_slice(&source)
                .map_err(|e| StyleWorkspaceError::Corrupt(e.to_string()))?;
            let stored: Package = serde_json::from_slice(&compiled)
                .map_err(|e| StyleWorkspaceError::Corrupt(e.to_string()))?;
            if record.id != entry.style_id
                || record.catalogue_key != entry.catalogue_key
                || record.base_version != Some(entry.version)
                || record.ownership != "user"
                || record.dirty
                || package(&record)? != stored
            {
                return Err(StyleWorkspaceError::Corrupt(
                    "catalogue source/package mismatch".into(),
                ));
            }
            if records.insert(entry.style_id.clone(), record).is_some() {
                return Err(StyleWorkspaceError::Corrupt(
                    "duplicate catalogue style".into(),
                ));
            }
            packages.insert(entry.catalogue_key.clone(), stored);
        }
        Ok(Generation {
            manifest,
            records,
            packages,
        })
    }
    fn read_generation(&self) -> Result<Option<Generation>, StyleWorkspaceError> {
        let root = self.catalogue_root();
        if !root.join("CURRENT").exists() {
            return Ok(None);
        }
        let pointer: Pointer = read_json(&root.join("CURRENT"))?;
        self.read_generation_named(&pointer.generation_id, Some(&pointer.manifest_hash))
            .map(Some)
    }
    pub(super) fn catalogue_revision(&self) -> Result<u64, StyleWorkspaceError> {
        Ok(self
            .read_generation()?
            .map(|g| g.manifest.catalogue_revision)
            .unwrap_or(0))
    }
    fn catalogue_pointers(&self) -> Result<Vec<Option<Vec<u8>>>, StyleWorkspaceError> {
        fn optional(path: &Path) -> Result<Option<Vec<u8>>, StyleWorkspaceError> {
            match fs::read(path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            }
        }
        let active = optional(&self.root.join("ACTIVE"))?;
        let current = if let Some(bytes) = &active {
            let id = std::str::from_utf8(bytes)
                .map_err(|_| StyleWorkspaceError::Corrupt("invalid ACTIVE pointer".into()))?
                .trim();
            if !safe_id(id) {
                return Err(StyleWorkspaceError::Corrupt(
                    "invalid ACTIVE pointer".into(),
                ));
            }
            optional(&self.root.join(id).join("CURRENT"))?
        } else {
            None
        };
        Ok(vec![
            optional(&self.catalogue_root().join("CURRENT"))?,
            active,
            current,
        ])
    }

    pub fn published_catalogue_snapshot(
        &self,
        shipped: &std::sync::Arc<DesignCatalog>,
    ) -> Result<std::sync::Arc<DesignCatalog>, StyleWorkspaceError> {
        // REQ-PAP-346 / DET-PAP-341: requests read only bounded authority
        // pointers; unchanged operations share the immutable resolved catalogue.
        let _guard = self.lock.lock().expect("workspace catalogue");
        let pointers = self.catalogue_pointers()?;
        let mut cached = self.catalogue_snapshot.lock().expect("catalogue snapshot");
        if let Some(prior) = cached.as_ref() {
            if std::sync::Arc::ptr_eq(&prior.shipped, shipped) && prior.pointers == pointers {
                return Ok(prior.catalogue.clone());
            }
        }
        let catalogue = std::sync::Arc::new(self.published_catalogue_unlocked(shipped)?);
        *cached = Some(CatalogueSnapshot {
            shipped: shipped.clone(),
            pointers: self.catalogue_pointers()?,
            catalogue: catalogue.clone(),
        });
        Ok(catalogue)
    }

    pub fn published_catalogue(
        &self,
        shipped: &DesignCatalog,
    ) -> Result<DesignCatalog, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace catalogue");
        self.published_catalogue_unlocked(shipped)
    }

    /// Resolve the identity's explicit saved default without exposing draft bytes.
    /// REQ-PAP-313 / DET-PAP-308.
    pub(crate) fn default_design_key(
        &self,
        catalogue: &DesignCatalog,
    ) -> Result<String, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace default design");
        let Some(snapshot) = self.load_active()? else {
            return Ok(catalogue.default_design().to_owned());
        };
        let Some(style_id) = snapshot.workspace.default_style_id.as_ref() else {
            return Ok(catalogue.default_design().to_owned());
        };
        let draft = snapshot
            .draft
            .as_ref()
            .ok_or(StyleWorkspaceError::NotFound)?;
        if !draft.published_versions.contains_key(style_id) {
            return Err(StyleWorkspaceError::Corrupt(
                "default style has no published version".into(),
            ));
        }
        let key = draft
            .content
            .styles
            .get(style_id)
            .ok_or_else(|| StyleWorkspaceError::Corrupt("default style is missing".into()))?
            .catalogue_key
            .clone();
        catalogue
            .css(&key)
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
        Ok(key)
    }

    /// Read the identity's saved styles and effective default style without mutating disk.
    /// REQ-PAP-396 / REQ-PAP-313 / DET-PAP-308 (issue #2326).
    pub fn default_style_view(
        &self,
        shipped: &DesignCatalog,
    ) -> Result<IdentityDefaultStyleView, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace default style view");
        let Some(snapshot) = self.load_active()? else {
            return Ok(shipped_default_style_view(shipped));
        };
        project_default_style_view(&snapshot, shipped)
    }

    /// Select an identity's default style by catalogue key (local or shipped alias),
    /// initializing the canonical workspace once if needed.
    /// REQ-PAP-396 / REQ-PAP-313 / DET-PAP-308 (issue #2326).
    pub fn set_default_style_by_key(
        &self,
        shipped: &DesignCatalog,
        style_key: &str,
    ) -> Result<IdentityDefaultStyleView, StyleWorkspaceError> {
        let style_key = style_key.trim();
        if style_key.is_empty() {
            return Err(StyleWorkspaceError::InvalidInput(
                "style key is required".into(),
            ));
        }
        let _guard = self.lock.lock().expect("workspace set default style");
        let mut snapshot = match self.load_active()? {
            Some(snapshot) => snapshot,
            None => {
                if !shipped.list().iter().any(|entry| entry.name == style_key) {
                    return Err(StyleWorkspaceError::InvalidInput("unknown style".into()));
                }
                self.open_content_unlocked(shipped, None)?
            }
        };
        if snapshot.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        let draft = snapshot
            .draft
            .as_ref()
            .ok_or(StyleWorkspaceError::NotFound)?;
        let eligible_ids: BTreeSet<&str> = draft
            .content
            .styles
            .keys()
            .filter(|id| draft.published_versions.contains_key(*id))
            .map(String::as_str)
            .collect();
        let shipped_bindings =
            crate::style_workspace::builtins::shipped_catalogue_bindings(&draft.source_provenance)?;
        let target_id = eligible_ids
            .iter()
            .copied()
            .find(|id| {
                draft
                    .baseline
                    .styles
                    .get(*id)
                    .is_some_and(|style| style.catalogue_key == style_key)
            })
            .or_else(|| {
                shipped_bindings
                    .iter()
                    .find(|(local_id, shipped_key)| {
                        shipped_key == style_key && eligible_ids.contains(local_id.as_str())
                    })
                    .map(|(local_id, _)| local_id.as_str())
            })
            .map(str::to_owned);
        let Some(target_id) = target_id else {
            if style_key == shipped.default_design()
                && snapshot.workspace.default_style_id.is_none()
            {
                return project_default_style_view(&snapshot, shipped);
            }
            return Err(StyleWorkspaceError::InvalidInput(
                "unknown or unsaved style".into(),
            ));
        };
        let mut default_keys =
            crate::style_workspace::builtins::shipped_catalogue_keys_for_local_style(
                &draft.source_provenance,
                &target_id,
            )?;
        if let Some(style) = draft.baseline.styles.get(&target_id) {
            default_keys.insert(style.catalogue_key.clone());
        }
        let already_default = snapshot.workspace.default_style_id.as_deref() == Some(&target_id)
            && default_keys.iter().all(|key| {
                !snapshot
                    .workspace
                    .picker_excluded_catalogue_keys
                    .contains(key)
            });
        if already_default {
            return project_default_style_view(&snapshot, shipped);
        }
        snapshot.workspace.default_style_id = Some(target_id);
        for key in default_keys {
            snapshot
                .workspace
                .picker_excluded_catalogue_keys
                .remove(&key);
        }
        self.commit(snapshot.clone())?;
        project_default_style_view(&snapshot, shipped)
    }

    pub fn picker_catalogue(&self, shipped: &DesignCatalog) -> Result<Value, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace picker catalogue");
        let active = self.load_active()?;
        let catalogue = self.published_catalogue_unlocked(shipped)?;
        let mut excluded = active
            .as_ref()
            .map(|snapshot| snapshot.workspace.picker_excluded_catalogue_keys.clone())
            .unwrap_or_default();
        let mut aliases = BTreeMap::new();
        if let Some(snapshot) = &active {
            if let Some(draft) = &snapshot.draft {
                for (style_id, shipped_key) in
                    crate::style_workspace::builtins::shipped_catalogue_bindings(
                        &draft.source_provenance,
                    )?
                {
                    if let Some(style) = draft.content.styles.get(&style_id) {
                        if draft.published_versions.contains_key(&style_id) {
                            aliases.insert(shipped_key, style.catalogue_key.clone());
                        }
                    } else {
                        excluded.insert(format!("style-{style_id}"));
                        excluded.insert(shipped_key);
                    }
                }
                for (style_id, style) in &draft.baseline.styles {
                    if !draft.content.styles.contains_key(style_id) {
                        excluded.insert(style.catalogue_key.clone());
                    }
                }
            }
        }
        if let Some(generation) = self.read_generation()? {
            for style_id in &generation.manifest.deleted_ids {
                if let Some(record) = generation.records.get(style_id) {
                    excluded.insert(record.catalogue_key.clone());
                }
            }
            let mut prior = generation.manifest.previous_generation_id;
            let mut seen = BTreeSet::new();
            let live = shipped
                .list()
                .into_iter()
                .map(|entry| entry.name)
                .chain(generation.packages.keys().cloned())
                .collect::<BTreeSet<_>>();
            while let Some(generation_id) = prior {
                if !seen.insert(generation_id.clone()) {
                    return Err(StyleWorkspaceError::Corrupt(
                        "catalogue generation cycle".into(),
                    ));
                }
                let historical = self.read_generation_named(&generation_id, None)?;
                prior = historical.manifest.previous_generation_id.clone();
                for key in historical.packages.keys() {
                    if !live.contains(key) {
                        excluded.insert(key.clone());
                    }
                }
            }
        }
        let mut entries = serde_json::to_value(catalogue.list())
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
        for entry in entries.as_array_mut().ok_or_else(|| {
            StyleWorkspaceError::Corrupt("design catalogue projection is not an array".into())
        })? {
            let key = entry["name"]
                .as_str()
                .ok_or_else(|| {
                    StyleWorkspaceError::Corrupt("design catalogue entry lacks a name".into())
                })?
                .to_owned();
            entry["listed"] = json!(!excluded.contains(&key));
            if let Some(owner) = aliases.get(&key) {
                entry["aliasFor"] = json!(owner);
            }
        }
        Ok(entries)
    }
    fn stage_generation(
        &self,
        manifest: &Manifest,
        records: &BTreeMap<String, StyleRecord>,
    ) -> Result<(), StyleWorkspaceError> {
        let root = self.catalogue_root();
        let generations = root.join("generations");
        fs::create_dir_all(&generations)?;
        let dir = generations.join(&manifest.generation_id);
        fs::create_dir(&dir)?;
        for entry in &manifest.entries {
            let record = &records[&entry.style_id];
            for (suffix, data) in [
                ("source", bytes(record)?),
                ("package", bytes(&package(record)?)?),
            ] {
                let path = dir.join(format!("{}.{}.json", entry.style_id, suffix));
                let mut f = OpenOptions::new().create_new(true).write(true).open(path)?;
                f.write_all(&data)?;
                f.sync_all()?;
            }
        }
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(dir.join("manifest.json"))?;
        f.write_all(&bytes(manifest)?)?;
        f.sync_all()?;
        sync_dir(&dir)?;
        sync_dir(&generations)?;
        sync_dir(&root)?;
        sync_dir(&self.root)?;
        Ok(())
    }
    fn advance_snapshot(&self, mut s: Snapshot) -> Result<Snapshot, StyleWorkspaceError> {
        self.commit(s.clone())?;
        s.sequence += 1;
        s.prior_sequence = (s.sequence > 1).then_some(s.sequence - 1);
        s.checksum = checksum_of(&s);
        Ok(s)
    }
    fn finish_publication(
        &self,
        mut s: Snapshot,
        intent: SaveIntent,
    ) -> Result<Snapshot, StyleWorkspaceError> {
        let draft = intent.draft_after.ok_or_else(|| {
            StyleWorkspaceError::Corrupt("publication lacks canonical draft".into())
        })?;
        draft.validate()?;
        s.workspace.revision = draft.revision;
        s.draft = Some(draft);
        s.workspace.catalogue_revision = intent.catalogue_revision;
        s.save_intent = None;
        let result = Envelope::ok(
            Some(intent.request_id.clone()),
            s.workspace.revision,
            intent.result,
        );
        json_store(&mut s, intent.request_id, intent.payload_hash, result);
        self.advance_snapshot(s)
    }
    pub(super) fn reconcile_publication(
        &self,
        mut s: Snapshot,
    ) -> Result<Snapshot, StyleWorkspaceError> {
        let Some(intent) = s.save_intent.clone() else {
            return Ok(s);
        };
        let generation = self.read_generation()?;
        if generation.as_ref().is_some_and(|g| {
            g.manifest.generation_id == intent.generation_id
                && g.manifest.transaction_id == intent.transaction_id
        }) {
            return self.finish_publication(s, intent);
        }
        if generation.as_ref().map(|g| &g.manifest.generation_id)
            == intent.previous_generation_id.as_ref()
        {
            s.save_intent = None;
            return self.advance_snapshot(s);
        }
        Err(StyleWorkspaceError::Corrupt(
            "catalogue changed during an interrupted save; recovery required".into(),
        ))
    }

    /// REQ-PAP-325 / DET-PAP-320: the reviewed shipment enters a fresh
    /// identity as one clean, immutable, identity-local catalogue generation.
    pub(super) fn admit_initial_shipment(
        &self,
        mut s: Snapshot,
        shipped: &DesignCatalog,
    ) -> Result<Snapshot, StyleWorkspaceError> {
        let draft = s.draft.as_ref().ok_or(StyleWorkspaceError::NotFound)?;
        if !draft.published_versions.is_empty() {
            return Ok(s);
        }
        if self.read_generation()?.is_some() || s.workspace.catalogue_revision != 0 {
            return Err(StyleWorkspaceError::Corrupt(
                "unpublished shipped workspace conflicts with the local catalogue".into(),
            ));
        }
        let versions = crate::style_workspace::builtins::shipment_versions_for_local_styles(
            shipped,
            &draft.source_provenance,
        )?;
        if versions.len() != draft.content.styles.len()
            || versions.keys().ne(draft.content.styles.keys())
            || !draft.baseline.styles.is_empty()
            || !draft.baseline.elements.is_empty()
            || draft.baseline.example_html != draft.content.example_html
            || draft.changed_styles().len() != draft.content.styles.len()
            || !draft.history.entries.is_empty()
        {
            return Err(StyleWorkspaceError::Corrupt(
                "initial shipped workspace is not an exact unpublished counterpart set".into(),
            ));
        }
        let workspace_revision_before_save = draft.revision;
        let mut acknowledged = draft.clone();
        acknowledged.acknowledge_save(versions.clone())?;
        let mut records = BTreeMap::new();
        for (id, version) in &versions {
            let style = &acknowledged.content.styles[id];
            if style.catalogue_key != format!("style-{id}") {
                return Err(StyleWorkspaceError::Corrupt(
                    "initial counterpart has a non-local catalogue key".into(),
                ));
            }
            let source = acknowledged.content.source(id)?;
            let record = StyleRecord {
                source_hash: hash_json(&source),
                item_count: source
                    .items
                    .len()
                    .try_into()
                    .map_err(|_| StyleWorkspaceError::LimitExceeded)?,
                source: Some(source),
                id: id.clone(),
                catalogue_key: style.catalogue_key.clone(),
                label: style.label.clone(),
                description: style.description.clone(),
                ownership: "user".into(),
                base_version: Some(*version),
                revision: acknowledged.revision,
                dirty: false,
            };
            package(&record)?;
            records.insert(id.clone(), record);
        }
        let mut entries = records
            .values()
            .map(|record| {
                Ok(Entry {
                    style_id: record.id.clone(),
                    catalogue_key: record.catalogue_key.clone(),
                    version: record.base_version.ok_or_else(|| {
                        StyleWorkspaceError::Corrupt("published version missing".into())
                    })?,
                    source_hash: digest(&bytes(record)?),
                    package_hash: digest(&bytes(&package(record)?)?),
                })
            })
            .collect::<Result<Vec<_>, StyleWorkspaceError>>()?;
        entries.sort_by(|left, right| left.catalogue_key.cmp(&right.catalogue_key));
        let version_results = versions
            .iter()
            .map(|(style_id, version)| json!({"styleId":style_id,"version":version}))
            .collect::<Vec<_>>();
        let request = format!(
            "shipment-initial:{}",
            shipped
                .style_shipment()
                .map(|(shipment, _)| shipment.generation_id.as_str())
                .unwrap_or("unknown")
        );
        let transaction_id = new_id()?;
        let manifest = Manifest {
            schema_version: 1,
            generation_id: new_id()?,
            catalogue_revision: 1,
            previous_generation_id: None,
            transaction_id: transaction_id.clone(),
            workspace_id: s.workspace.id.clone(),
            save_request_id: request.clone(),
            workspace_revision_before_save,
            entries,
            versions: version_results.clone(),
            deleted_ids: Vec::new(),
        };
        self.stage_generation(&manifest, &records)?;
        let intent = SaveIntent {
            generation_id: manifest.generation_id.clone(),
            previous_generation_id: None,
            transaction_id,
            request_id: request.clone(),
            payload_hash: hash_json(&json!({"action":"initialShipment","versions":versions})),
            catalogue_revision: 1,
            result: json!({"catalogueRevision":1,"versions":version_results,"deletedIds":[]}),
            draft_after: Some(acknowledged),
        };
        s.save_intent = Some(intent.clone());
        s = self.advance_snapshot(s)?;
        self.publication_checkpoint(1)?;
        let root = self.catalogue_root();
        let pointer = Pointer {
            generation_id: manifest.generation_id.clone(),
            manifest_hash: digest(&bytes(&manifest)?),
        };
        write_atomic(
            &root.join("CURRENT.tmp"),
            &root.join("CURRENT"),
            &bytes(&pointer)?,
        )?;
        sync_dir(&root)?;
        self.publication_checkpoint(2)?;
        self.finish_publication(s, intent)
    }
    fn publication_checkpoint(&self, point: u8) -> Result<(), StyleWorkspaceError> {
        #[cfg(test)]
        if self
            .publication_fault
            .compare_exchange(
                point,
                0,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
        {
            return Err(StyleWorkspaceError::Io(io::Error::other(
                "publication interrupted",
            )));
        }
        let _ = point;
        Ok(())
    }
    /// REQ-PAP-325 / DET-PAP-320: admit a newer shipped source only for
    /// counterparts that still equal their recorded prior shipment.
    pub(super) fn reconcile_shipment(
        &self,
        mut s: Snapshot,
        shipped: &DesignCatalog,
    ) -> Result<Snapshot, StyleWorkspaceError> {
        if s.workspace.active_turn_id.is_some() {
            return Ok(s);
        }
        let draft = s.draft.as_ref().ok_or(StyleWorkspaceError::NotFound)?;
        let workspace_revision_before_save = draft.revision;
        let Some(update) = crate::style_workspace::builtins::reconcile(
            &draft.content,
            &draft.baseline,
            &draft.source_provenance,
            shipped,
        )?
        else {
            return Ok(s);
        };
        let mut acknowledged = draft.clone();
        let mut published_versions = draft.published_versions.clone();
        let mut versions = Vec::new();
        for id in &update.saved_style_ids {
            let version = published_versions
                .get(id)
                .copied()
                .ok_or_else(|| {
                    StyleWorkspaceError::Corrupt(
                        "saved shipped counterpart lacks a published version".into(),
                    )
                })?
                .checked_add(1)
                .ok_or(StyleWorkspaceError::LimitExceeded)?;
            published_versions.insert(id.clone(), version);
            versions.push(json!({"styleId":id,"version":version}));
        }
        acknowledged.acknowledge_shipment(
            update.content,
            update.baseline,
            published_versions,
            update.provenance,
        )?;
        s.workspace.revision = acknowledged.revision;
        s.draft = Some(acknowledged.clone());
        if update.saved_style_ids.is_empty() {
            self.commit(s.clone())?;
            return Ok(s);
        }

        let previous = self.read_generation()?.ok_or_else(|| {
            StyleWorkspaceError::Corrupt(
                "saved shipped counterpart has no catalogue generation".into(),
            )
        })?;
        if previous.manifest.catalogue_revision != s.workspace.catalogue_revision {
            return Err(StyleWorkspaceError::Corrupt(
                "workspace and catalogue revisions differ during shipment update".into(),
            ));
        }
        let prior_id = Some(previous.manifest.generation_id.clone());
        let deleted_ids = previous.manifest.deleted_ids.clone();
        let mut records = previous.records;
        for id in &update.saved_style_ids {
            let style = &acknowledged.content.styles[id];
            let source = acknowledged.content.source(id)?;
            let record = StyleRecord {
                source_hash: hash_json(&source),
                item_count: source
                    .items
                    .len()
                    .try_into()
                    .map_err(|_| StyleWorkspaceError::LimitExceeded)?,
                source: Some(source),
                id: id.clone(),
                catalogue_key: style.catalogue_key.clone(),
                label: style.label.clone(),
                description: style.description.clone(),
                ownership: "user".into(),
                base_version: Some(acknowledged.published_versions[id]),
                revision: acknowledged.revision,
                dirty: false,
            };
            package(&record)?;
            records.insert(id.clone(), record);
        }
        let mut entries = records
            .values()
            .map(|record| {
                Ok(Entry {
                    style_id: record.id.clone(),
                    catalogue_key: record.catalogue_key.clone(),
                    version: record.base_version.ok_or_else(|| {
                        StyleWorkspaceError::Corrupt("published version missing".into())
                    })?,
                    source_hash: digest(&bytes(record)?),
                    package_hash: digest(&bytes(&package(record)?)?),
                })
            })
            .collect::<Result<Vec<_>, StyleWorkspaceError>>()?;
        entries.sort_by(|left, right| left.catalogue_key.cmp(&right.catalogue_key));
        let catalogue_revision = s
            .workspace
            .catalogue_revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        let request = format!(
            "shipment:{}",
            shipped
                .style_shipment()
                .map(|(shipment, _)| shipment.generation_id.as_str())
                .unwrap_or("unknown")
        );
        let transaction_id = new_id()?;
        let manifest = Manifest {
            schema_version: 1,
            generation_id: new_id()?,
            catalogue_revision,
            previous_generation_id: prior_id.clone(),
            transaction_id: transaction_id.clone(),
            workspace_id: s.workspace.id.clone(),
            save_request_id: request.clone(),
            workspace_revision_before_save,
            entries,
            versions: versions.clone(),
            deleted_ids,
        };
        self.stage_generation(&manifest, &records)?;
        let intent = SaveIntent {
            generation_id: manifest.generation_id.clone(),
            previous_generation_id: prior_id,
            transaction_id,
            request_id: request.clone(),
            payload_hash: hash_json(&json!({"action":"shipmentUpdate","versions":versions})),
            catalogue_revision,
            result: json!({"catalogueRevision":catalogue_revision,"versions":versions,"deletedIds":[]}),
            draft_after: Some(acknowledged),
        };
        s.save_intent = Some(intent.clone());
        s = self.advance_snapshot(s)?;
        self.publication_checkpoint(1)?;
        let root = self.catalogue_root();
        let pointer = Pointer {
            generation_id: manifest.generation_id.clone(),
            manifest_hash: digest(&bytes(&manifest)?),
        };
        write_atomic(
            &root.join("CURRENT.tmp"),
            &root.join("CURRENT"),
            &bytes(&pointer)?,
        )?;
        sync_dir(&root)?;
        self.publication_checkpoint(2)?;
        self.finish_publication(s, intent)
    }
    /// REQ-PAP-317 / DET-PAP-312: publish only compiler projections of the
    /// canonical aggregate. These records are immutable catalogue artifacts,
    /// never another editable source of truth.
    pub(crate) fn save_content(
        &self,
        w: &str,
        request: String,
        revision: u64,
        expected_versions: BTreeMap<String, u32>,
        expected_catalogue: u64,
    ) -> Result<Envelope<Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace catalogue");
        let mut s = self.require(w)?;
        let hash = hash_json(&json!({"action":"saveContent","revision":revision,
      "publishedVersions":expected_versions,"catalogueRevision":expected_catalogue}));
        if let Some(prior) = json_replay(&s, &request, &hash)? {
            return Ok(prior);
        }
        if s.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        let draft = s.draft.as_ref().ok_or_else(|| {
            StyleWorkspaceError::InvalidInput("shared content not admitted".into())
        })?;
        draft.validate()?;
        if draft.revision != revision
            || s.workspace.catalogue_revision != expected_catalogue
            || draft.published_versions != expected_versions
            || self.catalogue_revision()? != expected_catalogue
        {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        let dirty = draft.changed_styles();
        let deleted = draft
            .baseline
            .styles
            .keys()
            .filter(|id| !draft.content.styles.contains_key(*id))
            .cloned()
            .collect::<Vec<_>>();
        let mut acknowledged = draft.clone();
        let mut published_versions = draft.published_versions.clone();
        if dirty.is_empty() && deleted.is_empty() {
            acknowledged.acknowledge_save(published_versions)?;
            s.workspace.revision = acknowledged.revision;
            s.draft = Some(acknowledged);
            let result = Envelope::ok(
                Some(request.clone()),
                s.workspace.revision,
                json!({"catalogueRevision":expected_catalogue,"versions":[],"deletedIds":[]}),
            );
            json_store(&mut s, request, hash, result.clone());
            self.commit(s)?;
            return Ok(result);
        }
        let previous = self.read_generation()?;
        let prior_id = previous.as_ref().map(|g| g.manifest.generation_id.clone());
        let mut deleted_ids = previous
            .as_ref()
            .map(|generation| generation.manifest.deleted_ids.clone())
            .unwrap_or_default();
        let mut records = previous.map(|g| g.records).unwrap_or_default();
        for id in &deleted {
            published_versions.remove(id);
            if !deleted_ids.contains(id) {
                deleted_ids.push(id.clone());
            }
        }
        deleted_ids.sort();
        for id in &deleted_ids {
            records.remove(id);
        }
        let mut versions = Vec::new();
        for id in dirty {
            if !safe_id(&id) {
                return Err(StyleWorkspaceError::InvalidInput(
                    "invalid style identity".into(),
                ));
            }
            let style = &draft.content.styles[&id];
            if style.catalogue_key != format!("style-{id}") {
                return Err(StyleWorkspaceError::InvalidInput(
                    "editable style requires an identity-local catalogue key".into(),
                ));
            }
            let version = published_versions
                .get(&id)
                .copied()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(StyleWorkspaceError::LimitExceeded)?;
            let source = draft.content.source(&id)?;
            let record = StyleRecord {
                source_hash: hash_json(&source),
                item_count: source
                    .items
                    .len()
                    .try_into()
                    .map_err(|_| StyleWorkspaceError::LimitExceeded)?,
                source: Some(source),
                id: id.clone(),
                catalogue_key: style.catalogue_key.clone(),
                label: style.label.clone(),
                description: style.description.clone(),
                ownership: "user".into(),
                base_version: Some(version),
                revision: draft.revision,
                dirty: false,
            };
            package(&record)?;
            versions.push(json!({"styleId":id,"version":version}));
            published_versions.insert(id.clone(), version);
            records.insert(id, record);
        }
        acknowledged.acknowledge_save(published_versions)?;
        let mut entries = records
            .values()
            .map(|r| {
                Ok(Entry {
                    style_id: r.id.clone(),
                    catalogue_key: r.catalogue_key.clone(),
                    version: r.base_version.ok_or_else(|| {
                        StyleWorkspaceError::Corrupt("published version missing".into())
                    })?,
                    source_hash: digest(&bytes(r)?),
                    package_hash: digest(&bytes(&package(r)?)?),
                })
            })
            .collect::<Result<Vec<_>, StyleWorkspaceError>>()?;
        entries.sort_by(|a, b| a.catalogue_key.cmp(&b.catalogue_key));
        let catalogue_revision = expected_catalogue
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        let manifest = Manifest {
            schema_version: 1,
            generation_id: new_id()?,
            catalogue_revision,
            previous_generation_id: prior_id.clone(),
            transaction_id: new_id()?,
            workspace_id: w.into(),
            save_request_id: request.clone(),
            workspace_revision_before_save: revision,
            entries,
            versions: versions.clone(),
            deleted_ids,
        };
        self.stage_generation(&manifest, &records)?;
        let intent = SaveIntent {
            generation_id: manifest.generation_id.clone(),
            previous_generation_id: prior_id,
            transaction_id: manifest.transaction_id.clone(),
            request_id: request.clone(),
            payload_hash: hash,
            catalogue_revision,
            result: json!({"catalogueRevision":catalogue_revision,"versions":versions,"deletedIds":deleted}),
            draft_after: Some(acknowledged),
        };
        s.save_intent = Some(intent.clone());
        s = self.advance_snapshot(s)?;
        self.publication_checkpoint(1)?;
        let root = self.catalogue_root();
        let pointer = Pointer {
            generation_id: manifest.generation_id.clone(),
            manifest_hash: digest(&bytes(&manifest)?),
        };
        write_atomic(
            &root.join("CURRENT.tmp"),
            &root.join("CURRENT"),
            &bytes(&pointer)?,
        )?;
        sync_dir(&root)?;
        self.publication_checkpoint(2)?;
        let completed = self.finish_publication(s, intent)?;
        Ok(completed.json_results[&request].envelope.clone())
    }

    /// REQ-PAP-325 / DET-PAP-312 (issue #2301): Atomically create or update a custom
    /// identity-local style across all logical elements and publish it into the
    /// active profile catalogue without modifying shipped counterparts.
    pub fn upsert_published_style(
        &self,
        shipped: &DesignCatalog,
        label: &str,
        description: &str,
        definitions_by_element_name: BTreeMap<String, crate::style_workspace::ItemContent>,
        foundation_names: Vec<String>,
    ) -> Result<String, StyleWorkspaceError> {
        use crate::style_workspace::content::{
            AllTarget, ContentEdit, ContentOperation, ContentTarget, FieldPatch, StyleTargets,
        };
        use crate::style_workspace::ItemContent;
        let clean_label = label.trim();
        if clean_label.is_empty() {
            return Err(StyleWorkspaceError::InvalidInput(
                "style label must not be empty".into(),
            ));
        }

        let open_req = format!("upsert-open-{}", new_id()?);
        let opened = self.open_content_with_default(shipped, open_req, None)?;
        let workspace_id = opened
            .data
            .as_ref()
            .and_then(|d| d["id"].as_str())
            .ok_or_else(|| StyleWorkspaceError::Corrupt("missing workspace id".into()))?
            .to_owned();

        let (style_id, changed) = {
            let _guard = self.lock.lock().expect("workspace upsert");
            let mut s = self.require(&workspace_id)?;
            if s.workspace.active_turn_id.is_some() {
                return Err(StyleWorkspaceError::Busy);
            }
            let draft = s
                .draft
                .as_ref()
                .ok_or_else(|| {
                    StyleWorkspaceError::InvalidInput("shared content not admitted".into())
                })?
                .clone();
            draft.validate()?;

            let mut name_to_id = BTreeMap::new();
            for elem in &draft.content.elements {
                name_to_id.insert(elem.label.clone(), elem.id.clone());
                if let Some(first_def) = elem.definitions_by_style.values().next() {
                    name_to_id
                        .entry(first_def.name.clone())
                        .or_insert_with(|| elem.id.clone());
                }
            }

            let mut definitions_by_id = BTreeMap::new();
            for (name, content) in definitions_by_element_name {
                let Some(elem_id) = name_to_id.get(&name).cloned() else {
                    return Err(StyleWorkspaceError::InvalidInput(format!(
                        "unknown logical style element '{name}'"
                    )));
                };
                if definitions_by_id.insert(elem_id, content).is_some() {
                    return Err(StyleWorkspaceError::InvalidInput(format!(
                        "duplicate logical style element '{name}'"
                    )));
                }
            }

            if definitions_by_id.len() != draft.content.elements.len()
                || !draft
                    .content
                    .elements
                    .iter()
                    .all(|elem| definitions_by_id.contains_key(&elem.id))
            {
                return Err(StyleWorkspaceError::InvalidInput(
                    "upsert must supply complete definitions for every logical element".into(),
                ));
            }

            let mut foundation_order = Vec::with_capacity(foundation_names.len());
            for name in &foundation_names {
                let Some(elem_id) = name_to_id.get(name).cloned() else {
                    return Err(StyleWorkspaceError::InvalidInput(format!(
                        "unknown foundation element '{name}'"
                    )));
                };
                foundation_order.push(elem_id);
            }

            let existing_id = draft
                .content
                .styles
                .iter()
                .find(|(_, style)| style.label == clean_label)
                .map(|(id, _)| id.clone());

            let shipped_style_ids: BTreeSet<String> = draft
                .source_provenance
                .get("styles")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.get("styleId").and_then(|v| v.as_str()))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();

            let mut next_content = draft.content.clone();
            let style_id = if let Some(existing_id) = existing_id {
                if shipped_style_ids.contains(&existing_id) {
                    return Err(StyleWorkspaceError::InvalidInput(format!(
                        "cannot overwrite shipped style '{clean_label}'"
                    )));
                }
                let mut ops = Vec::new();
                if draft.content.styles[&existing_id].description != description {
                    ops.push(ContentOperation::UpdateMetadata {
                        style_id: existing_id.clone(),
                        label: clean_label.into(),
                        description: description.into(),
                    });
                }
                for elem in &draft.content.elements {
                    let old_def = &elem.definitions_by_style[&existing_id].content;
                    let new_def = &definitions_by_id[&elem.id];
                    let patch = match (old_def, new_def) {
                        (ItemContent::Foundation(old_f), ItemContent::Foundation(new_f)) => {
                            let mut patches = Vec::new();
                            if old_f.css != new_f.css {
                                patches.push(FieldPatch {
                                    field: "css".into(),
                                    old: old_f.css.clone(),
                                    new: new_f.css.clone(),
                                });
                            }
                            if old_f.tokens != new_f.tokens {
                                return Err(StyleWorkspaceError::InvalidInput(
                                    "typed token definitions are not supported".into(),
                                ));
                            }
                            patches
                        }
                        (
                            ItemContent::Component(old_c) | ItemContent::Graphic(old_c),
                            ItemContent::Component(new_c) | ItemContent::Graphic(new_c),
                        ) => {
                            let mut patches = Vec::new();
                            if old_c.html != new_c.html {
                                patches.push(FieldPatch {
                                    field: "html".into(),
                                    old: old_c.html.clone(),
                                    new: new_c.html.clone(),
                                });
                            }
                            if old_c.css != new_c.css {
                                patches.push(FieldPatch {
                                    field: "css".into(),
                                    old: old_c.css.clone(),
                                    new: new_c.css.clone(),
                                });
                            }
                            if old_c.javascript != new_c.javascript {
                                patches.push(FieldPatch {
                                    field: "javascript".into(),
                                    old: old_c.javascript.clone(),
                                    new: new_c.javascript.clone(),
                                });
                            }
                            if old_c.interactive != new_c.interactive {
                                patches.push(FieldPatch {
                                    field: "interactive".into(),
                                    old: serde_json::to_string(&old_c.interactive).unwrap(),
                                    new: serde_json::to_string(&new_c.interactive).unwrap(),
                                });
                            }
                            if old_c.slots != new_c.slots {
                                patches.push(FieldPatch {
                                    field: "slots".into(),
                                    old: serde_json::to_string(&old_c.slots).unwrap(),
                                    new: serde_json::to_string(&new_c.slots).unwrap(),
                                });
                            }
                            if old_c.variants != new_c.variants {
                                patches.push(FieldPatch {
                                    field: "variants".into(),
                                    old: serde_json::to_string(&old_c.variants).unwrap(),
                                    new: serde_json::to_string(&new_c.variants).unwrap(),
                                });
                            }
                            if old_c.dependencies != new_c.dependencies {
                                patches.push(FieldPatch {
                                    field: "dependencies".into(),
                                    old: serde_json::to_string(&old_c.dependencies).unwrap(),
                                    new: serde_json::to_string(&new_c.dependencies).unwrap(),
                                });
                            }
                            patches
                        }
                        _ => {
                            return Err(StyleWorkspaceError::InvalidInput(format!(
                                "mismatched element kind for '{}'",
                                elem.label
                            )));
                        }
                    };
                    if !patch.is_empty() {
                        ops.push(ContentOperation::UpdateElement {
                            element_id: elem.id.clone(),
                            target: ContentTarget::Styles(StyleTargets {
                                style_ids: vec![existing_id.clone()],
                            }),
                            patch: Some(patch),
                            patches_by_style: None,
                        });
                    }
                }
                if !ops.is_empty() {
                    let (edited, _) = next_content.edited(
                        draft.revision,
                        &ContentEdit {
                            expected_revision: draft.revision,
                            operations: ops,
                        },
                        None,
                    )?;
                    next_content = edited;
                }
                if next_content.styles[&existing_id].foundation_order != foundation_order {
                    next_content
                        .styles
                        .get_mut(&existing_id)
                        .expect("existing style")
                        .foundation_order = foundation_order;
                }
                let _ = &AllTarget { all: true };
                existing_id
            } else {
                let (mut edited, _) = next_content.edited(
                    draft.revision,
                    &ContentEdit {
                        expected_revision: draft.revision,
                        operations: vec![ContentOperation::CreateStyle {
                            label: clean_label.into(),
                            description: Some(description.into()),
                            local_key: Some("custom".into()),
                            copy_from_style_id: None,
                            definitions: Some(definitions_by_id),
                            foundation_order: Some(foundation_order),
                        }],
                    },
                    None,
                )?;
                let created_id = edited
                    .styles
                    .iter()
                    .find(|(id, style)| {
                        !draft.content.styles.contains_key(*id) && style.label == clean_label
                    })
                    .map(|(id, _)| id.clone())
                    .ok_or_else(|| StyleWorkspaceError::Corrupt("created style missing".into()))?;
                for elem in &mut edited.elements {
                    let sample_desc = elem
                        .definitions_by_style
                        .iter()
                        .find(|(id, _)| *id != &created_id)
                        .map(|(_, item)| item.description.clone())
                        .unwrap_or_default();
                    if let Some(created_item) = elem.definitions_by_style.get_mut(&created_id) {
                        if created_item.description.is_empty() && !sample_desc.is_empty() {
                            created_item.description = sample_desc;
                        }
                    }
                }
                next_content = edited;
                created_id
            };

            let compiled = next_content.source(&style_id)?;
            validate_content_source(&compiled)?;
            next_content.validate()?;

            let mut next_draft = draft.clone();
            let did_change =
                next_draft.commit_turn(next_draft.revision, next_content, next_draft.revision)?;
            let needs_save = did_change || !next_draft.changed_styles().is_empty();
            if did_change {
                next_draft.validate()?;
                s.workspace.revision = next_draft.revision;
                s.draft = Some(next_draft);
                self.commit(s)?;
            }
            (style_id, needs_save)
        };

        if changed {
            let s = self.require(&workspace_id)?;
            let d = s.draft.as_ref().expect("draft after upsert");
            let save_req = format!("upsert-save-{}", new_id()?);
            let saved = self.save_content(
                &workspace_id,
                save_req,
                d.revision,
                d.published_versions.clone(),
                s.workspace.catalogue_revision,
            )?;
            if !saved.ok {
                return Err(StyleWorkspaceError::Corrupt(
                    saved
                        .error
                        .map(|err| err.message)
                        .unwrap_or_else(|| "style save failed".into()),
                ));
            }
        }

        let s = self.require(&workspace_id)?;
        let catalogue_key = s
            .draft
            .as_ref()
            .and_then(|d| d.content.styles.get(&style_id))
            .map(|style| style.catalogue_key.clone())
            .ok_or_else(|| StyleWorkspaceError::Corrupt("missing upserted style".into()))?;
        Ok(catalogue_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn content_fixture() -> (
        tempfile::TempDir,
        StyleWorkspaceStore,
        String,
        String,
        String,
    ) {
        use crate::style_workspace::content::{ContentStyle, LogicalElement, WorkspaceContent};
        use crate::style_workspace::{Foundation, ItemContent, StyleItem};
        let tmp = tempfile::tempdir().unwrap();
        let store = StyleWorkspaceStore::new(tmp.path()).unwrap();
        let mut snapshot = store.create_empty().unwrap();
        let workspace = snapshot.workspace.id.clone();
        let aurora = new_id().unwrap();
        let editorial = new_id().unwrap();
        let element = new_id().unwrap();
        let baseline = WorkspaceContent {
            example_html: "<h1>Saved sample</h1>".into(),
            ..WorkspaceContent::default()
        };
        let mut content = baseline.clone();
        let mut definitions = BTreeMap::new();
        for (id, label, colour) in [
            (&aurora, "Aurora", "red"),
            (&editorial, "Editorial", "green"),
        ] {
            content.styles.insert(
                id.clone(),
                ContentStyle {
                    label: label.into(),
                    description: format!("{label} details"),
                    catalogue_key: format!("style-{id}"),
                    item_order: vec![element.clone()],
                    foundation_order: vec![element.clone()],
                },
            );
            definitions.insert(
                id.clone(),
                StyleItem {
                    id: element.clone(),
                    name: "Heading typography".into(),
                    description: format!("{label} heading"),
                    revision: 7,
                    content: ItemContent::Foundation(Foundation {
                        css: format!("h1 {{ color: {colour}; }}"),
                        tokens: vec![],
                    }),
                },
            );
        }
        content.elements.push(LogicalElement {
            id: element,
            label: "Heading typography".into(),
            definitions_by_style: definitions,
        });
        let mut draft = draft::WorkspaceDraft::new(
            baseline.clone(),
            baseline,
            0,
            BTreeMap::new(),
            json!({"sentinel":"preserved source provenance"}),
        )
        .unwrap();
        draft.commit_turn(0, content, 0).unwrap();
        snapshot.workspace.revision = draft.revision;
        snapshot.draft = Some(draft);
        snapshot.workspace.model_selection.model_id = "gemini-test-sentinel".into();
        store.commit(snapshot).unwrap();
        (tmp, store, workspace, aurora, editorial)
    }
    fn save_draft(store: &StyleWorkspaceStore, w: &str, request: &str) -> Envelope<Value> {
        let s = store.require(w).unwrap();
        let d = s.draft.unwrap();
        store
            .save_content(
                w,
                request.into(),
                d.revision,
                d.published_versions,
                s.workspace.catalogue_revision,
            )
            .unwrap()
    }
    fn change_draft(
        store: &StyleWorkspaceStore,
        w: &str,
        edit: impl FnOnce(&mut crate::style_workspace::content::WorkspaceContent),
    ) {
        let mut s = store.require(w).unwrap();
        let d = s.draft.as_mut().unwrap();
        let mut content = d.content.clone();
        edit(&mut content);
        d.commit_turn(d.revision, content, d.revision).unwrap();
        s.workspace.revision = d.revision;
        store.commit(s).unwrap();
    }
    #[test]
    fn ut_pap_628_document_catalogue_reuses_unchanged_snapshot() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: each document/context request rebuilds the full style
        // catalogue, or a saved example remains stale after its pointer changes.
        let (_tmp, store, workspace, _, _) = content_fixture();
        assert!(save_draft(&store, &workspace, "initial").ok);
        let shipped = std::sync::Arc::new(DesignCatalog::load(Path::new("designs")).unwrap());
        let first = store.published_catalogue_snapshot(&shipped).unwrap();
        let unchanged = store.published_catalogue_snapshot(&shipped).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &unchanged));
        change_draft(&store, &workspace, |content| {
            content.example_html = "<h1>Saved replacement</h1>".into();
        });
        assert!(save_draft(&store, &workspace, "changed").ok);
        let changed = store.published_catalogue_snapshot(&shipped).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&first, &changed));
        assert_eq!(
            changed
                .inspect("plain", &json!({"field":"exampleHtml","limit":32768}))
                .unwrap()["source"]["text"],
            "<h1>Saved replacement</h1>"
        );
        assert!(std::sync::Arc::ptr_eq(
            &changed,
            &store.published_catalogue_snapshot(&shipped).unwrap()
        ));
    }

    #[test]
    fn ut_pap_577_canonical_publication_and_baseline() {
        // CONFORMANCE: REQ-PAP-317 / UT-PAP-577
        // CONFORMANCE: REQ-PAP-330 / UT-PAP-590
        // COUNTEREXAMPLE: an Aurora-only edit increments Editorial, changes its
        // source/package bytes, or an example-only Save leaves old undo authority.
        let (tmp, store, w, a, b) = content_fixture();
        let initial = store.require(&w).unwrap();
        let original = initial.draft.as_ref().unwrap().content.clone();
        let first = save_draft(&store, &w, "first");
        assert!(first.ok);
        assert_eq!(first.request_id.as_deref(), Some("first"));
        assert_eq!(first.workspace_revision, Some(2));
        let mut expected = vec![
            json!({"styleId":a,"version":1}),
            json!({"styleId":b,"version":1}),
        ];
        expected.sort_by_key(|v| v["styleId"].as_str().unwrap().to_owned());
        assert_eq!(
            first.data,
            Some(json!({"catalogueRevision":1,"versions":expected,"deletedIds":[]}))
        );
        assert!(first.error.is_none());
        let generation = store.read_generation().unwrap().unwrap();
        let untouched = generation
            .manifest
            .entries
            .iter()
            .find(|e| e.style_id == b)
            .unwrap()
            .clone();
        let old_dir = store
            .catalogue_root()
            .join("generations")
            .join(&generation.manifest.generation_id);
        let first_source: Value =
            serde_json::from_slice(&fs::read(old_dir.join(format!("{}.source.json", a))).unwrap())
                .unwrap();
        assert_eq!(
            first_source.get("pendingDelete"),
            None,
            "published source must not retain the obsolete tombstone field"
        );
        let original_files = ["source", "package"]
            .map(|kind| fs::read(old_dir.join(format!("{b}.{kind}.json"))).unwrap());
        let saved = store.require(&w).unwrap().draft.unwrap();
        assert_eq!(saved.content, original);
        assert_eq!(saved.baseline, original);
        assert!(saved.history.entries.is_empty());
        assert_eq!(saved.history.cursor, 0);
        assert!(saved.changed_styles().is_empty());
        assert_eq!(
            saved.published_versions,
            BTreeMap::from([(a.clone(), 1), (b.clone(), 1)])
        );
        change_draft(&store, &w, |c| {
            if let crate::style_workspace::ItemContent::Foundation(f) = &mut c.elements[0]
                .definitions_by_style
                .get_mut(&a)
                .unwrap()
                .content
            {
                f.css = "h1 { color: blue; }".into();
            }
        });
        let second = save_draft(&store, &w, "second");
        assert_eq!(
            second.data,
            Some(
                json!({"catalogueRevision":2,"versions":[{"styleId":a,"version":2}],"deletedIds":[]})
            )
        );
        let next = store.read_generation().unwrap().unwrap();
        assert_eq!(
            next.manifest
                .entries
                .iter()
                .find(|e| e.style_id == b)
                .unwrap(),
            &untouched
        );
        let next_dir = store
            .catalogue_root()
            .join("generations")
            .join(&next.manifest.generation_id);
        for (kind, old) in ["source", "package"].into_iter().zip(original_files) {
            assert_eq!(
                fs::read(next_dir.join(format!("{b}.{kind}.json"))).unwrap(),
                old
            );
            assert_eq!(
                fs::read(old_dir.join(format!("{b}.{kind}.json"))).unwrap(),
                old
            );
        }
        let pointer = fs::read(store.catalogue_root().join("CURRENT")).unwrap();
        change_draft(&store, &w, |c| {
            c.example_html = "<h1>Shared edited sample</h1>".into()
        });
        let shipped = DesignCatalog::load(Path::new("designs")).unwrap();
        let before_example_save = store.published_catalogue(&shipped).unwrap();
        assert_eq!(
            before_example_save
                .inspect("plain", &json!({"field":"exampleHtml","limit":32768}))
                .unwrap()["source"]["text"],
            original.example_html,
            "document inspection must not expose an unsaved workspace example"
        );
        assert_eq!(
            store
                .require(&w)
                .unwrap()
                .draft
                .unwrap()
                .history
                .entries
                .len(),
            1
        );
        let example = save_draft(&store, &w, "example");
        assert_eq!(
            example.data,
            Some(json!({"catalogueRevision":2,"versions":[],"deletedIds":[]}))
        );
        assert_eq!(
            fs::read(store.catalogue_root().join("CURRENT")).unwrap(),
            pointer
        );
        let after_example_save = store.published_catalogue(&shipped).unwrap();
        assert_eq!(
            after_example_save
                .inspect("plain", &json!({"field":"exampleHtml","limit":32768}))
                .unwrap()["source"]["text"],
            "<h1>Shared edited sample</h1>",
            "Save establishes the example source visible to document inspection"
        );
        let before = store.require(&w).unwrap().draft.unwrap();
        let noop = save_draft(&store, &w, "no-op");
        assert_eq!(noop.workspace_revision, Some(before.revision + 1));
        assert_eq!(noop.data, example.data);
        assert_eq!(
            fs::read(store.catalogue_root().join("CURRENT")).unwrap(),
            pointer
        );
        let reopened = StyleWorkspaceStore::new(tmp.path()).unwrap();
        let d = reopened.require(&w).unwrap().draft.unwrap();
        assert_eq!(d.content.example_html, "<h1>Shared edited sample</h1>");
        assert_eq!(d.baseline, d.content);
        assert_eq!(d.published_versions, BTreeMap::from([(a, 2), (b, 1)]));
        assert!(d.history.entries.is_empty());
        assert_eq!(d.history.cursor, 0);
        assert_eq!(
            d.source_provenance,
            json!({"sentinel":"preserved source provenance"})
        );
    }
    #[test]
    fn ut_pap_591_style_deletion() {
        // CONFORMANCE: REQ-PAP-331 / UT-PAP-591
        // CONFORMANCE: REQ-PAP-313 / UT-PAP-597
        // COUNTEREXAMPLE: Save leaves the deleted style active, destroys the
        // immutable package used by an existing document, versions a peer, or
        // lets model text bypass the owner confirmation route.
        let (tmp, store, w, deleted, retained) = content_fixture();
        save_draft(&store, &w, "initial");
        let shipped = DesignCatalog::load(Path::new("designs")).unwrap();
        let historical_key = format!("style-{deleted}");
        let before_catalogue = store.published_catalogue(&shipped).unwrap();
        let historical_css = before_catalogue.css(&historical_key).unwrap().to_owned();
        let historical_components = before_catalogue
            .components(&historical_key)
            .unwrap()
            .to_vec();
        let old = store.read_generation().unwrap().unwrap();
        let old_dir = store
            .catalogue_root()
            .join("generations")
            .join(&old.manifest.generation_id);
        let old_deleted_source = old_dir.join(format!("{deleted}.source.json"));
        let old_deleted_package = old_dir.join(format!("{deleted}.package.json"));
        let retained_package = fs::read(old_dir.join(format!("{retained}.package.json"))).unwrap();
        assert!(old_deleted_source.exists());
        assert!(old_deleted_package.exists());

        change_draft(&store, &w, |content| {
            content.remove_style(&deleted).unwrap();
        });
        let saved = save_draft(&store, &w, "delete");
        assert_eq!(
            saved.data,
            Some(json!({
                "catalogueRevision": 2,
                "versions": [],
                "deletedIds": [deleted.clone()]
            }))
        );

        let current = store.read_generation().unwrap().unwrap();
        assert_eq!(current.manifest.deleted_ids, vec![deleted.clone()]);
        assert!(!current.records.contains_key(&deleted));
        assert!(current.records.contains_key(&retained));
        assert!(current
            .manifest
            .entries
            .iter()
            .all(|entry| entry.style_id != deleted));
        let current_dir = store
            .catalogue_root()
            .join("generations")
            .join(&current.manifest.generation_id);
        assert!(!current_dir.join(format!("{deleted}.source.json")).exists());
        assert!(!current_dir.join(format!("{deleted}.package.json")).exists());
        assert_eq!(
            fs::read(current_dir.join(format!("{retained}.package.json"))).unwrap(),
            retained_package
        );
        assert!(old_deleted_source.exists());
        assert!(old_deleted_package.exists());

        let reopened = StyleWorkspaceStore::new(tmp.path()).unwrap();
        let mut snapshot = reopened.require(&w).unwrap();
        let draft = snapshot.draft.as_mut().unwrap();
        assert!(!draft.content.styles.contains_key(&deleted));
        assert!(!draft.published_versions.contains_key(&deleted));
        draft.source_provenance = json!({
            "decision":"shipped-style-source-v1","shipmentGenerationId":"test",
            "sourceElements":{},"exampleFingerprint":"test","styles":[]
        });
        reopened.commit(snapshot).unwrap();
        let picker = reopened.picker_catalogue(&shipped).unwrap();
        let historical = picker
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == format!("style-{deleted}"))
            .unwrap();
        assert_eq!(historical["label"], "Aurora");
        assert_eq!(historical["listed"], false);
        let resolver = reopened.published_catalogue(&shipped).unwrap();
        assert_eq!(resolver.css(&historical_key).unwrap(), historical_css);
        assert_eq!(
            resolver.components(&historical_key).unwrap(),
            historical_components
        );
        let resumed = reopened.require(&w).unwrap().draft.unwrap();
        assert!(!resumed.content.styles.contains_key(&deleted));
        assert!(!resumed.published_versions.contains_key(&deleted));
        assert!(crate::style_workspace::content_tools::edit_spec()
            .parameters
            .to_string()
            .contains("removeElement"));
        assert!(!crate::style_workspace::content_tools::edit_spec()
            .parameters
            .to_string()
            .contains("removeStyle"));
    }
    #[test]
    fn ut_pap_577_canonical_preflight_and_retry() {
        // CONFORMANCE: REQ-PAP-317 / UT-PAP-577
        // COUNTEREXAMPLE: invalid version preconditions or compiler errors change
        // CURRENT/draft, and retry of an acknowledged request creates a new version.
        let (_tmp, store, w, a, _b) = content_fixture();
        save_draft(&store, &w, "initial");
        let original = store.require(&w).unwrap();
        let d = original.draft.as_ref().unwrap();
        let pointer = fs::read(store.catalogue_root().join("CURRENT")).unwrap();
        for kind in [
            "missing",
            "extra",
            "wrong",
            "revision",
            "catalogue",
            "busy",
            "compile",
        ] {
            let mut versions = d.published_versions.clone();
            let mut revision = d.revision;
            let mut catalogue = original.workspace.catalogue_revision;
            let mut s = original.clone();
            match kind {
                "missing" => {
                    versions.remove(&a);
                }
                "extra" => {
                    versions.insert(new_id().unwrap(), 1);
                }
                "wrong" => {
                    versions.insert(a.clone(), 2);
                }
                "revision" => revision += 1,
                "catalogue" => catalogue += 1,
                "busy" => s.workspace.active_turn_id = Some("running".into()),
                _ => {
                    if let crate::style_workspace::ItemContent::Foundation(f) =
                        &mut s.draft.as_mut().unwrap().content.elements[0]
                            .definitions_by_style
                            .get_mut(&a)
                            .unwrap()
                            .content
                    {
                        f.tokens.push(json!("unsupported"));
                    }
                }
            }
            // Use a current journal sequence when restoring the independent case.
            s.sequence = store.require(&w).unwrap().sequence;
            store.commit(s).unwrap();
            let before = fs::read(store.root.join(&w).join("CURRENT")).unwrap();
            assert!(
                store
                    .save_content(&w, kind.into(), revision, versions, catalogue)
                    .is_err(),
                "{kind}"
            );
            assert_eq!(
                fs::read(store.catalogue_root().join("CURRENT")).unwrap(),
                pointer,
                "{kind}"
            );
            assert_eq!(
                fs::read(store.root.join(&w).join("CURRENT")).unwrap(),
                before,
                "{kind}"
            );
        }
        let mut restored = original.clone();
        restored.sequence = store.require(&w).unwrap().sequence;
        store.commit(restored).unwrap();
        let result = save_draft(&store, &w, "retry");
        let current = store.require(&w).unwrap().sequence;
        let replay = store
            .save_content(
                &w,
                "retry".into(),
                d.revision,
                d.published_versions.clone(),
                original.workspace.catalogue_revision,
            )
            .unwrap();
        assert_eq!(
            serde_json::to_value(replay).unwrap(),
            serde_json::to_value(result).unwrap()
        );
        assert_eq!(store.require(&w).unwrap().sequence, current);
        assert!(matches!(
            store.change_content_history(&w, "retry".into(), d.revision, "discard"),
            Err(StyleWorkspaceError::IdempotencyConflict)
        ));
    }
    #[test]
    fn ut_pap_590_canonical_journal_history() {
        // CONFORMANCE: REQ-PAP-330 / UT-PAP-590
        // COUNTEREXAMPLE: reopening loses the global cursor, a retry reverses twice,
        // or undo/discard overwrites transcript, usage, preferences or saved versions.
        use crate::authoring::persistence::ConversationPersistence;
        let (tmp, store, w, a, b) = content_fixture();
        save_draft(&store, &w, "baseline");
        let mut turn = crate::store::ChatTurn::now("assistant", "Retain this exact answer.");
        turn.notice = Some("stopped".into());
        store.append_chat(&w, &[turn.clone()]).unwrap();
        let usage = store
            .account_calls(
                &w,
                &[(
                    "recorded-call".into(),
                    Some(crate::llm::TokenUsage {
                        input: Some(19),
                        output: Some(7),
                        total: Some(26),
                        ..Default::default()
                    }),
                )],
                Some("gemini"),
                Some("recorded-model"),
            )
            .unwrap();
        let mut preferences = store.require(&w).unwrap();
        preferences.workspace.composer_drafts.ordinary = "Unsent question".into();
        preferences.workspace.comments_enabled = true;
        store.commit(preferences).unwrap();
        let original = store.require(&w).unwrap();
        let baseline = original.draft.as_ref().unwrap().content.clone();
        change_draft(&store, &w, |c| {
            c.example_html = "<h1>Edited sample</h1>".into();
            c.styles.get_mut(&a).unwrap().description = "Aurora edited description".into();
            c.styles.get_mut(&b).unwrap().description = "Editorial edited description".into();
        });
        let changed = store.require(&w).unwrap().draft.unwrap();
        for (offset, (action, expected, cursor)) in
            [("undo", &baseline, 0), ("redo", &changed.content, 1)]
                .into_iter()
                .enumerate()
        {
            let revision = changed.revision + offset as u64;
            let result = store
                .change_content_history(&w, action.into(), revision, action)
                .unwrap();
            assert!(result.ok);
            assert_eq!(result.request_id.as_deref(), Some(action));
            assert_eq!(result.workspace_revision, Some(revision + 1));
            assert!(result.error.is_none());
            let reopened = StyleWorkspaceStore::new(tmp.path()).unwrap();
            let actual = reopened.require(&w).unwrap();
            let d = actual.draft.as_ref().unwrap();
            assert_eq!(&d.content, expected);
            assert_eq!(d.history.cursor, cursor);
            assert_eq!(d.history.entries.len(), 1);
            assert_eq!(d.revision, revision + 1);
            assert_eq!(result.data, Some(reopened.content_view(&w).unwrap()));
            assert_eq!(
                d.published_versions,
                BTreeMap::from([(a.clone(), 1), (b.clone(), 1)])
            );
            assert_eq!(d.baseline, baseline);
            assert_eq!(
                d.source_provenance,
                original.draft.as_ref().unwrap().source_provenance
            );
            assert_eq!(reopened.read_chat(&w).unwrap(), vec![turn.clone()]);
            assert_eq!(reopened.read_usage(&w).unwrap(), usage);
            assert_eq!(
                actual.workspace.model_selection,
                original.workspace.model_selection
            );
            assert_eq!(
                actual.workspace.composer_drafts,
                original.workspace.composer_drafts
            );
            assert!(actual.workspace.comments_enabled);
            let sequence = actual.sequence;
            let replay = reopened
                .change_content_history(&w, action.into(), revision, action)
                .unwrap();
            assert_eq!(
                serde_json::to_value(replay).unwrap(),
                serde_json::to_value(result).unwrap()
            );
            assert_eq!(reopened.require(&w).unwrap().sequence, sequence);
            assert!(matches!(
                reopened.change_content_history(&w, "stale".into(), revision, action),
                Err(StyleWorkspaceError::StaleRevision)
            ));
            assert_eq!(reopened.require(&w).unwrap().sequence, sequence);
        }
        // Structural additions are provisional and Discard removes the entire new
        // style, restores all old definitions and closes the whole history boundary.
        change_draft(&store, &w, |c| {
            let edit=serde_json::from_value(json!({"expectedRevision":0,"operations":[{"op":"createStyle","label":"New draft","copyFromStyleId":a}]})).unwrap();
            *c = c.edited(0, &edit, None).unwrap().0;
        });
        let rev = store.require(&w).unwrap().draft.unwrap().revision;
        let discarded = store
            .change_content_history(&w, "discard".into(), rev, "discard")
            .unwrap();
        let reopened = StyleWorkspaceStore::new(tmp.path()).unwrap();
        let s = reopened.require(&w).unwrap();
        let d = s.draft.as_ref().unwrap();
        assert_eq!(d.content, baseline);
        assert_eq!(d.baseline, baseline);
        assert_eq!(d.revision, rev + 1);
        assert!(d.history.entries.is_empty());
        assert_eq!(d.history.cursor, 0);
        assert_eq!(discarded.data, Some(reopened.content_view(&w).unwrap()));
        assert_eq!(reopened.read_chat(&w).unwrap(), vec![turn]);
        assert_eq!(reopened.read_usage(&w).unwrap(), usage);
        for action in ["undo", "redo", "invalid"] {
            assert!(reopened
                .change_content_history(&w, format!("empty-{action}"), d.revision, action)
                .is_err());
            assert_eq!(reopened.require(&w).unwrap().sequence, s.sequence);
        }
        let mut busy = s.clone();
        busy.workspace.active_turn_id = Some("active-owner-request".into());
        reopened.commit(busy).unwrap();
        let sequence = reopened.require(&w).unwrap().sequence;
        assert!(matches!(
            reopened.change_content_history(&w, "busy-discard".into(), d.revision, "discard"),
            Err(StyleWorkspaceError::Busy)
        ));
        assert_eq!(reopened.require(&w).unwrap().sequence, sequence);
    }

    #[test]
    fn ut_pap_592_canonical_publication_interruption() {
        // CONFORMANCE: REQ-PAP-317 / UT-PAP-592
        // CONFORMANCE: REQ-PAP-330 / UT-PAP-592
        // CONFORMANCE: REQ-PAP-332 / UT-PAP-592
        // COUNTEREXAMPLE: recovery closes history before CURRENT commits, retains
        // history after publication, or consumes a second version on request retry.
        for phase in [1, 2] {
            let (tmp, store, w, a, b) = content_fixture();
            let before = store.require(&w).unwrap();
            let d = before.draft.as_ref().unwrap();
            store
                .publication_fault
                .store(phase, std::sync::atomic::Ordering::SeqCst);
            assert!(store
                .save_content(
                    &w,
                    "interrupted".into(),
                    d.revision,
                    d.published_versions.clone(),
                    0
                )
                .is_err());
            let reopened = StyleWorkspaceStore::new(tmp.path()).unwrap();
            let recovered = reopened.require(&w).unwrap();
            let after = recovered.draft.as_ref().unwrap();
            assert_eq!(after.content, d.content);
            assert_eq!(after.source_provenance, d.source_provenance);
            if phase == 1 {
                assert_eq!(
                    serde_json::to_value(after).unwrap(),
                    serde_json::to_value(d).unwrap()
                );
                assert!(reopened.read_generation().unwrap().is_none());
            } else {
                assert_eq!(after.baseline, d.content);
                assert_eq!(after.revision, d.revision + 1);
                assert!(after.history.entries.is_empty());
                assert_eq!(after.history.cursor, 0);
                assert_eq!(
                    after.published_versions,
                    BTreeMap::from([(a.clone(), 1), (b.clone(), 1)])
                );
            }
            let result = reopened
                .save_content(
                    &w,
                    "interrupted".into(),
                    d.revision,
                    d.published_versions.clone(),
                    0,
                )
                .unwrap();
            assert!(result.ok);
            assert_eq!(result.request_id.as_deref(), Some("interrupted"));
            assert_eq!(result.workspace_revision, Some(d.revision + 1));
            assert!(result.error.is_none());
            let mut versions = vec![
                json!({"styleId":a,"version":1}),
                json!({"styleId":b,"version":1}),
            ];
            versions.sort_by_key(|v| v["styleId"].as_str().unwrap().to_owned());
            assert_eq!(
                result.data,
                Some(json!({"catalogueRevision":1,"versions":versions,"deletedIds":[]}))
            );
            let pointer = fs::read(reopened.catalogue_root().join("CURRENT")).unwrap();
            let final_draft = reopened.require(&w).unwrap().draft.unwrap();
            let again = StyleWorkspaceStore::new(tmp.path()).unwrap();
            let replay = again
                .save_content(
                    &w,
                    "interrupted".into(),
                    d.revision,
                    d.published_versions.clone(),
                    0,
                )
                .unwrap();
            assert_eq!(
                serde_json::to_value(replay).unwrap(),
                serde_json::to_value(result).unwrap()
            );
            assert_eq!(
                fs::read(again.catalogue_root().join("CURRENT")).unwrap(),
                pointer
            );
            assert_eq!(
                serde_json::to_value(again.require(&w).unwrap().draft.unwrap()).unwrap(),
                serde_json::to_value(final_draft).unwrap()
            );
        }
    }

    #[test]
    fn ut_pap_577_upsert_published_style_creates_updates_and_publishes_atomically() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-577
        // COUNTEREXAMPLE: programmatic custom style upsert skips validation,
        // overwrites a shipped counterpart, duplicates styles on re-run, or
        // leaves published_catalogue stale.
        let tmp = tempfile::tempdir().unwrap();
        let store = StyleWorkspaceStore::new(tmp.path()).unwrap();
        let shipped = DesignCatalog::load(Path::new("designs")).unwrap();

        let opened = store
            .open_content_with_default(&shipped, "open".into(), None)
            .unwrap();
        let workspace = opened.data.unwrap()["id"].as_str().unwrap().to_owned();
        let initial_styles = store
            .require(&workspace)
            .unwrap()
            .draft
            .unwrap()
            .content
            .styles
            .len();

        let make_defs = |accent: &str| -> BTreeMap<String, crate::style_workspace::ItemContent> {
            use crate::style_workspace::{ComponentDefinition, Foundation, ItemContent};
            let foundations = [
                (
                    "Residual layout",
                    format!(":root{{--sn-bg:#fff;--sn-accent:{accent};}}"),
                ),
                (
                    "Body typography",
                    "body{font-family:sans-serif;}".to_string(),
                ),
                ("Heading typography", "h1{font-weight:700;}".to_string()),
                ("Accent color", format!("a{{color:{accent};}}")),
            ];
            let components = [
                "title-block",
                "info-box",
                "figure",
                "pull-quote",
                "checklist",
                "data-table",
                "bar-chart",
            ];
            let mut map = BTreeMap::new();
            for (name, css) in foundations {
                map.insert(
                    name.to_string(),
                    ItemContent::Foundation(Foundation {
                        css,
                        tokens: Vec::new(),
                    }),
                );
            }
            for name in components {
                map.insert(
                    name.to_string(),
                    ItemContent::Component(ComponentDefinition {
                        html: format!("<div class=\"pap-{name}\">Example</div>"),
                        css: format!(".pap-{name}{{color:{accent};}}"),
                        javascript: String::new(),
                        interactive: false,
                        slots: Vec::new(),
                        variants: Vec::new(),
                        dependencies: Vec::new(),
                    }),
                );
            }
            map
        };
        let order = vec![
            "Residual layout".to_string(),
            "Body typography".to_string(),
            "Heading typography".to_string(),
            "Accent color".to_string(),
        ];

        // 1. Shipped style collision and incomplete definitions refuse before mutating CURRENT.
        assert!(store
            .upsert_published_style(
                &shipped,
                "Nordic Paper",
                "Overwrite attempt",
                make_defs("#01324b"),
                order.clone(),
            )
            .is_err());
        let mut incomplete = make_defs("#01324b");
        incomplete.remove("bar-chart");
        assert!(store
            .upsert_published_style(
                &shipped,
                "Springer Nature Health",
                "Missing element",
                incomplete,
                order.clone(),
            )
            .is_err());

        // 2. Create custom style at version 1 and publish into catalogue.
        let key = store
            .upsert_published_style(
                &shipped,
                "Springer Nature Health",
                "Clinical style",
                make_defs("#01324b"),
                order.clone(),
            )
            .unwrap();
        let after_create = store.require(&workspace).unwrap().draft.unwrap();
        assert_eq!(after_create.content.styles.len(), initial_styles + 1);
        let style_id = after_create
            .content
            .styles
            .iter()
            .find(|(_, s)| s.catalogue_key == key)
            .unwrap()
            .0
            .clone();
        assert_eq!(after_create.published_versions[&style_id], 1);

        let cat = store.published_catalogue(&shipped).unwrap();
        let info = cat
            .list()
            .into_iter()
            .find(|i| i.name == key)
            .expect("custom style in published catalogue");
        assert_eq!(info.label, "Springer Nature Health");
        assert_eq!(info.components.len(), 7);
        assert!(cat.css(&key).unwrap().contains("#01324b"));
        let picker = store.picker_catalogue(&shipped).unwrap();
        assert!(picker
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == key && d["label"] == "Springer Nature Health"));

        // 3. Re-running with updated CSS updates the same custom style to version 2 (no duplicate).
        let updated_key = store
            .upsert_published_style(
                &shipped,
                "Springer Nature Health",
                "Clinical style v2",
                make_defs("#005172"),
                order,
            )
            .unwrap();
        assert_eq!(updated_key, key);
        let reopened = StyleWorkspaceStore::new(tmp.path()).unwrap();
        let after_update = reopened.require(&workspace).unwrap().draft.unwrap();
        assert_eq!(after_update.content.styles.len(), initial_styles + 1);
        assert_eq!(after_update.published_versions[&style_id], 2);
        assert!(reopened
            .published_catalogue(&shipped)
            .unwrap()
            .css(&key)
            .unwrap()
            .contains("#005172"));
    }
}
