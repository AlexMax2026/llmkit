# Repository instructions

llmkit holds what LLM vendors change. Business rules, keys, settings, statistics, scheduling and fallback stay in the apps that use it.

## Layout

- `src/protocol/`: one file per wire format. Never touches the network.
- `data/models.json`: limits, effort levels and prices. A price or a model is a change here, not in code.
- `src/client.rs`, `src/blocking.rs`: the only network code. `blocking` wraps `client`, so there is one implementation.
- `cli/`: a small program to try things by hand.
- `README.md`, `docs/guide.md`: how to use it. `docs/architecture.md`: how it is built and why.

## When a vendor changes something

1. Read the vendor's own page and name it in the change. Do not write a shape or a price from memory.
2. Change the protocol file or `data/models.json`. Set `as_of` when prices were checked.
3. Add the new shape to the nearest table in `tests/offline/`. Real shapes only, without real keys or content.
4. Update the documents when what an app can do or rely on changes, the README's table of what works where included.
5. A field of one vendor stays in `Request::extra` until an app needs it from two vendors or needs its answer read.

## Rules

- No silent change: a field that cannot be sent is `Error::Invalid`, and every adjustment is returned.
- No default for something missing. Missing counts and prices are `None`, a broken answer is an error.
- Never write to vendor JSON by index before `json::object` or `json::parse_event`: on the wrong shape that panics. `no_shape_of_answer_panics` guards it.
- Never turn on a feature of a shared crate that changes how it behaves, such as `preserve_order`: Cargo turns it on for the whole app.
- Keys ride in headers, never in an address, a log or `Debug`.
- No re-exports in `lib.rs`. Comments only where the reason is not obvious.

## Checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

The last one also compiles every Rust example in the README and the guide. Tests use a server on this machine. Requests to a real vendor cost money: ask first.
