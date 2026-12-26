use crate::ask;
use llmkit::adjustment::{Adjustment, Parameter};
use llmkit::catalog::{Catalog, PriceTier, Vendor};
use llmkit::day::Day;
use llmkit::effort::Effort;
use llmkit::endpoint::Dialect::{self, Anthropic, Chat, ChatCompatible, Gemini, Responses};
use llmkit::error::{ApiError, Error};
use llmkit::models::ModelInfo;
use llmkit::protocol::parse;
use llmkit::usage::Usage;
use serde_json::json;

fn day(raw: &str) -> Day {
    raw.parse().unwrap()
}

fn usage(input: u64, output: u64) -> Usage {
    Usage {
        input,
        output,
        ..Usage::default()
    }
}

#[test]
fn the_shipped_catalog_holds_together() {
    let catalog = Catalog::builtin();
    let mut ids: Vec<&str> = catalog
        .models
        .iter()
        .map(|model| model.id.as_str())
        .collect();
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count, "a model is listed twice");
    for model in &catalog.models {
        let sets = model
            .prices
            .iter()
            .chain(model.price_changes.iter().map(|change| &change.prices));
        for prices in sets {
            for tier in [
                PriceTier::Standard,
                PriceTier::Fast,
                PriceTier::Flex,
                PriceTier::Batch,
            ] {
                let Some(price) = prices.at(tier) else {
                    continue;
                };
                let label = format!("{} {tier:?}", model.id);
                // An embedding has no output to price.
                let output = price.output > price.input || price.output == 0.0;
                assert!(price.input > 0.0 && output, "{label}");
                assert!(
                    price.cache_read.is_none_or(|rate| rate < price.input),
                    "{label}"
                );
                if let Some(long) = price.long_prompt {
                    assert!(
                        long.input > price.input && long.output > price.output,
                        "{label}"
                    );
                }
            }
        }
        assert!(
            model.price_changes.is_sorted_by_key(|change| change.from),
            "{}",
            model.id
        );
    }
}

#[test]
fn prices_tokens_by_kind_length_tier_and_day() {
    use PriceTier::{Batch, Fast, Flex, Standard};
    let astra = |input| Usage {
        cache_read: 200_000,
        cache_write_30m: 40_000,
        cache_write_12h: 30_000,
        ..usage(input, 1_000)
    };
    let cases = [
        (
            "claude-haiku-5-5",
            Standard,
            usage(50_000, 1_000),
            Some(0.0055),
        ),
        // A long prompt puts the whole request on the higher rates, and cached tokens count.
        (
            "claude-haiku-5-5",
            Standard,
            usage(150_000, 1_000),
            Some(0.0775),
        ),
        (
            "claude-haiku-5-5",
            Standard,
            Usage {
                cache_read: 50_000,
                ..usage(110_000, 0)
            },
            Some(0.0325),
        ),
        (
            "claude-sonnet-5-5",
            Standard,
            Usage {
                cache_write_5m: 1_000_000,
                cache_write_1h: 1_000_000,
                ..usage(3_000_000, 0)
            },
            Some(2.0 + 2.5 + 4.0),
        ),
        (
            "claude-opus-4-5-20251101",
            Standard,
            usage(1_000_000, 1_000_000),
            Some(30.0),
        ),
        (
            "claude-opus-5-5",
            Batch,
            usage(1_000_000, 1_000_000),
            Some(12.0),
        ),
        (
            "claude-fable-5-2",
            Standard,
            usage(100_000, 1_000),
            Some(0.84),
        ),
        (
            "claude-fable-5-2",
            Fast,
            Usage {
                cache_read: 50_000,
                ..usage(100_000, 1_000)
            },
            Some(0.8 + 0.02 + 0.08),
        ),
        (
            "gpt-6.3-astra",
            Standard,
            astra(272_000),
            Some(0.016 + 0.04 + 0.08 + 0.4 + 0.6),
        ),
        (
            "gpt-6.3-astra-2026-12-01",
            Fast,
            astra(273_000),
            Some(0.096 + 0.12 + 0.32 + 1.6 + 2.4),
        ),
        (
            "gpt-5.6-sol",
            Standard,
            Usage {
                cache_read: 30_000,
                cache_write_30m: 10_000,
                cache_write_12h: 10_000,
                ..usage(100_000, 1_000)
            },
            Some(0.25 + 0.03 + 0.015 + 0.0625 + 0.125),
        ),
        ("gpt-6.2-sol", Standard, usage(100_000, 1_000), Some(0.21)),
        ("gpt-6-luna", Flex, usage(100_000, 1_000), Some(0.00525)),
        (
            "gpt-5.6-luna",
            Standard,
            usage(100_000, 10_000),
            Some(0.032),
        ),
        (
            "gpt-5.6-luna",
            Standard,
            usage(300_000, 10_000),
            Some(0.138),
        ),
        (
            "gpt-5.4-mini",
            Flex,
            usage(1_000_000, 1_000_000),
            Some(2.625),
        ),
        // Unknown is never free.
        (
            "gpt-5",
            Standard,
            Usage {
                cache_read: 500,
                ..usage(1_500, 1_000)
            },
            None,
        ),
        ("claude-haiku-5-5", Fast, usage(1, 1), None),
        ("local-model", Standard, usage(1, 1), None),
    ];
    for (model, tier, usage, expected) in cases {
        let found = Catalog::builtin().cost(model, tier, &usage, day("2026-12-22"));
        let close = match (found, expected) {
            (Some(found), Some(expected)) => (found - expected).abs() < 1e-10,
            (found, expected) => found.is_none() && expected.is_none(),
        };
        assert!(
            close,
            "{model} {tier:?} {usage:?}: {found:?}, expected {expected:?}"
        );
    }

    let on = |date| {
        Catalog::builtin().cost(
            "gemini-3.8-flash",
            Standard,
            &usage(1_000_000, 0),
            day(date),
        )
    };
    assert_eq!(
        (on("2026-12-31"), on("2027-01-01")),
        (Some(0.75), Some(1.5))
    );
}

