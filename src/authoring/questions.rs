//! Agent clarifying-question tool (`ask_user`), pause/resume store, and
//! transcript persistence model (REQ-PAP-458 / DET-PAP-481, issue #2186).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use crate::llm::ToolSpec;
use crate::store::{AnsweredQuestion, QuestionExchange, QuestionExchangeOutcome};

pub const TOOL: &str = "ask_user";
pub const MIN_QUESTIONS: usize = 1;
pub const MAX_QUESTIONS: usize = 6;
pub const MIN_OPTIONS: usize = 2;
pub const MAX_OPTIONS: usize = 6;
pub const MAX_ID_CHARS: usize = 40;
pub const MAX_HEADER_CHARS: usize = 40;
pub const MAX_QUESTION_CHARS: usize = 300;
pub const MAX_OPTION_LABEL_CHARS: usize = 80;
pub const MAX_OPTION_DESC_CHARS: usize = 160;
pub const MAX_OTHER_CHARS: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct QuestionPrompt {
    pub request_id: String,
    pub questions: Vec<QuestionItem>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuestionSubmitAction {
    Submit,
    SkipAll,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubmittedAnswer {
    pub id: String,
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(default)]
    pub other: Option<String>,
    #[serde(default)]
    pub skipped: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct QuestionSubmission {
    pub action: QuestionSubmitAction,
    #[serde(default)]
    pub answers: Vec<SubmittedAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionResponseError {
    NotFound,
    InvalidInput(String),
}

impl std::fmt::Display for QuestionResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("clarifying question request is no longer pending"),
            Self::InvalidInput(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for QuestionResponseError {}

struct PendingQuestion {
    identity_scope: String,
    scope_id: String,
    questions: Vec<QuestionItem>,
    sender: oneshot::Sender<QuestionExchange>,
}

/// REQ-PAP-458 / DET-PAP-481: in-flight single-use waiters for `ask_user`
/// pauses, scoped to `(identity_scope, scope_id)` with no artificial timeout.
#[derive(Default)]
pub struct UserQuestionStore {
    pending: Mutex<HashMap<String, PendingQuestion>>,
}

impl UserQuestionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin(
        self: &Arc<Self>,
        identity_scope: &str,
        scope_id: &str,
        questions: Vec<QuestionItem>,
    ) -> (QuestionPrompt, UserQuestionWaiter) {
        let request_id = random_id();
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .expect("user questions lock poisoned")
            .insert(
                request_id.clone(),
                PendingQuestion {
                    identity_scope: identity_scope.to_string(),
                    scope_id: scope_id.to_string(),
                    questions: questions.clone(),
                    sender,
                },
            );
        let prompt = QuestionPrompt {
            request_id: request_id.clone(),
            questions,
        };
        let waiter = UserQuestionWaiter {
            request_id,
            receiver,
            store: self.clone(),
        };
        (prompt, waiter)
    }

    pub fn pending_for(&self, identity_scope: &str, scope_id: &str) -> Option<QuestionPrompt> {
        let pending = self.pending.lock().expect("user questions lock poisoned");
        pending
            .iter()
            .find(|(_, item)| item.identity_scope == identity_scope && item.scope_id == scope_id)
            .map(|(request_id, item)| QuestionPrompt {
                request_id: request_id.clone(),
                questions: item.questions.clone(),
            })
    }

    pub fn respond(
        &self,
        identity_scope: &str,
        scope_id: &str,
        request_id: &str,
        submission: QuestionSubmission,
    ) -> Result<QuestionExchange, QuestionResponseError> {
        let mut pending = self.pending.lock().expect("user questions lock poisoned");
        let Some(entry) = pending.get(request_id) else {
            return Err(QuestionResponseError::NotFound);
        };
        if entry.identity_scope != identity_scope || entry.scope_id != scope_id {
            return Err(QuestionResponseError::NotFound);
        }
        // Validate submission before removing the single-use entry so a bad
        // request (400) leaves the prompt active for correction.
        let exchange = validate_submission(&entry.questions, submission)
            .map_err(QuestionResponseError::InvalidInput)?;
        let entry = pending
            .remove(request_id)
            .expect("pending question checked");
        drop(pending);
        entry
            .sender
            .send(exchange.clone())
            .map_err(|_| QuestionResponseError::NotFound)?;
        Ok(exchange)
    }

    fn cancel(&self, request_id: &str) {
        self.pending
            .lock()
            .expect("user questions lock poisoned")
            .remove(request_id);
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, request_id: &str) -> bool {
        self.pending
            .lock()
            .expect("user questions lock poisoned")
            .contains_key(request_id)
    }
}

pub struct UserQuestionWaiter {
    request_id: String,
    receiver: oneshot::Receiver<QuestionExchange>,
    store: Arc<UserQuestionStore>,
}

impl UserQuestionWaiter {
    pub async fn resolve(self) -> Option<QuestionExchange> {
        // Wait indefinitely while the turn stays alive; Stop or disconnect
        // drops this future and runs `Drop` to cancel the pending request.
        let this = self;
        // Move `receiver` out via a manual destructure pattern isn't allowed
        // when `Drop` is implemented, so await `&mut` inside `let mut`.
        let mut this = this;
        (&mut this.receiver).await.ok()
    }
}

impl Drop for UserQuestionWaiter {
    fn drop(&mut self) {
        self.store.cancel(&self.request_id);
    }
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The tool offered to every main user-facing conversation (Documents, Styles, Library).
pub fn tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.into(),
        description: "Ask the user 1 to 6 short structured clarifying questions when a request is genuinely ambiguous or offers meaningful choices before proceeding. Each question has 2 to 6 choices (set recommended: true on at most one default option). Papyrus automatically adds an 'Other' free-text option and a 'Skip' option, so never include 'Other' as a choice. Do not call this when the user's intent is already clear.".into(),
        parameters: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": MIN_QUESTIONS,
                    "maxItems": MAX_QUESTIONS,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "id": {
                                "type": "string",
                                "description": "optional short identifier (1-40 chars); defaults to q1, q2, ..."
                            },
                            "header": {
                                "type": "string",
                                "description": "optional short label above the question (1-40 chars)"
                            },
                            "question": {
                                "type": "string",
                                "description": "clear question in the user's language (1-300 chars)"
                            },
                            "multi_select": {
                                "type": "boolean",
                                "description": "true to allow selecting multiple options; default false"
                            },
                            "options": {
                                "type": "array",
                                "minItems": MIN_OPTIONS,
                                "maxItems": MAX_OPTIONS,
                                "items": {
                                    "type": "object",
                                    "additionalProperties": false,
                                    "properties": {
                                        "label": {
                                            "type": "string",
                                            "description": "short choice label (1-80 chars)"
                                        },
                                        "description": {
                                            "type": "string",
                                            "description": "optional short explanation (1-160 chars)"
                                        },
                                        "recommended": {
                                            "type": "boolean",
                                            "description": "optional; mark at most one option per question as recommended"
                                        }
                                    },
                                    "required": ["label"]
                                }
                            }
                        },
                        "required": ["question", "options"]
                    }
                }
            },
            "required": ["questions"]
        }),
    }
}

