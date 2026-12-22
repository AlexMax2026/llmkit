use llmkit::error::{ApiError, Error, ErrorKind};
use serde_json::{Value, json};
use std::time::Duration;

fn read(status: u16, headers: &[(&str, &str)], body: &str) -> ApiError {
    ApiError::from_http(status, headers, body)
}

#[test]
fn sorts_every_vendors_errors_by_what_to_do() {
    use ErrorKind::*;
    let anthropic = |kind: &str, message: &str| json!({ "type": "error", "error": { "type": kind, "message": message } });
    let openai = |kind: &str, code: Value| json!({ "error": { "message": "m", "type": kind, "param": null, "code": code } });
    let gemini = |code: u16, status: &str, details: Value| json!({ "error": { "code": code, "message": "m", "status": status, "details": details } });
    let bad_key = json!([{ "@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": "API_KEY_INVALID" }]);
    let cases = [
        (
            401,
            anthropic("authentication_error", "invalid x-api-key"),
            Auth,
            false,
        ),
        (
            400,
            anthropic(
                "invalid_request_error",
                "prompt is too long: 9 tokens > 8 maximum",
            ),
            ContextTooLong,
            false,
        ),
        (
            529,
            anthropic("overloaded_error", "Overloaded"),
            Overloaded,
            true,
        ),
        (
            404,
            anthropic("not_found_error", "model: x"),
            NotFound,
            false,
        ),
        (
            401,
            openai("invalid_request_error", json!("invalid_api_key")),
            Auth,
            false,
        ),
        (
            400,
            openai("invalid_request_error", json!("context_length_exceeded")),
            ContextTooLong,
            false,
        ),
        (
            429,
            openai("tokens", json!("rate_limit_exceeded")),
            RateLimited,
            true,
        ),
        (
            429,
            openai("insufficient_quota", json!("insufficient_quota")),
            Quota,
            false,
        ),
        (400, gemini(400, "INVALID_ARGUMENT", bad_key), Auth, false),
        (
            429,
            gemini(429, "RESOURCE_EXHAUSTED", json!([])),
            RateLimited,
            true,
        ),
        (503, gemini(503, "UNAVAILABLE", json!([])), Overloaded, true),
        // Its compatible endpoint wraps the same thing in a list.
        (
            403,
            json!([gemini(403, "PERMISSION_DENIED", json!([]))]),
            Permission,
            false,
        ),
        (
            400,
            json!({ "error": "model \"x\" not loaded" }),
            InvalidRequest,
            false,
        ),
        (402, json!({}), Quota, false),
        (408, json!({}), Timeout, true),
        (500, json!({}), Server, true),
    ];
    for (status, body, kind, retryable) in cases {
        let error = read(status, &[], &body.to_string());
        assert_eq!(
            (error.kind, error.is_retryable()),
            (kind, retryable),
            "{status} {body}"
        );
    }
}

#[test]
fn keeps_what_the_vendor_said() {
    let body = json!({
        "error": { "message": "Slow down.", "param": "input", "code": "slow_down" }, "request_id": "in-body",
    })
    .to_string();
    let error = read(
        429,
        &[("retry-after", "2"), ("x-request-id", "req_1")],
        &body,
    );
    assert_eq!(error.message, "Slow down.");
    assert_eq!(
        (error.param.as_deref(), error.code.as_deref()),
        (Some("input"), Some("slow_down"))
    );
    assert_eq!(error.request_id.as_deref(), Some("req_1"));
    assert_eq!(error.retry_after, Some(Duration::from_secs(2)));
    assert_eq!(error.body, body);
    assert_eq!(Error::Api(Box::new(error)).to_string(), "429: Slow down.");

    let error = read(
        500,
        &[
            ("retry-after-ms", "1500"),
            ("retry-after", "2"),
            ("x-should-retry", "false"),
        ],
        "",
    );
    assert_eq!(error.retry_after, Some(Duration::from_millis(1500)));
    assert!(!error.is_retryable(), "the vendor said no");

    let info = json!({ "error": { "code": 429, "message": "m", "status": "RESOURCE_EXHAUSTED", "details": [
        { "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "34.5s" },
    ]}});
    assert_eq!(
        read(429, &[], &info.to_string()).retry_after,
        Some(Duration::from_secs_f64(34.5))
    );

    let error = read(
        502,
        &[("retry-after", "Wed, 21 Oct 2026 07:28:00 GMT")],
        "upstream connect error",
    );
    assert_eq!(
        (error.message.as_str(), error.retry_after),
        ("upstream connect error", None)
    );
    assert!(error.supported.is_empty());
}

#[test]
fn never_prints_a_key() {
    use llmkit::endpoint::{Dialect, Endpoint};
    for dialect in [Dialect::Anthropic, Dialect::Responses, Dialect::Gemini] {
        let endpoint =
            Endpoint::server_root(dialect, "https://api.test", Some("sk-SECRET".to_owned()));
        let built = llmkit::protocol::build(&endpoint, &crate::ask("m"), true).unwrap();
        assert!(!built.http.url.contains("SECRET"));
        let printed = format!("{endpoint:?} {built:?}");
        assert!(!printed.contains("SECRET"), "{printed}");
    }
    let none = Endpoint::api_base(
        Dialect::ChatCompatible,
        "http://localhost:1234/v1/",
        Some(" ".to_owned()),
    );
    let http = llmkit::models::request(&none, None);
    assert_eq!(http.url, "http://localhost:1234/v1/models");
    assert!(
        http.headers.iter().all(|(name, _)| name != "authorization"),
        "an empty key is no key"
    );
}
