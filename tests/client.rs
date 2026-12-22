//! Both clients against a vendor on this machine.

#[path = "support/server.rs"]
mod server;

use llmkit::adjustment::Adjustment;
use llmkit::effort::Effort;
use llmkit::endpoint::{Dialect, Endpoint};
use llmkit::error::{Error, ErrorKind};
use llmkit::message::Message;
use llmkit::request::Request;
use llmkit::response::{Event, Stop};
use llmkit::{blocking, client};
use serde_json::{Value, json};
use server::{Reply, Server};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const NEVER: &dyn Fn() -> bool = &|| false;
const SOON: Duration = Duration::from_secs(5);

fn ask() -> Request {
    let mut request = Request::new("m");
    request.messages = vec![Message::user("hi")];
    request.max_tokens = Some(64);
    request
}

fn compatible(server: &Server) -> Endpoint {
    Endpoint::api_base(Dialect::ChatCompatible, &format!("{}/v1", server.url), None)
}

fn client() -> client::Client {
    client::Client::new(reqwest::Client::new())
}

fn blocking() -> blocking::Client {
    blocking::Client::new(reqwest::Client::builder()).unwrap()
}

fn delta(text: &str) -> String {
    format!(
        "data: {}\n\n",
        json!({ "choices": [{ "delta": { "content": text } }] })
    )
}

fn end() -> String {
    let finish = json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] });
    let usage = json!({ "choices": [], "usage": { "prompt_tokens": 7, "completion_tokens": 3 } });
    format!("data: {finish}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
}

fn whole(text: &str) -> Value {
    json!({
        "model": "m-1",
        "choices": [{ "message": { "content": text }, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 7, "completion_tokens": 3 },
    })
}

#[tokio::test]
async fn asks_and_answers() {
    let server = Server::start(|_, _, reply| {
        reply.json(200, "x-request-id: req_1\r\n", &whole("pong"));
    });
    let endpoint = Endpoint::server_root(Dialect::ChatCompatible, &server.url, Some("k".into()));
    let answer = client().complete(&endpoint, &ask()).await.unwrap();
    assert_eq!(
        (answer.text.as_str(), answer.model.as_str()),
        ("pong", "m-1")
    );
    assert_eq!(answer.request_id.as_deref(), Some("req_1"));
    let received = &server.received()[0];
    assert_eq!(
        (received.method.as_str(), received.path.as_str()),
        ("POST", "/v1/chat/completions")
    );
    assert_eq!(received.header("authorization"), Some("Bearer k"));
    assert_eq!(received.header("content-type"), Some("application/json"));
    assert_eq!(
        received.body["messages"],
        json!([{ "role": "user", "content": "hi" }])
    );
}

/// Each piece has to arrive while the server still holds the rest, and a character cut in two by
/// the network has to come out whole.
#[tokio::test]
async fn streams_as_the_words_come() {
    let (go, wait) = mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let server = Server::start(move |_, _, reply| {
        reply.stream("request-id: req_2\r\n");
        let bytes = delta("看图");
        let cut = bytes.find('图').unwrap() + 1;
        reply.send(delta("a").as_bytes());
        wait.lock().unwrap().recv().unwrap();
        reply.send(&bytes.as_bytes()[..cut]);
        wait.lock().unwrap().recv().unwrap();
        reply.send(&bytes.as_bytes()[cut..]);
        reply.send(end().as_bytes());
    });
    let mut stream = client().stream(&compatible(&server), &ask()).await.unwrap();
    assert_eq!(stream.next().await, Some(Ok(Event::Text("a".to_owned()))));
    go.send(()).unwrap();
    // Giving up on a wait loses nothing.
    let early = tokio::time::timeout(Duration::from_millis(100), stream.next()).await;
    assert!(early.is_err(), "half a character is no event: {early:?}");
    go.send(()).unwrap();
    assert_eq!(
        stream.next().await,
        Some(Ok(Event::Text("看图".to_owned())))
    );
    let Some(Ok(Event::Done(answer))) = stream.next().await else {
        panic!("no end");
    };
    assert_eq!((answer.text.as_str(), &answer.stop), ("a看图", &Stop::End));
    assert_eq!(answer.usage.unwrap().total(), 10);
    assert_eq!(answer.request_id.as_deref(), Some("req_2"));
    assert_eq!(stream.next().await, None);
}

/// A server that says a little, then nothing, and reports whether the client hung up.
fn silent_server(before: &'static [&'static str], head: bool) -> (Server, mpsc::Receiver<bool>) {
    let (tell, told) = mpsc::channel();
    let server = Server::start(move |_, _, reply| {
        if head {
            reply.stream("");
        }
        for text in before {
            reply.send(delta(text).as_bytes());
        }
        tell.send(reply.sees_hang_up(SOON)).unwrap();
    });
    (server, told)
}

