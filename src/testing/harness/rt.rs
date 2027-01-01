//! Runs inside the generated test program, natively or under Miri. It has no
//! dependencies. The parent process reads the events and never trusts a
//! program that exits without a final one.
pub mod calls;
mod many;
pub use many::Observer;

use super::{
    choices::{self, Candidate, Hints, Object, Source},
    generation::Plan,
    guidance::Guide,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fs::File,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// A value the runner can build from choices and print as an input.
pub trait Arb: Sized {
    fn arb(s: &mut Source) -> Self;
    /// Exclusive access can read a lock without locking it.
    fn show(&mut self) -> String;
    /// Another object with the current value and no shared parts. None if a
    /// lock inside is held, because its value cannot be read then.
    fn copy(&self) -> Option<Self>;
}

macro_rules! plain {
    () => {
        fn copy(&self) -> Option<Self> {
            Some(self.clone())
        }
    };
}

macro_rules! unsigned {
    ($($t:ty)*) => {$(
        impl Arb for $t {
            fn arb(s: &mut Source) -> Self {
                s.number(<$t>::MAX as u64) as $t
            }
            fn show(&mut self) -> String {
                self.to_string()
            }
            plain!();
        }
    )*};
}
unsigned!(u8 u16 u32 u64 usize);

// Even choices are 0, 1, 2 and odd ones are -1, -2, -3, so that shrinking
// moves toward zero from both sides and reaches the minimum value.
macro_rules! signed {
    ($($t:ty)*) => {$(
        impl Arb for $t {
            fn arb(s: &mut Source) -> Self {
                let max = <$t>::MAX as u64;
                let choice = s.draw(max * 2 + 1, |s, rng| {
                    let magnitude = Source::magnitude(s, rng, max);
                    magnitude << 1 | rng.up_to(1)
                });
                let magnitude = (choice >> 1) as $t;
                if choice & 1 == 0 { magnitude } else { -magnitude - 1 }
            }
            fn show(&mut self) -> String {
                self.to_string()
            }
            plain!();
        }
    )*};
}
signed!(i8 i16 i32 i64 isize);

impl Arb for u128 {
    fn arb(s: &mut Source) -> Self {
        let high = s.draw(u64::MAX, |s, rng| match rng.up_to(3) {
            0 => Source::magnitude(s, rng, u64::MAX),
            _ => 0,
        });
        u128::from(high) << 64 | u128::from(s.number(u64::MAX))
    }
    fn show(&mut self) -> String {
        self.to_string()
    }
    plain!();
}

impl Arb for i128 {
    fn arb(s: &mut Source) -> Self {
        let bits = u128::arb(s);
        let magnitude = (bits >> 1) as i128;
        if bits & 1 == 0 {
            magnitude
        } else {
            -magnitude - 1
        }
    }
    fn show(&mut self) -> String {
        self.to_string()
    }
    plain!();
}

impl Arb for bool {
    fn arb(s: &mut Source) -> Self {
        s.draw(1, |_, rng| rng.up_to(1)) == 1
    }
    fn show(&mut self) -> String {
        self.to_string()
    }
    plain!();
}

// Printable ASCII has a short spelling. Keep only one choice per generated
// character, including replacement characters from invalid scalar values.
// Replaying older choices still accepts both spellings.
fn character_choice(c: char) -> u64 {
    if c.is_ascii_graphic() || c == ' ' {
        (c as u64 + 95 - u64::from(b'a')) % 95
    } else {
        95 + c as u64
    }
}

impl Arb for char {
    // The printable ASCII characters come first, starting at 'a'.
    fn arb(s: &mut Source) -> Self {
        let choice = s.draw(95 + 0x10_FFFF, |_, rng| match rng.up_to(19) {
            0..=15 => rng.up_to(94),
            n => {
                let code = rng.up_to(if n <= 17 { 0x7FF } else { 0x10_FFFF });
                character_choice(char::from_u32(code as u32).unwrap_or(char::REPLACEMENT_CHARACTER))
            }
        });
        if choice < 95 {
            char::from(b' ' + ((choice as u8) + (b'a' - b' ')) % 95)
        } else {
            char::from_u32(choice as u32 - 95).unwrap_or(char::REPLACEMENT_CHARACTER)
        }
    }
    fn show(&mut self) -> String {
        format!("{self:?}")
    }
    plain!();
}

// Small whole numbers come first. Every other bit pattern follows, including
// negative numbers, fractions, infinities and NaN.
const WHOLE: u64 = 1 << 20;
macro_rules! float {
    ($t:ty, $bits:ty) => {
        impl Arb for $t {
            fn arb(s: &mut Source) -> Self {
                let choice = s.draw(u64::MAX, |s, rng| {
                    let special = [
                        0.0,
                        -0.0,
                        0.5,
                        -1.0,
                        <$t>::MAX,
                        <$t>::MIN_POSITIVE,
                        <$t>::EPSILON,
                        <$t>::INFINITY,
                        <$t>::NEG_INFINITY,
                        <$t>::NAN,
                    ];
                    let value: $t = match rng.up_to(9) {
                        0..=3 => return Source::magnitude(s, rng, WHOLE - 1),
                        4..=6 => special[rng.up_to(special.len() as u64 - 1) as usize],
                        _ => <$t>::from_bits(rng.up_to(<$bits>::MAX as u64) as $bits),
                    };
                    // Whole numbers, especially +0.0, can also occur as
                    // bit patterns. Do not count them twice. Preserve -0.0
                    // and distinct NaN payloads.
                    let whole = value as u64;
                    if whole < WHOLE && (whole as $t).to_bits() == value.to_bits() {
                        whole
                    } else {
                        WHOLE.saturating_add(u64::from(value.to_bits()))
                    }
                });
                if choice < WHOLE {
                    choice as $t
                } else {
                    <$t>::from_bits((choice - WHOLE) as $bits)
                }
            }
            fn show(&mut self) -> String {
                format!("{self:?}")
            }
            plain!();
        }
    };
}
float!(f32, u32);
float!(f64, u64);

impl Arb for () {
    fn arb(_: &mut Source) -> Self {}
    fn show(&mut self) -> String {
        "()".into()
    }
    plain!();
}

impl Arb for String {
    fn arb(s: &mut Source) -> Self {
        let text: Vec<char> = s.text().chars().collect();
        let planned = if text.is_empty() {
            s.length()
        } else {
            text.len()
        };
        let mut out = String::new();
        s.repeat(planned, |s, i| {
            if let Some(&c) = text.get(i).filter(|c| c.is_ascii_graphic() || **c == ' ') {
                // Offer the literal's character. Replaying uses the choice.
                let choice = s.draw(95 + 0x10_FFFF, |_, _| character_choice(c));
                out.push(char::arb(&mut Source::replay(vec![choice])));
            } else {
                out.push(char::arb(s));
            }
        });
        out.shrink_to_fit();
        out
    }
    fn show(&mut self) -> String {
        format!("{self:?}")
    }
    plain!();
}

impl<T: Arb> Arb for Vec<T> {
    fn arb(s: &mut Source) -> Self {
        let planned = s.length();
        let mut out = Vec::new();
        s.repeat(planned, |s, _| out.push(T::arb(s)));
        // Without spare capacity, Miri notices every access past the end.
        out.shrink_to_fit();
        out
    }
    fn show(&mut self) -> String {
        list(self.iter_mut())
    }
    fn copy(&self) -> Option<Self> {
        self.iter().map(T::copy).collect()
    }
}

/// Which of `count` objects of the same type an argument is, counted from its
/// own one. Usually it has its own.
fn select(s: &mut Source, count: usize) -> usize {
    let last = count as u64 - 1;
    let pick = |_: &mut Source, rng: &mut choices::Rng| match rng.up_to(3) {
        0 => 1 + rng.up_to(last - 1),
        _ => 0,
    };
    s.draw(last, pick) as usize
}

pub fn object_value<T: Arb>(s: &mut Source, index: usize) -> T {
    let start = s.position();
    let value = T::arb(s.argument(index));
    s.objects.push(Object {
        index,
        value: start..s.position(),
        selector: None,
        uses: Vec::new(),
        keep: None,
    });
    value
}

pub fn select_object(s: &mut Source, objects: &'static [usize]) -> usize {
    let at = s.position();
    let selected = select(s, objects.len());
    if let Some(own) = s.objects.iter_mut().find(|o| o.index == objects[0]) {
        own.selector = Some((at, objects));
    }
    // A replay of just one call's own arguments has no shared objects.
    if let Some(object) = s.objects.iter_mut().find(|o| o.index == objects[selected]) {
        object.uses.push(at);
    }
    selected
}

pub fn keep(s: &mut Source, index: usize) -> usize {
    let at = s.position();
    if let Some(object) = s.objects.iter_mut().find(|o| o.index == index) {
        object.keep = Some(at);
    }
    select(s, 2)
}

fn list<'a, T: Arb + 'a>(items: impl Iterator<Item = &'a mut T>) -> String {
    let items: Vec<_> = items.map(Arb::show).collect();
    match items.first() {
        Some(first) if items.len() >= 16 && items.iter().all(|item| item == first) => {
            format!("[{first}; {}]", items.len())
        }
        _ => format!("[{}]", items.join(", ")),
    }
}

impl<T: Arb, const N: usize> Arb for [T; N] {
    fn arb(s: &mut Source) -> Self {
        std::array::from_fn(|_| T::arb(s))
    }
    fn show(&mut self) -> String {
        list(self.iter_mut())
    }
    fn copy(&self) -> Option<Self> {
        let all: Option<Vec<T>> = self.iter().map(T::copy).collect();
        all?.try_into().ok()
    }
}

impl<T: Arb> Arb for Option<T> {
    fn arb(s: &mut Source) -> Self {
        (s.draw(1, |_, rng| rng.up_to(3).min(1)) == 1).then(|| T::arb(s))
    }
    fn show(&mut self) -> String {
        match self {
            Some(value) => format!("Some({})", value.show()),
            None => "None".into(),
        }
    }
    fn copy(&self) -> Option<Self> {
        Some(match self {
            Some(value) => Some(value.copy()?),
            None => None,
        })
    }
}

impl<T: Arb, E: Arb> Arb for Result<T, E> {
    fn arb(s: &mut Source) -> Self {
        if bool::arb(s) {
            Err(E::arb(s))
        } else {
            Ok(T::arb(s))
        }
    }
    fn show(&mut self) -> String {
        match self {
            Ok(value) => format!("Ok({})", value.show()),
            Err(value) => format!("Err({})", value.show()),
        }
    }
    fn copy(&self) -> Option<Self> {
        Some(match self {
            Ok(value) => Ok(value.copy()?),
            Err(value) => Err(value.copy()?),
        })
    }
}

impl<T: Arb> Arb for Box<T> {
    fn arb(s: &mut Source) -> Self {
        Box::new(T::arb(s))
    }
    fn show(&mut self) -> String {
        (**self).show()
    }
    fn copy(&self) -> Option<Self> {
        (**self).copy().map(Box::new)
    }
}

impl<T: Arb> Arb for Cell<T> {
    fn arb(s: &mut Source) -> Self {
        Cell::new(T::arb(s))
    }
    fn show(&mut self) -> String {
        format!("Cell::new({})", self.get_mut().show())
    }
    fn copy(&self) -> Option<Self> {
        // A cell only gives its value away. Put the simplest one there
        // meanwhile, because nothing else runs now.
        let value = self.replace(T::arb(&mut Source::replay(Vec::new())));
        let copy = value.copy();
        self.set(value);
        copy.map(Cell::new)
    }
}

impl<T: Arb> Arb for RefCell<T> {
    fn arb(s: &mut Source) -> Self {
        RefCell::new(T::arb(s))
    }
    fn show(&mut self) -> String {
        format!("RefCell::new({})", self.get_mut().show())
    }
    fn copy(&self) -> Option<Self> {
        self.try_borrow().ok()?.copy().map(RefCell::new)
    }
}

impl<T: Arb> Arb for Arc<T> {
    fn arb(s: &mut Source) -> Self {
        Arc::new(T::arb(s))
    }
    fn show(&mut self) -> String {
        match Arc::get_mut(self) {
            Some(value) => format!("Arc::new({})", value.show()),
            None => "Arc::new(<shared>)".into(),
        }
    }
    fn copy(&self) -> Option<Self> {
        (**self).copy().map(Arc::new)
    }
}

macro_rules! lock {
    ($($t:ident $lock:ident)*) => {$(
        impl<T: Arb> Arb for $t<T> {
            fn arb(s: &mut Source) -> Self {
                $t::new(T::arb(s))
            }
            fn show(&mut self) -> String {
                let value = self.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
                format!(concat!(stringify!($t), "::new({})"), value.show())
            }
            fn copy(&self) -> Option<Self> {
                let value = match self.$lock() {
                    Ok(value) => value,
                    Err(std::sync::TryLockError::Poisoned(value)) => value.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => return None,
                };
                value.copy().map($t::new)
            }
        }
    )*};
}
macro_rules! atomic {
    ($value:ident => $read:expr; $($t:ident)*) => {$(
        impl Arb for atomic::$t {
            fn arb(s: &mut Source) -> Self {
                Self::new(Arb::arb(s))
            }
            fn show(&mut self) -> String {
                let $value = self;
                format!(concat!(stringify!($t), "::new({})"), $read)
            }
            fn copy(&self) -> Option<Self> {
                Some(Self::new(self.load(atomic::Ordering::SeqCst)))
            }
        }
    )*};
}
/// Tests of async code replace these types, and use this macro again. The
/// second part says how to read an atomic outside a test run.
macro_rules! synchronized {
    ([$($sync:tt)*] $value:ident => $read:expr) => {
        const _: () = {
            use $($sync)*::{Condvar, Mutex, RwLock, atomic};
            impl Arb for Condvar {
                fn arb(_: &mut Source) -> Self {
                    Self::new()
                }
                fn show(&mut self) -> String {
                    "Condvar::new()".into()
                }
                fn copy(&self) -> Option<Self> {
                    Some(Self::new())
                }
            }
            lock!(Mutex try_lock RwLock try_read);
            atomic!($value => $read; AtomicBool AtomicU8 AtomicU16 AtomicU32 AtomicU64
                AtomicUsize AtomicI8 AtomicI16 AtomicI32 AtomicI64 AtomicIsize);
        };
    };
}
synchronized!([std::sync] value => value.get_mut());

macro_rules! tuple {
    ($($t:ident $i:tt),+) => {
        impl<$($t: Arb),+> Arb for ($($t,)+) {
            fn arb(s: &mut Source) -> Self {
                ($($t::arb(s),)+)
            }
            fn show(&mut self) -> String {
                format!("({},)", [$(self.$i.show()),+].join(", "))
            }
            fn copy(&self) -> Option<Self> {
                Some(($(self.$i.copy()?,)+))
            }
        }
    };
}
tuple!(A 0);
tuple!(A 0, B 1);
tuple!(A 0, B 1, C 2);
tuple!(A 0, B 1, C 2, D 3);

/// Prints a result if its type has Debug, whatever the type is.
pub struct Shown<'a, T>(pub &'a T);
impl<T: std::fmt::Debug> Shown<'_, T> {
    pub fn text(&self) -> Option<String> {
        Some(format!("{:?}", self.0).chars().take(400).collect())
    }
}
pub trait NoDebug {
    fn text(&self) -> Option<String> {
        None
    }
}
impl<T> NoDebug for Shown<'_, T> {}

