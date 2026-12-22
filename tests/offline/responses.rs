use crate::{ask, body, done, invalid, sse, stream};
use llmkit::effort::Effort;
use llmkit::endpoint::Dialect::Responses;
use llmkit::error::Error;
use llmkit::protocol::parse;
use llmkit::request::{Schema, ServiceTier};
use llmkit::response::{Citation, Event, Stop};
use llmkit::usage::Usage;
use serde_json::{Value, json};

fn usage() -> Value {
    json!({
        "input_tokens": 11,
        "input_tokens_details": {
            "cached_tokens": 3,
            "cache_write_tokens": 6,
            "cache_write_tokens_details": { "ttl_30m_tokens": 4, "ttl_12h_tokens": 2 },
        },
        "output_tokens": 5,
        "output_tokens_details": { "reasoning_tokens": 2 },
    })
}

fn delta(index: u64, text: &str) -> Value {
    json!({ "type": "response.output_text.delta", "output_index": index, "delta": text })
}

fn completed(response: &Value) -> Value {
    json!({ "type": "response.completed", "response": response })
}

#[test]
fn writes_a_question() {
    let schema = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    let mut request = ask("gpt-6.3-astra");
    request.effort = Some(Effort::Max);
    request.show_thinking = true;
    request.service_tier = Some(ServiceTier::Fast);
    request.web_search = true;
    request.schema = Some(Schema {
        name: "probe".to_owned(),
        schema: schema.clone().into(),
    });
    assert_eq!(
        body(Responses, &request, true),
        json!({
            "model": "gpt-6.3-astra",
            "input": [{ "role": "developer", "content": "s" }, { "role": "user", "content": "hi" }],
            "max_output_tokens": 64,
            "service_tier": "fast",
            "reasoning": { "effort": "max", "summary": "auto" },
            "text": { "format": { "type": "json_schema", "name": "probe", "schema": schema, "strict": true } },
            "tools": [{ "type": "web_search" }],
            "stream": true,
        })
    );

    let mut request = ask("gpt-4.1");
    request.temperature = Some(0.0);
    request.top_p = Some(0.9);
    assert_eq!(
        body(Responses, &request, false),
        json!({
            "model": "gpt-4.1",
            "input": [{ "role": "system", "content": "s" }, { "role": "user", "content": "hi" }],
            "max_output_tokens": 64,
            "temperature": 0.0,
            "top_p": 0.9,
        })
    );

    // Hardly any thinking leaves nothing to summarize.
    request.effort = Some(Effort::Minimal);
    request.show_thinking = true;
    assert_eq!(
        body(Responses, &request, false)["reasoning"],
        json!({ "effort": "minimal" })
    );

    request.top_k = Some(40);
    assert!(invalid(Responses, &request).contains("top_k"));
}

#[test]
fn takes_only_the_final_answer() {
    let response = json!({
        "model": "gpt-6.3-astra-2026-12-01",
        "status": "completed",
        "error": null,
        "service_tier": "default",
        "output": [
            { "type": "message", "phase": "commentary", "content": [{ "type": "output_text", "text": "checking" }] },
            { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "weighing" }] },
            { "type": "message", "phase": "final_answer", "content": [
                { "type": "output_text", "text": "{" }, { "type": "output_text", "text": "}" },
            ] },
        ],
        "usage": usage(),
    });
    let events = sse(&[
        json!({ "type": "response.output_item.added", "output_index": 0, "item": response["output"][0] }),
        delta(0, "checking"),
        json!({ "type": "response.reasoning_summary_text.delta", "output_index": 1, "delta": "weighing" }),
        delta(2, "{}"),
        completed(&response),
    ]);
    let whole = parse(Responses, &ask("gpt-6.3-astra"), &response.to_string()).unwrap();
    let (events, error) = stream(Responses, &ask("gpt-6.3-astra"), &events);
    assert_eq!(error, None);
    assert_eq!(
        events,
        [
            Event::Thinking("weighing".to_owned()),
            Event::Text("{}".to_owned()),
            Event::Done(Box::new(whole.clone())),
        ]
    );
    assert_eq!(
        (whole.text.as_str(), whole.thinking.as_str()),
        ("{}", "weighing")
    );
    assert_eq!(whole.model, "gpt-6.3-astra-2026-12-01");
    assert_eq!(whole.service_tier.as_deref(), Some("default"));
    assert_eq!(
        whole.usage.unwrap(),
        Usage {
            input: 11,
            output: 5,
            thinking: Some(2),
            cache_read: 3,
            cache_write_30m: 4,
            cache_write_12h: 2,
            ..Usage::default()
        }
    );
}

