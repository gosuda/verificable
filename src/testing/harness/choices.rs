//! Test inputs as a sequence of bounded integers. Inputs, task schedules and
//! cancellation points all draw from one sequence. Replaying the sequence
//! rebuilds the same run and shrinking it simplifies every part at once.
//! Verificable compiles this file both into itself and into each test program.

/// Starts a line that repeats a panic message for the parent process.
pub const PANIC: &str = "@verificable-panic ";

/// SplitMix64. The same seed gives the same inputs on every platform.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform enough for testing. The largest value is included.
    pub fn up_to(&mut self, max: u64) -> u64 {
        match max.checked_add(1) {
            Some(n) => self.next() % n,
            None => self.next(),
        }
    }
}

/// Draw the first independent choice without replacement when its range
/// fits in 16 bits. Other choices can depend on it. Keep the selected value
/// in the recording so replay never needs the state of the deck.
#[derive(Default)]
pub struct Deck {
    max: u64,
    left: Vec<u16>,
}

impl Deck {
    pub fn pick(
        &mut self,
        max: u64,
        preferred: Option<u64>,
        random: impl FnOnce(u64) -> u64,
    ) -> u64 {
        if max > u16::MAX.into() {
            return preferred.unwrap_or_else(|| random(max));
        }
        if self.max != max || self.left.is_empty() {
            self.max = max;
            self.left = (0..=max as u16).collect();
        }
        let index = match preferred {
            // Mixed boundary cases may deliberately repeat this choice.
            Some(n) => match self.left.iter().position(|v| u64::from(*v) == n) {
                Some(i) => i,
                None => return n,
            },
            None => random(self.left.len() as u64 - 1) as usize,
        };
        self.left.swap_remove(index).into()
    }
}

/// Values worth trying more often: literals in the file and the last draws.
#[derive(Clone, Copy, Default)]
pub struct Hints {
    pub numbers: &'static [u64],
    pub texts: &'static [&'static str],
}

/// A proposed value for one top-level argument. Its ordinary choices, not
/// the proposal, are recorded. A v1 replay therefore needs no generator.
#[derive(Clone, Copy)]
pub enum Proposal {
    One(u64),
    Two(u64, u64),
    Length(usize),
}

/// Where a selectable object was initialized, which arguments selected it
/// (possibly in several calls), and which choice kept a caller's clone.
pub struct Object {
    pub index: usize,
    pub value: std::ops::Range<usize>,
    /// For a single call, the choice made by this parameter (own object first).
    pub selector: Option<(usize, &'static [usize])>,
    pub uses: Vec<usize>,
    pub keep: Option<usize>,
}

pub struct Source {
    prefix: Vec<u64>,
    used: Vec<(u64, u64)>,
    rng: Option<Rng>,
    hints: Hints,
    /// Per parameter, one proposal for each call, last one first.
    pub proposals: Vec<Vec<Option<Proposal>>>,
    pub objects: Vec<Object>,
    length: Option<usize>,
    pub shape: Shape,
    /// The current choices are for an element of a collection.
    nested: bool,
    /// A collection reached [`MAX_LENGTH`], so longer ones were left out.
    pub capped: bool,
    /// One choice stood for a random order. The recorded ones replace it.
    pub expanded: bool,
    /// The most steps of one call at which another one could continue.
    pub steps: u64,
}

/// How the numbers in one collection relate. Independent values almost never
/// form a sorted input or a long run, which many loops depend on.
#[derive(Clone, Copy, PartialEq)]
pub enum Shape {
    Independent,
    Ascending(u64),
    Runs(Option<u64>),
}

impl Source {
    pub fn random(seed: u64, hints: Hints) -> Self {
        Self {
            prefix: Vec::new(),
            used: Vec::new(),
            rng: Some(Rng::new(seed)),
            hints,
            proposals: Vec::new(),
            objects: Vec::new(),
            length: None,
            shape: Shape::Independent,
            nested: false,
            capped: false,
            expanded: false,
            steps: 0,
        }
    }