pub type Input = Vec<(String, String)>;

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Failure {
    pub kind: &'static str,
    pub message: String,
    pub input: Input,
    pub result: Option<String>,
    /// Which call ran at each step, starting at one. Empty for one call.
    pub order: Vec<usize>,
    pub call: Option<calls::Rejection>,
}

impl Failure {
    fn same_failure(&self, other: &Self, site: Option<&str>) -> bool {
        self.kind == other.kind
            && self.call.as_ref().map(|c| c.site) == other.call.as_ref().map(|c| c.site)
            && site.is_none_or(|site| PANIC.with_borrow(|p| p.site.as_deref() == Some(site)))
    }
}

/// What a passing run did. Only async functions differ from the default.
#[derive(Clone, Default)]
pub struct Observed {
    /// The run did not do what the method is about, for example because no
    /// call was dropped. It must not count as a tested input.
    pub idle: bool,
    /// `ensures` could not be evaluated, so the run shows nothing about it.
    pub unchecked: bool,
    /// The number of the wait at which each dropped call stopped.
    pub dropped: Vec<u64>,
    /// The order of the calls, if they overlapped.
    pub order: Option<Vec<usize>>,
    /// The future is not Send, so calls never overlap between awaits.
    pub local: bool,
    /// For calls that ran to their end and should be dropped: the position
    /// of the choice that drops each one, and how often it waited.
    pub waits: Vec<(usize, u64)>,
}

