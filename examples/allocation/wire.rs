// A request occupies four bytes and a reply occupies two.
use super::controller::{Op, Reply, Request};
use std::io::{self, ErrorKind};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub fn decode([id, worker, tag, version]: [u8; 4]) -> io::Result<Request> {
    let op = match (tag, version) {
        (0, 0) => Op::Claim,
        (1, v) => Op::Release(v),
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    Ok(Request { id, worker, op })
}

pub struct Frames<S>(pub S);

impl<S: AsyncRead + AsyncWrite + Unpin> Frames<S> {
    pub async fn send_request(&mut self, request: Request) -> io::Result<()> {
        let [tag, version] = match request.op {
            Op::Claim => [0, 0],
            Op::Release(version) => [1, version],
        };
        self.0
            .write_all(&[request.id, request.worker, tag, version])
            .await
    }

    pub async fn read_request(&mut self) -> io::Result<Request> {
        let mut bytes = [0; 4];
        self.0.read_exact(&mut bytes).await?;
        decode(bytes)
    }

    pub async fn send_reply(&mut self, reply: Reply) -> io::Result<()> {
        use Reply::*;
        let bytes = match reply {
            Granted(version) => [0, version],
            Released => [1, 0],
            Busy => [2, 0],
            Stale => [3, 0],
            Reused => [4, 0],
            Exhausted => [5, 0],
            Conflict => [6, 0],
        };
        self.0.write_all(&bytes).await
    }

    pub async fn read_reply(&mut self) -> io::Result<Option<Reply>> {
        use Reply::*;
        let mut bytes = [0; 2];
        // A close or reset before the first byte is ambiguous. A partial
        // frame or other I/O error is reported to the caller.
        match self.0.read(&mut bytes).await {
            Ok(0) => return Ok(None),
            Err(e) if e.kind() == ErrorKind::ConnectionReset => return Ok(None),
            Err(e) => return Err(e),
            Ok(n) => self.0.read_exact(&mut bytes[n..]).await?,
        };
        Ok(Some(match bytes {
            [0, v] if v != 0 => Granted(v),
            [1, 0] => Released,
            [2, 0] => Busy,
            [3, 0] => Stale,
            [4, 0] => Reused,
            [5, 0] => Exhausted,
            [6, 0] => Conflict,
            _ => return Err(ErrorKind::InvalidData.into()),
        }))
    }
}
