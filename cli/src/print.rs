//! The answer goes to standard output, everything about it to standard error.

use crate::today;
use llmkit::catalog::Catalog;
use llmkit::models::ModelInfo;
use llmkit::response::{Event, Response, Stop};
use llmkit::usage::Usage;
use std::io::Write;
use std::time::{Duration, Instant};

pub struct Printer {
    start: Instant,
    first: Option<Duration>,
    thinking: bool,
}

impl Printer {
    pub fn start() -> Printer {
        Printer {
            start: Instant::now(),
            first: None,
            thinking: false,
        }
    }

    /// Prints the event. Gives back the whole answer once it is there.
    pub fn take(&mut self, event: Event) -> Option<Box<Response>> {
        self.first.get_or_insert(self.start.elapsed());
        match event {
            Event::Thinking(text) => {
                if !std::mem::replace(&mut self.thinking, true) {
                    eprint!("thinking: ");
                }
                eprint!("{text}");
            }
            Event::Text(text) => {
                if std::mem::take(&mut self.thinking) {
                    eprintln!();
                }
                print!("{text}");
                std::io::stdout().flush().expect("standard output is open");
            }
            Event::Citation(citation) => eprint!("[{}]", citation.url),
            Event::Done(answer) => {
                println!();
                summary(&answer);
                let first = self.first.unwrap_or_default().as_millis();
                eprintln!(
                    "time:   {first} ms to the first word, {} ms in all",
                    self.start.elapsed().as_millis()
                );
                return Some(answer);
            }
        }
        None
    }
}

fn summary(answer: &Response) {
    eprintln!("model:  {}", answer.model);
    eprintln!("stop:   {}", stop(&answer.stop));
    for call in &answer.tool_calls {
        eprintln!("call:   {} {}", call.name, call.input);
    }
    match &answer.usage {
        Some(usage) => eprintln!("tokens: {}", tokens(usage)),
        None => eprintln!("tokens: not reported"),
    }
    match Catalog::builtin().response_cost(answer, today()) {
        Some(usd) => eprintln!("cost:   ${usd:.6}"),
        None => eprintln!("cost:   unknown"),
    }
    if let Some(id) = &answer.request_id {
        eprintln!("id:     {id}");
    }
    for adjustment in &answer.adjustments {
        eprintln!("note:   {adjustment}");
    }
}

fn stop(stop: &Stop) -> String {
    match stop {
        Stop::End => "finished".to_owned(),
        Stop::StopSequence => "stop sequence".to_owned(),
        Stop::ToolUse => "waits for a tool".to_owned(),
        Stop::Paused => "paused by the vendor".to_owned(),
        Stop::MaxTokens => "cut off at max tokens".to_owned(),
        Stop::ContextWindow => "cut off at the context window".to_owned(),
        Stop::Refusal {
            category,
            explanation,
        } => format!(
            "declined ({}) {}",
            category.as_deref().unwrap_or("no category"),
            explanation.as_deref().unwrap_or_default()
        ),
        Stop::SchemaFailed => "the vendor could not follow the schema".to_owned(),
        Stop::Unstated => "ended without a reason".to_owned(),
        Stop::Other { reason } => reason.clone(),
    }
}

fn tokens(usage: &Usage) -> String {
    let mut line = format!("{} in", usage.input);
    let written = usage.cached() - usage.cache_read;
    for (count, what) in [
        (usage.cache_read, "from cache"),
        (written, "written to cache"),
    ] {
        if count > 0 {
            line += &format!(", {count} {what}");
        }
    }
    line += &format!("; {} out", usage.output);
    if let Some(thinking) = usage.thinking.filter(|count| *count > 0) {
        line += &format!(", {thinking} thinking");
    }
    line
}

pub fn tested(answer: &Response) {
    println!("{}", answer.text.trim());
    summary(answer);
}

pub fn models(models: &[ModelInfo]) {
    for model in models {
        print!("{}", model.id);
        if let Some(day) = model.released.or(model.created) {
            print!("  {day}");
        }
        if let Some(limit) = model.context_tokens {
            print!("  {limit} context");
        }
        if let Some(limit) = model.max_output_tokens {
            print!("  {limit} output");
        }
        if let Some(price) = Catalog::builtin()
            .model(&model.id)
            .and_then(|known| known.prices.as_ref())
        {
            print!("  ${} / ${}", price.standard.input, price.standard.output);
        }
        println!();
    }
    eprintln!("{} models", models.len());
}