pub enum Verdict {
    Pass(Observed),
    Filtered,
    Fail(Failure),
}

/// The generated entry points of one function.
#[derive(Clone, Copy)]
pub struct Target {
    /// Draw exactly the choices of one input and print it.
    pub input: fn(&mut Source) -> Input,
    pub run: fn(&mut Source) -> Verdict,
    pub generation: Option<fn() -> Plan>,
    pub shared: &'static [usize],
}

struct Panic {
    message: String,
    site: Option<String>,
}

impl Panic {
    fn clear(&mut self) {
        self.message.clear();
        self.site = None;
    }

    fn take(&mut self) -> String {
        std::mem::take(&mut self.message)
    }
}

thread_local! {
    static PANIC: RefCell<Panic> = const { RefCell::new(Panic { message: String::new(), site: None }) };
}

/// Run user code and turn its panic into the message and source line.
pub fn guard<T>(run: impl FnOnce() -> T) -> Result<T, String> {
    PANIC.with_borrow_mut(Panic::clear);
    catch_unwind(AssertUnwindSafe(run)).map_err(|_| PANIC.with_borrow_mut(Panic::take))
}

/// The checked call path can stop before the helper body. Other unwinds
/// still mean that executing the function itself panicked.
pub fn body<T>(run: impl FnOnce() -> T) -> Result<T, Failure> {
    PANIC.with_borrow_mut(Panic::clear);
    catch_unwind(AssertUnwindSafe(run)).map_err(|payload| {
        if let Ok(failure) = payload.downcast::<Failure>() {
            return *failure;
        }
        Failure {
            kind: "function_panicked",
            message: PANIC.with_borrow_mut(Panic::take),
            ..Failure::default()
        }
    })
}

