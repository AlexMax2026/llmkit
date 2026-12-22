//! JSON that keeps its keys in the order they were written.
//!
//! Vendors write a structured answer in the order of the schema's properties, so that order has to
//! reach them. [`serde_json::Value`] sorts keys. Its `preserve_order` feature would keep them, but
//! Cargo turns a feature on for the whole app, and an app may rely on sorted keys, for example
//! when it hashes JSON text.

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::Value;
use std::fmt;
use std::str::FromStr;

/// Read it from text with [`str::parse`], or from anything that serializes with [`Json::of`]. From
/// a [`Value`] the keys come sorted, because that is how the value holds them.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Object(Vec<(String, Json)>),
    Array(Vec<Json>),
    /// Null, a boolean, a number or a string.
    Scalar(Value),
}

impl Json {
    pub fn of<T: Serialize + ?Sized>(value: &T) -> Result<Json, serde_json::Error> {
        serde_json::from_str(&serde_json::to_string(value)?)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn set(&mut self, key: String, value: Json) {
        let Json::Object(entries) = self else {
            unreachable!("only called on an object");
        };
        match entries.iter_mut().find(|(name, _)| *name == key) {
            Some((_, present)) => *present = value,
            None => entries.push((key, value)),
        }
    }

    /// Fills the place a writer left for a schema. `path` is a JSON pointer without escapes.
    pub(crate) fn put(&mut self, path: &str, value: Json) {
        let mut place = self;
        for step in path.split('/').skip(1) {
            let next = match place {
                Json::Object(entries) => entries
                    .iter_mut()
                    .find(|(name, _)| name == step)
                    .map(|(_, value)| value),
                Json::Array(items) => step.parse().ok().and_then(|at: usize| items.get_mut(at)),
                Json::Scalar(_) => None,
            };
            place = next.expect("the writer made this place just before");
        }
        *place = value;
    }

    /// Objects merge, arrays append, anything else replaces.
    pub(crate) fn merge(&mut self, extra: &Value) {
        match (&mut *self, extra) {
            (Json::Object(entries), Value::Object(extra)) => {
                for (key, value) in extra {
                    match entries.iter_mut().find(|(name, _)| name == key) {
                        Some((_, present)) => present.merge(value),
                        None => entries.push((key.clone(), value.clone().into())),
                    }
                }
            }
            (Json::Array(items), Value::Array(extra)) => {
                items.extend(extra.iter().cloned().map(Json::from));
            }
            (_, extra) => *self = extra.clone().into(),
        }
    }
}

impl From<Value> for Json {
    fn from(value: Value) -> Json {
        match value {
            Value::Object(map) => Json::Object(
                map.into_iter()
                    .map(|(key, value)| (key, value.into()))
                    .collect(),
            ),
            Value::Array(items) => Json::Array(items.into_iter().map(Json::from).collect()),
            scalar => Json::Scalar(scalar),
        }
    }
}

impl FromStr for Json {
    type Err = serde_json::Error;

    fn from_str(text: &str) -> Result<Json, serde_json::Error> {
        serde_json::from_str(text)
    }
}

/// As JSON text.
impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| fmt::Error)?)
    }
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Json::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
            Json::Array(items) => items.serialize(serializer),
            Json::Scalar(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Json, D::Error> {
        deserializer.deserialize_any(Reader)
    }
}

struct Reader;

impl<'de> Visitor<'de> for Reader {
    type Value = Json;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Scalar(Value::Null))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
        Ok(Json::Scalar(value.into()))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
        Ok(Json::Scalar(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
        Ok(Json::Scalar(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Json, E> {
        Ok(Json::Scalar(value.into()))
    }

    fn visit_str<E>(self, value: &str) -> Result<Json, E> {
        Ok(Json::Scalar(value.into()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Json, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = items.next_element()? {
            out.push(item);
        }
        Ok(Json::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Json, A::Error> {
        let mut out = Json::Object(Vec::new());
        while let Some((key, value)) = entries.next_entry()? {
            out.set(key, value);
        }
        Ok(out)
    }
}
