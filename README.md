# llmkit

A small Rust crate for talking to large language models. It holds the things vendors keep changing, in one place: request and response shapes, streaming formats, error formats, model limits and prices.

You write one `Request`. llmkit sends it to Anthropic, OpenAI, Gemini or any OpenAI-compatible server, and gives you one kind of answer back. When a vendor changes something, you move to a newer commit instead of editing every app.

```text
app ── Request ──▶ protocol::build ──▶ HttpRequest ──▶ client / blocking ──▶ vendor
 ▲                                                          │
 └── Event, Response, Error ◀── protocol::Decoder ◀── bytes ┘
```

It is a layer for apps, not a framework. Keys, settings, retries, scheduling, statistics and fallback between models stay in your app.

## Quick start

llmkit is not on crates.io. Pin a commit:

```toml
[dependencies]
llmkit = { git = "https://github.com/AlexMax2026/llmkit", rev = "<commit>", features = ["client"] }
reqwest = "0.13"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Your app needs its own `reqwest` line, because llmkit turns on no TLS by itself. The default features of `reqwest` include it.

```rust,no_run
use llmkit::client::Client;
use llmkit::endpoint::{Dialect, Endpoint};
use llmkit::message::Message;
use llmkit::request::Request;
use llmkit::response::Event;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let key = std::env::var("ANTHROPIC_API_KEY")?;
    let endpoint = Endpoint::server_root(Dialect::Anthropic, "https://api.anthropic.com", Some(key));

    let mut request = Request::new("claude-haiku-5-5");
    request.max_tokens = Some(1024);
    request.messages.push(Message::user("Why is the sky blue?"));

    let client = Client::new(reqwest::Client::new());
    let mut stream = client.stream(&endpoint, &request).await?;
    while let Some(event) = stream.next().await {
        match event? {
            Event::Text(text) => print!("{text}"),
            Event::Done(answer) => println!("\n{:?}", answer.usage),
            _ => {}
        }
    }
    Ok(())
}
```

For another vendor, change the endpoint and the model:

| Vendor | `Dialect` | Address |
|---|---|---|
| Anthropic Messages | `Anthropic` | `server_root`, `https://api.anthropic.com` |
| OpenAI Responses | `Responses` | `server_root`, `https://api.openai.com` |
| OpenAI Chat Completions | `Chat` | `server_root`, `https://api.openai.com` |
| Gemini generateContent | `Gemini` | `server_root`, `https://generativelanguage.googleapis.com` |
| Ollama, LM Studio, vLLM, OpenRouter and other copies of Chat Completions | `ChatCompatible` | `api_base`, with the version: `http://localhost:11434/v1` |

## Features

| Cargo feature | Adds | Dependencies |
|---|---|---|
| none | Building requests, reading answers, the catalog of limits and prices. No network. | `serde`, `serde_json` |
| `client` | Async calls with the `reqwest::Client` your app made | `reqwest`, `tokio` (time only) |
| `blocking` | The same calls for a plain thread, with a stop signal. No embeddings yet. | the same, and a `tokio` runtime |

Rust 1.88 or newer.

## What works where

| | Anthropic | Responses | Chat | ChatCompatible | Gemini |
|---|---|---|---|---|---|
| Streaming, tools, JSON schema, inline images | ✓ | ✓ | ✓ | ✓ | ✓ |
| Images by address | ✓ | ✓ | ✓ | ✓ | – |
| Images in tool results | ✓ | ✓ | – | – | ✓ |
| Effort | ✓ | ✓ | ✓ | ✓ | `minimal` to `xhigh` |
| Showing the thinking | ✓ | ✓ | – | when the server sends it | ✓ |
| `web_search` | through [`extra`](docs/guide.md#fields-llmkit-does-not-know) | ✓ | – | – | ✓ |
| `temperature`, `top_p` | – | ✓ | ✓ | ✓ | ✓ |
| `top_k` | – | – | – | ✓ | ✓ |
| Service tier | `Fast` | ✓ | ✓ | ✓ | – |
| Embeddings | – | ✓ | ✓ | ✓ | ✓ |
| Model list, connection test | ✓ | ✓ | ✓ | ✓ | ✓ |
| [Public price discovery by tier](docs/guide.md#checking-public-prices) | Claude | GPT text | GPT text | – | – |

✓ means llmkit can write and read it. A model may still take less: see [Request::fit](docs/guide.md#fitting-a-request-to-a-model). – means asking for it fails before anything is sent.

## What you can rely on

- **Nothing changes silently.** A field you set is sent, or the call fails with `Error::Invalid`. Every change llmkit makes to fit a model is returned to you. The few hints that some vendors have no use for, such as `Tool::strict` and `Request::cache_system`, say so in their documentation.
- **A stream that ends well ends with one `Done`.** One that is cut off ends with an error, after the text that did arrive.
- **Unknown is never zero.** A missing token count or price is `None`.
- **Token counts mean the same for every vendor.** `Usage::input` includes cached tokens and `Usage::output` includes thinking.
- **An answer goes back the way the vendor wrote it.** Thinking blocks and signatures survive the next turn with the same vendor. Another vendor gets plain text and tool calls.
- **What llmkit does not know yet still works.** `Request::extra` and `Request::headers` reach the vendor, and `Response::raw` holds its own object.
- **Keys stay out of sight.** They ride in headers, never in an address, and `Debug` hides them.

## Status

Version 0.1. The interface may still change, so pin a commit.

Streaming text from OpenAI Chat Completions has been used against the real service. Everything else is tested offline and against a server on the same machine, not yet against each vendor. Reports of what a real server does differently are welcome.

Prices and limits in [`data/models.json`](data/models.json) are copied from the vendors' pages on the day in its `as_of` field. Check them before you bill anyone.

## Try it from a terminal

```sh
git clone https://github.com/AlexMax2026/llmkit && cd llmkit
cargo run -p llmkit-cli -- models compatible --base http://localhost:11434/v1
cargo run -p llmkit-cli -- chat anthropic --model claude-haiku-5-5 --effort low --tool "What is 2.5 + 4?"
```

The program reads keys only from the environment: `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY` or `COMPATIBLE_API_KEY`. Run it without arguments for its options. [`cli/src/main.rs`](cli/src/main.rs) is also a complete example of a chat with tools, cancelling and costs.

## Documents

- [Guide](docs/guide.md): how to do each thing, with code.
- [Architecture](docs/architecture.md): the parts, how a request travels through them, and why it is built this way.
- [AGENTS.md](AGENTS.md): the rules for changing llmkit, for people and coding agents.
- `cargo doc --all-features --open`: every type and field.

## License

[MIT](LICENSE)
