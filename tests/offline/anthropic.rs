use crate::{ask, body, done, invalid, sse, stream, streamed_text};
use llmkit::adjustment::Adjustment;
use llmkit::effort::Effort;
use llmkit::endpoint::{Dialect::Anthropic, Endpoint};
use llmkit::error::{Error, ErrorKind};
use llmkit::protocol::{build, parse};
use llmkit::request::{CacheLife, Schema, ServiceTier};
use llmkit::response::{Event, Stop};
use llmkit::usage::Usage;
use serde_json::{Value, json};

fn schema(schema: Value) -> Option<Schema> {
    Some(Schema {
        name: "probe".to_owned(),
        schema: schema.into(),
    })
}

fn reply(text: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "usage": { "input_tokens": 5, "output_tokens": 3 },
        "stop_reason": "end_turn",
        "model": "claude-test",
    })
}

fn text_block(index: u64, text: &str) -> [Value; 3] {
    [
        json!({ "type": "content_block_start", "index": index, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": index, "delta": { "type": "text_delta", "text": text } }),
        json!({ "type": "content_block_stop", "index": index }),
    ]
}

fn message(blocks: &[Value], stop: &Value) -> String {
    let mut events = vec![json!({ "type": "message_start", "message": {
        "model": "claude-test", "role": "assistant", "content": [], "stop_reason": null,
        "usage": { "input_tokens": 5, "output_tokens": 1 },
    }})];
    events.extend_from_slice(blocks);
    events.push(json!({ "type": "message_delta", "delta": stop, "usage": { "output_tokens": 3 } }));
    events.push(json!({ "type": "message_stop" }));
    sse(&events)
}

#[test]
fn writes_a_question() {
    let mut request = ask("claude-test");
    request.cache_system = Some(CacheLife::OneHour);
    request.effort = Some(Effort::Low);
    request.show_thinking = true;
    request.service_tier = Some(ServiceTier::Fast);
    request.schema = schema(json!({ "type": "object" }));
    request.headers = vec![("anthropic-beta".to_owned(), "new-thing".to_owned())];
    let expected = json!({
        "model": "claude-test",
        "max_tokens": 64,
        "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral", "ttl": "1h" } }],
        "messages": [{ "role": "user", "content": "hi" }],
        "output_config": {
            "effort": "low",
            "format": { "type": "json_schema", "schema": { "type": "object" } },
        },
        "thinking": { "type": "adaptive", "display": "summarized" },
        "speed": "fast",
        "stream": true,
    });
    assert_eq!(body(Anthropic, &request, true), expected);

    let endpoint = Endpoint::server_root(Anthropic, "https://api.anthropic.com/", Some("k".into()));
    let http = build(&endpoint, &request, true).unwrap().http;
    assert_eq!(http.url, "https://api.anthropic.com/v1/messages");
    for (name, value) in [
        ("accept", "text/event-stream"),
        ("anthropic-version", "2026-10-21"),
        ("x-api-key", "k"),
        ("anthropic-beta", "new-thing"),
    ] {
        let header = (name.to_owned(), value.to_owned());
        assert!(http.headers.contains(&header), "{name}");
    }

    let plain = body(Anthropic, &ask("claude-test"), false);
    assert_eq!(plain["system"], json!([{ "type": "text", "text": "s" }]));
    for absent in ["output_config", "thinking", "speed", "stream"] {
        assert!(plain.get(absent).is_none(), "{absent} was not asked for");
    }
}

#[test]
fn refuses_what_it_cannot_say() {
    type Edit = fn(&mut llmkit::request::Request);
    let cases: [(&str, Edit); 7] = [
        ("temperature", |r| r.temperature = Some(0.0)),
        ("top_p", |r| r.top_p = Some(0.9)),
        ("top_k", |r| r.top_k = Some(40)),
        ("flex tier", |r| r.service_tier = Some(ServiceTier::Flex)),
        ("web search", |r| r.web_search = true),
        ("max_tokens", |r| r.max_tokens = None),
        ("no messages", |r| r.messages.clear()),
    ];
    for (what, edit) in cases {
        let mut request = ask("claude-test");
        edit(&mut request);
        let message = invalid(Anthropic, &request);
        assert!(message.contains(what), "{what}: {message}");
    }
}

