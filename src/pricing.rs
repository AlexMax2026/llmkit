//! Dated public text rates. The caller supplies a bounded HTTPS reader without credentials.
mod anthropic;
mod openai;

use crate::catalog::{
    self, Catalog, LongPrompt, Model, Price, PriceChange, PriceTier, Prices, Vendor,
};
use crate::day::Day;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type Rates = BTreeMap<PriceTier, Price>;
type Observations = BTreeMap<Day, BTreeMap<String, Rates>>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceHistory {
    // Existing installations store their standard observations in this field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    changes: BTreeMap<Day, BTreeMap<String, Price>>,
    #[serde(default)]
    tiers: Observations,
}

#[derive(Debug, Default)]
pub struct Refresh {
    pub checked: usize,
    pub changed: usize,
    /// At least one previously priced tier or the standard rate could not be checked.
    pub unavailable: Vec<String>,
    pub checked_tiers: usize,
    /// Model ids with standard prices verified during this check, including newly listed models.
    pub published: BTreeSet<String>,
    pub missing_tiers: BTreeMap<String, Vec<PriceTier>>,
}

fn vendor(id: &str) -> Option<Vendor> {
    if id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
    {
        return None;
    }
    if id.starts_with("claude-") {
        Some(Vendor::Anthropic)
    } else if id.starts_with("gpt-")
        || id
            .strip_prefix('o')
            .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
    {
        Some(Vendor::Openai)
    } else {
        None
    }
}

impl PriceHistory {
    /// Discover text model ids directly from both pricing tables. Include models the app needs
    /// in `expected` so their absence is reported even if an entire table is missing.
    pub fn refresh_all(
        &mut self,
        base: &Catalog,
        day: Day,
        expected: &[&str],
        mut get: impl FnMut(&str) -> Option<String>,
    ) -> Result<Refresh, String> {
        let mut claude = get(anthropic::URL);
        let mut gpt = get(openai::URL);
        let mut ids: BTreeSet<String> = expected.iter().map(|id| (*id).to_owned()).collect();
        if let Some(doc) = claude.as_deref() {
            anthropic::ids(doc, &mut ids);
        }
        if let Some(doc) = gpt.as_deref() {
            openai::ids(doc, &mut ids);
        }
        self.refresh(
            base,
            day,
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
            |url| match url {
                anthropic::URL => claude.take(),
                openai::URL => gpt.take(),
                _ => None,
            },
        )
    }

    /// Each provider's table is fetched at most once. A missing tier never replaces another rate.
    pub fn refresh(
        &mut self,
        base: &Catalog,
        day: Day,
        ids: &[&str],
        mut get: impl FnMut(&str) -> Option<String>,
    ) -> Result<Refresh, String> {
        if day < base.as_of
            || self
                .changes
                .keys()
                .chain(self.tiers.keys())
                .any(|date| *date > day)
        {
            return Err("price check predates the catalog".into());
        }
        let current = self.catalog(base)?;
        let mut pages = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut result = Refresh::default();
        for &id in ids {
            let known = current.model(id);
            let id = known.map_or_else(|| catalog::undated(id).unwrap_or(id), |m| m.id.as_str());
            if !seen.insert(id) {
                continue;
            }
            let (url, tiers): (&str, &[PriceTier]) =
                match known.map(|m| m.vendor).or_else(|| vendor(id)) {
                    Some(Vendor::Anthropic) => (
                        anthropic::URL,
                        &[PriceTier::Standard, PriceTier::Fast, PriceTier::Batch],
                    ),
                    Some(Vendor::Openai) => (openai::URL, &PriceTier::ALL),
                    _ => {
                        result.unavailable.push(id.into());
                        continue;
                    }
                };
            let doc = pages.entry(url).or_insert_with(|| get(url)).as_deref();
            let old = current.prices_on(id, day);
            let mut changes = Rates::new();
            let mut checked = false;
            let mut missing = Vec::new();
            let mut standard = None;
            for &tier in tiers {
                let previous = old.and_then(|prices| prices.at(tier));
                let read = doc.and_then(|doc| {
                    if url == openai::URL {
                        openai::read(doc, id, tier)
                    } else {
                        anthropic::read(doc, id, tier, standard.as_ref())
                    }
                });
                let Some(price) = read
                    .filter(|rate| valid(rate) && previous.is_none_or(|old| complete(rate, old)))
                else {
                    if previous.is_some() || tier == PriceTier::Standard {
                        missing.push(tier);
                    }
                    continue;
                };
                if tier == PriceTier::Standard {
                    result.published.insert(id.into());
                    standard = Some(price);
                }
                if old.is_none() && standard.is_none() {
                    continue;
                }
                checked = true;
                result.checked_tiers += 1;
                if previous != Some(&price) {
                    changes.insert(tier, price);
                }
            }
            result.checked += usize::from(checked);
            if !missing.is_empty() {
                result.unavailable.push(id.into());
                result.missing_tiers.insert(id.into(), missing);
            }
            if !changes.is_empty() {
                self.tiers
                    .entry(day)
                    .or_default()
                    .entry(id.into())
                    .or_default()
                    .extend(changes);
                result.changed += 1;
            }
        }
        Ok(result)
    }

