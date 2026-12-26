use llmkit::catalog::Catalog;
use llmkit::pricing::PriceHistory;

const GPT: &str = "Prices per 1M tokens.
### Standard pricing data
| Model | Input | Output | Cached input |
| --- | --- | --- | --- |
| gpt-5.4-mini | $0.75 | $4.5 | $0.075 |";
const CLAUDE: &str = "## Model pricing
| Model | Base input tokens | 5m cache writes | 1h cache writes | Cache hits and refreshes | Output tokens |
| :---- | :---- | :---- | :---- | :---- | :---- |
| Claude Sonnet 5.5 | $2 / MTok | $2.50 / MTok | $4 / MTok | $0.10 / MTok<sup>2</sup> | $10 / MTok |
| Claude Haiku 5.5 (for prompts up to 100,000 tokens) | $0.10 / MTok | $0.125 / MTok | $0.20 / MTok | $0.01 / MTok | $0.50 / MTok |
| Claude Haiku 5.5 (for prompts over 100,000 tokens) | $0.50 / MTok | $0.625 / MTok | $1 / MTok | $0.05 / MTok | $2.50 / MTok |";

#[test]
fn fetches_one_page_per_source_and_preserves_old_dates_and_other_tiers() {
    let base = Catalog::builtin();
    let mut history = PriceHistory::default();
    let mut requests = Vec::new();
    let day = "2026-12-26".parse().unwrap();
    let ids = [
        "claude-haiku-5-5",
        "claude-sonnet-5-5",
        "gpt-5.4-mini",
        "gpt-5.4-mini-2026-03-17",
        "local",
    ];
    let result = history
        .refresh(base, day, &ids, |url| {
            requests.push(url.to_owned());
            Some(if url.contains("claude.com") {
                CLAUDE.replace("$0.05 / MTok", "$0.04 / MTok")
            } else {
                GPT.replace("$4.5", "$4.25")
            })
        })
        .unwrap();
    assert_eq!(
        requests,
        [
            "https://platform.claude.com/docs/en/about-claude/pricing.md",
            "https://developers.openai.com/api/docs/pricing.md"
        ]
    );
    assert_eq!((result.checked, result.changed), (3, 2));
    assert!(result.unavailable.contains(&"local".to_owned()));
    assert_eq!(result.missing_tiers[ids[2]].len(), 3);
    let history: PriceHistory =
        serde_json::from_str(&serde_json::to_string(&history).unwrap()).unwrap();
    let updated = history.catalog(base).unwrap();
    let before = updated
        .prices_on(ids[2], "2026-12-25".parse().unwrap())
        .unwrap();
    let after = updated.prices_on(ids[2], day).unwrap();
    assert_eq!((before.standard.output, after.standard.output), (4.5, 4.25));
    assert_eq!(before.fast, after.fast);
    let haiku = updated.prices_on(ids[0], day).unwrap();
    assert_eq!(haiku.standard.long_prompt.unwrap().cache_read, Some(0.04));
}

#[test]
fn changed_layout_wrong_units_and_missing_rates_leave_the_previous_price_intact() {
    let mut history = PriceHistory::default();
    let base = Catalog::builtin();
    let day = "2026-12-26".parse().unwrap();
    let ids = ["gpt-5.4-mini"];
    history
        .refresh(base, day, &ids, |_| Some(GPT.replace("$0.75", "$0.70")))
        .unwrap();
    for body in [
        None,
        Some(GPT.replace("1M tokens", "1K tokens")),
        Some(GPT.replace("Input", "Output")),
        Some(GPT.replace("$0.75", "$0")),
        Some(GPT.replace("mini", "nano")),
    ] {
        let result = history.refresh(base, day, &ids, |_| body.clone()).unwrap();
        assert_eq!(result.unavailable, ids);
    }
    assert_eq!(
        history
            .catalog(base)
            .unwrap()
            .prices_on(ids[0], day)
            .unwrap()
            .standard
            .input,
        0.7
    );
    let missing = history
        .refresh(base, day, &["claude-haiku-5-5"], |_| {
            Some(CLAUDE.lines().take(5).collect::<Vec<_>>().join("\n"))
        })
        .unwrap();
    assert_eq!(missing.unavailable, ["claude-haiku-5-5"]);
}

