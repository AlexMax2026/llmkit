//! A conversation, in the terms every vendor shares.

use crate::endpoint::Dialect;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
    /// The turn as the vendor wrote it. Thinking blocks, encrypted reasoning and signatures have
    /// to go back unchanged, so this is what is sent when the next request uses the same dialect.
    /// Any other dialect gets `content`. Clear it after editing `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Native>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Native {
    pub dialect: Dialect,
    pub content: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text { text: String },
    Image(Image),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Image {
    Inline {
        /// Such as `image/png`.
        media_type: String,
        /// Base64, without a `data:` prefix.
        data: String,
    },
    Url {
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The arguments. A JSON string holding the raw text when the model wrote arguments that are
    /// not JSON, so the tool can refuse them and the model can try again.
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    /// The `id` and `name` of the call this answers.
    pub id: String,
    pub name: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    /// OpenAI has no such flag: there the text alone says what went wrong.
    #[serde(default)]
    pub is_error: bool,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Message {
        Message::of(Role::User, vec![Block::Text { text: text.into() }])
    }

    pub fn assistant(text: impl Into<String>) -> Message {
        Message::of(Role::Assistant, vec![Block::Text { text: text.into() }])
    }

    /// The answers to every call of one assistant turn. Vendors want them together.
    pub fn tool_results(results: impl IntoIterator<Item = ToolResult>) -> Message {
        Message::of(
            Role::User,
            results.into_iter().map(Block::ToolResult).collect(),
        )
    }

    pub fn of(role: Role, content: Vec<Block>) -> Message {
        Message {
            role,
            content,
            native: None,
        }
    }

    pub(crate) fn native_for(&self, dialect: Dialect) -> Option<&Value> {
        self.native
            .as_ref()
            .filter(|native| native.dialect == dialect)
            .map(|native| &native.content)
    }

    /// The text when this message is nothing but one text block.
    pub(crate) fn plain_text(&self) -> Option<&str> {
        match self.content.as_slice() {
            [Block::Text { text }] => Some(text),
            _ => None,
        }
    }
}

impl ToolCall {
    pub fn result(&self, text: impl Into<String>) -> ToolResult {
        ToolResult {
            id: self.id.clone(),
            name: self.name.clone(),
            text: text.into(),
            images: Vec::new(),
            is_error: false,
        }
    }

    pub fn failed(&self, text: impl Into<String>) -> ToolResult {
        ToolResult {
            is_error: true,
            ..self.result(text)
        }
    }
}
