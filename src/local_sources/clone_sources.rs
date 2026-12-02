//! Issue #1424 / REQ-PAP-077 / DET-PAP-047 / DD-172: a copy keeps what its
//! conversation could reach.
use super::*;

impl LocalSourceStore {
    /// Give the copy `to` the sources of `from`, each under a fresh id and in
    /// the lane it was in. References and managed files always travel: they
    /// grant nothing the copy's own document does not already hold. Folders and
    /// files on disk travel only when the author allowed them for the copy
    /// (`carry_disk`), because that access was consent given to one chat.
    ///
    /// `expected_generation` is the catalogue the author was asked about; a
    /// catalogue that changed since refuses, so a stale answer can never cover
    /// a source the author did not see. Nothing of `from` changes, and nothing
    /// of its disclosures, link decisions or consents is written to `to`.
    pub fn copy_chat_sources(
        &self,
        from: &str,
        to: &str,
        carry_disk: bool,
        expected_generation: Option<u64>,
    ) -> Result<ChatSources, SourceError> {
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let original = self.list(from)?;
        if expected_generation.is_some_and(|expected| expected != original.generation) {
            return Err(SourceError::SourcesChanged);
        }
        let target = self.sources_path(to)?;
        let mut copied = ChatSources::default();
        let managed_root = self.managed_root(to)?;
        let result = (|| {
            for source in &original.sources {
                if source.is_on_disk() && !carry_disk {
                    continue;
                }
                let id = random_id();
                let mut carried = ChatSource {
                    id: id.clone(),
                    ingestion_key: None,
                    available: None,
                    unavailable_reason: None,
                    ..source.clone()
                };
                if source.is_managed_file() {
                    let bytes = fs::read(self.managed_content_path(from, &source.id)?)?;
                    if source.digest.as_deref() != Some(hex_digest(&bytes).as_str()) {
                        return Err(SourceError::Corrupt(format!(
                            "'{}' does not match its stored digest",
                            source.name
                        )));
                    }
                    let directory = managed_root.join(&id);
                    fs::create_dir_all(&directory)?;
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(directory.join("content"))?;
                    use std::io::Write;
                    file.write_all(&bytes)?;
                    file.sync_all()?;
                    carried.path = format!("document://managed/{id}");
                }
                copied.sources.push(carried);
            }
            if !copied.sources.is_empty() {
                copied.generation = 1;
                Self::write_json(&target, &copied)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = fs::remove_dir_all(&managed_root);
            let _ = fs::remove_file(&target);
            return Err(error);
        }
        Ok(copied)
    }
}
