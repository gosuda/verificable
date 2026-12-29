//! A fixed case can be much larger than any generated one. Keep the original
//! JSON and choices independently of the command budget. For exceptional
//! sizes keep a UTF-8 prefix, the full byte count and a digest instead.
use super::{Error, Value, input, json};
use crate::testing::{harness::choices, schedule::Decision};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    io::{self, Write},
};

// The JSON input can double in size when quoted. Choices are ASCII, and
// each of the three Debug previews can expand up to sixfold in the receipt.
const MAX_FIELD: usize = 512 * 1024;
const PREFIX: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct Hash(Sha256);

impl Hash {
    pub fn json<T: Serialize>(value: &T) -> String {
        let mut hash = io::BufWriter::new(Self::default());
        serde_json::to_writer(&mut hash, value).expect("writing receipt fields to a digest");
        hash.flush().unwrap();
        hash.into_parts().0.finish()
    }

    fn finish(self) -> String {
        let mut text = String::new();
        for byte in self.0.finalize() {
            write!(text, "{byte:02x}").unwrap();
        }
        text
    }
}

impl Write for Hash {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Omission {
    bytes: usize,
    digest: String,
}

impl Omission {
    pub fn mark(self, failure: &mut Value, field: &str) {
        failure[format!("{field}_truncated")] = json!(true);
        failure[format!("{field}_bytes")] = json!(self.bytes);
        failure[format!("{field}_digest")] = json!(self.digest);
    }
}

#[derive(Default)]
struct Capture {
    data: Vec<u8>,
    bytes: usize,
    hash: Hash,
}

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self.bytes.saturating_add(bytes.len());
        let keep = bytes.len().min(MAX_FIELD - self.data.len());
        self.data.extend_from_slice(&bytes[..keep]);
        self.hash.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Capture {
    fn finish(mut self) -> (String, Option<Omission>) {
        let omitted = (self.bytes > MAX_FIELD).then(|| {
            self.data.truncate(PREFIX);
            // Only the final character of a UTF-8 prefix can be incomplete.
            if let Err(error) = std::str::from_utf8(&self.data) {
                self.data.truncate(error.valid_up_to());
            }
            Omission {
                bytes: self.bytes,
                digest: self.hash.finish(),
            }
        });
        (
            String::from_utf8(self.data).expect("JSON or encoded choices"),
            omitted,
        )
    }
}

pub(super) fn input<C: Serialize>(value: &C) -> Result<(String, Option<Omission>), Error> {
    let mut sink = Capture::default();
    serde_json::to_writer(&mut sink, value)
        .map_err(|_| Error::Input("cannot encode DST input as JSON".into()))?;
    let (text, omitted) = sink.finish();
    if omitted.is_some() {
        return Ok((text, omitted));
    }
    Ok((input::ordered(&text)?, None))
}

// The choice codec permits adjacent runs. Encode bounded chunks so that a
// large step budget need not allocate another whole trace of ranks.
pub(super) fn ranks<I: Ord>(trace: &[Decision<I>]) -> (String, Option<Omission>) {
    let mut sink = Capture::default();
    sink.write_all(b"v1-").unwrap();
    for chunk in trace.chunks(16 * 1024) {
        let ranks: Vec<_> = chunk
            .iter()
            .map(|d| {
                d.runnable
                    .binary_search(&d.chosen)
                    .expect("recorded choice") as u64
            })
            .collect();
        let encoded = choices::encode(&ranks);
        sink.write_all(encoded.strip_prefix("v1-").unwrap().as_bytes())
            .unwrap();
    }
    sink.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_chunks_can_split_a_repeated_run() {
        let decision = Decision {
            runnable: vec![1, 2],
            chosen: 2,
        };
        let trace = vec![decision; 16 * 1024 + 20];
        let (text, omitted) = ranks(&trace);
        assert!(omitted.is_none());
        assert_eq!(choices::decode(&text).unwrap(), vec![1; trace.len()]);
    }
}
