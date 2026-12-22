//! What a model answered.

use crate::adjustment::Adjustment;
use crate::message::{Message, ToolCall};
use crate::usage::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One piece of a streamed answer. A stream that ends well ends with exactly one `Done`.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Text(String),
    Thinking(String),
    Citation(Citation),
    /// The whole answer, tool calls included.
    Done(Box<Response>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// As the vendor reported it, often a dated version of the one asked for.
    pub model: String,
    pub text: String,
    pub thinking: String,
    /// Complete calls only. Empty unless `stop` is [`Stop::ToolUse`].
    pub tool_calls: Vec<ToolCall>,
    pub citations: Vec<Citation>,
    pub stop: Stop,
    /// Why the answer ended, in the vendor's own word, for a log. `None` when `stop` is
    /// [`Stop::Unstated`].
    pub stop_reason: Option<String>,
    /// `None` when Gemini or a server that copies a vendor did not count.
    pub usage: Option<Usage>,
    /// The tier that served the request, in the vendor's words. `fast` for Anthropic's fast mode.
    pub service_tier: Option<String>,
    /// The vendor's id for this exchange, to quote in a support request.
    pub request_id: Option<String>,
    /// The assistant turn to append before the next request.
    pub message: Message,
    /// What was changed before sending.
    pub adjustments: Vec<Adjustment>,
    /// The vendor's own final object. A Chat or Gemini stream has none, so there it is the last
    /// chunk.
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Stop {
    /// The model finished.
    End,
    StopSequence,
    /// The model waits for the results of `tool_calls`.
    ToolUse,
    /// The vendor put a long turn on hold, usually one that uses its own tools. Append `message`
    /// and send again to let it go on.
    Paused,
    /// Cut off by the request's own limit.
    MaxTokens,
    /// Cut off by the model's context window.
    ContextWindow,
    /// The model or the vendor's filter declined.
    Refusal {
        category: Option<String>,
        explanation: Option<String>,
    },
    /// The vendor could not hold the answer to the schema.
    SchemaFailed,
    /// A compatible server ended the answer without saying why.
    Unstated,
    /// A reason this crate does not know, in the vendor's words.
    Other {
        reason: String,
    },
}

impl Stop {
    /// Whether the text is the whole answer.
    pub fn is_complete(&self) -> bool {
        matches!(self, Stop::End | Stop::StopSequence | Stop::Unstated)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    pub url: String,
    pub title: String,
    /// Where in `text` the cited passage starts and ends, when the vendor says.
    pub span: Option<(u64, u64)>,
}
