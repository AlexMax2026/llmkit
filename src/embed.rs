//! Texts in, vectors out.

use crate::endpoint::{Dialect, Endpoint, HttpRequest};
use crate::error::Error;
use crate::json::{self, count, filled, list};
use crate::protocol::model_path;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct Embeddings {
    pub model: String,
    /// One per text, in the same order.
    pub vectors: Vec<Vec<f32>>,
    /// `None` when the server does not count. Gemini never does.
    pub input_tokens: Option<u64>,
}

pub fn request(endpoint: &Endpoint, model: &str, texts: &[&str]) -> Result<HttpRequest, Error> {
    match endpoint.dialect {
        Dialect::Anthropic => Err(Error::unsupported("Anthropic", "embedding requests")),
        Dialect::Gemini => {
            let path = model_path(model);
            let requests: Vec<Value> = texts
                .iter()
                .map(|text| {
                    json!({
                        "model": path.trim_start_matches('/'),
                        "content": { "parts": [{ "text": text }] },
                    })
                })
                .collect();
            Ok(endpoint.post(
                &format!("{path}:batchEmbedContents"),
                json!({ "requests": requests }).into(),
            ))
        }
        Dialect::Responses | Dialect::Chat | Dialect::ChatCompatible => Ok(endpoint.post(
            "/embeddings",
            json!({ "model": model, "input": texts }).into(),
        )),
    }
}

/// `texts` is how many were sent.
pub fn parse(dialect: Dialect, model: &str, texts: usize, body: &str) -> Result<Embeddings, Error> {
    let reply = json::parse(body)?;
    let (key, values) = match dialect {
        Dialect::Gemini => ("embeddings", "values"),
        _ => ("data", "embedding"),
    };
    let vectors: Vec<Vec<f32>> = list(&reply, key)
        .iter()
        .map(|entry| {
            list(entry, values)
                .iter()
                .filter_map(|number| number.as_f64().map(|number| number as f32))
                .collect()
        })
        .collect();
    let length = vectors.first().map_or(0, Vec::len);
    if vectors.len() != texts || length == 0 || vectors.iter().any(|v| v.len() != length) {
        return Err(Error::protocol(
            format!(
                "{texts} texts came back as {} usable vectors",
                vectors.len()
            ),
            "",
        ));
    }
    Ok(Embeddings {
        model: filled(&reply, "model").unwrap_or(model).to_owned(),
        vectors,
        input_tokens: match reply.get("usage") {
            Some(usage) => count(usage, "prompt_tokens")?,
            None => None,
        },
    })
}
