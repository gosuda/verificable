//! A token holds one *concrete* input and the complete choice sequence.
//! Use ranks for arbitrary model IDs, with a digest over every runnable set,
//! chosen ID, observation and failure to reject changed behavior. The thread
//! worker has its own lossless trace codec. Neither form resamples a seed.
mod bounded;
mod details;
mod input;
mod token;

use super::{Error, Value, json};
use crate::testing::schedule::Decision;
use serde::{Serialize, de::DeserializeOwned};
use std::fmt::{Arguments, Debug};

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
    // Supplied only by the separate regression runner, never by a token.
    pub corpus: Option<crate::testing::corpus::Expectation>,
    digest: String,
    // A valid compressed stream may differ between encoders. On replay,
    // compare the complete decoded body and return the original command.
    original: Option<String>,
}

pub(super) fn changed() -> Error {
    Error::Input("DST replay changed input, choices, observations or failure".into())
}

// Stream observations, including changed states too large for a receipt.
pub(in crate::testing) fn digest(value: &impl Serialize) -> String {
    bounded::Hash::json(value)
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
    pub(in crate::testing) fn corpus_input(&self) -> Result<String, Error> {
        input::ordered(&self.input)
    }

    fn displayed_input(&self) -> Result<(Value, Option<Value>), Error> {
        let input = serde_json::from_str(&self.input).map_err(|_| changed())?;
        if needs_text(&input) {
            Ok((Value::String(self.input.clone()), Some(json!("json-text"))))
        } else {
            Ok((input, None))
        }
    }

    fn matches_input(&self, failure: &Value) -> bool {
        let Ok((input, encoding)) = self.displayed_input() else {
            return false;
        };
        failure.get("input") == Some(&input)
            && failure.get("input_encoding") == encoding.as_ref()
            && failure.get("input_truncated").is_none()
    }

    fn input_only(&self) -> bool {
        super::input_only(&self.engine)
            && self.schedule_seed == 0
            && self.path_seed.is_none()
            && self.choices.is_empty()
    }

    /// Real runtime retries can observe another failure on the same case.
    /// A controlled path always has to match in full.
    pub(in crate::testing) fn different_failure(&self, old: &Self) -> bool {
        self.input_only()
            && old.input_only()
            && self.engine == old.engine
            && self.package == old.package
            && self.name == old.name
            && self.seed == old.seed
            && self.input == old.input
            && self.digest != old.digest
    }

    /// Cross-check the human-readable result against the concrete replay.
    pub(in crate::testing) fn matches(&self, failure: &Value) -> bool {
        let real = super::input_only(&self.engine);
        let schedule = if real {
            self.input_only()
        } else {
            failure["schedule_seed"] == self.schedule_seed
        };
        schedule
            && self.matches_input(failure)
            && failure.get("replay_available").is_none_or(|v| v == true)
            && failure.get("replay_unavailable").is_none()
            && failure.get("choices_truncated").is_none()
            && failure.get("path_seed") == Some(&json!(self.path_seed))
            && details::matches(failure, &self.digest, real)
    }

    pub(super) fn input<C: DeserializeOwned + Serialize>(&self) -> Result<C, Error> {
        let input = serde_json::from_str(&self.input).map_err(|_| changed())?;
        let (text, omitted) = bounded::input(&input)?;
        if omitted.is_some() || text != input::ordered(&self.input)? {
            return Err(changed());
        }
        Ok(input)
    }

    fn body(&self) -> Result<String, Error> {
        serialize(&(
            &self.package,
            &self.name,
            &self.engine,
            self.seed,
            self.schedule_seed,
            self.path_seed,
            &self.input,
            &self.choices,
            &self.digest,
        ))
    }

    pub(in crate::testing) fn decode(token: &str) -> Result<Self, Error> {
        let invalid = || Error::Input("invalid DST replay token".into());
        let body = token::decode(token).ok_or_else(invalid)?;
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
            corpus: None,
            digest,
            original: Some(token.to_owned()),
        };
        if replay.body()?.as_bytes() != body {
            return Err(invalid());
        }
        Ok(replay)
    }

    // A new runtime error can change the compressed size just enough to
    // cross the command limit. Require the complete original input then.
    // A controlled replay must always return the original command.
    pub(in crate::testing) fn matches_unavailable(
        package: &str,
        name: &str,
        engine: &str,
        seed: u64,
        bad: &Value,
        retry: Option<&str>,
    ) -> bool {
        let real = super::input_only(engine);
        if let Some(saved) = retry
            && !(real
                && Self::decode(saved).is_ok_and(|old| {
                    old.input_only()
                        && old.engine == engine
                        && old.package == package
                        && old.name == name
                        && old.seed == seed
                        && old.matches_input(bad)
                        && bad["details_digest"] != old.digest
                }))
        {
            return false;
        }
        let schedule = if real {
            bad["choices"] == "" && bad.get("path_seed") == Some(&Value::Null)
        } else {
            bad["schedule_seed"].is_u64()
                && bad
                    .get("path_seed")
                    .is_some_and(|v| v.is_null() || v.is_u64())
                && bad["choices"].is_string()
        };
        schedule
            && bad.get("replay") == Some(&Value::Null)
            && bad["replay_available"] == false
            && bad["replay_unavailable"] == "recording_too_large"
            && bad["reproduced"] == false
            && bad.get("input").is_some()
            && bad["details_digest"]
                .as_str()
                .is_some_and(|digest| details::matches(bad, digest, real))
            && bad["record_digest"] == record_digest(package, name, engine, seed, bad)
    }
}

