//! Standard text rates from public vendor documentation. The caller provides a bounded,
//! credential-free HTTPS reader and decides where to save the dated observations.

use crate::catalog::{Catalog, LongPrompt, Model, Price, PriceChange, Vendor};
use crate::day::Day;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const OPENAI_PRICING: &str = "https://developers.openai.com/api/docs/pricing.md";
const CLAUDE: &str = "https://platform.claude.com/docs/en/about-claude/pricing.md";

/// Only changes are saved. The first day a new rate was seen is its effective day for estimates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceHistory {
    changes: BTreeMap<Day, BTreeMap<String, Price>>,
}

#[derive(Debug, Default)]
pub struct Refresh {
    pub checked: usize,
    pub changed: usize,
    /// A missing page, unrecognized layout or incomplete rate leaves this model untouched.
    pub unavailable: Vec<String>,
}

impl PriceHistory {
    /// Fetch each distinct page once. Only ids already in the catalog can select a source.
    /// The reader must not attach API credentials or follow redirects.
    pub fn refresh(
        &mut self,
        base: &Catalog,
        day: Day,
        ids: &[&str],
        mut get: impl FnMut(&str) -> Option<String>,
    ) -> Result<Refresh, String> {
        if day < base.as_of || self.changes.keys().any(|date| *date > day) {
            return Err("price check predates the catalog".into());
        }
        let current = self.catalog(base)?;
        let mut pages = BTreeMap::new();
        let mut result = Refresh::default();
        let mut seen = std::collections::BTreeSet::new();
        for &id in ids {
            let model = current.model(id);
            if !seen.insert(model.map_or(id, |m| m.id.as_str())) {
                continue;
            }
            let Some((model, url)) = model.and_then(|m| source(m).map(|url| (m, url))) else {
                result.unavailable.push(id.into());
                continue;
            };
            let page = pages.entry(url.clone()).or_insert_with(|| get(&url));
            let Some(old) = current.prices_on(id, day).map(|p| p.standard) else {
                result.unavailable.push(id.into());
                continue;
            };
            let rate = page.as_deref().and_then(|text| match model.vendor {
                Vendor::Anthropic => anthropic(text, &model.id, old),
                Vendor::Openai => openai(text, &model.id, old),
                Vendor::Google => None,
            });
            let Some(rate) = rate.filter(|p| valid(p, &old)) else {
                result.unavailable.push(id.into());
                continue;
            };
            result.checked += 1;
            if rate != old {
                self.changes
                    .entry(day)
                    .or_default()
                    .insert(model.id.clone(), rate);
                result.changed += 1;
            }
        }
        Ok(result)
    }

    /// Replay observations over the bundled prices without replacing other tiers or future changes.
    pub fn catalog(&self, base: &Catalog) -> Result<Catalog, String> {
        let mut catalog = base.clone();
        for (&day, rates) in &self.changes {
            for (id, rate) in rates {
                let mut prices = catalog
                    .prices_on(id, day)
                    .ok_or("unknown price history model")?
                    .clone();
                if !valid(rate, &prices.standard) {
                    return Err("invalid standard rate in price history".into());
                }
                prices.standard = *rate;
                let model = catalog
                    .models
                    .iter_mut()
                    .find(|m| m.id == *id)
                    .ok_or("unknown price history id")?;
                let changes = &mut model.price_changes;
                match changes.binary_search_by_key(&day, |change| change.from) {
                    Ok(i) => changes[i].prices = prices,
                    Err(i) => changes.insert(i, PriceChange { from: day, prices }),
                }
            }
        }
        Ok(catalog)
    }
}

fn source(model: &Model) -> Option<String> {
    match model.vendor {
        Vendor::Anthropic => Some(CLAUDE.to_owned()),
        Vendor::Openai if model.prices.as_ref()?.standard.long_prompt.is_some() => {
            Some(OPENAI_PRICING.to_owned())
        }
        Vendor::Openai
            if model
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
                && !model.id.contains("..")
                && model.id.starts_with("gpt-") =>
        {
            Some(format!(
                "https://developers.openai.com/api/docs/models/{}.md",
                model.id
            ))
        }
        _ => None,
    }
}

fn valid(new: &Price, old: &Price) -> bool {
    let number = |n: f64| n.is_finite() && n > 0.0;
    let checked =
        |a: Option<f64>, b: Option<f64>| a.is_some() == b.is_some() && a.is_none_or(number);
    number(new.input)
        && number(new.output)
        && checked(new.cache_read, old.cache_read)
        && checked(new.cache_write_5m, old.cache_write_5m)
        && checked(new.cache_write_1h, old.cache_write_1h)
        && checked(new.cache_write_30m, old.cache_write_30m)
        && checked(new.cache_write_12h, old.cache_write_12h)
        && match (&new.long_prompt, &old.long_prompt) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.above_tokens == b.above_tokens
                    && number(a.input)
                    && number(a.output)
                    && checked(a.cache_read, b.cache_read)
                    && checked(a.cache_write_5m, b.cache_write_5m)
                    && checked(a.cache_write_1h, b.cache_write_1h)
                    && checked(a.cache_write_30m, b.cache_write_30m)
                    && checked(a.cache_write_12h, b.cache_write_12h)
            }
            _ => false,
        }
}