    /// Keep these choices and pick any later ones at random.
    pub fn resume(choices: Vec<u64>, seed: u64, hints: Hints) -> Self {
        Self {
            prefix: choices,
            ..Self::random(seed, hints)
        }
    }

    /// Reuse these choices. Draws past the end take the simplest value.
    pub fn replay(choices: Vec<u64>) -> Self {
        Self {
            prefix: choices,
            used: Vec::new(),
            rng: None,
            hints: Hints::default(),
            proposals: Vec::new(),
            objects: Vec::new(),
            length: None,
            shape: Shape::Independent,
            nested: false,
            capped: false,
            expanded: false,
            steps: 0,
        }
    }

    fn propose(&mut self, choices: &[u64]) {
        let start = self.position();
        let end = start + choices.len();
        if self.prefix.len() < end {
            self.prefix.resize(end, 0);
        }
        self.prefix[start..end].copy_from_slice(choices);
    }

    /// Only the argument itself is constrained. The normal generator still
    /// draws each element of a vector, including nested collections.
    pub fn argument(&mut self, index: usize) -> &mut Self {
        let proposal = self.proposals.get_mut(index).and_then(Vec::pop).flatten();
        match proposal {
            Some(Proposal::One(n)) => self.propose(&[n]),
            Some(Proposal::Two(high, low)) => self.propose(&[high, low]),
            Some(Proposal::Length(n)) => self.length = Some(n),
            None => {}
        }
        self
    }

    /// Record one value in 0..=max. `pick` only runs for a new random value,
    /// so its own randomness never needs to be recorded.
    pub fn draw(&mut self, max: u64, pick: impl FnOnce(&mut Self, &mut Rng) -> u64) -> u64 {
        let value = if let Some(value) = self.prefix.get(self.used.len()) {
            *value
        } else if let Some(mut rng) = self.rng.take() {
            let value = pick(self, &mut rng);
            self.rng = Some(rng);
            value
        } else {
            0
        };
        let value = value.min(max);
        self.used.push((value, max));
        value
    }

    /// An unrecorded decision about how to pick later values.
    pub fn plan<T>(&mut self, simplest: T, plan: impl FnOnce(&Hints, &mut Rng) -> T) -> T {
        match &mut self.rng {
            Some(rng) => plan(&self.hints, rng),
            None => simplest,
        }
    }

    pub fn choices(&self) -> Vec<u64> {
        self.used.iter().map(|&(value, _)| value).collect()
    }

    /// Replay needs all the draws. For equality, number objects in order
    /// of first use and include only their values and live caller clones.
    /// Work with draws rather than display strings (e.g. NaN payloads).
    pub fn candidate(&self) -> Candidate {
        let choices = self.choices();
        let key = (!self.objects.is_empty()).then(|| {
            let mut key = choices.clone();
            for object in &self.objects {
                if let Some(at) = object.keep {
                    key[at] = 0;
                }
            }
            let mut live: Vec<_> = self.objects.iter().filter(|o| !o.uses.is_empty()).collect();
            live.sort_unstable_by_key(|o| o.uses[0]);
            for (id, object) in live.iter().enumerate() {
                for &at in &object.uses {
                    key[at] = id as u64;
                }
                key.push(object.value.len() as u64);
                key.extend_from_slice(&choices[object.value.clone()]);
                if let Some(at) = object.keep {
                    key.push(choices[at]);
                }
            }
            // The stored values precede the selections. Remove them last
            // so the positions above are still those of the v1 recording.
            for object in self.objects.iter().rev() {
                key.drain(object.value.clone());
            }
            key
        });
        Candidate { choices, key }
    }

