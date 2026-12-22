use crate::{ask, body, done, invalid, sse, stream};
use llmkit::effort::Effort;
use llmkit::endpoint::{Dialect::Gemini, Endpoint};
use llmkit::error::Error;
use llmkit::protocol::{build, parse};
use llmkit::request::{Schema, ServiceTier};
use llmkit::response::{Citation, Event, Stop};
use llmkit::usage::Usage;
use serde_json::{Value, json};

fn chunk(parts: Value) -> Value {
    json!({ "candidates": [{ "content": { "role": "model", "parts": parts } }], "modelVersion": "gemini-test-001" })
}

fn finish(reason: &str) -> Value {
    json!({ "candidates": [{ "finishReason": reason }] })
}

#[test]
fn writes_a_question() {
    let mut request = ask("models/gemini-test");
    request.temperature = Some(0.0);
    request.top_p = Some(0.9);
    request.top_k = Some(40);
    request.effort = Some(Effort::High);
    request.show_thinking = true;
    request.web_search = true;
    let schema = json!({ "type": "object", "additionalProperties": false });
    request.schema = Some(Schema {
        name: "probe".to_owned(),
        schema: schema.clone().into(),
    });
    assert_eq!(
        body(Gemini, &request, false),
        json!({
            "systemInstruction": { "parts": [{ "text": "s" }] },
            "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }],
            "generationConfig": {
                "maxOutputTokens": 64,
                "temperature": 0.0,
                "topP": 0.9,
                "topK": 40,
                "responseMimeType": "application/json",
                "responseJsonSchema": schema,
                "thinkingConfig": { "thinkingLevel": "HIGH", "includeThoughts": true },
            },
            "tools": [{ "google_search": {} }],
        })
    );

    let endpoint = Endpoint::server_root(Gemini, "https://api.test", Some("AIzaFAKE".to_owned()));
    for (model, stream, path) in [
        ("models/gemini-test", false, "gemini-test:generateContent"),
        (
            "gemini-test",
            true,
            "gemini-test:streamGenerateContent?alt=sse",
        ),
        // An id cannot reach another address.
        ("../x?y", false, "..%2Fx%3Fy:generateContent"),
    ] {
        let http = build(&endpoint, &ask(model), stream).unwrap().http;
        assert_eq!(http.url, format!("https://api.test/v1beta/models/{path}"));
        assert!(
            http.headers
                .contains(&("x-goog-api-key".to_owned(), "AIzaFAKE".to_owned()))
        );
    }

    for (what, effort, tier) in [
        ("effort none", Some(Effort::None), None),
        ("effort max", Some(Effort::Max), None),
        ("service tier", None, Some(ServiceTier::Flex)),
    ] {
        let mut request = ask("gemini-test");
        (request.effort, request.service_tier) = (effort, tier);
        assert!(invalid(Gemini, &request).contains(what), "{what}");
    }
}

#[test]
fn reads_a_stream_of_parts() {
    let events = sse(&[
        chunk(json!([{ "text": "weigh", "thought": true }])),
        chunk(json!([{ "text": "ing", "thought": true }])),
        json!({
            "candidates": [{ "content": { "parts": [{ "text": "看" }] } }],
            "usageMetadata": { "promptTokenCount": 9, "candidatesTokenCount": 1, "thoughtsTokenCount": 4 },
        }),
        chunk(json!([{ "text": "图", "thoughtSignature": "sig" }])),
        json!({
            "candidates": [{ "finishReason": "STOP", "groundingMetadata": { "groundingChunks": [
                { "web": { "uri": "https://example.com/a", "title": "A" } }, { "maps": {} },
            ]}}],
            "usageMetadata": {
                "promptTokenCount": 9, "toolUsePromptTokenCount": 2, "cachedContentTokenCount": 8,
                "candidatesTokenCount": 3,
            },
        }),
    ]);
    let citation = Citation {
        url: "https://example.com/a".to_owned(),
        title: "A".to_owned(),
        span: None,
    };
    let (mut events, error) = stream(Gemini, &ask("gemini-test"), &events);
    assert_eq!(error, None);
    let Some(Event::Done(answer)) = events.pop() else {
        panic!("no end");
    };
    assert_eq!(
        events,
        [
            Event::Thinking("weigh".to_owned()),
            Event::Thinking("ing".to_owned()),
            Event::Text("看".to_owned()),
            Event::Text("图".to_owned()),
            Event::Citation(citation),
        ]
    );
    assert_eq!(
        (answer.text.as_str(), answer.thinking.as_str()),
        ("看图", "weighing")
    );
    assert_eq!(
        (answer.model.as_str(), &answer.stop),
        ("gemini-test-001", &Stop::End)
    );
    assert_eq!(
        answer.usage.unwrap(),
        Usage {
            input: 11,
            output: 7,
            thinking: Some(4),
            cache_read: 8,
            ..Usage::default()
        }
    );
    // A signature belongs to its own part.
    assert_eq!(
        answer.message.native.unwrap().content,
        json!([
            { "text": "weighing", "thought": true }, { "text": "看" }, { "text": "图", "thoughtSignature": "sig" },
        ])
    );
}

#[test]
fn says_why_an_answer_ended() {
    let refusal = |reason: &str| Stop::Refusal {
        category: Some(reason.to_owned()),
        explanation: None,
    };
    for (reply, stop) in [
        (finish("STOP"), Stop::End),
        (finish("MAX_TOKENS"), Stop::MaxTokens),
        (finish("SAFETY"), refusal("SAFETY")),
        (finish("RECITATION"), refusal("RECITATION")),
        (
            json!({ "promptFeedback": { "blockReason": "OTHER" } }),
            refusal("OTHER"),
        ),
        (
            finish("MALFORMED_FUNCTION_CALL"),
            Stop::Other {
                reason: "MALFORMED_FUNCTION_CALL".to_owned(),
            },
        ),
    ] {
        let whole = parse(Gemini, &ask("gemini-test"), &reply.to_string()).unwrap();
        let streamed = done(
            Gemini,
            &ask("gemini-test"),
            &sse(std::slice::from_ref(&reply)),
        );
        assert_eq!((&whole.stop, &streamed.stop), (&stop, &stop));
        assert_eq!(whole.usage, None, "not counted is not zero");
    }
}

#[test]
fn fails_a_broken_answer_instead_of_accepting_part_of_it() {
    let said = sse(&[chunk(json!([{ "text": "par" }]))]);
    let cases = [
        ("cut off", said.clone(), "before it was finished"),
        ("not JSON", format!("{said}data: oops\n\n"), "broken JSON"),
        (
            "error in the stream",
            format!(
                "{said}{}",
                sse(&[
                    json!({ "error": { "code": 503, "status": "UNAVAILABLE", "message": "busy" } })
                ])
            ),
            "busy",
        ),
    ];
    for (label, body, wanted) in cases {
        let (events, error) = stream(Gemini, &ask("gemini-test"), &body);
        assert_eq!(events, [Event::Text("par".to_owned())], "{label}");
        let error = error.expect(label).to_string();
        assert!(error.contains(wanted), "{label}: {error}");
    }
    assert_eq!(
        parse(Gemini, &ask("gemini-test"), "{}"),
        Err(Error::Truncated)
    );
}
