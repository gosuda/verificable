//! Added only to a temporary copy of the library as a test module.
#![forbid(unsafe_code)]

use super::{Regex, RegexBuilder, RegexOptions, RegexOptionsBuilder};

// Both files come from the pinned archive. The second contains five
// (pattern, case_insensitive) pairs in the order of the selected tests.
include!("item.rs");
include!("patterns.rs");

#[derive(Default)]
struct Counts {
    inputs: usize,
    expected: usize,
    matched: usize,
    mismatches: usize,
}

impl Counts {
    fn check(&mut self, regex: &Regex, text: &str, expected: bool) {
        let matched = regex.is_match(text).expect("match failed");
        self.inputs += 1;
        self.expected += usize::from(expected);
        self.matched += usize::from(matched);
        self.mismatches += usize::from(matched != expected);
    }

    fn finish(self, name: &str) {
        eprintln!(
            "CASE {name} {} {} {} {}",
            self.inputs, self.expected, self.matched, self.mismatches
        );
        assert_eq!(self.mismatches, 0);
    }
}

fn compile((pattern, insensitive): (&str, bool)) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(insensitive)
        .build()
        .expect("invalid pattern")
}

fn variants(literal: &str, mut check: impl FnMut(&str)) {
    let letters = literal.bytes().filter(u8::is_ascii_alphabetic).count();
    let mut seen = std::collections::BTreeSet::new();
    for mut mask in 0..1usize << letters {
        let mut text = String::new();
        for c in literal.chars() {
            if c.is_ascii_alphabetic() {
                text.push(if mask & 1 == 0 {
                    c.to_ascii_lowercase()
                } else {
                    c.to_ascii_uppercase()
                });
                mask >>= 1;
            } else {
                text.push(c);
            }
        }
        check(&text);
        assert!(seen.insert(text), "duplicate case variant");
    }
}

#[test]
fn check_casing_option() {
    let regex = compile(PATTERNS[0]);
    let mut counts = Counts::default();
    variants("TEST foo", |s| counts.check(&regex, s, s == "TEST foo"));
    counts.finish("check_casing_option");
}

#[test]
fn check_override_casing_option() {
    let middle_insensitive = compile(PATTERNS[1]);
    let outside_insensitive = compile(PATTERNS[2]);
    let mut counts = Counts::default();
    variants("FOObarquux", |s| {
        let exact_outside = s.starts_with("FOO") && s.ends_with("quux");
        counts.check(&middle_insensitive, s, exact_outside);
        counts.check(&outside_insensitive, s, &s[3..6] == "bar");
    });
    counts.finish("check_override_casing_option");
}

#[test]
fn check_casing_insensitive_option() {
    let regex = compile(PATTERNS[3]);
    let mut counts = Counts::default();
    variants("TEST FOO", |s| {
        counts.check(&regex, s, s.eq_ignore_ascii_case("TEST FOO"));
    });
    counts.finish("check_casing_insensitive_option");
}

#[test]
fn check_casing_insensitive_option_hard() {
    let regex = compile(PATTERNS[4]);
    let mut counts = Counts::default();
    for c in '\0'..='\x7f' {
        let accepted = c.is_ascii_alphabetic() && !c.eq_ignore_ascii_case(&'f');
        counts.check(&regex, &c.to_string(), accepted);
    }
    counts.finish("check_casing_insensitive_option_hard");
}

// The eight builder flags in src/parse_flags.rs. Bit 3 is not a builder option.
const MASKS: [u32; 8] = [1, 2, 4, 16, 32, 64, 128, 256];

#[test]
fn isolated_item_agrees_with_method() {
    let mut comparisons = 0;
    for mask in MASKS.into_iter().chain([0, u32::MAX]) {
        for enabled in [false, true] {
            let method = RegexOptions::get_flag_value(enabled, mask);
            assert_eq!(get_flag_value(enabled, mask), method);
            comparisons += 1;
        }
    }
    eprintln!("LINK {comparisons}");
}

#[test]
fn assembled_flags() {
    let mut mismatches = 0;
    let mut inputs = 0;
    for bits in 0..=u8::MAX {
        let enabled = |index: u32| bits & (1u8 << index) != 0;
        let mut builder = RegexOptionsBuilder::new();
        builder
            .case_insensitive(enabled(0))
            .multi_line(enabled(1))
            .dot_matches_new_line(enabled(2))
            .ignore_whitespace(enabled(3))
            .unicode_mode(enabled(4))
            .oniguruma_mode(enabled(5))
            .crlf(enabled(6))
            .ignore_numbered_groups_when_named_groups_exist(enabled(7));
        let expected: u32 = (0..8)
            .zip(MASKS)
            .filter_map(|(i, mask)| enabled(i).then_some(mask))
            .sum();
        inputs += 1;
        mismatches += usize::from(builder.options.compute_flags() != expected);
    }
    eprintln!("FLAGS {inputs} {mismatches}");
    assert_eq!(mismatches, 0);
}
