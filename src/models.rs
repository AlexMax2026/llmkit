//! Which models an endpoint offers, and what it says about them.

use crate::day::Day;
use crate::effort::Effort;
use crate::endpoint::{Dialect, Endpoint, HttpRequest};
use crate::error::Error;
use crate::json::{self, filled, list, text};
use crate::protocol::model_path;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    /// When the vendor released it.
    pub released: Option<Day>,
    /// When the vendor made it, which may be before the release. OpenAI tells only this.
    pub created: Option<Day>,
    pub shutdown: Option<Day>,
    pub structured_outputs: Option<bool>,
    pub max_output_tokens: Option<u64>,
    pub context_tokens: Option<u64>,
    /// `None` when the vendor does not say. Empty when the model takes no effort parameter.
    pub efforts: Option<Vec<Effort>>,
}

impl ModelInfo {
    /// The stable family id for looking up the price of a dated snapshot.
    pub fn price_id(&self) -> &str {
        crate::catalog::undated(&self.id).unwrap_or(&self.id)
    }
}

/// OpenAI's model list omits endpoint and schema support. Only check ids already present
/// in the public price table so a private deployment name never reaches the docs site.
pub fn supports_structured_chat(
    id: &str,
    published: &crate::pricing::Refresh,
    mut get: impl FnMut(&str) -> Option<String>,
) -> Option<bool> {
    if !published.published.contains(id)
        || !(id.starts_with("gpt-") || id.starts_with('o'))
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
    {
        return None;
    }
    let text = get(&format!(
        "https://developers.openai.com/api/docs/models/{id}.md"
    ))?;
    if !text
        .lines()
        .any(|line| line.trim() == format!("Model ID: `{id}`"))
    {
        return None;
    }
    let chat = text.lines().find(|l| {
        l.trim()
            .starts_with("| Chat Completions | `v1/chat/completions` |")
    })?;
    let (_, features) = text.split_once("## Supported features")?;
    Some(
        chat.trim().ends_with("| Supported |")
            && features
                .lines()
                .take_while(|l| !l.starts_with('#'))
                .any(|l| l.trim() == "- structured_outputs"),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub models: Vec<ModelInfo>,
    /// Pass it to [`request`] for the rest of the list.
    pub next: Option<String>,
}

/// Collect one complete listing, including when an application supplies its own transport.
#[derive(Default)]
pub struct Listing {
    cursors: BTreeSet<String>,
    ids: BTreeSet<String>,
    found: Vec<ModelInfo>,
}

impl Listing {
    /// The next cursor, or `None` when the list is complete. Discard the listing on error.
    pub fn push(&mut self, page: Page) -> Result<Option<String>, Error> {
        if let Some(cursor) = &page.next
            && (self.cursors.len() >= 100 || !self.cursors.insert(cursor.clone()))
        {
            return Err(Error::protocol("model list pagination did not finish", ""));
        }
        self.found.extend(
            page.models
                .into_iter()
                .filter(|info| self.ids.insert(info.id.clone())),
        );
        Ok(page.next)
    }

    pub fn finish(self) -> Vec<ModelInfo> {
        self.found
    }
}

/// Ask for the list, from the start or from where a page ended.
pub fn request(endpoint: &Endpoint, after: Option<&str>) -> HttpRequest {
    let (path, cursor) = match endpoint.dialect {
        Dialect::Anthropic => ("/models?limit=1000", "&after_id="),
        Dialect::Gemini => ("/models?pageSize=1000", "&pageToken="),
        Dialect::Responses | Dialect::Chat | Dialect::ChatCompatible => ("/models", "?after="),
    };
    match after {
        Some(after) => endpoint.get(&format!(
            "{path}{cursor}{}",
            crate::endpoint::component(after)
        )),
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
        Dialect::Anthropic | Dialect::Chat | Dialect::Responses | Dialect::ChatCompatible
            if reply.get("has_more") == Some(&Value::Bool(true)) =>
        {
            Some(
                filled(&reply, "last_id")
                    .ok_or_else(|| Error::protocol("model list lacks a continuation id", ""))?,
            )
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
        shutdown: None,
        structured_outputs: None,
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
        shutdown: text(model, "shutdown_date").and_then(|date| date.parse().ok()),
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
        structured_outputs: model
            .pointer("/capabilities/structured_outputs/supported")
            .and_then(Value::as_bool),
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
