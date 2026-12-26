//! Where to send a request, and the request in wire form.

use crate::ordered::Json;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// A wire format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Dialect {
    /// Anthropic Messages.
    Anthropic,
    /// OpenAI Responses.
    Responses,
    /// OpenAI Chat Completions at OpenAI itself: its newer field names, and held to its spec.
    Chat,
    /// Chat Completions at any other server: the older field names every server knows, and lenient
    /// about what comes back.
    ChatCompatible,
    /// Gemini generateContent.
    Gemini,
}

impl Dialect {
    fn version_path(self) -> &'static str {
        match self {
            Dialect::Gemini => "/v1beta",
            _ => "/v1",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub dialect: Dialect,
    base: String,
    key: Option<String>,
}

impl Endpoint {
    /// From an address without a version, such as `https://api.anthropic.com`.
    pub fn server_root(dialect: Dialect, url: &str, key: Option<String>) -> Endpoint {
        let root = url.trim().trim_end_matches('/');
        Endpoint::api_base(dialect, &format!("{root}{}", dialect.version_path()), key)
    }

    /// From an address that already holds the version, such as `http://localhost:11434/v1`.
    pub fn api_base(dialect: Dialect, url: &str, key: Option<String>) -> Endpoint {
        Endpoint {
            dialect,
            base: url.trim().trim_end_matches('/').to_owned(),
            // A server on this machine often wants no key, and then no auth header is sent.
            key: key.filter(|key| !key.trim().is_empty()),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub(crate) fn get(&self, path: &str) -> HttpRequest {
        let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
        headers.extend(self.identity());
        HttpRequest {
            method: Method::Get,
            url: format!("{}{path}", self.base),
            headers,
            body: None,
            timeout: None,
        }
    }

    pub(crate) fn post(&self, path: &str, body: Json) -> HttpRequest {
        let mut request = self.get(path);
        request.method = Method::Post;
        request
            .headers
            .push(("content-type".to_owned(), "application/json".to_owned()));
        request.body = Some(body);
        request
    }

    /// The key rides in a header, never in the address: addresses end up in errors and logs.
    fn identity(&self) -> Vec<(String, String)> {
        let mut headers = Vec::new();
        if self.dialect == Dialect::Anthropic {
            headers.push((
                "anthropic-version".to_owned(),
                crate::protocol::ANTHROPIC_VERSION.to_owned(),
            ));
        }
        if let Some(key) = &self.key {
            headers.push(match self.dialect {
                Dialect::Anthropic => ("x-api-key".to_owned(), key.clone()),
                Dialect::Gemini => ("x-goog-api-key".to_owned(), key.clone()),
                Dialect::Responses | Dialect::Chat | Dialect::ChatCompatible => {
                    ("authorization".to_owned(), format!("Bearer {key}"))
                }
            });
        }
        headers
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("dialect", &self.dialect)
            .field("base", &self.base)
            .field("key", &self.key.as_ref().map(|_| "hidden"))
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// A request ready to send, for any HTTP client.
#[derive(Clone, PartialEq)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    /// One of these may hold the key. `Debug` hides their values.
    pub headers: Vec<(String, String)>,
    pub body: Option<Json>,
    pub timeout: Option<Duration>,
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &names)
            .field("body", &self.body)
            .field("timeout", &self.timeout)
            .finish()
    }
}

pub(crate) fn component(id: &str) -> String {
    let mut path = String::new();
    for byte in id.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                path.push(char::from(byte));
            }
            _ => path.push_str(&format!("%{byte:02X}")),
        }
    }
    path
}
