//! Requests out, answers in, with no network in between.

mod anthropic;
mod chat;
mod gemini;
mod openai;
mod responses;
mod think_tag;

use crate::adjustment::Adjustment;
use crate::endpoint::{Dialect, Endpoint, HttpRequest};
use crate::error::Error;
use crate::json;
use crate::message::{Block, Message, Native, Role, ToolCall};
use crate::request::Request;
use crate::response::{Event, Response, Stop};
use crate::sse::Feed;
use crate::usage::Usage;
use serde_json::Value;
use std::collections::VecDeque;

pub(crate) use anthropic::VERSION as ANTHROPIC_VERSION;
pub(crate) use gemini::model_path;

#[derive(Debug, Clone, PartialEq)]
pub struct Built {
    pub http: HttpRequest,
    pub adjustments: Vec<Adjustment>,
}

/// Write the request in the endpoint's dialect. Fails when the dialect has no way to say what the
/// request asks.
pub fn build(endpoint: &Endpoint, request: &Request, stream: bool) -> Result<Built, Error> {
    if request.model.trim().is_empty() {
        return Err(Error::Invalid("no model chosen".to_owned()));
    }
    if request.messages.is_empty() {
        return Err(Error::Invalid("nothing to send: no messages".to_owned()));
    }
    if let Some(at) = request
        .messages
        .iter()
        .position(|message| message.content.is_empty() && message.native.is_none())
    {
        return Err(Error::Invalid(format!("message {} is empty", at + 1)));
    }
    let mut adjustments = Vec::new();
    let (path, mut body) = match endpoint.dialect {
        Dialect::Anthropic => anthropic::write(request, stream, &mut adjustments)?,
        Dialect::Responses => responses::write(request, stream)?,
        Dialect::Chat => chat::write(request, stream, chat::Server::OpenAi)?,
        Dialect::ChatCompatible => chat::write(request, stream, chat::Server::Compatible)?,
        Dialect::Gemini => gemini::write(request, stream)?,
    };
    body.merge(&Value::Object(request.extra.clone()));
    let mut http = endpoint.post(&path, body);
    if stream {
        http.headers[0].1 = "text/event-stream".to_owned();
    }
    http.headers.extend(request.headers.iter().cloned());
    http.timeout = request.timeout;
    Ok(Built { http, adjustments })
}

/// Read the body of a 2xx answer that was not streamed.
pub fn parse(dialect: Dialect, request: &Request, body: &str) -> Result<Response, Error> {
    let asked = Asked::of(request);
    let value = json::parse(body)?;
    // Some servers report a failure with a 200. A finished Responses object carries a null here.
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return Err(crate::error::ApiError::from_answer(body));
    }
    match dialect {
        Dialect::Anthropic => anthropic::read(&asked, value),
        Dialect::Responses => responses::read(&asked, value, None),
        Dialect::Chat => chat::read(&asked, value, chat::Server::OpenAi),
        Dialect::ChatCompatible => chat::read(&asked, value, chat::Server::Compatible),
        Dialect::Gemini => gemini::read(&asked, value),
    }
}

/// Reads a streamed answer from the raw bytes of its body.
pub struct Decoder {
    feed: Feed,
    answer: Box<dyn Answer>,
    finished: bool,
}

impl Decoder {
    pub fn new(dialect: Dialect, request: &Request) -> Decoder {
        let asked = Asked::of(request);
        Decoder {
            feed: Feed::default(),
            answer: match dialect {
                Dialect::Anthropic => Box::new(anthropic::Stream::new(asked)),
                Dialect::Responses => Box::new(responses::Stream::new(asked)),
                Dialect::Chat => Box::new(chat::Stream::new(asked, chat::Server::OpenAi)),
                Dialect::ChatCompatible => {
                    Box::new(chat::Stream::new(asked, chat::Server::Compatible))
                }
                Dialect::Gemini => Box::new(gemini::Stream::new(asked)),
            },
            finished: false,
        }
    }

