//! REQ-PAP-416 / DET-PAP-422 (issue #1746): Offer in the Store suggests its
//! card sentence with the Library's own summary model, written from the
//! document's current Library summary. Nothing is stored and nothing reaches
//! the Store; the sentence only fills the dialog's field.
use super::{LibraryPreparation, ModelRegistry};

/// The Store card's sentence limit (REQ-PAP-416).
pub(crate) const CARD_SENTENCE_LIMIT: usize = 140;

/// Why no sentence could be suggested; each has its own plain text in the app.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CardSentenceError {
    /// The document has no current Library summary to write from.
    NoSummary,
    /// Library preparation has no summary model chosen.
    NoModel,
    /// The model answered with nothing usable.
    NoSentence,
    /// The model request failed.
    ModelFailed(String),
}

impl CardSentenceError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NoSummary => "no_summary",
            Self::NoModel => "no_model",
            Self::NoSentence => "no_sentence",
            Self::ModelFailed(_) => "model_failed",
        }
    }
}

/// The stateless request: the system text and the user JSON.
pub(crate) fn card_sentence_request(
    title: &str,
    summary: &str,
    language: &str,
) -> (String, String) {
    let system = format!(
        "You write the one sentence shown on a document's card in the Papyrus Store. \
         Read the document's title and its library summary and answer with exactly one plain sentence \
         of at most {CARD_SENTENCE_LIMIT} characters that tells a reader what the document is for. \
         Write it in the language given as `language`. Use no Markdown, no quotes, no title and no list; \
         answer with the sentence only."
    );
    let user = serde_json::json!({
        "title": title,
        "summary": summary,
        "language": language,
        "max_characters": CARD_SENTENCE_LIMIT,
    })
    .to_string();
    (system, user)
}

/// The model's reply as the field's text: one line, without one pair of
/// surrounding quotes. It is never shortened; the dialog says when it is long.
pub(crate) fn card_sentence_reply(reply: &str) -> Result<String, CardSentenceError> {
    let line = reply.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut sentence = line.as_str();
    for (open, close) in [('"', '"'), ('“', '”'), ('\'', '\'')] {
        if sentence.chars().count() >= 2 && sentence.starts_with(open) && sentence.ends_with(close)
        {
            sentence = &sentence[open.len_utf8()..sentence.len() - close.len_utf8()];
            break;
        }
    }
    let sentence = sentence.trim();
    if sentence.is_empty() {
        return Err(CardSentenceError::NoSentence);
    }
    Ok(sentence.to_string())
}

impl LibraryPreparation {
    /// One suggested card sentence for `id`, from its current Library summary.
    pub(crate) async fn card_sentence(
        &self,
        models: &ModelRegistry,
        id: &str,
    ) -> Result<String, CardSentenceError> {
        let meta = self
            .store
            .read_meta(id)
            .map_err(|_| CardSentenceError::NoSummary)?;
        let summary = self.summary_metadata(&meta);
        let text = match (
            summary["state"].as_str(),
            summary["record"]["summary"].as_str(),
        ) {
            (Some("current"), Some(text)) if !text.trim().is_empty() => text.to_string(),
            _ => return Err(CardSentenceError::NoSummary),
        };
        let configuration = {
            let state = self.state.lock().expect("preparation state");
            state.configuration.clone().ok()
        };
        let Some(configuration) = configuration else {
            return Err(CardSentenceError::NoModel);
        };
        let Some(model) = configuration.model.as_ref() else {
            return Err(CardSentenceError::NoModel);
        };
        match self.shield_excludes(id, Some(&configuration)) {
            Ok(false) => {}
            Ok(true) => return Err(CardSentenceError::NoSummary),
            Err(error) => return Err(CardSentenceError::ModelFailed(error)),
        }
        let (system, user) = card_sentence_request(&meta.title, &text, &configuration.language);
        let (reply, _usage) = Self::generate_reading(models, model, system, user, None)
            .await
            .map_err(|error| CardSentenceError::ModelFailed(error.to_string()))?;
        card_sentence_reply(&reply)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, registry};
    use super::super::Configuration;
    use super::*;
    use crate::llm::{ScriptedClient, ToolChatResponse, ToolMessage};
    use std::sync::Arc;