const GPT_CONTEXT: &str = "For models and service tiers with **Long** rates, use **Short** for requests with up to 272,000 input tokens, including cached input. Above 272,000 input tokens, Long rates apply to all input and output tokens in that request.
Prices per 1M tokens.
### Standard pricing data

| Model | Short context input | Short context output | Short context cached input | Short context 30m write | Short context 12h write | Long context input | Long context output | Long context cached input | Long context 30m write | Long context 12h write |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| gpt-6.3-astra | $8.00 | $40.00 | $0.40 | $10.00 | $20.00 | $16.00 | $60.00 | $0.80 | $20.00 | $40.00 |
| gpt-6.2-sol | $2.00 | $10.00 | $0.10 | $2.50 | $5.00 | $4.00 | $15.00 | $0.20 | $5.00 | $10.00 |
| gpt-6.1-terra | $1.00 | $5.00 | $0.05 | $1.25 | $2.50 | $2.00 | $7.50 | $0.10 | $2.50 | $5.00 |";

#[test]
fn reads_both_gpt_contexts_and_cache_durations_from_one_standard_table() {
    let mut history = PriceHistory::default();
    let base = Catalog::builtin();
    let day = "2026-12-26".parse().unwrap();
    let ids = ["gpt-6.3-astra", "gpt-6.1-terra"];
    let mut requests = 0;
    let result = history
        .refresh(base, day, &ids, |url| {
            requests += 1;
            assert_eq!(url, "https://developers.openai.com/api/docs/pricing.md");
            Some(
                GPT_CONTEXT
                    .replace("$1.25", "$1.30")
                    .replace("$40.00 |", "$42.00 |"),
            )
        })
        .unwrap();
    assert_eq!((requests, result.checked, result.changed), (1, 2, 2));
    let catalog = history.catalog(base).unwrap();
    let standard = |id| catalog.prices_on(id, day).unwrap().standard;
    assert_eq!(standard(ids[1]).cache_write_30m, Some(1.30));
    assert_eq!(
        standard(ids[0]).long_prompt.unwrap().cache_write_12h,
        Some(42.0)
    );
    for bad in [
        GPT_CONTEXT.replace("272,000", "128,000"),
        GPT_CONTEXT.replace("1M", "1K"),
        GPT_CONTEXT.replace("12h", "1h"),
    ] {
        let result = history
            .refresh(base, day, &ids, |_| Some(bad.clone()))
            .unwrap();
        assert_eq!(result.unavailable, ids);
    }
}

#[test]
fn public_tables_discover_new_models_and_update_each_tier_independently() {
    use llmkit::catalog::PriceTier;
    let mut history = PriceHistory::default();
    let base = Catalog::builtin();
    let day = "2026-12-26".parse().unwrap();
    let mut reads = 0;
    let tables = format!(
        "{GPT}
### Fast pricing data
| Model | Input | Output | Cached input |
| --- | --- | --- | --- |
| gpt-5.4-mini | $1.50 | $9.00 | $0.15 |
#### Batch
| Model | Input | Output | Cached input |
| --- | --- | --- | --- |
| gpt-5.4-mini | $0.375 | $2.25 | $0.0375 |
#### Flex
| Model | Input | Output | Cached input |
| --- | --- | --- | --- |
| gpt-5.4-mini | $0.375 | $2.25 | $0.0375 |"
    );
    let claude = format!(
        "{CLAUDE}
### Batch processing
| Model | Batch input | Batch output |
| :---- | :---- | :---- |
| Claude Sonnet 5.5 | $1 / MTok | $5 / MTok |"
    );
    let result = history
        .refresh_all(base, day, &[], |url| {
            reads += 1;
            Some(if url.contains("claude.com") {
                claude.clone()
            } else {
                tables.replace("5.4-mini", "7-mini")
            })
        })
        .unwrap();
    assert_eq!(reads, 2);
    assert!(result.published.contains("gpt-7-mini"));
    let updated = history.catalog(base).unwrap();
    assert!(
        updated
            .prices_on("gpt-7-mini", "2026-12-25".parse().unwrap())
            .is_none()
    );
    let price = updated.prices_on("gpt-7-mini-2026-12-26", day).unwrap();
    assert_eq!(price.fast.unwrap().input, 1.5);
    assert_eq!(price.flex.unwrap().output, 2.25);
    assert_eq!(price.batch.unwrap().cache_read, Some(0.0375));
    let partial = history
        .refresh(base, day, &["gpt-7-mini"], |_| {
            Some(GPT.replace("5.4-mini", "7-mini").replace("$0.75", "$0.77"))
        })
        .unwrap();
    assert!(partial.missing_tiers["gpt-7-mini"].contains(&PriceTier::Fast));
    let updated = history.catalog(base).unwrap();
    let price = updated.prices_on("gpt-7-mini", day).unwrap();
    assert_eq!(price.standard.input, 0.77);
    assert_eq!(price.fast.unwrap().input, 1.5);
    assert_eq!(
        llmkit::models::supports_structured_chat("private", &result, |_| panic!()),
        None
    );
    let doc = "Model ID: `gpt-7-mini`
| Chat Completions | `v1/chat/completions` | Supported |
## Supported features
- structured_outputs";
    assert_eq!(
        llmkit::models::supports_structured_chat("gpt-7-mini", &result, |_| Some(doc.into())),
        Some(true)
    );
    assert_eq!(
        llmkit::models::supports_structured_chat("gpt-7-mini", &result, |_| Some(
            doc.replace("Supported |", "Not supported |")
        )),
        Some(false)
    );
}

