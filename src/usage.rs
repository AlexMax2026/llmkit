//! Token counts under one convention, whichever vendor reported them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Every input token. Anthropic reports cached tokens beside its `input_tokens`, the others
    /// inside; here they are always inside.
    pub input: u64,
    /// Every output token, thinking included.
    pub output: u64,
    /// The part of `output` spent on thinking, when the vendor says.
    pub thinking: Option<u64>,
    /// The part of `input` read from a cache.
    pub cache_read: u64,
    /// The parts of `input` written to a cache, by how long the entry lives.
    pub cache_write_5m: u64,
    pub cache_write_30m: u64,
    pub cache_write_1h: u64,
    pub cache_write_12h: u64,
}

impl Usage {
    pub fn cached(&self) -> u64 {
        self.cache_read
            + self.cache_write_5m
            + self.cache_write_30m
            + self.cache_write_1h
            + self.cache_write_12h
    }

    /// Input billed at the plain rate.
    pub fn uncached_input(&self) -> u64 {
        self.input - self.cached()
    }

    pub fn total(&self) -> u64 {
        self.input + self.output
    }
}
