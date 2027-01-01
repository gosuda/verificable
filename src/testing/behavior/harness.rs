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
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String>;
}

macro_rules! scalar {
    ($($ty:ty),*) => {$(
        impl Snapshot for $ty {
            fn snapshot(&self, aliases: &mut Aliases) -> Option<String> { Some(format!("{self:?}")) }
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
            fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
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
            fn snapshot(&self, aliases: &mut Aliases) -> Option<String> { (**self).snapshot(aliases) }
        }
    )*};
}
indirect!(&T, &mut T, Box<T>);

// Number allocations in order of first observation across the return value
// and all mutable arguments. Addresses are local lookup keys only. A fresh
// allocation with the same contents can differ from a clone of another Arc.
pub struct Aliases {
    ids: std::collections::BTreeMap<*const (), (&'static str, usize)>,
    group: &'static str,
    start: usize,
    registering: bool,
}

impl Aliases {
    pub fn new() -> Self {
        Self {
            ids: Default::default(),
            group: "shared",
            start: 0,
            registering: false,
        }
    }

    // An unrelated allocation in the result must not renumber every
    // mutable argument and turn a return difference into a mutation.
    fn begin(&mut self, group: &'static str) {
        self.group = group;
        self.start = self.ids.len();
    }

    fn id(&mut self, address: *const ()) -> (&'static str, usize) {
        let next = self.ids.len() - self.start + 1;
        *self.ids.entry(address).or_insert((self.group, next))
    }
}

macro_rules! shared {
    ($module:ident, $ty:ident) => {
        impl<T: Snapshot + ?Sized> Snapshot for std::$module::$ty<T> {
            fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
                let (group, id) = aliases.id(std::$module::$ty::as_ptr(self).cast::<()>());
                // A caller can also retain an owner outside the snapshot,
                // for example in a shared argument alongside a mutable one.
                let strong = std::$module::$ty::strong_count(self);
                let weak = std::$module::$ty::weak_count(self);
                Some(format!(
                    "{}#{group}{id}({}, strong={strong}, weak={weak})",
                    stringify!($ty),
                    (**self).snapshot(aliases)?
                ))
            }
        }
    };
}
shared!(sync, Arc);
shared!(rc, Rc);