#[test]
fn strips_schema_keywords_the_api_refuses() {
    let mut request = ask("claude-test");
    request.schema = schema(json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["short", "score", "pair", "tags"],
        "properties": {
            "short": { "type": "string", "minLength": 1, "maxLength": 8 },
            "score": { "type": ["integer", "null"], "minimum": 1, "maximum": 10 },
            "pair": { "type": "array", "items": { "$ref": "#/$defs/n" }, "minItems": 2, "maxItems": 2 },
            "tags": { "type": "array", "items": { "type": "string", "maxLength": 4 }, "minItems": 1 },
            // A property may be named like a keyword.
            "maximum": { "anyOf": [{ "type": "number", "multipleOf": 2 }, { "type": "null" }] },
        },
        "$defs": { "n": { "type": "number", "exclusiveMinimum": 0 } },
    }));
    let sent = &body(Anthropic, &request, false)["output_config"]["format"]["schema"];
    let expected = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["short", "score", "pair", "tags"],
        "properties": {
            "short": { "type": "string" },
            "score": { "type": ["integer", "null"] },
            "pair": { "type": "array", "items": { "$ref": "#/$defs/n" } },
            "tags": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
            "maximum": { "anyOf": [{ "type": "number" }, { "type": "null" }] },
        },
        "$defs": { "n": { "type": "number" } },
    });
    // As text, because the order of the properties is the order of the answer.
    assert_eq!(sent.to_string(), expected.to_string());
}

#[test]
fn sends_a_schema_over_the_limits_only_to_models_without_them() {
    let wide = |count: usize, union: bool| {
        let names: Vec<String> = (0..count).map(|at| format!("f{at}")).collect();
        let kind = if union {
            json!(["number", "null"])
        } else {
            json!("number")
        };
        let properties: serde_json::Map<String, Value> = names
            .iter()
            .map(|name| (name.clone(), json!({ "type": kind })))
            .collect();
        let required = if union { names } else { Vec::new() };
        json!({ "type": "object", "required": required, "properties": properties })
    };
    let endpoint = Endpoint::server_root(Anthropic, "https://api.test", None);
    for (count, union, fits) in [
        (16, true, true),
        (17, true, false),
        (24, false, true),
        (25, false, false),
    ] {
        for (model, limited) in [
            ("claude-opus-5-6", false),
            ("claude-sonnet-6", false),
            ("claude-sonnet-5-5-20260901", true),
            ("claude-opus-4-20250514", true),
            ("claude-test", true),
        ] {
            let label = format!(
                "{count} {} on {model}",
                if union { "unions" } else { "optional" }
            );
            let mut request = ask(model);
            request.schema = schema(wide(count, union));
            let built = build(&endpoint, &request, false).unwrap();
            let sent = built.http.body.unwrap().get("output_config").is_some();
            assert_eq!(sent, fits || !limited, "{label}");
            let reported = matches!(
                built.adjustments.as_slice(),
                [Adjustment::SchemaUnconstrained { .. }]
            );
            assert_eq!(reported, !sent, "{label}: reported");
        }
    }
}

#[test]
fn joins_prose_but_takes_only_the_last_block_as_json() {
    let blocks = [text_block(0, "first"), text_block(1, "{}")].concat();
    let streamed = message(&blocks, &json!({ "stop_reason": "end_turn" }));
    let mut whole = reply("first");
    whole["content"] = json!([
        { "type": "text", "text": "first" }, { "type": "thinking", "thinking": "" }, { "type": "text", "text": "{}" },
    ]);
    for (schema, expected) in [
        (None, "first{}"),
        (schema(json!({ "type": "object" })), "{}"),
    ] {
        let mut request = ask("claude-test");
        request.schema = schema;
        assert_eq!(
            parse(Anthropic, &request, &whole.to_string()).unwrap().text,
            expected
        );
        let (events, _) = stream(Anthropic, &request, &streamed);
        assert_eq!(streamed_text(&events), expected, "streamed");
        assert_eq!(done(Anthropic, &request, &streamed).text, expected);
    }
}

