use std::{
    future::{Future, poll_fn},
    pin::pin,
    task::{Context, Poll, ready},
};

#[doc(hidden)]
pub async fn poll_branches<T, const N: usize>(
    mut enabled: [bool; N],
    biased: bool,
    mut poll: impl FnMut(usize, &mut Context<'_>) -> Poll<Option<T>>,
) -> Option<(usize, T)> {
    let choices = if biased { 1 } else { N };
    let mut draw = pin!(super::choose(choices));
    poll_fn(|cx| {
        let start = ready!(draw.as_mut().poll(cx));
        super::observe(format!("select start {start} of {N}, biased={biased}"));
        for i in (start..N).chain(0..start) {
            if enabled[i] {
                match poll(i, cx) {
                    Poll::Ready(Some(output)) => {
                        super::observe(format!("select winner {i}"));
                        return Poll::Ready(Some((i, output)));
                    }
                    Poll::Ready(None) => enabled[i] = false,
                    Poll::Pending => {}
                }
            }
        }
        if enabled.iter().any(|&active| active) {
            draw.set(super::choose(choices));
            Poll::Pending
        } else {
            super::observe("select all disabled");
            Poll::Ready(None)
        }
    })
    .await
}

/// Race up to 64 futures inside a [`Runtime`](crate::testing::sim::Runtime).
///
/// Each polling round starts at a recorded branch, wrapping in source
/// order. With `biased;` the only possible start is the first branch.
/// Guards run before future construction. A false guard or a mismatched
/// pattern disables that branch. Once a branch wins, the futures are
/// dropped before its handler runs. Use `else` to handle all branches
/// being disabled, or the select will panic in that case.
///
/// Use real Tokio property tests for branch attributes such as `#[cfg]`.
///
/// ```
/// use verificable::testing::{schedule, sim as tokio};
///
/// let search = schedule::explore(|| tokio::Runtime::new(async {
///     let (tx, mut rx) = tokio::sync::mpsc::channel(1);
///     tx.send(7).await.unwrap();
///     let answer = tokio::select! {
///         biased;
///         Some(value) = rx.recv() => value,
///         _ = std::future::ready(()) => 0,
///     };
///     assert_eq!(answer, 7);
///     Ok(())
/// }));
/// assert!(search.exhaustive());
/// assert_eq!(search.failures, 0);
/// ```
#[macro_export]
macro_rules! __verificable_sim_select {
    (@run $biased:tt [$(($index:tt $pat:pat = $future:expr $(, if $guard:expr)? => $handler:expr))+] $fallback:expr) => {{
        let selected = {
            let enabled = [$( $crate::__verificable_sim_select!(@guard $($guard)?) ),+];
            let inputs = ($($future,)+);
            let mut futures = ($(::core::pin::pin!(
                ::core::future::IntoFuture::into_future(inputs.$index)
            ),)+);
            $crate::testing::sim::__select(enabled, $biased, |index, cx| {
                let mut output = ($( $crate::__verificable_sim_select!(@empty $index), )+);
                match index {
                    $($index => {
                        #[allow(unused_mut)]
                        let mut value = ::core::task::ready!(
                            ::core::future::Future::poll(futures.$index.as_mut(), cx)
                        );
                        'matched: {
                            #[allow(unused_variables, unused_mut, unreachable_code)]
                            match value {
                                $pat if break 'matched => ::core::unreachable!(),
                                _ => return ::core::task::Poll::Ready(::core::option::Option::None),
                            }
                        }
                        output.$index = ::core::option::Option::Some(value);
                    },)+
                    _ => ::core::unreachable!(),
                }
                ::core::task::Poll::Ready(::core::option::Option::Some(output))
            }).await
        };
        match selected {
            $(
                #[allow(unused_mut)]
                ::core::option::Option::Some(($index, mut output)) => match output.$index {
                    ::core::option::Option::Some($pat) => $handler,
                    _ => ::core::unreachable!(),
                },
            )+
            ::core::option::Option::None => $fallback,
            _ => ::core::unreachable!(),
        }
    }};
    (@guard) => { true };
    (@guard $guard:expr) => { $guard };
    (@empty $index:tt) => { ::core::option::Option::None };
    (@parse $biased:tt [$($arms:tt)+] $_indices:tt else => $fallback:expr, $(,)?) => {
        $crate::__verificable_sim_select!(@run $biased [$($arms)+] $fallback)
    };
    (@parse $biased:tt [$($arms:tt)+] $_indices:tt $(,)?) => {
        $crate::__verificable_sim_select!(@run $biased [$($arms)+]
            ::core::panic!("all branches are disabled and there is no else branch"))
    };
    (@parse $biased:tt [$($arms:tt)*] [$i:tt $($next:tt)*]
        $pat:pat = $future:expr $(, if $guard:expr)? => $handler:expr, $($tail:tt)*) => {
        $crate::__verificable_sim_select!(@parse $biased
            [$($arms)* ($i $pat = $future $(, if $guard)? => $handler)] [$($next)*] $($tail)*)
    };
    (@parse $biased:tt [$($arms:tt)*] [$i:tt $($next:tt)*]
        $pat:pat = $future:expr $(, if $guard:expr)? => $handler:block $($tail:tt)*) => {
        $crate::__verificable_sim_select!(@parse $biased
            [$($arms)* ($i $pat = $future $(, if $guard)? => $handler)] [$($next)*] $($tail)*)
    };
    (@parse $($invalid:tt)*) => {
        ::core::compile_error!("unsupported simulated select! syntax; use property tests with real Tokio")
    };
    (@start $biased:tt $($input:tt)*) => {
        $crate::__verificable_sim_select!(@parse $biased [] [
             0  1  2  3  4  5  6  7  8  9 10 11 12 13 14 15
            16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
            32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47
            48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63
        ] $($input)* ,)
    };
    (biased; $($input:tt)*) => { $crate::__verificable_sim_select!(@start true $($input)*) };
    ($($input:tt)*) => { $crate::__verificable_sim_select!(@start false $($input)*) };
}
