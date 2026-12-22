//! What an app asks a model.

use crate::adjustment::{Adjustment, Parameter};
use crate::catalog::Caps;
use crate::effort::Effort;
use crate::error::Error;
use crate::message::Message;
use crate::ordered::Json;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::Duration;

/// One question. Every field that is set is sent, or [`crate::protocol::build`] fails because the
/// dialect has no such field. [`Request::fit`] is the one place that bends a request to a model.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub model: String,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<Tool>,
    pub tool_choice: ToolChoice,
    /// Hold the answer to this JSON schema.
    pub schema: Option<Schema>,
    /// Anthropic requires it.
    pub max_tokens: Option<u32>,
    pub effort: Option<Effort>,
    /// Ask for a readable summary of the thinking, where the vendor hides it unless asked. OpenAI's
    /// Chat never shows it, and a compatible server that has any sends it unasked.
    pub show_thinking: bool,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    /// `Fast` is what Anthropic calls fast mode. It has no `Flex`, and Gemini has no tiers.
    pub service_tier: Option<ServiceTier>,
    pub web_search: bool,
    /// Keep the system prompt in Anthropic's cache. Worth it when many requests repeat it byte for
    /// byte. The others cache by themselves.
    pub cache_system: Option<CacheLife>,
    /// Ask a compatible server to count tokens on a stream. On by default; a strict server may
    /// refuse the field.
    pub stream_usage: bool,
    /// For the whole exchange, on top of the HTTP client's own limits.
    pub timeout: Option<Duration>,
    /// Fields this crate does not know yet, merged into the body last. Objects merge, arrays
    /// append, anything else replaces.
    pub extra: Map<String, Value>,
    /// More headers, such as a vendor's beta switch.
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// JSON schema of the arguments.
    pub parameters: Json,
    /// Hold the arguments to the schema. Gemini has no such switch.
    #[serde(default)]
    pub strict: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoice {
    #[default]
    Auto,
    None,
    /// Call at least one tool.
    Any,
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    pub name: String,
    /// The answer comes in the order of these properties.
    pub schema: Json,
}

/// How long Anthropic keeps a cached prompt after its last use. Writing it costs 1.25 times the
/// input price for five minutes and twice for an hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheLife {
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceTier {
    Default,
    Flex,
    Fast,
}

impl Request {
    pub fn new(model: impl Into<String>) -> Request {
        Request {
            model: model.into(),
            system: None,
            messages: Vec::new(),
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            schema: None,
            max_tokens: None,
            effort: None,
            show_thinking: false,
            temperature: None,
            top_p: None,
            top_k: None,
            service_tier: None,
            web_search: false,
            cache_system: None,
            stream_usage: true,
            timeout: None,
            extra: Map::new(),
            headers: Vec::new(),
        }
    }

    /// Bend the request to what the model takes, and say what changed.
    pub fn fit(&mut self, caps: &Caps) -> Vec<Adjustment> {
        let mut done = Vec::new();
        if let (Some(from), Some(supported)) = (self.effort, &caps.efforts) {
            match from.nearest(supported) {
                Some(to) if to == from => {}
                Some(to) => {
                    self.effort = Some(to);
                    done.push(Adjustment::EffortMapped {
                        from,
                        to,
                        supported: supported.clone(),
                    });
                }
                None => {
                    self.effort = None;
                    done.push(Adjustment::Dropped {
                        parameter: Parameter::Effort,
                    });
                }
            }
        }
        for (taken, parameter) in [
            (caps.temperature, Parameter::Temperature),
            (caps.top_p, Parameter::TopP),
            (caps.top_k, Parameter::TopK),
        ] {
            if !taken && self.drop_parameter(parameter) {
                done.push(Adjustment::Dropped { parameter });
            }
        }
        if let (Some(from), Some(limit)) = (self.max_tokens, caps.max_output_tokens)
            && u64::from(from) > limit
        {
            let to = limit as u32;
            self.max_tokens = Some(to);
            done.push(Adjustment::MaxTokensLowered { from, to });
        }
        done
    }

    /// The request to send after a refusal that named a parameter limit, with what changed.
    /// Vendors publish no list of these limits, so a refusal is where they are learned: store the
    /// adjustment with [`Caps::learn`] and the refusal does not come back.
    pub fn corrected(&self, error: &Error) -> Option<(Request, Adjustment)> {
        let Error::Api(error) = error else {
            return None;
        };
        let mut request = self.clone();
        let adjustment = match (error.code.as_deref()?, error.param.as_deref()?) {
            ("unsupported_value", "reasoning.effort" | "reasoning_effort") => {
                let from = self.effort?;
                let supported: Vec<Effort> = error
                    .supported
                    .iter()
                    .filter_map(|value| value.parse().ok())
                    .collect();
                let to = from.nearest(&supported).filter(|to| *to != from)?;
                request.effort = Some(to);
                Adjustment::EffortMapped {
                    from,
                    to,
                    supported,
                }
            }
            ("unsupported_parameter", name) => {
                let parameter = [Parameter::Temperature, Parameter::TopP, Parameter::TopK]
                    .into_iter()
                    .find(|parameter| parameter.as_str() == name)?;
                if !request.drop_parameter(parameter) {
                    return None;
                }
                Adjustment::Dropped { parameter }
            }
            _ => return None,
        };
        Some((request, adjustment))
    }

    /// Whether there was anything to drop.
    fn drop_parameter(&mut self, parameter: Parameter) -> bool {
        match parameter {
            Parameter::Effort => self.effort.take().is_some(),
            Parameter::Temperature => self.temperature.take().is_some(),
            Parameter::TopP => self.top_p.take().is_some(),
            Parameter::TopK => self.top_k.take().is_some(),
        }
    }
}
