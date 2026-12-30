//! Keep a Result test's return value in the original regression. Only peel
//! off a final standard Ok(()) when analyzing the preceding assertions.
use super::{Context, Decision, text};
use proc_macro2::{TokenStream, TokenTree};
use syn::{Expr, GenericArgument, ItemFn, Path, PathArguments, ReturnType, Stmt, Type};

fn unit(ty: &Type) -> bool {
    matches!(ty, Type::Tuple(t) if t.elems.is_empty())
}

fn early_exit(tokens: TokenStream) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(i) => i == "return",
        TokenTree::Punct(p) => p.as_char() == '?',
        TokenTree::Group(g) => early_exit(g.stream()),
        _ => false,
    })
}

impl Context<'_> {
    fn result_path(&self, path: &Path, constructor: bool) -> bool {
        let mut segments: Vec<_> = path.segments.iter().collect();
        if constructor {
            if !segments.iter().all(|s| s.arguments.is_none())
                || !segments.pop().is_some_and(|s| s.ident == "Ok")
            {
                return false;
            }
            if segments.is_empty() {
                return path.leading_colon.is_none() && self.unshadowed("Ok");
            }
        }
        if !segments.pop().is_some_and(|s| s.ident == "Result") {
            return false;
        }
        match segments.as_slice() {
            [] => path.leading_colon.is_none() && self.unshadowed("Result"),
            [root, module]
                if root.arguments.is_none()
                    && module.arguments.is_none()
                    && module.ident == "result"
                    && (root.ident == "std" || root.ident == "core") =>
            {
                self.standard_crate(&root.ident.to_string(), path.leading_colon.is_some())
            }
            _ => false,
        }
    }

    fn result_type(&self, ty: &Type) -> bool {
        let Type::Path(p) = ty else { return false };
        if p.qself.is_some() || !self.result_path(&p.path, false) {
            return false;
        }
        let PathArguments::AngleBracketed(args) = &p.path.segments.last().unwrap().arguments else {
            return false;
        };
        // E stays inside the original signature and is never generated.
        args.args.len() == 2
            && matches!(&args.args[0], GenericArgument::Type(t) if unit(t))
            && matches!(
                &args.args[1],
                GenericArgument::Type(Type::Path(_) | Type::Tuple(_) | Type::Reference(_))
            )
    }

    fn success(&self, stmt: &Stmt) -> bool {
        let Stmt::Expr(Expr::Call(c), None) = stmt else {
            return false;
        };
        c.attrs.is_empty()
            && matches!(&*c.func, Expr::Path(p) if p.qself.is_none() && p.attrs.is_empty()
                && self.result_path(&p.path, true))
            && c.args.len() == 1
            && matches!(&c.args[0], Expr::Tuple(t) if t.attrs.is_empty() && t.elems.is_empty())
    }

    pub(super) fn statements<'t>(&self, test: &'t ItemFn) -> Result<&'t [Stmt], Decision> {
        let body = &test.block.stmts;
        let ReturnType::Type(_, ty) = &test.sig.output else {
            return Ok(body);
        };
        if unit(ty) {
            return Ok(body);
        }
        if !self.result_type(ty) {
            return Err(Decision::Hold(
                "unsupported or ambiguous return type. Use () or the standard Result<(), E>",
            ));
        }
        if text(self.code(), &*test.block)
            .parse()
            .map_or(true, early_exit)
        {
            return Err(Decision::Hold(
                "return or ? can exit before the property runs. Isolate the assertions in a synchronous test",
            ));
        }
        match body.split_last() {
            Some((last, assertions)) if self.success(last) => Ok(assertions),
            _ => Err(Decision::Hold(
                "Result test needs a final unambiguous Ok(()) after its assertions",
            )),
        }
    }
}
