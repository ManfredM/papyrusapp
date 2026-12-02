use super::*;

/// REQ-PAP-240 / DET-PAP-227: one document-bound parent owns the joined batch.
pub struct CoordinationGuard {
    orchestrator: HelperOrchestrator,
    document_id: String,
    _ownership: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for CoordinationGuard {
    fn drop(&mut self) {
        self.orchestrator.stop_active(&self.document_id, "");
        self.orchestrator.finish_compose(&self.document_id);
        self.orchestrator
            .inner
            .coordinated
            .lock()
            .expect("coordinator")
            .remove(&self.document_id);
    }
}

impl HelperOrchestrator {
    /// REQ-PAP-240 / DET-PAP-227: every launched worker has one settlement path.
    pub async fn run_worker(
        &self,
        document_id: &str,
        job_id: &str,
        work: impl std::future::Future<Output = ()>,
    ) {
        use futures::FutureExt;
        match tokio::time::timeout(
            crate::llm::GENERATION_TIMEOUT,
            std::panic::AssertUnwindSafe(work).catch_unwind(),
        )
        .await
        {
            Err(_) => self.fail(document_id, job_id, "helper exceeded its two-hour deadline"),
            Ok(Err(_)) => self.fail(document_id, job_id, "helper stopped unexpectedly"),
            Ok(Ok(())) => {}
        }
        self.worker_finished(document_id, job_id);
    }

    /// Publish completion only when persistence accepted the exact staged body.
    pub fn finish_document_with<T>(
        &self,
        document_id: &str,
        body: &str,
        persist: impl FnOnce(&str) -> Result<T, String>,
    ) -> Result<(String, T), String> {
        self.with_state(document_id, body, |state| {
            let mut staged = state.clone();
            finish_ready(&mut staged).map_err(|error| format!("{error:?}"))?;
            let body = staged.body().to_owned();
            let saved = persist(&body)?;
            *state = staged;
            Ok((body, saved))
        })
    }

    pub async fn coordinate(&self, document_id: &str, hook: SpawnHook) -> CoordinationGuard {
        // REQ-PAP-240 / DET-PAP-227: another parent cannot replace this
        // document's hook or consume its cancellation/version state.
        let lease = self
            .inner
            .parent_leases
            .lock()
            .expect("parent leases")
            .entry(document_id.into())
            .or_default()
            .clone();
        let ownership = lease.lock_owned().await;
        self.inner
            .cancelled
            .lock()
            .expect("cancelled")
            .remove(document_id);
        self.inner
            .saved_versions
            .lock()
            .expect("saved versions")
            .remove(document_id);
        self.inner
            .adopted_bodies
            .lock()
            .expect("adopted bodies")
            .remove(document_id);
        self.inner
            .coordinated
            .lock()
            .expect("coordinator")
            .insert(document_id.into(), hook);
        CoordinationGuard {
            orchestrator: self.clone(),
            document_id: document_id.into(),
            _ownership: ownership,
        }
    }

    pub fn set_research_context(
        &self,
        document_id: &str,
        prompt: String,
        parent_tools: &[crate::llm::ToolSpec],
    ) {
        let readers = parent_tools
            .iter()
            .filter(|tool| {
                matches!(
                    tool.name.as_str(),
                    "list_directory" | "file_read" | "line_count" | "search_files"
                )
            })
            .cloned()
            .collect();
        self.inner
            .research_context
            .lock()
            .expect("research context")
            .insert(document_id.into(), (prompt, readers));
    }

