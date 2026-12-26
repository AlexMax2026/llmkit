//! Model lists and embeddings.

use llmkit::day::Day;
use llmkit::effort::Effort;
use llmkit::embed;
use llmkit::endpoint::Dialect::{self, Anthropic, Chat, Gemini, Responses};
use llmkit::endpoint::Endpoint;
use llmkit::error::Error;
use llmkit::models::{self, ModelInfo};
use serde_json::{Value, json};

fn endpoint(dialect: Dialect) -> Endpoint {
    Endpoint::server_root(dialect, "https://api.test", Some("k".to_owned()))
}

fn listed(dialect: Dialect, body: &Value) -> Vec<ModelInfo> {
    models::parse(dialect, &body.to_string()).unwrap().models
}

fn plain(id: &str) -> ModelInfo {
    ModelInfo {
        id: id.to_owned(),
        released: None,
        created: None,
        shutdown: None,
        structured_outputs: None,
        max_output_tokens: None,
        context_tokens: None,
        efforts: None,
    }
}

fn day(raw: &str) -> Option<Day> {
    Some(raw.parse().unwrap())
}

#[test]
fn reads_what_each_vendor_says_about_its_models() {
    let openai = json!({ "data": [
        { "id": "gpt-test", "created": 1_735_862_400 }, { "id": "" }, {},
        { "id": "gpt-test-mini", "created": 0 }, { "id": "bad-unit", "created": 1_735_862_400_000_i64 },
    ]});
    let made = ModelInfo {
        created: day("2025-01-03"),
        ..plain("gpt-test")
    };
    for dialect in [Chat, Responses] {
        assert_eq!(
            listed(dialect, &openai),
            [made.clone(), plain("gpt-test-mini"), plain("bad-unit")]
        );
    }

    let on = |on: bool| json!({ "supported": on });
    let anthropic = json!({ "data": [
        {
            "id": "claude-opus-4-6", "created_at": "2026-02-05T00:00:00Z",
            "max_tokens": 128_000, "max_input_tokens": 1_000_000,
            "capabilities": { "effort": {
                "supported": true, "low": on(true), "medium": on(true), "high": on(true),
                "xhigh": on(false), "max": on(true),
            }},
        },
        { "id": "claude-haiku-4-5-20251001", "max_tokens": 64_000,
          "capabilities": { "effort": { "supported": false, "low": on(false), "xhigh": null } } },
        { "id": "claude-unlisted", "created_at": "1970-01-01T00:00:00Z", "capabilities": null },
    ]});
    assert_eq!(
        listed(Anthropic, &anthropic),
        [
            ModelInfo {
                released: day("2026-02-05"),
                max_output_tokens: Some(128_000),
                context_tokens: Some(1_000_000),
                efforts: Some(vec![Effort::Low, Effort::Medium, Effort::High, Effort::Max]),
                ..plain("claude-opus-4-6")
            },
            ModelInfo {
                max_output_tokens: Some(64_000),
                efforts: Some(vec![]),
                ..plain("claude-haiku-4-5-20251001")
            },
            plain("claude-unlisted"),
        ]
    );

    let gemini = json!({ "models": [
        { "name": "models/gemini-test", "supportedGenerationMethods": ["generateContent", "countTokens"],
          "inputTokenLimit": 1_048_576, "outputTokenLimit": 65_536 },
        { "name": "models/text-embedding-test", "supportedGenerationMethods": ["embedContent"] },
        { "name": "models/gemini-unlimited", "supportedGenerationMethods": ["generateContent"] },
    ]});
    assert_eq!(
        listed(Gemini, &gemini),
        [
            ModelInfo {
                max_output_tokens: Some(65_536),
                context_tokens: Some(1_048_576),
                ..plain("gemini-test")
            },
            plain("gemini-unlimited"),
        ]
    );
    for dialect in [Anthropic, Chat, Gemini] {
        let answer = models::parse(dialect, r#"{"hello":1}"#);
        assert!(
            matches!(answer, Err(Error::Protocol { .. })),
            "{dialect:?}: {answer:?}"
        );
    }
}

#[test]
fn asks_for_the_next_page() {
    for (dialect, body, first, second) in [
        (
            Anthropic,
            json!({ "data": [], "has_more": true, "last_id": "m9" }),
            "/v1/models?limit=1000",
            "&after_id=m9",
        ),
        (
            Gemini,
            json!({ "models": [], "nextPageToken": "t9" }),
            "/v1beta/models?pageSize=1000",
            "&pageToken=t9",
        ),
    ] {
        let next = models::parse(dialect, &body.to_string()).unwrap().next;
        let url = |after| models::request(&endpoint(dialect), after).url;
        assert_eq!(url(None), format!("https://api.test{first}"));
        assert_eq!(
            url(next.as_deref()),
            format!("https://api.test{first}{second}")
        );
    }
    let last = json!({ "data": [], "has_more": false, "last_id": "m9" });
    assert_eq!(
        models::parse(Anthropic, &last.to_string()).unwrap().next,
        None
    );
}

#[test]
fn asks_about_one_model() {
    for (dialect, model, url) in [
        (Anthropic, "m-1", "https://api.test/v1/models/m-1"),
        (Chat, "org/m", "https://api.test/v1/models/org%2Fm"),
        (Gemini, "models/m", "https://api.test/v1beta/models/m"),
    ] {
        let request = models::request_one(&endpoint(dialect), model);
        assert_eq!(
            (request.url.as_str(), request.body),
            (url, None),
            "{dialect:?}"
        );
    }
}

#[test]
fn embeds_texts_in_order() {
    let request = embed::request(&endpoint(Chat), "e", &["a", "b"]).unwrap();
    assert_eq!(request.url, "https://api.test/v1/embeddings");
    assert_eq!(
        request.body,
        Some(json!({ "model": "e", "input": ["a", "b"] }).into())
    );
    let request = embed::request(&endpoint(Gemini), "models/e", &["a"]).unwrap();
    assert_eq!(
        request.url,
        "https://api.test/v1beta/models/e:batchEmbedContents"
    );
    assert_eq!(
        request.body,
        Some(
            json!({ "requests": [{ "model": "models/e", "content": { "parts": [{ "text": "a" }] } }] })
                .into()
        )
    );
    assert!(matches!(
        embed::request(&endpoint(Anthropic), "e", &["a"]),
        Err(Error::Invalid(_))
    ));

    let openai = |vectors: Value| json!({ "data": vectors, "model": "e-1", "usage": { "prompt_tokens": 4 } });
    let good = openai(json!([{ "embedding": [0.5, 1] }, { "embedding": [0, -1] }]));
    let found = embed::parse(Chat, "e", 2, &good.to_string()).unwrap();
    assert_eq!(found.vectors, [[0.5, 1.0], [0.0, -1.0]]);
    assert_eq!((found.model.as_str(), found.input_tokens), ("e-1", Some(4)));
    let gemini = json!({ "embeddings": [{ "values": [0.5] }] });
    let found = embed::parse(Gemini, "e", 1, &gemini.to_string()).unwrap();
    assert_eq!((found.model.as_str(), found.input_tokens), ("e", None));

    for (label, vectors) in [
        ("one missing", json!([{ "embedding": [1] }])),
        (
            "one empty",
            json!([{ "embedding": [1] }, { "embedding": [] }]),
        ),
        (
            "uneven",
            json!([{ "embedding": [1] }, { "embedding": [1, 2] }]),
        ),
        (
            "not a number",
            json!([{ "embedding": [1, 2] }, { "embedding": [1, "2"] }]),
        ),
    ] {
        let found = embed::parse(Chat, "e", 2, &openai(vectors).to_string());
        assert!(
            matches!(found, Err(Error::Protocol { .. })),
            "{label}: {found:?}"
        );
    }
}

#[test]
fn openai_listing_follows_encoded_cursors_and_rejects_incomplete_or_cyclic_pages() {
    let body = json!({"data":[{"id":"gpt-5.4-mini","shutdown_date":"2027-01-14"}],"has_more":true,"last_id":"a&x=2"});
    let mut listing = models::Listing::default();
    let page = models::parse(Chat, &body.to_string()).unwrap();
    assert_eq!(page.models[0].shutdown, day("2027-01-14"));
    let next = listing.push(page.clone()).unwrap();
    assert_eq!(
        models::request(&endpoint(Chat), next.as_deref()).url,
        "https://api.test/v1/models?after=a%26x%3D2"
    );
    listing
        .push(models::Page {
            models: page.models.clone(),
            next: Some("b".into()),
        })
        .unwrap();
    assert!(listing.push(page).is_err());
    assert_eq!(listing.finish().len(), 1);
    for dialect in [Chat, Responses, Anthropic] {
        assert!(models::parse(dialect, r#"{"data":[],"has_more":true}"#).is_err());
    }
}

#[test]
fn claude_discloses_structured_output_support_and_snapshot_price_ids() {
    let page = listed(
        Anthropic,
        &json!({"data":[{"id":"claude-haiku-4-5-20251001","capabilities":{"structured_outputs":{"supported":true}}}]}),
    );
    assert_eq!(page[0].price_id(), "claude-haiku-4-5");
    assert_eq!(page[0].structured_outputs, Some(true));
}