fn bounded_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    max_chars: usize,
    context: &str,
) -> Result<Option<String>, String> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(text) = raw.as_str() else {
        return Err(format!("{context} '{key}' must be a string"));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(format!("{context} '{key}' must not be empty"));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!(
            "{context} '{key}' must be at most {max_chars} characters"
        ));
    }
    Ok(Some(trimmed.to_string()))
}

pub fn parse_questions(arguments: &Value) -> Result<Vec<QuestionItem>, String> {
    let Some(root) = arguments.as_object() else {
        return Err("ask_user arguments must be a JSON object".into());
    };
    for key in root.keys() {
        if key != "questions" {
            return Err(format!("ask_user received unexpected property '{key}'"));
        }
    }
    let Some(list) = root.get("questions").and_then(Value::as_array) else {
        return Err("questions must be an array of 1 to 6 questions".into());
    };
    if list.len() < MIN_QUESTIONS || list.len() > MAX_QUESTIONS {
        return Err(format!(
            "questions must contain between {MIN_QUESTIONS} and {MAX_QUESTIONS} entries"
        ));
    }

    let mut seen_ids = HashSet::new();
    let mut parsed = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        let context = format!("question {}", index + 1);
        let Some(obj) = item.as_object() else {
            return Err(format!("{context} must be an object"));
        };
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "id" | "header" | "question" | "multi_select" | "options"
            ) {
                return Err(format!("{context} received unexpected property '{key}'"));
            }
        }
        let id = bounded_string(obj, "id", MAX_ID_CHARS, &context)?
            .unwrap_or_else(|| format!("q{}", index + 1));
        if !seen_ids.insert(id.clone()) {
            return Err(format!("duplicate question id '{id}'"));
        }
        let header = bounded_string(obj, "header", MAX_HEADER_CHARS, &context)?;
        let question = bounded_string(obj, "question", MAX_QUESTION_CHARS, &context)?
            .ok_or_else(|| format!("{context} requires a non-empty 'question'"))?;
        let multi_select = match obj.get("multi_select") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(format!("{context} 'multi_select' must be boolean")),
        };
        let Some(raw_options) = obj.get("options").and_then(Value::as_array) else {
            return Err(format!("{context} requires an 'options' array"));
        };
        if raw_options.len() < MIN_OPTIONS || raw_options.len() > MAX_OPTIONS {
            return Err(format!(
                "{context} must have between {MIN_OPTIONS} and {MAX_OPTIONS} options"
            ));
        }

        let mut seen_labels = HashSet::new();
        let mut recommended_count = 0usize;
        let mut options = Vec::with_capacity(raw_options.len());
        for (opt_index, raw_opt) in raw_options.iter().enumerate() {
            let opt_ctx = format!("{context} option {}", opt_index + 1);
            let Some(opt_obj) = raw_opt.as_object() else {
                return Err(format!("{opt_ctx} must be an object"));
            };
            for key in opt_obj.keys() {
                if !matches!(key.as_str(), "label" | "description" | "recommended") {
                    return Err(format!("{opt_ctx} received unexpected property '{key}'"));
                }
            }
            let label = bounded_string(opt_obj, "label", MAX_OPTION_LABEL_CHARS, &opt_ctx)?
                .ok_or_else(|| format!("{opt_ctx} requires a non-empty 'label'"))?;
            if !seen_labels.insert(label.to_lowercase()) {
                return Err(format!("{context} has duplicate option label '{label}'"));
            }
            let description =
                bounded_string(opt_obj, "description", MAX_OPTION_DESC_CHARS, &opt_ctx)?;
            let recommended = match opt_obj.get("recommended") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err(format!("{opt_ctx} 'recommended' must be boolean")),
            };
            if recommended {
                recommended_count += 1;
            }
            options.push(QuestionOption {
                label,
                description,
                recommended,
            });
        }
        if recommended_count > 1 {
            return Err(format!(
                "{context} can mark at most one option as recommended"
            ));
        }
        parsed.push(QuestionItem {
            id,
            header,
            question,
            multi_select,
            options,
        });
    }
    Ok(parsed)
}

