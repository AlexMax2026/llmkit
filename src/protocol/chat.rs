//! OpenAI Chat Completions, at OpenAI and at every server that copies it.
//! <https://developers.openai.com/api/reference/chat>

use super::openai::{self, UsageKeys};
use super::think_tag::{Piece, ThinkTag};
use super::{Answer, Asked, Finished, push_text, push_thinking};
use crate::endpoint::Dialect;
use crate::error::{ApiError, Error};
use crate::json::{self, arguments, filled, list, text};
use crate::message::{Block, Message, Role, ToolCall};
use crate::ordered::Json;
use crate::request::{Request, ToolChoice};
use crate::response::{Citation, Event, Response, Stop};
use crate::usage::Usage;
use serde_json::{Value, json};
use std::collections::VecDeque;

const NAME: &str = "Chat Completions";

const USAGE: UsageKeys = UsageKeys {
    input: "prompt_tokens",
    output: "completion_tokens",
    input_details: "prompt_tokens_details",
    output_details: "completion_tokens_details",
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Server {
    OpenAi,
    Compatible,
}

impl Server {
    fn dialect(self) -> Dialect {
        match self {
            Server::OpenAi => Dialect::Chat,
            Server::Compatible => Dialect::ChatCompatible,
        }
    }
}

pub(super) fn write(
    request: &Request,
    stream: bool,
    server: Server,
) -> Result<(String, Json), Error> {
    let openai = server == Server::OpenAi;
    if request.web_search {
        return Err(Error::unsupported(NAME, "web search switch"));
    }
    if openai && request.top_k.is_some() {
        return Err(Error::unsupported(NAME, "top_k"));
    }
    if openai && request.show_thinking {
        return Err(Error::unsupported(NAME, "request to show thinking"));
    }

    let mut messages = Vec::new();
    if let Some(system) = &request.system {
        let role = if openai {
            openai::system_role(request)
        } else {
            "system"
        };
        messages.push(json!({ "role": role, "content": system }));
    }
    for message in &request.messages {
        write_message(message, server, &mut messages)?;
    }
    let mut body = json!({ "model": request.model, "messages": messages });
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            body[key] = value;
        }
    };
    set(
        if openai {
            "max_completion_tokens"
        } else {
            "max_tokens"
        },
        request.max_tokens.map(|limit| json!(limit)),
    );
    set(
        "reasoning_effort",
        request.effort.map(|effort| json!(effort)),
    );
    set("temperature", request.temperature.map(|value| json!(value)));
    set("top_p", request.top_p.map(|value| json!(value)));
    set("top_k", request.top_k.map(|value| json!(value)));
    set(
        "service_tier",
        request
            .service_tier
            .map(|tier| json!(openai::service_tier(tier))),
    );
    set(
        "response_format",
        request.schema.as_ref().map(|schema| {
            json!({
                "type": "json_schema",
                "json_schema": { "name": schema.name, "schema": null, "strict": true },
            })
        }),
    );
    if !request.tools.is_empty() {
        let tools = request.tools.iter().map(|tool| {
            let mut function = json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": null,
            });
            if tool.strict {
                function["strict"] = json!(true);
            }
            json!({ "type": "function", "function": function })
        });
        set("tools", Some(tools.collect()));
        set(
            "tool_choice",
            match &request.tool_choice {
                ToolChoice::Auto => None,
                ToolChoice::None => Some(json!("none")),
                ToolChoice::Any => Some(json!("required")),
                ToolChoice::Named(name) => {
                    Some(json!({ "type": "function", "function": { "name": name } }))
                }
            },
        );
    }
    if stream {
        set("stream", Some(json!(true)));
        if openai || request.stream_usage {
            set("stream_options", Some(json!({ "include_usage": true })));
        }
    }
    let mut body = Json::from(body);
    if let Some(schema) = &request.schema {
        body.put("/response_format/json_schema/schema", schema.schema.clone());
    }
    for (at, tool) in request.tools.iter().enumerate() {
        body.put(
            &format!("/tools/{at}/function/parameters"),
            tool.parameters.clone(),
        );
    }
    Ok(("/chat/completions".to_owned(), body))
}

