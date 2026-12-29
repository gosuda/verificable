use crate::testing::schedule;
use std::{
    cell::RefCell,
    future::{poll_fn, ready},
    pin::{Pin, pin},
    sync::Arc,
    task::Poll,
    time::Duration,
};

macro_rules! compare {
    ($body:block) => {{
        use ::tokio;
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(1), async $body).await.unwrap();
            });
        let search = schedule::explore(|| {
            use crate::testing::sim as tokio;
            tokio::Runtime::new(async {
                (async $body).await;
                Ok(())
            })
        });
        assert!(search.exhaustive(), "{search:?}");
        assert_eq!(search.failures, 0, "{search:?}");
    }};
}

async fn assert_pending<F: Future>(mut future: Pin<&mut F>) {
    poll_fn(|cx| {
        assert!(future.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await
}

#[test]
fn a_full_channel_wakes_the_sender_only_after_a_delayed_receive() {
    compare!({
        use tokio::sync::{mpsc, oneshot};
        let (tx, mut rx) = mpsc::channel(1);
        let (go, wait) = oneshot::channel();
        tx.send(11).await.unwrap();
        let reader = tokio::spawn(async move {
            wait.await.unwrap();
            tokio::time::sleep(Duration::from_millis(3)).await;
            (rx.recv().await, rx.recv().await, rx.recv().await)
        });
        let start = tokio::time::Instant::now();
        {
            let mut send = pin!(tx.send(22));
            assert_pending(send.as_mut()).await;
            assert_eq!(tx.try_send(33), Err(mpsc::error::TrySendError::Full(33)));
            go.send(()).unwrap();
            send.await.unwrap();
        }
        assert!(start.elapsed() >= Duration::from_millis(3));
        drop(tx);
        assert_eq!(reader.await.unwrap(), (Some(11), Some(22), None));
    });
}

#[test]
fn closing_a_receiver_still_honors_reserved_slots() {
    compare!({
        use tokio::sync::mpsc::{self, error::TrySendError};
        let (tx, mut rx) = mpsc::channel(2);
        let borrowed = tx.reserve().await.unwrap();
        let owned = tx.clone().reserve_owned().await.unwrap();
        assert_eq!(tx.capacity(), 0);
        rx.close();
        tx.closed().await;
        assert!(tx.is_closed());
        assert_eq!(tx.try_send(42), Err(TrySendError::Closed(42)));
        assert_pending(pin!(rx.recv())).await;
        drop(borrowed);
        assert_pending(pin!(rx.recv())).await;
        let sender = owned.send(8);
        assert_eq!(rx.recv().await, Some(8));
        assert_eq!(rx.recv().await, None);
        assert_eq!(sender.send(9).await.unwrap_err().0, 9);
    });
}

#[test]
fn a_losing_send_drops_its_value_and_a_losing_reservation_returns_capacity() {
    compare!({
        use tokio::sync::{mpsc, oneshot};
        let (tx, mut rx) = mpsc::channel(1);
        let (original, _receiver) = oneshot::channel::<()>();
        tx.send(original).await.unwrap();
        let (lost, mut witness) = oneshot::channel();
        tokio::select! {
            biased;
            _ = tx.send(lost) => panic!("full channel"),
            _ = tokio::time::sleep(Duration::from_millis(2)) => {
                assert_eq!(witness.try_recv(), Err(oneshot::error::TryRecvError::Closed));
            }
        }
        tokio::select! {
            biased;
            _ = tx.reserve() => panic!("full channel"),
            _ = ready(()) => {
                drop(rx.recv().await.unwrap());
                let permit = tx.try_reserve().unwrap();
                drop(permit);
                assert_eq!(tx.capacity(), 1);
            }
        }
        drop(tx);
        assert!(rx.recv().await.is_none());
    });
}

#[test]
fn a_borrowed_receiver_survives_cancellation_but_an_owned_one_closes() {
    compare!({
        use tokio::sync::oneshot;
        let (tx, mut rx) = oneshot::channel();
        tokio::select! {
            biased;
            _ = &mut rx => panic!("nothing sent"),
            _ = ready(()) => {
                assert!(!tx.is_closed());
                tx.send(3).unwrap();
                assert_eq!(rx.await, Ok(3));
            }
        }
        let (tx, rx) = oneshot::channel();
        tokio::select! {
            biased;
            _ = rx => panic!("nothing sent"),
            _ = ready(()) => assert!(tx.is_closed()),
        }
        assert_eq!(tx.send(4), Err(4));
    });
}

#[test]
fn dropping_a_granted_mutex_waiter_hands_the_lock_to_the_next() {
    compare!({
        let lock = Arc::new(tokio::sync::Mutex::new(5));
        let guard = lock.lock().await;
        let mut first = Box::pin(lock.lock());
        let mut next = pin!(lock.clone().lock_owned());
        assert_pending(first.as_mut()).await;
        assert_pending(next.as_mut()).await;
        drop(guard);
        assert!(lock.try_lock().is_err());
        drop(first);
        *next.await += 1;
        assert_eq!(*lock.try_lock().unwrap(), 6);
    });
}

#[test]
fn guards_run_before_construction_and_mismatched_patterns_stay_disabled() {
    compare!({
        let log = RefCell::new(vec![]);
        let result = tokio::select! {
            biased;
            _ = {
                log.borrow_mut().push(3);
                async { panic!("disabled branch was polled") }
            }, if { log.borrow_mut().push(1); false } => 0,
            Some(value) = {
                log.borrow_mut().push(4);
                ready(None::<usize>)
            }, if { log.borrow_mut().push(2); true } => value,
            Ok(mut text) = async {
                tokio::task::yield_now().await;
                Ok::<_, ()>(String::from("value"))
            } => { text.push('!'); text.len() }
        };
        assert_eq!(result, 6);
        assert_eq!(log.into_inner(), [1, 2, 3, 4]);
        let fallback = tokio::select! {
            Some(x) = ready(None::<u8>) => x,
            _ = ready(()), if false => 0,
            else => 17,
        };
        assert_eq!(fallback, 17);
    });
}

#[test]
fn losing_futures_drop_in_source_order_before_the_handler() {
    struct Guard<'a>(u8, &'a RefCell<Vec<u8>>);
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            self.1.borrow_mut().push(self.0);
        }
    }

    async fn hold(_guard: Guard<'_>) {
        std::future::pending::<()>().await
    }

    compare!({
        let log = RefCell::new(vec![]);
        tokio::select! {
            biased;
            _ = hold(Guard(1, &log)) => unreachable!(),
            _ = hold(Guard(2, &log)) => unreachable!(),
            _ = ready(()) => log.borrow_mut().push(3),
        }
        assert_eq!(log.into_inner(), [1, 2, 3]);
    });
}

#[test]
fn a_permit_wakes_a_task_that_broadcasts_a_shared_value() {
    compare!({
        use tokio::sync::{Notify, RwLock, Semaphore, broadcast, oneshot};
        let (queued, wait) = oneshot::channel();
        let permits = Arc::new(Semaphore::new(0));
        let value = Arc::new(RwLock::new(0));
        let sent = Arc::new(Notify::new());
        let (tx, mut rx) = broadcast::channel(1);
        let child = {
            let permits = permits.clone();
            let value = value.clone();
            let sent = sent.clone();
            tokio::spawn(async move {
                queued.send(()).unwrap();
                let _permit = permits.acquire().await.unwrap();
                assert_eq!(tx.send(*value.read().await).unwrap(), 1);
                sent.notify_one();
            })
        };
        wait.await.unwrap();
        *value.write().await = 9;
        permits.add_permits(1);
        sent.notified().await;
        assert_eq!(rx.recv().await, Ok(9));
        child.await.unwrap();
        assert_eq!(permits.available_permits(), 1);
    });
}
