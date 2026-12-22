//! Splits a leading `<think>…</think>` off an answer. Models on local servers often write their
//! thinking that way instead of in a field of its own.

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Piece {
    Text(String),
    Thinking(String),
}

#[derive(Default)]
pub(super) struct ThinkTag {
    state: State,
    /// Text that may still turn out to be part of a tag.
    held: String,
}

#[derive(Default, PartialEq, Eq)]
enum State {
    /// Nothing but blanks so far, or the start of the opening tag.
    #[default]
    Start,
    Inside,
    /// Past the closing tag, before the answer's first letter.
    Closed,
    Answer,
}

impl ThinkTag {
    pub(super) fn push(&mut self, piece: &str) -> Vec<Piece> {
        self.held.push_str(piece);
        let mut out = Vec::new();
        if self.state == State::Start {
            let begun = self.held.trim_start();
            if let Some(rest) = begun.strip_prefix(OPEN) {
                self.held = rest.to_owned();
                self.state = State::Inside;
            } else if !OPEN.starts_with(begun) {
                self.state = State::Answer;
            }
        }
        if self.state == State::Inside {
            if let Some((thinking, rest)) = self.held.split_once(CLOSE) {
                out.push(Piece::Thinking(thinking.to_owned()));
                self.held = rest.to_owned();
                self.state = State::Closed;
            } else {
                let rest = self
                    .held
                    .split_off(self.held.len() - possible_tag(&self.held));
                out.push(Piece::Thinking(std::mem::replace(&mut self.held, rest)));
            }
        }
        if self.state == State::Closed {
            self.held = self.held.trim_start().to_owned();
            if !self.held.is_empty() {
                self.state = State::Answer;
            }
        }
        if self.state == State::Answer {
            out.push(Piece::Text(std::mem::take(&mut self.held)));
        }
        out
    }

    pub(super) fn finish(&mut self) -> Piece {
        let rest = std::mem::take(&mut self.held);
        match self.state {
            State::Inside => Piece::Thinking(rest),
            _ => Piece::Text(rest),
        }
    }
}

/// The length of the tail of `text` that may be the start of the closing tag.
fn possible_tag(text: &str) -> usize {
    (1..CLOSE.len())
        .rev()
        .find(|length| text.ends_with(&CLOSE[..*length]))
        .unwrap_or(0)
}
