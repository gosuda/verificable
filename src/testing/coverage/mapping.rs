//! Rust emits one-based line and byte-column positions. Contracts and unused
//! items were blanked in place. Check both ends of each half-open code region
//! against the target so adjacent functions on one line remain distinct.
use super::{Count, Span, Totals};
use crate::testing::TestTarget;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
struct Region {
    start: (usize, usize),
    end: (usize, usize),
}

#[derive(Clone, Debug, Default)]
pub(super) struct Hits {
    pub lines: BTreeMap<usize, u64>,
    regions: BTreeMap<Region, u64>,
    // Positive visits outside this target. These must never introduce a
    // region into the denominator or change another target's own report.
    calls: BTreeMap<Region, u64>,
}

impl Hits {
    fn add(&mut self, region: Region, count: u64) {
        // Different instantiations and the safe/unsafe copies can refer to
        // the same physical region. Keep the largest count on each line.
        let hits = self.regions.entry(region).or_default();
        *hits = (*hits).max(count);
        let last = region.end.0 - usize::from(region.end.1 == 1);
        for line in region.start.0..=last {
            let hits = self.lines.entry(line).or_default();
            *hits = (*hits).max(count);
        }
    }

    pub fn merge(&mut self, other: &Self) {
        for (&region, &count) in &other.regions {
            self.add(region, count);
        }
        for (&region, &count) in &other.calls {
            self.call(region, count);
        }
    }

    fn call(&mut self, region: Region, count: u64) {
        let hits = self.calls.entry(region).or_default();
        *hits = (*hits).max(count);
    }

    // Only after collecting all measured targets do we know which helper
    // regions are in scope. Match the full span, even on a shared line.
    pub fn include_calls(&mut self) {
        for (region, count) in std::mem::take(&mut self.calls) {
            if self.regions.contains_key(&region) {
                self.add(region, count);
            }
        }
    }

    pub fn totals(&self) -> Totals {
        fn count(map: &BTreeMap<impl Ord, u64>) -> Count {
            Count {
                total: map.len(),
                covered: map.values().filter(|&&n| n > 0).count(),
            }
        }
        Totals {
            lines: count(&self.lines),
            regions: count(&self.regions),
        }
    }

    pub fn uncovered(&self) -> Vec<Span> {
        let mut spans: Vec<Span> = Vec::new();
        for (&line, &hits) in &self.lines {
            if hits == 0 {
                if let Some(prev) = spans.last_mut()
                    && line == prev.end + 1
                {
                    prev.end = line;
                } else {
                    spans.push(Span {
                        start: line,
                        end: line,
                    });
                }
            }
        }
        spans
    }
}

#[derive(Deserialize)]
struct Export {
    #[serde(rename = "type")]
    kind: String,
    data: Vec<Data>,
}

#[derive(Deserialize)]
struct Data {
    functions: Vec<Function>,
}

// Start and end, count, file index, expanded file index, region kind.
type RawRegion = (usize, usize, usize, usize, u64, usize, usize, u32);

#[derive(Deserialize)]
struct Function {
    filenames: Vec<PathBuf>,
    regions: Vec<RawRegion>,
}

pub(super) struct Source {
    // Starts in the original file, including any UTF-8 byte order mark.
    lines: Vec<usize>,
    end: usize,
}

impl Source {
    pub fn new(source: &str, offset: usize) -> Self {
        // The original text still includes the BOM. Only the first line
        // needs an adjustment to the byte position of its first column.
        let starts = source.match_indices('\n').map(|(i, _)| i + 1);
        Self {
            lines: std::iter::once(offset).chain(starts).collect(),
            end: source.len(),
        }
    }

    fn offset(&self, (line, column): (usize, usize)) -> Option<usize> {
        let start = self.lines.get(line.checked_sub(1)?)?;
        let position = start.checked_add(column.checked_sub(1)?)?;
        let end = self.lines.get(line).map_or(self.end, |next| next - 1);
        (position <= end).then_some(position)
    }