    fn parts(request: &[ToolMessage]) -> (String, serde_json::Value) {
        let system = request
            .iter()
            .find_map(|m| match m {
                ToolMessage::System(text) => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        let user = request
            .iter()
            .find_map(|m| match m {
                ToolMessage::User(text) => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        (system, serde_json::from_str(&user).unwrap())
    }

    #[tokio::test]
    async fn ut_pap_1077_card_sentence_request_reply_and_refusals() {
        // CONFORMANCE: REQ-PAP-416 / UT-PAP-1077
        // COUNTEREXAMPLE: a stale summary is used, the model is asked without a
        // current summary, a long sentence is cut short, or a quoted sentence
        // keeps its quotes.

        // Reply: one line, one pair of surrounding quotes removed, never shortened.
        assert_eq!(
            card_sentence_reply("  A plan\nfor   the week.  ").unwrap(),
            "A plan for the week."
        );
        assert_eq!(
            card_sentence_reply("\"Quoted sentence.\"").unwrap(),
            "Quoted sentence."
        );
        assert_eq!(
            card_sentence_reply("“Curly sentence.”").unwrap(),
            "Curly sentence."
        );
        assert_eq!(
            card_sentence_reply("'Single sentence.'").unwrap(),
            "Single sentence."
        );
        assert_eq!(
            card_sentence_reply("It says \"yes\" twice.").unwrap(),
            "It says \"yes\" twice."
        );
        let long = "x".repeat(180);
        assert_eq!(card_sentence_reply(&long).unwrap().chars().count(), 180);
        assert_eq!(
            card_sentence_reply("   "),
            Err(CardSentenceError::NoSentence)
        );
        assert_eq!(
            card_sentence_reply("\"\""),
            Err(CardSentenceError::NoSentence)
        );

        let (_root, service, id) = fixture();
        service
            .store
            .update(
                &id,
                Some("Freelance offer"),
                Some("<h1>Offer</h1><p>Scope, days and rate.</p>"),
                "",
                None,
            )
            .unwrap();
        let client = Arc::new(ScriptedClient::with_tools(vec![
            ToolChatResponse::Message("**Offer** with scope, days and rate.".into()),
            ToolChatResponse::Message("“The total follows your client's scope and days.”".into()),
        ]));
        let mut entry = registry("gemini").snapshot().remove(0);
        entry.client = Some(client.clone());
        let models = ModelRegistry::fixed(vec![entry]);

        // Refusal before any summary: no model is asked.
        assert_eq!(
            service.card_sentence(&models, &id).await,
            Err(CardSentenceError::NoSummary)
        );
        assert!(client.requests().is_empty());

        // Refusal without a model, even before a summary exists: the summary is
        // checked first, so configure a model, summarise, then remove it below.
        service
            .configure(
                Configuration {
                    enabled: true,
                    model: Some(crate::library_preparation::tests::test_model(
                        "gemini/chosen",
                    )),
                    ..Default::default()
                },
                &models,
            )
            .unwrap();
        service.step(&models).await.unwrap();
        assert_eq!(
            service.summary_metadata(&service.store.read_meta(&id).unwrap())["state"],
            "current"
        );
        let stored = service.summary(&id).unwrap();

        // Request: title, current summary, language and the limit; no tools.
        let sentence = service.card_sentence(&models, &id).await.unwrap();
        assert_eq!(sentence, "The total follows your client's scope and days.");
        let requests = client.requests();
        assert_eq!(
            requests.len(),
            2,
            "one summary request, then one sentence request"
        );
        let (system, user) = parts(&requests[1]);
        assert!(system.contains("exactly one plain sentence"), "{system}");
        assert!(system.contains("at most 140 characters"), "{system}");
        assert!(system.contains("no Markdown, no quotes"), "{system}");
        let keys: Vec<_> = user.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys.len(), 4, "{user}");
        assert_eq!(user["title"], "Freelance offer");
        assert_eq!(user["summary"], "**Offer** with scope, days and rate.");
        assert_eq!(user["language"], "en");
        assert_eq!(user["max_characters"], 140);
        assert!(
            client.offered_tools()[1].is_empty(),
            "the sentence request offers no tools"
        );

        // A model error is model_failed and stores nothing.
        let failing = Arc::new(ScriptedClient::with_tools(vec![]));
        let mut entry = registry("gemini").snapshot().remove(0);
        entry.client = Some(failing);
        let broken = ModelRegistry::fixed(vec![entry]);
        assert!(matches!(
            service.card_sentence(&broken, &id).await,
            Err(CardSentenceError::ModelFailed(_))
        ));
        assert_eq!(service.summary(&id).unwrap(), stored);

        // Without a model: no_model, and the summary record is unchanged.
        service
            .configure(
                Configuration {
                    enabled: false,
                    model: None,
                    ..Default::default()
                },
                &models,
            )
            .unwrap();
        assert_eq!(
            service.card_sentence(&models, &id).await,
            Err(CardSentenceError::NoModel)
        );
        assert_eq!(service.summary(&id).unwrap(), stored);

        // A stale summary (the content changed since) is no_summary; no model asked.
        service
            .configure(
                Configuration {
                    enabled: true,
                    model: Some(crate::library_preparation::tests::test_model(
                        "gemini/chosen",
                    )),
                    ..Default::default()
                },
                &models,
            )
            .unwrap();
        let asked = client.requests().len();
        service
            .store
            .update(
                &id,
                None,
                Some("<h1>Offer</h1><p>Changed content.</p>"),
                "",
                None,
            )
            .unwrap();
        assert_eq!(
            service.card_sentence(&models, &id).await,
            Err(CardSentenceError::NoSummary)
        );
        assert_eq!(client.requests().len(), asked);
    }

    #[tokio::test]
    async fn ut_pap_1077_privacy_shield_blocks_hosted_card_sentence() {
        // CONFORMANCE: REQ-PAP-378 / UT-PAP-1077
        // COUNTEREXAMPLE: card_sentence forwards a Privacy-Shielded document's
        // cached summary to a hosted model, or fails open when choices.json is damaged.
        use super::super::tests::{fixture, registry, test_model_parts};
        use crate::shield::store::{set_document_choice, Choice};

        let (root, service, id) = fixture();
        let profile = root.path().join("profile");
        service
            .store
            .update(
                &id,
                Some("Patient Care Plan"),
                Some("<p>Follow-up for Ruth Keller scheduled.</p>"),
                "",
                None,
            )
            .unwrap();
        let local_client = Arc::new(ScriptedClient::with_tools(vec![
            ToolChatResponse::Message("Ruth Keller follow-up summary.".into()),
            ToolChatResponse::Message("Track follow-up visits for Ruth Keller.".into()),
        ]));
        let hosted_client = Arc::new(ScriptedClient::with_tools(vec![ToolChatResponse::Message(
            "Hosted leaked sentence.".into(),
        )]));
        let mut local_entry = registry("ollama").snapshot().remove(0);
        local_entry.client = Some(local_client.clone());
        let mut hosted_entry = registry("gemini").snapshot().remove(0);
        hosted_entry.client = Some(hosted_client.clone());
        let models = ModelRegistry::fixed(vec![local_entry, hosted_entry]);

        service
            .configure(
                Configuration {
                    enabled: true,
                    model: Some(test_model_parts("ollama", "chosen")),
                    ..Default::default()
                },
                &models,
            )
            .unwrap();
        service.step(&models).await.unwrap();
        set_document_choice(&profile, &id, Some(Choice::ReplaceAll)).unwrap();

        // Local ollama succeeds even with ReplaceAll.
        let local_sentence = service.card_sentence(&models, &id).await.unwrap();
        assert_eq!(local_sentence, "Track follow-up visits for Ruth Keller.");

        // Hosted gemini must refuse both ReplaceAll and KeepNames without sending any request.
        service
            .configure(
                Configuration {
                    enabled: true,
                    model: Some(test_model_parts("gemini", "chosen")),
                    ..Default::default()
                },
                &models,
            )
            .unwrap();
        for choice in [Choice::ReplaceAll, Choice::KeepNames] {
            set_document_choice(&profile, &id, Some(choice)).unwrap();
            assert_eq!(
                service.card_sentence(&models, &id).await,
                Err(CardSentenceError::NoSummary)
            );
            assert!(hosted_client.requests().is_empty());
        }

        // Unshielded document fails closed if choices.json is damaged.
        std::fs::write(
            profile.join("privacy-shield").join("choices.json"),
            b"{damaged",
        )
        .unwrap();
        assert!(service.card_sentence(&models, &id).await.is_err());
        assert!(hosted_client.requests().is_empty());
    }
}
