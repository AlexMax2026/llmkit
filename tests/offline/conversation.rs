//! Turns that are more than text: images, tools, and an answer going back to the model.

use crate::{ask, body, invalid};
use llmkit::effort::Effort;
use llmkit::endpoint::Dialect::{self, Anthropic, Chat, ChatCompatible, Gemini, Responses};
use llmkit::message::{Block, Image, Message, Role, ToolCall};
use llmkit::protocol::parse;
use llmkit::request::{Request, Tool, ToolChoice};
use llmkit::response::Stop;
use serde_json::{Value, json};

const ALL: [Dialect; 5] = [Anthropic, Responses, Chat, ChatCompatible, Gemini];

fn inline() -> Image {
    Image::Inline {
        media_type: "image/png".to_owned(),
        data: "AAAA".to_owned(),
    }
}

/// The part of the body that holds the conversation, without the system prompt.
fn turns(dialect: Dialect, messages: Vec<Message>) -> Value {
    let mut request = ask("m");
    request.system = None;
    request.messages = messages;
    let mut body = body(dialect, &request, false);
    let key = match dialect {
        Responses => "input",
        Gemini => "contents",
        _ => "messages",
    };
    body[key].take()
}

/// An answer that calls a tool, as each vendor writes it, with parts that have to go back.
fn call_reply(dialect: Dialect) -> Value {
    match dialect {
        Anthropic => json!({
            "content": [
                { "type": "thinking", "thinking": "hm", "signature": "sig" },
                { "type": "text", "text": "Looking." },
                { "type": "tool_use", "id": "a", "name": "look", "input": { "at": 1 } },
            ],
            "stop_reason": "tool_use",
            "usage": { "input_tokens": 1, "output_tokens": 1 },
        }),
        Responses => json!({
            "status": "completed",
            "output": [
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "enc" },
                { "type": "reasoning", "id": "rs_2", "summary": [] },
                { "type": "message", "id": "msg_1", "status": "completed", "role": "assistant",
                  "content": [{ "type": "output_text", "text": "Looking.", "annotations": [] }] },
                { "type": "function_call", "id": "fc_1", "status": "completed", "call_id": "a",
                  "name": "look", "arguments": "{\"at\":1}" },
            ],
            "usage": { "input_tokens": 1, "output_tokens": 1 },
        }),
        Chat | ChatCompatible => json!({
            "choices": [{ "finish_reason": "tool_calls", "message": {
                "content": "Looking.",
                "reasoning_content": "hm",
                "tool_calls": [{
                    "id": "a", "type": "function",
                    "function": { "name": "look", "arguments": "{\"at\":1}" },
                    "extra_content": { "google": { "thought_signature": "sig" } },
                }],
            }}],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1 },
        }),
        Gemini => json!({ "candidates": [{ "finishReason": "STOP", "content": { "parts": [
            { "text": "Looking." },
            { "functionCall": { "name": "look", "args": { "at": 1 } }, "thoughtSignature": "sig" },
        ]}}]}),
    }
}

#[test]
fn an_answer_goes_back_the_way_the_vendor_wrote_it() {
    let expected = |dialect: Dialect| match dialect {
        Anthropic => json!([
            { "role": "user", "content": "hi" },
            { "role": "assistant", "content": [
                { "type": "thinking", "thinking": "hm", "signature": "sig" },
                { "type": "text", "text": "Looking." },
                { "type": "tool_use", "id": "a", "name": "look", "input": { "at": 1 } },
            ]},
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "a", "content": "gone", "is_error": true },
            ]},
        ]),
        // Without ids, which only work while OpenAI keeps the first answer.
        Responses => json!([
            { "role": "user", "content": "hi" },
            { "type": "reasoning", "summary": [], "encrypted_content": "enc" },
            { "type": "message", "role": "assistant",
              "content": [{ "type": "output_text", "text": "Looking.", "annotations": [] }] },
            { "type": "function_call", "call_id": "a", "name": "look", "arguments": "{\"at\":1}" },
            { "type": "function_call_output", "call_id": "a", "output": "gone" },
        ]),
        Chat | ChatCompatible => json!([
            { "role": "user", "content": "hi" },
            { "role": "assistant", "content": "Looking.", "reasoning_content": "hm", "tool_calls": [{
                "id": "a", "type": "function",
                "function": { "name": "look", "arguments": "{\"at\":1}" },
                "extra_content": { "google": { "thought_signature": "sig" } },
            }]},
            { "role": "tool", "tool_call_id": "a", "content": "gone" },
        ]),
        Gemini => json!([
            { "role": "user", "parts": [{ "text": "hi" }] },
            { "role": "model", "parts": [
                { "text": "Looking." },
                { "functionCall": { "name": "look", "args": { "at": 1 } }, "thoughtSignature": "sig" },
            ]},
            { "role": "user", "parts": [
                { "functionResponse": { "name": "look", "response": { "error": "gone" } } },
            ]},
        ]),
    };
    for dialect in ALL {
        let answer = parse(dialect, &ask("m"), &call_reply(dialect).to_string()).unwrap();
        assert_eq!(answer.stop, Stop::ToolUse, "{dialect:?}");
        let call = &answer.tool_calls[0];
        assert_eq!(
            (call.name.as_str(), &call.input),
            ("look", &json!({ "at": 1 })),
            "{dialect:?}"
        );

        // A conversation has to survive being stored.
        let stored = serde_json::to_string(&answer.message).unwrap();
        let restored: Message = serde_json::from_str(&stored).unwrap();
        assert_eq!(restored, answer.message, "{dialect:?}");

        let results = Message::tool_results([call.failed("gone")]);
        let sent = turns(dialect, vec![Message::user("hi"), restored, results]);
        assert_eq!(sent, expected(dialect), "{dialect:?}");
    }
}

