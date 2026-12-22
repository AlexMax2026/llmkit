use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use llmkit::catalog::Catalog;
use llmkit::endpoint::{Dialect, Endpoint};
use llmkit::message::{Block, Image, Message, Role};
use llmkit::request::{Request, Schema, Tool};
use serde_json::json;
use std::time::Duration;

pub const HELP: &str = "\
usage: llmkit test   VENDOR --model ID
       llmkit models VENDOR
       llmkit chat   VENDOR --model ID [options] PROMPT

VENDOR is anthropic, openai, openai-chat, gemini, or compatible (needs --base).
The key comes from ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY or COMPATIBLE_API_KEY.

  --base URL          another address: without a version, but with one for compatible
  --max-tokens N      default 1024
  --effort LEVEL      none, minimal, low, medium, high, xhigh or max
  --system TEXT
  --thinking          show a summary of the thinking
  --search            let the vendor search the web
  --tool              offer a tool that adds two numbers, and answer its calls
  --schema JSON       hold the answer to this JSON schema
  --image PATH        a png, jpeg, gif or webp to look at
  --timeout SECONDS   for the whole exchange
  --blocking          use the blocking client
  --cancel-after MS   stop as if by Ctrl-C";

pub enum Command {
    Test,
    Models,
    Chat,
}

pub struct Args {
    pub command: Command,
    pub endpoint: Endpoint,
    pub model: String,
    pub request: Request,
    pub blocking: bool,
    pub cancel_after: Option<Duration>,
}

impl Args {
    pub fn read(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
        let command = match args.next().as_deref() {
            Some("test") => Command::Test,
            Some("models") => Command::Models,
            Some("chat") => Command::Chat,
            Some(other) => return Err(format!("unknown command {other:?}")),
            None => return Err("no command".to_owned()),
        };
        let (dialect, address, key) = match args.next().as_deref() {
            Some("anthropic") => (
                Dialect::Anthropic,
                "https://api.anthropic.com",
                "ANTHROPIC_API_KEY",
            ),
            Some("openai") => (
                Dialect::Responses,
                "https://api.openai.com",
                "OPENAI_API_KEY",
            ),
            Some("openai-chat") => (Dialect::Chat, "https://api.openai.com", "OPENAI_API_KEY"),
            Some("gemini") => (
                Dialect::Gemini,
                "https://generativelanguage.googleapis.com",
                "GEMINI_API_KEY",
            ),
            Some("compatible") => (Dialect::ChatCompatible, "", "COMPATIBLE_API_KEY"),
            Some(other) => return Err(format!("unknown vendor {other:?}")),
            None => return Err("no vendor".to_owned()),
        };

        let mut request = Request::new("");
        request.max_tokens = Some(1024);
        let mut base = address.to_owned();
        let mut content = Vec::new();
        let mut prompt = Vec::new();
        let mut blocking = false;
        let mut cancel_after = None;
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "--base" => base = value()?,
                "--model" => request.model = value()?,
                "--max-tokens" => request.max_tokens = Some(number(&arg, &value()?)?),
                "--effort" => request.effort = Some(value()?.parse()?),
                "--system" => request.system = Some(value()?),
                "--thinking" => request.show_thinking = true,
                "--search" => request.web_search = true,
                "--tool" => request.tools = vec![adder()],
                "--schema" => {
                    request.schema = Some(Schema {
                        name: "answer".to_owned(),
                        schema: serde_json::from_str(&value()?)
                            .map_err(|error| format!("--schema is not JSON: {error}"))?,
                    });
                }
                "--image" => content.push(Block::Image(image(&value()?)?)),
                "--timeout" => {
                    request.timeout = Some(Duration::from_secs(number(&arg, &value()?)?));
                }
                "--blocking" => blocking = true,
                "--cancel-after" => {
                    cancel_after = Some(Duration::from_millis(number(&arg, &value()?)?));
                }
                option if option.starts_with("--") => {
                    return Err(format!("unknown option {option}"));
                }
                _ => prompt.push(arg),
            }
        }
        if base.is_empty() {
            return Err("compatible needs --base".to_owned());
        }
        if !matches!(command, Command::Models) && request.model.is_empty() {
            return Err("no --model".to_owned());
        }
        if matches!(command, Command::Chat) {
            if prompt.is_empty() {
                return Err("no prompt".to_owned());
            }
            content.push(Block::Text {
                text: prompt.join(" "),
            });
            request.messages = vec![Message::of(Role::User, content)];
            let caps = Catalog::builtin().caps(dialect, &request.model);
            for adjustment in request.fit(&caps) {
                eprintln!("note: {adjustment}");
            }
        }

        let key = std::env::var(key).ok();
        Ok(Args {
            command,
            endpoint: match dialect {
                Dialect::ChatCompatible => Endpoint::api_base(dialect, &base, key),
                _ => Endpoint::server_root(dialect, &base, key),
            },
            model: request.model.clone(),
            request,
            blocking,
            cancel_after,
        })
    }
}

fn number<T: std::str::FromStr>(name: &str, raw: &str) -> Result<T, String> {
    raw.parse()
        .map_err(|_| format!("{name} takes a number, not {raw:?}"))
}

fn image(path: &str) -> Result<Image, String> {
    let kind = match path
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "png",
        Some("jpg" | "jpeg") => "jpeg",
        Some("gif") => "gif",
        Some("webp") => "webp",
        _ => return Err(format!("not an image this program knows: {path}")),
    };
    let bytes = std::fs::read(path).map_err(|error| format!("couldn't read {path}: {error}"))?;
    Ok(Image::Inline {
        media_type: format!("image/{kind}"),
        data: STANDARD.encode(bytes),
    })
}

fn adder() -> Tool {
    Tool {
        name: "add".to_owned(),
        description: "Adds two numbers.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": { "a": { "type": "number" }, "b": { "type": "number" } },
            "required": ["a", "b"],
            "additionalProperties": false,
        })
        .into(),
        strict: true,
    }
}