#[test]
fn says_why_an_answer_ended() {
    let refusal = |category: Option<&str>, explanation: Option<&str>| Stop::Refusal {
        category: category.map(str::to_owned),
        explanation: explanation.map(str::to_owned),
    };
    let cases = [
        (
            json!({ "stop_reason": "end_turn", "stop_details": null }),
            Stop::End,
        ),
        (
            json!({ "stop_reason": "stop_sequence" }),
            Stop::StopSequence,
        ),
        (json!({ "stop_reason": "pause_turn" }), Stop::Paused),
        (
            json!({ "stop_reason": "schema_enforcement_failed" }),
            Stop::SchemaFailed,
        ),
        (json!({ "stop_reason": "max_tokens" }), Stop::MaxTokens),
        (
            json!({ "stop_reason": "model_context_window_exceeded" }),
            Stop::ContextWindow,
        ),
        (
            json!({ "stop_reason": "refusal", "stop_details": {
                "type": "refusal", "category": "reasoning_extraction", "explanation": "because",
            }}),
            refusal(Some("reasoning_extraction"), Some("because")),
        ),
        (
            json!({ "stop_reason": "refusal", "stop_details": { "type": "refusal", "category": null } }),
            refusal(None, None),
        ),
        (json!({ "stop_reason": "refusal" }), refusal(None, None)),
        (
            json!({ "stop_reason": "new" }),
            Stop::Other {
                reason: "new".to_owned(),
            },
        ),
    ];
    for (end, expected) in cases {
        let mut whole = reply("{\"ok\":");
        whole
            .as_object_mut()
            .unwrap()
            .extend(end.as_object().unwrap().clone());
        let whole = parse(Anthropic, &ask("claude-test"), &whole.to_string()).unwrap();
        let streamed = done(
            Anthropic,
            &ask("claude-test"),
            &message(&text_block(0, "{\"ok\":"), &end),
        );
        for (answer, how) in [(whole, "whole"), (streamed, "streamed")] {
            assert_eq!(answer.stop, expected, "{how}, {end}");
            assert_eq!(
                answer.stop_reason.as_deref(),
                end["stop_reason"].as_str(),
                "{how}"
            );
            assert_eq!(answer.text, "{\"ok\":", "{how}, {end}");
            assert_eq!(answer.usage.unwrap().output, 3, "{how}, {end}");
        }
    }
}

#[test]
fn counts_cached_tokens_as_input() {
    let cases = [
        (
            "split by lifetime",
            json!({ "cache_creation_input_tokens": 70, "cache_creation": {
                "ephemeral_5m_input_tokens": 50, "ephemeral_1h_input_tokens": 20 } }),
            Some((380, 50, 20)),
        ),
        (
            "without a split",
            json!({ "cache_creation_input_tokens": 70 }),
            Some((380, 70, 0)),
        ),
        ("nothing written", json!({}), Some((310, 0, 0))),
        (
            "parts that miss the total",
            json!({ "cache_creation_input_tokens": 70, "cache_creation": {
                "ephemeral_5m_input_tokens": 50, "ephemeral_1h_input_tokens": 10 } }),
            None,
        ),
    ];
    for (label, written, expected) in cases {
        let mut whole = reply("ok");
        whole["usage"] = json!({
            "input_tokens": 10, "output_tokens": 9, "cache_read_input_tokens": 300,
            "output_tokens_details": { "thinking_tokens": 4 },
        });
        whole["usage"]
            .as_object_mut()
            .unwrap()
            .extend(written.as_object().unwrap().clone());
        let usage =
            parse(Anthropic, &ask("claude-test"), &whole.to_string()).map(|r| r.usage.unwrap());
        match expected {
            Some((input, short, long)) => assert_eq!(
                usage.unwrap(),
                Usage {
                    input,
                    output: 9,
                    thinking: Some(4),
                    cache_read: 300,
                    cache_write_5m: short,
                    cache_write_1h: long,
                    ..Usage::default()
                },
                "{label}"
            ),
            None => assert!(matches!(usage, Err(Error::Protocol { .. })), "{label}"),
        }
    }
}

