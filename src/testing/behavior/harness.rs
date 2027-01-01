//! Compiled in the temporary subject alongside both versions. The ordinary
//! PBT runtime still owns input generation, shrinking and the replay tape.
use crate::{
    choices::Source,
    rt::{self, Input, Verdict, quote},
};

// A complete, structural representation, independent of user Debug output.
// The two modules can give the same spelling to distinct nominal types.
// Accept only values whose components the harness itself can read.
pub trait Snapshot {
    fn snapshot(&self) -> Option<String>;
}

macro_rules! scalar {
    ($($ty:ty),*) => {$(
        impl Snapshot for $ty {
            fn snapshot(&self) -> Option<String> { Some(format!("{self:?}")) }
        }
    )*};
}
scalar!(
    (),
    bool,
    char,
    str,
    String,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    std::cmp::Ordering,
    std::time::Duration
);

macro_rules! float {
    ($ty:ty) => {
        impl Snapshot for $ty {
            fn snapshot(&self) -> Option<String> {
                Some(if self.is_nan() {
                    format!("{}::from_bits({:#x})", stringify!($ty), self.to_bits())
                } else {
                    format!("{self:?}")
                })
            }
        }
    };
}
float!(f32);
float!(f64);

macro_rules! indirect {
    ($($ty:ty),*) => {$(
        impl<T: Snapshot + ?Sized> Snapshot for $ty {
            fn snapshot(&self) -> Option<String> { (**self).snapshot() }
        }
    )*};
}
indirect!(&T, &mut T, Box<T>, std::sync::Arc<T>, std::rc::Rc<T>);

impl<T: Snapshot> Snapshot for [T] {
    fn snapshot(&self) -> Option<String> {
        let items = self
            .iter()
            .map(Snapshot::snapshot)
            .collect::<Option<Vec<_>>>()?;
        Some(format!("[{}]", items.join(", ")))
    }
}
impl<T: Snapshot, const N: usize> Snapshot for [T; N] {
    fn snapshot(&self) -> Option<String> {
        self.as_slice().snapshot()
    }
}
impl<T: Snapshot> Snapshot for Vec<T> {
    fn snapshot(&self) -> Option<String> {
        self.as_slice().snapshot()
    }
}
impl<T: Snapshot> Snapshot for Option<T> {
    fn snapshot(&self) -> Option<String> {
        Some(match self {
            None => "None".into(),
            Some(v) => format!("Some({})", v.snapshot()?),
        })
    }
}
impl<T: Snapshot, E: Snapshot> Snapshot for Result<T, E> {
    fn snapshot(&self) -> Option<String> {
        Some(match self {
            Ok(v) => format!("Ok({})", v.snapshot()?),
            Err(e) => format!("Err({})", e.snapshot()?),
        })
    }
}
macro_rules! tuple {
    ($($t:ident $i:tt),+) => {
        impl<$($t: Snapshot),+> Snapshot for ($($t,)+) {
            fn snapshot(&self) -> Option<String> {
                Some(format!("({},)", [$(self.$i.snapshot()?),+].join(", ")))
            }
        }
    };
}
tuple!(A 0);
tuple!(A 0, B 1);
tuple!(A 0, B 1, C 2);
tuple!(A 0, B 1, C 2, D 3);

// Read mutable state without waiting for a lock that a call might have
// retained. A missing value is never evidence that two calls agreed.
impl<T: Snapshot + Copy> Snapshot for std::cell::Cell<T> {
    fn snapshot(&self) -> Option<String> {
        Some(format!("Cell::new({})", self.get().snapshot()?))
    }
}
impl<T: Snapshot> Snapshot for std::cell::RefCell<T> {
    fn snapshot(&self) -> Option<String> {
        Some(format!(
            "RefCell::new({})",
            self.try_borrow().ok()?.snapshot()?
        ))
    }
}
macro_rules! lock {
    ($ty:ident, $read:ident) => {
        impl<T: Snapshot> Snapshot for std::sync::$ty<T> {
            fn snapshot(&self) -> Option<String> {
                use std::sync::TryLockError;
                let (value, poison) = match self.$read() {
                    Ok(v) => (v, ""),
                    Err(TryLockError::Poisoned(e)) => (e.into_inner(), " (poisoned)"),
                    Err(TryLockError::WouldBlock) => return None,
                };
                Some(format!(
                    "{}::new({}){poison}",
                    stringify!($ty),
                    value.snapshot()?
                ))
            }
        }
    };
}
lock!(Mutex, try_lock);
lock!(RwLock, try_read);