#[test]
fn an_answer_goes_to_another_vendor_in_neutral_terms() {
    let answer = parse(Anthropic, &ask("m"), &call_reply(Anthropic).to_string()).unwrap();
    for (dialect, expected) in [
        (
            Responses,
            json!([
                { "role": "assistant", "content": [{ "type": "output_text", "text": "Looking." }] },
                { "type": "function_call", "call_id": "a", "name": "look", "arguments": "{\"at\":1}" },
            ]),
        ),
        (
            Chat,
            json!([{ "role": "assistant", "content": "Looking.", "tool_calls": [{
                "id": "a", "type": "function", "function": { "name": "look", "arguments": "{\"at\":1}" },
            }]}]),
        ),
        (
            Gemini,
            json!([{ "role": "model", "parts": [
                { "text": "Looking." }, { "functionCall": { "name": "look", "args": { "at": 1 }, "id": "a" } },
            ]}]),
        ),
    ] {
        assert_eq!(
            turns(dialect, vec![answer.message.clone()]),
            expected,
            "{dialect:?}"
        );
    }
}

#[test]
fn an_answer_that_was_cut_off_goes_back_as_text_alone() {
    for (dialect, path, value) in [
        (Anthropic, "/stop_reason", json!("max_tokens")),
        (Chat, "/choices/0/finish_reason", json!("length")),
        (Gemini, "/candidates/0/finishReason", json!("MAX_TOKENS")),
    ] {
        let mut reply = call_reply(dialect);
        *reply.pointer_mut(path).unwrap() = value;
        let answer = parse(dialect, &ask("m"), &reply.to_string()).unwrap();
        assert_eq!(answer.stop, Stop::MaxTokens, "{dialect:?}");
        assert_eq!(answer.tool_calls, [], "{dialect:?}");
        assert_eq!(
            answer.message,
            Message::assistant("Looking."),
            "{dialect:?}"
        );
    }
    // A paused turn is the exception: it only goes on when it comes back whole.
    let mut reply = call_reply(Anthropic);
    reply["stop_reason"] = json!("pause_turn");
    let answer = parse(Anthropic, &ask("m"), &reply.to_string()).unwrap();
    assert_eq!(answer.message.native.unwrap().content, reply["content"]);
}

