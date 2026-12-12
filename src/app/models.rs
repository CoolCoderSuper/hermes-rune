use super::{Conversation, Desktop, Link, ModelConfirmation, Request};
use crate::gateway::text;
use crate::model_options::{Capabilities, Catalog, Model, ReasoningOptions, Speed, Variant};
use rune::{TextEdit, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Default)]
pub struct ModelSelection {
    pub picker: bool,
    pub search: TextEdit,
    pub(super) id: Option<String>,
    pub(super) provider: Option<String>,
    pub(super) draft: Option<Model>,
    pub(super) catalog: Option<Catalog>,
    pub confirmation: Option<ModelConfirmation>,
    pub effort_picker: bool,
    pub(super) effort: String,
    pub effort_wire: String,
    pub(super) draft_effort: Option<&'static str>,
    pub(super) profile_effort: Option<String>,
    pub next_effort: Option<&'static str>,
    pub(super) speed: Speed,
    pub(super) draft_speed: Option<Speed>,
    pub(super) profile_speed: Option<Speed>,
}

impl ModelSelection {
    pub(super) fn apply_info(&mut self, info: &Value) {
        if let Some(model) = info["model"].as_str().filter(|name| !name.is_empty()) {
            self.id = Some(model.into());
        }
        if let Some(provider) = info["provider"].as_str().filter(|name| !name.is_empty()) {
            self.provider = Some(provider.into());
        }
        if let Some(effort) = info["reasoning_effort"].as_str() {
            self.effort = effort.into();
            self.effort_wire = text(info, "reasoning_effort_wire").into();
        }
        if let Some(speed) = snapshot_speed(info) {
            self.speed = speed;
        }
    }

    fn clear_picker(&mut self) {
        self.catalog = None;
        self.picker = false;
        self.effort_picker = false;
        self.confirmation = None;
    }

    pub(super) fn disconnect(&mut self) {
        self.clear_picker();
        self.profile_effort = None;
        self.profile_speed = None;
    }

    pub(super) fn leave_chat(&mut self) {
        self.clear_picker();
        self.id = None;
        self.provider = None;
        self.effort.clear();
        self.effort_wire.clear();
        self.next_effort = None;
        self.speed = Speed::Normal;
    }
}

fn snapshot_speed(info: &Value) -> Option<Speed> {
    info["service_tier"]
        .as_str()
        .map(Speed::from_gateway)
        .or_else(|| {
            info["fast"]
                .as_bool()
                .map(|fast| if fast { Speed::Fast } else { Speed::Normal })
        })
}

impl Desktop {
    pub fn toggle_models(&mut self, tx: &mut Tx) {
        if self.selection.picker {
            self.selection.picker = false;
            return;
        }
        if !matches!(self.link, Link::Connected) || self.locked() {
            return;
        }
        self.selection.effort_picker = false;
        self.selection.picker = true;
        self.selection.search = TextEdit::default();
        tx.scroll_to_y("model-scroll", 0.0);
        tx.focus("model-search", false);
        self.load_model_options();
    }

    fn load_model_options(&mut self) {
        if !self
            .requests()
            .any(|request| matches!(request, Request::Models { .. }))
        {
            let session = self.runtime_id().map(str::to_owned);
            let mut params = json!({"explicit_only": true});
            if let Some(id) = &session {
                params["session_id"] = json!(id);
            }
            self.rpc(Request::Models { session }, "model.options", params);
        }
        if !self
            .requests()
            .any(|request| matches!(request, Request::ProfileEffort))
        {
            self.rpc(
                Request::ProfileEffort,
                "config.get",
                json!({"key": "reasoning"}),
            );
        }
        if !self
            .requests()
            .any(|request| matches!(request, Request::ProfileSpeed))
        {
            self.rpc(Request::ProfileSpeed, "config.get", json!({"key": "fast"}));
        }
    }

    pub fn models(&self) -> &[Model] {
        self.selection
            .catalog
            .as_ref()
            .map_or(&[], |catalog| &catalog.models)
    }

    pub fn catalog_loaded(&self) -> bool {
        self.selection.catalog.is_some()
    }

    fn selected_route(&self) -> (&str, &str) {
        if matches!(self.conversation, Conversation::Draft)
            && let Some(model) = &self.selection.draft
        {
            return (&model.id, &model.provider);
        }
        if let (Some(model), Some(provider)) = (&self.selection.id, &self.selection.provider) {
            return (model, provider);
        }
        let (model, provider) = self.selection.catalog.as_ref().map_or(("", ""), |catalog| {
            (catalog.model.as_str(), catalog.provider.as_str())
        });
        if !model.is_empty() && !provider.is_empty() {
            return (model, provider);
        }
        (
            self.selection.id.as_deref().unwrap_or(model),
            self.selection.provider.as_deref().unwrap_or(provider),
        )
    }

    pub fn selected_model_name(&self) -> Option<&str> {
        let (model, _) = self.selected_route();
        (!model.is_empty()).then_some(model)
    }

    pub fn reasoning_options(&self) -> Option<&ReasoningOptions> {
        let (model, provider) = self.selected_route();
        (!model.is_empty()).then_some(())?;
        self.selection.catalog.as_ref()?.reasoning(provider, model)
    }

    pub fn model_capabilities(&self) -> Option<&Capabilities> {
        let (model, provider) = self.selected_route();
        self.selection
            .catalog
            .as_ref()?
            .capabilities(provider, model)
    }