/// Lines after `lines` belong to the generated checks, not to the user.
fn remember_panics(lines: u32, locate: bool) {
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let text = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic with a non-text payload".into());
        let line = info
            .location()
            .filter(|at| {
                at.file().ends_with("subject.rs") && at.line() <= lines && !calls::checking()
            })
            .map_or(String::new(), |at| format!(" (line {})", at.line()));
        // A panic that cannot unwind ends the program. The parent reads this.
        eprintln!("{}{text}{line}", choices::PANIC);
        let _ = PANIC.try_with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                // Keep the first message, as expected by v1 and the corpus.
                if slot.message.is_empty() {
                    slot.message = format!("{text}{line}");
                }
                if locate {
                    // A subject can catch an earlier panic. Use the last
                    // hook location, including its column, only internally.
                    slot.site = info.location().map(ToString::to_string);
                }
            }
        });
    }));
}

pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A file outside the user's standard output, or marked lines under Miri,
/// where isolation forbids opening files.
enum Sink {
    File(File),
    Marked(String),
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static CURRENT: Mutex<Option<(Instant, String)>> = Mutex::new(None);
/// Inputs that ran, inputs that `requires` rejected and inputs whose
/// `ensures` could not be evaluated.
static INPUTS: AtomicU64 = AtomicU64::new(0);
static FILTERED: AtomicU64 = AtomicU64::new(0);
static UNCHECKED: AtomicU64 = AtomicU64::new(0);
static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
static DUPLICATES: AtomicU64 = AtomicU64::new(0);
static GUIDED: AtomicU64 = AtomicU64::new(0);

fn counts() -> String {
    let count = |n: &AtomicU64| n.load(Ordering::Relaxed);
    format!(
        "\"inputs\":{},\"filtered\":{},\"unchecked\":{},\"attempts\":{},\"duplicates\":{},\"guided\":{}",
        count(&INPUTS),
        count(&FILTERED),
        count(&UNCHECKED),
        count(&ATTEMPTS),
        count(&DUPLICATES),
        count(&GUIDED)
    )
}

fn event(line: &str) {
    match SINK.lock().unwrap().as_mut().expect("event sink") {
        Sink::File(file) => file
            .write_all(format!("{line}\n").as_bytes())
            .expect("event file"),
        Sink::Marked(mark) => {
            let mut out = std::io::stdout().lock();
            out.write_all(format!("\n{mark}{line}\n").as_bytes())
                .expect("event stream");
            out.flush().expect("event stream");
        }
    }
}

/// A failure to start the checker says nothing about its input.
pub(crate) fn unavailable(reason: &str) -> ! {
    event(&format!(
        "{{\"event\":\"unavailable\",\"reason\":{},{}}}",
        quote(reason),
        counts()
    ));
    std::process::exit(0)
}

// Record the input before running it. If the program dies, the parent knows
// which input was running.
fn begin(choices: &[u64]) {
    let token = choices::encode(choices);
    event(&format!(
        "{{\"event\":\"case\",\"replay\":\"{token}\",{}}}",
        counts()
    ));
    *CURRENT.lock().unwrap() = Some((Instant::now(), token));
}

fn end() {
    *CURRENT.lock().unwrap() = None;
}

fn watch(limit: Duration) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let slow = CURRENT.lock().unwrap().clone();
            if let Some((start, token)) = slow
                && start.elapsed() > limit
            {
                event(&format!(
                    "{{\"event\":\"slow\",\"replay\":{},{}}}",
                    quote(&token),
                    counts()
                ));
                std::process::exit(0);
            }
        }
    });
}

