//! Anthropic Messages. <https://platform.claude.com/docs/en/api/messages>

use super::{Answer, Asked, Finished, push_text, push_thinking};
use crate::adjustment::Adjustment;
use crate::endpoint::Dialect;
use crate::error::{ApiError, Error};
use crate::json::{self, arguments, count, filled, list, text};
use crate::message::{Block, Image, Message, Role, ToolCall};
use crate::ordered::Json;
use crate::request::{Request, ServiceTier, ToolChoice};
use crate::response::{Citation, Event, Response, Stop};
use crate::usage::Usage;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, VecDeque};

pub(crate) const VERSION: &str = "2026-10-21";
const NAME: &str = "Anthropic Messages";

pub(super) fn write(
    request: &Request,
    stream: bool,
    adjustments: &mut Vec<Adjustment>,
) -> Result<(String, Json), Error> {
    for (set, what) in [
        (request.temperature.is_some(), "temperature"),
        (request.top_p.is_some(), "top_p"),
        (request.top_k.is_some(), "top_k"),
        (request.service_tier == Some(ServiceTier::Flex), "flex tier"),
        (
            request.web_search,
            "plain web search switch: add its search tool through `extra`",
        ),
    ] {
        if set {
            return Err(Error::unsupported(NAME, what));
        }
    }
    let Some(max_tokens) = request.max_tokens else {
        return Err(Error::Invalid(format!("{NAME} needs max_tokens")));
    };

    let mut body = json!({ "model": request.model, "max_tokens": max_tokens });
    if let Some(system) = &request.system {
        let mut block = json!({ "type": "text", "text": system });
        if let Some(life) = request.cache_system {
            block["cache_control"] = json!({ "type": "ephemeral", "ttl": life });
        }
        body["system"] = json!([block]);
    }
    body["messages"] = request.messages.iter().map(write_message).collect();
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| {
                let mut out = json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": null,
                });
                if tool.strict {
                    out["strict"] = json!(true);
                }
                out
            })
            .collect();
        match &request.tool_choice {
            ToolChoice::Auto => {}
            ToolChoice::None => body["tool_choice"] = json!({ "type": "none" }),
            ToolChoice::Any => body["tool_choice"] = json!({ "type": "any" }),
            ToolChoice::Named(name) => {
                body["tool_choice"] = json!({ "type": "tool", "name": name });
            }
        }
    }
    let mut output = Map::new();
    if let Some(effort) = request.effort {
        output.insert("effort".to_owned(), json!(effort));
    }
    let schema = request
        .schema
        .as_ref()
        .and_then(|schema| enforced_schema(&request.model, &schema.schema, adjustments));
    if schema.is_some() {
        let format = json!({ "type": "json_schema", "schema": null });
        output.insert("format".to_owned(), format);
    }
    if !output.is_empty() {
        body["output_config"] = Value::Object(output);
    }
    if request.show_thinking {
        body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
    }
    if request.service_tier == Some(ServiceTier::Fast) {
        body["speed"] = json!("fast");
    }
    if stream {
        body["stream"] = json!(true);
    }
    let mut body = Json::from(body);
    if let Some(schema) = schema {
        body.put("/output_config/format/schema", schema);
    }
    for (at, tool) in request.tools.iter().enumerate() {
        let parameters = if tool.strict {
            supported_schema(&tool.parameters)
        } else {
            tool.parameters.clone()
        };
        body.put(&format!("/tools/{at}/input_schema"), parameters);
    }
    Ok(("/messages".to_owned(), body))
}

fn write_message(message: &Message) -> Value {
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    let content = match (message.native_for(Dialect::Anthropic), message.plain_text()) {
        (Some(native), _) => native.clone(),
        (None, Some(text)) => json!(text),
        (None, None) => message.content.iter().map(write_block).collect(),
    };
    json!({ "role": role, "content": content })
}

fn write_block(block: &Block) -> Value {
    match block {
        Block::Text { text } => json!({ "type": "text", "text": text }),
        Block::Image(image) => write_image(image),
        Block::ToolCall(call) => json!({
            "type": "tool_use", "id": call.id, "name": call.name, "input": call.input,
        }),
        Block::ToolResult(result) => {
            let content = if result.images.is_empty() {
                json!(result.text)
            } else {
                std::iter::once(json!({ "type": "text", "text": result.text }))
                    .chain(result.images.iter().map(write_image))
                    .collect()
            };
            let mut out = json!({
                "type": "tool_result", "tool_use_id": result.id, "content": content,
            });
            if result.is_error {
                out["is_error"] = json!(true);
            }
            out
        }
    }
}

