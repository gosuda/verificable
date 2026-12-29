//! A token holds one *concrete* input and the complete choice sequence.
//! Use ranks for arbitrary model IDs, with a digest over every runnable set,
//! chosen ID, observation and failure to reject changed behavior. The thread
//! worker has its own lossless trace codec. Neither form resamples a seed.
use super::{Error, Value, json};
use crate::dependencies::sha256;
use serde::{Serialize, de::DeserializeOwned};
use std::fmt::Write;

pub(super) const MAX_TOKEN: usize = 24_000;

#[derive(Debug)]
pub(in crate::testing) struct Replay {
    pub package: String,
    pub name: String,
    pub engine: String,
    pub seed: u64,
    pub schedule_seed: u64,
    pub path_seed: Option<u64>,
    input: String,
    pub choices: String,
    digest: String,
}

pub(super) fn changed() -> Error {
    Error::Input("DST replay changed input, choices, observations or failure".into())
}

pub(super) fn serialize<C: Serialize>(input: &C) -> Result<String, Error> {
    serde_json::to_string(input).map_err(|_| Error::Input("cannot encode DST input as JSON".into()))
}

// Value rounds integers outside i64/u64 to f64. Include the endpoints
// because e.g. i64::MIN - 1 rounds to i64::MIN as a float.
fn needs_text(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(needs_text),
        Value::Object(fields) => fields.values().any(needs_text),
        Value::Number(n) if !n.is_i64() && !n.is_u64() => n
            .as_f64()
            .is_some_and(|x| x <= i64::MIN as f64 || x >= u64::MAX as f64),
        _ => false,
    }
}

impl Replay {
    pub(in crate::testing) fn same_input(&self, other: &Self) -> bool {
        self.input == other.input && self.seed == other.seed
    }

    fn displayed_input(&self) -> Result<(Value, Option<Value>), Error> {
        let input = serde_json::from_str(&self.input).map_err(|_| changed())?;
        if needs_text(&input) {
            Ok((Value::String(self.input.clone()), Some(json!("json-text"))))
        } else {
            Ok((input, None))
        }
    }

    /// Cross-check the human-readable result against the concrete replay.
    pub(in crate::testing) fn matches(&self, failure: &Value) -> bool {
        let real = self.engine == "tokio";
        let fields = if real {
            if self.schedule_seed != 0
                || self.path_seed.is_some()
                || !self.choices.is_empty()
                || ["schedule_seed", "trace", "states"]
                    .iter()
                    .any(|&key| failure.get(key) != Some(&Value::Null))
            {
                return false;
            }
            [Some(""), Some(""), failure["reason"].as_str()]
        } else {
            ["trace", "states", "reason"].map(|key| failure[key].as_str())
        };
        if fields.iter().any(Option::is_none) {
            return false;
        }
        let Ok((input, encoding)) = self.displayed_input() else {
            return false;
        };
        failure.get("input") == Some(&input)
            && failure.get("input_encoding") == encoding.as_ref()
            && (real || failure["schedule_seed"] == self.schedule_seed)
            && failure.get("path_seed") == Some(&json!(self.path_seed))
            && sha256(json!(fields).to_string().as_bytes()) == self.digest
    }

    pub(super) fn input<C: DeserializeOwned + Serialize>(&self) -> Result<C, Error> {
        let input = serde_json::from_str(&self.input).map_err(|_| changed())?;
        if serialize(&input)? != self.input {
            return Err(changed());
        }
        Ok(input)
    }

    fn encode(&self) -> Result<String, Error> {
        let body = serialize(&(
            &self.package,
            &self.name,
            &self.engine,
            self.seed,
            self.schedule_seed,
            self.path_seed,
            &self.input,
            &self.choices,
            &self.digest,
        ))?;
        let mut token = format!("dst1-{}-", sha256(body.as_bytes()));
        if token.len() + body.len() * 2 > MAX_TOKEN {
            return Err(Error::Input(
                "DST recording too large for a replay command".into(),
            ));
        }
        for byte in body.bytes() {
            write!(token, "{byte:02x}").unwrap();
        }
        Ok(token)
    }

    pub(in crate::testing) fn decode(token: &str) -> Result<Self, Error> {
        let invalid = || Error::Input("invalid DST replay token".into());
        let (digest, hex) = token
            .strip_prefix("dst1-")
            .and_then(|s| s.split_once('-'))
            .ok_or_else(invalid)?;
        if token.len() > MAX_TOKEN || !hex.is_ascii() || !hex.len().is_multiple_of(2) {
            return Err(invalid());
        }
        let body = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| invalid()))
            .collect::<Result<Vec<_>, _>>()?;
        if sha256(&body) != digest {
            return Err(invalid());
        }
        let (package, name, engine, seed, schedule_seed, path_seed, input, choices, digest) =
            serde_json::from_slice(&body).map_err(|_| invalid())?;
        let replay = Self {
            package,
            name,
            engine,
            seed,
            schedule_seed,
            path_seed,
            input,
            choices,
            digest,
        };
        if replay.encode()? != token {
            return Err(invalid());
        }
        Ok(replay)
    }
}

/// Data available for both a fresh failure and its replay.
pub(super) struct Failure {
    pub schedule_seed: u64,
    pub path_seed: Option<u64>,
    pub choices: String,
    pub trace: String,
    pub states: String,
    pub reason: String,
}

impl Failure {
    #[cfg(feature = "tokio")]
    pub(super) fn input_only(reason: &str) -> Self {
        Self {
            schedule_seed: 0,
            path_seed: None,
            choices: String::new(),
            trace: String::new(),
            states: String::new(),
            reason: reason.to_owned(),
        }
    }

    pub(super) fn record<C: Serialize + DeserializeOwned + Eq>(
        self,
        ctx: &super::Context<'_>,
        input: &C,
        seed: u64,
    ) -> Result<Value, Error> {
        let digest = sha256(serialize(&(&self.trace, &self.states, &self.reason))?.as_bytes());
        let replay = Replay {
            package: ctx.package.into(),
            name: ctx.name.into(),
            engine: ctx.engine.into(),
            seed,
            schedule_seed: self.schedule_seed,
            path_seed: self.path_seed,
            input: serialize(input)?,
            choices: self.choices,
            digest,
        };
        if &replay.input::<C>()? != input {
            return Err(changed());
        }
        let token = replay.encode()?;
        let reproduced = match &ctx.replay {
            None => false,
            Some(expected) if token == expected.encode()? => true,
            Some(expected) if ctx.engine == "tokio" && expected.same_input(&replay) => false,
            Some(_) => return Err(changed()),
        };
        let (input, encoding) = replay.displayed_input()?;
        let mut failure = json!({
            "input": input,
            "schedule_seed": replay.schedule_seed, "path_seed": replay.path_seed,
            "trace": self.trace, "states": self.states, "reason": self.reason,
            "replay": token, "reproduced": reproduced,
        });
        if ctx.engine == "tokio" {
            for key in ["schedule_seed", "trace", "states"] {
                failure[key] = Value::Null;
            }
        }
        if let Some(encoding) = encoding {
            failure["input_encoding"] = encoding;
        }
        Ok(failure)
    }
}
