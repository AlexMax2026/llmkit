use crate::{ask, body, done, invalid, sse, stream};
use llmkit::effort::Effort;
use llmkit::endpoint::Dialect::{self, Chat, ChatCompatible};
use llmkit::protocol::parse;
use llmkit::request::{Schema, ServiceTier};
use llmkit::response::{Event, Stop};
use serde_json::{Value, json};

const END: &str = "data: [DONE]\n\n";

fn delta(delta: Value) -> Value {
    json!({ "choices": [{ "index": 0, "delta": delta }] })
}

fn finish(reason: &str) -> Value {
    json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] })
}

fn text(text: &str) -> Event {
    Event::Text(text.to_owned())
}

fn thinking(text: &str) -> Event {
    Event::Thinking(text.to_owned())
}

#[test]
fn writes_new_fields_for_openai_and_old_ones_for_the_rest() {
    let mut request = ask("local-model");
    assert_eq!(
        body(ChatCompatible, &request, false),
        json!({
            "model": "local-model",
            "messages": [{ "role": "system", "content": "s" }, { "role": "user", "content": "hi" }],
            "max_tokens": 64,
        })
    );
    assert_eq!(
        body(ChatCompatible, &request, true)["stream_options"],
        json!({ "include_usage": true })
    );
    request.stream_usage = false;
    assert!(
        body(ChatCompatible, &request, true)
            .get("stream_options")
            .is_none()
    );

    let mut request = ask("gpt-6.3-astra");
    request.effort = Some(Effort::Xhigh);
    request.service_tier = Some(ServiceTier::Fast);
    request.schema = Some(Schema {
        name: "probe".to_owned(),
        schema: json!({ "type": "object" }).into(),
    });
    assert_eq!(
        body(Chat, &request, true),
        json!({
            "model": "gpt-6.3-astra",
            "messages": [{ "role": "developer", "content": "s" }, { "role": "user", "content": "hi" }],
            "max_completion_tokens": 64,
            "reasoning_effort": "xhigh",
            "service_tier": "fast",
            "response_format": { "type": "json_schema", "json_schema": {
                "name": "probe", "schema": { "type": "object" }, "strict": true,
            }},
            "stream": true,
            "stream_options": { "include_usage": true },
        })
    );

    type Edit = fn(&mut llmkit::request::Request);
    let cases: [(&str, Edit); 3] = [
        ("web search", |r| r.web_search = true),
        ("top_k", |r| r.top_k = Some(4)),
        ("show thinking", |r| r.show_thinking = true),
    ];
    for (what, edit) in cases {
        let mut request = ask("gpt-test");
        edit(&mut request);
        assert!(invalid(Chat, &request).contains(what), "{what}");
    }
}

#[test]
fn reads_what_compatible_servers_send() {
    let usage = json!({ "choices": [], "usage": { "prompt_tokens": 7, "completion_tokens": 3 } });
    let cases = [
        (
            "thinking in its own field",
            sse(&[delta(json!({ "reasoning_content": "weighing" }))]),
            vec![thinking("weighing")],
            Stop::Unstated,
        ),
        (
            "the other name for it",
            sse(&[delta(json!({ "reasoning": "weighing" }))]),
            vec![thinking("weighing")],
            Stop::Unstated,
        ),
        (
            "both in one delta",
            sse(&[delta(json!({ "reasoning_content": "r", "content": "t" }))]),
            vec![thinking("r"), text("t")],
            Stop::Unstated,
        ),
        (
            "counts after the end",
            sse(&[
                delta(json!({ "role": "assistant", "content": "答" })),
                finish("stop"),
                usage,
            ]),
            vec![text("答")],
            Stop::End,
        ),
        (
            "a line that is not JSON",
            format!(
                "data: not json\n\n{}",
                sse(&[delta(json!({ "content": "b" }))])
            ),
            vec![text("b")],
            Stop::Unstated,
        ),
        (
            "a think tag cut into pieces",
            sse(&[
                "\n<thi",
                "nk>a </th",
                "ere> b</think",
                ">\n\n",
                " an",
                "swer <think>",
            ]
            .map(|t| delta(json!({ "content": t })))),
            vec![
                thinking("a "),
                thinking("</there> b"),
                text("an"),
                text("swer <think>"),
            ],
            Stop::Unstated,
        ),
        (
            "a think tag that never closes",
            sse(&["<think>on and", " on</"].map(|t| delta(json!({ "content": t })))),
            vec![thinking("on and"), thinking(" on"), thinking("</")],
            Stop::Unstated,
        ),
        (
            "text that only begins like a tag",
            sse(&["<", "b>bold"].map(|t| delta(json!({ "content": t })))),
            vec![text("<b>bold")],
            Stop::Unstated,
        ),
        (
            "text that ends as the start of a tag",
            sse(&[delta(json!({ "content": "<th" }))]),
            vec![text("<th")],
            Stop::Unstated,
        ),
    ];
    for (label, body, expected, stop) in cases {
        for body in [format!("{body}{END}"), body] {
            let (mut events, error) = stream(ChatCompatible, &ask("local-model"), &body);
            assert_eq!(error, None, "{label}");
            let Some(Event::Done(answer)) = events.pop() else {
                panic!("{label}: no end");
            };
            assert_eq!(events, expected, "{label}");
            assert_eq!(answer.stop, stop, "{label}");
            let counted = answer.usage.map(|usage| usage.total());
            assert_eq!(counted, (stop == Stop::End).then_some(10), "{label}");
        }
    }
    let whole = json!({ "choices": [{ "message": { "content": "<think>a</think>\nb" }, "finish_reason": "stop" }] });
    let answer = parse(ChatCompatible, &ask("local-model"), &whole.to_string()).unwrap();
    assert_eq!((answer.thinking.as_str(), answer.text.as_str()), ("a", "b"));
}

