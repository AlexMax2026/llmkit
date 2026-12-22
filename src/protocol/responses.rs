//! OpenAI Responses. <https://developers.openai.com/api/reference/responses>

use super::openai::{self, UsageKeys};
use super::{Answer, Asked, Finished, push_text, push_thinking};
use crate::effort::Effort;
use crate::endpoint::Dialect;
use crate::error::{ApiError, Error};
use crate::json::{self, arguments, filled, list, text};
use crate::message::{Block, Image, Message, Role, ToolCall};
use crate::ordered::Json;
use crate::request::{Request, ToolChoice};
use crate::response::{Citation, Event, Response, Stop};
use crate::usage::Usage;
use serde_json::{Map, Value, json};
use std::collections::{HashSet, VecDeque};

const USAGE: UsageKeys = UsageKeys {
    input: "input_tokens",
    output: "output_tokens",
    input_details: "input_tokens_details",
    output_details: "output_tokens_details",
};

pub(super) fn write(request: &Request, stream: bool) -> Result<(String, Json), Error> {
    if request.top_k.is_some() {
        return Err(Error::unsupported("OpenAI Responses", "top_k"));
    }
    let mut input = Vec::new();
    if let Some(system) = &request.system {
        input.push(json!({ "role": openai::system_role(request), "content": system }));
    }
    for message in &request.messages {
        write_message(message, &mut input);
    }
    let mut body = json!({ "model": request.model, "input": input });
    if let Some(limit) = request.max_tokens {
        body["max_output_tokens"] = json!(limit);
    }
    if let Some(tier) = request.service_tier {
        body["service_tier"] = json!(openai::service_tier(tier));
    }
    let mut reasoning = Map::new();
    if let Some(effort) = request.effort {
        reasoning.insert("effort".to_owned(), json!(effort));
    }
    // A model that barely thinks has nothing to summarize, and the API refuses the pair.
    if request.show_thinking && !matches!(request.effort, Some(Effort::None | Effort::Minimal)) {
        reasoning.insert("summary".to_owned(), json!("auto"));
    }
    if !reasoning.is_empty() {
        body["reasoning"] = Value::Object(reasoning);
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    if let Some(top_p) = request.top_p {
        body["top_p"] = json!(top_p);
    }
    if let Some(schema) = &request.schema {
        body["text"] = json!({ "format": {
            "type": "json_schema", "name": schema.name, "schema": null, "strict": true,
        }});
    }
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": null,
                "strict": tool.strict,
            })
        })
        .collect();
    if request.web_search {
        tools.push(json!({ "type": "web_search" }));
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if !request.tools.is_empty() {
        match &request.tool_choice {
            ToolChoice::Auto => {}
            ToolChoice::None => body["tool_choice"] = json!("none"),
            ToolChoice::Any => body["tool_choice"] = json!("required"),
            ToolChoice::Named(name) => {
                body["tool_choice"] = json!({ "type": "function", "name": name });
            }
        }
        // The reasoning behind a tool call has to come back with its result, and this makes it
        // portable instead of a reference to something OpenAI stored.
        if request.effort.is_some() {
            body["include"] = json!(["reasoning.encrypted_content"]);
        }
    }
    if stream {
        body["stream"] = json!(true);
    }
    let mut body = Json::from(body);
    if let Some(schema) = &request.schema {
        body.put("/text/format/schema", schema.schema.clone());
    }
    for (at, tool) in request.tools.iter().enumerate() {
        body.put(&format!("/tools/{at}/parameters"), tool.parameters.clone());
    }
    Ok(("/responses".to_owned(), body))
}

