//! Gemini generateContent. <https://ai.google.dev/api/generate-content>

use super::{Answer, Asked, Finished, push_text, push_thinking};
use crate::effort::Effort;
use crate::endpoint::Dialect;
use crate::error::{ApiError, Error};
use crate::json::{self, count, filled, list, text};
use crate::message::{Block, Image, Message, Role, ToolCall, ToolResult};
use crate::ordered::Json;
use crate::request::{Request, ToolChoice};
use crate::response::{Citation, Event, Response, Stop};
use crate::usage::Usage;
use serde_json::{Map, Value, json};
use std::collections::VecDeque;

const NAME: &str = "Gemini";

/// Marks an id made here for a call Gemini sent without one, so it is not sent back.
const OWN_ID: &str = "llmkit-call-";

pub(super) fn write(request: &Request, stream: bool) -> Result<(String, Json), Error> {
    if request.service_tier.is_some() {
        return Err(Error::unsupported(NAME, "service tier"));
    }
    let mut body = json!({});
    if let Some(system) = &request.system {
        body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
    }
    body["contents"] = request
        .messages
        .iter()
        .map(write_message)
        .collect::<Result<_, _>>()?;

    let mut config = Map::new();
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            config.insert(key.to_owned(), value);
        }
    };
    set("maxOutputTokens", request.max_tokens.map(|v| json!(v)));
    set("temperature", request.temperature.map(|v| json!(v)));
    set("topP", request.top_p.map(|v| json!(v)));
    set("topK", request.top_k.map(|v| json!(v)));
    if request.schema.is_some() {
        set("responseMimeType", Some(json!("application/json")));
        set("responseJsonSchema", Some(Value::Null));
    }
    let mut thinking = Map::new();
    if let Some(effort) = request.effort {
        thinking.insert("thinkingLevel".to_owned(), json!(thinking_level(effort)?));
    }
    if request.show_thinking {
        thinking.insert("includeThoughts".to_owned(), json!(true));
    }
    if !thinking.is_empty() {
        set("thinkingConfig", Some(Value::Object(thinking)));
    }
    if !config.is_empty() {
        body["generationConfig"] = Value::Object(config);
    }

    let mut tools = Vec::new();
    if !request.tools.is_empty() {
        let declarations: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parametersJsonSchema": null,
                })
            })
            .collect();
        tools.push(json!({ "functionDeclarations": declarations }));
        let choice = match &request.tool_choice {
            ToolChoice::Auto => None,
            ToolChoice::None => Some(json!({ "mode": "NONE" })),
            ToolChoice::Any => Some(json!({ "mode": "ANY" })),
            ToolChoice::Named(name) => {
                Some(json!({ "mode": "ANY", "allowedFunctionNames": [name] }))
            }
        };
        if let Some(choice) = choice {
            body["toolConfig"] = json!({ "functionCallingConfig": choice });
        }
    }
    if request.web_search {
        tools.push(json!({ "google_search": {} }));
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    let mut body = Json::from(body);
    if let Some(schema) = &request.schema {
        body.put(
            "/generationConfig/responseJsonSchema",
            schema.schema.clone(),
        );
    }
    for (at, tool) in request.tools.iter().enumerate() {
        body.put(
            &format!("/tools/0/functionDeclarations/{at}/parametersJsonSchema"),
            tool.parameters.clone(),
        );
    }
    let verb = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    Ok((format!("{}:{verb}", model_path(&request.model)), body))
}

/// Gemini names models `models/<id>`; both forms are accepted here.
pub(crate) fn model_path(model: &str) -> String {
    let id = model.strip_prefix("models/").unwrap_or(model);
    let mut path = String::from("/models/");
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

fn thinking_level(effort: Effort) -> Result<&'static str, Error> {
    match effort {
        Effort::Minimal => Ok("MINIMAL"),
        Effort::Low => Ok("LOW"),
        Effort::Medium => Ok("MEDIUM"),
        Effort::High => Ok("HIGH"),
        Effort::Xhigh => Ok("XHIGH"),
        Effort::None | Effort::Max => Err(Error::unsupported(NAME, &format!("effort {effort}"))),
    }
}