macro_rules! atomic {
    ($($ty:ident),+) => {$(
        impl Snapshot for std::sync::atomic::$ty {
            fn snapshot(&self) -> Option<String> {
                let value = self.load(std::sync::atomic::Ordering::SeqCst);
                Some(format!("{}::new({value})", stringify!($ty)))
            }
        }
    )+};
}
atomic!(
    AtomicBool,
    AtomicU8,
    AtomicU16,
    AtomicU32,
    AtomicU64,
    AtomicUsize,
    AtomicI8,
    AtomicI16,
    AtomicI32,
    AtomicI64,
    AtomicIsize
);

// Method resolution also applies to the individual fields of records.
// The ordinary input printer can abbreviate shared values and NaN payloads.
pub struct State<'a, T>(pub &'a T);
impl<T: Snapshot> State<'_, T> {
    pub fn read(self) -> Option<String> {
        self.0.snapshot()
    }
}
pub trait UnsupportedState {
    fn read(self) -> Option<String>;
}
impl<T> UnsupportedState for State<'_, T> {
    fn read(self) -> Option<String> {
        None
    }
}

/// Like rt::Shown, choose the inherent method only when the concrete
/// result type supports it. The fallback never invokes the user's code.
pub struct Call<F>(pub F);

impl<T: Snapshot + PartialEq, F: FnOnce() -> T> Call<F> {
    pub fn observe(self) -> Option<Option<String>> {
        match rt::guard(self.0) {
            Ok(v) => Some(Some(v.snapshot()?)),
            Err(_) => Some(None),
        }
    }
}

pub trait Unsupported {
    fn observe(self) -> Option<Option<String>>;
}
impl<F> Unsupported for Call<F> {
    fn observe(self) -> Option<Option<String>> {
        None
    }
}

#[derive(PartialEq)]
pub struct Observation {
    pub result: Option<String>,
    pub after: Input,
}

impl Observation {
    fn json(&self) -> String {
        let result = self.result.as_deref().map_or("null".into(), quote);
        let fields = self
            .after
            .iter()
            .map(|(k, v)| format!("{}:{}", quote(k), quote(v)))
            .collect::<Vec<_>>();
        format!(
            r#"{{"result":{result},"panicked":{},"after":{{{}}}}}"#,
            self.result.is_none(),
            fields.join(",")
        )
    }
}

pub struct Side {
    pub input: fn(&mut Source) -> Input,
    pub accepts: fn(&[u64]) -> Result<bool, String>,
    pub observe: fn(&[u64]) -> Option<Observation>,
}

pub fn compare(source: &mut Source, old: Side, new: Side) -> Verdict {
    let input = (old.input)(source);
    let choices = source.choices();
    let mut other = Source::replay(choices.clone());
    let fail = |kind, message: &str, result| {
        Verdict::Fail(rt::Failure {
            kind,
            message: message.into(),
            result,
            input: input.clone(),
            ..Default::default()
        })
    };
    if (new.input)(&mut other) != input || other.choices() != choices {
        return fail(
            "incompatible_inputs",
            "the two generators built different arguments",
            None,
        );
    }

    // Neither body may run until *both* original predicates have accepted
    // the same initial values twice. A guard panic is never a body panic.
    let guards = |side: &Side| [(side.accepts)(&choices).ok(), (side.accepts)(&choices).ok()];
    let (a, b) = (guards(&old), guards(&new));
    if a[0] != a[1] || b[0] != b[1] {
        return fail("unstable_requires", sides(a[0] != a[1], b[0] != b[1]), None);
    }
    if a[0].is_none() || b[0].is_none() {
        return fail(
            "requires_panicked",
            sides(a[0].is_none(), b[0].is_none()),
            None,
        );
    }
    if a[0] == Some(false) || b[0] == Some(false) {
        return Verdict::Filtered;
    }

    let repeat = |side: &Side| Some([(side.observe)(&choices)?, (side.observe)(&choices)?]);
    let (Some([a, a2]), Some([b, b2])) = (repeat(&old), repeat(&new)) else {
        return fail(
            "uncomparable",
            "the result or mutable state cannot be compared",
            None,
        );
    };
    if a != a2 || b != b2 {
        let results = format!("[{},{},{},{}]", a.json(), b.json(), a2.json(), b2.json());
        return fail("unstable", sides(a != a2, b != b2), Some(results));
    }
    if a != b {
        let results = format!("[{},{}]", a.json(), b.json());
        return fail("different", "", Some(results));
    }
    Verdict::Pass(rt::Observed::default())
}

fn sides(old: bool, new: bool) -> &'static str {
    match (old, new) {
        (true, true) => "both",
        (true, false) => "old",
        _ => "new",
    }
}
