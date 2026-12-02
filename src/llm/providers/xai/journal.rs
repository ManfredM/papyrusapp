//! Serialized durable mutations shared by authoring and invalidation (DET-PAP-271).

use super::context::{protocol, Context};
use super::LlmError;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

#[derive(Clone)]
pub struct Journal {
    pub path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl Journal {
    pub fn new(path: &Path) -> Self {
        type Locks = Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>;
        static LOCKS: OnceLock<Locks> = OnceLock::new();
        let mut locks = LOCKS.get_or_init(Default::default).lock().unwrap();
        locks.retain(|_, lock| lock.strong_count() != 0);
        let lock = locks.get(path).and_then(Weak::upgrade).unwrap_or_default();
        locks.insert(path.to_owned(), Arc::downgrade(&lock));
        Self {
            path: path.to_owned(),
            lock,
        }
    }

    pub fn read(&self) -> Result<Option<Context>, LlmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| protocol("journal lock failed"))?;
        Context::load(&self.path)
    }

    /// A failed callback writes nothing. A successful remote side effect whose
    /// subsequent save fails leaves old ownership durable for idempotent retry.
    pub fn edit<T>(
        &self,
        edit: impl FnOnce(&mut Option<Context>) -> Result<T, LlmError>,
    ) -> Result<T, LlmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| protocol("journal lock failed"))?;
        let mut state = Context::load(&self.path)?;
        let value = edit(&mut state)?;
        if let Some(state) = state {
            state.save(&self.path)?;
        }
        Ok(value)
    }

    pub fn update<T>(
        &self,
        edit: impl FnOnce(&mut Context) -> Result<T, LlmError>,
    ) -> Result<T, LlmError> {
        self.edit(|state| {
            edit(
                state
                    .as_mut()
                    .ok_or_else(|| protocol("saved context disappeared"))?,
            )
        })
    }

    pub fn invalidate(&self) -> Result<(), LlmError> {
        self.edit(|state| {
            if let Some(state) = state {
                state.invalidate()?;
            }
            Ok(())
        })
    }
}