    /// Replaying a new model starts its prices on the first observed day. Never backfill older calls.
    pub fn catalog(&self, base: &Catalog) -> Result<Catalog, String> {
        let mut catalog = base.clone();
        let mut observations = self.tiers.clone();
        for (&day, models) in &self.changes {
            for (id, price) in models {
                observations
                    .entry(day)
                    .or_default()
                    .entry(id.clone())
                    .or_default()
                    .entry(PriceTier::Standard)
                    .or_insert(*price);
            }
        }
        for (day, models) in observations {
            for (id, rates) in models {
                if rates.is_empty() || rates.values().any(|p| !valid(p)) {
                    return Err("invalid rate in price history".into());
                }
                let mut prices = match catalog.prices_on(&id, day) {
                    Some(prices) => prices.clone(),
                    None => Prices {
                        standard: *rates
                            .get(&PriceTier::Standard)
                            .ok_or("missing standard price")?,
                        fast: None,
                        ultrafast: None,
                        batch: None,
                        flex: None,
                    },
                };
                for (tier, price) in rates {
                    match tier {
                        PriceTier::Standard => prices.standard = price,
                        PriceTier::Fast => prices.fast = Some(price),
                        PriceTier::Ultrafast => prices.ultrafast = Some(price),
                        PriceTier::Flex => prices.flex = Some(price),
                        PriceTier::Batch => prices.batch = Some(price),
                    }
                }
                if catalog.model(&id).is_none() {
                    catalog.models.push(Model {
                        id: id.clone(),
                        vendor: vendor(&id).ok_or("unknown price history model")?,
                        released: None,
                        max_output_tokens: None,
                        service_tiers: vec![],
                        prices: None,
                        price_changes: vec![],
                    });
                }
                let model = catalog
                    .models
                    .iter_mut()
                    .find(|m| m.id == id)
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

fn complete(new: &Price, old: &Price) -> bool {
    let retains = |a: Option<f64>, b: Option<f64>| b.is_none() || a.is_some();
    retains(new.cache_read, old.cache_read)
        && retains(new.cache_write_5m, old.cache_write_5m)
        && retains(new.cache_write_30m, old.cache_write_30m)
        && retains(new.cache_write_1h, old.cache_write_1h)
        && retains(new.cache_write_12h, old.cache_write_12h)
        && old.long_prompt.is_none_or(|b| {
            new.long_prompt.is_some_and(|a| {
                a.above_tokens == b.above_tokens
                    && retains(a.cache_read, b.cache_read)
                    && retains(a.cache_write_5m, b.cache_write_5m)
                    && retains(a.cache_write_1h, b.cache_write_1h)
                    && retains(a.cache_write_30m, b.cache_write_30m)
                    && retains(a.cache_write_12h, b.cache_write_12h)
            })
        })
}

fn valid(p: &Price) -> bool {
    let positive = |n: f64| n.is_finite() && n > 0.;
    positive(p.input)
        && positive(p.output)
        && [
            p.cache_read,
            p.cache_write_5m,
            p.cache_write_1h,
            p.cache_write_30m,
            p.cache_write_12h,
        ]
        .into_iter()
        .flatten()
        .all(positive)
        && p.through_tokens
            .is_none_or(|v| v > 0 && p.long_prompt.is_none())
        && p.long_prompt.is_none_or(|l| {
            l.above_tokens > 0
                && positive(l.input)
                && positive(l.output)
                && [
                    l.cache_read,
                    l.cache_write_5m,
                    l.cache_write_1h,
                    l.cache_write_30m,
                    l.cache_write_12h,
                ]
                .into_iter()
                .flatten()
                .all(positive)
        })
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
    section.find(|line| *line == header)?;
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

fn price(input: f64, output: f64) -> Price {
    Price {
        input,
        output,
        cache_read: None,
        cache_write_5m: None,
        cache_write_1h: None,
        cache_write_30m: None,
        cache_write_12h: None,
        long_prompt: None,
        through_tokens: None,
    }
}

fn long(rate: Price, above_tokens: u64) -> LongPrompt {
    LongPrompt {
        above_tokens,
        input: rate.input,
        output: rate.output,
        cache_read: rate.cache_read,
        cache_write_5m: rate.cache_write_5m,
        cache_write_1h: rate.cache_write_1h,
        cache_write_30m: rate.cache_write_30m,
        cache_write_12h: rate.cache_write_12h,
    }
}
