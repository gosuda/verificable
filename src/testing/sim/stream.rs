//! Bounded in-memory byte streams for a single [simulation](super).
//!
//! Keep the application's Tokio `AsyncRead` and `AsyncWrite` code. At a
//! selected boundary, offer a small list of [actions](Action). Each call to
//! [`Stream::choose`] takes one recorded scheduler decision, even for one
//! action. Ordinary I/O adds no choice. The trace includes the offered
//! actions, selected action and transferred bytes. Use small, private inputs.
//!
//! ```
//! use tokio::io::{AsyncReadExt, AsyncWriteExt};
//! use verificable::testing::{schedule, sim::{self, stream::{listen, Action::*}}};
//!
//! let search = schedule::explore(|| sim::Runtime::new(async {
//!     let (dial, mut listener) = listen(16).unwrap();
//!     let mut client = dial.connect().unwrap();
//!     let mut server = listener.accept().await.unwrap();
//!     client.choose(&[Pass, WriteLimit(2)]).await.unwrap();
//!     client.write_all(b"ping").await.unwrap();
//!     server.choose(&[Pass, ReadLimit(1)]).await.unwrap();
//!     let mut request = [0; 4];
//!     server.read_exact(&mut request).await.unwrap();
//!     assert_eq!(&request, b"ping");
//!     Ok(())
//! }));
//! assert!(search.exhaustive());
//! assert_eq!((search.paths, search.failures), (4, 0));
//! ```
//!
//! Each connection uses [`tokio::io::duplex`]. It preserves byte order and
//! applies backpressure independently in each direction. A dropped endpoint
//! leaves its queued bytes for the peer, then EOF. Writes to a dropped peer
//! fail with `BrokenPipe`. While stalled, keep an endpoint available for
//! [`Action::Resume`] or [`Action::Reset`]. Two readers waiting for each other
//! can block the path. There are no addresses, packets, OS sockets,
//! retransmissions or implicit timeouts. Run outside any Tokio runtime.
use super::runtime::{self, Core};
use std::{
    cell::{Cell, RefCell},
    fmt,
    future::poll_fn,
    io::{self, ErrorKind},
    pin::Pin,
    rc::{Rc, Weak},
    task::{Context, Poll, Waker, ready},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex},
    sync::mpsc,
};

/// A local FIFO of incoming connections. The backlog is unbounded.
#[derive(Debug)]
pub struct Listener {
    owner: Weak<Core>,
    incoming: mpsc::UnboundedReceiver<Stream>,
}

/// A handle to one listener on this path.
#[derive(Clone, Debug)]
pub struct Connector {
    owner: Weak<Core>,
    outgoing: mpsc::UnboundedSender<Stream>,
    next: Rc<Cell<usize>>,
    capacity: usize,
}

/// Create a fresh listener. Each direction of each connection holds up to
/// `capacity` bytes. Zero capacity returns `InvalidInput`.
pub fn listen(capacity: usize) -> io::Result<(Connector, Listener)> {
    if capacity == 0 {
        return Err(ErrorKind::InvalidInput.into());
    }
    let owner = Rc::downgrade(&runtime::current());
    let (outgoing, incoming) = mpsc::unbounded_channel();
    Ok((
        Connector {
            owner: owner.clone(),
            outgoing,
            next: Rc::default(),
            capacity,
        },
        Listener { owner, incoming },
    ))
}

impl Connector {
    /// Enqueue a connection immediately. A dropped listener refuses it.
    /// Connection numbers in the trace start at zero for each listener.
    pub fn connect(&self) -> io::Result<Stream> {
        runtime::current_for(&self.owner);
        let id = self.next.get();
        let link = Rc::new(Link {
            owner: self.owner.clone(),
            id,
            flow: Cell::new(Flow::Open),
            readers: Default::default(),
        });
        let (client, server) = duplex(self.capacity);
        self.outgoing
            .send(Stream::new(link.clone(), Side::Server, server))
            .map_err(|_| ErrorKind::ConnectionRefused)?;
        self.next.set(id + 1);
        super::observe(format!("stream {id} connected capacity={}", self.capacity));
        Ok(Stream::new(link, Side::Client, client))
    }
}

impl Listener {
    /// Wait for the next connection. When all connectors have gone away and
    /// the queue is empty, return `NotConnected`. Cancellation keeps the queue.
    pub async fn accept(&mut self) -> io::Result<Stream> {
        let stream = poll_fn(|cx| {
            runtime::current_for(&self.owner);
            self.incoming.poll_recv(cx)
        })
        .await
        .ok_or(ErrorKind::NotConnected)?;
        stream.record("accepted");
        Ok(stream)
    }
}

