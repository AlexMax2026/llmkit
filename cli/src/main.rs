//! `llmkit test | models | chat`: everything the crate does, from a terminal.

mod args;
mod print;

use args::{Args, Command};
use llmkit::blocking;
use llmkit::client;
use llmkit::day::Day;
use llmkit::error::Error;
use llmkit::message::{Block, Message, ToolCall, ToolResult};
use llmkit::request::Request;
use llmkit::response::{Response, Stop};
use llmkit::usage::Usage;
use print::Printer;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

fn main() -> ExitCode {
    let args = match Args::read(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}\n\n{}", args::HELP);
            return ExitCode::from(2);
        }
    };
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let result = if args.blocking {
        let stop = Arc::new(AtomicBool::new(false));
        runtime.spawn({
            let (stop, after) = (stop.clone(), args.cancel_after);
            async move {
                interrupted(after).await;
                stop.store(true, Ordering::Relaxed);
            }
        });
        blocking::Client::new(http())
            .map_err(Error::Invalid)
            .and_then(|client| run_blocking(&client, args, &|| stop.load(Ordering::Relaxed)))
    } else {
        runtime.block_on(async {
            let client = client::Client::new(http().build().expect("an HTTP client"));
            let after = args.cancel_after;
            tokio::select! {
                result = run(&client, args) => result,
                () = interrupted(after) => Err(Error::Cancelled),
            }
        })
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Cancelled) => {
            eprintln!("\ncancelled");
            ExitCode::from(130)
        }
        Err(error) => {
            eprintln!("\nerror: {error}");
            if error.is_retryable() {
                eprintln!("trying again may help");
            }
            ExitCode::FAILURE
        }
    }
}

fn http() -> reqwest::ClientBuilder {
    reqwest::Client::builder().connect_timeout(Duration::from_secs(30))
}

/// Resolves on Ctrl-C, or after a time chosen to test exactly that.
async fn interrupted(after: Option<Duration>) {
    let ctrl_c = async { tokio::signal::ctrl_c().await.expect("a signal handler") };
    match after {
        Some(after) => tokio::select! {
            () = ctrl_c => {},
            () = tokio::time::sleep(after) => {},
        },
        None => ctrl_c.await,
    }
}

/// Says what was counted before a stream was stopped, however it was stopped.
struct Spent(Option<Usage>);

impl Drop for Spent {
    fn drop(&mut self) {
        if let Some(usage) = self.0 {
            eprintln!("\nstopped after {} input tokens", usage.input);
        }
    }
}

async fn run(client: &client::Client, args: Args) -> Result<(), Error> {
    let endpoint = args.endpoint;
    match args.command {
        Command::Models => print::models(&client.models(&endpoint).await?),
        Command::Test => print::tested(&client.test(&endpoint, &args.model).await?),
        Command::Chat => {
            let mut request = args.request;
            loop {
                let mut printer = Printer::start();
                let mut stream = client.stream(&endpoint, &request).await?;
                let mut spent = Spent(None);
                let mut answer = None;
                while let Some(event) = stream.next().await {
                    spent.0 = stream.usage();
                    answer = printer.take(event?);
                }
                spent.0 = None;
                if !goes_on(&mut request, answer) {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn run_blocking(
    client: &blocking::Client,
    args: Args,
    stop: &dyn Fn() -> bool,
) -> Result<(), Error> {
    let endpoint = args.endpoint;
    match args.command {
        Command::Models => print::models(&client.models(&endpoint, stop)?),
        Command::Test => print::tested(&client.test(&endpoint, &args.model, stop)?),
        Command::Chat => {
            let mut request = args.request;
            loop {
                let mut printer = Printer::start();
                let mut stream = client.stream(&endpoint, &request, stop)?;
                let mut spent = Spent(None);
                let mut answer = None;
                while let Some(event) = stream.next(stop) {
                    spent.0 = stream.usage();
                    answer = printer.take(event?);
                }
                spent.0 = None;
                if !goes_on(&mut request, answer) {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Runs the tools an answer asks for and adds the results, for the model to go on from.
fn goes_on(request: &mut Request, answer: Option<Box<Response>>) -> bool {
    let Some(answer) = answer.filter(|answer| answer.stop == Stop::ToolUse) else {
        return false;
    };
    let results: Vec<ToolResult> = answer.tool_calls.iter().map(add).collect();
    request.messages.push(answer.message);
    let results = Message::tool_results(results);
    for block in &results.content {
        if let Block::ToolResult(result) = block {
            eprintln!("  {} -> {}", result.name, result.text);
        }
    }
    request.messages.push(results);
    true
}

/// The one tool `--tool` offers.
fn add(call: &ToolCall) -> ToolResult {
    let number = |key: &str| call.input.get(key).and_then(serde_json::Value::as_f64);
    match (number("a"), number("b")) {
        (Some(a), Some(b)) => call.result((a + b).to_string()),
        _ => call.failed("a and b have to be numbers"),
    }
}

fn today() -> Day {
    Day::of(SystemTime::now())
}