    pub fn research_context(&self, document_id: &str) -> (String, Vec<crate::llm::ToolSpec>) {
        self.inner
            .research_context
            .lock()
            .expect("research context")
            .get(document_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn worker_finished(&self, document_id: &str, job_id: &str) {
        self.inner
            .finished_workers
            .lock()
            .expect("finished workers")
            .insert(task_key(document_id, job_id));
        self.emit(document_id, json!({"type":"helper_settled"}));
    }

    pub fn was_cancelled(&self, document_id: &str) -> bool {
        self.inner
            .cancelled
            .lock()
            .expect("cancelled")
            .contains(document_id)
    }

    pub fn is_coordinated(&self, document_id: &str) -> bool {
        self.inner
            .coordinated
            .lock()
            .expect("coordinator")
            .contains_key(document_id)
    }

    pub fn record_saved_version(
        &self,
        document_id: &str,
        body: &str,
        token: crate::store::VersionToken,
    ) {
        self.inner
            .saved_versions
            .lock()
            .expect("saved versions")
            .insert(document_id.into(), (body.into(), token));
    }

    pub fn saved_version(&self, document_id: &str) -> Option<(String, crate::store::VersionToken)> {
        self.inner
            .saved_versions
            .lock()
            .expect("saved versions")
            .get(document_id)
            .cloned()
    }

    /// REQ-PAP-240 (issue #1659): the current body the writer adopted when
    /// its report batch settled. The turn commits on that version when the
    /// stored document still holds it.
    pub fn adopted_body(&self, document_id: &str) -> Option<String> {
        self.inner
            .adopted_bodies
            .lock()
            .expect("adopted bodies")
            .get(document_id)
            .cloned()
    }

    pub fn fail(&self, document_id: &str, job_id: &str, error: &str) {
        self.fail_with_usage(document_id, job_id, error, None);
    }

    pub fn fail_with_usage(
        &self,
        document_id: &str,
        job_id: &str,
        error: &str,
        spent: Option<crate::llm::TokenUsage>,
    ) {
        let payload = self.with_state(document_id, "", |state| {
            let prior = state
                .job(job_id)
                .map(|job| job.usage.counted_calls())
                .unwrap_or(0);
            if prior == 0 {
                let mut usage = crate::llm::TurnUsage::default();
                usage.record(spent);
                state.record_usage(job_id, usage);
            }
            state.fail_job(job_id, error.chars().take(2048).collect());
            let job = state.job(job_id)?;
            Some(json!({"type": status_name(job.status), "job_id":job.id,
                "helper":job.helper_name, "title":job.title, "anchors":job.anchors,
                "error":job.error, "report_available":job.report.is_some()}))
        });
        if let Some(payload) = payload {
            self.emit(document_id, payload);
        }
    }

    async fn join_batch(
        &self,
        document_id: &str,
        mut result: Value,
    ) -> Result<(String, crate::llm::TurnUsage, Option<String>), crate::llm::LlmError> {
        let ids: Vec<String> = result["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|job| job["job_id"].as_str().map(str::to_owned))
            .collect();
        let mut events = self.subscribe();
        loop {
            if self
                .inner
                .cancelled
                .lock()
                .expect("cancelled")
                .contains(document_id)
            {
                return Err(crate::llm::LlmError::Protocol(
                    "parallel work was stopped".into(),
                ));
            }
            let workers_finished = ids.iter().all(|id| {
                self.inner
                    .finished_workers
                    .lock()
                    .expect("finished workers")
                    .contains(&task_key(document_id, id))
            });
            let snapshot = self.with_state(document_id, "", |state| {
                let jobs: Vec<&Job> = ids.iter().filter_map(|id| state.job(id)).collect();
                if !workers_finished
                    || jobs.len() != ids.len()
                    || jobs.iter().any(|job| {
                        matches!(
                            job.status,
                            JobStatus::Started | JobStatus::Running | JobStatus::Queued
                        )
                    })
                {
                    return None;
                }
                let mut usage = crate::llm::TurnUsage::default();
                for job in &jobs {
                    usage.merge(job.usage);
                }
                // REQ-PAP-240 (issue #1659): the writer gets an index of each
                // report and reads the texts with read_report, never whole.
                let values: Vec<Value> = jobs
                    .iter()
                    .map(|job| {
                        let mut entry = report_index(job);
                        entry["anchors"] = json!(job.anchors);
                        entry
                    })
                    .collect();
                Some((values, usage))
            });
            if let Some((jobs, usage)) = snapshot {
                let available = jobs
                    .iter()
                    .filter(|job| job["report_available"] == true)
                    .count();
                result["jobs"] = json!(jobs);
                result["settled"] = json!(true);
                result["available_reports"] = json!(available);
                result["instruction"] = json!(
                    "All assigned helpers have settled. You are now the only writer. Fulfil the ORIGINAL user request in its original language using the available reports and your earlier research. Explain material gaps without inventing missing findings. If no usable evidence exists, clearly explain the failure and leave the document unchanged. Do not start another batch for these same tasks. Helpers gathered and prepared information; they did not write the live page. The reports are not included: each job lists its size and sections; read them with read_report (job_id, and the offset of a section or of the next part). Read the current document with get_outline and read_element."
                );
                set_split(crate::helpers::SplitDecision::ReportsSettled);
                self.emit(document_id, json!({"type":"composing"}));
                // REQ-PAP-240 (issue #1659): the writer reads the document
                // through its tools, so its working copy becomes the current
                // body — later parent edits made while helpers ran included.
                let current = self.with_state(document_id, "", |state| state.body().to_string());
                let live = (!current.is_empty()).then_some(current);
                if let Some(body) = &live {
                    self.inner
                        .adopted_bodies
                        .lock()
                        .expect("adopted bodies")
                        .insert(document_id.into(), body.clone());
                }
                return Ok((result.to_string(), usage, live));
            }
            // Subscribe before checking state; any lag means re-read authoritative facts.
            match events.recv().await {
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(crate::llm::LlmError::Protocol(
                        "helper coordination closed".into(),
                    ))
                }
            }
        }
    }
}

pub async fn join_assigned(
    document_id: Option<&str>,
    name: &str,
    text: &str,
) -> Result<Option<(String, crate::llm::TurnUsage, Option<String>)>, crate::llm::LlmError> {
    if !matches!(name, "plan_work" | "assign_helpers") {
        return Ok(None);
    }
    let Some(document_id) = document_id else {
        return Ok(None);
    };
    let orch = current();
    if !orch.is_coordinated(document_id) {
        return Ok(None);
    }
    let Ok(result) = serde_json::from_str::<Value>(text) else {
        return Ok(None);
    };
    if !result["jobs"]
        .as_array()
        .is_some_and(|jobs| !jobs.is_empty())
    {
        return Ok(None);
    }
    orch.join_batch(document_id, result).await.map(Some)
}

pub fn report_job_pending(document_id: Option<&str>) -> bool {
    let (Some(document_id), Ok(id)) = (document_id, CURRENT_JOB.try_with(Clone::clone)) else {
        return false;
    };
    current().with_state(document_id, "", |state| {
        state.job(&id).is_some_and(|job| job.report.is_none())
    })
}

pub fn report_job_submitted(document_id: Option<&str>) -> bool {
    let (Some(document_id), Ok(id)) = (document_id, CURRENT_JOB.try_with(Clone::clone)) else {
        return false;
    };
    current().with_state(document_id, "", |state| {
        state.job(&id).is_some_and(|job| job.report.is_some())
    })
}

#[cfg(test)]
mod coordinated_tests {
    use super::*;
    use crate::llm::{TokenUsage, TurnUsage};

    #[test]
    fn ut_pap_334_research_readers_preserve_parent_admission_and_document_scope() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: helpers regain a reader the parent was forbidden to use, gain a write tool, or inherit another document's source context.
        let orch = HelperOrchestrator::new();
        let tools: Vec<crate::llm::ToolSpec> = [
            "file_read",
            "replace_document",
            "search_files",
            "list_directory",
            "line_count",
            "assign_helpers",
        ]
        .into_iter()
        .map(|name| crate::llm::ToolSpec {
            name: name.into(),
            description: format!("allowed-{name}"),
            parameters: json!({"type":"object","properties":{}}),
        })
        .collect();
        orch.set_research_context("one", "source sentinel".into(), &tools);
        orch.set_research_context("two", "other sentinel".into(), &[]);
        let (prompt, readers) = orch.research_context("one");
        assert_eq!(prompt, "source sentinel");
        assert_eq!(
            readers.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            vec!["file_read", "search_files", "list_directory", "line_count"]
        );
        for reader in readers {
            let parent = tools.iter().find(|t| t.name == reader.name).unwrap();
            assert_eq!(reader.description, parent.description);
            assert_eq!(reader.parameters, parent.parameters);
        }
        let (other, readers) = orch.research_context("two");
        assert_eq!(other, "other sentinel");
        assert!(readers.is_empty());
        assert!(orch.research_context("unknown").1.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn ut_pap_334_deadline_drops_work_and_joins_successful_sibling() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: a timed-out or panicked worker leaves the batch active or erases its sibling's accepted report.
        struct Dropped(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let orch = HelperOrchestrator::new();
        let _owner = orch.coordinate("deadline", Arc::new(|_, _| {})).await;
        let batch = orch.assign_from_json("deadline", "", &json!([
            {"title":"accepted","instruction":"first"}, {"title":"timeout","instruction":"second"}, {"title":"panic","instruction":"third"}
        ])).unwrap();
        let ids: Vec<String> = batch["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["job_id"].as_str().unwrap().into())
            .collect();
        orch.submit_report_from_json("deadline", "", &ids[0], "KEPT EVIDENCE")
            .unwrap();
        orch.finish_document("deadline", "").unwrap();
        orch.worker_finished("deadline", &ids[0]);
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signal = dropped.clone();
        let worker = orch.run_worker("deadline", &ids[1], async move {
            let _drop = Dropped(signal);
            std::future::pending::<()>().await;
        });
        tokio::pin!(worker);
        tokio::select! { _ = &mut worker => panic!("finished early"), _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {} }
        assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));
        tokio::time::advance(crate::llm::GENERATION_TIMEOUT).await;
        worker.await;
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        orch.run_worker("deadline", &ids[2], async {
            panic!("synthetic worker panic")
        })
        .await;
        let (text, _, _) = orch.join_batch("deadline", batch).await.unwrap();
        let result: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(result["available_reports"], 1);
        assert_eq!(result["jobs"][0]["report_bytes"], "KEPT EVIDENCE".len());
        assert_eq!(
            orch.read_report("deadline", &ids[0], 0).unwrap(),
            "KEPT EVIDENCE"
        );
        assert_eq!(result["jobs"][1]["status"], "expired");
        assert_eq!(
            result["jobs"][1]["error"],
            "helper exceeded its two-hour deadline"
        );
        assert_eq!(result["jobs"][2]["status"], "expired");
        assert_eq!(result["jobs"][2]["error"], "helper stopped unexpectedly");
        assert!(!orch.with_state("deadline", "", |state| state.jobs_active()));
    }

    #[test]
    fn ut_pap_334_failed_persistence_cannot_publish_passage_completion() {
        // CONFORMANCE: REQ-PAP-242 / UT-PAP-334
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: failed storage marks an unsaved passage completed and the parent publishes that imaginary current body.
        let orch = HelperOrchestrator::new();
        let body = "<p data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">Before</p>";
        let batch = orch
            .assign_from_json(
                "save",
                body,
                &json!([{"helper":"Writer","anchors":["aaaaaaaaaaaaaaaa"],"instruction":"edit"}]),
            )
            .unwrap();
        let id = batch["jobs"][0]["job_id"].as_str().unwrap();
        let err = orch.submit_from_json("save", body, id, &json!([{"target":"aaaaaaaaaaaaaaaa","edit":{"op":"replace","html":"<p data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">After</p>"},"expected_generation":0,"intent":"reword","because":"new wording"}])).unwrap_err();
        assert!(err.contains("do not write the live document"));
        assert_eq!(
            orch.with_state("save", body, |s| s.body().to_string()),
            body
        );
        let (saved, _) = orch
            .finish_document_with("save", body, |next| {
                assert_eq!(next, body);
                Ok(())
            })
            .unwrap();
        assert_eq!(saved, body);
        assert!(!orch.with_state("save", body, |s| s.body().contains("After")));
    }

    #[tokio::test]
    async fn ut_pap_334_join_preserves_order_fields_failure_and_usage() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: a failure erases a sibling, a prior batch leaks into results,
        // or a body-ready flag wakes the parent before worker persistence finishes.
        let orch = HelperOrchestrator::new();
        let _owner = orch.coordinate("doc", Arc::new(|_, _| {})).await;
        let previous = orch
            .assign_from_json("doc", "", &json!([{"title":"Old", "instruction":"old"}]))
            .unwrap();
        let old = previous["jobs"][0]["job_id"].as_str().unwrap();
        orch.submit_report_from_json("doc", "", old, "OLD MUST NOT LEAK")
            .unwrap();
        orch.finish_document("doc", "").unwrap();
        orch.worker_finished("doc", old);
        let assigned = orch
            .assign_from_json(
                "doc",
                "",
                &json!([
                    {"helper":"One", "title":"First sentinel", "instruction":"first"},
                    {"helper":"Two", "title":"Second sentinel", "instruction":"second"}
                ]),
            )
            .unwrap();
        let one = assigned["jobs"][0]["job_id"].as_str().unwrap();
        let two = assigned["jobs"][1]["job_id"].as_str().unwrap();
        orch.submit_report_from_json("doc", "", one, "Evidence sentinel")
            .unwrap();
        let mut measured = TurnUsage::default();
        measured.record(Some(TokenUsage {
            total: Some(71),
            ..TokenUsage::default()
        }));
        orch.with_state("doc", "", |state| state.record_usage(one, measured));
        orch.finish_document("doc", "").unwrap();
        orch.fail("doc", two, "provider failure sentinel");
        orch.worker_finished("doc", two);
        let joined = orch.join_batch("doc", assigned.clone());
        tokio::pin!(joined);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(5), &mut joined)
                .await
                .is_err()
        );
        orch.worker_finished("doc", one);
        let (text, usage, body) = joined.await.unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["settled"], true);
        assert_eq!(value["available_reports"], 1);
        assert_eq!(value["jobs"].as_array().unwrap().len(), 2);
        for (i, id, helper, title, status, report, error, available) in [
            (
                0,
                one,
                "One",
                "First sentinel",
                "completed",
                Some("Evidence sentinel"),
                None,
                true,
            ),
            (
                1,
                two,
                "Two",
                "Second sentinel",
                "expired",
                None,
                Some("provider failure sentinel"),
                false,
            ),
        ] {
            let job = &value["jobs"][i];
            assert_eq!(job["job_id"], id, "job_id");
            assert_eq!(job["helper"], helper, "helper");
            assert_eq!(job["title"], title, "title");
            assert_eq!(job["anchors"], json!([]), "anchors");
            assert_eq!(job["status"], status, "status");
            assert_eq!(
                job["report_bytes"],
                report.map_or(0, str::len),
                "report size"
            );
            assert_eq!(
                orch.read_report("doc", id, 0).ok().as_deref(),
                report,
                "report read through read_report"
            );
            assert_eq!(job["error"], json!(error), "error");
            assert_eq!(job["report_available"], available, "availability");
        }
        assert!(!text.contains("OLD MUST NOT LEAK"));
        assert_eq!(body, None);
        assert_eq!(
            usage.tokens(),
            None,
            "a failed unmeasured call must not become a subtotal"
        );
        let snapshot = orch.list_jobs("doc", "");
        let failed = snapshot["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["job_id"] == two)
            .unwrap();
        assert_eq!(failed["status"], "expired");
        assert_eq!(failed["error"], "provider failure sentinel");
        assert_eq!(failed["report_available"], false);
        let replay = orch.backlog_events("doc", "");
        let failed = replay
            .iter()
            .find(|j| j["job_id"] == two && j["type"] == "expired")
            .unwrap();
        assert_eq!(failed["error"], "provider failure sentinel");
        assert_eq!(failed["report_available"], false);
    }

    #[tokio::test]
    async fn ut_pap_334_fail_with_usage_preserves_previously_recorded_requests() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // CONFORMANCE: REQ-PAP-308 / UT-PAP-334
        // COUNTEREXAMPLE: failure replaces the job account with only the last request.
        let orch = HelperOrchestrator::new();
        let _owner = orch.coordinate("doc", Arc::new(|_, _| {})).await;
        let assigned = orch
            .assign_from_json(
                "doc",
                "",
                &json!([{"helper":"One","title":"Read then fail","instruction":"read"}]),
            )
            .unwrap();
        let job_id = assigned["jobs"][0]["job_id"].as_str().unwrap().to_string();
        let measured = |total| {
            let mut usage = TurnUsage::default();
            usage.record(Some(TokenUsage {
                total: Some(total),
                ..TokenUsage::default()
            }));
            usage
        };
        let mut recorded = TurnUsage::default();
        recorded.merge(measured(100));
        recorded.merge(measured(50));
        orch.with_state("doc", "", |state| state.record_usage(&job_id, recorded));
        orch.fail_with_usage(
            "doc",
            &job_id,
            "helper failed after reads",
            Some(TokenUsage {
                total: Some(50),
                ..TokenUsage::default()
            }),
        );
        orch.worker_finished("doc", &job_id);
        let (_, usage, _) = orch.join_batch("doc", assigned).await.unwrap();
        assert_eq!(
            usage.counted_calls(),
            2,
            "failure must not drop the earlier helper request"
        );
        assert_eq!(usage.tokens(), Some(150));
        let snapshot = orch.with_state("doc", "", |state| {
            let job = state.job(&job_id).unwrap();
            (job.status, job.error.clone(), job.usage.counted_calls())
        });
        assert_eq!(snapshot.0, JobStatus::Expired);
        assert_eq!(snapshot.1.as_deref(), Some("helper failed after reads"));
        assert_eq!(snapshot.2, 2);
    }

    #[tokio::test]
    async fn ut_pap_334_same_document_parent_ownership_is_exclusive() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: a waiting parent clears the current cancellation flag,
        // replaces its hook, or another document waits on the same lease.
        let orch = HelperOrchestrator::new();
        let first_hook: SpawnHook = Arc::new(|_, _| {});
        let first = orch.coordinate("same", first_hook.clone()).await;
        orch.stop_active("same", "");
        let second_hook: SpawnHook = Arc::new(|_, _| {});
        let mut waiting = Box::pin(orch.coordinate("same", second_hook.clone()));
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        assert!(orch.was_cancelled("same"));
        assert!(Arc::ptr_eq(
            orch.inner.coordinated.lock().unwrap().get("same").unwrap(),
            &first_hook
        ));
        let other = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            orch.coordinate("other", Arc::new(|_, _| {})),
        )
        .await
        .unwrap();
        drop(first);
        let second = tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
            .await
            .unwrap();
        assert!(!orch.was_cancelled("same"));
        assert!(Arc::ptr_eq(
            orch.inner.coordinated.lock().unwrap().get("same").unwrap(),
            &second_hook
        ));
        assert!(orch.is_coordinated("other"));
        drop(second);
        assert!(!orch.is_coordinated("same"));
        assert!(orch.is_coordinated("other"));
        drop(other);
    }

    #[tokio::test]
    async fn ut_pap_334_join_stop_cancels_parent_and_keeps_other_document() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: cancelled batches synthesize, or cancelling one document stops another.
        let orch = HelperOrchestrator::new();
        let owner = orch.coordinate("one", Arc::new(|_, _| {})).await;
        let _other = orch.coordinate("two", Arc::new(|_, _| {})).await;
        let batch = orch
            .assign_from_json("one", "", &json!([{"title":"One", "instruction":"work"}]))
            .unwrap();
        orch.assign_from_json("two", "", &json!([{"title":"Two", "instruction":"work"}]))
            .unwrap();
        orch.stop_active("one", "");
        assert!(orch
            .join_batch("one", batch)
            .await
            .unwrap_err()
            .to_string()
            .contains("stopped"));
        assert!(orch.has_active("two"));
        drop(owner);
        assert!(!orch.has_active("one"));
        assert!(!orch.is_coordinated("one"));
        assert!(orch.is_coordinated("two"));
    }

