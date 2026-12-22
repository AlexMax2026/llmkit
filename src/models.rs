//! Which models an endpoint offers, and what it says about them.

use crate::day::Day;
use crate::effort::Effort;
use crate::endpoint::{Dialect, Endpoint, HttpRequest};
use crate::error::Error;
use crate::json::{self, filled, list, text};
use crate::protocol::model_path;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    /// When the vendor released it.
    pub released: Option<Day>,
    /// When the vendor made it, which may be before the release. OpenAI tells only this.
    pub created: Option<Day>,
    pub max_output_tokens: Option<u64>,
    pub context_tokens: Option<u64>,
    /// `None` when the vendor does not say. Empty when the model takes no effort parameter.
    pub efforts: Option<Vec<Effort>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub models: Vec<ModelInfo>,
    /// Pass it to [`request`] for the rest of the list.
    pub next: Option<String>,
}

/// Ask for the list, from the start or from where a page ended.
pub fn request(endpoint: &Endpoint, after: Option<&str>) -> HttpRequest {
    let (path, cursor) = match endpoint.dialect {
        Dialect::Anthropic => ("/models?limit=1000", "&after_id="),
        Dialect::Gemini => ("/models?pageSize=1000", "&pageToken="),
        Dialect::Responses | Dialect::Chat | Dialect::ChatCompatible => ("/models", "?after="),
    };
    match after {
        Some(after) => endpoint.get(&format!("{path}{cursor}{after}")),
        None => endpoint.get(path),
    }
}

/// Ask about one model. It costs nothing, so it also proves an address and a key.
pub fn request_one(endpoint: &Endpoint, model: &str) -> HttpRequest {
    endpoint.get(&model_path(model))
}

pub fn parse(dialect: Dialect, body: &str) -> Result<Page, Error> {
    let reply = json::parse(body)?;
    let key = match dialect {
        Dialect::Gemini => "models",
        _ => "data",
    };
    if !reply.get(key).is_some_and(Value::is_array) {
        return Err(Error::protocol("the answer is not a model list", body));
    }
    let read = match dialect {
        Dialect::Anthropic => read_anthropic,
        Dialect::Gemini => read_gemini,
        Dialect::Responses | Dialect::Chat | Dialect::ChatCompatible => read_openai,
    };
    let next = match dialect {
        Dialect::Anthropic if reply.get("has_more") == Some(&Value::Bool(true)) => {
            filled(&reply, "last_id")
        }
        Dialect::Gemini => filled(&reply, "nextPageToken"),
        _ => None,
    };
    Ok(Page {
        models: list(&reply, key).iter().filter_map(read).collect(),
        next: next.map(str::to_owned),
    })
}

fn named(id: &str) -> ModelInfo {
    ModelInfo {
        id: id.to_owned(),
        released: None,
        created: None,
        max_output_tokens: None,
        context_tokens: None,
        efforts: None,
    }
}

fn limit(model: &Value, key: &str) -> Option<u64> {
    model.get(key)?.as_u64().filter(|limit| *limit > 0)
}

fn read_openai(model: &Value) -> Option<ModelInfo> {
    let created = model.get("created").and_then(Value::as_i64);
    Some(ModelInfo {
        created: created.and_then(Day::from_unix_seconds),
        ..named(filled(model, "id")?)
    })
}

fn read_anthropic(model: &Value) -> Option<ModelInfo> {
    // The epoch stands for an unknown date.
    let released = text(model, "created_at")
        .filter(|date| !date.starts_with("1970-01-01"))
        .and_then(|date| date.parse().ok());
    let effort = model
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("effort"));
    let supported = |value: &Value| value.get("supported").and_then(Value::as_bool);
    let efforts = effort.and_then(|effort| {
        Some(if supported(effort)? {
            Effort::ALL
                .into_iter()
                .filter(|level| effort.get(level.as_str()).and_then(supported) == Some(true))
                .collect()
        } else {
            Vec::new()
        })
    });
    Some(ModelInfo {
        released,
        max_output_tokens: limit(model, "max_tokens"),
        context_tokens: limit(model, "max_input_tokens"),
        efforts,
        ..named(filled(model, "id")?)
    })
}

/// The list mixes in models that embed or draw.
fn read_gemini(model: &Value) -> Option<ModelInfo> {
    if !list(model, "supportedGenerationMethods")
        .iter()
        .any(|method| method == "generateContent")
    {
        return None;
    }
    let name = filled(model, "name")?;
    let id = name.strip_prefix("models/").unwrap_or(name);
    Some(ModelInfo {
        max_output_tokens: limit(model, "outputTokenLimit"),
        context_tokens: limit(model, "inputTokenLimit"),
        ..named(id)
    })
}
