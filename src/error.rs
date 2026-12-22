//! What went wrong, sorted by what the app can do about it.

use crate::json::{filled, list, text};
use serde_json::Value;
use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The request cannot be written in this dialect. Nothing was sent.
    Invalid(String),
    /// No answer: a wrong address, no network, or a server that is not running.
    Unreachable { url: String, detail: String },
    /// A limit of the HTTP client or of the request ran out. The system giving up on a connection
    /// is [`Error::Unreachable`] or [`Error::Interrupted`].
    Timeout {
        url: String,
        /// It was the limit on connecting, so nothing was sent.
        connecting: bool,
    },
    /// The connection failed after the answer had begun.
    Interrupted { detail: String },
    /// The stream closed before the vendor said the answer was finished.
    Truncated,
    /// The server refused, or reported a failure inside an answer that began well.
    Api(Box<ApiError>),
    /// The server's answer does not follow its own format.
    Protocol { message: String, body: String },
    /// The caller asked to stop.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    /// `None` when the failure came inside an answer that began with 200.
    pub status: Option<u16>,
    pub kind: ErrorKind,
    /// The vendor's own sentence, or the whole body when it holds none.
    pub message: String,
    /// The most specific code the vendor gave, such as `context_length_exceeded`.
    pub code: Option<String>,
    /// The parameter the vendor names.
    pub param: Option<String>,
    /// The values the vendor says that parameter takes.
    pub supported: Vec<String>,
    pub retry_after: Option<Duration>,
    pub request_id: Option<String>,
    /// The body, unchanged.
    pub body: String,
    /// The vendor's own word on retrying, when it gives one.
    should_retry: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The key is missing, wrong or expired.
    Auth,
    /// The key is good but may not do this.
    Permission,
    /// No such model or address.
    NotFound,
    InvalidRequest,
    ContextTooLong,
    RateLimited,
    /// Out of credit or over a spending limit. Waiting does not help.
    Quota,
    Overloaded,
    /// The vendor took too long.
    Timeout,
    Server,
}

/// The response headers an error reads. Names are lowercase.
pub trait Headers {
    fn header(&self, name: &str) -> Option<&str>;
}

impl Headers for [(&str, &str)] {
    fn header(&self, name: &str) -> Option<&str> {
        self.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value)
    }
}

impl Error {
    /// Whether sending the same request again can work.
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Unreachable { .. }
            | Error::Timeout { .. }
            | Error::Interrupted { .. }
            | Error::Truncated => true,
            Error::Api(error) => error.is_retryable(),
            Error::Invalid(_) | Error::Protocol { .. } | Error::Cancelled => false,
        }
    }

    pub(crate) fn protocol(message: impl Into<String>, body: impl fmt::Display) -> Error {
        Error::Protocol {
            message: message.into(),
            body: body.to_string(),
        }
    }

    pub(crate) fn unsupported(dialect: &str, what: &str) -> Error {
        Error::Invalid(format!("{dialect} takes no {what}"))
    }
}

impl ApiError {
    /// From an answer whose status is not 2xx.
    pub fn from_http<H: Headers + ?Sized>(status: u16, headers: &H, body: &str) -> ApiError {
        let mut error = ApiError::read(Some(status), body);
        error.request_id = headers
            .header("request-id")
            .or_else(|| headers.header("x-request-id"))
            .map(str::to_owned);
        error.should_retry = match headers.header("x-should-retry") {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        };
        let wait = |name: &str, unit: f64| {
            let amount: f64 = headers.header(name)?.trim().parse().ok()?;
            Duration::try_from_secs_f64(amount * unit).ok()
        };
        error.retry_after = wait("retry-after-ms", 0.001)
            .or_else(|| wait("retry-after", 1.0))
            .or(error.retry_after);
        error
    }

    /// From an error object inside an answer that began with 200.
    pub(crate) fn from_answer(body: &str) -> Error {
        Error::Api(Box::new(ApiError::read(None, body)))
    }

    pub fn is_retryable(&self) -> bool {
        self.should_retry.unwrap_or(matches!(
            self.kind,
            ErrorKind::RateLimited | ErrorKind::Overloaded | ErrorKind::Timeout | ErrorKind::Server
        ))
    }