/// One branch in a [`Stream::choose`] decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Leave the connection unchanged.
    Pass,
    /// Cap the next nonempty read on this endpoint, in bytes.
    ReadLimit(usize),
    /// Cap the next nonempty write on this endpoint, in bytes.
    WriteLimit(usize),
    /// Shut down this endpoint's write half. The other direction stays open.
    CloseWrite,
    /// Hold reads and EOF in both directions. Writes still queue up to capacity.
    Stall,
    /// Make held bytes and EOF readable again.
    Resume,
    /// Discard both directions. Further I/O fails with `ConnectionReset`.
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Open,
    Stalled,
    Reset,
}

#[derive(Debug)]
struct Link {
    owner: Weak<Core>,
    id: usize,
    flow: Cell<Flow>,
    readers: [RefCell<Option<Waker>>; 2],
}

#[derive(Clone, Copy, Debug)]
enum Side {
    Client,
    Server,
}

/// One endpoint. Use Tokio's I/O extension traits to read and write.
#[derive(Debug)]
pub struct Stream {
    link: Rc<Link>,
    side: Side,
    pipe: Option<DuplexStream>,
    read_limit: usize,
    write_limit: usize,
}

impl Drop for Stream {
    fn drop(&mut self) {
        // A later resume need not wake the last reader of a dropped endpoint.
        self.link.readers[self.side as usize].take();
    }
}

impl Stream {
    fn new(link: Rc<Link>, side: Side, pipe: DuplexStream) -> Self {
        Self {
            link,
            side,
            pipe: Some(pipe),
            read_limit: usize::MAX,
            write_limit: usize::MAX,
        }
    }

    fn check(&self) -> io::Result<()> {
        runtime::current_for(&self.link.owner);
        if self.link.flow.get() == Flow::Reset {
            return Err(ErrorKind::ConnectionReset.into());
        }
        Ok(())
    }

    fn record(&self, event: impl fmt::Display) {
        super::observe(format!("stream {} {:?} {event}", self.link.id, self.side));
    }

    /// Apply one offered action. Empty lists and zero byte limits return
    /// `InvalidInput`. A new limit replaces the previous one for that operation.
    /// Pending and zero-length transfers leave the limit in place. Dropping
    /// this future before it returns withdraws the choice without applying it.
    pub async fn choose(&mut self, actions: &[Action]) -> io::Result<Action> {
        self.check()?;
        if actions.is_empty()
            || actions
                .iter()
                .any(|a| matches!(a, Action::ReadLimit(0) | Action::WriteLimit(0)))
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        self.record(format_args!("choices {actions:?}"));
        let action = actions[super::choose(actions.len()).await];
        self.check()?; // The peer may have reset while this task was waiting.
        self.record(format_args!("chose {action:?}"));
        match action {
            Action::Pass => {}
            Action::ReadLimit(n) => self.read_limit = n,
            Action::WriteLimit(n) => self.write_limit = n,
            Action::CloseWrite => self.shutdown().await?,
            Action::Stall => self.link.flow.set(Flow::Stalled),
            Action::Resume | Action::Reset => {
                if action == Action::Reset {
                    self.link.flow.set(Flow::Reset);
                    // Dropping the pipe wakes a peer waiting inside Tokio,
                    // including a writer blocked on a full buffer.
                    self.pipe.take();
                } else {
                    self.link.flow.set(Flow::Open);
                }
                // Stalled reads have not reached the underlying pipe.
                for slot in &self.link.readers {
                    if let Some(waker) = slot.take() {
                        waker.wake();
                    }
                }
            }
        }
        Ok(action)
    }

    fn pipe(&mut self) -> Pin<&mut DuplexStream> {
        Pin::new(self.pipe.as_mut().expect("reset checked before I/O"))
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check()?;
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if self.link.flow.get() == Flow::Stalled {
            self.link.readers[self.side as usize].replace(Some(cx.waker().clone()));
            return Poll::Pending;
        }
        let size = buf.remaining().min(self.read_limit);
        let mut part = ReadBuf::new(buf.initialize_unfilled_to(size));
        ready!(self.pipe().poll_read(cx, &mut part))?;
        let bytes = part.filled();
        self.record(format_args!("read {bytes:?}"));
        if !bytes.is_empty() {
            self.read_limit = usize::MAX;
        }
        let n = bytes.len();
        buf.advance(n);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check()?;
        let size = buf.len().min(self.write_limit);
        let n = ready!(self.pipe().poll_write(cx, &buf[..size]))?;
        if n > 0 {
            self.write_limit = usize::MAX;
            self.record(format_args!("wrote {:?}", &buf[..n]));
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check()?;
        self.pipe().poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check()?;
        ready!(self.pipe().poll_shutdown(cx))?;
        self.record("closed write");
        Poll::Ready(Ok(()))
    }
}
