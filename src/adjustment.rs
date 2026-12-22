//! What was changed about a request before it was sent, so nothing changes silently.

use crate::effort::Effort;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Parameter {
    Effort,
    Temperature,
    TopP,
    TopK,
}

impl Parameter {
    pub fn as_str(self) -> &'static str {
        match self {
            Parameter::Effort => "effort",
            Parameter::Temperature => "temperature",
            Parameter::TopP => "top_p",
            Parameter::TopK => "top_k",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Adjustment {
    /// The model does not take this effort level, so the nearest one was sent.
    EffortMapped {
        from: Effort,
        to: Effort,
        supported: Vec<Effort>,
    },
    /// The model does not take this parameter.
    Dropped {
        parameter: Parameter,
    },
    MaxTokensLowered {
        from: u32,
        to: u32,
    },
    /// The schema is over the model's limits, so the answer is not held to it.
    SchemaUnconstrained {
        unions: usize,
        optional: usize,
    },
}

impl fmt::Display for Adjustment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Adjustment::EffortMapped { from, to, .. } => write!(f, "effort {from} sent as {to}"),
            Adjustment::Dropped { parameter } => write!(f, "{} not sent", parameter.as_str()),
            Adjustment::MaxTokensLowered { from, to } => {
                write!(f, "max_tokens {from} lowered to {to}")
            }
            Adjustment::SchemaUnconstrained { unions, optional } => write!(
                f,
                "schema not enforced: {unions} union and {optional} optional parameters"
            ),
        }
    }
}