#[test]
fn prices_an_answer_at_the_tier_that_served_it() {
    let answer = |speed: &str, tier: &str| {
        let body = json!({
            "model": "claude-opus-5-5-20260901", "content": [], "stop_reason": "end_turn",
            "usage": { "input_tokens": 1_000_000, "output_tokens": 0, "service_tier": tier, "speed": speed },
        });
        let answer = parse(Anthropic, &ask("claude-opus-5-5"), &body.to_string()).unwrap();
        Catalog::builtin().response_cost(&answer, day("2026-12-22"))
    };
    assert_eq!(answer("standard", "standard"), Some(4.0));
    assert_eq!(answer("fast", "standard"), Some(8.0));
    assert_eq!(answer("standard", "batch"), Some(2.0));
    // Bought by contract, at a price nobody publishes.
    assert_eq!(answer("standard", "priority"), None);
    assert_eq!(
        PriceTier::of_service_tier(Vendor::Openai, Some("priority")),
        Some(PriceTier::Fast)
    );
    assert_eq!(
        PriceTier::of_service_tier(Vendor::Openai, Some("ultrafast")),
        Some(PriceTier::Ultrafast)
    );
}

#[test]
fn finds_the_nearest_effort_with_ties_going_down() {
    use Effort::{High, Low, Medium, Minimal, None as Off, Xhigh};
    for (asked, supported, expected) in [
        (Low, vec![Off, Low, High], Some(Low)),
        (Minimal, vec![Off, Low], Some(Off)),
        (Xhigh, vec![Minimal, Low, Medium, High], Some(High)),
        (Medium, vec![Off, High], Some(High)),
        (Medium, vec![], None),
    ] {
        assert_eq!(
            asked.nearest(&supported),
            expected,
            "{asked} in {supported:?}"
        );
    }
}