impl<T: Snapshot> Snapshot for [T] {
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
        let items = self
            .iter()
            .map(|item| item.snapshot(aliases))
            .collect::<Option<Vec<_>>>()?;
        Some(format!("[{}]", items.join(", ")))
    }
}
impl<T: Snapshot, const N: usize> Snapshot for [T; N] {
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
        self.as_slice().snapshot(aliases)
    }
}
impl<T: Snapshot> Snapshot for Vec<T> {
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
        self.as_slice().snapshot(aliases)
    }
}
impl<T: Snapshot> Snapshot for Option<T> {
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
        Some(match self {
            None => "None".into(),
            Some(v) => format!("Some({})", v.snapshot(aliases)?),
        })
    }
}
impl<T: Snapshot, E: Snapshot> Snapshot for Result<T, E> {
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
        Some(match self {
            Ok(v) => format!("Ok({})", v.snapshot(aliases)?),
            Err(e) => format!("Err({})", e.snapshot(aliases)?),
        })
    }
}
macro_rules! tuple {
    ($($t:ident $i:tt),+) => {
        impl<$($t: Snapshot),+> Snapshot for ($($t,)+) {
            fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
                Some(format!("({},)", [$(self.$i.snapshot(aliases)?),+].join(", ")))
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
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
        Some(format!("Cell::new({})", self.get().snapshot(aliases)?))
    }
}
impl<T: Snapshot> Snapshot for std::cell::RefCell<T> {
    fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
        if aliases.registering {
            return Some(String::new());
        }
        Some(format!(
            "RefCell::new({})",
            self.try_borrow().ok()?.snapshot(aliases)?
        ))
    }
}
macro_rules! lock {
    ($ty:ident, $read:ident) => {
        impl<T: Snapshot> Snapshot for std::sync::$ty<T> {
            fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
                if aliases.registering {
                    return Some(String::new());
                }
                use std::sync::TryLockError;
                let (value, poison) = match self.$read() {
                    Ok(v) => (v, ""),
                    Err(TryLockError::Poisoned(e)) => (e.into_inner(), " (poisoned)"),
                    Err(TryLockError::WouldBlock) => return None,
                };
                Some(format!(
                    "{}::new({}){poison}",
                    stringify!($ty),
                    value.snapshot(aliases)?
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
            fn snapshot(&self, aliases: &mut Aliases) -> Option<String> {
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
    pub fn read(self, aliases: &mut Aliases) -> Option<String> {
        self.0.snapshot(aliases)
    }

    // Reuse the structural walk to register caller-owned handles, even in
    // records or options. Skip the contents of locks and RefCells here. A
    // call could replace those handles and the allocator reuse the address.
    pub fn remember(self, aliases: &mut Aliases) {
        aliases.registering = true;
        let _ = self.0.snapshot(aliases);
        aliases.registering = false;
    }
}

pub trait UnsupportedState: Sized {
    fn remember(self, _: &mut Aliases) {}
    fn read(self, aliases: &mut Aliases) -> Option<String>;
}
impl<T> UnsupportedState for State<'_, T> {
    fn read(self, aliases: &mut Aliases) -> Option<String> {
        None
    }
}

/// Like rt::Shown, choose the inherent method only when the concrete
/// result type supports it. The fallback never invokes the user's code.
pub struct Call<F>(pub F);

impl<T: Snapshot + PartialEq, F: FnOnce() -> T> Call<F> {
    pub fn observe(self, aliases: &mut Aliases) -> Option<(&'static str, Option<String>)> {
        aliases.begin("return");
        let result = match rt::guard(self.0) {
            Ok(v) => Some(v.snapshot(aliases)?),
            Err(_) => None,
        };
        aliases.begin("state");
        Some((std::any::type_name::<T>(), result))
    }
}

pub trait Unsupported {
    fn observe(self, aliases: &mut Aliases) -> Option<(&'static str, Option<String>)>;
}
impl<F> Unsupported for Call<F> {
    fn observe(self, aliases: &mut Aliases) -> Option<(&'static str, Option<String>)> {
        None
    }
}

#[derive(PartialEq)]
pub struct Observation {
    pub result_type: &'static str,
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

// A macro or associated type can hide a signature change from the source
// scan. Use the compiler's type description only to reject mismatches.
// The harness itself contributed exactly these two module prefixes.
fn compatible(old: &str, new: &str) -> bool {
    if old == new {
        return true;
    }
    let root = module_path!().split("::").next().unwrap();
    old.split(&format!("{root}::old::"))
        .eq(new.split(&format!("{root}::new::")))
}

pub struct Side {
    pub input: fn(&mut Source) -> Input,
    pub accepts: Option<fn(&[u64]) -> Result<bool, String>>,
    pub globals: fn() -> Option<Vec<String>>,
    pub observe: fn(&[u64]) -> Option<Observation>,
}

#[derive(PartialEq)]
pub enum Mode {
    Common,
    Guards,
    Inputs,
    Isolated,
}

// Compare across pairs too: two calls can agree before an atomic counter
// changes the next pair. Equal returns cannot excuse an unobservable or
// drifting global. Keep the first actual disagreement as the evidence.
fn repeat<T: PartialEq>(
    side: &Side,
    mut call: impl FnMut() -> Option<T>,
) -> Option<([T; 2], bool)> {
    let initial = (side.globals)();
    let stateful = initial.as_ref().is_none_or(|s| !s.is_empty());
    let mut dirty = initial.is_none();
    let mut run = || {
        let value = call()?;
        dirty |= stateful && initial != (side.globals)();
        Some(value)
    };
    let first = run()?;
    let mut next = run()?;
    if stateful {
        for _ in 0..2 {
            if first != next {
                break;
            }
            next = run()?;
        }
    }
    Some(([first, next], dirty))
}

pub fn compare(source: &mut Source, old: Side, new: Side, mode: Mode) -> Verdict {
    let input = (old.input)(source);
    if mode == Mode::Inputs {
        return Verdict::Pass(rt::Observed::default());
    }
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
    let guards = |side: &Side| match side.accepts {
        Some(accepts) => repeat(side, || Some(accepts(&choices).ok())).unwrap(),
        None => ([Some(true); 2], false),
    };
    let ((a, changed_a), (b, changed_b)) = (guards(&old), guards(&new));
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
    if changed_a || changed_b {
        return fail(
            "static_state",
            "requires depends on unobservable or changing static state",
            None,
        );
    }
    if a[0] != b[0] && mode != Mode::Common {
        return fail(
            "requires_difference",
            sides(a[0] == Some(true), b[0] == Some(true)),
            None,
        );
    }
    if a[0] == Some(false) || b[0] == Some(false) {
        return Verdict::Filtered;
    }
    if mode == Mode::Guards {
        return Verdict::Pass(rt::Observed::default());
    }

    let calls = |side: &Side| repeat(side, || (side.observe)(&choices));
    let (Some(([a, a2], changed_a)), Some(([b, b2], changed_b))) = (calls(&old), calls(&new))
    else {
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
    if changed_a || changed_b {
        return fail(
            "static_state",
            "unobservable or changing static state can affect later calls",
            None,
        );
    }
    if !compatible(a.result_type, b.result_type) {
        return fail("uncomparable", "the resolved return types differ", None);
    }
    if a.result != b.result || a.after != b.after {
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