fn write_image(image: &Image) -> Value {
    let source = match image {
        Image::Inline { media_type, data } => {
            json!({ "type": "base64", "media_type": media_type, "data": data })
        }
        Image::Url { url } => json!({ "type": "url", "url": url }),
    };
    json!({ "type": "image", "source": source })
}

/// Structured outputs refuse these keywords. The app still has to check them on the answer.
const UNSUPPORTED_KEYWORDS: [&str; 8] = [
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "maxItems",
];

fn supported_schema(node: &Json) -> Json {
    let Json::Object(node) = node else {
        return node.clone();
    };
    let each = |children: &Json| match children {
        Json::Object(entries) => Json::Object(
            entries
                .iter()
                .map(|(name, child)| (name.clone(), supported_schema(child)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.iter().map(supported_schema).collect()),
        other => other.clone(),
    };
    let is_over_one = |value: &Json| match value {
        Json::Scalar(value) => value.as_u64().is_some_and(|least| least > 1),
        _ => false,
    };
    let mut out = Vec::new();
    for (key, value) in node {
        let value = match key.as_str() {
            key if UNSUPPORTED_KEYWORDS.contains(&key) => continue,
            "minItems" if is_over_one(value) => continue,
            "properties" | "$defs" | "definitions" | "anyOf" | "allOf" => each(value),
            "items" => supported_schema(value),
            _ => value.clone(),
        };
        out.push((key.clone(), value));
    }
    Json::Object(out)
}

const MAX_UNIONS: usize = 16;
const MAX_OPTIONAL: usize = 24;

/// The schema as the API takes it. `None` when it is over the model's limits.
fn enforced_schema(model: &str, schema: &Json, adjustments: &mut Vec<Adjustment>) -> Option<Json> {
    let schema = supported_schema(schema);
    if !is_later_than_5_5(model) {
        let (unions, optional) = count_parameters(&schema);
        if unions > MAX_UNIONS || optional > MAX_OPTIONAL {
            adjustments.push(Adjustment::SchemaUnconstrained { unions, optional });
            return None;
        }
    }
    Some(schema)
}

/// Models up to Claude 5.5 limit a schema to 16 union and 24 optional parameters.
/// <https://platform.claude.com/docs/en/build-with-claude/structured-outputs/schema-rules>
fn is_later_than_5_5(model: &str) -> bool {
    let mut parts = model.split('-');
    if parts.next() != Some("claude") || parts.next().is_none() {
        return false;
    }
    let mut number = || -> Option<u32> {
        let part = parts.next()?;
        // Eight digits are a date, not a version.
        (part.len() <= 2).then(|| part.parse().ok())?
    };
    match (number(), number()) {
        (Some(major), minor) => (major, minor.unwrap_or(0)) > (5, 5),
        _ => false,
    }
}

fn count_parameters(node: &Json) -> (usize, usize) {
    let is_list = |key: &str| matches!(node.get(key), Some(Json::Array(_)));
    let mut unions = usize::from(is_list("type") || is_list("anyOf"));
    let mut optional = 0;
    let mut add = |(u, o): (usize, usize)| {
        unions += u;
        optional += o;
    };
    if let Some(Json::Object(properties)) = node.get("properties") {
        let required: &[Json] = match node.get("required") {
            Some(Json::Array(names)) => names,
            _ => &[],
        };
        let is_required = |name: &str| {
            required
                .iter()
                .any(|entry| matches!(entry, Json::Scalar(e) if e == name))
        };
        for (name, child) in properties {
            if !is_required(name) {
                add((0, 1));
            }
            add(count_parameters(child));
        }
    }
    if let Some(items) = node.get("items") {
        add(count_parameters(items));
    }
    (unions, optional)
}

pub(super) fn read(asked: &Asked, message: Value) -> Result<Response, Error> {
    let Some(reason) = filled(&message, "stop_reason") else {
        return Err(Error::protocol("the answer has no stop reason", &message));
    };
    let stop = read_stop(reason, message.get("stop_details"));
    let none = Value::Null;
    let counts = message.get("usage").unwrap_or(&none);
    // A server that copies this API may leave them out.
    let usage = read_usage(counts)?;
    // Fast mode is a field of its own, beside a tier that keeps saying "standard".
    let service_tier = filled(counts, "speed")
        .filter(|speed| *speed == "fast")
        .or_else(|| filled(counts, "service_tier"))
        .map(str::to_owned);

    let content = list(&message, "content");
    let of_type = |kind: &'static str| {
        content
            .iter()
            .filter(move |block| text(block, "type") == Some(kind))
    };
    let mut texts = of_type("text").filter_map(|block| text(block, "text"));
    // With a schema the last block is the JSON, and any before it are remarks.
    let answer: String = if asked.schema {
        texts.next_back().unwrap_or_default().to_owned()
    } else {
        texts.collect()
    };
    let citations = of_type("text")
        .flat_map(|block| list(block, "citations"))
        .filter_map(read_citation)
        .collect();
    let tool_calls = of_type("tool_use")
        .map(|block| {
            Ok(ToolCall {
                id: required(block, "id")?,
                name: required(block, "name")?,
                input: block.get("input").cloned().unwrap_or_else(|| json!({})),
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(Finished {
        dialect: Dialect::Anthropic,
        model: filled(&message, "model").unwrap_or(&asked.model).to_owned(),
        text: answer,
        thinking: of_type("thinking")
            .filter_map(|block| text(block, "thinking"))
            .collect(),
        tool_calls,
        citations,
        stop,
        stop_reason: Some(reason.to_owned()),
        usage,
        service_tier,
        native: Value::Array(content.to_vec()),
        raw: message,
    }
    .into())
}

fn required(block: &Value, key: &str) -> Result<String, Error> {
    filled(block, key)
        .map(str::to_owned)
        .ok_or_else(|| Error::protocol(format!("a tool call has no {key}"), block))
}

fn read_stop(reason: &str, details: Option<&Value>) -> Stop {
    let detail = |key: &str| details.and_then(|d| filled(d, key)).map(str::to_owned);
    match reason {
        "end_turn" => Stop::End,
        "stop_sequence" => Stop::StopSequence,
        "tool_use" => Stop::ToolUse,
        "pause_turn" => Stop::Paused,
        "max_tokens" => Stop::MaxTokens,
        "model_context_window_exceeded" => Stop::ContextWindow,
        "refusal" => Stop::Refusal {
            category: detail("category"),
            explanation: detail("explanation"),
        },
        "schema_enforcement_failed" => Stop::SchemaFailed,
        other => Stop::Other {
            reason: other.to_owned(),
        },
    }
}

/// `None` when the input or output count is missing.
fn read_usage(usage: &Value) -> Result<Option<Usage>, Error> {
    let (Some(input), Some(output)) = (
        count(usage, "input_tokens")?,
        count(usage, "output_tokens")?,
    ) else {
        return Ok(None);
    };
    let none = Value::Null;
    let split = usage.get("cache_creation").unwrap_or(&none);
    let details = usage.get("output_tokens_details").unwrap_or(&none);
    let written = count(usage, "cache_creation_input_tokens")?;
    let long = count(split, "ephemeral_1h_input_tokens")?.unwrap_or(0);
    // Without a split, everything was written for the default five minutes.
    let short = match count(split, "ephemeral_5m_input_tokens")? {
        Some(short) => Some(short),
        None => written.unwrap_or(0).checked_sub(long),
    };
    let Some(short) = short.filter(|short| written.is_none_or(|total| short + long == total))
    else {
        return Err(Error::protocol(
            "the cache token counts do not add up",
            usage,
        ));
    };
    let read = count(usage, "cache_read_input_tokens")?.unwrap_or(0);
    Ok(Some(Usage {
        input: input + read + short + long,
        output,
        thinking: count(details, "thinking_tokens")?,
        cache_read: read,
        cache_write_5m: short,
        cache_write_1h: long,
        ..Usage::default()
    }))
}

fn read_citation(citation: &Value) -> Option<Citation> {
    Some(Citation {
        url: filled(citation, "url")?.to_owned(),
        title: text(citation, "title").unwrap_or_default().to_owned(),
        span: None,
    })
}

/// Rebuilds the message a plain request would have returned, then reads it the same way.
pub(super) struct Stream {
    asked: Asked,
    message: Option<Value>,
    /// Whether the final output count has come. The one in message_start is only a beginning.
    counted: bool,
    blocks: BTreeMap<u64, Growing>,
}

/// A content block as it grows.
struct Growing {
    value: Value,
    arguments: String,
}

impl Stream {
    pub(super) fn new(asked: Asked) -> Stream {
        Stream {
            asked,
            message: None,
            counted: false,
            blocks: BTreeMap::new(),
        }
    }

    fn message(&mut self) -> Result<&mut Value, Error> {
        self.message
            .as_mut()
            .ok_or_else(|| Error::protocol("the stream has no message_start", ""))
    }
}

impl Answer for Stream {
    fn event(&mut self, name: &str, data: &str, out: &mut VecDeque<Event>) -> Result<(), Error> {
        let mut event = json::parse_event(data)?;
        let kind = text(&event, "type").unwrap_or(name).to_owned();
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
        match kind.as_str() {
            "message_start" => self.message = Some(json::object(event["message"].take())),
            "content_block_start" => {
                self.blocks.insert(
                    index,
                    Growing {
                        value: json::object(event["content_block"].take()),
                        arguments: String::new(),
                    },
                );
            }
            "content_block_delta" => {
                let Some(delta) = event.get("delta") else {
                    return Err(Error::protocol("a delta event has no delta", data));
                };
                let Some(block) = self.blocks.get_mut(&index) else {
                    return Err(Error::protocol("a delta came before its block", data));
                };
                match text(delta, "type") {
                    Some("text_delta") => {
                        let piece = text(delta, "text")
                            .ok_or_else(|| Error::protocol("a text delta has no text", data))?;
                        block.append("text", piece);
                        if !self.asked.schema {
                            push_text(out, piece);
                        }
                    }
                    Some("thinking_delta") => {
                        let piece = text(delta, "thinking").unwrap_or_default();
                        block.append("thinking", piece);
                        push_thinking(out, piece);
                    }
                    Some("signature_delta") => {
                        block.append("signature", text(delta, "signature").unwrap_or_default());
                    }
                    Some("input_json_delta") => block
                        .arguments
                        .push_str(text(delta, "partial_json").unwrap_or_default()),
                    Some("citations_delta") => {
                        if let Some(citation) = delta.get("citation") {
                            out.extend(read_citation(citation).map(Event::Citation));
                            block.cite(citation.clone());
                        }
                    }
                    // New kinds of delta may appear at any time.
                    _ => {}
                }
            }
            "message_delta" => {
                let delta = event["delta"].take();
                let usage = event["usage"].take();
                self.counted |= count(&usage, "output_tokens")?.is_some();
                let message = self.message()?;
                if let Value::Object(delta) = delta {
                    for (key, value) in delta {
                        message[key] = value;
                    }
                }
                // These counts are running totals. The input and cache counts of message_start
                // stay unless they are repeated here.
                if let Value::Object(usage) = usage {
                    if !message["usage"].is_object() {
                        message["usage"] = json!({});
                    }
                    for (key, value) in usage {
                        message["usage"][key] = value;
                    }
                }
            }
            "message_stop" => {
                let blocks = std::mem::take(&mut self.blocks);
                let counted = self.counted;
                let message = self.message()?;
                if !counted {
                    message["usage"] = Value::Null;
                }
                message["content"] = blocks.into_values().map(Growing::close).collect();
                let message = message.take();
                let response = read(&self.asked, message)?;
                if self.asked.schema && response.stop.is_complete() {
                    push_text(out, &response.text);
                }
                out.push_back(Event::Done(Box::new(response)));
            }
            "error" => return Err(ApiError::from_answer(data)),
            _ => {}
        }
        Ok(())
    }

    fn end(&mut self, _out: &mut VecDeque<Event>) -> Result<(), Error> {
        Err(Error::Truncated)
    }

    fn usage(&self) -> Option<Usage> {
        read_usage(self.message.as_ref()?.get("usage")?).ok()?
    }
}

impl Growing {
    fn append(&mut self, key: &str, piece: &str) {
        match self.value.get_mut(key) {
            Some(Value::String(whole)) => whole.push_str(piece),
            _ => self.value[key] = json!(piece),
        }
    }

    fn cite(&mut self, citation: Value) {
        match self.value.get_mut("citations") {
            Some(Value::Array(citations)) => citations.push(citation),
            _ => self.value["citations"] = json!([citation]),
        }
    }

    /// A strict tool block of a newer model may never send its own stop event, so blocks are
    /// closed with the message.
    fn close(mut self) -> Value {
        if !self.arguments.is_empty() {
            self.value["input"] = arguments(&self.arguments);
        }
        self.value
    }
}
