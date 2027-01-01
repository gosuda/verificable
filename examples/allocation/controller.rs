// A single slot. Reject a change if the next version would wrap.
use std::{collections::BTreeMap, io, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Claim,
    Release(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u8,
    pub worker: u8,
    pub op: Op,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Granted(u8),
    Released,
    Busy,
    Stale,
    Reused,
    Exhausted,
    Conflict,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub version: u8,
    pub owner: Option<u8>,
    pub receipts: BTreeMap<u8, (Request, Reply)>,
}

// One version covers both the lease and all successful receipts.
pub fn decide(state: &mut State, request: Request) -> Reply {
    if let Some(&(previous, receipt)) = state.receipts.get(&request.id) {
        return if previous == request {
            receipt
        } else {
            Reply::Reused
        };
    }
    match request.op {
        Op::Claim if state.owner.is_some() => return Reply::Busy,
        Op::Release(version) if state.owner != Some(request.worker) || state.version != version => {
            return Reply::Stale;
        }
        _ => {}
    }
    let Some(version) = state.version.checked_add(1) else {
        return Reply::Exhausted;
    };
    state.version = version;
    let receipt = match request.op {
        Op::Claim => {
            state.owner = Some(request.worker);
            Reply::Granted(version)
        }
        Op::Release(_) => {
            state.owner = None;
            Reply::Released
        }
    };
    state.receipts.insert(request.id, (request, receipt));
    receipt
}

pub trait Store {
    async fn load(&self) -> State;
    async fn compare_exchange(&self, version: u8, next: State) -> bool;
}

pub async fn handle(store: &impl Store, request: Request) -> Reply {
    let mut state = store.load().await;
    let version = state.version;
    let result = decide(&mut state, request);
    if version != state.version && !store.compare_exchange(version, state).await {
        return Reply::Conflict;
    }
    result
}

pub trait Clock {
    async fn sleep(&self, delay: Duration);
}

pub trait Transport {
    // None means the service closed the connection without a reply.
    async fn send(&self, request: Request) -> io::Result<Option<Reply>>;
}

pub async fn execute(client: &(impl Transport + Clock), request: Request) -> io::Result<Reply> {
    match client.send(request).await? {
        Some(Reply::Conflict) | None => client.sleep(Duration::from_millis(1)).await,
        Some(reply) => return Ok(reply),
    }
    client
        .send(request)
        .await?
        .ok_or_else(|| io::Error::other("retry lost its reply"))
}
