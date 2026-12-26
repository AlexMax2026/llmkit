//! What is known about each model: limits and prices, read from `data/models.json`.
//!
//! The file changes far more often than the code, so an app may load a newer one at run time with
//! [`Catalog::from_json`].

use crate::adjustment::{Adjustment, Parameter};
use crate::day::Day;
use crate::effort::Effort;
use crate::endpoint::Dialect;
use crate::models::ModelInfo;
use crate::response::Response;
use crate::usage::Usage;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub as_of: Day,
    /// Where the numbers come from.
    pub sources: Vec<String>,
    pub models: Vec<Model>,
    families: Vec<Family>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub id: String,
    pub vendor: Vendor,
    pub released: Option<Day>,
    pub max_output_tokens: Option<u64>,
    /// The service tiers the model is offered at, for vendors that have them.
    #[serde(default)]
    pub service_tiers: Vec<crate::request::ServiceTier>,
    pub prices: Option<Prices>,
    /// Announced price changes, oldest first. Each replaces the whole set from its day on.
    #[serde(default)]
    pub price_changes: Vec<PriceChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Vendor {
    Anthropic,
    Openai,
    Google,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceChange {
    pub from: Day,
    pub prices: Prices,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prices {
    pub standard: Price,
    pub fast: Option<Price>,
    pub ultrafast: Option<Price>,
    pub flex: Option<Price>,
    pub batch: Option<Price>,
}

/// USD per million tokens. A missing rate leaves an answer that needs it unpriced.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: Option<f64>,
    pub cache_write_5m: Option<f64>,
    pub cache_write_30m: Option<f64>,
    pub cache_write_1h: Option<f64>,
    pub cache_write_12h: Option<f64>,
    pub long_prompt: Option<LongPrompt>,
    /// A dash for long-context pricing must not extend short rates beyond the threshold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub through_tokens: Option<u64>,
}

/// The rates a whole request pays once its prompt, cached tokens included, is over a length.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LongPrompt {
    pub above_tokens: u64,
    pub input: f64,
    pub output: f64,
    pub cache_read: Option<f64>,
    pub cache_write_5m: Option<f64>,
    pub cache_write_30m: Option<f64>,
    pub cache_write_1h: Option<f64>,
    pub cache_write_12h: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PriceTier {
    Standard,
    Fast,
    Ultrafast,
    Flex,
    Batch,
}

/// The effort levels of every model whose id matches.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Family {
    /// A model id, or the start of one followed by `*`. The longest match wins.
    ids: Vec<String>,
    efforts: Vec<Effort>,
    /// For Chat Completions, where it takes fewer levels than Responses.
    chat_efforts: Option<Vec<Effort>>,
}

/// What a model takes. [`crate::request::Request::fit`] applies it.
#[derive(Debug, Clone, PartialEq)]
pub struct Caps {
    /// `None` when unknown. Empty when the model takes no effort parameter.
    pub efforts: Option<Vec<Effort>>,
    pub temperature: bool,
    pub top_p: bool,
    pub top_k: bool,
    pub max_output_tokens: Option<u64>,
}

static BUILTIN: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::from_json(include_str!("../data/models.json"))
        .expect("data/models.json is checked by this crate's tests")
});

impl Catalog {
    /// The catalog this version of the crate was built with.
    pub fn builtin() -> &'static Catalog {
        &BUILTIN
    }

    pub fn from_json(json: &str) -> Result<Catalog, String> {
        serde_json::from_str(json).map_err(|error| format!("broken model catalog: {error}"))
    }

    /// The model with this id. A dated id finds the undated one, which is the same model.
    pub fn model(&self, id: &str) -> Option<&Model> {
        let find = |id: &str| self.models.iter().find(|model| model.id == id);
        find(id).or_else(|| find(undated(id)?))
    }

    /// What `model` takes over `dialect`, as far as this catalog knows. Add what the vendor's own
    /// model list says with [`Caps::listed`], and what it refused with [`Caps::learn`].
    pub fn caps(&self, dialect: Dialect, model: &str) -> Caps {
        let family = self.family(model);
        let efforts = match dialect {
            Dialect::ChatCompatible => None,
            Dialect::Chat => family.map(|f| f.chat_efforts.as_ref().unwrap_or(&f.efforts)),
            _ => family.map(|f| &f.efforts),
        }
        .cloned();
        let mut caps = Caps {
            efforts,
            temperature: true,
            top_p: true,
            top_k: true,
            max_output_tokens: self.model(model).and_then(|model| model.max_output_tokens),
        };
        caps.settle(dialect);
        caps
    }

    fn family(&self, model: &str) -> Option<&Family> {
        let length = |family: &Family| {
            family
                .ids
                .iter()
                .filter(|id| match id.strip_suffix('*') {
                    Some(start) => model.starts_with(start),
                    None => model == id.as_str() || undated(model) == Some(id.as_str()),
                })
                .map(String::len)
                .max()
        };
        self.families
            .iter()
            .filter_map(|family| Some((length(family)?, family)))
            .max_by_key(|(length, _)| *length)
            .map(|(_, family)| family)
    }

    /// USD for one answer on `day`. `None` when the model, the tier, or a rate the answer needs
    /// is unknown: an unknown price is never zero.
    pub fn cost(&self, model: &str, tier: PriceTier, usage: &Usage, day: Day) -> Option<f64> {
        self.prices_on(model, day)?.at(tier)?.cost(usage)
    }

    /// All known tiers for this model on the given day.
    pub fn prices_on(&self, id: &str, day: Day) -> Option<&Prices> {
        let model = self.model(id)?;
        model
            .price_changes
            .iter()
            .rfind(|change| change.from <= day)
            .map(|change| &change.prices)
            .or(model.prices.as_ref())
    }

    /// USD for the tokens of this answer, at the tier the vendor says it used. Fees beside the
    /// tokens are not in it: per web search, or for keeping the work in one region.
    pub fn response_cost(&self, response: &Response, day: Day) -> Option<f64> {
        let vendor = self.model(&response.model)?.vendor;
        let tier = PriceTier::of_service_tier(vendor, response.service_tier.as_deref())?;
        self.cost(&response.model, tier, response.usage.as_ref()?, day)
    }
}

