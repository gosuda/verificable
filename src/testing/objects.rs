//! Two arguments of the same type can be the same object, and the caller can
//! keep a clone of an `Arc`. A selection in the generated tuples decides this
//! for each input, so that a contract sees the same objects as the function.
use super::types::{Param, Pass};

pub(super) struct Objects {
    /// Arguments with the positions of the objects they can be, their own one
    /// first.
    choices: Vec<(usize, Vec<usize>)>,
    /// Each `Arc` by value of which the caller can keep a clone.
    kept: Vec<usize>,
}

impl Objects {
    /// `direct` is false if overlapping calls share the objects. Every call
    /// then gets a clone of each `Arc`.
    pub fn new(params: &[Param], direct: bool) -> Self {
        let owned = |p: &Param| p.counted && p.pass == Pass::Value;
        // Without interior state, only the address could tell.
        let same = |p: &Param| match p.pass {
            Pass::Shared => p.changes,
            Pass::Counted => true,
            _ => direct && owned(p),
        };
        let all = || params.iter().enumerate();
        let choices = all().filter(|(_, p)| same(p)).filter_map(|(at, param)| {
            let others = all()
                .filter(|(i, p)| *i != at && p.pass == param.pass && p.storage == param.storage);
            let others: Vec<_> = others.map(|(i, _)| i).collect();
            (!others.is_empty()).then(|| (at, [vec![at], others].concat()))
        });
        let kept = all().filter(|(_, p)| direct && owned(p));
        Self {
            choices: choices.collect(),
            kept: kept.map(|(at, _)| at).collect(),
        }
    }

    fn len(&self) -> usize {
        self.choices.len() + self.kept.len()
    }

    /// Only objects that can be selected by another argument need a
    /// record of which draws initialized them.
    pub fn argument(&self, at: usize) -> String {
        if self.choices.iter().any(|(i, _)| *i == at) {
            format!("crate::rt::object_value(s, {at})")
        } else {
            format!("crate::rt::Arb::arb(s.argument({at}))")
        }
    }

    /// The type of the selection in a tuple type, or nothing.
    pub fn kind(&self) -> String {
        match self.len() {
            0 => String::new(),
            n => format!("[usize; {n}], "),
        }
    }

    /// Draws a selection. Zeros stand for different objects without clones.
    pub fn build(&self) -> String {
        let choices = self
            .choices
            .iter()
            .map(|(_, objects)| format!("crate::rt::select_object(s, &{objects:?}), "));
        let clones = self
            .kept
            .iter()
            .map(|i| format!("crate::rt::keep(s, {i}), "));
        let draws: String = choices.chain(clones).collect();
        match self.len() {
            0 => String::new(),
            _ => format!("[{draws}], "),
        }
    }

    /// The object of argument `at`, as a place expression. `tuple` gives the
    /// place of each stored object.
    pub fn place(&self, at: usize, selection: &str, tuple: &dyn Fn(usize) -> String) -> String {
        let Some(i) = self.choices.iter().position(|(param, _)| *param == at) else {
            return tuple(at);
        };
        let objects = self.choices[i].1.iter().map(|&i| format!("&{}", tuple(i)));
        let objects: Vec<_> = objects.collect();
        format!("(*[{}][{selection}[{i}]])", objects.join(", "))
    }

    /// Whether the caller keeps a clone of argument `at`, if it can.
    pub fn keeps(&self, at: usize, selection: &str) -> Option<String> {
        let i = self.kept.iter().position(|param| *param == at)?;
        Some(format!("({selection}[{}] == 1)", self.choices.len() + i))
    }

    /// A statement that adds the call to `input` if the values alone do not
    /// tell which objects it gets.
    pub fn show(&self, name: &str, params: &[Param], selection: &str, input: &str) -> String {
        if self.len() == 0 {
            return String::new();
        }
        let text = |at: usize| {
            let (name, pass) = (&params[at].name, params[at].pass);
            match (pass, self.keeps(at, selection)) {
                (Pass::Shared, _) => format!("\"&{name}\""),
                (Pass::Mutable, _) => format!("\"&mut {name}\""),
                (Pass::Counted, _) => format!("\"{name}.clone()\""),
                (Pass::Value, None) => format!("\"{name}\""),
                (Pass::Value, Some(kept)) => {
                    format!("(if {kept} {{ \"{name}.clone()\" }} else {{ \"{name}\" }})")
                }
            }
        };
        let arguments: Vec<_> = (0..params.len())
            .map(|at| self.place(at, selection, &text))
            .collect();
        format!(
            "if {selection} != [0; {}] {{ {input}.push((\"called as\".into(), \
             ::std::format!(\"{name}({{}})\", [{}].join(\", \")))); }}\n",
            self.len(),
            arguments.join(", "),
        )
    }
}
