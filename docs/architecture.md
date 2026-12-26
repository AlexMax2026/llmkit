# Architecture

How llmkit is built and why. For how to use it, see the [guide](guide.md).

## What it is for

Vendors keep changing request fields, stream events, error shapes, model limits and prices. An app that talks to three vendors has that knowledge scattered over its code, and a second app has it again. llmkit is the one place for it.

That decides what belongs here:

| Here | In your app |
|---|---|
| Wire formats: requests, answers, streams, errors | Where keys are kept and how they are entered |
| What each model takes, and what it costs | Which model does which job |
| One meaning for token counts, stop reasons and errors | Retries, queues, budgets, fallback to another model |
| Sending with your HTTP client, cancelling | Proxies, TLS, time limits: you build the HTTP client |
| | Prompts, tools, statistics, logs, stored conversations |

The test for a new idea: does a vendor force it to change? If only an app does, it stays in the app.

## Layers

```text
┌───────────────────────── your app ─────────────────────────┐
│  Request, Message, Endpoint         Event, Response, Error │
└───────────────┬───────────────────────────────▲────────────┘
                │                               │
┌───────────────▼───────────────────────────────┴────────────┐
│  blocking   a runtime and a stop signal around `client`    │  feature "blocking"
├────────────────────────────────────────────────────────────┤
│  client     sends, corrects once, follows pages            │  feature "client"
├────────────────────────────────────────────────────────────┤  ◀ the network ends here
│  protocol   build · parse · Decoder    models    embed     │
│    anthropic  responses  chat  gemini  one file per format │  always there,
├────────────────────────────────────────────────────────────┤  no input or output
│  catalog    limits, effort levels, prices                  │
│             ◀── data/models.json                           │
└────────────────────────────────────────────────────────────┘
```

Everything below `client` is plain functions from values to values. That is why nearly all tests need no network, and why the crate works with any HTTP client.

## The parts