    /// Enumerate one recording per call. A parameter either uses its own
    /// object or shares the object of an earlier parameter that used its
    /// own. Only the first initialization of an unused object is needed.
    fn next_distinct(&self, at: usize, next: u64) -> Option<u64> {
        for object in &self.objects {
            if object.keep == Some(at) && object.uses.is_empty() {
                return None;
            }
            let Some((selector, options)) = object.selector else {
                continue;
            };
            if at != selector {
                continue;
            }
            if self.used[object.value.clone()].iter().any(|&(v, _)| v != 0) {
                return None;
            }
            let earlier = |index: &usize| {
                *index < object.index
                    && self.objects.iter().any(|o| {
                        o.index == *index && o.selector.is_some_and(|(i, _)| self.used[i].0 == 0)
                    })
            };
            return options[next as usize..]
                .iter()
                .position(earlier)
                .map(|n| next + n as u64);
        }
        Some(next)
    }

    /// How many choices were made so far.
    pub fn position(&self) -> usize {
        self.used.len()
    }

    /// Replace the last choice with 0 and forget what followed it, so that
    /// new choices take its place.
    fn expand(&mut self) {
        if let Some((value, _)) = self.used.last_mut() {
            *value = 0;
        }
        self.prefix.truncate(self.used.len());
        self.expanded = true;
    }

    pub fn number(&mut self, max: u64) -> u64 {
        self.draw(max, |source, rng| source.magnitude(rng, max))
    }

    /// Pick an unrecorded value for a draw of a number up to `max`.
    pub fn magnitude(&mut self, rng: &mut Rng, max: u64) -> u64 {
        match self.shape {
            Shape::Ascending(last) => {
                let next = last.saturating_add(rng.up_to(3) * rng.up_to(9)).min(max);
                self.shape = Shape::Ascending(next);
                return next;
            }
            Shape::Runs(Some(last)) if rng.up_to(15) > 0 => return last,
            _ => {}
        }
        let near = |rng: &mut Rng, value: u64| match rng.up_to(3) {
            0 => value.saturating_sub(1),
            1 => value.saturating_add(1),
            _ => value,
        };
        let value = match rng.up_to(99) {
            0..=34 => rng.up_to(max.min(20)),
            35..=49 => [0, 1, max, max - max.min(1), max / 2, max / 2 + 1][rng.up_to(5) as usize],
            50..=69 if !self.hints.numbers.is_empty() => {
                let last = self.hints.numbers.len() as u64 - 1;
                let value = self.hints.numbers[rng.up_to(last) as usize];
                // A literal is often the bound of the valid range below it.
                match rng.up_to(1) {
                    0 => rng.up_to(value),
                    _ => near(rng, value),
                }
            }
            70..=79 if !self.used.is_empty() => {
                let value = self.used[rng.up_to(self.used.len() as u64 - 1) as usize].0;
                near(rng, value)
            }
            80..=94 => {
                let bits = rng.up_to(63);
                rng.next() >> bits
            }
            _ => rng.up_to(max),
        };
        let value = if value > max { rng.up_to(max) } else { value };
        if let Shape::Runs(last) = &mut self.shape {
            *last = Some(value);
        }
        value
    }

    /// A string literal from the file, or nothing.
    pub fn text(&mut self) -> &'static str {
        self.plan("", |hints, rng| match hints.texts.len() as u64 {
            n if n > 0 && rng.up_to(3) == 0 => hints.texts[rng.up_to(n - 1) as usize],
            _ => "",
        })
    }

    /// Continuation flags surround each element, so removing a flag and its
    /// element while shrinking removes that element and leaves the others.
    pub fn repeat(&mut self, planned: usize, mut element: impl FnMut(&mut Self, usize)) {
        let length = self.length.take();
        let outer = (self.shape, std::mem::replace(&mut self.nested, true));
        self.shape = self.plan(Shape::Independent, |_, rng| match rng.up_to(7) {
            0 | 1 => Shape::Ascending(rng.up_to(3)),
            2 => Shape::Runs(None),
            _ => Shape::Independent,
        });
        let mut n = 0;
        while n < MAX_LENGTH {
            if let Some(length) = length {
                self.propose(&[u64::from(n < length)]);
            }
            if self.draw(1, |_, _| u64::from(n < planned)) == 0 {
                break;
            }
            element(self, n);
            n += 1;
        }
        self.capped |= n == MAX_LENGTH;
        (self.shape, self.nested) = outer;
    }