fn write_message(message: &Message, server: Server, out: &mut Vec<Value>) -> Result<(), Error> {
    if let Some(native) = message.native_for(server.dialect()) {
        out.push(native.clone());
        return Ok(());
    }
    if let Some(text) = message.plain_text() {
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        out.push(json!({ "role": role, "content": text }));
        return Ok(());
    }
    let mut parts = Vec::new();
    let mut calls = Vec::new();
    for block in &message.content {
        match block {
            Block::Text { text } => parts.push(json!({ "type": "text", "text": text })),
            Block::Image(image) => parts.push(json!({
                "type": "image_url", "image_url": { "url": openai::image_url(image) },
            })),
            Block::ToolCall(call) => calls.push(json!({
                "id": call.id,
                "type": "function",
                "function": {
                    "name": call.name,
                    "arguments": openai::arguments_text(&call.input),
                },
            })),
            Block::ToolResult(result) if result.images.is_empty() => out.push(json!({
                "role": "tool", "tool_call_id": result.id, "content": result.text,
            })),
            Block::ToolResult(_) => {
                return Err(Error::unsupported(NAME, "images in a tool result"));
            }
        }
    }
    match message.role {
        Role::User if parts.is_empty() => {}
        Role::User => out.push(json!({ "role": "user", "content": parts })),
        Role::Assistant => {
            let text: String = parts.iter().filter_map(|part| text(part, "text")).collect();
            let mut turn = json!({
                "role": "assistant",
                "content": if text.is_empty() { Value::Null } else { json!(text) },
            });
            if !calls.is_empty() {
                turn["tool_calls"] = json!(calls);
            }
            out.push(turn);
        }
    }
    Ok(())
}

pub(super) fn read(asked: &Asked, reply: Value, server: Server) -> Result<Response, Error> {
    let mut answer = Collected::default();
    answer.take(reply, "message", server, &mut VecDeque::new());
    answer.conclude(asked, server, &mut VecDeque::new())
}

/// An answer as it comes together, from one message or from many deltas.
#[derive(Default)]
struct Collected {
    model: Option<String>,
    text: String,
    thinking: String,
    refusal: Option<String>,
    /// In the server's own form, because some hide a signature in here that has to go back.
    calls: Vec<Value>,
    citations: Vec<Citation>,
    finish: Option<String>,
    usage: Value,
    service_tier: Option<String>,
    tag: ThinkTag,
    last: Value,
}

impl Collected {
    /// `part` is where the server puts its words: `message` in one piece, `delta` in a stream.
    fn take(&mut self, reply: Value, part: &str, server: Server, out: &mut VecDeque<Event>) {
        for (slot, key) in [
            (&mut self.model, "model"),
            (&mut self.service_tier, "service_tier"),
        ] {
            if let Some(value) = filled(&reply, key) {
                *slot = Some(value.to_owned());
            }
        }
        if let Some(usage) = reply.get("usage").filter(|usage| usage.is_object()) {
            self.usage = usage.clone();
        }
        let choice = json::first(&reply, "choices");
        if let Some(finish) = filled(choice, "finish_reason") {
            self.finish = Some(finish.to_owned());
        }
        let words = &choice[part];
        // OpenAI's own API never sends this. Servers that do disagree about the name.
        if let Some(thinking) =
            filled(words, "reasoning_content").or_else(|| filled(words, "reasoning"))
        {
            self.thinking.push_str(thinking);
            push_thinking(out, thinking);
        }
        if let Some(content) = filled(words, "content") {
            match server {
                Server::OpenAi => {
                    self.text.push_str(content);
                    push_text(out, content);
                }
                Server::Compatible => {
                    for piece in self.tag.push(content) {
                        self.piece(piece, out);
                    }
                }
            }
        }
        if let Some(refusal) = filled(words, "refusal") {
            self.refusal.get_or_insert_default().push_str(refusal);
        }
        for citation in list(words, "annotations").iter().filter_map(read_citation) {
            out.push_back(Event::Citation(citation.clone()));
            self.citations.push(citation);
        }
        for call in list(words, "tool_calls") {
            self.call(json::object(call.clone()));
        }
        self.last = reply;
    }

    fn piece(&mut self, piece: Piece, out: &mut VecDeque<Event>) {
        match piece {
            Piece::Text(text) => {
                self.text.push_str(&text);
                push_text(out, &text);
            }
            Piece::Thinking(text) => {
                self.thinking.push_str(&text);
                push_thinking(out, &text);
            }
        }
    }

    /// A piece of a tool call. OpenAI numbers its calls; some servers send every call whole under
    /// the same number, so a new id starts a new call too.
    fn call(&mut self, mut piece: Value) {
        let index = piece["index"].take();
        let id = filled(&piece, "id");
        let known = self.calls.iter_mut().rev().find(|call| {
            call["index"] == index && id.is_none_or(|id| filled(call, "id").is_none_or(|k| k == id))
        });
        let mut function = json::object(piece["function"].take());
        let Some(call) = known else {
            piece["index"] = index;
            piece["function"] = function;
            self.calls.push(piece);
            return;
        };
        let whole = [&call["function"], &function]
            .map(|function| text(function, "arguments").unwrap_or_default())
            .concat();
        function["arguments"] = json!(whole);
        for (from, into) in [(&function, "function"), (&piece, "")] {
            let into = if into.is_empty() {
                &mut *call
            } else {
                &mut call[into]
            };
            for (key, value) in from.as_object().into_iter().flatten() {
                if !value.is_null() {
                    into[key] = value.clone();
                }
            }
        }
    }

