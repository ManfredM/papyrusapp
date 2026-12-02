//! Readable-text line counting at the chat-source capability boundary.

use crate::library_fs::File;
use std::io::Cursor;

use crate::local_sources::{AccessAttempt, LocalSourceStore, SourceError, ToolAccessResult};

impl LocalSourceStore {
    /// REQ-PAP-083 / DET-PAP-053: scan one readable attached text source for
    /// its logical line count without returning or retaining its contents.
    pub fn line_count(
        &self,
        document_id: &str,
        source_id: &str,
        relative: &str,
    ) -> ToolAccessResult {
        self.run_access(
            document_id,
            "line_count",
            source_id,
            relative,
            AccessAttempt::default(),
            || {
                let (generation, source) = self.snapshot_source(document_id, source_id)?;
                let (text, actual) = if source.is_document() {
                    let (title, projected) = self.referenced_text(&source)?;
                    if !relative.is_empty() && relative != title && relative != source.name {
                        return Err(SourceError::Argument(
                            "a referenced document's path must be empty or its title".into(),
                        ));
                    }
                    super::managed_files::count_lines(Cursor::new(projected.into_bytes()), &title)?
                } else {
                    let target = self.resolve(document_id, &source, relative, true)?;
                    if !target.is_file() {
                        return Err(SourceError::InvalidPath(
                            "path is not a regular file".into(),
                        ));
                    }
                    let display = if source.is_managed_file() || source.is_disk_file() {
                        source.name.clone()
                    } else {
                        target.to_string_lossy().to_string()
                    };
                    super::managed_files::count_lines(File::open(&target)?, &display)?
                };
                self.ensure_generation(document_id, generation)?;
                Ok((text, Some(actual), None))
            },
        )
    }
}
