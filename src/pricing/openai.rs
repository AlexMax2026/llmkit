use super::{Price, PriceTier, long, price, table, usd};

pub(super) const URL: &str = "https://developers.openai.com/api/docs/pricing.md";
const CONTEXT: &str = "| Model | Short context input | Short context output | Short context cached input | Short context 30m write | Short context 12h write | Long context input | Long context output | Long context cached input | Long context 30m write | Long context 12h write |";
const SIMPLE: &str = "| Model | Input | Output | Cached input |";

pub(super) fn ids(doc: &str, ids: &mut std::collections::BTreeSet<String>) {
    for header in [CONTEXT, SIMPLE] {
        for row in table(doc, "### Standard pricing data", header).unwrap_or_default() {
            if let Some(model) = row.first() {
                let id = model
                    .strip_suffix(" (<272K context length)")
                    .unwrap_or(model);
                if super::vendor(id) == Some(super::Vendor::Openai) {
                    ids.insert(id.into());
                }
            }
        }
    }
}

fn optional(cell: &str) -> Option<Option<f64>> {
    if cell == "-" {
        Some(None)
    } else {
        Some(Some(usd(cell)?))
    }
}

fn context(cells: &[&str]) -> Option<Price> {
    let [input, output, cached, short, extended] = cells else {
        return None;
    };
    let mut rate = price(usd(input)?, usd(output)?);
    rate.cache_read = optional(cached)?;
    rate.cache_write_30m = optional(short)?;
    rate.cache_write_12h = optional(extended)?;
    Some(rate)
}

pub(super) fn read(doc: &str, id: &str, tier: PriceTier) -> Option<Price> {
    let heading = match tier {
        PriceTier::Standard => "### Standard pricing data",
        PriceTier::Fast => "### Fast pricing data",
        PriceTier::Ultrafast => "### Ultrafast pricing data",
        PriceTier::Batch => "#### Batch",
        PriceTier::Flex => "#### Flex",
    };
    if !doc
        .lines()
        .any(|line| line.trim() == "Prices per 1M tokens.")
    {
        return None;
    }
    let mut found = None;
    for header in [CONTEXT, SIMPLE] {
        for row in table(doc, heading, header).unwrap_or_default() {
            let (model, cells) = row.split_first()?;
            if model
                .strip_suffix(" (<272K context length)")
                .unwrap_or(model)
                != id
            {
                continue;
            }
            if found.is_some() {
                return None;
            }
            if header == SIMPLE {
                let [input, output, cached] = cells else {
                    return None;
                };
                let mut rate = price(usd(input)?, usd(output)?);
                rate.cache_read = optional(cached)?;
                found = Some(rate);
            } else {
                if cells.len()!=10 || !doc.contains("Above 272,000 input tokens, Long rates apply to all input and output tokens"){return None;}
                let mut rate = context(&cells[..5])?;
                if cells[5..].iter().all(|s| *s == "-") {
                    rate.through_tokens = Some(272_000);
                } else {
                    rate.long_prompt = Some(long(context(&cells[5..])?, 272_000));
                }
                found = Some(rate);
            }
        }
    }
    found
}