    pub fn length(&mut self) -> usize {
        let nested = self.nested;
        let length = self.plan(0, |hints, rng| match rng.up_to(99) {
            0..=9 => 0,
            10..=74 => 1 + rng.up_to(7),
            75..=84 if !hints.numbers.is_empty() => {
                let value = hints.numbers[rng.up_to(hints.numbers.len() as u64 - 1) as usize];
                let most = if nested { 64 } else { MAX_LENGTH as u64 };
                value.min(most - 1) + rng.up_to(1)
            }
            // A counter with eight bits overflows at 256 elements. Such an
            // input takes long, so only a few have this size.
            85 | 86 if !nested => 256 + rng.up_to(MAX_LENGTH as u64 - 256),
            _ => rng.up_to(32),
        });
        length as usize
    }
}

/// The longest slice, vector or string.
pub const MAX_LENGTH: usize = 300;

pub struct Candidate {
    pub choices: Vec<u64>,
    /// Only needed when different recordings can describe the same call.
    pub key: Option<Vec<u64>>,
}

pub struct All {
    pub inputs: Vec<Candidate>,
    /// False if [`MAX_LENGTH`] left some out.
    pub complete: bool,
}

/// All inputs in order when there are at most `limit`, otherwise None.
/// `generate` must draw every choice that makes up one input, starting with
/// the `fixed` ones. Long vectors come early in this order, so also limit
/// the work to 16 varying draws per input on average. A singleton enum
/// tag, like the method prefix, is fixed but still needed for replay.
pub fn enumerate(
    fixed: &[u64],
    limit: usize,
    mut generate: impl FnMut(&mut Source),
) -> Option<All> {
    if limit == 0 {
        return None;
    }
    let mut shared = false;
    let all = recordings(fixed, limit, false, |s| {
        generate(s);
        shared = !s.objects.is_empty();
    });
    // A small set of calls can have far more than `limit` recordings.
    if all.is_none() && shared {
        return recordings(fixed, limit, true, generate);
    }
    all
}

fn recordings(
    fixed: &[u64],
    limit: usize,
    distinct: bool,
    mut generate: impl FnMut(&mut Source),
) -> Option<All> {
    let mut all = All {
        inputs: Vec::new(),
        complete: true,
    };
    let mut prefix = fixed.to_vec();
    let mut draws = limit.saturating_mul(16);
    // Bound the space for constant tags separately. An array of singleton
    // enums can add arbitrarily many words without adding any choices.
    let mut tags = draws;
    loop {
        let mut source = Source::replay(prefix);
        generate(&mut source);
        if all.inputs.len() == limit {
            return None;
        }
        let arguments = source.used.get(fixed.len()..)?;
        // Even with one recording per call, every argument can take its
        // own object. Don't retry an entire large integer range.
        if arguments.iter().any(|&(_, max)| max >= limit as u64) {
            return None;
        }
        let mut constant = arguments.iter().filter(|(_, max)| *max == 0).count();
        // In the second pass each sharing pattern already has a single
        // recording. Charge selectors to storage, like fixed enum tags.
        if distinct {
            constant += source
                .objects
                .iter()
                .filter(|o| o.selector.is_some())
                .count();
        }
        tags = tags.checked_sub(constant)?;
        draws = draws.checked_sub(arguments.len() - constant)?;
        all.inputs.push(if distinct {
            Candidate {
                choices: source.choices(),
                key: None,
            }
        } else {
            source.candidate()
        });
        all.complete &= !source.capped;
        let next = (fixed.len()..source.used.len()).rev().find_map(|at| {
            let (value, max) = source.used[at];
            if value == max {
                return None;
            }
            let next = if distinct {
                source.next_distinct(at, value + 1)?
            } else {
                value + 1
            };
            Some((at, next))
        });
        let Some((last, next)) = next else {
            return Some(all);
        };
        prefix = source.used[..last]
            .iter()
            .map(|&(value, _)| value)
            .collect();
        prefix.push(next);
    }
}