    pub fn read(&self, data: &[u8], root: &Path, target: &TestTarget) -> Option<Hits> {
        let export: Export = serde_json::from_slice(data).ok()?;
        if export.kind != "llvm.coverage.json.export" || export.data.len() != 1 {
            return None;
        }
        let modules = [
            root.join("src/subject.rs"),
            root.join("src/unsafe_subject.rs"),
        ];
        let mut hits = Hits::default();
        for function in export.data.into_iter().flat_map(|d| d.functions) {
            for (a, b, c, d, count, file, _, kind) in function.regions {
                // Only code regions, never expansion, gap or branch records.
                if kind != 0 || !modules.contains(function.filenames.get(file)?) {
                    continue;
                }
                // Generated checkers begin below the original text.
                if a > self.lines.len() {
                    continue;
                }
                let region = Region {
                    start: (a, b),
                    end: (c, d),
                };
                let start = self.offset(region.start)?;
                let end = self.offset(region.end)?;
                if start >= end {
                    continue;
                }
                if target.start <= start && end <= target.end {
                    hits.add(region, count);
                } else if count > 0 {
                    hits.call(region, count);
                }
            }
        }
        // A successful native test must have reached its function. An empty
        // or unrelated profile is missing evidence, never zero coverage.
        hits.lines.values().any(|&n| n > 0).then_some(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{analyze, report};
    use serde_json::{Value, json};

    fn read(regions: Value) -> Option<Hits> {
        let source = "fn f() {\n    1;\n}\nfn g() {}";
        let file = analyze::analyze(source).unwrap();
        let target = report::target(&file.functions[0], &file, true);
        let data = json!({
            "type": "llvm.coverage.json.export",
            "data": [{"functions": [{
                "filenames": ["src/subject.rs", "src/unsafe_subject.rs", "src/main.rs"],
                "regions": regions
            }]}]
        });
        Source::new(source, file.offset).read(data.to_string().as_bytes(), Path::new(""), &target)
    }

    #[test]
    fn keeps_only_original_code_regions_and_merges_copies() {
        let hits = read(json!([
            [1, 1, 2, 1, 0, 0, 0, 0],
            [1, 1, 2, 1, 3, 1, 0, 0],
            [2, 5, 2, 6, 0, 0, 0, 0],
            [2, 5, 2, 6, 7, 1, 0, 3],
            [2, 5, 2, 6, 8, 2, 0, 0],
            [4, 1, 4, 10, 9, 0, 0, 0],
            [8, 1, 8, 7, 10, 0, 0, 0]
        ]))
        .unwrap();
        assert_eq!(hits.lines, BTreeMap::from([(1, 3), (2, 0)]));
        assert_eq!(hits.totals().regions.total, 2);
        assert_eq!(hits.totals().regions.covered, 1);
        assert_eq!(json!(hits.uncovered()), json!([{"start": 2, "end": 2}]));
    }

    #[test]
    fn helper_visits_match_complete_spans_in_either_source_order() {
        let mut helper = Hits::default();
        let first = Region {
            start: (4, 1),
            end: (4, 9),
        };
        let second = Region {
            start: (4, 10),
            end: (4, 18),
        };
        helper.add(first, 0);
        helper.add(second, 0);
        let caller = read(json!([
            [1, 1, 2, 1, 1, 0, 0, 0],
            [4, 1, 4, 9, 3, 0, 0, 0],
            [4, 1, 4, 10, 7, 0, 0, 0]
        ]))
        .unwrap();
        for rows in [[&caller, &helper], [&helper, &caller]] {
            let mut file = Hits::default();
            for row in rows {
                file.merge(row);
            }
            file.include_calls();
            assert_eq!(file.lines, BTreeMap::from([(1, 1), (4, 3)]));
            assert_eq!(file.regions[&second], 0);
            assert_eq!(file.totals().regions.total, 3);
            assert_eq!(file.totals().regions.covered, 2);
        }
        assert_eq!(helper.lines[&4], 0);
    }

    #[test]
    fn missing_unrelated_or_invalid_profiles_have_no_totals() {
        for regions in [
            json!([]),
            json!([[1, 1, 2, 1, 0, 0, 0, 0]]),
            json!([[1, 1, 2, 1, 9, 2, 0, 0]]),
            json!([[1, 1, 2, 1, 9, 5, 0, 0]]),
            json!([[1, 1, 2, 1, 9, 0, 0, 0], [2, 7, 2, 99, 1, 0, 0, 0]]),
            json!([[1, 1, 2, 1]]),
        ] {
            assert!(read(regions).is_none());
        }
    }
}
