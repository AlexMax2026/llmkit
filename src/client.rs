//! Sends requests with the app's own HTTP client.

use crate::adjustment::Adjustment;
use crate::embed::{self, Embeddings};
use crate::endpoint::{Endpoint, HttpRequest, Method};
use crate::error::{ApiError, Error, Headers};
use crate::message::Message;
use crate::models::{self, ModelInfo};
use crate::protocol::{self, Decoder};
use crate::request::Request;
use crate::response::{Event, Response};
use crate::usage::Usage;
use std::collections::VecDeque;

/// Dropping a future or a stream from here closes its connection, which is how to cancel.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    corrects: bool,
}

impl Client {
    pub fn new(http: reqwest::Client) -> Client {
        Client {
            http,
            corrects: true,
        }
    }

    /// Never send a corrected request by itself. For an app that counts or shows every request:
    /// it gets the refusal, and [`Request::corrected`] or its own rules make the next one.
    pub fn sending_once(self) -> Client {
        Client {
            corrects: false,
            ..self
        }
    }

    pub async fn complete(
        &self,
        endpoint: &Endpoint,
        request: &Request,
    ) -> Result<Response, Error> {
        let sent = self.ask(endpoint, request, false).await?;
        let request_id = sent.request_id();
        let body = body_text(sent.http, &sent.url).await?;
        let mut response = protocol::parse(endpoint.dialect, &sent.request, &body)?;
        response.request_id = request_id;
        response.adjustments = sent.adjustments;
        Ok(response)
    }

    pub async fn stream(
        &self,
        endpoint: &Endpoint,
        request: &Request,
    ) -> Result<ResponseStream, Error> {
        let sent = self.ask(endpoint, request, true).await?;
        let mut stream = ResponseStream {
            decoder: Decoder::new(endpoint.dialect, &sent.request),
            queue: VecDeque::new(),
            failure: None,
            request_id: sent.request_id(),
            adjustments: sent.adjustments,
            http: None,
            url: sent.url,
        };
        let kind = sent
            .http
            .headers()
            .header("content-type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if kind.starts_with("text/html") {
            // Usually a base address that points at a website.
            let body = body_text(sent.http, &stream.url).await?;
            return Err(Error::protocol(
                format!("{} answered with a web page", stream.url),
                body,
            ));
        }
        if kind.starts_with("application/json") {
            // A server that does not stream answers in one piece.
            let body = body_text(sent.http, &stream.url).await?;
            let response = protocol::parse(endpoint.dialect, &sent.request, &body)?;
            for (text, event) in [
                (&response.thinking, Event::Thinking as fn(String) -> Event),
                (&response.text, Event::Text),
            ] {
                if !text.is_empty() {
                    stream.queue.push_back(event(text.clone()));
                }
            }
            let citations = response.citations.iter().cloned().map(Event::Citation);
            stream.queue.extend(citations);
            stream.queue.push_back(Event::Done(Box::new(response)));
        } else {
            stream.http = Some(sent.http);
        }
        Ok(stream)
    }

    /// Every model the endpoint offers, in the vendor's order.
    pub async fn models(&self, endpoint: &Endpoint) -> Result<Vec<ModelInfo>, Error> {
        let mut found = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let request = models::request(endpoint, after.as_deref());
            let body = body_text(self.send(&request).await?, &request.url).await?;
            let page = models::parse(endpoint.dialect, &body)?;
            found.extend(page.models);
            if page.next.is_none() || page.next == after {
                return Ok(found);
            }
            after = page.next;
        }
    }

    pub async fn embed(
        &self,
        endpoint: &Endpoint,
        model: &str,
        texts: &[&str],
    ) -> Result<Embeddings, Error> {
        let request = embed::request(endpoint, model, texts)?;
        let body = body_text(self.send(&request).await?, &request.url).await?;
        embed::parse(endpoint.dialect, model, texts.len(), &body)
    }

    /// Proves the address, the key and the model with one tiny question. It costs a few tokens.
    pub async fn test(&self, endpoint: &Endpoint, model: &str) -> Result<Response, Error> {
        let mut request = Request::new(model);
        request.messages = vec![Message::user("Reply with the single word: pong")];
        // Thinking counts too, so a limit sized to the answer alone would cut it off.
        request.max_tokens = Some(1024);
        let response = self.complete(endpoint, &request).await?;
        if response.text.trim().is_empty() {
            return Err(Error::protocol(
                format!("{model} answered with no text"),
                &response.raw,
            ));
        }
        Ok(response)
    }

    /// Sends, and sends once more when the vendor refuses a parameter in a way that says what it
    /// takes instead, unless the app does that itself.
    async fn ask(
        &self,
        endpoint: &Endpoint,
        request: &Request,
        stream: bool,
    ) -> Result<Sent, Error> {
        let mut request = request.clone();
        let mut learned = None;
        loop {
            let built = protocol::build(endpoint, &request, stream)?;
            match self.send(&built.http).await {
                Ok(http) => {
                    let mut adjustments = built.adjustments;
                    adjustments.extend(learned);
                    return Ok(Sent {
                        http,
                        url: built.http.url,
                        request,
                        adjustments,
                    });
                }
                Err(error) => match request.corrected(&error) {
                    Some((corrected, adjustment)) if self.corrects && learned.is_none() => {
                        request = corrected;
                        learned = Some(adjustment);
                    }
                    _ => return Err(error),
                },
            }
        }
    }

    async fn send(&self, request: &HttpRequest) -> Result<reqwest::Response, Error> {
        let mut builder = match request.method {
            Method::Get => self.http.get(&request.url),
            Method::Post => self.http.post(&request.url),
        };
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.to_string());
        }
        if let Some(timeout) = request.timeout {
            builder = builder.timeout(timeout);
        }
        let url = &request.url;
        let response = builder.send().await.map_err(|error| {
            if error.is_builder() {
                Error::Invalid(format!("the request cannot be sent: {}", causes(&error)))
            } else if ran_out(&error) {
                Error::Timeout {
                    url: url.clone(),
                    connecting: error.is_connect(),
                }
            } else {
                Error::Unreachable {
                    url: url.clone(),
                    detail: causes(&error),
                }
            }
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let headers = response.headers().clone();
        let body = body_text(response, url).await?;
        Err(Error::Api(Box::new(ApiError::from_http(
            status.as_u16(),
            &headers,
            &body,
        ))))
    }
}