    pub fn model_variant(&self, suffix: &str) -> Option<Variant> {
        let (model, provider) = self.selected_route();
        self.selection
            .catalog
            .as_ref()?
            .variant(provider, model, suffix)
    }

    pub fn current_effort(&self) -> &str {
        if matches!(self.conversation, Conversation::Draft) {
            self.selection.draft_effort.unwrap_or_default()
        } else {
            &self.selection.effort
        }
    }

    pub fn effective_effort(&self) -> &str {
        let current = self.current_effort();
        if current.is_empty() {
            self.selection.profile_effort.as_deref().unwrap_or("medium")
        } else {
            current
        }
    }

    pub fn speed(&self) -> Speed {
        if matches!(self.conversation, Conversation::Draft) {
            self.selection
                .draft_speed
                .or(self.selection.profile_speed)
                .unwrap_or(Speed::Normal)
        } else {
            self.selection.speed
        }
    }

    pub fn toggle_effort(&mut self) {
        if self.selection.effort_picker {
            self.selection.effort_picker = false;
        } else if matches!(self.link, Link::Connected) && !self.locked() {
            self.selection.picker = false;
            self.selection.effort_picker = true;
            self.load_model_options();
        }
    }

    pub fn toggle_thinking(&mut self) {
        let Some(options) = self.reasoning_options() else {
            return;
        };
        if !options.can_disable {
            return;
        }
        if self.effective_effort() != "none" {
            self.choose_effort("none");
        } else if let Some(level) = self
            .selection
            .profile_effort
            .as_deref()
            .and_then(|default| {
                options
                    .levels()
                    .iter()
                    .copied()
                    .find(|level| *level == default)
            })
            .or_else(|| {
                options
                    .levels()
                    .iter()
                    .copied()
                    .find(|level| *level == "medium")
            })
            .or_else(|| options.levels().first().copied())
        {
            self.choose_effort(level);
        }
    }

    pub fn choose_speed(&mut self, speed: Speed) {
        if self.locked() || !matches!(self.link, Link::Connected) || speed == self.speed() {
            return;
        }
        self.selection.effort_picker = false;
        if let Some(session) = self.runtime_id().map(str::to_owned) {
            let params = json!({"session_id": session, "key": "fast", "value": speed.setting()});
            self.error = None;
            self.rpc(Request::SetSpeed { session, speed }, "config.set", params);
        } else {
            self.selection.draft_speed = Some(speed);
        }
    }

    pub fn choose_effort(&mut self, effort: &'static str) {
        if self.locked()
            || !matches!(self.link, Link::Connected)
            || !self
                .reasoning_options()
                .is_some_and(|options| options.allows(effort))
        {
            return;
        }
        self.selection.effort_picker = false;
        let picked = (!effort.is_empty()).then_some(effort);
        if let Conversation::Chat(chat) = &self.conversation {
            if self.selection.next_effort == Some(effort)
                || (!effort.is_empty()
                    && effort == self.selection.effort
                    && self.selection.next_effort.is_none())
            {
                return;
            }
            let session = chat.runtime_id.clone();
            let params = json!({"session_id": session, "operation": "reasoning", "expected_revision": chat.revision,
                "expected_generation": chat.generation.unwrap_or(0), "request_id": Uuid::new_v4().to_string(),
                "payload": {"effort": picked}});
            self.error = None;
            self.rpc(
                Request::SetEffort { session, effort },
                "session.mutate",
                params,
            );
        } else {
            self.selection.draft_effort = picked;
        }
    }

    pub fn choose_model(&mut self, index: usize) {
        let Some(model) = self.models().get(index).cloned() else {
            return;
        };
        if self.locked() || !matches!(self.link, Link::Connected) {
            return;
        }
        self.selection.effort_picker = false;
        if matches!(self.conversation, Conversation::Draft) {
            if let Some(effort) = self.selection.draft_effort
                && !self
                    .selection
                    .catalog
                    .as_ref()
                    .and_then(|catalog| catalog.reasoning(&model.provider, &model.id))
                    .is_some_and(|options| options.allows(effort))
            {
                self.selection.draft_effort = None;
            }
            self.selection.draft = Some(model);
            self.selection.picker = false;
        } else if self.is_current_model(&model) {
            self.selection.picker = false;
        } else {
            self.switch_model(model, None);
        }
    }

    pub fn is_current_model(&self, model: &Model) -> bool {
        let (active, provider) = self.selected_route();
        active == model.id
            && (provider.is_empty()
                || provider == model.provider
                || self
                    .selection
                    .catalog
                    .as_ref()
                    .is_some_and(|catalog| catalog.provider_matches(&model.provider, provider)))
    }

    pub fn confirm_model(&mut self) {
        if let Some(confirm) = self.selection.confirmation.take() {
            self.switch_model(confirm.model, Some(confirm.token));
        }
    }

    fn switch_model(&mut self, model: Model, token: Option<String>) {
        let Conversation::Chat(chat) = &self.conversation else {
            return;
        };
        if self.locked() || !matches!(self.link, Link::Connected) {
            return;
        }
        let session = chat.runtime_id.clone();
        let mut payload = json!({"model": model.id, "provider": model.provider});
        if let Some(token) = token {
            payload["confirm"] = json!(token);
        }
        let params = json!({"session_id": session, "operation": "model", "expected_revision": chat.revision,
            "expected_generation": chat.generation.unwrap_or(0), "request_id": Uuid::new_v4().to_string(), "payload": payload});
        self.selection.picker = false;
        self.rpc(
            Request::SwitchModel { session, model },
            "session.mutate",
            params,
        );
    }
}
