//! Issue #1596: a library's signed history is walked without a length limit.
//!
//! The walk follows each generation's `parent` until it reaches the
//! generation it is looking for. The chain on disk is finite, so the walk
//! ends unless the chain loops. Brent's cycle detection catches a loop in
//! constant memory, so neither the history length nor the memory a check
//! needs has a bound below `u64::MAX` steps (far beyond 2^32).

/// Watches the generations an ancestry walk visits and refuses a loop.
pub(super) struct CycleGuard {
    mark: String,
    power: u64,
    steps: u64,
}

impl CycleGuard {
    /// Starts at the generation the walk begins from.
    pub(super) fn new(start: &str) -> Self {
        Self {
            mark: start.to_owned(),
            power: 1,
            steps: 0,
        }
    }

    /// Records one step to `generation`; an error means the chain loops.
    pub(super) fn visit(&mut self, generation: &str) -> Result<(), String> {
        if generation == self.mark {
            return Err("generation ancestry contains a cycle".into());
        }
        self.steps += 1;
        if self.steps == self.power {
            self.mark = generation.to_owned();
            self.power = self.power.saturating_mul(2);
            self.steps = 0;
        }
        Ok(())
    }
}

// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::super::indexed::validate_selection;
    use super::super::*;
    use super::CycleGuard;

    fn id(n: u64) -> String {
        format!("{n:032x}")
    }

    /// Walks `next` from `start` until it returns None (Ok(steps)) or the
    /// guard reports a loop (Err(steps taken before it did)).
    fn walk(start: u64, next: impl Fn(u64) -> Option<u64>) -> Result<u64, u64> {
        let mut guard = CycleGuard::new(&id(start));
        let mut cursor = start;
        let mut steps = 0u64;
        while let Some(parent) = next(cursor) {
            steps += 1;
            if guard.visit(&id(parent)).is_err() {
                return Err(steps);
            }
            cursor = parent;
        }
        Ok(steps)
    }

    #[test]
    fn ut_pap_967_ancestry_walk_has_no_length_limit_and_refuses_loops() {
        // CONFORMANCE: REQ-PAP-294 / UT-PAP-967
        // COUNTEREXAMPLE: an ancestry walk refuses a history longer than
        // 10,000 saved states, or a looping chain is walked forever.
        // A straight chain of 100,000 generations, ten times the old bound.
        assert_eq!(walk(100_000, |n| n.checked_sub(1)), Ok(100_000));
        // Loops of every tail and length are refused, within a few laps.
        for tail in [0u64, 1, 2, 7, 1_000, 20_000] {
            for length in [1u64, 2, 3, 64, 5_000, 30_000] {
                // 0..tail is the tail, then tail..tail+length loops back.
                let next = |n: u64| Some(if n + 1 == tail + length { tail } else { n + 1 });
                let steps = walk(0, next).expect_err("a loop must be refused");
                assert!(
                    steps <= 4 * (tail + length) + 4,
                    "tail {tail} length {length}: {steps} steps"
                );
            }
        }
        // A walk that returns to its start is a loop as well.
        assert!(walk(5, |n| Some(if n == 0 { 5 } else { n - 1 })).is_err());

        // The real check, on signed generation headers: a recorded selection
        // 10,050 saved states behind the newest is still an ancestor.
        let _environment = super::super::tests::ENVIRONMENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        std::fs::create_dir_all(&cache).unwrap();
        drop(
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap(),
        );
        let authority: Authority = read_json(&support.join(AUTHORITY_FILE)).unwrap();
        let previous = authority.cached_manifest.unwrap();
        let key = library_signing_key(&support).unwrap();
        let signed_child = |parent: &Manifest, generation: String| {
            let mut child = parent.clone();
            child.parent = Some(parent.generation.clone());
            child.generation = generation;
            child.signature =
                URL_SAFE_NO_PAD.encode(key.sign(&unsigned_manifest(&child).unwrap()).to_bytes());
            std::fs::write(
                package
                    .join("generations")
                    .join(format!("{}.json", child.generation)),
                serde_json::to_vec(&child).unwrap(),
            )
            .unwrap();
            child
        };
        let mut newest = previous.clone();
        for n in 1..=10_050u64 {
            newest = signed_child(&newest, format!("f{n:031x}"));
        }
        assert_eq!(validate_selection(&package, &previous, &newest), Ok(()));

        // A signed chain that loops back on itself is still refused.
        let first = signed_child(&previous, format!("e{:031x}", 1));
        let second = signed_child(&first, format!("e{:031x}", 2));
        let mut looping = first.clone();
        looping.parent = Some(second.generation.clone());
        looping.signature =
            URL_SAFE_NO_PAD.encode(key.sign(&unsigned_manifest(&looping).unwrap()).to_bytes());
        std::fs::write(
            package
                .join("generations")
                .join(format!("{}.json", looping.generation)),
            serde_json::to_vec(&looping).unwrap(),
        )
        .unwrap();
        let refused = validate_selection(&package, &previous, &second).unwrap_err();
        assert!(refused.contains("cycle"), "{refused}");
    }
}
