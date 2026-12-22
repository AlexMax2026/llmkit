//! Bytes in, server-sent events out.

/// One event: the name the server gave it, empty when it gave none, and its data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub name: String,
    pub data: String,
}

/// Takes the body in whatever pieces the network delivers. A piece may end inside a line, inside
/// a line break or inside a character: text is decoded only once its line is complete.
#[derive(Default)]
pub struct Feed {
    pending: Vec<u8>,
    /// How much of `pending` is known to hold no line break.
    scanned: usize,
    name: String,
    data: Option<String>,
}

impl Feed {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut start = 0;
        while let Some(at) = self.pending[self.scanned..]
            .iter()
            .position(|byte| matches!(byte, b'\n' | b'\r'))
        {
            let end = self.scanned + at;
            let mut next = end + 1;
            if self.pending[end] == b'\r' {
                match self.pending.get(next) {
                    Some(b'\n') => next += 1,
                    Some(_) => {}
                    // The other half of this line break may still be on its way.
                    None => break,
                }
            }
            let line = String::from_utf8_lossy(&self.pending[start..end]).into_owned();
            events.extend(self.line(&line));
            start = next;
            self.scanned = next;
        }
        self.pending.drain(..start);
        // A carriage return at the very end has to be looked at again.
        self.scanned = self.pending.len() - usize::from(self.pending.ends_with(b"\r"));
        events
    }

    /// The last event, when the server closed without the blank line that ends one.
    pub fn finish(&mut self) -> Option<SseEvent> {
        let rest = std::mem::take(&mut self.pending);
        self.scanned = 0;
        let line = String::from_utf8_lossy(&rest).into_owned();
        self.line(line.trim_end_matches('\r'))
            .or_else(|| self.take())
    }

    fn line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.take();
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field.trim_start_matches('\u{feff}') {
            "event" => self.name = value.to_owned(),
            "data" => match &mut self.data {
                Some(data) => {
                    data.push('\n');
                    data.push_str(value);
                }
                None => self.data = Some(value.to_owned()),
            },
            // An empty field is a comment, which some servers send to keep the connection open.
            _ => {}
        }
        None
    }

    fn take(&mut self) -> Option<SseEvent> {
        let name = std::mem::take(&mut self.name);
        let data = self.data.take().filter(|data| !data.is_empty())?;
        Some(SseEvent { name, data })
    }
}