fn write_message(message: &Message, input: &mut Vec<Value>) {
    if let Some(Value::Array(items)) = message.native_for(Dialect::Responses) {
        input.extend(items.iter().filter_map(replayed));
        return;
    }
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    if let Some(text) = message.plain_text() {
        input.push(json!({ "role": role, "content": text }));
        return;
    }
    // Calls and results are items of their own here, beside the messages.
    let mut parts = Vec::new();
    let flush = |parts: &mut Vec<Value>, input: &mut Vec<Value>| {
        if !parts.is_empty() {
            input.push(json!({ "role": role, "content": std::mem::take(parts) }));
        }
    };
    for block in &message.content {
        match block {
            Block::Text { text } => {
                let kind = match message.role {
                    Role::User => "input_text",
                    Role::Assistant => "output_text",
                };
                parts.push(json!({ "type": kind, "text": text }));
            }
            Block::Image(image) => parts.push(write_image(image)),
            Block::ToolCall(call) => {
                flush(&mut parts, input);
                input.push(json!({
                    "type": "function_call",
                    "call_id": call.id,
                    "name": call.name,
                    "arguments": openai::arguments_text(&call.input),
                }));
            }
            Block::ToolResult(result) => {
                flush(&mut parts, input);
                let output = if result.images.is_empty() {
                    json!(result.text)
                } else {
                    std::iter::once(json!({ "type": "input_text", "text": result.text }))
                        .chain(result.images.iter().map(write_image))
                        .collect()
                };
                input.push(json!({
                    "type": "function_call_output", "call_id": result.id, "output": output,
                }));
            }
        }
    }
    flush(&mut parts, input);
}

fn write_image(image: &Image) -> Value {
    json!({ "type": "input_image", "image_url": openai::image_url(image) })
}

/// An output item as input for the next request. Its id refers to something OpenAI may not have
/// kept, and reasoning without its encrypted content is only such a reference.
fn replayed(item: &Value) -> Option<Value> {
    let mut item = item.as_object()?.clone();
    if item.get("type").and_then(Value::as_str) == Some("reasoning")
        && !item.get("encrypted_content").is_some_and(Value::is_string)
    {
        return None;
    }
    item.remove("id");
    item.remove("status");
    Some(Value::Object(item))
}

/// `refusal` is one that arrived in the stream, which the final object may leave out.
pub(super) fn read(
    asked: &Asked,
    response: Value,
    refusal: Option<String>,
) -> Result<Response, Error> {
    let status = text(&response, "status").unwrap_or_default();
    if !matches!(status, "completed" | "incomplete") {
        return Err(Error::protocol(
            format!("unexpected response status {status:?}"),
            &response,
        ));
    }
    let output = list(&response, "output");
    let parts: Vec<&Value> = output
        .iter()
        .filter(|item| text(item, "type") == Some("message"))
        .filter(|item| text(item, "phase") != Some("commentary"))
        .flat_map(|item| list(item, "content"))
        .collect();
    let of_type = |kind: &'static str| {
        parts
            .iter()
            .filter(move |part| text(part, "type") == Some(kind))
    };

    let refused = of_type("refusal").next();
    let reason = response
        .get("incomplete_details")
        .and_then(|details| filled(details, "reason"));
    let stop = if refused.is_some() || refusal.is_some() || reason == Some("content_filter") {
        Stop::Refusal {
            category: reason.filter(|r| *r == "content_filter").map(str::to_owned),
            explanation: refused
                .and_then(|part| filled(part, "refusal"))
                .map(str::to_owned)
                .or(refusal),
        }
    } else if status == "incomplete" {
        match reason {
            Some("max_output_tokens") => Stop::MaxTokens,
            Some(other) => Stop::Other {
                reason: other.to_owned(),
            },
            None => {
                return Err(Error::protocol(
                    "an incomplete answer gives no reason",
                    &response,
                ));
            }
        }
    } else {
        Stop::End
    };

    let usage = response
        .get("usage")
        .and_then(|usage| openai::read_usage(usage, &USAGE).transpose())
        .transpose()?
        .ok_or_else(|| Error::protocol("the answer has no token usage", &response))?;
    let tool_calls: Vec<ToolCall> = output
        .iter()
        .filter(|item| text(item, "type") == Some("function_call"))
        .map(
            |item| match (filled(item, "call_id"), filled(item, "name")) {
                (Some(id), Some(name)) => Ok(ToolCall {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    input: arguments(text(item, "arguments").unwrap_or_default()),
                }),
                _ => Err(Error::protocol("a tool call has no id or name", item)),
            },
        )
        .collect::<Result<_, _>>()?;
    let answer: String = of_type("output_text")
        .filter_map(|part| text(part, "text"))
        .collect();
    if answer.is_empty() && tool_calls.is_empty() && stop == Stop::End {
        return Err(Error::protocol("the response has no answer", &response));
    }
    Ok(Finished {
        dialect: Dialect::Responses,
        model: filled(&response, "model")
            .unwrap_or(&asked.model)
            .to_owned(),
        text: answer,
        thinking: output
            .iter()
            .filter(|item| text(item, "type") == Some("reasoning"))
            .flat_map(|item| list(item, "summary"))
            .filter_map(|part| text(part, "text"))
            .collect(),
        tool_calls,
        citations: of_type("output_text")
            .flat_map(|part| list(part, "annotations"))
            .filter_map(read_citation)
            .collect(),
        stop,
        stop_reason: Some(reason.unwrap_or(status).to_owned()),
        usage: Some(usage),
        service_tier: filled(&response, "service_tier").map(str::to_owned),
        native: Value::Array(output.to_vec()),
        raw: response,
    }
    .into())
}

