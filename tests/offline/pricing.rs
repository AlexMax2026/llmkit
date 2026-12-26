use llmkit::catalog::Catalog;
use llmkit::pricing::PriceHistory;

const GPT: &str = "Model ID: `gpt-5.4-mini`
### Text tokens
| Metric | Price | Unit |
| --- | ---: | --- |
| Input | $0.75 | 1M tokens |
| Cached input | $0.075 | 1M tokens |
| Output | $4.5 | 1M tokens |";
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
            "https://developers.openai.com/api/docs/models/gpt-5.4-mini.md"
        ]
    );
    assert_eq!((result.checked, result.changed), (3, 2));
    assert_eq!(result.unavailable, ["local"]);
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
