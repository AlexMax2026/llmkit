//! The client for a caller that owns a plain thread.
//!
//! Every call takes `stop`, which is asked every [`POLL`] while waiting. Once it answers `true` the
//! connection is closed and the call returns [`Error::Cancelled`], even if the server has said
//! nothing for minutes.

use crate::client;
use crate::endpoint::Endpoint;
use crate::error::Error;
use crate::models::ModelInfo;
use crate::request::Request;
use crate::response::{Event, Response};
use crate::usage::Usage;
use std::future::Future;
use std::pin::pin;
use std::time::Duration;
use tokio::runtime::Runtime;

/// How long a stop may go unnoticed.
pub const POLL: Duration = Duration::from_millis(50);

/// Panics when used on a thread that runs async code, as every blocking client must.
pub struct Client {
    http: client::Client,
    runtime: Runtime,
}

impl Client {
    /// Takes the builder and not a finished client, because the client's connections have to
    /// live on this client's own runtime.
    pub fn new(http: reqwest::ClientBuilder) -> Result<Client, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("llmkit")
            .enable_all()
            .build()
            .map_err(|error| format!("couldn't start the network thread: {error}"))?;
        let entered = runtime.enter();
        let http = http
            .build()
            .map_err(|error| format!("couldn't build the HTTP client: {error}"))?;
        drop(entered);
        Ok(Client {
            http: client::Client::new(http),
            runtime,
        })
    }

    pub fn complete(
        &self,
        endpoint: &Endpoint,
        request: &Request,
        stop: &dyn Fn() -> bool,
    ) -> Result<Response, Error> {
        self.wait(self.http.complete(endpoint, request), stop)?
    }

    pub fn stream(
        &self,
        endpoint: &Endpoint,
        request: &Request,
        stop: &dyn Fn() -> bool,
    ) -> Result<ResponseStream<'_>, Error> {
        Ok(ResponseStream {
            stream: self.wait(self.http.stream(endpoint, request), stop)??,
            client: self,
        })
    }

    pub fn models(
        &self,
        endpoint: &Endpoint,
        stop: &dyn Fn() -> bool,
    ) -> Result<Vec<ModelInfo>, Error> {
        self.wait(self.http.models(endpoint), stop)?
    }

    /// See [`client::Client::test`].
    pub fn test(
        &self,
        endpoint: &Endpoint,
        model: &str,
        stop: &dyn Fn() -> bool,
    ) -> Result<Response, Error> {
        self.wait(self.http.test(endpoint, model), stop)?
    }

    fn wait<T>(&self, work: impl Future<Output = T>, stop: &dyn Fn() -> bool) -> Result<T, Error> {
        self.runtime.block_on(async {
            let mut work = pin!(work);
            while !stop() {
                if let Ok(done) = tokio::time::timeout(POLL, work.as_mut()).await {
                    return Ok(done);
                }
            }
            Err(Error::Cancelled)
        })
    }
}

/// A streamed answer. Dropping it closes the connection.
pub struct ResponseStream<'a> {
    client: &'a Client,
    stream: client::ResponseStream,
}

impl ResponseStream<'_> {
    /// Waits for the next event. `None` once the answer is over.
    pub fn next(&mut self, stop: &dyn Fn() -> bool) -> Option<Result<Event, Error>> {
        self.client
            .wait(self.stream.next(), stop)
            .unwrap_or_else(|cancelled| Some(Err(cancelled)))
    }

    /// See [`client::ResponseStream::usage`].
    pub fn usage(&self) -> Option<Usage> {
        self.stream.usage()
    }
}