fn read_citation(annotation: &Value) -> Option<Citation> {
    if text(annotation, "type") != Some("url_citation") {
        return None;
    }
    let at = |key: &str| annotation.get(key).and_then(Value::as_u64);
    Some(Citation {
        url: filled(annotation, "url")?.to_owned(),
        title: text(annotation, "title").unwrap_or_default().to_owned(),
        span: at("start_index").zip(at("end_index")),
    })
}

pub(super) struct Stream {
    asked: Asked,
    /// Remarks on the way to the answer, by output index. They are not the answer.
    commentary: HashSet<u64>,
    text: String,
    refusal: Option<String>,
}

impl Stream {
    pub(super) fn new(asked: Asked) -> Stream {
        Stream {
            asked,
            commentary: HashSet::new(),
            text: String::new(),
            refusal: None,
        }
    }
}

impl Answer for Stream {
    fn event(&mut self, name: &str, data: &str, out: &mut VecDeque<Event>) -> Result<(), Error> {
        let mut event = json::parse_event(data)?;
        let kind = text(&event, "type").unwrap_or(name).to_owned();
        let index = event.get("output_index").and_then(Value::as_u64);
        let is_remark = index.is_some_and(|index| self.commentary.contains(&index));
        let delta = text(&event, "delta").unwrap_or_default();
        match kind.as_str() {
            "response.output_item.added" => {
                let phase = event.get("item").and_then(|item| text(item, "phase"));
                if phase == Some("commentary") {
                    self.commentary.extend(index);
                }
            }
            "response.output_text.delta" if !is_remark => {
                self.text.push_str(delta);
                push_text(out, delta);
            }
            "response.reasoning_summary_text.delta" => push_thinking(out, delta),
            "response.refusal.delta" => {
                self.refusal.get_or_insert_default().push_str(delta);
            }
            "response.refusal.done" => {
                self.refusal = text(&event, "refusal").map(str::to_owned);
            }
            "response.output_text.annotation.added" if !is_remark => {
                let citation = event.get("annotation").and_then(read_citation);
                out.extend(citation.map(Event::Citation));
            }
            "error" => return Err(ApiError::from_answer(data)),
            "response.failed" => {
                return Err(ApiError::from_answer(&event["response"].to_string()));
            }
            "response.completed" | "response.incomplete" => {
                let response = event["response"].take();
                if text(&response, "status") != kind.strip_prefix("response.") {
                    return Err(Error::protocol(
                        "the final event does not match its response",
                        data,
                    ));
                }
                let response = read(&self.asked, response, self.refusal.take())?;
                if self.text.is_empty() {
                    push_text(out, &response.text);
                } else if !response.text.is_empty() && response.text != self.text {
                    return Err(Error::protocol(
                        "the streamed text does not match the final answer",
                        "",
                    ));
                }
                out.push_back(Event::Done(Box::new(response)));
            }
            _ => {}
        }
        Ok(())
    }

    fn end(&mut self, _out: &mut VecDeque<Event>) -> Result<(), Error> {
        Err(Error::Truncated)
    }

    fn usage(&self) -> Option<Usage> {
        None
    }
}