#[tokio::test]
async fn dropping_a_stream_hangs_up() {
    let (server, told) = silent_server(&["a"], true);
    let mut stream = client().stream(&compatible(&server), &ask()).await.unwrap();
    assert_eq!(stream.next().await, Some(Ok(Event::Text("a".to_owned()))));
    drop(stream);
    let hung_up = tokio::task::spawn_blocking(move || told.recv().unwrap());
    assert!(hung_up.await.unwrap(), "the vendor kept writing to nobody");
}

/// Fails the lookup with the given error, or never answers it.
struct StubDns(std::sync::Mutex<Option<std::io::Error>>);

impl reqwest::dns::Resolve for StubDns {
    fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let failure = self.0.lock().unwrap().take();
        Box::pin(async move {
            match failure {
                Some(error) => Err(error.into()),
                None => std::future::pending().await,
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn tells_a_limit_on_connecting_from_the_system_giving_up() {
    use std::io::{Error as Io, ErrorKind};
    let elapsed = tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
        .await
        .unwrap_err();
    let cases = [
        ("the client's limit", None, true),
        (
            "the connector's own timer",
            Some(Io::new(ErrorKind::TimedOut, elapsed)),
            true,
        ),
        ("the system", Some(ErrorKind::TimedOut.into()), false),
    ];
    for (label, failure, limit) in cases {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(SOON)
            .dns_resolver(std::sync::Arc::new(StubDns(std::sync::Mutex::new(failure))))
            .build()
            .unwrap();
        let endpoint = Endpoint::server_root(Dialect::ChatCompatible, "http://llm.invalid", None);
        let error = client::Client::new(http)
            .complete(&endpoint, &ask())
            .await
            .unwrap_err();
        let named = matches!(
            error,
            Error::Timeout {
                connecting: true,
                ..
            }
        );
        assert_eq!(named, limit, "{label}: {error:?}");
        assert!(
            limit || matches!(error, Error::Unreachable { .. }),
            "{label}: {error:?}"
        );
    }
}

#[test]
fn stopping_a_blocking_call_hangs_up_at_once() {
    let client = blocking();
    for (label, head) in [
        ("before the answer began", false),
        ("during the answer", true),
    ] {
        let (server, told) = silent_server(if head { &["a"] } else { &[] }, head);
        let endpoint = compatible(&server);
        let start = Instant::now();
        let stop = || start.elapsed() > Duration::from_millis(200);
        let result = client
            .stream(&endpoint, &ask(), &stop)
            .and_then(|mut stream| {
                assert_eq!(
                    stream.next(&stop),
                    Some(Ok(Event::Text("a".to_owned()))),
                    "{label}"
                );
                stream.next(&stop).unwrap()
            });
        assert_eq!(result, Err(Error::Cancelled), "{label}");
        let took = start.elapsed();
        assert!(took < Duration::from_secs(1), "{label}: took {took:?}");
        assert!(
            told.recv().unwrap(),
            "{label}: the vendor kept writing to nobody"
        );
    }
}

#[test]
fn a_blocking_stream_reads_to_the_end() {
    let server = Server::start(|_, _, reply| {
        reply.stream("");
        reply.send(delta("po").as_bytes());
        reply.send(delta("ng").as_bytes());
        reply.send(end().as_bytes());
    });
    let client = blocking();
    let mut stream = client.stream(&compatible(&server), &ask(), NEVER).unwrap();
    let mut text = String::new();
    let mut answers = Vec::new();
    while let Some(event) = stream.next(NEVER) {
        match event.unwrap() {
            Event::Text(piece) => text.push_str(&piece),
            Event::Done(answer) => answers.push(answer),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!((text.as_str(), answers.len()), ("pong", 1));
    assert_eq!(answers[0].text, "pong");
}

#[tokio::test]
async fn sends_again_once_when_the_refusal_says_what_is_taken() {
    let refuse = |reply: &mut Reply, name: &str| {
        let message = format!("`{name}` is deprecated for this model.");
        reply.json(
            400,
            "",
            &json!({ "error": { "type": "invalid_request_error", "message": message } }),
        );
    };
    let server = Server::start(move |number, _, reply| match number {
        0 | 2 => refuse(reply, "temperature"),
        1 => {
            reply.stream("");
            reply.send((delta("ok") + &end()).as_bytes());
        }
        _ => refuse(reply, "top_p"),
    });
    let mut request = ask();
    request.temperature = Some(0.2);
    request.top_p = Some(0.9);
    let stream = client()
        .stream(&compatible(&server), &request)
        .await
        .unwrap();
    let answer = stream.finish().await.unwrap();
    assert_eq!(answer.text, "ok");
    assert!(matches!(
        answer.adjustments.as_slice(),
        [Adjustment::Dropped { .. }]
    ));
    let received = server.received();
    assert_eq!(received.len(), 2);
    assert_eq!(received[0].body["temperature"], json!(0.2));
    assert!(received[1].body.get("temperature").is_none());

    // A second refusal is the app's to see.
    let error = client()
        .complete(&compatible(&server), &request)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("top_p"), "{error}");
    assert_eq!(server.received().len(), 4);

    // An app that sends the next request itself sees the first one.
    let error = client()
        .sending_once()
        .complete(&compatible(&server), &request)
        .await
        .unwrap_err();
    assert!(request.corrected(&error).is_some(), "{error}");
    assert_eq!(server.received().len(), 5);
}

#[tokio::test]
async fn tells_failures_apart() {
    type Answer = fn(&mut Reply);
    type Check = fn(&Error) -> bool;
    let cases: [(&str, Answer, Check); 7] = [
        (
            "refused",
            |reply| {
                reply.json(
                    401,
                    "request-id: req_3\r\n",
                    &json!({ "error": { "message": "bad key" } }),
                )
            },
            |error| match error {
                Error::Api(error) => {
                    (error.kind, error.request_id.as_deref()) == (ErrorKind::Auth, Some("req_3"))
                }
                _ => false,
            },
        ),
        (
            "no answer in time",
            |reply| {
                reply.sees_hang_up(SOON);
            },
            |error| matches!(error, Error::Timeout { .. }),
        ),
        (
            "silence during the answer",
            |reply| {
                reply.stream("");
                reply.sees_hang_up(SOON);
            },
            |error| matches!(error, Error::Timeout { .. }),
        ),
        (
            "closed without an answer",
            |_| {},
            |error| matches!(error, Error::Unreachable { .. }),
        ),
        (
            "cut off by the network",
            |reply| {
                reply.stream("content-length: 9999\r\n");
                reply.send(delta("a").as_bytes());
            },
            |error| matches!(error, Error::Interrupted { .. }),
        ),
        (
            "a web page",
            |reply| reply.whole(200, "text/html; charset=utf-8", "", "<html>"),
            |error| error.to_string().contains("web page"),
        ),
        (
            "a failure with a 200",
            |reply| reply.json(200, "", &json!({ "error": { "message": "no such model" } })),
            |error| matches!(error, Error::Api(_)),
        ),
    ];
    for (label, answer, expected) in cases {
        let server = Server::start(move |_, _, reply| answer(reply));
        let mut request = ask();
        request.timeout = Some(Duration::from_millis(400));
        let result = match client().stream(&compatible(&server), &request).await {
            Ok(stream) => stream.finish().await,
            Err(error) => Err(error),
        };
        let error = result.expect_err(label);
        assert!(expected(&error), "{label}: {error:?}");
    }
    let nobody = Endpoint::api_base(Dialect::ChatCompatible, "http://127.0.0.1:9/v1", None);
    let error = client().complete(&nobody, &ask()).await.unwrap_err();
    assert!(matches!(error, Error::Unreachable { .. }), "{error:?}");
    let nonsense = Endpoint::api_base(Dialect::ChatCompatible, "not an address", None);
    let error = client().complete(&nonsense, &ask()).await.unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error:?}");
}

/// Some servers ignore `stream` and send the whole answer.
#[tokio::test]
async fn takes_a_whole_answer_for_a_stream() {
    let server = Server::start(|_, _, reply| reply.json(200, "", &whole("<think>hm</think>pong")));
    let mut stream = client().stream(&compatible(&server), &ask()).await.unwrap();
    assert_eq!(
        stream.next().await,
        Some(Ok(Event::Thinking("hm".to_owned())))
    );
    assert_eq!(
        stream.next().await,
        Some(Ok(Event::Text("pong".to_owned())))
    );
    assert!(matches!(stream.next().await, Some(Ok(Event::Done(_)))));
    assert_eq!(stream.next().await, None);
}

#[test]
fn lists_every_page_and_tests_a_connection() {
    let server = Server::start(|_, request, reply| match request.path.as_str() {
        "/v1/models?limit=1000" => {
            reply.json(
                200,
                "",
                &json!({ "data": [{ "id": "a" }], "has_more": true, "last_id": "a" }),
            );
        }
        "/v1/models?limit=1000&after_id=a" => {
            reply.json(
                200,
                "",
                &json!({ "data": [{ "id": "b" }], "has_more": false, "last_id": "b" }),
            );
        }
        _ => {
            let text = if request.body["model"] == "mute" {
                ""
            } else {
                "pong"
            };
            reply.json(
                200,
                "",
                &json!({
                    "content": [{ "type": "text", "text": text }], "stop_reason": "end_turn",
                    "usage": { "input_tokens": 1, "output_tokens": 1 },
                }),
            );
        }
    });
    let client = blocking();
    let endpoint = Endpoint::server_root(Dialect::Anthropic, &server.url, Some("k".into()));
    let ids: Vec<String> = client
        .models(&endpoint, NEVER)
        .unwrap()
        .into_iter()
        .map(|model| model.id)
        .collect();
    assert_eq!(ids, ["a", "b"]);
    assert_eq!(client.test(&endpoint, "m", NEVER).unwrap().text, "pong");
    let error = client.test(&endpoint, "mute", NEVER).unwrap_err();
    assert!(error.to_string().contains("no text"), "{error}");
    assert_eq!(client.models(&endpoint, &|| true), Err(Error::Cancelled));
}

#[tokio::test]
async fn an_effort_the_model_lacks_is_mapped_from_its_own_words() {
    let server =
        Server::start(|number, _, reply| {
            if number == 0 {
                reply.json(400, "", &json!({ "error": {
                "message": "Unsupported value: 'minimal'. Supported values are: 'none', 'low'.",
                "param": "reasoning_effort", "code": "unsupported_value",
            }}));
            } else {
                reply.json(200, "", &whole("ok"));
            }
        });
    let mut request = ask();
    request.effort = Some(Effort::Minimal);
    let answer = client()
        .complete(&compatible(&server), &request)
        .await
        .unwrap();
    assert_eq!(
        answer.adjustments[0].to_string(),
        "effort minimal sent as none"
    );
    assert_eq!(server.received()[1].body["reasoning_effort"], json!("none"));
}