    /// Takes the next bytes. What they complete goes to `out`, even when they end in an error.
    pub fn push(&mut self, bytes: &[u8], out: &mut VecDeque<Event>) -> Result<(), Error> {
        for event in self.feed.push(bytes) {
            self.take(&event.name, &event.data, out)?;
        }
        Ok(())
    }

    /// The body has ended.
    pub fn finish(&mut self, out: &mut VecDeque<Event>) -> Result<(), Error> {
        if let Some(event) = self.feed.finish() {
            self.take(&event.name, &event.data, out)?;
        }
        if !self.finished {
            self.finished = true;
            self.answer.end(out)?;
        }
        Ok(())
    }

    /// Whether the answer is over. Nothing after this matters.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// What the vendor has counted so far, for an answer that was cut off.
    pub fn usage(&self) -> Option<Usage> {
        self.answer.usage()
    }

    fn take(&mut self, name: &str, data: &str, out: &mut VecDeque<Event>) -> Result<(), Error> {
        if self.finished {
            return Ok(());
        }
        let result = if data.trim() == "[DONE]" {
            self.answer.end(out)
        } else {
            self.answer.event(name, data, out)
        };
        self.finished = result.is_err() || matches!(out.back(), Some(Event::Done(_)));
        result
    }
}

/// One dialect's view of a stream.
trait Answer: Send {
    fn event(&mut self, name: &str, data: &str, out: &mut VecDeque<Event>) -> Result<(), Error>;
    /// The stream is over without a final event of its own.
    fn end(&mut self, out: &mut VecDeque<Event>) -> Result<(), Error>;
    fn usage(&self) -> Option<Usage>;
}

/// What reading an answer needs to know about the question.
struct Asked {
    model: String,
    schema: bool,
}

impl Asked {
    fn of(request: &Request) -> Asked {
        Asked {
            model: request.model.clone(),
            schema: request.schema.is_some(),
        }
    }
}

/// The parts every dialect ends up with, put together in one place.
struct Finished {
    dialect: Dialect,
    model: String,
    text: String,
    thinking: String,
    tool_calls: Vec<ToolCall>,
    citations: Vec<crate::response::Citation>,
    stop: Stop,
    stop_reason: Option<String>,
    usage: Option<Usage>,
    service_tier: Option<String>,
    native: Value,
    raw: Value,
}

impl From<Finished> for Response {
    fn from(answer: Finished) -> Response {
        let Finished {
            mut tool_calls,
            mut stop,
            ..
        } = answer;
        if stop.is_complete() && !tool_calls.is_empty() {
            stop = Stop::ToolUse;
        }
        // A call in an answer that was cut off or declined may itself be cut off, and a turn that
        // holds one cannot be sent back.
        let whole = stop.is_complete() || matches!(stop, Stop::ToolUse | Stop::Paused);
        if stop != Stop::ToolUse {
            tool_calls.clear();
        }
        let mut content = Vec::new();
        if !answer.text.is_empty() {
            content.push(Block::Text {
                text: answer.text.clone(),
            });
        }
        content.extend(tool_calls.iter().cloned().map(Block::ToolCall));
        Response {
            message: Message {
                role: Role::Assistant,
                content,
                native: whole.then_some(Native {
                    dialect: answer.dialect,
                    content: answer.native,
                }),
            },
            model: answer.model,
            text: answer.text,
            thinking: answer.thinking,
            tool_calls,
            citations: answer.citations,
            stop,
            stop_reason: answer.stop_reason,
            usage: answer.usage,
            service_tier: answer.service_tier,
            request_id: None,
            adjustments: Vec::new(),
            raw: answer.raw,
        }
    }
}

fn push_text(out: &mut VecDeque<Event>, text: &str) {
    if !text.is_empty() {
        out.push_back(Event::Text(text.to_owned()));
    }
}

fn push_thinking(out: &mut VecDeque<Event>, text: &str) {
    if !text.is_empty() {
        out.push_back(Event::Thinking(text.to_owned()));
    }
}
