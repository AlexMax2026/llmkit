use crate::ask;
use llmkit::endpoint::{Dialect, Endpoint};
use llmkit::ordered::Json;
use llmkit::protocol::build;
use llmkit::request::{Schema, Tool};
use serde_json::{Value, json};

/// Neither the names nor the keywords are in alphabetical order.
const SCHEMA: &str = r#"{"type":"object","properties":{"why":{"type":"string"},"verdict":{"type":"string","enum":["yes","no"]},"also":{"anyOf":[{"type":"null"},{"type":"object","properties":{"z":{"type":"number"},"a":{"type":"number"}},"required":["z","a"]}]}},"required":["why","verdict","also"],"additionalProperties":false}"#;

#[test]
fn a_schema_reaches_every_vendor_in_the_order_it_was_written() {
    for dialect in [
        Dialect::Anthropic,
        Dialect::Responses,
        Dialect::Chat,
        Dialect::ChatCompatible,
        Dialect::Gemini,
    ] {
        for strict in [false, true] {
            let mut request = ask("claude-test-6");
            request.schema = Some(Schema {
                name: "probe".to_owned(),
                schema: SCHEMA.parse().unwrap(),
            });
            let tool = |name: &str| Tool {
                name: name.to_owned(),
                description: String::new(),
                parameters: SCHEMA.parse().unwrap(),
                strict,
            };
            request.tools = vec![tool("one"), tool("two")];
            request.extra = json!({ "later": { "b": 1, "a": 2 } })
                .as_object()
                .unwrap()
                .clone();
            let endpoint = Endpoint::server_root(dialect, "https://api.test", None);
            let built = build(&endpoint, &request, false).unwrap();
            let body = built.http.body.unwrap().to_string();
            assert_eq!(body.matches(SCHEMA).count(), 3, "{dialect:?}: {body}");
        }
    }
}

#[test]
fn reads_and_writes_json_as_it_was() {
    let text = r#"{"b":[1,-2,0.5,"\"q\"",null,true,{}],"a":{"d":[],"c":""}}"#;
    let read: Json = text.parse().unwrap();
    assert_eq!(read.to_string(), text);
    assert_eq!(
        read.get("a").and_then(|a| a.get("c")),
        Some(&json!("").into())
    );
    assert_eq!(read.get("missing"), None);

    let value: Value = serde_json::from_str(text).unwrap();
    assert_eq!(serde_json::to_value(&read).unwrap(), value);
    assert_eq!(Json::from(value.clone()).to_string(), value.to_string());

    #[derive(serde::Serialize)]
    struct Declared {
        second: u8,
        first: u8,
    }
    let declared = Json::of(&Declared {
        second: 2,
        first: 1,
    })
    .unwrap();
    assert_eq!(declared.to_string(), r#"{"second":2,"first":1}"#);

    assert_eq!(
        r#"{"a":1,"b":2,"a":3}"#.parse::<Json>().unwrap().to_string(),
        r#"{"a":3,"b":2}"#
    );
    assert!("{".parse::<Json>().is_err());
}