#[test]
fn images_ride_beside_text_and_in_results() {
    let look = Message::of(
        Role::User,
        vec![
            Block::Text {
                text: "what is this".to_owned(),
            },
            Block::Image(inline()),
        ],
    );
    let linked = Message::of(
        Role::User,
        vec![Block::Image(Image::Url {
            url: "https://example.com/a.png".to_owned(),
        })],
    );
    let call = ToolCall {
        id: "a".to_owned(),
        name: "look".to_owned(),
        input: json!({}),
    };
    let mut result = call.result("seen");
    result.images = vec![inline()];
    let result = Message::tool_results([result]);

    let base64 = json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } });
    let data_url = "data:image/png;base64,AAAA";
    let gemini = json!({ "inlineData": { "mimeType": "image/png", "data": "AAAA" } });
    let cases = [
        (
            Anthropic,
            &look,
            json!([{ "role": "user", "content": [{ "type": "text", "text": "what is this" }, base64] }]),
        ),
        (
            Anthropic,
            &linked,
            json!([{ "role": "user", "content": [
                { "type": "image", "source": { "type": "url", "url": "https://example.com/a.png" } },
            ]}]),
        ),
        (
            Anthropic,
            &result,
            json!([{ "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "a", "content": [{ "type": "text", "text": "seen" }, base64] },
            ]}]),
        ),
        (
            Responses,
            &look,
            json!([{ "role": "user", "content": [
                { "type": "input_text", "text": "what is this" }, { "type": "input_image", "image_url": data_url },
            ]}]),
        ),
        (
            Responses,
            &result,
            json!([{ "type": "function_call_output", "call_id": "a", "output": [
                { "type": "input_text", "text": "seen" }, { "type": "input_image", "image_url": data_url },
            ]}]),
        ),
        (
            Chat,
            &look,
            json!([{ "role": "user", "content": [
                { "type": "text", "text": "what is this" }, { "type": "image_url", "image_url": { "url": data_url } },
            ]}]),
        ),
        (
            Gemini,
            &look,
            json!([{ "role": "user", "parts": [{ "text": "what is this" }, gemini] }]),
        ),
        (
            Gemini,
            &result,
            json!([{ "role": "user", "parts": [{ "functionResponse": {
                "name": "look", "response": { "output": "seen" }, "id": "a", "parts": [gemini],
            }}]}]),
        ),
    ];
    for (dialect, message, expected) in cases {
        assert_eq!(
            turns(dialect, vec![message.clone()]),
            expected,
            "{dialect:?}"
        );
    }
    for (dialect, message) in [(Chat, result), (Gemini, linked)] {
        let mut request = ask("m");
        request.messages = vec![message];
        assert!(invalid(dialect, &request).contains("image"), "{dialect:?}");
    }
}

#[test]
fn offers_tools_and_says_which_to_use() {
    let parameters =
        json!({ "type": "object", "properties": { "at": { "type": "number", "minimum": 1 } } });
    let request = |choice: ToolChoice, strict: bool| {
        let mut request: Request = ask("m");
        request.effort = Some(Effort::Low);
        request.tool_choice = choice;
        request.tools = vec![Tool {
            name: "look".to_owned(),
            description: "Look.".to_owned(),
            parameters: parameters.clone().into(),
            strict,
        }];
        request
    };
    let stripped = json!({ "type": "object", "properties": { "at": { "type": "number" } } });
    let function = json!({ "name": "look", "description": "Look.", "parameters": parameters });
    let mut strict_function = function.clone();
    strict_function["strict"] = json!(true);
    let cases = [
        (
            Anthropic,
            false,
            json!([{ "name": "look", "description": "Look.", "input_schema": parameters }]),
        ),
        (
            Anthropic,
            true,
            json!([{ "name": "look", "description": "Look.", "input_schema": stripped, "strict": true }]),
        ),
        // Responses takes a missing `strict` for true.
        (
            Responses,
            false,
            json!([{ "type": "function", "name": "look", "description": "Look.", "parameters": parameters, "strict": false }]),
        ),
        (
            Chat,
            false,
            json!([{ "type": "function", "function": function }]),
        ),
        (
            Chat,
            true,
            json!([{ "type": "function", "function": strict_function }]),
        ),
        (
            Gemini,
            false,
            json!([{ "functionDeclarations": [
                { "name": "look", "description": "Look.", "parametersJsonSchema": parameters },
            ]}]),
        ),
    ];
    for (dialect, strict, expected) in cases {
        let body = body(dialect, &request(ToolChoice::Auto, strict), false);
        assert_eq!(body["tools"], expected, "{dialect:?} strict {strict}");
        assert!(
            body.get("tool_choice").or(body.get("toolConfig")).is_none(),
            "{dialect:?}"
        );
        let include = (dialect == Responses).then(|| json!(["reasoning.encrypted_content"]));
        assert_eq!(body.get("include"), include.as_ref(), "{dialect:?}");
    }

    let named = || ToolChoice::Named("look".to_owned());
    for (dialect, key, none, any, one) in [
        (
            Anthropic,
            "tool_choice",
            json!({ "type": "none" }),
            json!({ "type": "any" }),
            json!({ "type": "tool", "name": "look" }),
        ),
        (
            Responses,
            "tool_choice",
            json!("none"),
            json!("required"),
            json!({ "type": "function", "name": "look" }),
        ),
        (
            Chat,
            "tool_choice",
            json!("none"),
            json!("required"),
            json!({ "type": "function", "function": { "name": "look" } }),
        ),
        (
            Gemini,
            "toolConfig",
            json!({ "functionCallingConfig": { "mode": "NONE" } }),
            json!({ "functionCallingConfig": { "mode": "ANY" } }),
            json!({ "functionCallingConfig": { "mode": "ANY", "allowedFunctionNames": ["look"] } }),
        ),
    ] {
        for (choice, expected) in [
            (ToolChoice::None, none),
            (ToolChoice::Any, any),
            (named(), one),
        ] {
            let label = format!("{dialect:?} {choice:?}");
            assert_eq!(
                body(dialect, &request(choice, false), false)[key],
                expected,
                "{label}"
            );
        }
    }
}

