use super::{Price, PriceTier, long, price, table, usd};

pub(super) const URL: &str = "https://platform.claude.com/docs/en/about-claude/pricing.md";

const STANDARD: &str = "| Model | Base input tokens | 5m cache writes | 1h cache writes | Cache hits and refreshes | Output tokens |";

pub(super) fn ids(doc: &str, ids: &mut std::collections::BTreeSet<String>) {
    for row in table(doc, "## Model pricing", STANDARD).unwrap_or_default() {
        if let Some(name) = row.first() {
            let id = name
                .split(" (")
                .next()
                .unwrap_or(name)
                .to_ascii_lowercase()
                .replace([' ', '.'], "-");
            if !name.contains("retired") && super::vendor(&id) == Some(super::Vendor::Anthropic) {
                ids.insert(id);
            }
        }
    }
}

fn amount(cell: &str, unit: &str) -> Option<f64> {
    let plain = match cell.split_once("<sup>") {
        Some((plain, note)) if note.strip_suffix("</sup>")?.parse::<u32>().is_ok() => plain,
        Some(_) => return None,
        None => cell,
    };
    usd(plain.strip_suffix(unit)?)
}

pub(super) fn read(
    doc: &str,
    id: &str,
    tier: PriceTier,
    standard: Option<&Price>,
) -> Option<Price> {
    let (heading, header) = match tier {
        PriceTier::Standard => ("## Model pricing", STANDARD),
        PriceTier::Fast => ("### Fast mode pricing", "| Model | Input | Output |"),
        PriceTier::Batch => (
            "### Batch processing",
            "| Model | Batch input | Batch output |",
        ),
        _ => return None,
    };
    let mut short = None;
    let mut extended = None;
    let mut split = false;
    for row in table(doc, heading, header)? {
        let (label, cells) = row.split_first()?;
        let label = label
            .split_once(" ([limited availability]")
            .map_or(*label, |(name, _)| name);
        let (name, is_long, has_threshold) =
            if let Some(name) = label.strip_suffix(" (for prompts over 100,000 tokens)") {
                (name, true, true)
            } else if let Some(name) = label.strip_suffix(" (for prompts up to 100,000 tokens)") {
                (name, false, true)
            } else {
                (label, false, false)
            };
        if name.to_ascii_lowercase().replace([' ', '.'], "-") != id {
            continue;
        }
        let rate = match (tier, cells) {
            (PriceTier::Standard, [input, five, hour, read, output]) => {
                let mtok = |s| amount(s, " / MTok");
                let mut rate = price(mtok(input)?, mtok(output)?);
                rate.cache_write_5m = Some(mtok(five)?);
                rate.cache_write_1h = Some(mtok(hour)?);
                rate.cache_read = Some(mtok(read)?);
                rate
            }
            (PriceTier::Fast, [input, output]) => {
                let mut rate = price(
                    amount(input, " USD / MTok")?,
                    amount(output, " USD / MTok")?,
                );
                // Claude applies each model's cache multipliers to the fast input rate.
                let base = standard?;
                if !doc.contains("Prompt caching multipliers")
                    || !doc.contains("apply on top of fast mode prices")
                {
                    return None;
                }
                let scale = rate.input / base.input;
                rate.cache_write_5m = Some(base.cache_write_5m? * scale);
                rate.cache_write_1h = Some(base.cache_write_1h? * scale);
                rate.cache_read = Some(base.cache_read? * scale);
                rate
            }
            (PriceTier::Batch, [input, output]) => {
                price(amount(input, " / MTok")?, amount(output, " / MTok")?)
            }
            _ => return None,
        };
        if is_long {
            if extended.replace(rate).is_some() {
                return None;
            }
        } else {
            split = has_threshold;
            if short.replace(rate).is_some() {
                return None;
            }
        }
    }
    let mut rate = short?;
    if split != extended.is_some() {
        return None;
    }
    rate.long_prompt = extended.map(|p| long(p, 100_000));
    Some(rate)
}