#[test]
fn takes_thinking_as_the_answer_only_when_a_schema_left_none() {
    let reply = |content: &str, finish: &str| {
        json!({ "choices": [{
            "message": { "content": content, "reasoning_content": "{\"ok\":true}" }, "finish_reason": finish,
        }]})
        .to_string()
    };
    for (schema, content, finish, expected) in [
        (true, "", "stop", "{\"ok\":true}"),
        (true, "{}", "stop", "{}"),
        (true, "", "length", ""),
        (false, "", "stop", ""),
    ] {
        let mut request = ask("local-model");
        request.schema = schema.then(|| Schema {
            name: "probe".to_owned(),
            schema: json!({ "type": "object" }).into(),
        });
        let answer = parse(ChatCompatible, &request, &reply(content, finish)).unwrap();
        assert_eq!(
            answer.text, expected,
            "schema {schema}, content {content:?}, {finish}"
        );
    }
}

#[test]
fn holds_openai_to_a_whole_answer() {
    let usage = json!({ "choices": [], "service_tier": "default", "usage": {
        "prompt_tokens": 100, "completion_tokens": 10, "prompt_tokens_details": { "cached_tokens": 80 },
    }});
    let said = delta(json!({ "content": "a" }));
    for (label, events, wanted) in [
        (
            "no finish reason",
            vec![said.clone(), usage.clone()],
            "before it was finished",
        ),
        ("no counts", vec![said, finish("stop")], "token usage"),
        (
            "no answer",
            vec![finish("stop"), usage.clone()],
            "no answer",
        ),
    ] {
        let (_, error) = stream(Chat, &ask("gpt-test"), &(sse(&events) + END));
        let error = error.expect(label).to_string();
        assert!(error.contains(wanted), "{label}: {error}");
    }

    let declined = [
        delta(json!({ "refusal": "declined" })),
        finish("stop"),
        usage,
    ];
    let answer = done(Chat, &ask("gpt-test"), &(sse(&declined) + END));
    assert_eq!(
        answer.stop,
        Stop::Refusal {
            category: None,
            explanation: Some("declined".to_owned())
        }
    );
    assert_eq!(answer.service_tier.as_deref(), Some("default"));
    let usage = answer.usage.unwrap();
    assert_eq!(
        (usage.input, usage.cache_read, usage.total()),
        (100, 80, 110)
    );
}

#[test]
fn puts_tool_calls_together_however_they_are_cut() {
    let calls = |calls: Value| delta(json!({ "tool_calls": calls }));
    let two = [
        ("a", "look", json!({ "at": "山" })),
        ("b", "now", json!({})),
    ];
    let cases: [(&str, Dialect, Vec<Value>); 4] = [
        (
            "by index, as OpenAI does",
            Chat,
            vec![
                calls(
                    json!([{ "index": 0, "id": "a", "type": "function", "function": { "name": "look", "arguments": "" } }]),
                ),
                calls(json!([{ "index": 0, "function": { "arguments": "{\"at\":" } }])),
                calls(
                    json!([{ "index": 1, "id": "b", "type": "function", "function": { "name": "now", "arguments": "{}" } }]),
                ),
                calls(json!([{ "index": 0, "function": { "arguments": "\"山\"}" } }])),
            ],
        ),
        (
            "whole, all under index 0",
            ChatCompatible,
            vec![calls(json!([
                { "index": 0, "id": "a", "function": { "name": "look", "arguments": "{\"at\":\"山\"}" } },
                { "index": 0, "id": "b", "function": { "name": "now", "arguments": "" } },
            ]))],
        ),
        (
            "without an index",
            ChatCompatible,
            vec![
                calls(
                    json!([{ "id": "a", "function": { "name": "look", "arguments": "{\"at\":" } }]),
                ),
                calls(
                    json!([{ "id": null, "function": { "name": null, "arguments": "\"山\"}" } }]),
                ),
                calls(json!([{ "id": "b", "function": { "name": "now" } }])),
            ],
        ),
        (
            "with the id repeated",
            ChatCompatible,
            vec![
                calls(
                    json!([{ "index": 0, "id": "a", "function": { "name": "look", "arguments": "{\"at\":" } }]),
                ),
                calls(json!([{ "index": 0, "id": "a", "function": { "arguments": "\"山\"}" } }])),
                calls(
                    json!([{ "index": 1, "id": "b", "function": { "name": "now", "arguments": "{}" } }]),
                ),
            ],
        ),
    ];
    for (label, dialect, mut events) in cases {
        events.push(finish("tool_calls"));
        events.push(
            json!({ "choices": [], "usage": { "prompt_tokens": 7, "completion_tokens": 3 } }),
        );
        let answer = done(dialect, &ask("m"), &(sse(&events) + END));
        let found: Vec<_> = answer
            .tool_calls
            .into_iter()
            .map(|call| (call.id, call.name, call.input))
            .collect();
        let expected: Vec<_> = two
            .iter()
            .map(|(id, name, input)| ((*id).to_owned(), (*name).to_owned(), input.clone()))
            .collect();
        assert_eq!(found, expected, "{label}");
        assert_eq!(answer.stop, Stop::ToolUse, "{label}");
    }
}