/// `gpt-5-nano-2025-08-07` and `claude-opus-4-5-20251101` without their dates.
pub(crate) fn undated(id: &str) -> Option<&str> {
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let cut = |length: usize| {
        let (name, date) = id.split_at_checked(id.len().checked_sub(length)?)?;
        Some((name, date.strip_prefix('-')?))
    };
    if let Some((name, date)) = cut(9)
        && digits(date)
    {
        return Some(name);
    }
    let (name, date) = cut(11)?;
    let mut parts = date.split('-');
    let dated = [4, 2, 2]
        .into_iter()
        .all(|width| parts.next().is_some_and(|p| p.len() == width && digits(p)))
        && parts.next().is_none();
    dated.then_some(name)
}

impl PriceTier {
    pub const ALL: [Self; 5] = [
        Self::Standard,
        Self::Fast,
        Self::Ultrafast,
        Self::Flex,
        Self::Batch,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Fast => "Fast",
            Self::Ultrafast => "Ultrafast",
            Self::Flex => "Flex",
            Self::Batch => "Batch",
        }
    }

    /// From the tier a vendor reports. `None` for one whose price is not known.
    pub fn of_service_tier(vendor: Vendor, tier: Option<&str>) -> Option<PriceTier> {
        match tier {
            None | Some("default" | "auto" | "standard") => Some(PriceTier::Standard),
            Some("fast") => Some(PriceTier::Fast),
            Some("ultrafast") if vendor == Vendor::Openai => Some(PriceTier::Ultrafast),
            // OpenAI's older name for fast. At Anthropic it is capacity bought by contract.
            Some("priority") if vendor == Vendor::Openai => Some(PriceTier::Fast),
            Some("flex") => Some(PriceTier::Flex),
            Some("batch") => Some(PriceTier::Batch),
            Some(_) => None,
        }
    }
}

impl Prices {
    pub fn at(&self, tier: PriceTier) -> Option<&Price> {
        match tier {
            PriceTier::Standard => Some(&self.standard),
            PriceTier::Fast => self.fast.as_ref(),
            PriceTier::Ultrafast => self.ultrafast.as_ref(),
            PriceTier::Flex => self.flex.as_ref(),
            PriceTier::Batch => self.batch.as_ref(),
        }
    }
}

impl Price {
    pub fn cost(&self, usage: &Usage) -> Option<f64> {
        if self.through_tokens.is_some_and(|limit| usage.input > limit) {
            return None;
        }
        let long = self
            .long_prompt
            .filter(|long| usage.input > long.above_tokens)
            .map(|long| Price {
                input: long.input,
                output: long.output,
                cache_read: long.cache_read,
                cache_write_5m: long.cache_write_5m,
                cache_write_30m: long.cache_write_30m,
                cache_write_1h: long.cache_write_1h,
                cache_write_12h: long.cache_write_12h,
                long_prompt: None,
                through_tokens: None,
            });
        let rates = long.as_ref().unwrap_or(self);
        let mut usd = 0.0;
        for (tokens, rate) in [
            (usage.uncached_input(), Some(rates.input)),
            (usage.output, Some(rates.output)),
            (usage.cache_read, rates.cache_read),
            (usage.cache_write_5m, rates.cache_write_5m),
            (usage.cache_write_30m, rates.cache_write_30m),
            (usage.cache_write_1h, rates.cache_write_1h),
            (usage.cache_write_12h, rates.cache_write_12h),
        ] {
            if tokens > 0 {
                usd += tokens as f64 / 1_000_000.0 * rate?;
            }
        }
        Some(usd)
    }
}

impl Caps {
    /// Takes over what the vendor's own model list says, which is newer than the catalog.
    pub fn listed(mut self, dialect: Dialect, info: &ModelInfo) -> Caps {
        if let Some(efforts) = &info.efforts {
            self.efforts = Some(efforts.clone());
        }
        if let Some(limit) = info.max_output_tokens {
            self.max_output_tokens = Some(limit);
        }
        self.settle(dialect);
        self
    }

    /// Takes over what the vendor refused.
    pub fn learn(&mut self, adjustment: &Adjustment) {
        match adjustment {
            Adjustment::EffortMapped { supported, .. } => self.efforts = Some(supported.clone()),
            Adjustment::Dropped { parameter } => match parameter {
                Parameter::Effort => self.efforts = Some(Vec::new()),
                Parameter::Temperature => self.temperature = false,
                Parameter::TopP => self.top_p = false,
                Parameter::TopK => self.top_k = false,
            },
            Adjustment::MaxTokensLowered { .. } | Adjustment::SchemaUnconstrained { .. } => {}
        }
    }

    /// Anthropic takes no sampling parameters at all, OpenAI none on a model that thinks, and
    /// OpenAI has no `top_k`.
    fn settle(&mut self, dialect: Dialect) {
        let openai = matches!(dialect, Dialect::Responses | Dialect::Chat);
        let thinks = self
            .efforts
            .as_ref()
            .is_some_and(|efforts| !efforts.is_empty());
        if dialect == Dialect::Anthropic || (openai && thinks) {
            self.temperature = false;
            self.top_p = false;
            self.top_k = false;
        }
        if openai {
            self.top_k = false;
        }
    }
}
