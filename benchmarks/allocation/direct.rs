// Smoke test for the Tokio-only sources recovered by reversing port.diff.
// The controller and frame parser come from the example.
#![forbid(unsafe_code)]
mod controller {
    include!("controller.rs");
}
mod wire {
    include!("wire.rs");
}

use controller::{Op, Reply, Request, State, execute, handle};
use std::{
    cell::{Cell, RefCell},
    io,
    net::Ipv4Addr,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
};

struct Direct {
    row: RefCell<State>,
    calls: Cell<usize>,
}

impl Direct {
    async fn load(&self) -> State {
        self.row.borrow().clone()
    }

    async fn compare_exchange(&self, version: u8, next: State) -> bool {
        let mut row = self.row.borrow_mut();
        if row.version != version {
            return false;
        }
        *row = next;
        true
    }

    async fn send(&self, request: Request) -> io::Result<Option<Reply>> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let (client, (server, peer)) =
            tokio::try_join!(biased; TcpStream::connect(address), listener.accept())?;
        assert_eq!(client.local_addr()?, peer);
        let mut client = wire::Frames(client);
        let mut server = wire::Frames(server);
        client.send_request(request).await?;
        let reply = handle(self, server.read_request().await?).await;
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() == 1 {
            server.0.shutdown().await?;
        } else {
            server.send_reply(reply).await?;
        }
        client.read_reply().await
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let direct = Direct {
        row: RefCell::default(),
        calls: Cell::default(),
    };
    let request = Request {
        id: 1,
        worker: 7,
        op: Op::Claim,
    };
    assert_eq!(execute(&direct, request).await?, Reply::Granted(1));
    assert_eq!(direct.calls.get(), 2);
    let state = direct.load().await;
    assert_eq!(
        (state.version, state.owner, state.receipts.len()),
        (1, Some(7), 1)
    );
    Ok(())
}