fn write_message(message: &Message) -> Result<Value, Error> {
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "model",
    };
    let parts = match message.native_for(Dialect::Gemini) {
        Some(native) => native.clone(),
        None => message
            .content
            .iter()
            .map(write_block)
            .collect::<Result<_, _>>()?,
    };
    Ok(json!({ "role": role, "parts": parts }))
}

fn write_block(block: &Block) -> Result<Value, Error> {
    Ok(match block {
        Block::Text { text } => json!({ "text": text }),
        Block::Image(image) => write_image(image)?,
        Block::ToolCall(call) => {
            let mut out = json!({ "name": call.name, "args": call.input });
            keep_id(&mut out, &call.id);
            json!({ "functionCall": out })
        }
        Block::ToolResult(result) => json!({ "functionResponse": write_result(result)? }),
    })
}

fn write_result(result: &ToolResult) -> Result<Value, Error> {
    let key = if result.is_error { "error" } else { "output" };
    let mut out = json!({ "name": result.name, "response": { key: result.text } });
    keep_id(&mut out, &result.id);
    if !result.images.is_empty() {
        out["parts"] = result
            .images
            .iter()
            .map(write_image)
            .collect::<Result<_, _>>()?;
    }
    Ok(out)
}

fn keep_id(out: &mut Value, id: &str) {
    if !id.starts_with(OWN_ID) {
        out["id"] = json!(id);
    }
}

fn write_image(image: &Image) -> Result<Value, Error> {
    match image {
        Image::Inline { media_type, data } => {
            Ok(json!({ "inlineData": { "mimeType": media_type, "data": data } }))
        }
        Image::Url { .. } => Err(Error::unsupported(
            NAME,
            "image address: send the image itself",
        )),
    }
}

pub(super) fn read(asked: &Asked, reply: Value) -> Result<Response, Error> {
    let mut answer = Collected::default();
    answer.take(reply, &mut VecDeque::new());
    answer.conclude(asked)
}

/// An answer as it comes together. A stream sends the same object as a plain request, in parts.
#[derive(Default)]
struct Collected {
    model: Option<String>,
    parts: Vec<Value>,
    finish: Option<String>,
    blocked: Option<String>,
    usage: Value,
    citations: Vec<Citation>,
    last: Value,
}

impl Collected {
    fn take(&mut self, reply: Value, out: &mut VecDeque<Event>) {
        if let Some(model) = filled(&reply, "modelVersion") {
            self.model = Some(model.to_owned());
        }
        // Running totals, of which a chunk may repeat only some.
        if let Some(Value::Object(usage)) = reply.get("usageMetadata") {
            for (key, value) in usage {
                self.usage[key] = value.clone();
            }
        }
        if let Some(feedback) = reply.get("promptFeedback") {
            self.blocked = filled(feedback, "blockReason").map(str::to_owned);
        }
        let candidate = json::first(&reply, "candidates");
        if let Some(finish) = filled(candidate, "finishReason") {
            self.finish = Some(finish.to_owned());
        }
        let found: Vec<Citation> = list(&candidate["groundingMetadata"], "groundingChunks")
            .iter()
            .filter_map(read_citation)
            .collect();
        if !found.is_empty() {
            self.citations = found;
        }
        for part in list(&candidate["content"], "parts") {
            if let Some(words) = text(part, "text") {
                if is_thought(part) {
                    push_thinking(out, words);
                } else {
                    push_text(out, words);
                }
            }
            self.part(part.clone());
        }
        self.last = reply;
    }

    /// Joins the pieces of one text. A part with a signature stays whole, because the signature
    /// belongs to it.
    fn part(&mut self, part: Value) {
        let is_plain = |part: &Value| {
            part.as_object()
                .is_some_and(|part| part.keys().all(|key| key == "text" || key == "thought"))
        };
        if let Some(last) = self.parts.last_mut()
            && is_plain(last)
            && is_plain(&part)
            && is_thought(last) == is_thought(&part)
            && let (Some(Value::String(whole)), Some(more)) =
                (last.get_mut("text"), text(&part, "text"))
        {
            whole.push_str(more);
            return;
        }
        self.parts.push(part);
    }