#[test]
fn fields_this_crate_does_not_know_reach_the_vendor() {
    let mut request = ask("m");
    request.web_search = true;
    request.max_tokens = Some(64);
    let extra = json!({
        "tools": [{ "type": "code_interpreter" }],
        "text": { "verbosity": "low" },
        "max_output_tokens": 99,
        "prompt_cache_key": "k",
    });
    request.extra = extra.as_object().unwrap().clone();
    let body = body(Responses, &request, false);
    assert_eq!(
        body["tools"],
        json!([{ "type": "web_search" }, { "type": "code_interpreter" }])
    );
    assert_eq!(body["text"], json!({ "verbosity": "low" }));
    assert_eq!(
        (&body["max_output_tokens"], &body["prompt_cache_key"]),
        (&json!(99), &json!("k"))
    );
}

#[test]
fn arguments_that_are_not_json_are_kept_for_the_tool_to_refuse() {
    let mut reply = call_reply(Chat);
    reply["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] = json!("{at: 1");
    let answer = parse(Chat, &ask("m"), &reply.to_string()).unwrap();
    assert_eq!(answer.tool_calls[0].input, json!("{at: 1"));
    let neutral = Message::of(Role::Assistant, answer.message.content);
    let sent = turns(Chat, vec![neutral]);
    assert_eq!(
        sent[0]["tool_calls"][0]["function"]["arguments"],
        json!("{at: 1")
    );
}

/// Every body made by putting something of the wrong kind in one place of `value`.
fn broken(value: &Value) -> Vec<Value> {
    let wrong = [
        json!(null),
        json!([]),
        json!({}),
        json!("x"),
        json!(-1),
        json!([[]]),
        json!([{}]),
    ];
    let mut out: Vec<Value> = wrong.to_vec();
    let children: Vec<(String, Value)> = match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, child)| (key.clone(), child.clone()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(at, child)| (at.to_string(), child.clone()))
            .collect(),
        _ => return out,
    };
    for (key, child) in children {
        for replacement in broken(&child) {
            let mut copy = value.clone();
            *copy.pointer_mut(&format!("/{key}")).unwrap() = replacement;
            out.push(copy);
        }
    }
    out
}

/// A vendor's mistake may be an error, never a crash of the app.
#[test]
fn no_shape_of_answer_panics() {
    let mut tried = 0;
    for dialect in ALL {
        let mut reply = call_reply(dialect);
        let whole = parse(dialect, &ask("m"), &reply.to_string()).unwrap();
        assert_eq!(
            whole.raw, reply,
            "{dialect:?}: raw is the vendor's own object"
        );
        let events = match dialect {
            Anthropic => vec![
                json!({ "type": "message_start", "message": { "usage": { "input_tokens": 1 } } }),
                json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "a", "name": "look", "input": {} } }),
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{}" } }),
                json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 1 } }),
                json!({ "type": "message_stop" }),
            ],
            Responses => vec![json!({ "type": "response.completed", "response": reply })],
            Chat | ChatCompatible => {
                let words = reply["choices"][0]["message"].take();
                let mut last = reply.clone();
                last["choices"][0] = json!({ "delta": words, "finish_reason": "tool_calls" });
                vec![
                    json!({ "choices": [{ "delta": last["choices"][0]["delta"] }] }),
                    last,
                ]
            }
            Gemini => vec![reply.clone()],
        };
        assert!(
            crate::stream(dialect, &ask("m"), &crate::sse(&events))
                .1
                .is_none(),
            "{dialect:?}"
        );
        for body in broken(&call_reply(dialect)) {
            let _ = parse(dialect, &ask("m"), &body.to_string());
            tried += 1;
        }
        for at in 0..events.len() {
            for event in broken(&events[at]) {
                let mut events = events.clone();
                events[at] = event;
                crate::stream(dialect, &ask("m"), &crate::sse(&events));
                tried += 1;
            }
        }
    }
    assert!(tried > 1000, "only {tried} shapes tried");
}
