# llmkit

What the LLM vendors keep changing, kept in one place: request and response shapes, model limits and prices. Every app that uses it gets an update by moving to a newer commit.

```text
app ── Request ──▶ protocol::build ──▶ HttpRequest ──▶ client / blocking ──▶ vendor
 ▲                                                          │
 └── Event, Response, Error ◀── protocol::Decoder ◀── bytes ┘
```

## What is here

| Module | What it does | Network |
|---|---|---|
| `request`, `message` | The question: text, images, tools, tool results, JSON schema, effort, sampling | no |
| `protocol` | Writes a `Request` for a vendor and reads its answer, whole or streamed | no |
| `response`, `usage`, `error` | One shape for every vendor's answer, token counts and failures | no |
| `ordered` | JSON that keeps the order of its keys, for schemas and bodies | no |
| `catalog` | Limits, effort levels and prices, from `data/models.json` | no |
| `models`, `embed` | Model lists and embeddings | no |
| `client` (feature) | Async calls with the app's own `reqwest::Client` | yes |
| `blocking` (feature) | The same calls for a plain thread, with a stop signal | yes |

| `Dialect` | For |
|---|---|
| `Anthropic` | Anthropic Messages |
| `Responses` | OpenAI Responses |
| `Chat` | OpenAI Chat Completions at OpenAI, held to its spec |
| `ChatCompatible` | The same format at any other server: Ollama, LM Studio, vLLM, OpenRouter |
| `Gemini` | Gemini generateContent |

Keys, settings, statistics, scheduling, retries and fallback between models belong to the app.

## Use

```toml
llmkit = { git = "https://github.com/AlexMax2026/llmkit", rev = "…", features = ["client"] }
```

```rust
use llmkit::{catalog::Catalog, client::Client, endpoint::{Dialect, Endpoint}};
use llmkit::{message::Message, request::Request, response::Event};

let endpoint = Endpoint::server_root(Dialect::Anthropic, "https://api.anthropic.com", key);
let mut request = Request::new("claude-opus-5-6");
request.messages.push(Message::user("Hello"));
request.max_tokens = Some(1024);
let adjustments = request.fit(&Catalog::builtin().caps(endpoint.dialect, &request.model));

let mut stream = Client::new(http).stream(&endpoint, &request).await?;
while let Some(event) = stream.next().await {
    match event? {
        Event::Text(text) => print!("{text}"),
        Event::Done(answer) => request.messages.push(answer.message),
        _ => {}
    }
}
```

Drop a stream or a future to cancel it: that closes the connection.

## Rules an app can rely on

- **Nothing changes silently.** A field that is set is sent, or `build` fails with `Error::Invalid`. `Request::fit` bends a request to a model and returns what it changed. When a vendor refuses a parameter and says what it takes, the client sends once more and reports that in `Response::adjustments`. `Client::sending_once` turns that off for an app that logs each request. Store those with `Caps::learn`.
- **A stream that ends well ends with one `Done`.** A stream that is cut off or broken ends with an error, after the text that did arrive.
- **Unknown is never zero.** Missing token counts are `None`, and so is the cost of a model, tier or cache rate without a known price. OpenAI itself always counts, so there a missing count is an error.
- **`Usage::input` includes cached tokens and `Usage::output` includes thinking**, for every vendor.
- **An answer goes back the way the vendor wrote it.** `Response::message` keeps thinking blocks, encrypted reasoning and signatures for the same dialect, and plain text and tool calls for any other.
- **What this crate does not know yet still works.** `Request::extra` and `Request::headers` reach the vendor, `Response::raw` holds its own object, and unknown stream events are skipped.
- **The app's own JSON stays as it is.** Vendors write a structured answer in the order of the schema's properties, so schemas and request bodies are `ordered::Json`. `serde_json`'s `preserve_order` is never turned on, because Cargo would turn it on for the whole app.

## Try it

```sh
cargo run -p llmkit-cli -- models compatible --base http://localhost:11434/v1
cargo run -p llmkit-cli -- chat anthropic --model claude-haiku-5-5 --effort low --tool "What is 2.5 + 4?"
```

The program reads keys only from the environment. Run it without arguments for its options.
