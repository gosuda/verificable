use super::{File, Gap, Inventory, Plan, State};
use std::{collections::HashMap, ops::Range};
use syn::{Attribute, Item, spanned::Spanned};

// Keep direct siblings, including names that could shadow scalar types.
// Mask only inactive declarations, resolved configuration attributes and
// child module contents. Every remaining byte keeps its source position.
pub(super) struct Projection {
    bytes: Vec<u8>,
    base: usize,
    blocked: Option<&'static str>,
    pub(super) candidates: Vec<(usize, String)>,
}

impl Projection {
    pub(super) fn new(file: &File<'_>, items: &[Item]) -> Self {
        let base = items.first().map_or(0, |i| i.span().byte_range().start);
        let end = items.last().map_or(0, |i| i.span().byte_range().end);
        let bytes = file.text.as_bytes()[base..end].to_vec();
        Self {
            bytes,
            base,
            blocked: None,
            candidates: Vec::new(),
        }
    }

    pub(super) fn block(&mut self, reason: &'static str) {
        self.blocked = Some(reason);
    }

    pub(super) fn mask(&mut self, range: Range<usize>) {
        for byte in &mut self.bytes[range.start - self.base..range.end - self.base] {
            if !matches!(byte, b'\n' | b'\r') {
                *byte = b' ';
            }
        }
    }

    pub(super) fn apply(&mut self, state: State, range: Range<usize>, attrs: &[Attribute]) {
        match state {
            State::Excluded => self.mask(range),
            State::Unresolved => self.block("unresolved enclosing module context"),
            State::Compiled => {
                for attr in attrs {
                    if attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr") {
                        self.mask(attr.span().byte_range());
                    }
                }
            }
        }
    }

    pub(super) fn select(self, inventory: &mut Inventory, offset: usize) {
        if self.candidates.is_empty() {
            return;
        }
        if let Some(reason) = self.blocked {
            for (index, _) in self.candidates {
                inventory.items[index].reason = Some(reason.into());
            }
            return;
        }
        let Ok(source) = String::from_utf8(self.bytes) else {
            return;
        };
        let Ok(scan) = verificable::scan(&source, None) else {
            return;
        };
        let mut selected = Vec::new();
        let json = scan.json();
        let by_end: HashMap<_, _> = scan
            .targets
            .iter()
            .enumerate()
            .map(|(i, t)| (offset + self.base + t.end, (i, t)))
            .collect();
        let excluded: HashMap<_, _> = scan.excluded.iter().map(|e| (&e.name, &e.reason)).collect();
        for (index, local) in self.candidates {
            let row = &mut inventory.items[index];
            let Some((position, target)) = by_end
                .get(&row.end)
                .copied()
                .filter(|(_, t)| t.name == local && offset + self.base + t.start >= row.start)
            else {
                if let Some(reason) = excluded.get(&local) {
                    row.reason = Some((*reason).clone());
                }
                continue;
            };
            if let Some(reason) = scan.blockers.first() {
                row.reason = Some(reason.clone());
                continue;
            }
            row.reason = None;
            row.status = "selected";
            row.selected = true;
            row.mode = Some(target.mode.to_string());
            row.requires = Some(target.requires);
            row.precondition = Some(json["targets"][position]["precondition"].clone());
            selected.push((index, target.clone()));
        }
        if scan.blockers.is_empty() && !scan.targets.is_empty() {
            if selected.len() == scan.targets.len() {
                inventory.plans.push(Plan { source, selected });
            } else {
                for (index, _) in selected {
                    let row = &mut inventory.items[index];
                    row.selected = false;
                    row.status = "unresolved";
                    row.reason = Some("selection does not match the source inventory".into());
                }
                inventory.unresolved.push(Gap {
                    name: "selection".into(),
                    reason: "ambiguous source ranges",
                });
            }
        }
    }
}