/// Choose a wait for at least one of the calls. Each entry of `waits` is the
/// position of the choice for one call and the number of its waits. Often
/// choose the last one, and otherwise one that is not among the `tried`. After
/// all of them, start again, because other arguments can matter there.
fn drops(
    choices: &[u64],
    waits: &[(usize, u64)],
    tried: &mut HashSet<u64>,
    rng: &mut choices::Rng,
) -> Option<Vec<u64>> {
    let waits: Vec<_> = waits.iter().filter(|(_, count)| *count > 0).collect();
    let certain = rng.up_to(waits.len().checked_sub(1)? as u64) as usize;
    let mut choices = choices.to_vec();
    for (i, (place, count)) in waits.into_iter().enumerate() {
        if i == certain || rng.up_to(2) == 0 {
            let wait = match rng.up_to(3) {
                0 => *count,
                near => {
                    let few = if near == 1 { 3 } else { u64::MAX };
                    let start = rng.up_to(few.min(*count) - 1);
                    let mut all = (0..*count).map(|i| 1 + (start + i) % count);
                    all.find(|wait| !tried.contains(wait)).unwrap_or_else(|| {
                        tried.retain(|wait| wait > count);
                        1 + start
                    })
                }
            };
            tried.insert(wait);
            choices[*place] = wait;
        }
    }
    Some(choices)
}

/// How long to look for a simpler input. The printed one always fails.
const SIMPLIFY: Duration = Duration::from_secs(20);
const SHRINK_ATTEMPTS: usize = 20_000;

struct Program {
    target: Target,
    hints: Hints,
    seed: u64,
}

enum Exploration {
    First,
    Measure,
    Many(many::Search),
}

impl Program {
    /// The second value has the choices of this run one by one.
    fn run(&self, choices: &[u64]) -> (Verdict, Source) {
        let mut source = Source::replay(choices.to_vec());
        begin(choices);
        let verdict = (self.target.run)(&mut source);
        end();
        (verdict, source)
    }