fn validate_submission(
    questions: &[QuestionItem],
    submission: QuestionSubmission,
) -> Result<QuestionExchange, String> {
    if submission.action == QuestionSubmitAction::SkipAll {
        let skipped = questions
            .iter()
            .map(|q| AnsweredQuestion {
                id: q.id.clone(),
                header: q.header.clone(),
                question: q.question.clone(),
                multi_select: q.multi_select,
                selected: Vec::new(),
                other: None,
                skipped: true,
            })
            .collect();
        return Ok(QuestionExchange {
            questions: skipped,
            outcome: QuestionExchangeOutcome::Skipped,
        });
    }

    let mut by_id: HashMap<&str, &SubmittedAnswer> = HashMap::new();
    for answer in &submission.answers {
        let id = answer.id.trim();
        if !questions.iter().any(|q| q.id == id) {
            return Err(format!("unknown question id '{id}'"));
        }
        if by_id.insert(id, answer).is_some() {
            return Err(format!("duplicate answer for question '{id}'"));
        }
    }

    let mut answered = Vec::with_capacity(questions.len());
    let mut all_skipped = true;
    for q in questions {
        let Some(sub) = by_id.get(q.id.as_str()) else {
            return Err(format!("missing answer for question '{}'", q.id));
        };
        if sub.skipped {
            answered.push(AnsweredQuestion {
                id: q.id.clone(),
                header: q.header.clone(),
                question: q.question.clone(),
                multi_select: q.multi_select,
                selected: Vec::new(),
                other: None,
                skipped: true,
            });
            continue;
        }
        all_skipped = false;
        let allowed: HashSet<&str> = q.options.iter().map(|opt| opt.label.as_str()).collect();
        let mut selected = Vec::new();
        let mut seen = HashSet::new();
        for raw_choice in &sub.selected {
            let trimmed = raw_choice.trim();
            if !allowed.contains(trimmed) {
                return Err(format!(
                    "question '{}' has unknown option '{trimmed}'",
                    q.id
                ));
            }
            if seen.insert(trimmed.to_string()) {
                selected.push(trimmed.to_string());
            }
        }
        let other = match sub.other.as_deref().map(str::trim) {
            Some("") | None => None,
            Some(text) => {
                if text.chars().count() > MAX_OTHER_CHARS {
                    return Err(format!(
                        "question '{}' custom answer must be at most {MAX_OTHER_CHARS} characters",
                        q.id
                    ));
                }
                Some(text.to_string())
            }
        };
        if !q.multi_select {
            if selected.len() > 1 {
                return Err(format!(
                    "single-select question '{}' accepts at most one option",
                    q.id
                ));
            }
            if !selected.is_empty() && other.is_some() {
                return Err(format!(
                    "single-select question '{}' accepts either an option or 'other', not both",
                    q.id
                ));
            }
        }
        if selected.is_empty() && other.is_none() {
            return Err(format!(
                "question '{}' requires at least one choice, 'other' text, or skip",
                q.id
            ));
        }
        answered.push(AnsweredQuestion {
            id: q.id.clone(),
            header: q.header.clone(),
            question: q.question.clone(),
            multi_select: q.multi_select,
            selected,
            other,
            skipped: false,
        });
    }

    Ok(QuestionExchange {
        questions: answered,
        outcome: if all_skipped {
            QuestionExchangeOutcome::Skipped
        } else {
            QuestionExchangeOutcome::Answered
        },
    })
}

