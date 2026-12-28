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
                near(rng, value)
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

pub const MAX_LENGTH: usize = 128;

/// All inputs in order when there are at most `limit`, otherwise None.
/// `generate` must draw every choice that makes up one input. Long vectors
/// come early in this order, so also give up after 16 draws per input.
pub fn enumerate(limit: usize, mut generate: impl FnMut(&mut Source)) -> Option<Vec<Vec<u64>>> {
    let mut all = Vec::new();
    let mut prefix = Vec::new();
    let mut draws = limit.saturating_mul(16);
    loop {
        let mut source = Source::replay(prefix);
        generate(&mut source);
        if all.len() == limit || draws < source.used.len() {
            return None;
        }
        draws -= source.used.len();
        all.push(source.choices());
        let last = source.used.iter().rposition(|&(value, max)| value < max);
        let Some(last) = last else { return Some(all) };
        prefix = source.used[..last]
            .iter()
            .map(|&(value, _)| value)
            .collect();
        prefix.push(source.used[last].0 + 1);
    }
}

/// Simpler variants, most aggressive first. Every one is strictly simpler:
/// shorter, or equally long with one smaller value.
pub fn simpler(choices: &[u64]) -> Vec<Vec<u64>> {
    let mut all = Vec::new();
    for size in [32, 8, 4, 3, 2, 1] {
        for start in (0..choices.len().saturating_sub(size - 1)).rev() {
            let mut shorter = choices.to_vec();
            shorter.drain(start..start + size);
            all.push(shorter);
        }
    }
    for (i, &value) in choices.iter().enumerate() {
        let mut step = value;
        while step > 0 {
            let mut smaller = choices.to_vec();
            smaller[i] = value - step;
            all.push(smaller);
            step /= 2;
        }
    }
    all
}

/// Repeat the first simpler variant that still fails until none does or
/// `attempts` run out. The flag is false when they ran out.
pub fn shrink(
    mut current: Vec<u64>,
    mut attempts: usize,
    mut fails: impl FnMut(&[u64]) -> bool,
) -> (Vec<u64>, bool) {
    'again: loop {
        for candidate in simpler(&current) {
            if attempts == 0 {
                return (current, false);
            }
            attempts -= 1;
            if fails(&candidate) {
                current = candidate;
                continue 'again;
            }
        }
        return (current, true);
    }
}

/// Hexadecimal LEB128, short for the small values shrinking leaves behind.
pub fn encode(choices: &[u64]) -> String {
    let mut text = String::from("v1-");
    for &choice in choices {
        let mut rest = choice;
        loop {
            let byte = (rest & 0x7f) as u8 | if rest > 0x7f { 0x80 } else { 0 };
            text.push_str(&format!("{byte:02x}"));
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
        let pair = std::str::from_utf8(pair).ok()?;
        if !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = u8::from_str_radix(pair, 16).ok()?;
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
