//! Keep dst1 byte-for-byte when it fits. dst2 carries the same JSON tuple
//! in one zlib stream. Bound both the command and its expansion.
use crate::dependencies::sha256;
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::fmt::Write;

const MAX_TOKEN: usize = 24_000;
const PAYLOAD: usize = (MAX_TOKEN - "dst1--".len() - 64) / 2;
const MAX_BODY: usize = 1024 * 1024;

fn wrap(version: &str, bytes: &[u8]) -> String {
    let mut token = format!("{version}-{}-", sha256(bytes));
    for byte in bytes {
        write!(token, "{byte:02x}").unwrap();
    }
    token
}

pub(super) fn encode(body: &[u8]) -> Option<String> {
    if body.len() <= PAYLOAD {
        return Some(wrap("dst1", body));
    }
    if body.len() > MAX_BODY {
        return None;
    }
    let mut zip = Compress::new(Compression::default(), true);
    let mut bytes = vec![0; PAYLOAD];
    let status = zip.compress(body, &mut bytes, FlushCompress::Finish).ok()?;
    (status == Status::StreamEnd && zip.total_in() == body.len() as u64)
        .then(|| wrap("dst2", &bytes[..zip.total_out() as usize]))
}

pub(super) fn decode(token: &str) -> Option<Vec<u8>> {
    if token.len() > MAX_TOKEN {
        return None;
    }
    let (version, rest) = token.split_once('-')?;
    let (digest, hex) = rest.split_once('-')?;
    if !hex.len().is_multiple_of(2)
        || !hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    if sha256(&bytes) != digest {
        return None;
    }
    match version {
        "dst1" => Some(bytes),
        "dst2" => {
            let mut zip = Decompress::new(true);
            let mut body = Vec::with_capacity(MAX_BODY);
            let status = zip
                .decompress_vec(&bytes, &mut body, FlushDecompress::Finish)
                .ok()?;
            (status == Status::StreamEnd
                && zip.total_in() == bytes.len() as u64
                && (PAYLOAD + 1..=MAX_BODY).contains(&body.len()))
            .then_some(body)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_round_trips_and_invalid_frames() {
        for len in [PAYLOAD, PAYLOAD + 1, MAX_BODY] {
            let body = vec![b'x'; len];
            let token = encode(&body).unwrap();
            assert_eq!(token.len() == MAX_TOKEN, len == PAYLOAD);
            assert_eq!(decode(&token).unwrap(), body);
            assert!(decode(&format!("{token}00")).is_none());
        }
        assert!(encode(&vec![0; MAX_BODY + 1]).is_none());
        // Supply correct checksums even for broken or over-expanding streams.
        for len in [PAYLOAD + 1, MAX_BODY + 1] {
            let mut bytes = Vec::with_capacity(PAYLOAD);
            let mut zip = Compress::new(Compression::fast(), true);
            assert_eq!(
                zip.compress_vec(&vec![0; len], &mut bytes, FlushCompress::Finish)
                    .unwrap(),
                Status::StreamEnd
            );
            assert_eq!(decode(&wrap("dst2", &bytes)).is_some(), len <= MAX_BODY);
            bytes.push(0);
            assert!(decode(&wrap("dst2", &bytes)).is_none());
            bytes.truncate(bytes.len() - 2);
            assert!(decode(&wrap("dst2", &bytes)).is_none());
        }
    }
}
