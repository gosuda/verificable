//! Crash a server in the cooperative [simulator](super::Runtime).
//!
//! [`Node::restart`] gives each boot a new mailbox and a [`Process`].
//! Spawn node tasks through [`Process::spawn`]. Plain [`super::spawn`]
//! creates independent peers that survive the crash. Keep the receiver,
//! unsent replies and other volatile state inside the node's tasks.
//! Only pass the recovered [`Disk`] and fresh application state to the
//! next boot. The simulator cannot reset globals or external handles.
//!
//! Requests wait in a FIFO mailbox. Crashing drops unread requests and
//! disconnects the old senders. A peer awaiting a [`oneshot`](super::sync::oneshot)
//! reply sees a closed channel when the node drops its last unsent reply.
//! Already sent replies remain with their peers. Peers choose whether to
//! retry on a new mailbox or use a [virtual timeout](super::time::timeout).
//! Use [`super::observe`] for message contents and application state.
//! No transport delays, automatic retries or external I/O are implied.
//!
//! ```
//! use verificable::testing::{
//!     cases::{Cases, Status},
//!     sim::{self, restart::Node, sync::oneshot},
//!     storage::{Crash, Disk},
//! };
//!
//! let report = Cases::fixed([()]).check("boot", |_| sim::Runtime::new(async {
//!     let (tx, rx) = oneshot::channel();
//!     let (node, mail) = Node::restart(Disk::new(8), |process, mut inbox| async move {
//!         let message: u8 = inbox.recv().await.unwrap();
//!         process.with_disk(|disk| {
//!             disk.create("id").unwrap();
//!             disk.write_at("id", 0, &[message]).unwrap();
//!             disk.sync_file("id").unwrap();
//!             disk.sync_dir();
//!         });
//!         tx.send(()).unwrap();
//!         std::future::pending::<()>().await;
//!     });
//!     mail.send(7).unwrap();
//!     rx.await.unwrap();
//!     let disk = node.crash(Crash::LoseAll).await;
//!     assert_eq!(disk.read("id").unwrap(), [7]);
//!     assert!(mail.is_closed());
//!     Ok(())
//! }), sim::Runtime::state);
//! assert_eq!(report.status, Status::Passed);
//! ```

use super::{
    observe, runtime, spawn,
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    task::{AbortHandle, JoinHandle},
};
use crate::testing::storage::{Crash, Disk};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

struct Boot {
    owner: Weak<runtime::Core>,
    tasks: RefCell<Vec<JoinHandle<()>>>,
    disk: RefCell<Option<Disk>>,
}

/// The supervisor's handle to one boot. Dropping it detaches the node.
/// Call [`Self::crash`] from a peer or the root to stop it and get its disk.
#[must_use = "keep this handle to crash the node"]
pub struct Node {
    boot: Rc<Boot>,
}

/// Access to the current boot from the server or one of its descendants.
/// Using a handle from a different node, boot or simulation path panics.
#[derive(Clone)]
pub struct Process {
    boot: Rc<Boot>,
}

impl Node {
    /// Boot a fresh server on an initial disk or the image returned from
    /// [`Self::crash`]. The server starts at its first scheduled poll.
    pub fn restart<M: 'static, F: Future<Output = ()> + 'static>(
        disk: Disk,
        serve: impl FnOnce(Process, UnboundedReceiver<M>) -> F + 'static,
    ) -> (Self, UnboundedSender<M>) {
        disk.observe("boot");
        let boot = Rc::new(Boot {
            owner: Rc::downgrade(&runtime::current()),
            tasks: RefCell::default(),
            disk: RefCell::new(Some(disk)),
        });
        let process = Process { boot: boot.clone() };
        let (mail, inbox) = mpsc::unbounded_channel();
        let task = spawn(async move { serve(process, inbox).await });
        observe(format!("node started {}", task.id()));
        boot.tasks.borrow_mut().push(task);
        (Self { boot }, mail)
    }

    /// Prevent any further polls of the server and its tasks. Wait for
    /// cancellation, including dropping their timers and channel endpoints,
    /// before choosing the disk image. Cancellation uses ordinary scheduler
    /// steps. Peer tasks can still run while the node is stopping.
    pub async fn crash(self, crash: Crash) -> Disk {
        let caller = runtime::current_for(&self.boot.owner).running.get();
        let tasks = self.boot.tasks.take();
        assert!(
            tasks.iter().all(|t| t.id() != caller),
            "a node cannot crash itself"
        );
        observe(format!("node crash {}", tasks[0].id()));
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            // Both a previously finished task and a cancellation are expected.
            // Task panics already fail the entire runtime.
            let _ = task.await;
        }
        let disk = self.boot.disk.take().unwrap();
        disk.crash_with(crash).await
    }
}

impl Process {
    /// Run a synchronous operation on this boot's disk. End the borrow
    /// before the next await. Nested disk borrows panic.
    pub fn with_disk<T>(&self, operation: impl FnOnce(&mut Disk) -> T) -> T {
        self.check_task();
        operation(self.boot.disk.borrow_mut().as_mut().unwrap())
    }

    /// Spawn a local child. Dropping the returned handle does not exempt
    /// it from cancellation at the next crash.
    pub fn spawn(&self, future: impl Future<Output = ()> + 'static) -> AbortHandle {
        self.check_task();
        let task = spawn(future);
        let abort = task.abort_handle();
        self.boot.tasks.borrow_mut().push(task);
        abort
    }

    fn check_task(&self) {
        let running = runtime::current_for(&self.boot.owner).running.get();
        assert!(
            self.boot
                .tasks
                .borrow()
                .iter()
                .any(|task| task.id() == running),
            "process used outside its boot"
        );
    }
}
