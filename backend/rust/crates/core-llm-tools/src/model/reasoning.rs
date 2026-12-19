//! One reasoning-effort scale mapped to each provider's own request parameters.
//!
//! DeepSeek (OpenAI format) thinks by default at effort `high`; `off` sends `thinking: disabled`,
//! which is much faster for simple turns. Anthropic uses adaptive thinking with an effort level.

use agent_proto::{OpenAIDialect, ReasoningEffort};
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenAIReasoning {
    /// `reasoning_effort` field; `None` leaves it out.
    pub effort: Option<&'static str>,
    /// Extra top-level body parameters (e.g., DeepSeek `thinking`).
    pub extra_body: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnthropicReasoning {
    /// `"adaptive"`, `"disabled"`, or `None` (leave out of request).
    pub thinking: Option<&'static str>,
    /// `"low"`, `"medium"`, `"high"`, or `None`.
    pub effort: Option<&'static str>,
}

fn effort_str(effort: ReasoningEffort) -> Option<&'static str> {
    match effort {
        ReasoningEffort::Off => None,
        ReasoningEffort::Low => Some("low"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
    }
}

pub fn openai_reasoning(
    effort: Option<ReasoningEffort>,
    dialect: OpenAIDialect,
) -> OpenAIReasoning {
    let Some(effort) = effort else {
        return OpenAIReasoning::default();
    };
    match dialect {
        OpenAIDialect::Deepseek => {
            let mut extra = Map::new();
            if effort == ReasoningEffort::Off {
                extra.insert("thinking".to_string(), json!({ "type": "disabled" }));
                OpenAIReasoning {
                    effort: None,
                    extra_body: Some(extra),
                }
            } else {
                extra.insert("thinking".to_string(), json!({ "type": "enabled" }));
                OpenAIReasoning {
                    effort: effort_str(effort),
                    extra_body: Some(extra),
                }
            }
        }
        OpenAIDialect::Openai => OpenAIReasoning {
            effort: effort_str(effort),
            extra_body: None,
        },
    }
}

pub fn anthropic_reasoning(effort: Option<ReasoningEffort>) -> AnthropicReasoning {
    let Some(effort) = effort else {
        return AnthropicReasoning::default();
    };
    if effort == ReasoningEffort::Off {
        AnthropicReasoning {
            thinking: Some("disabled"),
            effort: None,
        }
    } else {
        AnthropicReasoning {
            thinking: Some("adaptive"),
            effort: effort_str(effort),
        }
    }
}