fn record_digest(package: &str, name: &str, engine: &str, seed: u64, bad: &Value) -> String {
    let mut fields = bad.clone();
    fields.as_object_mut().unwrap().remove("record_digest");
    fields.sort_all_objects();
    bounded::Hash::json(&(package, name, engine, seed, fields))
}

/// Data available for both a fresh failure and its replay.
pub(super) struct Failure {
    schedule_seed: u64,
    path_seed: Option<u64>,
    choices: String,
    omitted_choices: Option<bounded::Omission>,
    details: details::Details,
}

impl Failure {
    #[cfg(any(test, feature = "tokio"))]
    pub(super) fn input_only(reason: &str) -> Self {
        Self::new(
            0,
            None,
            String::new(),
            format_args!(""),
            format_args!(""),
            format_args!("{reason}"),
        )
    }

    pub(super) fn new(
        schedule_seed: u64,
        path_seed: Option<u64>,
        choices: String,
        trace: Arguments<'_>,
        states: Arguments<'_>,
        reason: Arguments<'_>,
    ) -> Self {
        Self {
            schedule_seed,
            path_seed,
            choices,
            omitted_choices: None,
            details: details::Details::new([trace, states, reason]),
        }
    }

    pub(super) fn model<I: Ord + Debug>(
        schedule_seed: u64,
        path_seed: Option<u64>,
        trace: &[Decision<I>],
        states: Arguments<'_>,
        reason: Arguments<'_>,
    ) -> Self {
        let (choices, omitted_choices) = bounded::ranks(trace);
        Self {
            schedule_seed,
            path_seed,
            choices,
            omitted_choices,
            details: details::Details::new([format_args!("{trace:?}"), states, reason]),
        }
    }

    pub(super) fn record<C: Serialize + DeserializeOwned + Eq>(
        self,
        ctx: &super::Context<'_>,
        input: &C,
        seed: u64,
    ) -> Result<Value, Error> {
        let [trace, states, reason] = self.details.fields;
        let (mut text, omitted_input) = bounded::input(input)?;
        let omitted = omitted_input.is_some() || self.omitted_choices.is_some();
        if let Some(expected) = &ctx.replay {
            if omitted || text != input::ordered(&expected.input)? {
                return Err(changed());
            }
            // v0.3.0 tokens used the serializer's original field order.
            text.clone_from(&expected.input);
        }
        let replay = Replay {
            package: ctx.package.into(),
            name: ctx.name.into(),
            engine: ctx.engine.into(),
            seed,
            schedule_seed: self.schedule_seed,
            path_seed: self.path_seed,
            input: text,
            choices: self.choices,
            corpus: None,
            digest: self.details.digest,
            original: None,
        };
        if omitted_input.is_none() && &replay.input::<C>()? != input {
            return Err(changed());
        }
        let (token, reproduced) = match &ctx.replay {
            Some(expected) if replay.body()? == expected.body()? => {
                (expected.original.clone(), true)
            }
            Some(expected) if !replay.different_failure(expected) => return Err(changed()),
            _ if omitted => (None, false),
            _ => (token::encode(replay.body()?.as_bytes()), false),
        };
        let (input, encoding) = if omitted_input.is_some() {
            (json!(replay.input), Some(json!("json-prefix")))
        } else {
            replay.displayed_input()?
        };
        let mut failure = json!({
            "input": input,
            "schedule_seed": replay.schedule_seed, "path_seed": replay.path_seed,
            "trace": trace, "states": states, "reason": reason,
            "replay": token, "replay_available": token.is_some(), "reproduced": reproduced,
        });
        if super::input_only(ctx.engine) {
            for key in ["schedule_seed", "trace", "states"] {
                failure[key] = Value::Null;
            }
        }
        if let Some(encoding) = encoding {
            failure["input_encoding"] = encoding;
        }
        if self.details.truncated {
            failure["details_truncated"] = json!(true);
            failure["summary_digest"] =
                json!(details::summary(&replay.digest, [&trace, &states, &reason]));
        }
        if token.is_none() {
            if let Some(info) = omitted_input {
                info.mark(&mut failure, "input");
            }
            if let Some(info) = self.omitted_choices {
                info.mark(&mut failure, "choices");
            }
            failure["replay_unavailable"] = json!("recording_too_large");
            failure["choices"] = json!(replay.choices);
            failure["details_digest"] = json!(replay.digest);
            failure["record_digest"] = json!(record_digest(
                ctx.package,
                ctx.name,
                ctx.engine,
                seed,
                &failure
            ));
        }
        Ok(failure)
    }
}
