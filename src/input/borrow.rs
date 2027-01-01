//! Leading scalar borrows may precede scalar values. Each `&mut` denotes
//! a distinct place under Rust's borrowing rules. Shared arguments can
//! coincide because their values can only be read. Functions return a
//! scalar and use direct dereferences, with `*future(x)` for each mutable
//! post-state. Explicit lifetimes, reborrows, local aliases, escaping
//! references, preconditions and helper calls are outside this model.
use super::{Error, binding, scalar, simple_name};
use std::collections::{HashMap, HashSet};
use syn::{Expr, FnArg, Ident, Pat, ReturnType, Signature, Type, UnOp};

// The final state is a nested product. Limit both the number of outputs
// and the length of their projection paths before generating any code.
const MAX_BORROWS: usize = 128;

pub(super) fn unsupported(sig: &Signature) -> Error {
    let mut reason = format!("{} uses an unsupported signature or expression", sig.ident);
    if sig.inputs.iter().any(|arg| {
        matches!(arg,
        FnArg::Typed(p) if matches!(&*p.ty, Type::Reference(_)))
    }) {
        reason.push_str(&format!(
            ". Use up to {MAX_BORROWS} leading scalar references with elided lifetimes, \
             followed by optional scalar values. Return a scalar and access each place directly. \
             Mutable inputs must be exclusive. Reborrows, local aliases, helper calls \
             and escaping references are unsupported"
        ));
    }
    Error::Input(reason)
}

#[derive(Default)]
pub(super) struct Borrows {
    // A present entry allows reads. Only a mutable entry also allows writes.
    places: HashMap<String, bool>,
}

impl Borrows {
    pub(super) fn inputs(sig: &Signature) -> Option<Self> {
        let mut borrows = Self::default();
        let mut names = HashSet::new();
        for (i, arg) in sig.inputs.iter().enumerate() {
            let FnArg::Typed(arg) = arg else { return None };
            if !arg.attrs.is_empty() || !binding(&arg.pat) {
                return None;
            }
            let Pat::Ident(id) = &*arg.pat else {
                return None;
            };
            if let Type::Reference(r) = &*arg.ty {
                if i != borrows.places.len()
                    || i >= MAX_BORROWS
                    || r.lifetime.is_some()
                    || scalar(&r.elem).is_none()
                {
                    return None;
                }
                let name = id.ident.to_string();
                // hax-lib binds future(x) as x_future in the same parameter
                // list. Detect collisions even with an earlier argument.
                if r.mutability.is_some() && !names.insert(format!("{name}_future")) {
                    return None;
                }
                borrows.places.insert(name, r.mutability.is_some());
            } else if scalar(&arg.ty).is_none() {
                return None;
            }
            if !borrows.places.is_empty()
                && (id.ident == "future" || !names.insert(id.ident.to_string()))
            {
                return None;
            }
        }
        Some(borrows)
    }

    pub(super) fn access(&self) -> Access<'_> {
        Access {
            borrows: self,
            post: false,
            calls: false,
        }
    }

    // hax returns only the writable places. For a group containing shared
    // borrows, also extract a caller that reads *all* places after the call.
    // It has no contract of its own. The original function and its contract
    // remain the proof target. A leading underscore keeps this new name out
    // of the source grammar and the generated method namespace.
    pub(super) fn observer(&self, sig: &Signature) -> Option<String> {
        if self.places.len() < 2 || self.places.values().all(|write| *write) {
            return None;
        }
        let ReturnType::Type(_, result) = &sig.output else {
            return None;
        };
        let mut params = Vec::new();
        let mut args = Vec::new();
        let mut types = vec![scalar(result)?.to_string()];
        let mut values = vec![String::from("result")];
        for (i, arg) in sig.inputs.iter().enumerate() {
            let FnArg::Typed(param) = arg else {
                return None;
            };
            if let Type::Reference(r) = &*param.ty {
                let ty = scalar(&r.elem)?;
                let qualifier = if r.mutability.is_some() { "mut " } else { "" };
                params.push(format!("{qualifier}arg{i}: {ty}"));
                args.push(format!("&{qualifier}arg{i}"));
                types.push(ty.to_string());
                values.push(format!("arg{i}"));
            } else {
                params.push(format!("arg{i}: {}", scalar(&param.ty)?));
                args.push(format!("arg{i}"));
            }
        }
        let name = &sig.ident;
        Some(format!(
            "\npub fn _verificable_after_{name}({}) -> ({}) {{\n    let result = self::{name}({});\n    ({})\n}}\n",
            params.join(", "),
            types.join(", "),
            args.join(", "),
            values.join(", ")
        ))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Access<'a> {
    borrows: &'a Borrows,
    post: bool,
    pub(super) calls: bool,
}

impl Access<'_> {
    pub(super) fn by_value(self) -> bool {
        self.borrows.places.is_empty()
    }

    pub(super) fn post(self) -> Self {
        Self { post: true, ..self }
    }

    pub(super) fn name(self, id: &Ident) -> bool {
        if self.by_value() {
            return true;
        }
        let name = id.to_string();
        let generated = self.post
            && name
                .strip_suffix("_future")
                .is_some_and(|s| self.borrows.places.get(s) == Some(&true));
        name != "future" && !generated && !self.borrows.places.contains_key(&name)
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

    fn writable(self, operand: &Expr) -> bool {
        simple_name(operand)
            .is_some_and(|id| self.borrows.places.get(&id.to_string()) == Some(&true))
    }

    // A bare reference is never a scalar. Only a writable input has a
    // separate post-state value, and only the postcondition can read it.
    pub(super) fn dereference(self, operand: &Expr) -> bool {
        if let Some(name) = simple_name(operand) {
            return self.borrows.places.contains_key(&name.to_string());
        }
        self.post
            && matches!(operand, Expr::Call(c) if c.attrs.is_empty()
                && simple_name(&c.func).is_some_and(|id| id == "future")
                && c.args.len() == 1 && self.writable(&c.args[0]))
    }

    pub(super) fn can_assign(self, target: &Expr) -> bool {
        !self.post
            && matches!(target, Expr::Unary(u)
            if u.attrs.is_empty() && matches!(u.op, UnOp::Deref(_))
            && self.writable(&u.expr))
    }
}