/// A call can spin until another one acts, and it never waits. Interrupt it
/// after so many steps, even if no recorded choice does.
const STREAK: u64 = 1_000;

/// How far ahead a random order plans. A spinning call has no last step.
const FARTHEST: u64 = 20_000;

/// One number for a complete random order of the calls. `steps` says how
/// long a call runs, as far as earlier runs showed it. Odd numbers stand for
/// an order with few switches.
pub fn order(rng: &mut Rng, steps: u64, few: bool) -> u64 {
    let random = 1 + rng.up_to(u64::from(u32::MAX >> 1) - 1);
    steps.min(FARTHEST) << 32 | random << 1 | u64::from(few)
}

/// How often the calls of one random run switch. Some defects need a switch
/// at every chance. Others need a call to run far ahead of the others and
/// then stop at one exact step.
enum Pace {
    Recorded,
    /// Each stretch has at most this number of steps, later ones more.
    Often(u64),
    /// Only this many switches, during so many steps.
    Rarely(u64, u64),
}

/// Decides which call continues at each step. The choices hold one number for
/// each stretch, so a late switch needs no more of them than an early one.
pub struct Order {
    pace: Pace,
    /// Steps until the current call is interrupted, or 0 for never.
    left: Option<u64>,
    stretches: u32,
    streak: u64,
    current: Option<usize>,
    /// Steps of each call at which another one could have continued.
    steps: Vec<u64>,
}

impl Order {
    /// Start the part of the choices that decides the order. Its first value
    /// is 0 if the others follow one by one. Any other value stands for all
    /// of them, because their number is only known after the run. The source
    /// then records the single ones instead.
    pub fn new(source: &mut Source) -> Self {
        let mut pace = Pace::Recorded;
        let number = source.draw(u64::MAX, |_, _| 0);
        if number > 0 {
            source.expand();
            let mut rng = Rng::new(number);
            pace = match number & 1 {
                0 => Pace::Often([1, 2, 4, 8, 16, 32][rng.up_to(5) as usize]),
                _ => Pace::Rarely(1 + rng.up_to(2), (number >> 32).max(32)),
            };
            source.rng = Some(rng);
        }
        Self {
            pace,
            left: None,
            stretches: 0,
            streak: 0,
            current: None,
            steps: Vec::new(),
        }
    }

    /// Choose the call that continues. `current` is the one that ran last, if
    /// it can continue. `others` are the other ones that can, in order.
    pub fn next(&mut self, source: &mut Source, current: Option<usize>, others: &[usize]) -> usize {
        let any = |source: &mut Source| match others.len() as u64 {
            1 => others[0],
            n => others[source.draw(n - 1, |_, rng| rng.up_to(n - 1)) as usize],
        };
        let next = match current {
            Some(call) if others.is_empty() => call,
            Some(call) => match self.stays(source, call) {
                Some(true) => call,
                Some(false) => any(source),
                // Take turns, so that every other call gets one.
                None => *others.iter().find(|id| **id > call).unwrap_or(&others[0]),
            },
            None => any(source),
        };
        if self.current == Some(next) {
            self.streak += 1;
        } else {
            self.current = Some(next);
            self.left = None;
            self.streak = 0;
        }
        next
    }