    /// `fixed` starts every input. With `scheduled`, one choice after the
    /// arguments decides which call runs next.
    fn explore(
        &self,
        cases: usize,
        limit: usize,
        fixed: &[u64],
        scheduled: bool,
        mut mode: Exploration,
    ) {
        let all = choices::enumerate(fixed, limit, |s| drop((self.target.input)(s)));
        let finite = all.is_some();
        let complete = all.as_ref().is_some_and(|all| all.complete);
        let guide = Guide::new(&self.target, scheduled, self.hints);
        let probes = guide.as_ref().map_or(0, Guide::probes);
        let mut stopped = false;
        let mut deck = choices::Deck::default();
        let mut rng = choices::Rng::new(self.seed);
        // Start the offset seeds half a SplitMix64 period away. Sharing
        // a seed would tie the first ordinary flag to an offset's low bit.
        let mut offset_seeds = choices::Rng::new(self.seed ^ (1 << 63));
        let mut seen = HashSet::new();
        let mut orders = HashSet::new();
        let (mut tried, mut dropped, mut waits) = (HashSet::new(), HashSet::new(), 0);
        let (mut idle, mut local, mut steps) = (0u64, false, 0);
        let mut pending = all.map(|all| all.inputs.into_iter());
        let mut repeated = false;
        for attempt in 0.. {
            let mut offsets = None;
            let Candidate { choices, key } = match &mut pending {
                Some(all) => match all.next() {
                    Some(choices) => choices,
                    None => break,
                },
                None => {
                    if (INPUTS.load(Ordering::Relaxed) >= cases as u64 && attempt >= probes)
                        || attempt == cases.saturating_mul(20)
                    {
                        break;
                    }
                    let mut prefix = fixed.to_vec();
                    let proposal = if let Exploration::Many(search) = &mut mode
                        && !scheduled
                        && attempt >= probes
                    {
                        search.propose()
                    } else {
                        None
                    };
                    let targeted = proposal.is_some();
                    if let Some(words) = proposal {
                        prefix.extend(words);
                    }
                    let mut source = Source::resume(prefix, rng.next(), self.hints);
                    if !targeted && let Some(guide) = &guide {
                        // Keep ordinary draws for independent checks, also
                        // when a tiny constructed domain keeps repeating.
                        let ordinary = repeated || attempt % 128 == 127;
                        offsets = guide.prepare(
                            &mut source,
                            attempt,
                            ordinary,
                            &mut offset_seeds,
                            &mut deck,
                        );
                    }
                    drop((self.target.input)(&mut source));
                    let mut candidate = source.candidate();
                    if scheduled {
                        let few = rng.up_to(7) < 3;
                        let order = choices::order(&mut rng, steps, few);
                        candidate.choices.push(order);
                        if let Some(key) = &mut candidate.key {
                            key.push(order);
                        }
                    }
                    candidate
                }
            };
            ATTEMPTS.fetch_add(1, Ordering::Relaxed);
            if offsets.is_some() {
                GUIDED.fetch_add(1, Ordering::Relaxed);
            }
            repeated = match key {
                Some(key) => !seen.insert(key),
                None => !finite && !seen.insert(choices.clone()),
            };
            if repeated {
                DUPLICATES.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let mut result = self.run(&choices);
            // Now the number of waits is known. Repeat the same order and
            // drop at least one call at one of them.
            if let (Verdict::Pass(run), _) = &result
                && let Some(next) = drops(&choices, &run.waits, &mut tried, &mut rng)
            {
                waits = run.waits.iter().fold(waits, |most, (_, n)| most.max(*n));
                result = self.run(&next);
            }
            match result {
                (Verdict::Pass(run), source) => {
                    local |= run.local;
                    steps = source.steps;
                    if let Some(order) = run.order {
                        let mut hasher = DefaultHasher::new();
                        order.hash(&mut hasher);
                        orders.insert(hasher.finish());
                    }
                    if run.unchecked {
                        UNCHECKED.fetch_add(1, Ordering::Relaxed);
                    } else if run.idle {
                        idle += 1;
                    } else {
                        dropped.extend(run.dropped);
                        INPUTS.fetch_add(1, Ordering::Relaxed);
                        if let Exploration::Many(search) = &mut mode {
                            search.record(&source, fixed.len(), true);
                        }
                    }
                }
                (Verdict::Filtered, _) => drop(FILTERED.fetch_add(1, Ordering::Relaxed)),
                // Measurement only follows a successful run. A failure now
                // makes its events differ. Never shrink or confirm it here.
                (Verdict::Fail(_), _) if matches!(mode, Exploration::Measure) => return,
                (Verdict::Fail(first), source) => {
                    if first.kind != "requires_panicked" {
                        INPUTS.fetch_add(1, Ordering::Relaxed);
                    }
                    let guided = guide.as_ref().zip(offsets);
                    let Exploration::Many(search) = &mut mode else {
                        event(&self.simplify(source, first, SHRINK_ATTEMPTS, guided));
                        return;
                    };
                    if first.kind != "requires_panicked" {
                        search.record(&source, fixed.len(), false);
                    }
                    if search.observe(self, source, first, guided) {
                        stopped = true;
                        break;
                    }
                }
            }
        }
        let exhaustive = complete
            && pending.as_ref().is_some_and(|inputs| inputs.len() == 0)
            && UNCHECKED.load(Ordering::Relaxed) == 0;
        let missed_probes = !stopped && !finite && ATTEMPTS.load(Ordering::Relaxed) < probes as u64;
        let extra = match mode {
            Exploration::Many(search) => search.counts(),
            _ => calls::event(calls::finish(), None),
        };
        event(&format!(
            "{{\"event\":\"done\",{},\"exhaustive\":{exhaustive},\"orders\":{},\
             \"missed_probes\":{missed_probes},\
             \"waits\":{waits},\"dropped\":{},\"idle\":{idle},\"local\":{local}{}}}",
            counts(),
            orders.len(),
            dropped.len(),
            extra,
        ));
    }

    fn simplify(
        &self,
        source: Source,
        first: Failure,
        attempts: usize,
        guided: Option<(&Guide, Vec<u64>)>,
    ) -> String {
        let visits = calls::finish();
        let site = many::site(first.kind);
        // Every deadlock leaks the stacks of the calls that never end.
        let attempts = match first.kind {
            "deadlock" => attempts.min(2_000),
            _ => attempts,
        };
        // A large input can need seconds for each attempt.
        let limit = Instant::now() + SIMPLIFY;
        let late = || Instant::now() > limit;
        let run = |candidate: &[u64]| match self.run(candidate) {
            (Verdict::Fail(f), source) if f.same_failure(&first, site.as_deref()) => Some(source),
            _ => None,
        };
        // A shifted choice can stand for another random order, which is not
        // simpler.
        let same =
            |candidate: &[u64]| !late() && run(candidate).is_some_and(|source| !source.expanded);
        let mut initial = source.choices();
        let mut attempts = attempts;
        let mut related = true;
        if let Some((guide, offsets)) = guided
            && first.kind != "requires_panicked"
        {
            let budget = attempts / 4;
            attempts -= budget;
            (initial, related) = guide.shrink(self.target, &initial, offsets, budget, same);
        }
        let shrink = |choices: Vec<u64>| match attempts {
            0 => (choices, false),
            // One choice before the stretches says that they are recorded.
            _ => choices::shrink(
                choices.clone(),
                self.arguments(&choices).len() + 1,
                attempts,
                &same,
            ),
        };
        let mut rng = choices::Rng::new(self.seed);
        let mut left = attempts / 4;
        // Look for an order of these calls that fails with few switches.
        let mut few = |arguments: &[u64], tries: usize| {
            (0..tries).find_map(|_| {
                if left == 0 || late() {
                    return None;
                }
                left -= 1;
                let mut candidate = arguments.to_vec();
                candidate.push(choices::order(&mut rng, source.steps, true));
                run(&candidate).map(|source| source.choices())
            })
        };
        let several = source.choices().first() > Some(&0) && source.steps > 0;
        let start = several.then(|| few(&self.arguments(&initial), 200));
        let start = start.flatten().unwrap_or(initial);
        let (mut choices, mut shrunk) = shrink(start);
        // Fewer calls or smaller arguments can need another order to fail.
        while shrunk && several {
            let arguments = self.arguments(&choices);
            // Missing choices count as 0, so a shorter list can stand for the
            // same arguments.
            let simpler = choices::simpler(&arguments).map(|next| self.arguments(&next));
            let mut simpler =
                simpler.filter(|next| (next.len(), next) < (arguments.len(), &arguments));
            let Some(next) = simpler.find_map(|next| few(&next, 20)) else {
                break;
            };
            (choices, shrunk) = shrink(next);
        }
        let shrunk = related && shrunk && !late();
        let (failure, used, reproduced) =
            witness(first, source, self.run(&choices), site.as_deref());
        let (_, token) = self.input(&used.choices());
        let extra = calls::event(visits, failure.call.as_ref()) + &many::location(site.as_deref());
        failure.report(&token, shrunk && reproduced, reproduced, &extra)
    }

    /// The choices without the ones that only decide the order.
    fn arguments(&self, choices: &[u64]) -> Vec<u64> {
        let mut source = Source::replay(choices.to_vec());
        drop((self.target.input)(&mut source));
        source.choices()
    }

    /// The input these choices stand for, and the choices without zeros that
    /// only end the schedule.
    fn input(&self, choices: &[u64]) -> (Input, String) {
        let mut source = Source::replay(choices.to_vec());
        let input = (self.target.input)(&mut source);
        let mut all = source.choices();
        let used = all.len();
        all.extend(choices.iter().skip(used));
        choices::trim(&mut all, used);
        (input, choices::encode(&all))
    }
}

impl Failure {
    fn report(&self, token: &str, shrunk: bool, reproduced: bool, extra: &str) -> String {
        format!(
            "{{\"event\":\"fail\",\"kind\":{},\"message\":{},\"input\":{},\"result\":{},\
             \"order\":{:?},\"replay\":{},\"shrunk\":{shrunk},\"reproduced\":{reproduced},{}{extra}}}",
            quote(self.kind),
            quote(&self.message),
            object(&self.input),
            self.result.as_deref().map_or("null".into(), quote),
            self.order,
            quote(token),
            counts(),
        )
    }
}

// A timer or a task can behave differently on the last run. Keep the
// original evidence and its own token if the candidate no longer fails in
// the same way.
fn witness(
    first: Failure,
    original: Source,
    last: (Verdict, Source),
    site: Option<&str>,
) -> (Failure, Source, bool) {
    match last {
        (Verdict::Fail(again), used) if again.same_failure(&first, site) => (again, used, true),
        _ => (first, original, false),
    }
}

#[test]
fn an_unconfirmed_reduction_keeps_the_original_input_and_choices_together() {
    let failure = |kind, value: u64| Failure {
        kind,
        input: vec![("x".into(), value.to_string())],
        ..Failure::default()
    };
    let recorded = |value| {
        let mut s = Source::replay(vec![value]);
        s.number(255);
        s
    };
    for (verdict, expected) in [
        (Verdict::Pass(Observed::default()), 8),
        (Verdict::Filtered, 8),
        (Verdict::Fail(failure("function_panicked", 2)), 8),
        (Verdict::Fail(failure("ensures_violated", 2)), 2),
    ] {
        let first = failure("ensures_violated", 8);
        let (kept, source, confirmed) = witness(first, recorded(8), (verdict, recorded(2)), None);
        assert_eq!(kept, failure("ensures_violated", expected));
        assert_eq!(source.choices(), vec![expected]);
        assert_eq!(confirmed, expected == 2);
    }
}

fn object(input: &Input) -> String {
    let fields: Vec<_> = input
        .iter()
        .map(|(name, value)| format!("{}:{}", quote(name), quote(value)))
        .collect();
    format!("{{{}}}", fields.join(","))
}

/// `INDEX SINK SEED COMMAND ...`, written only by the parent process.
pub fn main(targets: &[Target], hints: Hints, lines: u32, observer: Option<Observer>) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [index, sink, seed, command, rest @ ..] = args.as_slice() else {
        panic!("this program is started by cargo verificable test");
    };
    let number = |text: &str| text.parse::<u64>().expect("a number");
    let program = Program {
        target: targets[number(index) as usize],
        hints,
        seed: number(seed),
    };
    *SINK.lock().unwrap() = Some(match sink.strip_prefix('@') {
        Some(mark) => Sink::Marked(format!("@{mark} ")),
        None => {
            watch(Duration::from_secs(10));
            Sink::File(
                File::options()
                    .create(true)
                    .append(true)
                    .open(sink)
                    .expect("event file"),
            )
        }
    });
    // Cargo settings outside this program can turn the checks off. Test the
    // program that will really run instead of trusting its build flags.
    std::panic::set_hook(Box::new(|_| {}));
    let checked = guard(|| std::hint::black_box(u8::MAX) + std::hint::black_box(1)).is_err();
    if !checked || !cfg!(debug_assertions) {
        event("{\"event\":\"unchecked\"}");
        return;
    }
    remember_panics(lines, matches!(command.as_str(), "many" | "confirm"));
    let decode = |text: &String| choices::decode(text).expect("a replay token");
    match (command.as_str(), rest) {
        ("explore" | "measure" | "many", [cases, limit, fixed, scheduled]) => {
            let (cases, limit) = (number(cases) as usize, number(limit) as usize);
            program.explore(
                cases,
                limit,
                &decode(fixed),
                scheduled == "scheduled",
                match command.as_str() {
                    "many" => Exploration::Many(many::Search::new(observer)),
                    "measure" => Exploration::Measure,
                    _ => Exploration::First,
                },
            );
        }
        // A permanent case needs positive evidence that all arguments
        // survived decoding, even on a passing run. Do not shrink or retry.
        ("corpus" | "confirm", [token]) => {
            let choices = decode(token);
            let mut source = Source::replay(choices.clone());
            let input = (program.target.input)(&mut source);
            if source.choices() != choices {
                event("{\"event\":\"stale\"}");
                return;
            }
            let (verdict, used) = program.run(&choices);
            let mut actual = used.choices();
            choices::trim(&mut actual, choices.len());
            let mut location = String::new();
            let result = match verdict {
                _ if actual != choices || used.expanded => None,
                Verdict::Pass(run) if !run.idle && !run.unchecked => Some("null".into()),
                Verdict::Fail(bad) if bad.input == input && bad.order.is_empty() => {
                    location = many::location(many::site(bad.kind).as_deref());
                    Some(format!(
                        "[{},{},{}]",
                        quote(bad.kind),
                        quote(&bad.message),
                        bad.result.as_deref().map_or("null".into(), quote)
                    ))
                }
                _ => None,
            };
            if let Some(failure) = result {
                event(&format!(
                    "{{\"event\":\"corpus\",\"replay\":{},\"input\":{},\"failure\":{failure}{location}}}",
                    quote(token),
                    object(&input)
                ));
            } else {
                event("{\"event\":\"stale\"}");
            }
        }
        // Run recorded inputs and simplify the first one that fails.
        ("run", [attempts, tokens @ ..]) => {
            for token in tokens {
                let (verdict, source) = program.run(&decode(token));
                match verdict {
                    // Miri looks for undefined behavior, not at contracts.
                    Verdict::Pass(run) if run.unchecked && !cfg!(miri) => {
                        UNCHECKED.fetch_add(1, Ordering::Relaxed)
                    }
                    Verdict::Pass(_) => INPUTS.fetch_add(1, Ordering::Relaxed),
                    Verdict::Filtered => FILTERED.fetch_add(1, Ordering::Relaxed),
                    Verdict::Fail(first) => {
                        if first.kind != "requires_panicked" {
                            INPUTS.fetch_add(1, Ordering::Relaxed);
                        }
                        event(&program.simplify(source, first, number(attempts) as usize, None));
                        return;
                    }
                };
            }
            event(&format!(
                "{{\"event\":\"done\",{},\"exhaustive\":false{}}}",
                counts(),
                calls::event(calls::finish(), None),
            ));
        }
        // Stop at the first candidate that kills the program. The parent
        // sees it as the last recorded case.
        ("try", tokens) => {
            for token in tokens {
                program.run(&decode(token));
            }
            event("{\"event\":\"survived\"}");
        }
        ("show", [token]) => {
            let (input, token) = program.input(&decode(token));
            event(&format!(
                "{{\"event\":\"input\",\"replay\":{},\"input\":{}}}",
                quote(&token),
                object(&input),
            ));
        }
        _ => panic!("unknown command"),
    }
}
