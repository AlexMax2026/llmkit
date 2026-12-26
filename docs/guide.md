# Guide

How to do each thing with llmkit. Start with the [README](../README.md) for installing it and a first request. Every Rust example here is compiled by `cargo test --all-features`.

- [Endpoints](#endpoints)
- [A conversation](#a-conversation)
- [Streaming and cancelling](#streaming-and-cancelling)
- [Tools](#tools)
- [Answers as JSON](#answers-as-json)
- [Images](#images)
- [Fitting a request to a model](#fitting-a-request-to-a-model)
- [Why an answer ended](#why-an-answer-ended)
- [Errors and retries](#errors-and-retries)
- [Time limits](#time-limits)
- [Tokens and cost](#tokens-and-cost)
- [Models, connection test and embeddings](#models-connection-test-and-embeddings)
- [Without async](#without-async)
- [With another HTTP client](#with-another-http-client)
- [Fields llmkit does not know](#fields-llmkit-does-not-know)
- [Keys and logs](#keys-and-logs)

## Endpoints

An `Endpoint` is a wire format, an address and a key.

```rust
use llmkit::endpoint::{Dialect, Endpoint};

fn endpoints(key: String) -> [Endpoint; 2] {
    [
        // Without a version: llmkit adds /v1, or /v1beta for Gemini.
        Endpoint::server_root(Dialect::Responses, "https://api.openai.com", Some(key)),
        // With the version, for servers that put it somewhere else. No key, no auth header.
        Endpoint::api_base(Dialect::ChatCompatible, "http://localhost:11434/v1", None),
    ]
}
```

Use `Chat` only for OpenAI itself. It sends OpenAI's newer field names and treats a missing token count as an error. `ChatCompatible` sends the older names every other server knows and is lenient about what comes back.

## A conversation

The app keeps the messages and sends all of them each time. Append `answer.message`, not only its text: it also carries thinking blocks and signatures the vendor wants back.

```rust
use llmkit::client::Client;
use llmkit::endpoint::Endpoint;
use llmkit::error::Error;
use llmkit::message::Message;
use llmkit::request::Request;

async fn say(
    client: &Client,
    endpoint: &Endpoint,
    conversation: &mut Request,
    text: &str,
) -> Result<String, Error> {
    conversation.messages.push(Message::user(text));
    let answer = client.complete(endpoint, conversation).await?;
    conversation.messages.push(answer.message);
    Ok(answer.text)
}
```

`Message` implements serde's traits, so a conversation can be stored and continued later. You can also continue it with another vendor. That vendor gets the text, images, tool calls and results, without the parts only the first one understands. If you edit `Message::content`, set `Message::native` to `None`, or the unedited original is sent.

## Streaming and cancelling

```rust
use llmkit::client::Client;
use llmkit::endpoint::Endpoint;
use llmkit::error::Error;
use llmkit::request::Request;
use llmkit::response::{Event, Response};

async fn ask(
    client: &Client,
    endpoint: &Endpoint,
    request: &Request,
) -> Result<Response, Error> {
    let mut stream = client.stream(endpoint, request).await?;
    while let Some(event) = stream.next().await {
        match event? {
            Event::Text(text) => print!("{text}"),
            Event::Thinking(text) => eprint!("{text}"),
            Event::Citation(source) => eprintln!("[{}]({})", source.title, source.url),
            Event::Done(answer) => return Ok(*answer),
        }
    }
    Err(Error::Truncated)
}
```

`Done` holds the whole answer, including the text you already saw and complete tool calls. An error can come after some text: keep that text only if a partial answer is useful to you.

To cancel, drop the stream or the future. That closes the connection. `stream.next()` loses nothing when it is dropped, so it can sit in a `tokio::select!`. Read `stream.usage()` before dropping the stream to learn what the vendor had counted so far.

With a JSON schema, Anthropic may write remarks before the JSON, so there the text comes in one piece at the end.

## Tools

Describe the tools, run the calls the model asks for, and send every result of one turn together.

```rust
use llmkit::client::Client;
use llmkit::endpoint::Endpoint;
use llmkit::error::Error;
use llmkit::message::{Message, ToolCall, ToolResult};
use llmkit::request::{Request, Tool};
use llmkit::response::Stop;
use serde_json::json;

fn weather() -> Tool {
    Tool {
        name: "weather".into(),
        description: "The weather in a city right now.".into(),
        parameters: json!({
            "type": "object",
            "properties": { "city": { "type": "string" } },
            "required": ["city"],
            "additionalProperties": false,
        })
        .into(),
        strict: true,
    }
}

fn run(call: &ToolCall) -> ToolResult {
    match (call.name.as_str(), call.input["city"].as_str()) {
        ("weather", Some(city)) => call.result(format!("Sunny in {city}, 21 °C")),
        ("weather", None) => call.failed("city has to be a string"),
        (other, _) => call.failed(format!("there is no tool {other}")),
    }
}

async fn answer(
    client: &Client,
    endpoint: &Endpoint,
    mut request: Request,
) -> Result<String, Error> {
    request.tools = vec![weather()];
    loop {
        let answer = client.complete(endpoint, &request).await?;
        if answer.stop != Stop::ToolUse {
            return Ok(answer.text);
        }
        let results: Vec<ToolResult> = answer.tool_calls.iter().map(run).collect();
        request.messages.push(answer.message);
        request.messages.push(Message::tool_results(results));
    }
}
```

An app that lets a model run tools should also limit how often this loop runs.

`ToolCall::input` is a JSON string with the raw text when the model wrote arguments that are not JSON. The tool then refuses it as above, and the model can try again. `Request::tool_choice` forbids tools, demands one, or names one. `strict` holds the arguments to the schema. Gemini has no such switch, so there it does nothing.

## Answers as JSON

```rust
use llmkit::client::Client;
use llmkit::endpoint::Endpoint;
use llmkit::message::Message;
use llmkit::request::{Request, Schema};

#[derive(serde::Deserialize)]
struct City {
    name: String,
    country: String,
}

async fn city(
    client: &Client,
    endpoint: &Endpoint,
    model: &str,
) -> Result<City, Box<dyn std::error::Error>> {
    let mut request = Request::new(model);
    request.max_tokens = Some(1024);
    request.messages = vec![Message::user("Name a city with a famous bridge.")];
    request.schema = Some(Schema {
        name: "city".into(),
        schema: r#"{
            "type": "object",
            "properties": { "name": { "type": "string" }, "country": { "type": "string" } },
            "required": ["name", "country"],
            "additionalProperties": false
        }"#
        .parse()?,
    });
    let answer = client.complete(endpoint, &request).await?;
    if !answer.stop.is_complete() {
        return Err(format!("no whole answer: {:?}", answer.stop).into());
    }
    Ok(serde_json::from_str(&answer.text)?)
}
```

- **Order matters.** Models write the fields in the order of the schema's properties. Parse the schema from text, or make it with `Json::of` from a type that serializes in order. `serde_json::json!` sorts the keys.
- **Anthropic refuses some keywords**, such as `minLength` and `maximum`. llmkit leaves them out there, in strict tools too, so check those limits on the answer yourself.
- **Claude 5.5 and older limit how many union and optional parameters a schema may have.** Over the limit, llmkit sends the question without the schema and says so with `Adjustment::SchemaUnconstrained` in `Response::adjustments`. Describe the shape in the prompt too if that can happen to you.

## Images

```rust
use llmkit::message::{Block, Image, Message, Role};

fn what_is_this(png_as_base64: String) -> Message {
    Message::of(
        Role::User,
        vec![
            Block::Image(Image::Inline {
                media_type: "image/png".into(),
                data: png_as_base64,
            }),
            Block::Text { text: "What is this?".into() },
        ],
    )
}
```

`Image::Url` sends an address instead of the bytes. Gemini takes only `Inline`.

## Fitting a request to a model

Models differ in which effort levels, sampling parameters and answer lengths they take. `Request::fit` bends a request to a model and returns what it changed. Without it, the request goes out as you wrote it.

```rust
use llmkit::catalog::Catalog;
use llmkit::effort::Effort;
use llmkit::endpoint::Endpoint;
use llmkit::request::Request;

fn prepare(endpoint: &Endpoint, request: &mut Request) {
    request.effort = Some(Effort::Max);
    let caps = Catalog::builtin().caps(endpoint.dialect, &request.model);
    for change in request.fit(&caps) {
        // Such as "effort max sent as high" or "temperature not sent".
        eprintln!("{change}");
    }
}
```

`Caps` comes from three places. Each one knows better than the one before:

1. `Catalog::caps`: what llmkit ships with.
2. `Caps::listed`: what the vendor's own model list says, from `Client::models`.
3. `Caps::learn`: what the vendor refused.

The third exists because vendors do not publish every limit. When a vendor refuses a parameter and names what it takes, the client corrects the request, sends it once more and reports that in `Response::adjustments`. Pass each of those to `Caps::learn` and keep the `Caps`, and the refusal does not come back. An app that logs or counts every request can turn the second try off with `Client::sending_once` and use `Request::corrected` itself.

## Why an answer ended

Check `Response::stop` before you trust the text. `Stop::is_complete()` is true for a whole answer.

| `Stop` | Meaning | What to do |
|---|---|---|
| `End`, `StopSequence` | The model finished | Use the answer |
| `Unstated` | A compatible server gave no reason | Use the answer |
| `ToolUse` | It waits for `tool_calls` | Run them and send the results |
| `Paused` | The vendor put a long turn on hold | Append `message` and send again |
| `MaxTokens` | Cut off by `max_tokens`, which thinking also uses up | Raise it |
| `ContextWindow` | Cut off by the model's context window | Shorten the conversation |
| `Refusal` | The model or a filter declined | Show it |
| `SchemaFailed` | The vendor could not hold the answer to the schema | Try again or simplify the schema |
| `Other` | A reason llmkit does not know, in the vendor's words | Log it |

## Errors and retries

llmkit does not retry on its own, apart from the one corrected request above. `Error::is_retryable` says whether the same request can work later.

```rust
use llmkit::error::{Error, ErrorKind};
use std::time::Duration;

/// How long to wait before trying again. `None` when that does not help.
fn wait(error: &Error, attempt: u32) -> Option<Duration> {
    if !error.is_retryable() || attempt >= 4 {
        return None;
    }
    let asked = match error {
        Error::Api(refusal) => refusal.retry_after,
        _ => None,
    };
    Some(asked.unwrap_or(Duration::from_secs(1 << attempt)))
}

fn explain(error: &Error) -> String {
    match error {
        Error::Api(refusal) => match refusal.kind {
            ErrorKind::Auth => "The key is wrong or expired.".into(),
            ErrorKind::Quota => "The account is out of credit.".into(),
            ErrorKind::ContextTooLong => "The conversation is too long.".into(),
            _ => refusal.message.clone(),
        },
        other => other.to_string(),
    }
}
```

| `Error` | Meaning |
|---|---|
| `Invalid` | The dialect has no way to say this. Nothing was sent. |
| `Unreachable` | No answer at all: a wrong address, no network, or a server that is not running |
| `Timeout` | A limit of the HTTP client or the request ran out. When `connecting` is true, nothing was sent. |
| `Interrupted` | The connection failed during the answer |
| `Truncated` | The stream closed before the vendor said it was finished |
| `Api` | The vendor refused. `ApiError` holds the kind, message, code, parameter, waiting time, request id and the untouched body. |
| `Protocol` | The answer does not follow the vendor's own format |
| `Cancelled` | The `stop` of the blocking client said so |

## Time limits

llmkit sets no limit of its own. Set them where they belong:

```rust
use std::time::Duration;

fn http() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        // The longest silence. The right limit for streams, which may run for many minutes.
        .read_timeout(Duration::from_secs(180))
        .build()
}
```

`Request::timeout` limits the whole exchange, so leave it empty for long streams. A timer around `stream.next()` is not the same as `read_timeout`: vendors send pings to keep a quiet connection open, and those produce no event.

## Tokens and cost

```rust
use llmkit::catalog::Catalog;
use llmkit::day::Day;
use llmkit::response::Response;
use std::time::SystemTime;

fn report(answer: &Response) -> String {
    let Some(usage) = answer.usage else {
        return "the server did not count tokens".into();
    };
    let today = Day::of(SystemTime::now());
    let cost = match Catalog::builtin().response_cost(answer, today) {
        Some(usd) => format!("${usd:.4}"),
        None => "price unknown".into(),
    };
    format!("{} in, {} out, {cost}", usage.input, usage.output)
}
```

`Usage::input` is every input token. `cache_read` and the `cache_write_…` fields are parts of it, and `thinking` is part of `output`. `uncached_input()` is what is billed at the plain rate.

`response_cost` uses the tier the vendor says it served, the prices of that day, cache rates and long-prompt rates. It leaves out fees beside the tokens, such as those per web search.

To update prices without a new build, load a newer file of the same shape with `Catalog::from_json`.

Anthropic caches a prompt only when asked. When many requests repeat a system prompt byte for byte, set `request.cache_system = Some(CacheLife::FiveMinutes)`. The other vendors decide by themselves and ignore it.

### Checking public prices

Use `pricing::PriceHistory::refresh_all` for automatic discovery. Pass the catalog, UTC day,
any additional ids to check for missing prices, and a size-limited HTTPS reader. The reader returns
`Some(markdown)` on success and `None` on failure. Disable redirects. Never send keys or app data.
The library reads the [Claude table](https://platform.claude.com/docs/en/about-claude/pricing.md)
and [OpenAI table](https://developers.openai.com/api/docs/pricing.md) once each. Use `refresh`
for a subset of ids. The tables cover standard, fast and batch, plus OpenAI flex and ultrafast.
The price tier is independent of the service tiers that a particular API lets a request select.

`Refresh::published` contains ids with verified standard rates. `missing_tiers` identifies missing
standard rates and previously priced tiers that could not be verified. Preserve the history even
after a partial refresh. Serialize it and use `history.catalog(Catalog::builtin())` for estimates.
Only changes are recorded. They take effect on the day observed, which may differ from the vendor's
billing date. New ids have no price before that date. A short-only price ends at `through_tokens`.
Unpublished cache charges, contract prices and tool fees cannot be inferred from these tables.

## Models, connection test and embeddings

```rust
use llmkit::client::Client;
use llmkit::endpoint::Endpoint;
use llmkit::error::Error;

async fn check(client: &Client, endpoint: &Endpoint, model: &str) -> Result<(), Error> {
    // Free. Follows every page of the list.
    for model in client.models(endpoint).await? {
        println!("{} {:?}", model.id, model.context_tokens);
    }
    // Costs a few tokens, and proves the address, the key and the model.
    client.test(endpoint, model).await?;
    Ok(())
}

async fn vectors(client: &Client, endpoint: &Endpoint, model: &str) -> Result<Vec<Vec<f32>>, Error> {
    let texts = ["first text", "second text"];
    Ok(client.embed(endpoint, model, &texts).await?.vectors)
}
```

What a model list says depends on the vendor, and a field it leaves out is `None`. Anthropic gives release days, limits and effort levels. Gemini gives limits, and llmkit keeps only the models that can chat. OpenAI gives the day a model was made and can supply a shutdown date. Both APIs support pagination.
If you supply your own transport, pass each parsed page to `models::Listing::push` and feed the
returned cursor to `models::request`. Only publish `finish()` after a complete listing. Use
`ModelInfo::price_id` for dated snapshots. Check Claude's `structured_outputs` directly and
`models::supports_structured_chat` against public OpenAI documentation for newly priced models.

## Without async

The `blocking` feature is for an app that gives each request a plain thread. It has everything the async client has except embeddings. Every call takes a function that says whether to stop. It is asked every 50 ms, also while the server is silent, and stopping closes the connection.

```rust
use llmkit::blocking::Client;
use llmkit::endpoint::Endpoint;
use llmkit::error::Error;
use llmkit::request::Request;
use llmkit::response::Event;
use std::sync::atomic::{AtomicBool, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);

fn ask(endpoint: &Endpoint, request: &Request) -> Result<(), Error> {
    let stop = || STOP.load(Ordering::Relaxed);
    let client = Client::new(reqwest::Client::builder()).map_err(Error::Invalid)?;
    let mut stream = client.stream(endpoint, request, &stop)?;
    while let Some(event) = stream.next(&stop) {
        if let Event::Text(text) = event? {
            print!("{text}");
        }
    }
    Ok(())
}
```

It takes a `ClientBuilder` and not a finished client, because the connections have to live on its own runtime. Do not use it on a thread that runs async code: it panics there.

## With another HTTP client

Without any feature, llmkit only writes requests and reads answers. Send the bytes however you like.

```rust
use llmkit::endpoint::{Endpoint, HttpRequest};
use llmkit::error::{ApiError, Error};
use llmkit::protocol::{self, Decoder};
use llmkit::request::Request;
use llmkit::response::Event;
use std::collections::VecDeque;

/// Your own HTTP client.
trait Transport {
    /// The status and the body, in the pieces the network delivered.
    fn send(&self, request: &HttpRequest) -> (u16, Vec<Vec<u8>>);
}

fn ask(
    transport: &dyn Transport,
    endpoint: &Endpoint,
    request: &Request,
) -> Result<Vec<Event>, Error> {
    let built = protocol::build(endpoint, request, true)?;
    let (status, pieces) = transport.send(&built.http);
    if !(200..300).contains(&status) {
        let body = String::from_utf8_lossy(&pieces.concat()).into_owned();
        // Pass the response headers too, in lowercase: they may say how long to wait.
        let refusal = ApiError::from_http(status, &[][..], &body);
        return Err(Error::Api(Box::new(refusal)));
    }
    let mut decoder = Decoder::new(endpoint.dialect, request);
    let mut events = VecDeque::new();
    for piece in pieces {
        decoder.push(&piece, &mut events)?;
    }
    decoder.finish(&mut events)?;
    Ok(events.into())
}
```

`HttpRequest::body` turns into JSON text with `to_string()`. Send exactly that text, because turning it into a `serde_json::Value` first would sort its keys. For an answer that is not streamed, pass `false` to `build` and the body to `protocol::parse`. `models` and `embed` have the same pair of functions, `request` and `parse`.

## Fields llmkit does not know

`Request::extra` is merged into the body last. Objects merge, arrays append and anything else replaces. This gives Claude Anthropic's own web search, and asks OpenAI Responses not to store the answer:

```rust
use llmkit::request::Request;
use serde_json::json;

fn search_with_claude(request: &mut Request) {
    let tool = json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 3 });
    request.extra.insert("tools".into(), json!([tool]));
}

fn do_not_store_at_openai(request: &mut Request) {
    request.extra.insert("store".into(), json!(false));
}
```

`Request::headers` does the same for headers, such as a vendor's beta switch. `Response::raw` holds the vendor's own final object. A Chat or Gemini stream has none, so there it is the last chunk.

## Keys and logs

- llmkit never stores, reads or logs a key. Your app passes it to `Endpoint`.
- `Debug` for `Endpoint` and `HttpRequest` hides keys. `HttpRequest::headers` itself holds the real value.
- `Error::Protocol` and `ApiError` hold the vendor's body unchanged. It may quote your prompt, or a part of a wrong key, so think before you write it to a log.
- `Request`, `Event` and `Error` have no serde form. An app that passes them between processes defines its own types, so a change here cannot change your stored data or your interface unnoticed.
