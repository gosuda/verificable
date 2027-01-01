// Copy to tests/verificable_dst.rs in a crate with Verificable's tokio
// feature. Set DEDUPLICATE to false to reproduce a 200-cent payout.
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use verificable::testing::{
    cases::Cases,
    dst::tokio,
    turmoil::hosts::{
        self,
        net::{TcpListener, TcpStream},
    },
};

const DEDUPLICATE: bool = true;

verificable::dst_test!(
    refund,
    turmoil,
    Cases::fixed([false, true]).seed(42),
    |world, cut| {
        // The store owns the request log. The buyer reads the total only
        // after receiving the reply, as an independent test observation.
        let paid = Rc::new(Cell::new(0));
        let balance = paid.clone();
        world.host("store", move || {
            let balance = balance.clone();
            async move {
                let listener = TcpListener::bind("0.0.0.0:8181").await?;
                let mut seen = std::collections::BTreeSet::new();
                loop {
                    let (mut socket, _) = listener.accept().await?;
                    let id = socket.read_u8().await?;
                    let first = seen.insert(id);
                    if first || !DEDUPLICATE {
                        balance.set(balance.get() + 100);
                    }
                    if cut && first {
                        hosts::partition_oneway("store", "buyer");
                    }
                    socket.write_u8(id).await?;
                }
            }
        });
        world.client("buyer", async move {
            for attempt in 0..2 {
                let mut socket = TcpStream::connect("store:8181").await?;
                socket.write_u8(7).await?;
                match tokio::time::timeout(Duration::from_millis(50), socket.read_u8()).await {
                    Ok(reply) => {
                        assert_eq!(reply?, 7);
                        assert_eq!(attempt, usize::from(cut));
                        if paid.get() != 100 {
                            return Err(format!("paid {} cents for request 7", paid.get()).into());
                        }
                        return Ok(());
                    }
                    Err(_) => hosts::repair_oneway("store", "buyer"),
                }
            }
            Err("request 7 received no reply".into())
        });
    }
);
