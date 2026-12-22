//! How hard a model should think, on one scale shared by every vendor.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Ascending. `None` and `Minimal` sit side by side because OpenAI's own move from gpt-5 to
/// gpt-5.1 replaced `minimal` with `none`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub const ALL: [Effort; 7] = [
        Effort::None,
        Effort::Minimal,
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::Xhigh,
        Effort::Max,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::None => "none",
            Effort::Minimal => "minimal",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }

    /// This level, or the closest one the model takes. A tie goes to the lower level.
    pub fn nearest(self, supported: &[Effort]) -> Option<Effort> {
        supported
            .iter()
            .copied()
            .min_by_key(|level| ((*level as i8 - self as i8).abs(), *level))
    }
}

impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Effort {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Effort::ALL
            .into_iter()
            .find(|level| level.as_str() == raw)
            .ok_or_else(|| format!("unknown effort level {raw:?}"))
    }
}