/// Turn-scoped clarifying-question tracker shared between the HTTP route and
/// the authoring tool loop via a task-local.
pub struct TurnQuestions {
    store: Arc<UserQuestionStore>,
    identity_scope: String,
    scope_id: String,
    exchanges: Mutex<Vec<QuestionExchange>>,
}

pub type Shared = Arc<TurnQuestions>;

pub fn new_turn(store: Arc<UserQuestionStore>, identity_scope: String, scope_id: String) -> Shared {
    Arc::new(TurnQuestions {
        store,
        identity_scope,
        scope_id,
        exchanges: Mutex::new(Vec::new()),
    })
}

impl TurnQuestions {
    pub fn exchanges(&self) -> Vec<QuestionExchange> {
        self.exchanges
            .lock()
            .expect("turn questions lock poisoned")
            .clone()
    }

    fn record(&self, exchange: QuestionExchange) {
        self.exchanges
            .lock()
            .expect("turn questions lock poisoned")
            .push(exchange);
    }
}

tokio::task_local! {
    static TURN_QUESTIONS: Shared;
}

/// Run `future` with the turn's question tracker reachable from the tool loop.
pub async fn scope<F: Future>(shared: Shared, future: F) -> F::Output {
    TURN_QUESTIONS.scope(shared, future).await
}

fn current() -> Option<Shared> {
    TURN_QUESTIONS.try_with(Arc::clone).ok()
}

