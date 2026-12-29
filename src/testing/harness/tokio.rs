//! Takes the place of tokio in the tested file.
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use verificable_runtime::{choices::Source, flavor, rt::Arb};

/// Waits once, and is ready to continue at the same time.
struct Once(bool);

impl Future for Once {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if std::mem::replace(&mut self.0, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

pub mod task {
    pub async fn yield_now() {
        super::Once(false).await;
    }
}

pub mod sync {
    use super::*;
    use std::{
        cell::{RefCell, UnsafeCell},
        collections::VecDeque,
        fmt,
        ops::{Deref, DerefMut},
        task::Waker,
    };

    /// As in tokio, waiting tasks get the lock in the order they asked, and
    /// a released lock goes directly to the first of them.
    pub struct Mutex<T: ?Sized> {
        queue: RefCell<Queue>,
        value: UnsafeCell<T>,
    }

    struct Queue {
        held: bool,
        next: u64,
        waiting: VecDeque<(u64, Waker)>,
        /// The waiter that owns the lock but did not continue yet.
        granted: Option<u64>,
    }

    // Every call of a test runs on one thread of the operating system. These
    // bounds are the same as in tokio, so the same code compiles.
    unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}
    unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Self {
                queue: RefCell::new(Queue {
                    held: false,
                    next: 0,
                    waiting: VecDeque::new(),
                    granted: None,
                }),
                value: UnsafeCell::new(value),
            }
        }

        pub const fn const_new(value: T) -> Self {
            Self::new(value)
        }

        pub fn into_inner(self) -> T {
            self.value.into_inner()
        }
    }

    impl<T: ?Sized> Mutex<T> {
        pub async fn lock(&self) -> MutexGuard<'_, T> {
            // Before it asks for the lock, tokio waits here if the task used
            // up its budget. That can happen at any lock, even a free one.
            Once(false).await;
            flavor::pause();
            Acquire {
                lock: self,
                ticket: None,
            }
            .await;
            MutexGuard { lock: self }
        }

        pub fn try_lock(&self) -> Result<MutexGuard<'_, T>, TryLockError> {
            flavor::pause();
            let mut queue = self.queue.borrow_mut();
            match std::mem::replace(&mut queue.held, true) {
                true => Err(TryLockError(())),
                false => Ok(MutexGuard { lock: self }),
            }
        }

        pub fn get_mut(&mut self) -> &mut T {
            self.value.get_mut()
        }

        fn release(&self) {
            let mut queue = self.queue.borrow_mut();
            let next = queue.waiting.pop_front();
            queue.held = next.is_some();
            queue.granted = next.as_ref().map(|(ticket, _)| *ticket);
            drop(queue);
            if let Some((_, waker)) = next {
                waker.wake();
            }
        }
    }

    struct Acquire<'a, T: ?Sized> {
        lock: &'a Mutex<T>,
        ticket: Option<u64>,
    }

    impl<T: ?Sized> Future for Acquire<'_, T> {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            let mut queue = self.lock.queue.borrow_mut();
            match self.ticket {
                Some(ticket) if queue.granted == Some(ticket) => {
                    queue.granted = None;
                    drop(queue);
                    self.ticket = None;
                    Poll::Ready(())
                }
                Some(ticket) => {
                    for (waiting, waker) in &mut queue.waiting {
                        if *waiting == ticket {
                            waker.clone_from(cx.waker());
                        }
                    }
                    Poll::Pending
                }
                None if !queue.held => {
                    queue.held = true;
                    Poll::Ready(())
                }
                None => {
                    let ticket = queue.next;
                    queue.next += 1;
                    queue.waiting.push_back((ticket, cx.waker().clone()));
                    drop(queue);
                    self.ticket = Some(ticket);
                    Poll::Pending
                }
            }
        }
    }

    /// A dropped waiter leaves the queue. If it already owned the lock, the
    /// next waiter gets it.
    impl<T: ?Sized> Drop for Acquire<'_, T> {
        fn drop(&mut self) {
            let Some(ticket) = self.ticket else { return };
            let mut queue = self.lock.queue.borrow_mut();
            queue.waiting.retain(|(waiting, _)| *waiting != ticket);
            if queue.granted == Some(ticket) {
                queue.granted = None;
                drop(queue);
                self.lock.release();
            }
        }
    }

    pub struct MutexGuard<'a, T: ?Sized> {
        lock: &'a Mutex<T>,
    }

    unsafe impl<T: ?Sized + Send + Sync> Sync for MutexGuard<'_, T> {}

    impl<T: ?Sized> Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            unsafe { &*self.lock.value.get() }
        }
    }

    impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            unsafe { &mut *self.lock.value.get() }
        }
    }

    impl<T: ?Sized> Drop for MutexGuard<'_, T> {
        fn drop(&mut self) {
            self.lock.release();
            flavor::pause();
        }
    }

    impl<T: ?Sized + fmt::Debug> fmt::Debug for MutexGuard<'_, T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Debug::fmt(&**self, f)
        }
    }

    impl<T: ?Sized + fmt::Display> fmt::Display for MutexGuard<'_, T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Display::fmt(&**self, f)
        }
    }

    #[derive(Debug)]
    pub struct TryLockError(());

    impl fmt::Display for TryLockError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("operation would block")
        }
    }

    impl std::error::Error for TryLockError {}

    impl<T> From<T> for Mutex<T> {
        fn from(value: T) -> Self {
            Self::new(value)
        }
    }

    impl<T: Default> Default for Mutex<T> {
        fn default() -> Self {
            Self::new(T::default())
        }
    }

    impl<T: ?Sized> fmt::Debug for Mutex<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Mutex").finish_non_exhaustive()
        }
    }

    impl<T: Arb> Arb for Mutex<T> {
        fn arb(s: &mut Source) -> Self {
            Self::new(T::arb(s))
        }
        fn show(&mut self) -> String {
            format!("Mutex::new({})", self.get_mut().show())
        }
        fn copy(&self) -> Option<Self> {
            self.try_lock().ok()?.copy().map(Self::new)
        }
    }
}
