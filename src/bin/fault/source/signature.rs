use super::{Error, Hold, Names, Scope, ident};
use syn::{
    Attribute, Block, FnArg, GenericArgument, Pat, PathArguments, ReceiverKind, ReturnType, Safety,
    Signature, Type, Visibility, visit::Visit,
};

pub(super) fn attribute_hold(attrs: &[Attribute]) -> Hold {
    attrs
        .iter()
        .find_map(|a| match a.path().get_ident().map(ident).as_deref() {
            Some(
                "doc" | "allow" | "warn" | "deny" | "forbid" | "inline" | "cold" | "must_use"
                | "deprecated",
            ) => None,
            Some("cfg" | "cfg_attr" | "test" | "bench") => {
                Some("test or conditional compilation attribute")
            }
            _ => Some("attribute may change the definition or its scope"),
        })
}

#[derive(Default)]
struct Review {
    hold: Hold,
    buffer: Option<String>,
}

impl<'ast> Visit<'ast> for Review {
    fn visit_expr_unsafe(&mut self, _: &syn::ExprUnsafe) {
        self.hold = Some("unsafe block");
    }

    fn visit_macro(&mut self, _: &syn::Macro) {
        self.hold = Some("macro expansion is unknown");
    }

    fn visit_item(&mut self, _: &syn::Item) {
        self.hold = Some("local items may change name resolution");
    }

    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        self.hold = self
            .hold
            .or_else(|| attribute_hold(std::slice::from_ref(attr)));
    }

    fn visit_type_impl_trait(&mut self, _: &syn::TypeImplTrait) {
        self.hold = Some("opaque impl Trait signature");
    }

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        if self
            .buffer
            .as_ref()
            .is_some_and(|name| ident(&pat.ident) == *name)
        {
            self.hold = Some("write input is shadowed inside the operation");
        }
        syn::visit::visit_pat_ident(self, pat);
    }
}

impl Names {
    fn simple_type(&self, ty: &Type) -> Option<String> {
        let Type::Path(p) = ty else { return None };
        if p.qself.is_some() || p.path.segments.iter().any(|s| !s.arguments.is_none()) {
            return None;
        }
        self.resolve(&p.path)
    }

    fn error(&self, ty: &Type) -> Option<Error> {
        if let Type::Reference(r) = ty
            && r.mutability.is_none()
            && r.lifetime.as_ref().is_some_and(|l| l.ident == "static")
            && self.simple_type(&r.elem).as_deref() == Some("str")
        {
            return Some(Error::StaticStr);
        }
        match self.simple_type(ty).as_deref()? {
            "std::io::Error" => Some(Error::Io),
            "String" | "std::string::String" => Some(Error::String),
            _ => None,
        }
    }

    fn result<'a>(&self, ty: &'a Type) -> Option<(&'a Type, Error)> {
        let Type::Path(p) = ty else { return None };
        let mut path = p.path.segments.iter();
        let last = path.next_back()?;
        if p.qself.is_some() || path.any(|s| !s.arguments.is_none()) {
            return None;
        }
        let PathArguments::AngleBracketed(args) = &last.arguments else {
            return None;
        };
        let mut args = args.args.iter();
        let GenericArgument::Type(ok) = args.next()? else {
            return None;
        };
        let error = match self.resolve(&p.path)?.as_str() {
            "std::io::Result" => Error::Io,
            "Result" | "std::result::Result" | "core::result::Result" => {
                let GenericArgument::Type(error) = args.next()? else {
                    return None;
                };
                self.error(error)?
            }
            _ => return None,
        };
        args.next().is_none().then_some((ok, error))
    }

    fn write_buffer<'a>(
        &self,
        sig: &'a Signature,
        ok: &Type,
        method: bool,
    ) -> Option<&'a syn::Ident> {
        if self.simple_type(ok)?.as_str() != "usize" {
            return None;
        }
        let mut args = sig.inputs.iter();
        if method {
            let FnArg::Receiver(r) = args.next()? else {
                return None;
            };
            if !matches!(r.kind, ReceiverKind::Reference(_, _, Some(_))) {
                return None;
            }
        }
        let FnArg::Typed(input) = args.next()? else {
            return None;
        };
        let Pat::Ident(binding) = &*input.pat else {
            return None;
        };
        let Type::Reference(r) = &*input.ty else {
            return None;
        };
        let Type::Slice(slice) = &*r.elem else {
            return None;
        };
        if args.next().is_some()
            || binding.by_ref.is_some()
            || binding.mutability.is_some()
            || binding.subpat.is_some()
            || r.mutability.is_some()
            || self.simple_type(&slice.elem)? != "u8"
        {
            return None;
        }
        Some(&binding.ident)
    }
}

impl Scope<'_> {
    pub(super) fn check<'a>(
        &self,
        vis: &Visibility,
        sig: &'a Signature,
        block: &Block,
    ) -> Result<(&'a Type, Error, Option<String>), &'static str> {
        if !matches!(sig.safety, Safety::Default)
            || sig.constness.is_some()
            || sig.abi.is_some()
            || sig.variadic.is_some()
        {
            return Err("unsafe, const or foreign function");
        }
        if self.names.shadows(&sig.generics)
            || self.owner.is_some_and(|i| self.names.shadows(&i.generics))
        {
            return Err("generic parameter may shadow a standard type or import");
        }
        if self
            .owner
            .is_some_and(|i| i.unsafety.is_some() || i.modifiers.require_empty().is_err())
        {
            return Err("unsafe or nonstandard impl");
        }
        if let Some((path, _)) = self.owner.and_then(|i| i.trait_.as_ref()) {
            if self.names.resolve(path).as_deref() != Some("std::io::Write") {
                return Err("unsupported or ambiguous trait implementation");
            }
        } else if !matches!(vis, Visibility::Public(_)) {
            return Err("only public functions and inherent methods are supported");
        }
        let ReturnType::Type(_, output) = &sig.output else {
            return Err("write has no Result return type");
        };
        let (ok, error) = self
            .names
            .result(output)
            .ok_or("unsupported or shadowed Result or error type")?;
        let mut buffer = None;
        if ident(&sig.ident) == "write" {
            buffer = self.names.write_buffer(sig, ok, self.owner.is_some());
            if buffer.is_none() || error != Error::Io {
                return Err("write needs a single named &[u8] input and io::Result<usize>");
            }
        }
        let mut review = Review::default();
        review.visit_signature(sig);
        review.buffer = buffer.map(ident);
        review.visit_block(block);
        if let Some(reason) = review.hold {
            return Err(reason);
        }
        Ok((output, error, buffer.map(ToString::to_string)))
    }
}