/// Dispatch `ask_user` inside the active conversation loop.
pub async fn dispatch(arguments: &Value, events: &UnboundedSender<Value>) -> String {
    let Some(shared) = current() else {
        return "error: ask_user is not available for this request".into();
    };
    let questions = match parse_questions(arguments) {
        Ok(items) => items,
        Err(reason) => return format!("error: {reason}"),
    };
    let (prompt, waiter) = shared
        .store
        .begin(&shared.identity_scope, &shared.scope_id, questions);
    let _ = events.send(json!({
        "type": "user_question_required",
        "request_id": &prompt.request_id,
        "questions": &prompt.questions,
    }));
    let Some(exchange) = waiter.resolve().await else {
        return "error: question was cancelled".into();
    };
    shared.record(exchange.clone());
    let _ = events.send(json!({
        "type": "user_question_resolved",
        "request_id": &prompt.request_id,
        "exchange": &exchange,
    }));
    let status = match exchange.outcome {
        QuestionExchangeOutcome::Answered => "answered",
        QuestionExchangeOutcome::Skipped => "skipped",
        QuestionExchangeOutcome::Cancelled => "cancelled",
    };
    let note = match exchange.outcome {
        QuestionExchangeOutcome::Skipped => {
            "The user skipped these questions; proceed with sensible defaults."
        }
        _ => "Use the user's answers below to continue.",
    };
    let answers: Vec<Value> = exchange
        .questions
        .iter()
        .map(|q| {
            json!({
                "id": q.id,
                "question": q.question,
                "selected": q.selected,
                "other": q.other,
                "skipped": q.skipped,
            })
        })
        .collect();
    json!({
        "status": status,
        "answers": answers,
        "note": note,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ChatTurn;

    /// CONFORMANCE: REQ-PAP-458 / UT-PAP-1200
    /// COUNTEREXAMPLE: invalid question counts/lengths/duplicates pause the turn,
    /// wrong identity or document answers a prompt, validation error consumes
    /// the prompt, or a dropped waiter stays resident in UserQuestionStore.
    #[tokio::test]
    async fn ut_pap_1200_question_validation_store_and_scope() {
        let valid = json!({
            "questions": [
                {
                    "header": "Tone",
                    "question": "Which tone should I use?",
                    "options": [
                        { "label": "Warm", "description": "Friendly and personal", "recommended": true },
                        { "label": "Formal" }
                    ]
                },
                {
                    "id": "sections",
                    "question": "Which sections should I add?",
                    "multi_select": true,
                    "options": [
                        { "label": "Date and venue" },
                        { "label": "RSVP" }
                    ]
                }
            ]
        });
        let items = parse_questions(&valid).expect("valid batch");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "q1", "omitted id defaults to q1");
        assert_eq!(items[1].id, "sections");
        assert!(!items[0].multi_select);
        assert!(items[1].multi_select);
        assert!(items[0].options[0].recommended);

        let seven_q: Vec<Value> = (0..7)
            .map(|i| {
                json!({
                    "question": format!("Q{i}?"),
                    "options": [{ "label": "A" }, { "label": "B" }]
                })
            })
            .collect();
        let invalid_cases = [
            json!([]),
            json!({ "questions": [], "extra": 1 }),
            json!({ "questions": [] }),
            json!({ "questions": seven_q }),
            json!({ "questions": [{ "question": "One option?", "options": [{ "label": "Only" }] }] }),
            json!({
                "questions": [{
                    "question": "Seven options?",
                    "options": (0..7).map(|i| json!({ "label": format!("O{i}") })).collect::<Vec<_>>()
                }]
            }),
            json!({
                "questions": [{
                    "question": " ",
                    "options": [{ "label": "A" }, { "label": "B" }]
                }]
            }),
            json!({
                "questions": [{
                    "question": "q".repeat(MAX_QUESTION_CHARS + 1),
                    "options": [{ "label": "A" }, { "label": "B" }]
                }]
            }),
            json!({
                "questions": [{
                    "question": "Duplicate labels?",
                    "options": [{ "label": "Same" }, { "label": " same " }]
                }]
            }),
            json!({
                "questions": [{
                    "question": "Two recommended?",
                    "options": [
                        { "label": "A", "recommended": true },
                        { "label": "B", "recommended": true }
                    ]
                }]
            }),
            json!({
                "questions": [
                    { "id": "dup", "question": "One?", "options": [{ "label": "A" }, { "label": "B" }] },
                    { "id": "dup", "question": "Two?", "options": [{ "label": "C" }, { "label": "D" }] }
                ]
            }),
        ];
        for case in invalid_cases {
            assert!(
                parse_questions(&case).is_err(),
                "expected invalid case refusal for {case}"
            );
        }

        // Out-of-scope dispatch refuses without emitting events or pausing.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let out_of_scope = dispatch(&valid, &tx).await;
        assert!(out_of_scope.starts_with("error:"), "{out_of_scope}");
        assert!(rx.try_recv().is_err(), "no event emitted outside scope");

        // Store binding, validation preservation, single-use, and Drop cleanup.
        let store = Arc::new(UserQuestionStore::new());
        let (prompt, waiter) = store.begin("id-a", "doc-1", items.clone());
        assert!(store.contains(&prompt.request_id));
        assert_eq!(
            store.pending_for("id-a", "doc-1").map(|p| p.request_id),
            Some(prompt.request_id.clone())
        );

        // Wrong identity / document -> NotFound
        let skip_sub = QuestionSubmission {
            action: QuestionSubmitAction::SkipAll,
            answers: Vec::new(),
        };
        assert_eq!(
            store.respond("id-b", "doc-1", &prompt.request_id, skip_sub.clone()),
            Err(QuestionResponseError::NotFound)
        );
        assert_eq!(
            store.respond("id-a", "doc-2", &prompt.request_id, skip_sub.clone()),
            Err(QuestionResponseError::NotFound)
        );

        // Invalid submission returns InvalidInput AND preserves the pending entry.
        let bad_sub = QuestionSubmission {
            action: QuestionSubmitAction::Submit,
            answers: vec![
                SubmittedAnswer {
                    id: "q1".into(),
                    selected: vec!["Warm".into(), "Formal".into()],
                    other: None,
                    skipped: false,
                },
                SubmittedAnswer {
                    id: "sections".into(),
                    selected: vec!["RSVP".into()],
                    other: None,
                    skipped: false,
                },
            ],
        };
        assert!(matches!(
            store.respond("id-a", "doc-1", &prompt.request_id, bad_sub),
            Err(QuestionResponseError::InvalidInput(_))
        ));
        assert!(
            store.contains(&prompt.request_id),
            "validation error must not consume pending request"
        );

        let too_long_other = QuestionSubmission {
            action: QuestionSubmitAction::Submit,
            answers: vec![
                SubmittedAnswer {
                    id: "q1".into(),
                    selected: Vec::new(),
                    other: Some("x".repeat(MAX_OTHER_CHARS + 1)),
                    skipped: false,
                },
                SubmittedAnswer {
                    id: "sections".into(),
                    selected: Vec::new(),
                    other: None,
                    skipped: true,
                },
            ],
        };
        assert!(matches!(
            store.respond("id-a", "doc-1", &prompt.request_id, too_long_other),
            Err(QuestionResponseError::InvalidInput(_))
        ));
        assert!(store.contains(&prompt.request_id));

        // Valid submit resolves waiter and is single-use.
        let good_sub = QuestionSubmission {
            action: QuestionSubmitAction::Submit,
            answers: vec![
                SubmittedAnswer {
                    id: "q1".into(),
                    selected: vec!["Warm".into()],
                    other: None,
                    skipped: false,
                },
                SubmittedAnswer {
                    id: "sections".into(),
                    selected: vec!["RSVP".into()],
                    other: Some("Dress code".into()),
                    skipped: false,
                },
            ],
        };
        let exchange = store
            .respond("id-a", "doc-1", &prompt.request_id, good_sub)
            .expect("valid submit");
        assert_eq!(exchange.outcome, QuestionExchangeOutcome::Answered);
        assert_eq!(exchange.questions[1].other.as_deref(), Some("Dress code"));
        assert_eq!(waiter.resolve().await, Some(exchange));
        assert!(!store.contains(&prompt.request_id));
        assert_eq!(
            store.respond("id-a", "doc-1", &prompt.request_id, skip_sub),
            Err(QuestionResponseError::NotFound),
            "single use"
        );

        // Drop removes pending entry cleanly.
        let (dropped_prompt, dropped_waiter) = store.begin("id-a", "doc-1", items);
        assert!(store.contains(&dropped_prompt.request_id));
        drop(dropped_waiter);
        assert!(!store.contains(&dropped_prompt.request_id));
    }

    /// CONFORMANCE: REQ-PAP-458 / UT-PAP-1201
    /// COUNTEREXAMPLE: ask_user is deferred behind find_tools for local models,
    /// exposed to background helpers or compose turns, classified as a write
    /// tool, or legacy ChatTurn without questions fails to deserialize.
    #[test]
    fn ut_pap_1201_question_catalogue_scope_and_turn_serde() {
        let all = crate::authoring::tool_specs();
        assert!(
            all.iter().any(|spec| spec.name == TOOL),
            "ask_user in main tool_specs"
        );
        for model in [
            "llamacpp/ggml-org/gemma-4",
            "mistralrs/gemma",
            "prism/bonsai",
            "anthropic/claude",
            "gemini/gemini-4",
            "openai/gpt",
            "xai/grok",
        ] {
            let opening = crate::authoring::local_tools::opening(model, &all);
            assert!(
                opening.iter().any(|spec| spec.name == TOOL),
                "{model} must expose ask_user in opening catalogue"
            );
        }
        assert!(
            !crate::authoring::helper_tool_specs()
                .iter()
                .any(|spec| spec.name == TOOL),
            "helpers must not receive ask_user"
        );
        assert!(
            !crate::authoring::compose_tool_specs(true)
                .iter()
                .any(|spec| spec.name == TOOL),
            "compose turns must not receive ask_user"
        );
        assert!(
            !crate::authoring::tool_loop::live_document_mutation_effect(TOOL),
            "ask_user is read-only"
        );
        assert!(crate::authoring::tool_system_prompt().contains(TOOL));

        // Legacy ChatTurn without `questions` deserializes cleanly and skips empty vec on write.
        let legacy_json = json!({
            "role": "assistant",
            "text": "Done.",
            "timestamp": "2026-12-01T10:00:00Z"
        });
        let legacy: ChatTurn = serde_json::from_value(legacy_json).expect("legacy turn");
        assert!(legacy.questions.is_empty());
        let reserialized = serde_json::to_value(&legacy).expect("serialize legacy");
        assert!(reserialized.get("questions").is_none());

        // Populated ChatTurn.questions round-trips every outcome variant.
        let mut rich = ChatTurn::now("assistant", "Updated.");
        rich.questions = vec![
            QuestionExchange {
                outcome: QuestionExchangeOutcome::Answered,
                questions: vec![AnsweredQuestion {
                    id: "q1".into(),
                    header: Some("Tone".into()),
                    question: "Which tone?".into(),
                    multi_select: false,
                    selected: vec!["Warm".into()],
                    other: None,
                    skipped: false,
                }],
            },
            QuestionExchange {
                outcome: QuestionExchangeOutcome::Skipped,
                questions: vec![AnsweredQuestion {
                    id: "q2".into(),
                    header: None,
                    question: "Details?".into(),
                    multi_select: true,
                    selected: Vec::new(),
                    other: Some("Extra note".into()),
                    skipped: true,
                }],
            },
            QuestionExchange {
                outcome: QuestionExchangeOutcome::Cancelled,
                questions: Vec::new(),
            },
        ];
        let round_trip: ChatTurn =
            serde_json::from_value(serde_json::to_value(&rich).unwrap()).unwrap();
        assert_eq!(round_trip.questions, rich.questions);
    }
}
