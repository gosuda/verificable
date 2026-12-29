//! Sort object fields in compact Serde JSON. Copy scalar tokens verbatim:
//! going through Value here would round i128 and u128 before replay.
use super::{Error, changed};
use serde::de::IgnoredAny;
use std::collections::BTreeMap;

pub(super) fn ordered(mut text: &str) -> Result<String, Error> {
    if !text.contains('{') {
        return Ok(text.to_owned());
    }
    let mut out = String::with_capacity(text.len());
    value(&mut text, &mut out, 128)?;
    if !text.is_empty() {
        return Err(changed());
    }
    Ok(out)
}

fn token<'a>(text: &mut &'a str) -> Result<&'a str, Error> {
    let mut tokens = serde_json::Deserializer::from_str(text).into_iter::<IgnoredAny>();
    tokens.next().and_then(Result::ok).ok_or_else(changed)?;
    let (part, rest) = text.split_at(tokens.byte_offset());
    *text = rest;
    Ok(part)
}

fn value(text: &mut &str, out: &mut String, depth: usize) -> Result<(), Error> {
    let next = depth.checked_sub(1).ok_or_else(changed)?;
    if let Some(rest) = text.strip_prefix('{') {
        *text = rest;
        let mut entries = BTreeMap::new();
        while !text.starts_with('}') {
            if !entries.is_empty() {
                *text = text.strip_prefix(',').ok_or_else(changed)?;
            }
            let key = token(text)?;
            let name: String = serde_json::from_str(key).map_err(|_| changed())?;
            *text = text.strip_prefix(':').ok_or_else(changed)?;
            let mut field = String::new();
            value(text, &mut field, next)?;
            if entries.insert(name, (key, field)).is_some() {
                return Err(changed());
            }
        }
        *text = &text[1..];
        out.push('{');
        for (i, (key, field)) in entries.into_values().enumerate() {
            if i != 0 {
                out.push(',');
            }
            out.push_str(key);
            out.push(':');
            out.push_str(&field);
        }
        out.push('}');
    } else if let Some(rest) = text.strip_prefix('[') {
        *text = rest;
        out.push('[');
        if !text.starts_with(']') {
            value(text, out, next)?;
            while let Some(rest) = text.strip_prefix(',') {
                *text = rest;
                out.push(',');
                value(text, out, next)?;
            }
        }
        *text = text.strip_prefix(']').ok_or_else(changed)?;
        out.push(']');
    } else {
        out.push_str(token(text)?);
    }
    Ok(())
}
