//! Small readers over vendor JSON.

use crate::error::Error;
use serde_json::{Map, Value};

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

/// The text under `key`, unless it is empty.
pub(crate) fn filled<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    text(value, key).filter(|text| !text.is_empty())
}

pub(crate) fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A token count. Absent and `null` are both "not reported"; anything else that is not a
/// non-negative integer is an error.
pub(crate) fn count(value: &Value, key: &str) -> Result<Option<u64>, Error> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(found) => found
            .as_u64()
            .map(Some)
            .ok_or_else(|| Error::protocol(format!("{key} is not a token count"), value)),
    }
}

pub(crate) fn parse(raw: &str) -> Result<Value, Error> {
    serde_json::from_str(raw)
        .map_err(|error| Error::protocol(format!("the server sent broken JSON: {error}"), raw))
}

/// One event of a stream. Only an object can be written to by key: on anything else that panics.
pub(crate) fn parse_event(raw: &str) -> Result<Value, Error> {
    let event = parse(raw)?;
    if event.is_object() {
        Ok(event)
    } else {
        Err(Error::protocol(
            "the server sent an event that is not an object",
            raw,
        ))
    }
}

/// `value` when it is an object, else an empty one.
pub(crate) fn object(value: Value) -> Value {
    if value.is_object() {
        value
    } else {
        Value::Object(Map::new())
    }
}

/// The first entry of the list under `key`, else null.
pub(crate) fn first<'a>(value: &'a Value, key: &str) -> &'a Value {
    list(value, key).first().unwrap_or(&Value::Null)
}

/// Tool arguments arrive as JSON inside a string, and a call without any may send nothing.
pub(crate) fn arguments(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return Value::Object(Map::new());
    }
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}
