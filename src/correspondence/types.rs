//! Integer literals in an unannotated local can acquire their width much
//! later, e.g. `let one = 1; x + one`. Unify the source constraints before
//! printing any literals. No inferred types come from the extraction.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ty {
    Unit,
    Bool,
    Integer(&'static str),
    Inferred(usize),
}

impl Ty {
    pub(super) fn lean(name: &str) -> Result<Self, String> {
        match name {
            "Bool" => Ok(Self::Bool),
            "Unit" => Ok(Self::Unit),
            "Aeneas.Std.U8" => Ok(Self::Integer("u8")),
            "Aeneas.Std.U16" => Ok(Self::Integer("u16")),
            "Aeneas.Std.U32" => Ok(Self::Integer("u32")),
            "Aeneas.Std.U64" => Ok(Self::Integer("u64")),
            _ => Err(format!("unsupported source scalar {name}")),
        }
    }
}

#[derive(Default)]
pub(super) struct Types {
    // An unresolved width points to itself. Only integer literal types can
    // start out unknown in this language.
    widths: Vec<Ty>,
    literals: Vec<(Ty, u128)>,
}

impl Types {
    fn resolve(&self, mut ty: Ty) -> Ty {
        while let Ty::Inferred(i) = ty {
            if self.widths[i] == ty {
                break;
            }
            ty = self.widths[i];
        }
        ty
    }

    pub(super) fn unify(&mut self, a: Ty, b: Ty) -> Result<Ty, String> {
        let (a, b) = (self.resolve(a), self.resolve(b));
        if a == b {
            return Ok(a);
        }
        match (a, b) {
            (Ty::Inferred(i), t @ (Ty::Integer(_) | Ty::Inferred(_)))
            | (t @ Ty::Integer(_), Ty::Inferred(i)) => {
                self.widths[i] = t;
                Ok(t)
            }
            _ => Err(format!("inconsistent source types {a:?} and {b:?}")),
        }
    }

    pub(super) fn literal(&mut self, n: &syn::LitInt) -> Result<(Ty, String), String> {
        let ty = if n.suffix().is_empty() {
            let ty = Ty::Inferred(self.widths.len());
            self.widths.push(ty);
            ty
        } else {
            let suffix = [
                "u8", "u16", "u32", "u64", "u128", "i8", "i16", "i32", "i64", "i128",
            ]
            .into_iter()
            .find(|s| *s == n.suffix())
            .ok_or("unsupported integer suffix")?;
            Ty::Integer(suffix)
        };
        let name = format!("n{}", self.literals.len());
        self.literals
            .push((ty, n.base10_parse::<u128>().map_err(|e| e.to_string())?));
        Ok((ty, name))
    }

    pub(super) fn declarations(&self) -> Result<String, String> {
        use std::fmt::Write;
        let mut out = String::new();
        for (i, &(ty, n)) in self.literals.iter().enumerate() {
            let suffix = match self.resolve(ty) {
                Ty::Integer(s) => s,
                Ty::Inferred(_) => "i32", // Rust's integer fallback
                _ => return Err("non-integer source literal".into()),
            };
            writeln!(out, "  let n{i} := {n}#{suffix}").unwrap();
        }
        Ok(out)
    }
}
