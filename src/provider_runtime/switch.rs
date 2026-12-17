//! REQ-PAP-273 / DET-PAP-269 (issue #1628): a conversation owner's private
//! provider state never outlives a provider switch. The coordinator records
//! which provider ran the owner's last turn; a turn with another provider
//! first releases every provider's saved conversation for that owner.
use super::{ContextAction, ProviderHost, ProviderPolicy};
use crate::llm::ConversationKey;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn record_path(key: &ConversationKey) -> PathBuf {
    key.profile_dir
        .join("conversation-provider")
        .join(&key.document_id)
}

fn read_record(key: &ConversationKey) -> Result<Option<String>, String> {
    match crate::library_fs::read(record_path(key)) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).trim().to_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read the conversation's provider: {error}")),
    }
}

fn write_record(key: &ConversationKey, provider: &str) -> Result<(), String> {
    let path = record_path(key);
    let directory = path.parent().ok_or("conversation provider has no folder")?;
    let failure =
        |error: std::io::Error| format!("cannot record the conversation's provider: {error}");
    crate::library_fs::create_dir_all(directory).map_err(failure)?;
    let seq = NEXT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temporary = directory.join(format!(
        ".{}.{}.{}.tmp",
        key.document_id,
        std::process::id(),
        seq
    ));
    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temporary)?;
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&temporary)?;
        file.write_all(provider.as_bytes())?;
        file.sync_all()?;
        crate::library_fs::rename(&temporary, &path)
    })();
    if result.is_err() {
        let _ = crate::library_fs::remove_file(&temporary);
    }
    result.map_err(failure)
}

/// Forget the owner's recorded provider (the owner itself was deleted).
pub(crate) fn forget_conversation_provider(key: &ConversationKey) -> Result<(), String> {
    match crate::library_fs::remove_file(record_path(key)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot forget the conversation's provider: {error}"
        )),
    }
}

/// Settle the owner before `selected` binds: on a provider change, release
/// every provider's saved conversation for it, the selected provider's own
/// earlier one included. Call before acquiring the selected provider's lease.
pub async fn switch_conversation_provider(
    host: &ProviderHost,
    key: &ConversationKey,
    selected: &str,
) -> Result<(), String> {
    switch_conversation_provider_with(&super::policies(), host, key, selected).await
}

pub(crate) async fn switch_conversation_provider_with(
    policies: &[&dyn ProviderPolicy],
    host: &ProviderHost,
    key: &ConversationKey,
    selected: &str,
) -> Result<(), String> {
    let recorded = read_record(key)?;
    if recorded.as_deref() == Some(selected) {
        return Ok(());
    }
    for policy in policies {
        if !policy.holds_document_context(key) {
            continue;
        }
        let own = policy.provider() == selected;
        // Without a record (an owner older than issue #1628) the selected
        // provider's context is its own; its journal checks still apply.
        if own && recorded.is_none() {
            continue;
        }
        let released = async {
            let mut guard = policy
                .cleanup(host, &ContextAction::ReleaseDocument(key.clone()))
                .await?;
            guard.after_delete()?;
            guard.finish()
        }
        .await;
        if let Err(error) = released {
            if own {
                return Err(error);
            }
            // Not used in this turn; the next switch tries again.
            eprintln!(
                "[papyrus] earlier {} conversation not yet released after a provider switch: {error}",
                policy.provider()
            );
        }
    }
    write_record(key, selected)
}

#[cfg(test)]
mod tests {
    use super::super::{CleanupGuard, EmptyGuard};
    use super::*;
    use crate::identities::IdentityRegistry;
    use crate::model_registry::ModelRegistry;
    use std::sync::{Arc, Mutex};

    type Events = Arc<Mutex<Vec<String>>>;

