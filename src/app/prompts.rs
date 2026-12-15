use super::{Desktop, Request};
use crate::gateway::text;
use rune::TextEdit;
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(PartialEq)]
enum PromptId {
    Server(Value),
    Clarify { id: String, generation: u64 },
}

pub struct Prompt {
    id: PromptId,
    request_id: String,
    // Bind callbacks to this particular card, even if a queued request replaces it.
    pub key: Uuid,
    pub kind: PromptKind,
}

pub enum PromptKind {
    Approval(Permission),
    Clarify(Vec<Question>),
}

pub struct Permission {
    pub title: String,
    pub detail: String,
    pub options: Vec<(String, String)>,
}

pub struct Question {
    id: String,
    pub label: String,
    pub choices: Vec<String>,
    pub multiple: bool,
    pub edit: TextEdit,
    selected: Vec<bool>,
}

impl Question {
    fn parse_all(params: &Value) -> Option<Vec<Self>> {
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        let locked = &params["answers"];
        for q in params["questions"].as_array()? {
            let id = q["qid"].as_str()?;
            let label = q["question"].as_str()?;
            if id.trim().is_empty() || !seen.insert(id) || label.trim().is_empty() {
                return None;
            }
            // Replayed answers (including null for skipped) are already locked on the gateway.
            if locked.get(id).is_some() {
                continue;
            }
            pending.push(Self::parse(id, label, q)?);
        }
        (!pending.is_empty()).then_some(pending)
    }

    fn parse(id: &str, label: &str, q: &Value) -> Option<Self> {
        let choices: Vec<String> = match &q["choices"] {
            Value::Null => Vec::new(),
            Value::Array(values) => values
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
            _ => return None,
        };
        let multiple = match &q["multi_select"] {
            Value::Null => false,
            value => value.as_bool()?,
        };
        Some(Self {
            id: id.into(),
            label: label.into(),
            multiple,
            selected: vec![false; choices.len()],
            choices,
            edit: TextEdit::default(),
        })
    }

    pub fn selected(&self, index: usize) -> bool {
        if self.multiple {
            self.selected[index]
        } else {
            self.edit.text == self.choices[index]
        }
    }

    pub fn choose(&mut self, index: usize) {
        if let Some(choice) = self.choices.get(index) {
            if self.multiple {
                self.selected[index] = !self.selected[index];
            } else {
                self.edit = TextEdit::new(choice.clone());
            }
        }
    }

    pub fn ready(&self) -> bool {
        !self.edit.text.trim().is_empty() || self.selected.contains(&true)
    }

    fn answer(&self) -> String {
        let typed = self.edit.text.trim();
        if !self.multiple {
            return typed.to_owned();
        }
        // The gateway represents a set of selected labels as a JSON string.
        let mut values: Vec<_> = self
            .choices
            .iter()
            .zip(&self.selected)
            .filter_map(|(v, picked)| picked.then_some(v.as_str()))
            .collect();
        if !typed.is_empty() && !values.contains(&typed) {
            values.push(typed);
        }
        json!(values).to_string()
    }
}

impl Permission {
    fn parse(params: &Value) -> Self {
        let detail = ["command", "path", "host", "risk"]
            .into_iter()
            .map(|key| text(params, key))
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let mut options = Vec::new();
        for (value, label) in [
            ("once", "Allow once"),
            ("session", "Allow for this chat"),
            ("always", "Always allow"),
            ("deny", "Deny"),
        ] {
            if value == "deny"
                || params["choices"]
                    .as_array()
                    .is_some_and(|choices| choices.iter().any(|choice| choice == value))
            {
                options.push((value.into(), label.into()));
            }
        }
        Self {
            title: params["description"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Tool approval")
                .into(),
            detail,
            options,
        }
    }
}

impl Prompt {
    pub(super) fn cancelled_by(&self, data: &Value) -> bool {
        let PromptId::Server(server_id) = &self.id else {
            return false;
        };
        let matches =
            |id: &Value| id == server_id || (!self.request_id.is_empty() && id == &self.request_id);
        matches(&data["id"])
            || matches(&data["request_id"])
            || data["request_ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(matches))
    }
}

impl Desktop {
    // Canonical sessions send one clarify.request event per question. These
    // prompts are answered by RPC, unlike the batch server requests.
    pub(super) fn clarify_prompt(&mut self, data: &Value, generation: Option<u64>) {
        let id = text(data, "prompt_id");
        let Some(turn) = data["execution_generation"].as_u64().or(generation) else {
            return;
        };
        if id.is_empty() || generation.is_some_and(|current| current != turn) {
            return;
        }
        let prompt_id = PromptId::Clarify {
            id: id.into(),
            generation: turn,
        };
        if self.prompts.iter().any(|p| p.id == prompt_id) {
            return;
        }
        let Some(question) = data["question"]
            .as_str()
            .filter(|label| !label.trim().is_empty())
            .and_then(|label| Question::parse(id, label, data))
        else {
            self.error = Some("Hermes sent an invalid clarification question.".into());
            return;
        };
        self.prompts.push_back(Prompt {
            id: prompt_id,
            request_id: String::new(),
            key: Uuid::new_v4(),
            kind: PromptKind::Clarify(vec![question]),
        });
    }

