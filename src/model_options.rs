use std::collections::HashMap;

use serde_json::Value;

use crate::gateway::text;

const EFFORT_LEVELS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

#[derive(Clone)]
pub struct Model {
    pub id: String,
    pub provider: String,
    pub provider_name: String,
}

pub struct ReasoningOptions {
    declared_levels: Option<Vec<&'static str>>,
    pub can_disable: bool,
}

impl ReasoningOptions {
    pub const DEFAULT: Self = Self {
        declared_levels: None,
        can_disable: true,
    };

    fn from_catalog(caps: &Value) -> Option<Self> {
        if caps["reasoning"] == false {
            return None;
        }
        let declared_levels = caps["reasoning_efforts"]
            .as_array()
            .filter(|levels| !levels.is_empty())
            .map(|levels| {
                EFFORT_LEVELS
                    .iter()
                    .copied()
                    .filter(|level| levels.iter().any(|value| value == *level))
                    .collect()
            });
        Some(Self {
            declared_levels,
            can_disable: caps["can_disable_reasoning"] != false,
        })
    }

    pub fn levels(&self) -> &[&'static str] {
        self.declared_levels.as_deref().unwrap_or(EFFORT_LEVELS)
    }

    pub fn allows(&self, effort: &str) -> bool {
        match effort {
            "" => true,
            "none" => self.can_disable,
            level => self.levels().contains(&level),
        }
    }
}

pub struct Capabilities {
    pub reasoning: Option<ReasoningOptions>,
    pub fast: bool,
    pub ultrafast: bool,
    pub context_window: Option<u64>,
}

struct Provider {
    slug: String,
    name: String,
    aliases: Vec<String>,
    capabilities: HashMap<String, Capabilities>,
}

impl Provider {
    fn matches(&self, provider: &str) -> bool {
        provider == self.slug
            || provider == self.name
            || self.aliases.iter().any(|alias| alias == provider)
    }

    fn capability(&self, model: &str) -> Option<&Capabilities> {
        // Some gateways qualify a catalog ID with a vendor name. Only use an unambiguous
        // alias from the same provider, and keep the session's actual model ID for writes.
        self.capabilities.get(model).or_else(|| {
            let mut candidates = self
                .capabilities
                .iter()
                .filter(|(id, _)| same_model_id(id, model));
            let (_, first) = candidates.next()?;
            candidates.next().is_none().then_some(first)
        })
    }
}

pub struct Catalog {
    providers: Vec<Provider>,
    pub models: Vec<Model>,
    pub model: String,
    pub provider: String,
}

pub struct Variant {
    pub target: usize,
    pub enabled: bool,
    pub context_window: Option<u64>,
}

impl Catalog {
    pub fn from_gateway(result: &Value) -> Self {
        let mut catalog = Self {
            providers: Vec::new(),
            models: Vec::new(),
            model: text(result, "model").into(),
            provider: text(result, "provider").into(),
        };
        for row in result["providers"].as_array().into_iter().flatten() {
            let slug = text(row, "slug");
            if slug.is_empty() {
                continue;
            }
            let name = row["name"].as_str().unwrap_or(slug);
            catalog.models.extend(
                row["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|id| Model {
                        id: id.into(),
                        provider: slug.into(),
                        provider_name: name.into(),
                    }),
            );
            catalog.providers.push(Provider {
                slug: slug.into(),
                name: name.into(),
                aliases: row["aliases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                capabilities: row["capabilities"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(id, caps)| {
                        (
                            id.clone(),
                            Capabilities {
                                reasoning: ReasoningOptions::from_catalog(caps),
                                fast: caps["fast"] == true,
                                ultrafast: caps["ultrafast"] == true,
                                context_window: caps["context_window"]
                                    .as_u64()
                                    .filter(|tokens| *tokens > 0),
                            },
                        )
                    })
                    .collect(),
            });
        }
        catalog
    }

    pub fn provider_matches(&self, slug: &str, provider: &str) -> bool {
        self.providers
            .iter()
            .any(|row| row.slug == slug && row.matches(provider))
    }

    pub fn capabilities(&self, provider: &str, model: &str) -> Option<&Capabilities> {
        self.providers
            .iter()
            .find(|row| row.matches(provider))?
            .capability(model)
    }

    pub fn reasoning(&self, provider: &str, model: &str) -> Option<&ReasoningOptions> {
        self.capabilities(provider, model)
            .map_or(Some(&ReasoningOptions::DEFAULT), |caps| {
                caps.reasoning.as_ref()
            })
    }

    pub fn variant(&self, provider: &str, model: &str, suffix: &str) -> Option<Variant> {
        let provider = self.providers.iter().find(|row| row.matches(provider))?;
        let same_provider = |entry: &Model| entry.provider == provider.slug;
        let active = self
            .models
            .iter()
            .find(|entry| same_provider(entry) && entry.id == model)
            .or_else(|| {
                let mut aliases = self
                    .models
                    .iter()
                    .filter(|entry| same_provider(entry) && same_model_id(&entry.id, model));
                let first = aliases.next()?;
                aliases.next().is_none().then_some(first)
            })?;
        let enabled = active.id.ends_with(suffix);
        let base = active.id.strip_suffix(suffix).unwrap_or(&active.id);
        let base = if suffix == "-900k" {
            base.strip_suffix("-fast").unwrap_or(base)
        } else {
            base
        };
        let sibling = format!("{base}{suffix}");
        let base_index = self
            .models
            .iter()
            .position(|entry| same_provider(entry) && entry.id == base)?;
        let sibling_index = self
            .models
            .iter()
            .position(|entry| same_provider(entry) && entry.id == sibling)?;
        Some(Variant {
            target: if enabled { base_index } else { sibling_index },
            enabled,
            context_window: provider
                .capability(&sibling)
                .and_then(|caps| caps.context_window),
        })
    }
}

fn same_model_id(left: &str, right: &str) -> bool {
    match (left.split_once('/'), right.split_once('/')) {
        (Some((_, name)), None) => name == right,
        (None, Some((_, name))) => name == left,
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Normal,
    Fast,
    Ultrafast,
}

impl Speed {
    pub fn from_gateway(value: &str) -> Self {
        match value {
            "fast" | "priority" => Self::Fast,
            "ultrafast" => Self::Ultrafast,
            _ => Self::Normal,
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Fast => "fast",
            Self::Ultrafast => "ultrafast",
        }
    }

    pub fn service_tier(self) -> &'static str {
        match self {
            Self::Fast => "priority",
            other => other.setting(),
        }
    }
}
