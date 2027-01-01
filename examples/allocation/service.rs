// A test service. Every run owns its database, rendezvous and audit log.
use super::{Input, Mode, connections, controller::*};
use std::{cell::RefCell, collections::BTreeMap, io, time::Duration};
use tokio::sync::{Mutex, Notify, oneshot};
use verificable::testing::sim;

enum Database {
    Live(Mutex<State>),
    Controlled(RefCell<State>),
}

#[derive(Default, Debug)]
pub struct History {
    pub initial_reads: usize,
    pub commits: Vec<State>,
    pub conflicts: usize,
    pub lost: Option<Request>,
    pub attempts: BTreeMap<u8, Vec<(Request, Option<Reply>)>>,
}

pub struct Service {
    db: Database,
    listener: Option<connections::Listener>,
    ready: Notify,
    input: Input,
    pub mode: Mode,
    pub log: RefCell<History>,
}

impl Service {
    pub async fn new(input: Input, mode: Mode, controlled: bool) -> io::Result<Self> {
        let db = if controlled {
            Database::Controlled(RefCell::default())
        } else {
            Database::Live(Mutex::default())
        };
        let listener = match mode {
            Mode::Messages | Mode::Overwrite => None,
            _ => Some(connections::Listener::new(controlled).await?),
        };
        Ok(Self {
            db,
            listener,
            ready: Notify::new(),
            input,
            mode,
            log: RefCell::default(),
        })
    }

    fn observe(&self, event: impl std::fmt::Display) {
        if matches!(self.db, Database::Controlled(_)) {
            sim::observe(event.to_string());
        }
    }

    pub async fn respond(&self, request: Request) -> Option<Reply> {
        let result = handle(self, request).await;
        let mut log = self.log.borrow_mut();
        if self.input.lose && result == Reply::Granted(1) && log.lost.is_none() {
            log.lost = Some(request);
            self.observe(format_args!("lost {request:?} {result:?}"));
            None
        } else {
            Some(result)
        }
    }

    async fn message(&self, request: Request) -> io::Result<Option<Reply>> {
        let (tx, rx) = oneshot::channel();
        let (reply, receipt) = oneshot::channel();
        let server = async move {
            let request = rx.await.expect("client sent a request");
            if let Some(value) = self.respond(request).await {
                reply.send(value).expect("client waiting");
            }
        };
        tx.send(request).expect("server waiting");
        let ((), response) = tokio::join!(biased; server, receipt);
        Ok(response.ok())
    }

    pub async fn snapshot(&self) -> State {
        match &self.db {
            Database::Live(db) => db.lock().await.clone(),
            Database::Controlled(db) => db.borrow().clone(),
        }
    }
}

impl Store for Service {
    async fn load(&self) -> State {
        let state = self.snapshot().await;
        self.observe(format_args!("load {state:?}"));
        // Hold the first snapshot until the other claimant has read it too.
        // Neither the lock nor a RefCell borrow spans the rendezvous.
        if state.version == 0 {
            self.log.borrow_mut().initial_reads += 1;
            if self.log.borrow().initial_reads == 1 {
                self.ready.notified().await;
            } else {
                self.ready.notify_one();
                match self.db {
                    Database::Live(_) => tokio::task::yield_now().await,
                    Database::Controlled(_) => sim::task::yield_now().await,
                }
            }
        }
        state
    }

    async fn compare_exchange(&self, version: u8, next: State) -> bool {
        let applied = match &self.db {
            Database::Live(db) => {
                let mut row = db.lock().await;
                if row.version != version {
                    false
                } else {
                    *row = next.clone();
                    true
                }
            }
            Database::Controlled(db) => {
                let mut row = db.borrow_mut();
                if row.version == version || self.mode == Mode::Overwrite {
                    *row = next.clone();
                    true
                } else {
                    false
                }
            }
        };
        self.observe(format_args!("CAS {version} {next:?} applied={applied}"));
        let mut log = self.log.borrow_mut();
        if applied {
            log.commits.push(next);
        } else {
            log.conflicts += 1;
        }
        applied
    }
}

impl Clock for Service {
    async fn sleep(&self, delay: Duration) {
        match self.db {
            Database::Live(_) => tokio::time::sleep(delay).await,
            Database::Controlled(_) => sim::time::sleep(delay).await,
        }
    }
}

impl Transport for Service {
    async fn send(&self, request: Request) -> io::Result<Option<Reply>> {
        self.observe(format_args!("send {request:?}"));
        let reply = match &self.listener {
            None => self.message(request).await?,
            Some(listener) => listener.send(self, request).await?,
        };
        self.observe(format_args!("received {request:?} {reply:?}"));
        self.log
            .borrow_mut()
            .attempts
            .entry(request.id)
            .or_default()
            .push((request, reply));
        Ok(reply)
    }
}