#[test]
fn bends_a_request_to_the_model_and_says_so() {
    let dropped = |parameter| Adjustment::Dropped { parameter };
    let sampling = vec![
        dropped(Parameter::Temperature),
        dropped(Parameter::TopP),
        dropped(Parameter::TopK),
    ];
    let mapped = |from, to, supported: &[Effort]| Adjustment::EffortMapped {
        from,
        to,
        supported: supported.to_vec(),
    };
    use Effort::{High, Low, Max, Medium, Xhigh};
    let cases: [(Dialect, &str, Effort, Vec<Adjustment>); 7] = [
        (Anthropic, "claude-opus-5-6", Max, sampling.clone()),
        (Responses, "gpt-6.3-astra", Max, sampling.clone()),
        (
            Chat,
            "gpt-6.3-astra",
            Max,
            [
                vec![mapped(Max, Xhigh, &[Low, Medium, High, Xhigh])],
                sampling,
            ]
            .concat(),
        ),
        (Chat, "gpt-4.1", Low, vec![dropped(Parameter::TopK)]),
        (ChatCompatible, "gpt-6.3-astra", Max, vec![]),
        (
            Gemini,
            "gemini-3.8-flash",
            Max,
            vec![mapped(Max, High, &[Low, Medium, High])],
        ),
        (
            Gemini,
            "gemini-2.5-flash-lite",
            Low,
            vec![dropped(Parameter::Effort)],
        ),
    ];
    for (dialect, model, effort, expected) in cases {
        let mut request = ask(model);
        request.effort = Some(effort);
        request.temperature = Some(0.2);
        request.top_p = Some(0.9);
        request.top_k = Some(40);
        let caps = Catalog::builtin().caps(dialect, model);
        assert_eq!(request.fit(&caps), expected, "{dialect:?} {model}");
        assert_eq!(
            request.fit(&caps),
            [],
            "{dialect:?} {model}, fitted already"
        );
    }

    let mut request = ask("claude-opus-5-6");
    request.max_tokens = Some(500_000);
    let mut info = ModelInfo {
        id: "claude-opus-5-6".to_owned(),
        released: None,
        created: None,
        shutdown: None,
        structured_outputs: None,
        max_output_tokens: None,
        context_tokens: None,
        efforts: None,
    };
    let caps = Catalog::builtin().caps(Anthropic, "claude-opus-5-6");
    assert_eq!(
        caps.clone().listed(Anthropic, &info),
        caps,
        "a silent list changes nothing"
    );
    info.max_output_tokens = Some(256_000);
    info.efforts = Some(vec![]);
    let caps = caps.listed(Anthropic, &info);
    assert_eq!(
        request.fit(&caps),
        [Adjustment::MaxTokensLowered {
            from: 500_000,
            to: 256_000
        }]
    );
    assert_eq!(caps.efforts, Some(vec![]));
}

#[test]
fn learns_a_limit_from_the_refusal_that_names_it() {
    let refused = |body: serde_json::Value| {
        Error::Api(Box::new(ApiError::from_http(
            400,
            &[][..],
            &body.to_string(),
        )))
    };
    let effort = refused(json!({ "error": {
        "message": "Unsupported value: 'reasoning.effort' does not support 'minimal' with this model. Supported values are: 'none', 'low'.",
        "param": "reasoning.effort", "code": "unsupported_value",
    }}));
    let sampling = refused(json!({ "type": "error", "error": {
        "type": "invalid_request_error", "message": "`temperature` is deprecated for this model.",
    }}));
    let other =
        refused(json!({ "error": { "message": "no", "param": "input", "code": "invalid_value" } }));

    let mut request = ask("gpt-test");
    request.effort = Some(Effort::Minimal);
    request.temperature = Some(0.2);
    let mut caps = Catalog::builtin().caps(Responses, "gpt-test");
    assert_eq!((&caps.efforts, caps.temperature), (&None, true));

    let (corrected, adjustment) = request.corrected(&effort).unwrap();
    assert_eq!(corrected.effort, Some(Effort::None));
    caps.learn(&adjustment);
    let (corrected, adjustment) = corrected.corrected(&sampling).unwrap();
    assert_eq!(corrected.temperature, None);
    caps.learn(&adjustment);
    // What was learned leads to the same request without the refusals.
    request.fit(&caps);
    assert_eq!(request, corrected);

    for error in [&effort, &sampling, &other, &Error::Truncated] {
        assert_eq!(
            corrected.corrected(error),
            None,
            "nothing left to correct: {error}"
        );
    }
}
