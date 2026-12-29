//! Virtual time with nanosecond precision and no wall-clock input.
//! A sleep starts its deadline at construction and registers on first
//! poll. Delivery is an explicit scheduler action, even for zero duration.
//! Dropping the future withdraws any outstanding timer.

use super::runtime::{self, Event, Wait};
use serde::{Deserialize, Serialize};
use std::{
    future::IntoFuture,
    ops::{Add, AddAssign, Sub, SubAssign},
    pin::Pin,
    task::{Context, Poll},
};

pub use std::time::Duration;

/// An instant on the current path's virtual clock.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Instant(Duration);

impl Instant {
    pub fn now() -> Self {
        runtime::current().now.get()
    }

    pub fn elapsed(&self) -> Duration {
        Self::now() - *self
    }

    pub fn duration_since(&self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }

    pub fn saturating_duration_since(&self, earlier: Self) -> Duration {
        self.duration_since(earlier)
    }

    pub fn checked_duration_since(&self, earlier: Self) -> Option<Duration> {
        self.0.checked_sub(earlier.0)
    }

    pub fn checked_add(&self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).map(Self)
    }

    pub fn checked_sub(&self, duration: Duration) -> Option<Self> {
        self.0.checked_sub(duration).map(Self)
    }
}

impl Add<Duration> for Instant {
    type Output = Self;
    fn add(self, duration: Duration) -> Self {
        self.checked_add(duration).expect("virtual time overflow")
    }
}

impl AddAssign<Duration> for Instant {
    fn add_assign(&mut self, duration: Duration) {
        *self = *self + duration;
    }
}

impl Sub<Duration> for Instant {
    type Output = Self;
    fn sub(self, duration: Duration) -> Self {
        self.checked_sub(duration)
            .expect("virtual time before zero")
    }
}

impl SubAssign<Duration> for Instant {
    fn sub_assign(&mut self, duration: Duration) {
        *self = *self - duration;
    }
}

impl Sub for Instant {
    type Output = Duration;
    fn sub(self, earlier: Self) -> Duration {
        self.duration_since(earlier)
    }
}

/// Wait for one delivery at the specified virtual deadline.
#[must_use = "a timer must be polled to register it"]
pub struct Sleep {
    deadline: Instant,
    wait: Wait,
}

pub fn sleep(duration: Duration) -> Sleep {
    sleep_until(Instant::now() + duration)
}

pub fn sleep_until(deadline: Instant) -> Sleep {
    runtime::current().record(Event::TimerCreated(deadline));
    Sleep {
        deadline,
        wait: Wait::timer(deadline),
    }
}

impl Sleep {
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn is_elapsed(&self) -> bool {
        self.wait.delivered()
    }

    pub fn reset(mut self: Pin<&mut Self>, deadline: Instant) {
        *self = sleep_until(deadline);
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        Pin::new(&mut self.wait).poll(cx).map(|_| ())
    }
}

pub mod error {
    /// The timeout won the race with its inner future.
    #[derive(Debug, thiserror::Error)]
    #[error("deadline has elapsed")]
    pub struct Elapsed(pub(super) ());
}

/// Poll the inner future first. If both it and the timer are ready in
/// that poll, its value wins. Timeout never preempts a running poll.
#[must_use = "a timeout must be polled to take effect"]
pub struct Timeout<F> {
    future: Pin<Box<F>>,
    delay: Sleep,
}

pub fn timeout<F: IntoFuture>(duration: Duration, future: F) -> Timeout<F::IntoFuture> {
    timeout_at(Instant::now() + duration, future)
}

pub fn timeout_at<F: IntoFuture>(deadline: Instant, future: F) -> Timeout<F::IntoFuture> {
    Timeout {
        future: Box::pin(future.into_future()),
        delay: sleep_until(deadline),
    }
}

impl<F: Future> Future for Timeout<F> {
    type Output = Result<F::Output, error::Elapsed>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Poll::Ready(value) = self.future.as_mut().poll(cx) {
            runtime::current().record(Event::Timeout { expired: false });
            return Poll::Ready(Ok(value));
        }
        std::task::ready!(Pin::new(&mut self.delay).poll(cx));
        runtime::current().record(Event::Timeout { expired: true });
        Poll::Ready(Err(error::Elapsed(())))
    }
}
