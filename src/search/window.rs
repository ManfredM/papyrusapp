//! DET-PAP-341: bounded catalogue browsing; never falls back to a package scan.
use super::*;

#[derive(Serialize)]
pub(crate) struct WindowFolder {
    pub id: String,
    pub name: String,
    pub count: usize,
    pub has_children: bool,
}
#[derive(Serialize)]
pub(crate) struct LibraryWindow {
    pub documents: Vec<DocumentMeta>,
    pub folders: Vec<WindowFolder>,
    pub next_cursor: Option<String>,
    pub ready: bool,
}

impl DocumentSearchService {
    fn catalogue_not_ready(self: &Arc<Self>) -> LibraryWindow {
        *self.catalogue.lock().expect("catalogue lock") = None;
        self.schedule_catalogue_repair();
        LibraryWindow {
            documents: vec![],
            folders: vec![],
            next_cursor: None,
            ready: false,
        }
    }

    pub(crate) fn window(
        self: &Arc<Self>,
        folder: Option<&str>,
        archived: bool,
        after: Option<&str>,
        limit: usize,
    ) -> Result<LibraryWindow, String> {
        self.window_from(folder, archived, after, false, limit)
    }

    /// One page beginning at `document_id` when that document is in `folder`.
    /// `None` means the document is not in this folder's visible window.
    pub(crate) fn window_containing(
        self: &Arc<Self>,
        folder: Option<&str>,
        archived: bool,
        document_id: &str,
        limit: usize,
    ) -> Result<Option<LibraryWindow>, String> {
        DocumentStore::check_id(document_id).map_err(|error| error.to_string())?;
        let meta = match self.store.read_meta_published(document_id) {
            Ok(meta) => meta,
            Err(crate::store::StoreError::NotFound) => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        if meta.archived && !archived {
            return Ok(None);
        }
        let actual = self
            .folders
            .folder_for(document_id)
            .map_err(|error| error.to_string())?;
        if actual.as_deref().unwrap_or("") != folder.unwrap_or("") {
            return Ok(None);
        }
        let key = catalogue::sort_key(&meta);
        self.window_from(folder, archived, Some(&key), true, limit)
            .map(Some)
    }

    fn window_from(
        self: &Arc<Self>,
        folder: Option<&str>,
        archived: bool,
        after: Option<&str>,
        inclusive: bool,
        limit: usize,
    ) -> Result<LibraryWindow, String> {
        let _read_scope = crate::protected_library::index_read_scope();
        if !(1..=50).contains(&limit)
            || after.is_some_and(|s| {
                s.len() > 512 || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return Err("invalid library window bounds".into());
        }
        self.folders
            .ancestors_including(folder)
            .map_err(|e| e.to_string())?;
        let index = self.catalogue.lock().expect("catalogue lock").clone();
        let Some(index) = index else {
            if self.status().health == SearchHealth::Failed {
                return Err(
                    "Library catalogue preparation failed. Retry indexing from search.".into(),
                );
            }
            return Ok(self.catalogue_not_ready());
        };
        let pending = changes::snapshot(&self.profile_dir).map_err(|e| e.to_string())?;
        let mut metas = match if inclusive {
            let Some(start) = after else {
                return Err("reveal requires the document sort key".into());
            };
            catalogue::window_starting_at(
                &index,
                folder,
                archived,
                start,
                limit + pending.len() + 1,
            )
        } else {
            catalogue::window(&index, folder, archived, after, limit + pending.len() + 1)
        } {
            Ok(metas) => metas,
            Err(_) => return Ok(self.catalogue_not_ready()),
        };
        let children = self.folders.children(folder).map_err(|e| e.to_string())?;
        let mut folders = Vec::with_capacity(children.len());
        for child in children {
            let has_children = self
                .folders
                .has_children(&child.id)
                .map_err(|e| e.to_string())?;
            let count = match catalogue::folder_count(&index, &child.id) {
                Ok(count) => count,
                Err(_) => return Ok(self.catalogue_not_ready()),
            };
            folders.push(WindowFolder {
                has_children,
                count,
                id: child.id,
                name: child.name,
            });
        }
        for (id, _) in &pending {
            metas.retain(|meta| meta.id != *id);
            let old_folder = match catalogue::record_folder(&index, id) {
                Ok(folder) => folder,
                Err(_) => return Ok(self.catalogue_not_ready()),
            };
            let current = match self.store.read_meta_published(id) {
                Ok(meta) => Some(meta),
                Err(crate::store::StoreError::NotFound) => None,
                Err(e) => return Err(e.to_string()),
            };
            let new_folder = if current.is_some() {
                self.folders.folder_for(id).map_err(|e| e.to_string())?
            } else {
                None
            };
            for f in &mut folders {
                if old_folder.as_deref() == Some(&f.id) {
                    f.count = f.count.saturating_sub(1);
                }
                if new_folder.as_deref() == Some(&f.id) {
                    f.count += 1;
                }
            }
            if let Some(meta) = current.filter(|m| {
                (archived || !m.archived)
                    && new_folder.as_deref() == folder
                    && after.is_none_or(|start| {
                        let key = catalogue::sort_key(m);
                        if inclusive {
                            key.as_str() >= start
                        } else {
                            key.as_str() > start
                        }
                    })
            }) {
                metas.push(meta);
            }
        }
        metas.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.id.cmp(&b.id)));
        // The extra catalogue row is only a sentinel. Read it when an earlier
        // package is absent, so one gap does not reject or shorten the page.
        metas.truncate(limit + 1);
        let sentinel = if metas.len() > limit {
            metas.pop()
        } else {
            None
        };
        let pending_ids = pending
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let mut documents = Vec::new();
        let mut last_key = None;
        let mut absent = 0usize;
        let mut queue = metas;
        let mut held_sentinel = sentinel;
        let mut pulled_extra = false;
        while !queue.is_empty() {
            for meta in std::mem::take(&mut queue) {
                last_key = Some(catalogue::sort_key(&meta));
                DocumentStore::check_id(&meta.id).map_err(|e| e.to_string())?;
                match if pending_ids.contains(meta.id.as_str()) {
                    Ok(meta)
                } else {
                    self.store.read_meta_published(&meta.id)
                } {
                    Ok(document) => documents.push(document),
                    Err(crate::store::StoreError::NotFound) => absent += 1,
                    Err(error) => return Err(error.to_string()),
                }
                if documents.len() > limit {
                    break;
                }
            }
            if absent == 0 || documents.len() > limit {
                break;
            }
            if let Some(meta) = held_sentinel.take() {
                queue.push(meta);
                continue;
            }
            if pulled_extra || documents.len() >= limit {
                break;
            }
            pulled_extra = true;
            let Some(after_key) = last_key.as_deref() else {
                break;
            };
            let extra = match catalogue::window(
                &index,
                folder,
                archived,
                Some(after_key),
                limit + 1 - documents.len(),
            ) {
                Ok(extra) => extra,
                Err(_) => return Ok(self.catalogue_not_ready()),
            };
            if extra.is_empty() {
                break;
            }
            queue = extra;
        }
        // A catalogue row is not another page until its package is present.
        // One following batch is enough; a run of absent packages must not
        // advertise a next page that would be empty.
        let more = if documents.len() > limit {
            true
        } else if documents.len() == limit {
            if absent == 0 {
                if let Some(meta) = held_sentinel.as_ref() {
                    match self.store.read_meta_published(&meta.id) {
                        Ok(_) => true,
                        Err(crate::store::StoreError::NotFound) => {
                            let after_key = catalogue::sort_key(meta);
                            match catalogue::window(
                                &index,
                                folder,
                                archived,
                                Some(&after_key),
                                limit,
                            ) {
                                Ok(extra) => {
                                    let mut found = false;
                                    for candidate in extra {
                                        match self.store.read_meta_published(&candidate.id) {
                                            Ok(_) => {
                                                found = true;
                                                break;
                                            }
                                            Err(crate::store::StoreError::NotFound) => {}
                                            Err(error) => return Err(error.to_string()),
                                        }
                                    }
                                    found
                                }
                                Err(_) => return Ok(self.catalogue_not_ready()),
                            }
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                } else {
                    false
                }
            } else {
                last_key.as_deref().is_some_and(|after_key| {
                    catalogue::window(&index, folder, archived, Some(after_key), 1)
                        .ok()
                        .is_some_and(|probe| !probe.is_empty())
                })
            }
        } else {
            false
        };
        documents.truncate(limit);
        let next_cursor = if more {
            documents.last().map(catalogue::sort_key)
        } else {
            None
        };
        Ok(LibraryWindow {
            documents,
            folders,
            next_cursor,
            ready: true,
        })
    }
}