    #[tokio::test]
    async fn ut_pap_999_settled_reports_are_an_index_read_in_pages() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-999
        // COUNTEREXAMPLE: the settled result embeds report texts or the
        // document body, a section offset points elsewhere, a part exceeds
        // the budget or splits a character, or the parts lose or repeat bytes.
        use crate::tools::READ_BUDGET;
        let body = format!("<p>{}</p>", "BODYSENTINEL".repeat(90_000));
        let orch = HelperOrchestrator::new();
        let _owner = orch.coordinate("big", Arc::new(|_, _| {})).await;
        orch.with_state("big", &body, |state| state.set_body(&body));
        let batch = orch
            .assign_from_json(
                "big",
                &body,
                &json!([
                    {"helper":"One","title":"Large","instruction":"a"},
                    {"helper":"Two","title":"Short","instruction":"b"},
                    {"helper":"Three","title":"Failed","instruction":"c"}
                ]),
            )
            .unwrap();
        let ids: Vec<String> = batch["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|job| job["job_id"].as_str().unwrap().to_string())
            .collect();
        // 300 KiB: 50 headed sections (Markdown and bold titles), filler
        // ending in a multi-byte character so a page cut must respect it.
        let mut large = String::new();
        let mut expected = Vec::new();
        for n in 0..50 {
            let heading = if n % 2 == 0 {
                format!("## Section {n} — Befund")
            } else {
                format!("**Title {n}**")
            };
            expected.push((heading.clone(), large.len()));
            large.push_str(&heading);
            large.push('\n');
            while large.len() < (n + 1) * 6_144 - 4 {
                large.push_str("REPORTTEXT ");
            }
            large.push_str("ü\n");
        }
        // submit_report trims; the fixture is already what it stores.
        let large = large.trim_end().to_string();
        assert!(large.len() > 4 * READ_BUDGET);
        orch.submit_report_from_json("big", "", &ids[0], &large)
            .unwrap();
        orch.submit_report_from_json("big", "", &ids[1], "Short finding")
            .unwrap();
        orch.finish_document("big", "").unwrap();
        orch.fail("big", &ids[2], "provider failure");
        for id in &ids {
            orch.worker_finished("big", id);
        }
        let (text, _, live) = orch.join_batch("big", batch).await.unwrap();
        assert_eq!(
            live.as_deref(),
            Some(body.as_str()),
            "the writer adopts the current body"
        );
        assert!(
            text.len() < 16 * 1024,
            "settled result is {} bytes",
            text.len()
        );
        assert!(!text.contains("BODYSENTINEL") && !text.contains("REPORTTEXT"));
        assert!(!text.contains("Short finding"));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert!(value.get("current_document").is_none());
        let instruction = value["instruction"].as_str().unwrap();
        for tool in ["read_report", "get_outline", "read_element"] {
            assert!(instruction.contains(tool), "instruction names {tool}");
        }
        let jobs = value["jobs"].as_array().unwrap();
        let expect = [
            (
                &ids[0],
                "One",
                "Large",
                "completed",
                Value::Null,
                true,
                large.len(),
            ),
            (&ids[1], "Two", "Short", "completed", Value::Null, true, 13),
            (
                &ids[2],
                "Three",
                "Failed",
                "expired",
                json!("provider failure"),
                false,
                0,
            ),
        ];
        assert_eq!(jobs.len(), 3);
        for (job, (id, helper, title, status, error, available, bytes)) in jobs.iter().zip(expect) {
            assert_eq!(job["job_id"], id.as_str());
            assert_eq!(job["helper"], helper);
            assert_eq!(job["title"], title);
            assert_eq!(job["status"], status);
            assert_eq!(job["error"], error);
            assert_eq!(job["report_available"], available);
            assert_eq!(job["report_bytes"], bytes);
            assert_eq!(job["anchors"], json!([]));
            assert!(job.get("report").is_none() && job.get("records").is_none());
        }
        assert_eq!(jobs[1]["sections"], json!([]));
        assert_eq!(jobs[2]["sections"], json!([]));
        let sections = jobs[0]["sections"].as_array().unwrap();
        assert_eq!(
            sections.len(),
            super::REPORT_SECTIONS,
            "at most 40 sections"
        );
        for (section, (heading, offset)) in sections.iter().zip(&expected) {
            assert_eq!(section["heading"], heading.as_str());
            assert_eq!(section["offset"], *offset);
        }
        // The large report, part by part, through the model-facing tool.
        crate::helpers::scope(orch.clone(), async {
            let read = |offset: usize| {
                crate::helpers::dispatch_helper_tool(
                    "read_report",
                    &json!({"job_id": ids[0], "offset": offset}),
                    Some("big"),
                    "",
                )
                .expect("read_report is a helper tool")
            };
            let mut rebuilt = String::new();
            let mut offset = 0usize;
            loop {
                let part = read(offset).unwrap();
                let (header, content) = part.split_once("\n\n").unwrap();
                assert!(content.len() <= READ_BUDGET);
                assert!(header.starts_with(&format!(
                    "Report {} is {} bytes; this part is bytes {offset}–",
                    ids[0],
                    large.len()
                )));
                rebuilt.push_str(content);
                match header.split("offset=").nth(1) {
                    Some(rest) => {
                        let next: usize = rest.split_whitespace().next().unwrap().parse().unwrap();
                        assert_eq!(next, offset + content.len());
                        offset = next;
                    }
                    None => {
                        assert!(header.ends_with("This is the last part."));
                        break;
                    }
                }
            }
            assert_eq!(rebuilt, large, "every byte once, in order");
            let (heading, at) = &expected[7];
            let part = read(*at).unwrap();
            assert!(part
                .split_once("\n\n")
                .unwrap()
                .1
                .starts_with(heading.as_str()));
            // A short report comes back whole; refusals name their reason.
            let short = crate::helpers::dispatch_helper_tool(
                "read_report",
                &json!({"job_id": ids[1]}),
                Some("big"),
                "",
            )
            .unwrap();
            assert_eq!(short.unwrap(), "Short finding");
        })
        .await;
        assert!(orch
            .read_report("big", "unknown", 0)
            .unwrap_err()
            .contains("no helper job"));
        assert!(orch
            .read_report("big", &ids[2], 0)
            .unwrap_err()
            .contains("no report"));
        assert!(orch
            .read_report("big", &ids[0], large.len())
            .unwrap_err()
            .contains("past the end"));
    }
}