| Path | What it holds |
|---|---|
| `src/request.rs` | `Request`, tools, schema. `fit` bends a request to a model, `corrected` answers a refusal. |
| `src/message.rs` | `Message` and its blocks: text, images, tool calls, tool results |
| `src/endpoint.rs` | `Dialect`, `Endpoint`, and `HttpRequest`, the request in wire form |
| `src/response.rs`, `src/usage.rs` | `Event`, `Response`, `Stop`, `Usage`: one shape for every vendor |
| `src/error.rs` | `Error`, `ApiError`, `ErrorKind`: failures sorted by what the app can do |
| `src/adjustment.rs` | What was changed about a request |
| `src/protocol/` | One file per wire format, and `mod.rs`, which picks one and joins the results |
| `src/sse.rs` | Bytes to server-sent events |
| `src/ordered.rs` | JSON that keeps the order of its keys |
| `src/catalog.rs`, `data/models.json` | Limits, effort levels and prices |
| `src/models.rs`, `src/embed.rs` | Model lists and embeddings |
| `src/client.rs`, `src/blocking.rs` | The only network code |
| `cli/` | A small program for trying things by hand |
| `tests/offline/`, `tests/client.rs`, `cli/tests/` | See [Tests](#tests) |

## How a request travels

```text
Request ──fit(caps)──▶ Request            optional, called by the app
   │
   ▼
protocol::build ──▶ HttpRequest           Error::Invalid if the dialect cannot say it
   │
   ▼
Client sends ──▶ 2xx ──▶ protocol::parse  ──▶ Response
   │              └────▶ protocol::Decoder ──▶ Event … Event::Done(Response)
   │
   └──▶ refused ──▶ ApiError ──▶ names a limit? ──no──▶ Error::Api
                                      │yes, the first time
                                      ▼
                              corrected request, sent once more
```

1. **`fit`** is the only step that uses the catalog. An app that skips it sends exactly what it wrote.
2. **`build`** checks the request, lets one dialect write the body, then merges `Request::extra` into it. `extra` comes last, so it wins over everything llmkit wrote.
3. **The client** adds nothing to the request. It turns network failures into `Error`, and refusals into `ApiError`.
4. **A refusal** that names a parameter and what it takes is corrected and sent once more. The change is reported in `Response::adjustments`.
5. **Whole answers and streams end in the same place.** Each dialect puts its parts into one internal struct, and a single conversion makes the `Response`. The rules about tool calls and cut-off answers therefore exist once.

## How a stream is read

```text
network pieces ──▶ sse::Feed ──▶ one dialect's Answer ──▶ queue of Event
 cut anywhere      whole events   its own state            Text, Thinking, Citation, Done
```

- `Feed` keeps bytes until a line is complete, so a cut inside a character or a line break does no harm. The tests read every stream in one piece and again byte by byte, and compare.
- Each dialect implements a small trait: take an event, the stream has ended, what was counted so far.
- The Anthropic reader rebuilds the message a plain request would have returned and reads that with the same code. The Responses reader does the same with the vendor's final object. Chat and Gemini collect their pieces.
- A stream is good only when the vendor said it was finished. A closed connection alone gives `Error::Truncated`. Compatible servers that end with `[DONE]` and no reason give `Stop::Unstated`.
- Event types llmkit does not know are skipped, because vendors add them at any time. A known event with a broken shape is an error.

## Three views of one answer

| Field | For |
|---|---|
| `text`, `tool_calls`, `stop`, `usage`, … | The app. The same meaning for every vendor. |
| `message` | The next request. `content` is neutral, and `native` is the turn as the vendor wrote it. |
| `raw` | Anything llmkit does not read yet |

`native` is needed because vendors sign or encrypt their thinking and refuse a changed copy. It is sent back only to the dialect that wrote it. Any other dialect gets `content`. An answer that was cut off has no `native`, since half a signed turn cannot be sent back.

## The catalog

`data/models.json` changes far more often than code, so it is data:

- `models`: id, release day, longest answer, service tiers, prices per million tokens for each tier, and announced price changes with the day they start.
- `families`: which effort levels a group of ids takes. The longest match wins.
- `as_of` and `sources`: when the numbers were checked, and where.

It is built into the crate, and an app can load a newer file at run time with `Catalog::from_json`. Unknown fields in the file are an error, so a typo cannot hide a price. A model that is not in it still works. It has no price, and `fit` changes only what the dialect as a whole does not take.

## Decisions

| Decision | Why |
|---|---|
| Setting a field the dialect lacks is an error, not a warning | A setting that quietly does nothing is found weeks later |
| `None` for missing counts and prices | Zero looks like a real number in statistics |
| OpenAI's `Chat` and `ChatCompatible` are two dialects | OpenAI renamed fields and always counts tokens. Its copies did not follow, and strict ones refuse fields they do not know |
| The app builds the `reqwest::Client` | Proxies, certificates and time limits differ per app. llmkit turns on no TLS, so it does not choose one for you |
| An own ordered JSON type instead of `serde_json`'s `preserve_order` | Models answer in the order of the schema. But Cargo turns a feature on for the whole app, and an app may rely on sorted keys, for example when it hashes JSON |
| `Request`, `Event` and `Error` have no serde form | They follow the vendors. Data an app stores or sends between its processes should not |
| `blocking` wraps `client` with its own runtime | One implementation, and a stop signal that works while the server is silent |
| At most one automatic second try, only after a refusal that names a limit | Vendors publish no list of these limits. Other retries depend on the app's queue and budget |
| No list of recommended models | That is a choice about the job, and it ages badly |

## Public price checks

```text
app reader -> pricing::PriceHistory::refresh -> dated standard rates -> Catalog::prices_on
```

The app controls timing, transport and storage. The library chooses official documentation URLs,
checks names, currency, units and cache columns, and preserves prices for days before a change.
A failed source leaves its previous data in place and appears in the refresh result.

## Changing it

[AGENTS.md](../AGENTS.md) holds the rules. Where each kind of change goes:

- **A new model, price or effort level:** `data/models.json`, with a new `as_of`.
- **A changed or new field:** the file of that dialect in `src/protocol/`, and the nearest table in `tests/offline/`. A field that one vendor has stays in `Request::extra` until an app needs it from two, or needs its answer read.
- **A new server that copies OpenAI:** usually nothing. Use `ChatCompatible`, and if its answers differ, add the shape to the reader in `src/protocol/chat.rs`.
- **A new wire format:**
  1. Add the variant to `Dialect`, with its version path and its auth header in `src/endpoint.rs`.
  2. Add a file in `src/protocol/` with `write`, `read` and a `Stream`, and name it in `build`, `parse` and `Decoder::new`.
  3. Add its lists to `src/models.rs` and `src/embed.rs`, its error names to `src/error.rs`, and its limits to `Caps` in `src/catalog.rs`. The compiler finds most of these places, because the matches name every dialect.
  4. Add a file in `tests/offline/`, and the dialect to the tables that run over all of them.

## Tests

| Where | What it proves | Needs |
|---|---|---|
| `tests/offline/` | What is written for each vendor, and how every answer shape is read, broken ones included | nothing |
| `tests/client.rs` | Streaming, cancelling, time limits, the second try and paging | a server the test starts on this machine |
| `cli/tests/` | The program, from its arguments to its output | the same |
| The examples in the README and the guide | They compile against the current interface | nothing |

No test sends anything to a vendor. That costs money and needs a key, so it is done by hand with the program in `cli/`.