#[test]
fn short_only_rates_stop_at_the_boundary_and_ultrafast_has_its_own_history() {
    use llmkit::usage::Usage;
    let day = "2026-12-26".parse().unwrap();
    let base = Catalog::builtin();
    let mut history = PriceHistory::default();
    let header = GPT_CONTEXT
        .lines()
        .find(|l| l.starts_with("| Model |"))
        .unwrap();
    let divider = GPT_CONTEXT
        .lines()
        .find(|l| l.starts_with("| ---"))
        .unwrap();
    let doc=format!("{GPT_CONTEXT}
### Fast pricing data
{header}
{divider}
| gpt-5.4 (<272K context length) | $5.00 | $30.00 | $0.50 | - | - | - | - | - | - | - |
### Ultrafast pricing data
{header}
{divider}
| gpt-6.2-sol | $6.00 | $30.00 | $0.30 | $7.50 | $15.00 | $12.00 | $45.00 | $0.60 | $15.00 | $30.00 |");
    history
        .refresh(base, day, &["gpt-5.4", "gpt-6.2-sol"], |_| {
            Some(doc.clone())
        })
        .unwrap();
    let catalog = history.catalog(base).unwrap();
    let fast = catalog.prices_on("gpt-5.4", day).unwrap().fast.unwrap();
    assert!(
        fast.cost(&Usage {
            input: 272000,
            ..Default::default()
        })
        .is_some()
    );
    assert!(
        fast.cost(&Usage {
            input: 272001,
            ..Default::default()
        })
        .is_none()
    );
    assert_eq!(
        catalog
            .prices_on("gpt-6.2-sol", day)
            .unwrap()
            .ultrafast
            .unwrap()
            .input,
        6.
    );
}

#[test]
fn claude_fast_and_batch_do_not_share_cache_rates() {
    let mut history = PriceHistory::default();
    let day = "2026-12-26".parse().unwrap();
    let base = Catalog::builtin();
    let doc="## Model pricing
| Model | Base input tokens | 5m cache writes | 1h cache writes | Cache hits and refreshes | Output tokens |
| --- | --- | --- | --- | --- | --- |
| Claude Opus 5.6 | $4 / MTok | $5 / MTok | $8 / MTok | $0.20 / MTok | $20 / MTok |
### Fast mode pricing
| Model | Input | Output |
| --- | --- | --- |
| Claude Opus 5.6 | $8 USD / MTok | $40 USD / MTok |
Prompt caching multipliers apply on top of fast mode prices.
### Batch processing
| Model | Batch input | Batch output |
| --- | --- | --- |
| Claude Opus 5.6 | $2 / MTok | $10 / MTok |";
    let r = history
        .refresh_all(base, day, &[], |_| {
            Some(
                doc.replace("$8 USD", "$12 USD")
                    .replace("$10 / MTok", "$11 / MTok"),
            )
        })
        .unwrap();
    assert_eq!(r.checked_tiers, 3);
    let catalog = history.catalog(base).unwrap();
    let price = catalog.prices_on("claude-opus-5-6", day).unwrap();
    assert_eq!(price.fast.unwrap().cache_write_5m, Some(15.));
    assert_eq!(price.batch.unwrap().output, 11.);
    assert_eq!(price.batch.unwrap().cache_read, None);
}