    pub(super) fn settle_clarify(&mut self, data: &Value) {
        self.prompts.retain(|p| !matches!(&p.id, PromptId::Clarify { id, generation }
            if data["prompt_id"] == *id && data["execution_generation"].as_u64().is_none_or(|g| g == *generation)));
    }

    pub(super) fn restore_prompts(&mut self, snapshot: &Value) {
        let mut previous = std::mem::take(&mut self.prompts);
        for item in snapshot["prompts"].as_array().into_iter().flatten() {
            if item["kind"] == "clarify" {
                self.clarify_prompt(item, snapshot["execution_generation"].as_u64());
            }
        }
        for request in snapshot["open_requests"].as_array().into_iter().flatten() {
            self.server_request(request);
        }
        for prompt in &mut self.prompts {
            if let PromptKind::Clarify(questions) = &mut prompt.kind
                && let Some(old) = previous.iter_mut().find(|p| p.id == prompt.id)
                && let PromptKind::Clarify(original) = &mut old.kind
            {
                if matches!(prompt.id, PromptId::Clarify { .. }) {
                    // Keep an in-flight answer bound to this card across a refresh.
                    prompt.key = old.key;
                }
                for question in questions {
                    if let Some(prior) = original.iter_mut().find(|q| {
                        q.id == question.id
                            && q.label == question.label
                            && q.multiple == question.multiple
                            && q.choices == question.choices
                    }) {
                        std::mem::swap(question, prior);
                    }
                }
            }
        }
    }

    pub(super) fn server_request(&mut self, request: &Value) {
        let params = &request["params"];
        let id = &request["id"];
        if self
            .runtime_id()
            .is_none_or(|session| params["session_id"] != session)
            || !(id.is_string() || id.is_number())
            || self
                .prompts
                .iter()
                .any(|p| matches!(&p.id, PromptId::Server(current) if current == id))
        {
            return;
        }
        let kind = match request["method"].as_str() {
            Some("approval") => Some(PromptKind::Approval(Permission::parse(params))),
            Some("clarify") => Question::parse_all(params).map(PromptKind::Clarify),
            _ => None,
        };
        let Some(kind) = kind else {
            self.error = Some(
                "Hermes is waiting for input. Open this chat in Hermes Desktop to answer.".into(),
            );
            return;
        };
        self.prompts.push_back(Prompt {
            id: PromptId::Server(id.clone()),
            request_id: text(params, "request_id").into(),
            key: Uuid::new_v4(),
            kind,
        });
    }

    pub fn question_mut(&mut self, key: Uuid, index: usize) -> Option<&mut Question> {
        let prompt = self.prompts.front_mut().filter(|p| p.key == key)?;
        let PromptKind::Clarify(questions) = &mut prompt.kind else {
            return None;
        };
        questions.get_mut(index)
    }

    pub fn answer_questions(&mut self, key: Uuid, skip: bool) {
        let Some(prompt) = self.prompts.front().filter(|p| p.key == key) else {
            return;
        };
        let PromptKind::Clarify(questions) = &prompt.kind else {
            return;
        };
        if !skip && !questions.iter().all(Question::ready) {
            return;
        }
        if let PromptId::Clarify { id, generation } = &prompt.id {
            if self
                .requests()
                .any(|op| matches!(op, Request::ClarifyAnswer(k) if *k == key))
            {
                return;
            }
            let Some(session) = self.runtime_id() else {
                return;
            };
            let answer = if skip {
                String::new()
            } else {
                questions[0].answer()
            };
            self.rpc(Request::ClarifyAnswer(key), "clarify.respond", json!({
                "session_id":session, "prompt_id":id, "execution_generation":generation, "answer":answer
            }));
            return;
        }
        let result = if skip {
            json!({"outcome":"cancelled"})
        } else {
            let answers: Value = questions
                .iter()
                .map(|q| (q.id.clone(), Value::String(q.answer())))
                .collect();
            json!({"answers":answers, "outcome":"submitted"})
        };
        self.finish_prompt(result);
    }