fn usd(value: &str) -> Option<f64> {
    let raw = value.strip_prefix('$')?;
    if !raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    raw.parse().ok()
}

fn table<'a>(doc: &'a str, heading: &str, header: &str) -> Option<Vec<Vec<&'a str>>> {
    let mut lines = doc.lines().map(str::trim);
    lines.find(|line| *line == heading)?;
    let mut section = lines.take_while(|line| !line.starts_with('#'));
    if section.find(|line| line.starts_with('|'))? != header {
        return None;
    }
    let divider = section.next()?;
    if !divider.starts_with('|') || !divider.contains("---") {
        return None;
    }
    section
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            Some(
                line.strip_prefix('|')?
                    .strip_suffix('|')?
                    .split('|')
                    .map(str::trim)
                    .collect(),
            )
        })
        .collect()
}

fn openai(doc: &str, id: &str, mut price: Price) -> Option<Price> {
    if let Some(long) = price.long_prompt.as_mut() {
        const HEADER: &str = "| Model | Short context input | Short context output | Short context cached input | Short context 30m write | Short context 12h write | Long context input | Long context output | Long context cached input | Long context 30m write | Long context 12h write |";
        if long.above_tokens != 272_000
            || !doc.contains(
                "Above 272,000 input tokens, Long rates apply to all input and output tokens",
            )
            || !doc
                .lines()
                .any(|line| line.trim() == "Prices per 1M tokens.")
        {
            return None;
        }
        let rows = table(doc, "### Standard pricing data", HEADER)?;
        let mut matches = rows.iter().filter(|row| row.first() == Some(&id));
        let [
            _,
            input,
            output,
            cached,
            short_write,
            extended_write,
            long_input,
            long_output,
            long_cached,
            long_short_write,
            long_extended_write,
        ] = matches.next()?.as_slice()
        else {
            return None;
        };
        if matches.next().is_some() {
            return None;
        }
        price.input = usd(input)?;
        price.output = usd(output)?;
        price.cache_read = Some(usd(cached)?);
        price.cache_write_30m = Some(usd(short_write)?);
        price.cache_write_12h = Some(usd(extended_write)?);
        long.input = usd(long_input)?;
        long.output = usd(long_output)?;
        long.cache_read = Some(usd(long_cached)?);
        long.cache_write_30m = Some(usd(long_short_write)?);
        long.cache_write_12h = Some(usd(long_extended_write)?);
        return Some(price);
    }
    if price.cache_write_30m.is_some()
        || price.cache_write_12h.is_some()
        || !doc.lines().any(|l| l.trim() == format!("Model ID: `{id}`"))
    {
        return None;
    }
    let rows = table(doc, "### Text tokens", "| Metric | Price | Unit |")?;
    let [input, cached, output] = rows.as_slice() else {
        return None;
    };
    let read = |row: &[&str], name: &str| match row {
        [key, value, "1M tokens"] if *key == name => usd(value),
        _ => None,
    };
    price.input = read(input, "Input")?;
    price.cache_read = Some(read(cached, "Cached input")?);
    price.output = read(output, "Output")?;
    Some(price)
}

fn anthropic(doc: &str, id: &str, mut price: Price) -> Option<Price> {
    let rows = table(
        doc,
        "## Model pricing",
        "| Model | Base input tokens | 5m cache writes | 1h cache writes | Cache hits and refreshes | Output tokens |",
    )?;
    let rates = |suffix: &str| -> Option<[f64; 5]> {
        let mut matches = rows.iter().filter(|row| {
            row.first()
                .and_then(|label| label.strip_suffix(suffix))
                .is_some_and(|name| name.to_ascii_lowercase().replace([' ', '.'], "-") == id)
        });
        let row = matches.next()?;
        if row.len() != 6 || matches.next().is_some() {
            return None;
        }
        let mut values = [0.0; 5];
        for (value, cell) in values.iter_mut().zip(&row[1..]) {
            let plain = match cell.split_once("<sup>") {
                Some((plain, note)) if note.strip_suffix("</sup>")?.parse::<u32>().is_ok() => plain,
                Some(_) => return None,
                None => cell,
            };
            *value = usd(plain.strip_suffix(" / MTok")?)?;
        }
        Some(values)
    };
    let [input, five, hour, read, output] = match price.long_prompt.as_mut() {
        Some(long) if long.above_tokens == 100_000 => {
            let [input, five, hour, read, output] = rates(" (for prompts over 100,000 tokens)")?;
            *long = LongPrompt {
                input,
                output,
                cache_write_5m: Some(five),
                cache_write_1h: Some(hour),
                cache_read: Some(read),
                ..*long
            };
            rates(" (for prompts up to 100,000 tokens)")?
        }
        Some(_) => return None,
        None => rates("")?,
    };
    price.input = input;
    price.output = output;
    price.cache_read = Some(read);
    price.cache_write_5m = Some(five);
    price.cache_write_1h = Some(hour);
    Some(price)
}
