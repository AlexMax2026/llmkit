//! What OpenAI's two APIs share.

use crate::error::Error;
use crate::json::count;
use crate::message::Image;
use crate::request::{Request, ServiceTier};
use crate::usage::Usage;
use serde_json::{Value, json};

pub(super) struct UsageKeys {
    pub input: &'static str,
    pub output: &'static str,
    pub input_details: &'static str,
    pub output_details: &'static str,
}

/// `None` when the input or output count is missing.
pub(super) fn read_usage(usage: &Value, keys: &UsageKeys) -> Result<Option<Usage>, Error> {
    let (Some(input), Some(output)) = (count(usage, keys.input)?, count(usage, keys.output)?)
    else {
        return Ok(None);
    };
    let none = Value::Null;
    let details = usage.get(keys.input_details).unwrap_or(&none);
    let read = count(details, "cached_tokens")?.unwrap_or(0);
    let written = count(details, "cache_write_tokens")?;
    // Without a split, everything was written for the default 30 minutes.
    let (short, long) = match details.get("cache_write_tokens_details") {
        Some(split) if !split.is_null() => (
            count(split, "ttl_30m_tokens")?.unwrap_or(0),
            count(split, "ttl_12h_tokens")?.unwrap_or(0),
        ),
        _ => (written.unwrap_or(0), 0),
    };
    if written.is_some_and(|total| short + long != total) || read + short + long > input {
        return Err(Error::protocol(
            "the cache token counts do not add up",
            usage,
        ));
    }
    Ok(Some(Usage {
        input,
        output,
        thinking: match usage.get(keys.output_details) {
            Some(details) => count(details, "reasoning_tokens")?,
            None => None,
        },
        cache_read: read,
        cache_write_30m: short,
        cache_write_12h: long,
        ..Usage::default()
    }))
}

pub(super) fn service_tier(tier: ServiceTier) -> &'static str {
    match tier {
        ServiceTier::Default => "default",
        ServiceTier::Flex => "flex",
        ServiceTier::Fast => "fast",
    }
}

/// The instructions of a model that thinks come from the "developer".
pub(super) fn system_role(request: &Request) -> &'static str {
    if request.effort.is_some() {
        "developer"
    } else {
        "system"
    }
}

pub(super) fn image_url(image: &Image) -> String {
    match image {
        Image::Inline { media_type, data } => format!("data:{media_type};base64,{data}"),
        Image::Url { url } => url.clone(),
    }
}

/// OpenAI wants arguments as JSON inside a string.
pub(super) fn arguments_text(input: &Value) -> Value {
    match input {
        // Arguments that were not JSON go back the way they came.
        Value::String(raw) => json!(raw),
        input => json!(input.to_string()),
    }
}