    pub fn approve(&mut self, key: Uuid, option: Option<String>) {
        let Some(prompt) = self.prompts.front().filter(|p| p.key == key) else {
            return;
        };
        let PromptKind::Approval(permission) = &prompt.kind else {
            return;
        };
        let choice = option
            .filter(|id| {
                permission
                    .options
                    .iter()
                    .any(|(available, _)| available == id)
            })
            .unwrap_or_else(|| "deny".into());
        self.finish_prompt(json!({"choice": choice}));
    }

    fn finish_prompt(&mut self, result: Value) {
        if let Some(Prompt {
            id: PromptId::Server(id),
            ..
        }) = self.prompts.pop_front()
        {
            self.wire(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::app::Link;
    use crate::gateway::{Connection, Outgoing};
    use rune::Tx;
    use std::sync::mpsc::Receiver;

    fn setup() -> (Desktop, Receiver<Outgoing>) {
        let mut app = Desktop::new();
        let (connection, commands) = Connection::for_test();
        app.connection = Some(connection);
        app.link = Link::Connected;
        app.open_snapshot(
            &json!({"session_id":"chat","stored_session_id":"stored","running":true,
            "usage":{"context_max":10,"context_used":2}}),
            "stored",
            true,
            &mut Tx::default(),
        );
        (app, commands)
    }

    fn form() -> Value {
        json!({"id":"srq-1", "method":"clarify","params":{"session_id":"chat","questions":[
            {"qid":"q0","question":"Which one?","choices":["A","B"]},
            {"qid":"q1","question":"Which extras?","choices":["One","Two"],"multi_select":true},
            {"qid":"q2","question":"Any notes?","choices":null}
        ]}})
    }

    fn single(id: &str) -> Value {
        json!({"kind":"clarify","prompt_id":id,"execution_generation":7,
            "question":"Which colors?","choices":["Red","Blue"],"multi_select":true})
    }

    fn event(kind: &str, data: Value) -> Value {
        json!({"method":"event","params":{"session_id":"chat","type":kind,
            "execution_generation":7,"payload":data}})
    }

    #[test]
    fn live_clarify_answers_once_and_late_ack_leaves_next_question_open() {
        let (mut app, commands) = setup();
        let tx = &mut Tx::default();
        let request = event("clarify.request", single("first"));
        app.handle(request.clone(), tx);
        app.handle(request, tx);
        assert_eq!(app.prompts.len(), 1);
        let key = app.prompts[0].key;
        app.answer_questions(key, false);
        assert!(commands.try_recv().is_err());
        let question = app.question_mut(key, 0).unwrap();
        question.choose(0);
        question.choose(1);
        app.answer_questions(key, false);
        app.answer_questions(key, true);
        let frame = commands.try_recv().unwrap().encode();
        assert_eq!(frame["method"], "clarify.respond");
        assert_eq!(
            frame["params"],
            json!({"session_id":"chat","execution_generation":7,
            "prompt_id":"first","answer":"[\"Red\",\"Blue\"]"})
        );
        assert!(commands.try_recv().is_err());
        app.handle(event("clarify.settled", json!({"prompt_id":"first"})), tx);
        assert!(app.prompts.is_empty());
        app.handle(event("clarify.request", single("second")), tx);
        app.handle(
            json!({"id":frame["id"],"result":{"status":"resolved","prompt_id":"first"}}),
            tx,
        );
        assert_eq!(app.prompts.len(), 1);
        app.answer_questions(app.prompts[0].key, true);
        let skip = commands.try_recv().unwrap().encode();
        assert_eq!(skip["params"]["answer"], "");
        assert_eq!(skip["params"]["prompt_id"], "second");
        app.handle(
            json!({"id":skip["id"],"result":{"status":"already_resolved","prompt_id":"second"}}),
            tx,
        );
        assert!(app.prompts.is_empty());
    }

    #[test]
    fn resumed_clarify_preserves_edits_and_retries_after_a_refusal() {
        let (mut app, commands) = setup();
        let tx = &mut Tx::default();
        let snapshot = json!({"session_id":"chat","stored_session_id":"stored","running":true,
            "execution_generation":7, "usage":{"context_max":10,"context_used":2},
            "prompts":[{"kind":"clarify","prompt_id":"note","execution_generation":7,
                "question":"Any notes?","choices":[],"multi_select":false}],
            "open_requests":[form()]});
        app.open_snapshot(&snapshot, "stored", false, tx);
        let key = app.prompts[0].key;
        app.question_mut(key, 0).unwrap().edit = TextEdit::new("  Hello  ");
        app.open_snapshot(&snapshot, "stored", false, tx);
        app.answer_questions(key, false);
        let frame = commands.try_recv().unwrap().encode();
        assert_eq!(frame["params"]["answer"], "Hello");
        app.handle(json!({"id":frame["id"],"error":{"message":"Retry"}}), tx);
        assert_eq!(app.prompts.len(), 2);
        app.answer_questions(key, false);
        assert_eq!(
            commands.try_recv().unwrap().encode()["params"],
            frame["params"]
        );
        app.handle(event("clarify.settled", json!({"prompt_id":"note"})), tx);
        assert_eq!(app.prompts.len(), 1);
        assert!(matches!(app.prompts[0].id, PromptId::Server(_)));
    }

    #[test]
    fn mixed_form_waits_for_all_answers_and_only_replies_once() {
        let (mut app, commands) = setup();
        app.draft.edit = TextEdit::new("Unsent draft");
        let mut other = form();
        other["params"]["session_id"] = json!("other");
        app.handle(other, &mut Tx::default());
        assert!(app.prompts.is_empty());
        app.handle(form(), &mut Tx::default());
        app.handle(form(), &mut Tx::default());
        assert_eq!(app.prompts.len(), 1);
        let key = app.prompts[0].key;
        app.question_mut(key, 0).unwrap().choose(1);
        let multi = app.question_mut(key, 1).unwrap();
        multi.choose(0);
        multi.choose(1);
        multi.choose(0);
        multi.edit = TextEdit::new("Third");
        app.answer_questions(key, false);
        assert!(commands.try_recv().is_err());
        app.question_mut(key, 2).unwrap().edit = TextEdit::new(" Details ");
        app.answer_questions(key, false);
        app.answer_questions(key, false);
        assert_eq!(
            commands.try_recv().unwrap().encode(),
            json!({
                "jsonrpc":"2.0","id":"srq-1","result":{"outcome":"submitted",
                "answers":{"q0":"B","q1":"[\"Two\",\"Third\"]","q2":"Details"}}
            })
        );
        assert!(commands.try_recv().is_err());
        assert_eq!(app.draft.edit.text, "Unsent draft");
    }

    #[test]
    fn snapshot_keeps_unsent_edits_and_leaves_locked_answers_alone() {
        let (mut app, commands) = setup();
        app.server_request(&form());
        let old = app.prompts[0].key;
        app.question_mut(old, 2).unwrap().edit = TextEdit::new("Keep this");
        let mut replay = form();
        replay["params"]["answers"] = json!({"q0":"A","q1":null});
        app.restore_prompts(&json!({"open_requests":[replay]}));
        assert!(app.question_mut(old, 0).is_none());
        let key = app.prompts[0].key;
        app.answer_questions(key, false);
        assert_eq!(
            commands.try_recv().unwrap().encode()["result"]["answers"],
            json!({"q2":"Keep this"})
        );
    }

    #[test]
    fn cancellation_cannot_answer_a_different_card_or_approve_a_tool() {
        let (mut app, commands) = setup();
        app.server_request(&form());
        app.server_request(&json!({"id":"srq-2", "method":"approval","params":{
            "session_id":"chat","choices":["once","deny"],"command":"echo demo"}}));
        let key = app.prompts[0].key;
        app.handle(
            json!({"method":"event","params":{"session_id":"chat","type":"request.cancel",
            "payload":{"id":"srq-1","method":"clarify"}}}),
            &mut Tx::default(),
        );
        assert_eq!(app.prompts.len(), 1);
        app.answer_questions(key, true);
        app.approve(key, Some("once".into()));
        assert!(commands.try_recv().is_err());
        app.approve(app.prompts[0].key, Some("once".into()));
        assert_eq!(
            commands.try_recv().unwrap().encode(),
            json!({
                "jsonrpc":"2.0","id":"srq-2","result":{"choice":"once"}
            })
        );
    }

    #[test]
    fn skip_does_not_send_partial_answers() {
        let (mut app, commands) = setup();
        app.server_request(&form());
        let key = app.prompts[0].key;
        app.question_mut(key, 0).unwrap().choose(1);
        app.answer_questions(key, true);
        assert_eq!(
            commands.try_recv().unwrap().encode()["result"],
            json!({"outcome":"cancelled"})
        );
        assert!(app.prompts.is_empty());
    }
}