#[test]
fn says_why_an_answer_ended() {
    let cases = [
        (
            json!({ "status": "completed", "output": [
                { "type": "message", "content": [{ "type": "refusal", "refusal": "declined" }] },
            ]}),
            Stop::Refusal {
                category: None,
                explanation: Some("declined".to_owned()),
            },
        ),
        (
            json!({ "status": "incomplete", "incomplete_details": { "reason": "content_filter" } }),
            Stop::Refusal {
                category: Some("content_filter".to_owned()),
                explanation: None,
            },
        ),
        (
            json!({ "status": "incomplete", "incomplete_details": { "reason": "max_output_tokens" } }),
            Stop::MaxTokens,
        ),
        (
            json!({ "status": "incomplete", "incomplete_details": { "reason": "new" } }),
            Stop::Other {
                reason: "new".to_owned(),
            },
        ),
    ];
    for (mut response, stop) in cases {
        response["usage"] = usage();
        let kind = format!("response.{}", response["status"].as_str().unwrap());
        let whole = parse(Responses, &ask("gpt-test"), &response.to_string()).unwrap();
        let events = sse(&[json!({ "type": kind, "response": response })]);
        let streamed = done(Responses, &ask("gpt-test"), &events);
        assert_eq!((whole.stop, streamed.stop), (stop.clone(), stop));
        assert_eq!(streamed.usage.unwrap().total(), 16);
    }
    // The final object may leave out a refusal that was streamed.
    let events = sse(&[
        json!({ "type": "response.refusal.delta", "delta": "can" }),
        json!({ "type": "response.refusal.done", "refusal": "can't" }),
        completed(&json!({ "status": "completed", "usage": usage() })),
    ]);
    let stop = done(Responses, &ask("gpt-test"), &events).stop;
    assert_eq!(
        stop,
        Stop::Refusal {
            category: None,
            explanation: Some("can't".to_owned())
        }
    );
}

#[test]
fn passes_on_links_and_skips_other_annotations() {
    let link = json!({
        "type": "url_citation", "url": "https://example.com/a", "title": "A", "start_index": 3, "end_index": 9,
    });
    let events = sse(&[
        delta(0, "pong"),
        json!({ "type": "response.output_text.annotation.added", "annotation": { "type": "file_citation" } }),
        json!({ "type": "response.output_text.annotation.added", "annotation": link }),
        completed(
            &json!({ "status": "completed", "usage": usage(), "output": [
                { "type": "message", "content": [{ "type": "output_text", "text": "pong", "annotations": [link] }] },
            ]}),
        ),
    ]);
    let citation = Citation {
        url: "https://example.com/a".to_owned(),
        title: "A".to_owned(),
        span: Some((3, 9)),
    };
    let (events, _) = stream(Responses, &ask("gpt-test"), &events);
    assert_eq!(events[1], Event::Citation(citation.clone()));
    let Event::Done(answer) = &events[2] else {
        panic!("expected the end, got {:?}", events[2]);
    };
    assert_eq!(answer.citations, [citation]);
}

#[test]
fn fails_a_broken_answer_instead_of_accepting_part_of_it() {
    let end = |text: &str| {
        completed(
            &json!({ "status": "completed", "usage": usage(), "output": [
                { "type": "message", "content": [{ "type": "output_text", "text": text }] },
            ]}),
        )
    };
    let failed = json!({ "status": "failed", "error": { "code": "server_error", "message": "server failed" } });
    let cases = [
        (
            "not JSON",
            format!("{}data: oops\n\n", sse(&[delta(0, "pong")])),
            "broken JSON",
        ),
        (
            "cut off",
            sse(&[delta(0, "pong")]),
            "before it was finished",
        ),
        (
            "error event",
            sse(&[json!({ "type": "error", "message": "overloaded" })]),
            "overloaded",
        ),
        (
            "failed",
            sse(&[json!({ "type": "response.failed", "response": failed })]),
            "server failed",
        ),
        (
            "empty",
            sse(&[completed(
                &json!({ "status": "completed", "usage": usage() }),
            )]),
            "no answer",
        ),
        (
            "different text",
            sse(&[delta(0, "pong"), end("ping")]),
            "does not match",
        ),
        (
            "no usage",
            sse(&[completed(&json!({ "status": "completed" }))]),
            "token usage",
        ),
        (
            "wrong final event",
            sse(&[completed(
                &json!({ "status": "in_progress", "usage": usage() }),
            )]),
            "does not match",
        ),
    ];
    for (label, body, wanted) in cases {
        let (_, error) = stream(Responses, &ask("gpt-test"), &body);
        let error = error.expect(label).to_string();
        assert!(error.contains(wanted), "{label}: {error}");
    }
    let mut response = json!({ "status": "completed", "usage": usage() });
    response["usage"]["input_tokens"] = json!(8);
    let error = parse(Responses, &ask("gpt-test"), &response.to_string());
    assert!(
        matches!(error, Err(Error::Protocol { .. })),
        "more cached than sent: {error:?}"
    );
    // A failure can come with a 200.
    let error = parse(Responses, &ask("gpt-test"), &failed.to_string());
    assert!(matches!(error, Err(Error::Api(_))), "{error:?}");
}