    /// Whether this call continues although another one could. None if it ran
    /// for too long.
    fn stays(&mut self, source: &mut Source, call: usize) -> Option<bool> {
        if self.steps.len() <= call {
            self.steps.resize(call + 1, 0);
        }
        self.steps[call] += 1;
        source.steps = source.steps.max(self.steps[call]);
        let left = match self.left {
            Some(left) => left,
            None => source.draw(u64::MAX, |_, rng| self.stretch(rng)),
        };
        self.left = Some(left.saturating_sub(1));
        match left {
            0 => (self.streak < STREAK).then_some(true),
            1 => {
                if let Pace::Rarely(switches, _) = &mut self.pace {
                    *switches = switches.saturating_sub(1);
                }
                Some(false)
            }
            _ => Some(true),
        }
    }

    /// The length of the next stretch of a random order.
    fn stretch(&mut self, rng: &mut Rng) -> u64 {
        self.stretches += 1;
        match self.pace {
            Pace::Recorded | Pace::Rarely(0, _) => 0,
            // Never stop switching, but keep the number of choices small.
            Pace::Often(most) => 1 + rng.up_to((most << (self.stretches / 256).min(32)) - 1),
            Pace::Rarely(_, steps) => match rng.up_to(3) {
                0 => 1 + rng.up_to(3),
                // Many calls change shared state just before they return.
                1 => steps - rng.up_to(7),
                _ => 1 + rng.up_to(steps),
            },
        }
    }
}

/// Draws past the end give 0, so zeros at the end change nothing. Keep the
/// first `input` choices, which stand for the arguments.
pub fn trim(choices: &mut Vec<u64>, input: usize) {
    while choices.len() > input && choices.last() == Some(&0) {
        choices.pop();
    }
}

/// Simpler variants, most aggressive first. Every one is strictly simpler:
/// shorter, or equally long with one smaller value.
pub fn simpler(choices: &[u64]) -> impl Iterator<Item = Vec<u64>> + '_ {
    let shorter = [256, 128, 64, 32, 8, 4, 3, 2, 1]
        .iter()
        .copied()
        .flat_map(move |size| {
            (0..choices.len().saturating_sub(size - 1))
                .rev()
                .step_by(size.div_ceil(8).max(1))
                .map(move |start| {
                    let mut shorter = choices.to_vec();
                    shorter.drain(start..start + size);
                    shorter
                })
        });
    // The elements of a long collection, all at once. Every second or third
    // choice says that another one follows.
    let elements = [256, 64, 16].iter().copied().flat_map(move |size| {
        let starts = (0..choices.len().saturating_sub(size - 1)).step_by(size / 2);
        starts.flat_map(move |start| {
            [(2, 0), (2, 1), (3, 0), (3, 1), (3, 2)]
                .iter()
                .copied()
                .filter_map(move |(every, flag)| {
                    let mut smaller = choices.to_vec();
                    for (i, value) in smaller[start..start + size].iter_mut().enumerate() {
                        if i % every != flag {
                            *value = 0;
                        }
                    }
                    (smaller != choices).then_some(smaller)
                })
        })
    });
    let smaller = choices.iter().enumerate().flat_map(move |(i, &value)| {
        std::iter::successors(Some(value), |step| Some(step / 2))
            .take_while(|step| *step > 0)
            .map(move |step| {
                let mut smaller = choices.to_vec();
                smaller[i] = value - step;
                smaller
            })
    });
    shorter.chain(elements).chain(smaller)
}

/// Variants with one switch less. The choices from `start` on are stretches
/// of the calls, so let one run for the steps of the next one but one too.
fn joined(choices: &[u64], start: usize) -> impl Iterator<Item = Vec<u64>> + '_ {
    (start..choices.len().saturating_sub(2)).map(move |at| {
        let mut joined = choices.to_vec();
        joined.drain(at + 1..at + 3);
        joined[at] = joined[at].saturating_add(choices[at + 2]);
        joined
    })
}