    fn read(status: Option<u16>, body: &str) -> ApiError {
        let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        // Gemini's compatible endpoint wraps its error in a list.
        let parsed = match &parsed {
            Value::Array(items) => items.first().unwrap_or(&Value::Null),
            other => other,
        };
        let error = parsed.get("error").unwrap_or(parsed);
        let message = error
            .as_str()
            .or_else(|| filled(error, "message"))
            .or_else(|| filled(parsed, "message"))
            .or_else(|| filled(parsed, "detail"))
            .unwrap_or(body)
            .trim()
            .to_owned();

        let details = list(error, "details");
        let reason = details.iter().find_map(|detail| filled(detail, "reason"));
        let category = filled(error, "type").or_else(|| filled(error, "status"));
        let mut code = filled(error, "code")
            .or_else(|| filled(error.get("details")?, "error_code"))
            .or(reason)
            .or(category)
            .map(str::to_owned);
        let mut param = filled(error, "param").map(str::to_owned);
        // Anthropic names a rejected parameter in the sentence alone:
        // "`temperature` is deprecated for this model."
        if let Some((name, _)) = message
            .strip_prefix('`')
            .and_then(|rest| rest.split_once("` is deprecated for this model"))
        {
            param = Some(name.to_owned());
            code = Some("unsupported_parameter".to_owned());
        }

        ApiError {
            status,
            kind: classify(status, category, code.as_deref(), &message),
            supported: supported_values(&message),
            retry_after: details
                .iter()
                .find_map(|detail| text(detail, "retryDelay")?.strip_suffix('s')?.parse().ok())
                .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok()),
            message,
            code,
            param,
            request_id: filled(parsed, "request_id").map(str::to_owned),
            body: body.to_owned(),
            should_retry: None,
        }
    }
}

/// OpenAI lists what a parameter takes only in the sentence: "Supported values are: 'none',
/// 'low', and 'high'."
fn supported_values(message: &str) -> Vec<String> {
    const MARK: &str = "supported values are";
    let Some(start) = message.to_ascii_lowercase().find(MARK) else {
        return Vec::new();
    };
    let tail = &message[start + MARK.len()..];
    let sentence = tail.split('.').next().unwrap_or(tail);
    sentence
        .split('\'')
        .skip(1)
        .step_by(2)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

fn classify(
    status: Option<u16>,
    category: Option<&str>,
    code: Option<&str>,
    message: &str,
) -> ErrorKind {
    let named = |name: &str| match name {
        "context_length_exceeded" => Some(ErrorKind::ContextTooLong),
        "insufficient_quota"
        | "credit_balance_exhausted"
        | "billing_hard_limit_reached"
        | "billing_error"
        | "enforced_spend_limit_reached" => Some(ErrorKind::Quota),
        name if name.ends_with("_spend_limit_exceeded")
            || name.ends_with("_usage_limit_exceeded") =>
        {
            Some(ErrorKind::Quota)
        }
        "authentication_error" | "invalid_api_key" | "API_KEY_INVALID" | "UNAUTHENTICATED" => {
            Some(ErrorKind::Auth)
        }
        "permission_error" | "PERMISSION_DENIED" => Some(ErrorKind::Permission),
        "not_found_error" | "model_not_found" | "NOT_FOUND" => Some(ErrorKind::NotFound),
        "rate_limit_error" | "rate_limit_exceeded" | "slow_down" | "RESOURCE_EXHAUSTED" => {
            Some(ErrorKind::RateLimited)
        }
        "overloaded_error"
        | "server_is_overloaded"
        | "service_unavailable_error"
        | "UNAVAILABLE" => Some(ErrorKind::Overloaded),
        "timeout_error" | "DEADLINE_EXCEEDED" => Some(ErrorKind::Timeout),
        "api_error" | "server_error" | "INTERNAL" => Some(ErrorKind::Server),
        _ => None,
    };
    if message.starts_with("prompt is too long") {
        return ErrorKind::ContextTooLong;
    }
    if let Some(kind) = code.and_then(named).or_else(|| category.and_then(named)) {
        return kind;
    }
    match status {
        Some(401) => ErrorKind::Auth,
        Some(402) => ErrorKind::Quota,
        Some(403) => ErrorKind::Permission,
        Some(404) => ErrorKind::NotFound,
        Some(408 | 504) => ErrorKind::Timeout,
        Some(429) => ErrorKind::RateLimited,
        Some(503 | 529) => ErrorKind::Overloaded,
        Some(400..=499) => ErrorKind::InvalidRequest,
        _ => ErrorKind::Server,
    }
}

/// Enough of a body to recognize it, without filling a log line.
fn excerpt(body: &str) -> String {
    const LIMIT: usize = 2000;
    match body.char_indices().nth(LIMIT) {
        Some((end, _)) => format!("{}… ({} bytes)", &body[..end], body.len()),
        None => body.to_owned(),
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Invalid(message) => f.write_str(message),
            Error::Unreachable { url, detail } => write!(f, "couldn't reach {url}: {detail}"),
            Error::Timeout {
                url,
                connecting: true,
            } => write!(f, "couldn't connect to {url} in time"),
            Error::Timeout { url, .. } => write!(f, "{url} did not answer in time"),
            Error::Interrupted { detail } => {
                write!(f, "the connection failed during the answer: {detail}")
            }
            Error::Truncated => f.write_str("the answer stopped before it was finished"),
            Error::Api(error) => error.fmt(f),
            Error::Protocol { message, body } if body.is_empty() => f.write_str(message),
            Error::Protocol { message, body } => write!(f, "{message}: {}", excerpt(body)),
            Error::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(status) => write!(f, "{status}: {}", excerpt(&self.message)),
            None => f.write_str(&excerpt(&self.message)),
        }
    }
}

impl std::error::Error for Error {}
