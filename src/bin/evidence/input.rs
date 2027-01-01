//! Keep errors independent of paths, diagnostics and arbitrary report text.
use super::{INVALID, Result};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{
    ffi::OsStr,
    fmt, fs,
    io::{self, Read},
};

pub(super) fn read(path: &OsStr, limit: u64) -> Result<Vec<u8>> {
    let input: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin().lock())
    } else {
        if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() <= limit) {
            return Err("expected a regular file within the evidence size limit");
        }
        Box::new(fs::File::open(path).map_err(|_| "cannot open evidence input")?)
    };
    let mut bytes = Vec::new();
    input
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read evidence input")?;
    if bytes.len() as u64 > limit {
        return Err("evidence input too large");
    }
    Ok(bytes)
}

// serde_json::Value normally accepts the last value of a repeated key. Require
// one interpretation at every depth, including fields omitted from the output.
struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(Json).map(Self)
    }
}

struct Json;

impl<'de> Visitor<'de> for Json {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON with unique keys")
    }

    fn visit_unit<E>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, b: bool) -> std::result::Result<Value, E> {
        Ok(b.into())
    }
    fn visit_i64<E>(self, n: i64) -> std::result::Result<Value, E> {
        Ok(n.into())
    }
    fn visit_u64<E>(self, n: u64) -> std::result::Result<Value, E> {
        Ok(n.into())
    }
    fn visit_f64<E>(self, n: f64) -> std::result::Result<Value, E> {
        Ok(n.into())
    }
    fn visit_str<E>(self, s: &str) -> std::result::Result<Value, E> {
        Ok(s.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(Unique(value)) = seq.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Value, A::Error> {
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if fields.contains_key(&key) {
                return Err(de::Error::custom("duplicate field"));
            }
            fields.insert(key, map.next_value::<Unique>()?.0);
        }
        Ok(Value::Object(fields))
    }
}

pub(super) fn parse(bytes: &[u8]) -> Result<Value> {
    let value = serde_json::from_slice::<Unique>(bytes)
        .map_err(|_| "invalid JSON, truncated input or duplicate field")?
        .0;
    value.is_object().then_some(value).ok_or(INVALID)
}
