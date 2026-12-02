//! REQ-PAP-346 / DET-PAP-341: move progress is a memory-only projection.
use super::*;
use std::{cell::RefCell, sync::Arc};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MoveProgress {
    pub operation_id: String,
    pub phase: String,
    pub total_objects: Option<u64>,
    pub completed_objects: u64,
    pub percentage: Option<u8>,
    pub outcome: String,
    pub error: Option<String>,
}
type Snapshot = Arc<RwLock<Option<MoveProgress>>>;
thread_local! { static ACTIVE: RefCell<Option<Snapshot>> = const { RefCell::new(None) }; }
/// DET-PAP-341 (issue #1308): found items not yet written to the snapshot and
/// the time of the last write, so the walk writes at most once per 256 items
/// or 100 ms and always its exact final count.
struct SeenThrottle {
    pending: u64,
    last_write: Option<Instant>,
}
thread_local! { static SEEN: RefCell<SeenThrottle> = const { RefCell::new(SeenThrottle { pending: 0, last_write: None }) }; }
/// UT-PAP-796 / IT-PAP-309: every snapshot write, after the snapshot lock is
/// released, so a test barrier may hold the work while a poll reads status.
#[cfg(test)]
type Observer = Box<dyn FnMut(&MoveProgress) + Send>;
#[cfg(test)]
static OBSERVER: Mutex<Option<Observer>> = Mutex::new(None);
#[cfg(test)]
pub(super) fn observe(observer: impl FnMut(&MoveProgress) + Send + 'static) {
    *OBSERVER.lock().unwrap() = Some(Box::new(observer));
}
#[cfg(test)]
pub(super) fn stop_observing() {
    *OBSERVER.lock().unwrap() = None;
}
pub(super) struct Operation {
    snapshot: Snapshot,
    id: String,
}
impl Operation {
    pub fn start(snapshot: Snapshot) -> Result<Self, String> {
        let id = random_id()?;
        *snapshot.write().map_err(|e| e.to_string())? = Some(MoveProgress {
            operation_id: id.clone(),
            phase: "planning".into(),
            total_objects: None,
            completed_objects: 0,
            percentage: None,
            outcome: "running".into(),
            error: None,
        });
        ACTIVE.with(|active| *active.borrow_mut() = Some(snapshot.clone()));
        SEEN.with(|seen| {
            *seen.borrow_mut() = SeenThrottle {
                pending: 0,
                last_write: None,
            }
        });
        Ok(Self { snapshot, id })
    }
    pub fn finish<T>(&self, result: &Result<T, String>) {
        if let Ok(mut snapshot) = self.snapshot.write() {
            if let Some(progress) = snapshot.as_mut().filter(|p| p.operation_id == self.id) {
                progress.outcome = if result.is_ok() {
                    "succeeded"
                } else {
                    "failed"
                }
                .into();
                progress.phase = if result.is_ok() { "complete" } else { "failed" }.into();
                progress.error = result.as_ref().err().cloned();
                if result.is_ok() {
                    progress.percentage = Some(100);
                }
            }
        }
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        ACTIVE.with(|active| *active.borrow_mut() = None);
    }
}
fn update(change: impl FnOnce(&mut MoveProgress)) {
    let written = ACTIVE.with(|active| {
        let active = active.borrow();
        let mut snapshot = active.as_ref()?.write().ok()?;
        let progress = snapshot.as_mut()?;
        change(progress);
        Some(progress.clone())
    });
    #[cfg(test)]
    if let Some(written) = &written {
        if let Some(observer) = OBSERVER.lock().unwrap().as_mut() {
            observer(written);
        }
    }
    let _ = written;
}
/// Count items found while walking a tree whose size is not yet known
/// (issue #1308). Writes are throttled; [`flush_seen`] writes the rest.
pub(super) fn seen(count: u64) {
    let due = SEEN.with(|seen| {
        let mut seen = seen.borrow_mut();
        seen.pending = seen.pending.saturating_add(count);
        seen.pending >= 256
            || seen
                .last_write
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(100))
    });
    if due {
        flush_seen();
    }
}
/// Write every found item not yet reported.
pub(super) fn flush_seen() {
    let pending = SEEN.with(|seen| {
        let mut seen = seen.borrow_mut();
        let pending = seen.pending;
        seen.pending = 0;
        seen.last_write = Some(Instant::now());
        pending
    });
    if pending == 0 {
        return;
    }
    update(|p| {
        if p.total_objects.is_none() {
            p.completed_objects = p.completed_objects.saturating_add(pending);
        }
    });
}
pub(super) fn begin(phase: &str, total: usize) {
    flush_seen();
    SEEN.with(|seen| seen.borrow_mut().last_write = None);
    update(|p| {
        p.phase = phase.into();
        p.total_objects = Some(total as u64);
        p.completed_objects = 0;
        p.percentage = if total == 0 { None } else { Some(0) };
    });
}
pub(super) fn advance_by(count: u64) {
    if count == 0 {
        return;
    }
    update(|p| {
        p.completed_objects = p.completed_objects.saturating_add(count);
        p.percentage = p.total_objects.filter(|total| *total > 0).map(|total| {
            let done = p.completed_objects.min(total);
            (100 * done / total) as u8
        });
    });
}
pub(super) fn plan(total: usize) {
    begin("copying", total);
}
pub(super) fn completed() {
    advance_by(1);
}
/// Issue #1325: the change-history catch-up after a copy has no count; a move
/// shows this phase instead of the finished copy's 100%.
pub(super) fn catching_up() {
    update(|p| {
        p.phase = "catching-up".into();
        p.total_objects = None;
        p.completed_objects = 0;
        p.percentage = None;
    });
}
pub(super) fn phase(phase: &str) {
    update(|p| p.phase = phase.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_628_move_progress_counts_verified_objects_and_authority() {
        // CONFORMANCE: REQ-PAP-295 / UT-PAP-628
        // COUNTEREXAMPLE: verification stays at 99 with the copy total while
        // later work has no count of its own, or a zero total invents a percentage.
        for total in [0, 1, 4] {
            let snapshot = Arc::new(RwLock::new(None));
            let operation = Operation::start(snapshot.clone()).unwrap();
            assert_eq!(
                snapshot.read().unwrap().clone().unwrap(),
                MoveProgress {
                    operation_id: operation.id.clone(),
                    phase: "planning".into(),
                    total_objects: None,
                    completed_objects: 0,
                    percentage: None,
                    outcome: "running".into(),
                    error: None,
                }
            );
            seen(total as u64);
            let counted = snapshot.read().unwrap().clone().unwrap();
            assert_eq!(counted.total_objects, None);
            assert_eq!(counted.completed_objects, total as u64);
            assert_eq!(counted.percentage, None);
            begin("planning", total);
            let prepared = snapshot.read().unwrap().clone().unwrap();
            assert_eq!(prepared.phase, "planning");
            assert_eq!(prepared.completed_objects, 0);
            assert_eq!(prepared.percentage, if total == 0 { None } else { Some(0) });
            for i in 0..total {
                completed();
                let p = snapshot.read().unwrap().clone().unwrap();
                assert_eq!(p.completed_objects, (i + 1) as u64);
                assert_eq!(p.percentage, Some((100 * (i + 1) / total) as u8));
            }
            begin("copying", total);
            let copying = snapshot.read().unwrap().clone().unwrap();
            assert_eq!(copying.phase, "copying");
            assert_eq!(copying.completed_objects, 0);
            assert_eq!(copying.percentage, if total == 0 { None } else { Some(0) });
            for _ in 0..total {
                completed();
            }
            begin("verifying", total);
            let verifying = snapshot.read().unwrap().clone().unwrap();
            assert_eq!(verifying.phase, "verifying");
            assert_eq!(verifying.total_objects, Some(total as u64));
            assert_eq!(verifying.completed_objects, 0);
            assert_eq!(
                verifying.percentage,
                if total == 0 { None } else { Some(0) }
            );
            if total > 0 {
                advance_by(total as u64);
                let done = snapshot.read().unwrap().clone().unwrap();
                assert_eq!(done.completed_objects, total as u64);
                assert_eq!(done.percentage, Some(100));
            }
            phase("selecting");
            operation.finish::<()>(&Err("destination unavailable".into()));
            let failed = snapshot.read().unwrap().clone().unwrap();
            assert_eq!(
                failed,
                MoveProgress {
                    operation_id: operation.id.clone(),
                    phase: "failed".into(),
                    total_objects: Some(total as u64),
                    completed_objects: total as u64,
                    percentage: if total == 0 { None } else { Some(100) },
                    outcome: "failed".into(),
                    error: Some("destination unavailable".into()),
                }
            );
            operation.finish(&Ok(()));
            let complete = snapshot.read().unwrap().clone().unwrap();
            assert_eq!(
                complete,
                MoveProgress {
                    phase: "complete".into(),
                    outcome: "succeeded".into(),
                    error: None,
                    percentage: Some(100),
                    ..failed
                }
            );
            let next = Operation::start(snapshot.clone()).unwrap();
            operation.finish::<()>(&Err("stale".into()));
            assert_eq!(
                snapshot.read().unwrap().as_ref().unwrap().operation_id,
                next.id
            );
            assert_eq!(
                snapshot.read().unwrap().as_ref().unwrap().outcome,
                "running"
            );
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerificationProgress {
    pub operation_id: String,
    pub phase: String,
    pub outcome: String,
    pub error: Option<String>,
}
type VerificationSnapshot = Arc<RwLock<Option<VerificationProgress>>>;
pub(super) struct VerificationOperation {
    snapshot: VerificationSnapshot,
    id: String,
}
impl VerificationOperation {
    pub fn start(snapshot: VerificationSnapshot) -> Result<Self, String> {
        let mut current = snapshot.write().map_err(|e| e.to_string())?;
        if current.as_ref().is_some_and(|p| p.outcome == "running") {
            return Err("Library verification is already running.".into());
        }
        let id = random_id()?;
        *current = Some(VerificationProgress {
            operation_id: id.clone(),
            phase: "waiting".into(),
            outcome: "running".into(),
            error: None,
        });
        drop(current);
        Ok(Self { snapshot, id })
    }
    pub fn verifying(&self) {
        if let Ok(mut current) = self.snapshot.write() {
            if let Some(p) = current.as_mut().filter(|p| p.operation_id == self.id) {
                p.phase = "verifying".into();
            }
        }
    }
    pub fn finish<T>(&self, result: &Result<T, String>) {
        if let Ok(mut current) = self.snapshot.write() {
            if let Some(p) = current.as_mut().filter(|p| p.operation_id == self.id) {
                p.phase = if result.is_ok() { "complete" } else { "failed" }.into();
                p.outcome = if result.is_ok() {
                    "succeeded"
                } else {
                    "failed"
                }
                .into();
                p.error = result.as_ref().err().cloned();
            }
        }
    }
}
impl Drop for VerificationOperation {
    fn drop(&mut self) {
        if let Ok(mut current) = self.snapshot.write() {
            if let Some(p) = current
                .as_mut()
                .filter(|p| p.operation_id == self.id && p.outcome == "running")
            {
                p.phase = "failed".into();
                p.outcome = "failed".into();
                p.error = Some(
                    "Library verification stopped before completion. Retry to continue.".into(),
                );
            }
        }
    }
}
