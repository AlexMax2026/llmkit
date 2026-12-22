//! The program from the outside, against a vendor on this machine.

#[path = "../../tests/support/server.rs"]
mod server;

use serde_json::{Value, json};
use server::{Reply, Server};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Ran {
    code: Option<i32>,
    out: String,
    err: String,
}

fn run(args: &[&str], envs: &[(&str, &str)]) -> Ran {
    let output = Command::new(env!("CARGO_BIN_EXE_llmkit"))
        .args(args)
        .env_clear()
        .envs(envs.iter().copied())
        .output()
        .expect("the program runs");
    Ran {
        code: output.status.code(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

fn events(reply: &mut Reply, events: &[Value]) {
    for event in events {
        reply.send(format!("data: {event}\n\n").as_bytes());
    }
}

fn start(input: u64) -> Value {
    json!({ "type": "message_start", "message": {
        "model": "claude-opus-5-6", "usage": { "input_tokens": input, "output_tokens": 1 },
    }})
}

fn text(text: &str) -> [Value; 2] {
    [
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
    ]
}

fn end(reason: &str) -> [Value; 2] {
    [
        json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": { "output_tokens": 500 } }),
        json!({ "type": "message_stop" }),
    ]
}

#[test]
fn a_chat_with_a_tool_shows_text_tokens_and_cost() {
    for blocking in [false, true] {
        let server = Server::start(|number, _, reply| {
            reply.stream("request-id: req_1\r\n");
            events(reply, &[start(1_000)]);
            if number == 0 {
                events(
                    reply,
                    &[
                        json!({ "type": "content_block_start", "index": 0, "content_block": {
                        "type": "tool_use", "id": "toolu_1", "name": "add", "input": {} } }),
                        json!({ "type": "content_block_delta", "index": 0, "delta": {
                        "type": "input_json_delta", "partial_json": "{\"a\":2,\"b\":3}" } }),
                    ],
                );
                events(reply, &end("tool_use"));
            } else {
                events(reply, &text("答案是 5"));
                events(reply, &end("end_turn"));
            }
        });
        let mut args = vec![
            "chat",
            "anthropic",
            "--base",
            &server.url,
            "--model",
            "claude-opus-5-6",
        ];
        args.extend(["--effort", "low", "--tool", "2+3?"]);
        if blocking {
            args.push("--blocking");
        }
        let ran = run(&args, &[("ANTHROPIC_API_KEY", "sk-test")]);
        assert_eq!(
            (ran.code, ran.out.trim()),
            (Some(0), "答案是 5"),
            "{}",
            ran.err
        );
        // 1000 in at $4 and 500 out at $20 per million.
        for wanted in [
            "add -> 5",
            "1000 in; 500 out",
            "cost:   $0.014000",
            "req_1",
            "finished",
        ] {
            assert!(
                ran.err.contains(wanted),
                "{wanted:?} is missing in {}",
                ran.err
            );
        }
        let received = server.received();
        assert_eq!(received.len(), 2);
        assert_eq!(received[0].header("x-api-key"), Some("sk-test"));
        assert_eq!(
            received[1].body["messages"][2]["content"][0],
            json!({
                "type": "tool_result", "tool_use_id": "toolu_1", "content": "5",
            })
        );
    }
}

#[test]
fn stopping_hangs_up_and_says_what_was_spent() {
    for blocking in [false, true] {
        let (tell, told) = mpsc::channel();
        let server = Server::start(move |_, _, reply| {
            reply.stream("");
            events(reply, &[start(1_000)]);
            events(reply, &text("one"));
            tell.send(reply.sees_hang_up(Duration::from_secs(5)))
                .unwrap();
        });
        let mut args = vec![
            "chat",
            "anthropic",
            "--base",
            &server.url,
            "--model",
            "claude-opus-5-6",
        ];
        args.extend(["--cancel-after", "500", "hi"]);
        if blocking {
            args.push("--blocking");
        }
        let start = Instant::now();
        let ran = run(&args, &[]);
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "took {:?}",
            start.elapsed()
        );
        assert_eq!(
            (ran.code, ran.out.as_str()),
            (Some(130), "one"),
            "{}",
            ran.err
        );
        assert!(
            ran.err.contains("stopped after 1000 input tokens"),
            "{}",
            ran.err
        );
        assert!(told.recv().unwrap(), "the vendor kept writing to nobody");
    }
}

#[test]
fn lists_tests_and_reports_failures() {
    let server = Server::start(|_, request, reply| match request.path.as_str() {
        "/v1/models" => reply.json(
            200,
            "",
            &json!({ "data": [{ "id": "qwen" }, { "id": "gpt-6.2-sol" }] }),
        ),
        _ if request.body["model"] == "qwen" => reply.json(
            200,
            "",
            &json!({
                "choices": [{ "message": { "content": "pong" }, "finish_reason": "stop" }],
            }),
        ),
        _ => reply.json(401, "", &json!({ "error": { "message": "bad key" } })),
    });
    let base = format!("{}/v1", server.url);
    let on = |command: &str, model: &str| {
        run(
            &[
                command,
                "compatible",
                "--base",
                &base,
                "--model",
                model,
                "hi",
            ],
            &[],
        )
    };
    let ran = on("models", "");
    assert_eq!(ran.out, "qwen\ngpt-6.2-sol  $2 / $10\n", "{}", ran.err);
    let ran = on("test", "qwen");
    assert_eq!(
        (ran.code, ran.out.as_str()),
        (Some(0), "pong\n"),
        "{}",
        ran.err
    );
    assert!(ran.err.contains("cost:   unknown"), "{}", ran.err);
    let ran = on("chat", "other");
    assert_eq!(ran.code, Some(1));
    assert!(ran.err.contains("error: 401: bad key"), "{}", ran.err);

    for (args, wanted) in [
        (
            vec!["chat", "compatible", "--model", "m", "hi"],
            "needs --base",
        ),
        (vec!["chat", "anthropic", "hi"], "no --model"),
        (vec!["chat", "nobody"], "unknown vendor"),
    ] {
        let ran = run(&args, &[]);
        assert_eq!(ran.code, Some(2));
        assert!(ran.err.contains(wanted), "{}", ran.err);
    }
}