    /// A provider whose held context is a file `<name>-context/<owner>.json`.
    struct Fake {
        name: &'static str,
        fail: Mutex<bool>,
        events: Events,
    }
    impl Fake {
        fn path(&self, key: &ConversationKey) -> PathBuf {
            key.profile_dir
                .join(format!("{}-context", self.name))
                .join(format!("{}.json", key.document_id))
        }
        fn hold(&self, key: &ConversationKey) {
            let path = self.path(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"{}").unwrap();
        }
    }
    #[async_trait::async_trait]
    impl ProviderPolicy for Fake {
        fn provider(&self) -> &'static str {
            self.name
        }
        fn holds_document_context(&self, key: &ConversationKey) -> bool {
            self.path(key).exists()
        }
        async fn cleanup(
            &self,
            _: &ProviderHost,
            action: &ContextAction,
        ) -> Result<Box<dyn CleanupGuard>, String> {
            let ContextAction::ReleaseDocument(key) = action else {
                panic!("a switch only releases one owner");
            };
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:{}", self.name, key.document_id));
            if *self.fail.lock().unwrap() {
                return Err(format!("{} unreachable", self.name));
            }
            std::fs::remove_file(self.path(key)).unwrap();
            Ok(Box::new(EmptyGuard))
        }
    }

    fn take(events: &Events) -> Vec<String> {
        std::mem::take(&mut *events.lock().unwrap())
    }

    #[tokio::test]
    async fn ut_pap_986_provider_switch_releases_every_provider_context() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-986
        // COUNTEREXAMPLE: Claude answers, Gemini answers, Claude answers again
        // and its old journal is replayed, or only Anthropic's state is cleared
        // while another provider's conversation survives the switch (#1628).
        let root = tempfile::tempdir().unwrap();
        let host = ProviderHost {
            models: Arc::new(ModelRegistry::fixed(vec![])),
            identities: Arc::new(
                IdentityRegistry::start(root.path(), crate::identities::Transport::Disabled)
                    .await
                    .unwrap(),
            ),
        };
        let profile = tempfile::tempdir().unwrap();
        let key = |id: &str| ConversationKey {
            profile_dir: profile.path().to_path_buf(),
            document_id: id.into(),
        };
        let (a, b) = (key("a"), key("b"));
        let events = Events::default();
        let fake = |name| Fake {
            name,
            fail: Mutex::new(false),
            events: events.clone(),
        };
        let fakes = [
            fake("anthropic"),
            fake("gemini"),
            fake("openai"),
            fake("xai"),
        ];
        let policies: Vec<&dyn ProviderPolicy> =
            fakes.iter().map(|f| f as &dyn ProviderPolicy).collect();
        let (anthropic, gemini, openai, xai) = (&fakes[0], &fakes[1], &fakes[2], &fakes[3]);
        let switch = |owner: &ConversationKey, selected: &'static str| {
            let (policies, host, owner) = (policies.clone(), host.clone(), owner.clone());
            async move { switch_conversation_provider_with(&policies, &host, &owner, selected).await }
        };

        // (1) No record: other providers' contexts go, the selected one's stays.
        anthropic.hold(&a);
        gemini.hold(&a);
        openai.hold(&a);
        switch(&a, "anthropic").await.unwrap();
        assert_eq!(take(&events), ["gemini:a", "openai:a"]);
        assert!(anthropic.path(&a).exists());
        assert!(!gemini.path(&a).exists() && !openai.path(&a).exists());
        assert_eq!(read_record(&a).unwrap().as_deref(), Some("anthropic"));

        // (2) Same provider again: nothing is released.
        gemini.hold(&a);
        switch(&a, "anthropic").await.unwrap();
        assert!(take(&events).is_empty());
        assert!(anthropic.path(&a).exists() && gemini.path(&a).exists());

        // (3) Anthropic → Gemini releases both (Gemini's is from before), and
        // back to Anthropic releases Gemini's and Anthropic's own old one.
        switch(&a, "gemini").await.unwrap();
        assert_eq!(take(&events), ["anthropic:a", "gemini:a"]);
        assert_eq!(read_record(&a).unwrap().as_deref(), Some("gemini"));
        anthropic.hold(&a); // stale journal surviving from the earlier stint
        gemini.hold(&a);
        switch(&a, "anthropic").await.unwrap();
        assert_eq!(take(&events), ["anthropic:a", "gemini:a"]);
        assert!(!anthropic.path(&a).exists() && !gemini.path(&a).exists());
        assert_eq!(read_record(&a).unwrap().as_deref(), Some("anthropic"));

        // (4) A provider holding nothing is never asked (xai, openai above).
        assert!(!xai.path(&a).exists());

        // (5) An unused provider's failure does not block; the selected
        // provider's failure does and keeps the record for the next attempt.
        gemini.hold(&a);
        *gemini.fail.lock().unwrap() = true;
        switch(&a, "openai").await.unwrap();
        assert_eq!(take(&events), ["gemini:a"]);
        assert_eq!(read_record(&a).unwrap().as_deref(), Some("openai"));
        assert!(switch(&a, "gemini").await.is_err());
        assert_eq!(take(&events), ["gemini:a"]);
        assert_eq!(read_record(&a).unwrap().as_deref(), Some("openai"));
        *gemini.fail.lock().unwrap() = false;
        switch(&a, "gemini").await.unwrap();
        assert_eq!(take(&events), ["gemini:a"]);
        assert_eq!(read_record(&a).unwrap().as_deref(), Some("gemini"));

        // (6) Owners keep separate records and contexts.
        anthropic.hold(&b);
        switch(&b, "anthropic").await.unwrap();
        assert!(take(&events).is_empty());
        assert_eq!(read_record(&a).unwrap().as_deref(), Some("gemini"));
        assert_eq!(read_record(&b).unwrap().as_deref(), Some("anthropic"));
        forget_conversation_provider(&b).unwrap();
        assert_eq!(read_record(&b).unwrap(), None);
        forget_conversation_provider(&b).unwrap();

        // (7) The real local journals release exactly their own owner.
        let real: [&dyn ProviderPolicy; 3] = [
            &crate::llm::anthropic::application::Policy,
            &crate::llm::deepseek::application::Policy,
            &crate::llm::moonshot::application::Policy,
        ];
        for policy in real {
            let directory = profile
                .path()
                .join(format!("{}-context", policy.provider()));
            std::fs::create_dir_all(&directory).unwrap();
            for owner in ["a", "b"] {
                std::fs::write(directory.join(format!("{owner}.json")), b"{}").unwrap();
            }
            assert!(policy.holds_document_context(&a), "{}", policy.provider());
            let mut guard = policy
                .cleanup(&host, &ContextAction::ReleaseDocument(a.clone()))
                .await
                .unwrap();
            guard.after_delete().unwrap();
            guard.finish().unwrap();
            drop(guard);
            assert!(!policy.holds_document_context(&a), "{}", policy.provider());
            assert!(directory.join("b.json").exists(), "{}", policy.provider());
        }
    }

    #[test]
    fn ut_pap_1256_concurrent_write_record_uses_unique_temp_files() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-1256
        // COUNTEREXAMPLE: concurrent stopped and follow-up turns for the same
        // owner collide on `.{document_id}.tmp` and fail with ENOENT (#2369).
        let profile = tempfile::tempdir().unwrap();
        let owner = ConversationKey {
            profile_dir: profile.path().to_path_buf(),
            document_id: "doc-race".into(),
        };
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|idx| {
                let owner = owner.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    for step in 0..25 {
                        let provider = if (idx + step) % 2 == 0 {
                            "openai"
                        } else {
                            "gemini"
                        };
                        write_record(&owner, provider).unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let recorded = read_record(&owner).unwrap().unwrap();
        assert!(recorded == "openai" || recorded == "gemini");
        let dir = record_path(&owner).parent().unwrap().to_path_buf();
        let stray_tmps: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(stray_tmps.is_empty(), "stray tmp files: {stray_tmps:?}");
    }
}