#[test]
fn rebuilds_every_kind_of_block() {
    let start = |index: u64, block: Value| json!({ "type": "content_block_start", "index": index, "content_block": block });
    let delta = |index: u64, delta: Value| json!({ "type": "content_block_delta", "index": index, "delta": delta });
    let citation = json!({ "type": "web_search_result_location", "url": "https://example.com/a", "title": "A" });
    let blocks = [
        start(
            0,
            json!({ "type": "thinking", "thinking": "", "signature": "" }),
        ),
        delta(0, json!({ "type": "thinking_delta", "thinking": "weigh" })),
        delta(0, json!({ "type": "thinking_delta", "thinking": "ing" })),
        delta(0, json!({ "type": "signature_delta", "signature": "sig" })),
        start(1, json!({ "type": "text", "text": "" })),
        delta(1, json!({ "type": "text_delta", "text": "看图" })),
        delta(
            1,
            json!({ "type": "citations_delta", "citation": citation }),
        ),
        delta(1, json!({ "type": "from_the_future" })),
        json!({ "type": "ping" }),
        // No stop event, as with the strict tools of newer models.
        start(
            2,
            json!({ "type": "tool_use", "id": "toolu_1", "name": "look", "input": {} }),
        ),
        delta(2, json!({ "type": "input_json_delta", "partial_json": "" })),
        delta(
            2,
            json!({ "type": "input_json_delta", "partial_json": "{\"at\":" }),
        ),
        delta(
            2,
            json!({ "type": "input_json_delta", "partial_json": "\"山\"}" }),
        ),
        start(
            3,
            json!({ "type": "tool_use", "id": "toolu_2", "name": "now", "input": {} }),
        ),
    ];
    let body = message(&blocks, &json!({ "stop_reason": "tool_use" }));
    let (events, _) = stream(Anthropic, &ask("claude-test"), &body);
    let kinds: Vec<String> = events
        .iter()
        .map(|event| match event {
            Event::Text(text) => format!("text {text}"),
            Event::Thinking(text) => format!("thinking {text}"),
            Event::Citation(citation) => format!("citation {}", citation.url),
            Event::Done(_) => "done".to_owned(),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "thinking weigh",
            "thinking ing",
            "text 看图",
            "citation https://example.com/a",
            "done"
        ]
    );
    let answer = done(Anthropic, &ask("claude-test"), &body);
    assert_eq!(answer.thinking, "weighing");
    assert_eq!(answer.citations.len(), 1);
    let calls: Vec<_> = answer
        .tool_calls
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str(), &c.input))
        .collect();
    assert_eq!(
        calls,
        [
            ("toolu_1", "look", &json!({ "at": "山" })),
            ("toolu_2", "now", &json!({}))
        ]
    );
    assert_eq!(
        answer.message.native.unwrap().content,
        json!([
            { "type": "thinking", "thinking": "weighing", "signature": "sig" },
            { "type": "text", "text": "看图", "citations": [citation] },
            { "type": "tool_use", "id": "toolu_1", "name": "look", "input": { "at": "山" } },
            { "type": "tool_use", "id": "toolu_2", "name": "now", "input": {} },
        ])
    );
}

#[test]
fn fails_a_broken_answer_after_what_it_did_say() {
    let partial = message(&text_block(0, "par"), &json!({ "stop_reason": "end_turn" }));
    let events: Vec<&str> = partial.split_inclusive("\n\n").collect();
    // Without message_delta and message_stop.
    let cut = events[..events.len() - 2].concat();
    let busy =
        json!({ "type": "error", "error": { "type": "overloaded_error", "message": "busy" } });

    let (events, error) = stream(Anthropic, &ask("claude-test"), &cut);
    assert_eq!(
        (streamed_text(&events).as_str(), error),
        ("par", Some(Error::Truncated))
    );

    let (events, error) = stream(
        Anthropic,
        &ask("claude-test"),
        &format!("{cut}{}", sse(&[busy])),
    );
    assert_eq!(streamed_text(&events), "par");
    let Some(Error::Api(error)) = error else {
        panic!("expected the vendor's error, got {error:?}");
    };
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::Overloaded, "busy")
    );

    for (label, body, wanted) in [
        (
            "no stop reason",
            partial.replace("\"end_turn\"", "null"),
            "stop reason",
        ),
        ("not JSON", format!("{cut}data: oops\n\n"), "broken JSON"),
        (
            "no start",
            sse(&text_block(0, "x")[1..2]),
            "before its block",
        ),
    ] {
        let (_, error) = stream(Anthropic, &ask("claude-test"), &body);
        let error = error.expect(label).to_string();
        assert!(error.contains(wanted), "{label}: {error}");
    }
    let error = parse(Anthropic, &ask("claude-test"), r#"{"content":[]}"#).unwrap_err();
    assert!(error.to_string().contains("stop reason"), "{error}");
}

#[test]
fn a_server_that_does_not_count_leaves_the_usage_unknown() {
    let whole = json!({ "content": [{ "type": "text", "text": "hi" }], "stop_reason": "end_turn" });
    let answer = parse(Anthropic, &ask("local"), &whole.to_string()).unwrap();
    assert_eq!((answer.text.as_str(), answer.usage), ("hi", None));

    let end = json!({ "stop_reason": "end_turn" });
    let counted = message(&text_block(0, "hi"), &end);
    assert_eq!(
        done(Anthropic, &ask("local"), &counted)
            .usage
            .unwrap()
            .output,
        3
    );
    // message_start alone counts the first token or so, which is not the answer's count.
    let uncounted = counted.replace(r#","usage":{"output_tokens":3}"#, "");
    assert_ne!(uncounted, counted);
    assert_eq!(done(Anthropic, &ask("local"), &uncounted).usage, None);
}