/// An accepted request, with what was changed to get there.
struct Sent {
    http: reqwest::Response,
    url: String,
    request: Request,
    adjustments: Vec<Adjustment>,
}

impl Sent {
    fn request_id(&self) -> Option<String> {
        let headers = self.http.headers();
        headers
            .header("request-id")
            .or_else(|| headers.header("x-request-id"))
            .map(str::to_owned)
    }
}

impl Headers for reqwest::header::HeaderMap {
    fn header(&self, name: &str) -> Option<&str> {
        self.get(name)?.to_str().ok()
    }
}

/// A streamed answer. Drop it to stop: that closes the connection.
pub struct ResponseStream {
    http: Option<reqwest::Response>,
    url: String,
    decoder: Decoder,
    queue: VecDeque<Event>,
    failure: Option<Error>,
    request_id: Option<String>,
    adjustments: Vec<Adjustment>,
}

impl ResponseStream {
    /// The next event, `None` once the answer is over. After an error there is nothing more.
    ///
    /// Dropping this future loses nothing, so it can sit in a `select!`.
    pub async fn next(&mut self) -> Option<Result<Event, Error>> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Some(Ok(self.complete(event)));
            }
            if let Some(failure) = self.failure.take() {
                return Some(Err(failure));
            }
            let result = match self.http.as_mut()?.chunk().await {
                Ok(Some(bytes)) => self.decoder.push(&bytes, &mut self.queue),
                Ok(None) => self.decoder.finish(&mut self.queue),
                Err(error) => Err(broken(&error, &self.url)),
            };
            if result.is_err() || self.decoder.is_finished() {
                self.http = None;
            }
            self.failure = result.err();
        }
    }

    /// Reads to the end and returns the whole answer.
    pub async fn finish(mut self) -> Result<Response, Error> {
        while let Some(event) = self.next().await {
            if let Event::Done(response) = event? {
                return Ok(*response);
            }
        }
        Err(Error::Truncated)
    }

    /// What the vendor has counted so far. Worth reading when an answer is stopped early.
    pub fn usage(&self) -> Option<Usage> {
        self.decoder.usage()
    }

    /// Adds what only the exchange knows to the final answer.
    fn complete(&mut self, mut event: Event) -> Event {
        if let Event::Done(response) = &mut event {
            response.request_id = self.request_id.take();
            response.adjustments = std::mem::take(&mut self.adjustments);
        }
        event
    }
}

async fn body_text(response: reqwest::Response, url: &str) -> Result<String, Error> {
    let bytes = response
        .bytes()
        .await
        .map_err(|error| broken(&error, url))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn broken(error: &reqwest::Error, url: &str) -> Error {
    if ran_out(error) {
        Error::Timeout {
            url: url.to_owned(),
            connecting: false,
        }
    } else {
        Error::Interrupted {
            detail: causes(error),
        }
    }
}

/// Whether a limit of the client or the request ran out. `is_timeout` also reports the operating
/// system giving up on a connection. Those errors carry an `io::Error`, which a limit does not,
/// except the one on connecting: it wraps tokio's `Elapsed`.
fn ran_out(error: &reqwest::Error) -> bool {
    use std::error::Error;
    error.is_timeout()
        && !std::iter::successors(error.source(), |&cause| cause.source())
            .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
            .any(|io| {
                io.kind() == std::io::ErrorKind::TimedOut
                    && !io
                        .get_ref()
                        .is_some_and(|inner| inner.is::<tokio::time::error::Elapsed>())
            })
}

/// The root cause. reqwest's own sentence says only that something failed.
fn causes(error: &reqwest::Error) -> String {
    let mut cause: &dyn std::error::Error = error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}
