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
            "Aeneas.Std.I8" => Ok(Self::Integer("i8")),
            _ => Err(format!("unsupported source scalar {name}")),
        }
    }
}

#[derive(Default)]
pub(super) struct Types {
    // An unresolved width points to itself. Only integer literal types can
    // start out unknown in this language.
    widths: Vec<Ty>,
    literals: Vec<(Ty, u128, bool)>,
    operations: Vec<(Ty, &'static str)>,
}

impl Types {
    pub(super) fn resolve(&self, mut ty: Ty) -> Ty {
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

    pub(super) fn literal(
        &mut self,
        n: &syn::LitInt,
        negative: bool,
    ) -> Result<(Ty, String), String> {
        let ty = if n.suffix().is_empty() {
            let ty = Ty::Inferred(self.widths.len());
            self.widths.push(ty);
            ty
        } else {
            let suffix = [
                "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128",
                "isize",
            ]
            .into_iter()
            .find(|s| *s == n.suffix())
            .ok_or("unsupported integer suffix")?;
            Ty::Integer(suffix)
        };
        let name = format!("n{}", self.literals.len());
        self.literals.push((
            ty,
            n.base10_parse::<u128>().map_err(|e| e.to_string())?,
            negative,
        ));
        Ok((ty, name))
    }

    fn suffix(&self, ty: Ty) -> Result<&'static str, String> {
        match self.resolve(ty) {
            Ty::Integer(s) => Ok(s),
            Ty::Inferred(_) => Ok("i32"), // Rust's integer fallback
            _ => Err("non-integer operand in source arithmetic".into()),
        }
    }

    fn operator(&self, ty: Ty, op: &str) -> Result<String, String> {
        let ns = if self.suffix(ty)?.starts_with('i') {
            "Signed."
        } else {
            ""
        };
        Ok(format!("Verificable.Source.{ns}{op}"))
    }

    // In `let y = 1 + 2; x == y` the lhs of the comparison determines
    // which checked operation to use. Delay this choice just like literals.
    pub(super) fn operation(&mut self, ty: Ty, op: &'static str) -> Result<String, String> {
        if let Ty::Inferred(_) = self.resolve(ty) {
            let name = format!("op{}", self.operations.len());
            self.operations.push((ty, op));
            Ok(name)
        } else {
            self.operator(ty, op)
        }
    }

    pub(super) fn declarations(&self) -> Result<String, String> {
        use std::fmt::Write;
        let mut out = String::new();
        for (i, &(ty, n, negative)) in self.literals.iter().enumerate() {
            let suffix = self.suffix(ty)?;
            if negative {
                if !suffix.starts_with('i') {
                    return Err("negative unsigned source literal".into());
                }
                writeln!(out, "  let n{i} := (-{n})#{suffix}").unwrap();
            } else {
                writeln!(out, "  let n{i} := {n}#{suffix}").unwrap();
            }
        }
        for (i, &(ty, op)) in self.operations.iter().enumerate() {
            let mut width = self.suffix(ty)?.to_owned();
            width[..1].make_ascii_uppercase();
            let function = self.operator(ty, op)?;
            writeln!(out, "  let op{i} := {function} (w := .{width})").unwrap();
        }
        Ok(out)
    }
}
