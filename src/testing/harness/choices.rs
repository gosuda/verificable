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

/// Values worth trying more often: literals in the file and the last draws.
#[derive(Clone, Copy, Default)]
pub struct Hints {
    pub numbers: &'static [u64],
    pub texts: &'static [&'static str],
}

pub struct Source {
    prefix: Vec<u64>,
    used: Vec<(u64, u64)>,
    rng: Option<Rng>,
    hints: Hints,
    pub shape: Shape,
    /// A collection reached [`MAX_LENGTH`], so longer ones were left out.
    pub capped: bool,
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
            shape: Shape::Independent,
            capped: false,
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
            shape: Shape::Independent,
            capped: false,
        }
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

    /// How many choices were made so far.
    pub fn position(&self) -> usize {
        self.used.len()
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
        let outer = self.shape;
        self.shape = self.plan(Shape::Independent, |_, rng| match rng.up_to(7) {
            0 | 1 => Shape::Ascending(rng.up_to(3)),
            2 => Shape::Runs(None),
            _ => Shape::Independent,
        });
        let mut n = 0;
        while n < MAX_LENGTH && self.draw(1, |_, _| u64::from(n < planned)) == 1 {
            element(self, n);
            n += 1;
        }
        self.capped |= n == MAX_LENGTH;
        self.shape = outer;
    }

    pub fn length(&mut self) -> usize {
        self.plan(0, |hints, rng| match rng.up_to(99) {
            0..=9 => 0,
            10..=74 => 1 + rng.up_to(7) as usize,
            75..=84 if !hints.numbers.is_empty() => {
                let value = hints.numbers[rng.up_to(hints.numbers.len() as u64 - 1) as usize];
                (value.min(MAX_LENGTH as u64 - 1) + rng.up_to(1)) as usize
            }
            _ => rng.up_to(32) as usize,
        })
    }
}

/// The longest slice, vector or string.
pub const MAX_LENGTH: usize = 128;

pub struct All {
    pub inputs: Vec<Vec<u64>>,
    /// False if [`MAX_LENGTH`] left some out.
    pub complete: bool,
}

/// All inputs in order when there are at most `limit`, otherwise None.
/// `generate` must draw every choice that makes up one input, starting with
/// the `fixed` ones. Long vectors come early in this order, so also give up
/// after 16 draws per input.
pub fn enumerate(
    fixed: &[u64],
    limit: usize,
    mut generate: impl FnMut(&mut Source),
) -> Option<All> {
    let mut all = All {
        inputs: Vec::new(),
        complete: true,
    };
    let mut prefix = fixed.to_vec();
    let mut draws = limit.saturating_mul(16);
    loop {
        let mut source = Source::replay(prefix);
        generate(&mut source);
        if all.inputs.len() == limit || draws < source.used.len() {
            return None;
        }
        draws -= source.used.len();
        all.inputs.push(source.choices());
        all.complete &= !source.capped;
        let last = source.used.iter().rposition(|&(value, max)| value < max);
        let Some(last) = last.filter(|last| *last >= fixed.len()) else {
            return Some(all);
        };
        prefix = source.used[..last]
            .iter()
            .map(|&(value, _)| value)
            .collect();
        prefix.push(source.used[last].0 + 1);
    }
}

/// Random choices for a schedule, where 0 keeps the current call running.
/// Some schedules switch at every chance and others once or twice, because
/// some defects need a call to run far ahead of the others.
pub fn schedule(rng: &mut Rng) -> Vec<u64> {
    let gap = [0, 1, 3, 7, 15, 31][rng.up_to(5) as usize];
    let length = if rng.up_to(3) == 0 { 512 } else { 48 };
    let mut choices: Vec<u64> = (0..length)
        .map(|_| match rng.up_to(gap) {
            0 => 1 + rng.up_to(1),
            _ => 0,
        })
        .collect();
    trim(&mut choices, 0);
    choices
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
        .into_iter()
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
    let smaller = choices.iter().enumerate().flat_map(move |(i, &value)| {
        std::iter::successors(Some(value), |step| Some(step / 2))
            .take_while(|step| *step > 0)
            .map(move |step| {
                let mut smaller = choices.to_vec();
                smaller[i] = value - step;
                smaller
            })
    });
    shorter.chain(smaller)
}

/// Repeat the first simpler variant that still fails until none does or
/// `attempts` run out. The flag is false when they ran out.
pub fn shrink(
    mut current: Vec<u64>,
    mut attempts: usize,
    mut fails: impl FnMut(&[u64]) -> bool,
) -> (Vec<u64>, bool) {
    loop {
        let mut stopped = false;
        let next = simpler(&current).find(|candidate| {
            stopped = attempts == 0;
            attempts = attempts.saturating_sub(1);
            stopped || fails(candidate)
        });
        match next {
            Some(candidate) if !stopped => current = candidate,
            Some(_) => return (current, false),
            None => return (current, true),
        }
    }
}

/// Hexadecimal LEB128, short for the small values shrinking leaves behind.
pub fn encode(choices: &[u64]) -> String {
    let mut text = String::from("v1-");
    for &choice in choices {
        let mut rest = choice;
        loop {
            let byte = (rest & 0x7f) as u8 | if rest > 0x7f { 0x80 } else { 0 };
            // Miri repeats this for every input, where format! is slow.
            for digit in [byte >> 4, byte & 0xf] {
                text.extend(char::from_digit(digit.into(), 16));
            }
            rest >>= 7;
            if rest == 0 {
                break;
            }
        }
    }
    text
}

pub fn decode(text: &str) -> Option<Vec<u64>> {
    let digits = text.strip_prefix("v1-")?.as_bytes();
    if digits.len() % 2 != 0 {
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
