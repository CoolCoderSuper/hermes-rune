use std::borrow::Cow;

use serde_json::Value;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ChatSource(String);

impl ChatSource {
    pub fn desktop() -> Self {
        Self("desktop".into())
    }

    pub fn from_metadata(source: Option<&str>, created: Option<&str>) -> Option<Self> {
        let source = source.map(str::trim).filter(|value| !value.is_empty())?;
        let source = if source.eq_ignore_ascii_case("local") {
            created
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(source)
        } else {
            source
        };
        let source = source.to_ascii_lowercase();
        Some(if source == "gui" || source == "app" {
            Self::desktop()
        } else {
            Self(source)
        })
    }

    pub fn from_row(row: &Value) -> Option<Self> {
        Self::from_metadata(row["source"].as_str(), row["created_source"].as_str())
    }

    pub fn is_known(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn is_generic_local(&self) -> bool {
        self.0 == "local"
    }

    pub fn is_desktop(&self) -> bool {
        self.0 == "desktop"
    }

    pub fn is_discord(&self) -> bool {
        self.0 == "discord"
    }

    pub fn confirm_send(&self) -> bool {
        !matches!(
            self.0.as_str(),
            "desktop"
                | "local"
                | "cli"
                | "tui"
                | "acp"
                | "codex"
                | "gateway"
                | "kanban"
                | "oneshot"
        )
    }

    pub fn label(&self) -> Cow<'_, str> {
        let label = match self.0.as_str() {
            "" => "Unknown source",
            "desktop" => "Desktop",
            "local" => "Local",
            "cli" => "CLI",
            "tui" => "TUI",
            "acp" => "ACP",
            "api_server" => "API",
            "discord" => "Discord",
            "bluebubbles" | "photon" => "iMessage",
            "qqbot" => "QQ",
            "sms" => "SMS",
            "whatsapp" => "WhatsApp",
            "weixin" => "WeChat",
            "wecom" => "WeCom",
            "dingtalk" => "DingTalk",
            "homeassistant" => "Home Assistant",
            other => {
                return Cow::Owned(
                    other
                        .split(['-', '_'])
                        .filter(|part| !part.is_empty())
                        .map(|part| {
                            let mut text = part.chars();
                            text.next()
                                .into_iter()
                                .flat_map(char::to_uppercase)
                                .chain(text)
                                .collect::<String>()
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
        };
        Cow::Borrowed(label)
    }
}
