//! Everything that needs no network: requests as JSON, answers from recorded shapes.

mod anthropic;
mod catalog;
mod chat;
mod conversation;
mod errors;
mod gemini;
mod lists;
mod ordered;
mod pricing;
mod responses;
mod sse;

use llmkit::endpoint::{Dialect, Endpoint};
use llmkit::error::Error;
use llmkit::message::Message;
use llmkit::protocol::{self, Decoder};
use llmkit::request::Request;
use llmkit::response::{Event, Response};
use serde_json::Value;
use std::collections::VecDeque;

fn ask(model: &str) -> Request {
    let mut request = Request::new(model);
    request.system = Some("s".to_owned());
    request.messages = vec![Message::user("hi")];
    request.max_tokens = Some(64);
    request
}

fn body(dialect: Dialect, request: &Request, stream: bool) -> Value {
    let endpoint = Endpoint::server_root(dialect, "https://api.test", Some("key".to_owned()));
    let built = protocol::build(&endpoint, request, stream).expect("the request can be written");
    let body = built.http.body.expect("a question has a body");
    serde_json::from_str(&body.to_string()).expect("a body is JSON")
}

fn invalid(dialect: Dialect, request: &Request) -> String {
    let endpoint = Endpoint::server_root(dialect, "https://api.test", None);
    match protocol::build(&endpoint, request, false) {
        Err(Error::Invalid(message)) => message,
        other => panic!("expected an invalid request, got {other:?}"),
    }
}

/// Events as the body of a stream.
fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

/// Every event of a stream, and the error that ended it. The body is read in one piece and again
/// byte by byte, because the network may cut it anywhere.
fn stream(dialect: Dialect, request: &Request, body: &str) -> (Vec<Event>, Option<Error>) {
    let read = |size: usize| {
        let mut decoder = Decoder::new(dialect, request);
        let mut events = VecDeque::new();
        let result = body
            .as_bytes()
            .chunks(size)
            .try_for_each(|bytes| decoder.push(bytes, &mut events))
            .and_then(|()| decoder.finish(&mut events));
        (Vec::from(events), result.err())
    };
    let whole = read(body.len().max(1));
    assert_eq!(whole, read(1), "the same stream, byte by byte");
    whole
}

/// The final answer of a stream that ends well.
fn done(dialect: Dialect, request: &Request, body: &str) -> Response {
    let (events, error) = stream(dialect, request, body);
    match (events.into_iter().next_back(), error) {
        (Some(Event::Done(response)), None) => *response,
        (last, error) => panic!("expected an answer, got {last:?} and {error:?}"),
    }
}

/// The text a reader of the stream saw.
fn streamed_text(events: &[Event]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}
