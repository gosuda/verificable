//! Check one leading borrow of a primitive without rewriting its Rust type or body.
//! No reborrows, returned references, other borrowed inputs, or implicit aliasing.
use super::{binding, scalar, simple_name};
use syn::{Expr, FnArg, Ident, Pat, Signature, Type, UnOp};

#[derive(Clone, Copy, Default)]
pub(super) struct Access<'a> {
    reference: Option<&'a Ident>,
    mutable: bool,
    post: bool,
    pub(super) calls: bool,
}

impl<'a> Access<'a> {
    pub(super) fn inputs(sig: &'a Signature) -> Option<Self> {
        let mut access = Self::default();
        for (i, arg) in sig.inputs.iter().enumerate() {
            let FnArg::Typed(arg) = arg else { return None };
            // Input names share the generated postcondition's parameter list.
            if !arg.attrs.is_empty() || !access.post().binding(&arg.pat) {
                return None;
            }
            if i == 0
                && let Type::Reference(r) = &*arg.ty
            {
                let Pat::Ident(id) = &*arg.pat else {
                    return None;
                };
                if r.lifetime.is_some() || scalar(&r.elem).is_none() || id.ident == "future" {
                    return None;
                }
                access.reference = Some(&id.ident);
                access.mutable = r.mutability.is_some();
            } else if scalar(&arg.ty).is_none() {
                return None;
            }
        }
        Some(access)
    }

    pub(super) fn by_value(self) -> bool {
        self.reference.is_none()
    }

    pub(super) fn post(self) -> Self {
        Self { post: true, ..self }
    }

    pub(super) fn name(self, id: &Ident) -> bool {
        let Some(input) = self.reference else {
            return true;
        };
        // hax-lib 0.5.1 binds `future(x)` as `x_future` for an exclusive
        // borrow. That binding exists in the contract, but not the Rust body.
        let generated = self.post
            && self.mutable
            && id
                .to_string()
                .strip_suffix("_future")
                .is_some_and(|s| input == s);
        id != input && id != "future" && !generated
    }

    pub(super) fn binding(self, pat: &Pat) -> bool {
        binding(pat) && matches!(pat, Pat::Ident(id) if self.name(&id.ident))
    }

    pub(super) fn result(self, pat: &Pat, sig: &Signature) -> bool {
        if self.by_value() {
            return binding(pat);
        }
        let Pat::Ident(result) = pat else {
            return false;
        };
        self.post().binding(pat)
            && !sig.inputs.iter().any(|arg| {
                matches!(arg, FnArg::Typed(p) if matches!(&*p.pat, Pat::Ident(id)
                if id.ident == result.ident))
            })
    }

    // The special hax marker is only legal as *future(x) in the postcondition
    // of a function with an exclusive borrow. A bare x is never a scalar.
    pub(super) fn dereference(self, operand: &Expr) -> bool {
        let Some(name) = self.reference else {
            return false;
        };
        if simple_name(operand) == Some(name) {
            return true;
        }
        self.mutable
            && self.post
            && matches!(operand, Expr::Call(c) if c.attrs.is_empty()
                && simple_name(&c.func).is_some_and(|id| id == "future")
                && c.args.len() == 1 && simple_name(&c.args[0]) == Some(name))
    }

    pub(super) fn can_assign(self, target: &Expr) -> bool {
        self.mutable
            && !self.post
            && matches!(target, Expr::Unary(u)
            if u.attrs.is_empty() && matches!(u.op, UnOp::Deref(_))
            && self.dereference(&u.expr))
    }
}