    fn conclude(&mut self, asked: &Asked) -> Result<Response, Error> {
        let answer = std::mem::take(self);
        let stop_reason = answer.finish.clone().or(answer.blocked.clone());
        let stop = match (answer.finish.as_deref(), answer.blocked) {
            (None, Some(reason)) => refused(&reason),
            (None, None) => return Err(Error::Truncated),
            (Some("STOP"), _) => Stop::End,
            (Some("MAX_TOKENS"), _) => Stop::MaxTokens,
            (
                Some(
                    reason @ ("SAFETY"
                    | "RECITATION"
                    | "BLOCKLIST"
                    | "PROHIBITED_CONTENT"
                    | "SPII"
                    | "IMAGE_SAFETY"
                    | "IMAGE_PROHIBITED_CONTENT"
                    | "IMAGE_RECITATION"),
                ),
                _,
            ) => refused(reason),
            (Some(other), _) => Stop::Other {
                reason: other.to_owned(),
            },
        };
        let usage = read_usage(&answer.usage)?;
        let words = |thought: bool| -> String {
            answer
                .parts
                .iter()
                .filter(|part| is_thought(part) == thought)
                .filter_map(|part| text(part, "text"))
                .collect()
        };
        let tool_calls = answer
            .parts
            .iter()
            .filter_map(|part| part.get("functionCall"))
            .enumerate()
            .map(|(at, call)| {
                Ok(ToolCall {
                    id: filled(call, "id").map_or_else(|| format!("{OWN_ID}{at}"), str::to_owned),
                    name: filled(call, "name")
                        .ok_or_else(|| Error::protocol("a tool call has no name", call))?
                        .to_owned(),
                    input: call.get("args").cloned().unwrap_or_else(|| json!({})),
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(Finished {
            dialect: Dialect::Gemini,
            model: answer.model.unwrap_or_else(|| asked.model.clone()),
            text: words(false),
            thinking: words(true),
            tool_calls,
            citations: answer.citations,
            stop,
            stop_reason,
            usage,
            service_tier: None,
            native: Value::Array(answer.parts),
            raw: answer.last,
        }
        .into())
    }
}

fn read_usage(usage: &Value) -> Result<Option<Usage>, Error> {
    if usage.is_null() {
        return Ok(None);
    }
    // Gemini leaves out a count that is zero.
    let count = |key: &str| Ok::<u64, Error>(count(usage, key)?.unwrap_or(0));
    let thinking = count("thoughtsTokenCount")?;
    let input = count("promptTokenCount")? + count("toolUsePromptTokenCount")?;
    let cache_read = count("cachedContentTokenCount")?;
    if cache_read > input {
        return Err(Error::protocol(
            "the cache token counts do not add up",
            usage,
        ));
    }
    Ok(Some(Usage {
        input,
        output: count("candidatesTokenCount")? + thinking,
        thinking: Some(thinking),
        cache_read,
        ..Usage::default()
    }))
}

fn refused(reason: &str) -> Stop {
    Stop::Refusal {
        category: Some(reason.to_owned()),
        explanation: None,
    }
}

fn is_thought(part: &Value) -> bool {
    part.get("thought").and_then(Value::as_bool) == Some(true)
}

fn read_citation(chunk: &Value) -> Option<Citation> {
    let web = chunk.get("web")?;
    Some(Citation {
        url: filled(web, "uri")?.to_owned(),
        title: text(web, "title").unwrap_or_default().to_owned(),
        span: None,
    })
}

pub(super) struct Stream {
    asked: Asked,
    answer: Collected,
}

impl Stream {
    pub(super) fn new(asked: Asked) -> Stream {
        Stream {
            asked,
            answer: Collected::default(),
        }
    }
}

impl Answer for Stream {
    fn event(&mut self, _name: &str, data: &str, out: &mut VecDeque<Event>) -> Result<(), Error> {
        let chunk = json::parse(data)?;
        if chunk.get("error").is_some() {
            return Err(ApiError::from_answer(data));
        }
        self.answer.take(chunk, out);
        Ok(())
    }

    /// Gemini has no closing event: the last chunk carries the finish reason and the body ends.
    fn end(&mut self, out: &mut VecDeque<Event>) -> Result<(), Error> {
        let response = self.answer.conclude(&self.asked)?;
        out.extend(response.citations.iter().cloned().map(Event::Citation));
        out.push_back(Event::Done(Box::new(response)));
        Ok(())
    }

    fn usage(&self) -> Option<Usage> {
        read_usage(&self.answer.usage).ok()?
    }
}