/// Repeat the first simpler variant that still fails until none does or
/// `attempts` run out. The flag is false when they ran out. `order` is the
/// position of the first stretch.
pub fn shrink(
    mut current: Vec<u64>,
    order: usize,
    mut attempts: usize,
    mut fails: impl FnMut(&[u64]) -> bool,
) -> (Vec<u64>, bool) {
    // Go on where the last variant was found, not from the start. A long
    // input has thousands of variants.
    let mut at = 0;
    loop {
        let mut stopped = false;
        let variants = || joined(&current, order).chain(simpler(&current)).enumerate();
        let next = variants()
            .skip(at)
            .chain(variants().take(at))
            .find(|(_, candidate)| {
                stopped = attempts == 0;
                attempts = attempts.saturating_sub(1);
                stopped || fails(candidate)
            });
        match next {
            Some((i, candidate)) if !stopped => (at, current) = (i, candidate),
            Some(_) => return (current, false),
            None => return (current, true),
        }
    }
}

/// Hexadecimal LEB128, short for the small values shrinking leaves behind.
/// `_0100x256_` stands for 256 times the choices `0100`.
pub fn encode(choices: &[u64]) -> String {
    let mut text = String::from("v1-");
    let mut start = 0;
    while start < choices.len() {
        let rest = &choices[start..];
        // Miri repeats this for every input, so only look at a few units.
        let repeated = (1..=4.min(rest.len()))
            .map(|unit| {
                let mut units = rest.chunks_exact(unit);
                (
                    unit,
                    units
                        .by_ref()
                        .take_while(|next| *next == &rest[..unit])
                        .count(),
                )
            })
            .find(|(unit, count)| unit * count >= 12 && *count > 1);
        let Some((unit, count)) = repeated else {
            hexadecimal(rest[0], &mut text);
            start += 1;
            continue;
        };
        text.push('_');
        for &choice in &rest[..unit] {
            hexadecimal(choice, &mut text);
        }
        text.push('x');
        text.push_str(&count.to_string());
        text.push('_');
        start += unit * count;
    }
    text
}

fn hexadecimal(choice: u64, text: &mut String) {
    let mut rest = choice;
    loop {
        let byte = (rest & 0x7f) as u8 | if rest > 0x7f { 0x80 } else { 0 };
        for digit in [byte >> 4, byte & 0xf] {
            text.extend(char::from_digit(digit.into(), 16));
        }
        rest >>= 7;
        if rest == 0 {
            return;
        }
    }
}

/// More choices than any input has.
const MOST: usize = 1 << 22;

pub fn decode(text: &str) -> Option<Vec<u64>> {
    let mut all = Vec::new();
    for part in text.strip_prefix("v1-")?.split('_') {
        let (digits, count) = match part.split_once('x') {
            Some((digits, count)) if count.bytes().all(|b| b.is_ascii_digit()) => {
                (digits, count.parse::<usize>().ok()?)
            }
            Some(_) => return None,
            None => (part, 1),
        };
        let choices = numbers(digits.as_bytes())?;
        if choices.len().checked_mul(count)? > MOST - all.len() {
            return None;
        }
        all.extend(choices.repeat(count));
    }
    Some(all)
}

fn numbers(digits: &[u8]) -> Option<Vec<u64>> {
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    let mut choices = Vec::new();
    let (mut value, mut shift) = (0u64, 0u32);
    for pair in digits.chunks(2) {
        let digit = |at: usize| char::from(pair[at]).to_digit(16);
        let byte = digit(0)? << 4 | digit(1)?;
        let part = u64::from(byte & 0x7f);
        if shift > 63 || part << shift >> shift != part {
            return None;
        }
        value |= part << shift;
        if byte & 0x80 == 0 {
            choices.push(value);
            (value, shift) = (0, 0);
        } else {
            shift += 7;
        }
    }
    (shift == 0).then_some(choices)
}
