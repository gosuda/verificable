//! Stream the same JSON triple as dst1 through SHA-256. Only the displayed
//! strings are shortened. A later replay must still match the entire path.
use super::{Value, bounded::Hash, sha256};
use std::{
    cell::RefCell,
    fmt,
    io::{BufWriter, Write},
};

const LIMIT: usize = 16 * 1024;
const ELISION: &str = " … ";

#[derive(Default)]
struct Preview {
    text: String,
    clipped: bool,
}

impl Preview {
    // Keep the first and last parts of each field, including the final state.
    // Discard a full block at a time so many short writes stay linear.
    fn push(&mut self, mut text: &str) {
        while !text.is_empty() {
            let mut n = text.len().min(LIMIT);
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            self.text.push_str(&text[..n]);
            text = &text[n..];
            if self.text.len() >= 2 * LIMIT {
                self.trim();
            }
        }
    }

    fn trim(&mut self) {
        if self.text.len() <= LIMIT {
            return;
        }
        let mut first = LIMIT / 2;
        let mut last = self.text.len() - LIMIT / 2 + ELISION.len();
        while !self.text.is_char_boundary(first) {
            first -= 1;
        }
        while !self.text.is_char_boundary(last) {
            last += 1;
        }
        self.text.replace_range(first..last, ELISION);
        self.clipped = true;
    }
}

// Mirror the user's Debug output to the preview while Serde escapes the full
// string into the hash. Format each value exactly once.
struct Field<'a> {
    full: fmt::Arguments<'a>,
    preview: RefCell<Preview>,
}

impl fmt::Display for Field<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct Both<'a>(&'a mut dyn fmt::Write, &'a mut Preview);

        impl fmt::Write for Both<'_> {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                self.1.push(text);
                self.0.write_str(text)
            }
        }

        fmt::write(&mut Both(out, &mut self.preview.borrow_mut()), self.full)
    }
}

pub(super) struct Details {
    pub fields: [String; 3],
    pub digest: String,
    pub truncated: bool,
}

impl Details {
    pub fn new(args: [fmt::Arguments<'_>; 3]) -> Self {
        let parts = args.map(|full| Field {
            full,
            preview: RefCell::default(),
        });
        let [trace, states, reason] = &parts;
        let mut hash = BufWriter::new(Hash::default());
        serde_json::to_writer(
            &mut hash,
            &[
                format_args!("{trace}"),
                format_args!("{states}"),
                format_args!("{reason}"),
            ],
        )
        .expect("writing strings to a digest");
        hash.flush().unwrap();
        let digest = hash.into_parts().0.finish();
        let mut truncated = false;
        let fields = parts.map(|field| {
            let mut preview = field.preview.into_inner();
            preview.trim();
            truncated |= preview.clipped;
            preview.text
        });
        Self {
            fields,
            digest,
            truncated,
        }
    }
}

// Bind the clipped display to the original digest without changing old tokens.
pub(super) fn summary(digest: &str, fields: [&str; 3]) -> String {
    sha256(&serde_json::to_vec(&(digest, fields)).unwrap())
}

pub(super) fn matches(bad: &Value, digest: &str, input_only: bool) -> bool {
    let Some(reason) = bad["reason"].as_str() else {
        return false;
    };
    let fields = if input_only {
        if ["schedule_seed", "trace", "states"]
            .into_iter()
            .any(|key| bad.get(key) != Some(&Value::Null))
        {
            return false;
        }
        ["", "", reason]
    } else {
        let (Some(trace), Some(states)) = (bad["trace"].as_str(), bad["states"].as_str()) else {
            return false;
        };
        [trace, states, reason]
    };
    match bad.get("details_truncated") {
        Some(Value::Bool(true)) => {
            fields.iter().all(|s| s.len() <= LIMIT)
                && fields.iter().any(|s| s.contains(ELISION))
                && bad["summary_digest"] == summary(digest, fields)
        }
        None => {
            bad.get("summary_digest").is_none()
                && sha256(&serde_json::to_vec(&fields).unwrap()) == digest
        }
        _ => false,
    }
}