    fn usage(&self) -> Result<Option<Usage>, Error> {
        openai::read_usage(&self.usage, &USAGE)
    }

    fn conclude(
        &mut self,
        asked: &Asked,
        server: Server,
        out: &mut VecDeque<Event>,
    ) -> Result<Response, Error> {
        let rest = self.tag.finish();
        self.piece(rest, out);
        let mut answer = std::mem::take(self);
        let openai = server == Server::OpenAi;
        let filtered = answer.finish.as_deref() == Some("content_filter");
        let stop = if answer.refusal.is_some() || filtered {
            Stop::Refusal {
                category: filtered.then(|| "content_filter".to_owned()),
                explanation: answer.refusal.take(),
            }
        } else {
            match answer.finish.as_deref() {
                Some("stop") => Stop::End,
                Some("length") => Stop::MaxTokens,
                Some("tool_calls" | "function_call") => Stop::ToolUse,
                Some(other) => Stop::Other {
                    reason: other.to_owned(),
                },
                None if openai => return Err(Error::Truncated),
                None => Stop::Unstated,
            }
        };
        let usage = answer.usage()?;
        if openai && usage.is_none() {
            return Err(Error::protocol(
                "the answer has no token usage",
                &answer.last,
            ));
        }

        let mut tool_calls = Vec::new();
        for (at, call) in answer.calls.iter_mut().enumerate() {
            if let Value::Object(call) = call {
                call.remove("index");
            }
            if filled(call, "id").is_none() {
                if openai {
                    return Err(Error::protocol("a tool call has no id", &*call));
                }
                call["id"] = json!(format!("call_{at}"));
            }
            let function = &call["function"];
            let name = filled(function, "name")
                .ok_or_else(|| Error::protocol("a tool call has no name", call.to_string()))?;
            tool_calls.push(ToolCall {
                id: text(call, "id").unwrap_or_default().to_owned(),
                name: name.to_owned(),
                input: arguments(text(function, "arguments").unwrap_or_default()),
            });
        }

        // Some local models held to a schema leave the answer in the thinking field.
        if asked.schema && answer.text.is_empty() && tool_calls.is_empty() && stop == Stop::End {
            answer.text = answer.thinking.clone();
            push_text(out, &answer.text);
        }
        if openai && answer.text.is_empty() && tool_calls.is_empty() && stop == Stop::End {
            return Err(Error::protocol("the response has no answer", &answer.last));
        }

        let mut native = json!({
            "role": "assistant",
            "content": if answer.text.is_empty() { Value::Null } else { json!(answer.text) },
        });
        if !answer.calls.is_empty() {
            native["tool_calls"] = json!(answer.calls);
            // A server that thinks between calls wants that thinking back with them. Without a
            // call some refuse the field.
            if let Some(thinking) = Some(&answer.thinking).filter(|text| !text.is_empty()) {
                native["reasoning_content"] = json!(thinking);
            }
        }
        Ok(Finished {
            dialect: server.dialect(),
            model: answer.model.unwrap_or_else(|| asked.model.clone()),
            text: answer.text,
            thinking: answer.thinking,
            tool_calls,
            citations: answer.citations,
            stop,
            stop_reason: answer.finish,
            usage,
            service_tier: answer.service_tier,
            native,
            raw: answer.last,
        }
        .into())
    }
}

fn read_citation(annotation: &Value) -> Option<Citation> {
    let citation = annotation.get("url_citation")?;
    let at = |key: &str| citation.get(key).and_then(Value::as_u64);
    Some(Citation {
        url: filled(citation, "url")?.to_owned(),
        title: text(citation, "title").unwrap_or_default().to_owned(),
        span: at("start_index").zip(at("end_index")),
    })
}

pub(super) struct Stream {
    asked: Asked,
    server: Server,
    answer: Collected,
}

impl Stream {
    pub(super) fn new(asked: Asked, server: Server) -> Stream {
        Stream {
            asked,
            server,
            answer: Collected::default(),
        }
    }
}

impl Answer for Stream {
    fn event(&mut self, _name: &str, data: &str, out: &mut VecDeque<Event>) -> Result<(), Error> {
        let chunk = match json::parse_event(data) {
            Ok(chunk) => chunk,
            // Compatible servers slip other lines in between.
            Err(_) if self.server == Server::Compatible => return Ok(()),
            Err(error) => return Err(error),
        };
        if chunk.get("error").is_some_and(|error| !error.is_null()) {
            return Err(ApiError::from_answer(data));
        }
        self.answer.take(chunk, "delta", self.server, out);
        Ok(())
    }

    fn end(&mut self, out: &mut VecDeque<Event>) -> Result<(), Error> {
        let response = self.answer.conclude(&self.asked, self.server, out)?;
        out.push_back(Event::Done(Box::new(response)));
        Ok(())
    }

    fn usage(&self) -> Option<Usage> {
        self.answer.usage().ok()?
    }
}
