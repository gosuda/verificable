use super::{Mode, controller::*, service::Service, wire};
use std::{io, net::Ipv4Addr};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
};
use verificable::testing::sim::stream::{self, Action::*};

pub const SHORT: &str = "one read returned an incomplete request";

// Only the negative control assumes a single read fills the request buffer.
async fn one_read(socket: &mut (impl AsyncRead + Unpin)) -> io::Result<Request> {
    let mut bytes = [0; 4];
    if socket.read(&mut bytes).await? != bytes.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, SHORT));
    }
    wire::decode(bytes)
}

// The callbacks belong to the test service. All requests, including the
// retries after a lost reply, use the same parser and controller.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    service: &Service,
    request: Request,
    (client, server): (S, S),
    after_send: impl AsyncFnOnce(&mut S) -> io::Result<()>,
    lose: impl AsyncFnOnce(&mut S) -> io::Result<()>,
) -> io::Result<Option<Reply>> {
    let mut client = wire::Frames(client);
    let mut server = wire::Frames(server);
    client.send_request(request).await?;
    let receive = async {
        if service.mode == Mode::OneRead {
            one_read(&mut server.0).await
        } else {
            server.read_request().await
        }
    };
    let (parsed, ()) = tokio::try_join!(biased; receive, after_send(&mut client.0))?;
    if let Some(reply) = service.respond(parsed).await {
        server.send_reply(reply).await?;
    } else {
        lose(&mut server.0).await?;
    }
    client.read_reply().await
}

// Keep one listener for the whole run. Only pairing endpoints is serialized.
// The workers can race as soon as their connections are established.
pub enum Listener {
    Live(Mutex<TcpListener>),
    Controlled(stream::Connector, Mutex<stream::Listener>),
}

impl Listener {
    pub async fn new(controlled: bool) -> io::Result<Self> {
        if controlled {
            let (dial, listener) = stream::listen(4)?;
            Ok(Self::Controlled(dial, Mutex::new(listener)))
        } else {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            Ok(Self::Live(Mutex::new(listener)))
        }
    }

    pub async fn send(&self, service: &Service, request: Request) -> io::Result<Option<Reply>> {
        match self {
            Self::Live(listener) => {
                let listener = listener.lock().await;
                let address = listener.local_addr()?;
                let (client, (server, peer)) =
                    tokio::try_join!(biased; TcpStream::connect(address), listener.accept())?;
                drop(listener);
                if client.local_addr()? != peer {
                    return Err(io::Error::other("unexpected loopback peer"));
                }
                exchange(
                    service,
                    request,
                    (client, server),
                    async |_| Ok(()),
                    async |s| s.shutdown().await,
                )
                .await
            }
            Self::Controlled(dial, listener) => {
                let mut listener = listener.lock().await;
                let client = dial.connect()?;
                let server = listener.accept().await?;
                drop(listener);
                controlled(service, request, client, server).await
            }
        }
    }
}

async fn controlled(
    service: &Service,
    request: Request,
    mut client: stream::Stream,
    mut server: stream::Stream,
) -> io::Result<Option<Reply>> {
    // Vary the first transfer of just the handoff claim. No new branch
    // on every remaining byte, receipt or retry.
    let handoff = request.id == 4;
    let mut stalled = false;
    if handoff {
        let cuts = match service.mode {
            Mode::NoSplits => 0,
            Mode::AllSplits => 3,
            _ => 1,
        };
        let writes = [Pass, WriteLimit(2), WriteLimit(1), WriteLimit(3)];
        let reads = [Pass, ReadLimit(1), ReadLimit(2), ReadLimit(3)];
        client.choose(&writes[..=cuts]).await?;
        server.choose(&reads[..=cuts]).await?;
        stalled = client.choose(&[Pass, Stall]).await? == Stall;
    }
    exchange(
        service,
        request,
        (client, server),
        async |client| {
            if stalled {
                client.choose(&[Resume]).await?;
            } else if handoff {
                client.choose(&[Pass, CloseWrite]).await?;
            }
            Ok(())
        },
        async |server| {
            server.choose(&[Reset, CloseWrite]).await?;
            Ok(())
        },
    )
    .await
}
