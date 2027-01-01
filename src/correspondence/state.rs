//! State bindings come from the selected item in the original file. In
//! particular, never read the generated wrapper to decide field order, which
//! inputs are writable, or what an occurrence of `self` or `future` denotes.
mod layout;
#[cfg(test)]
mod tests;

use super::Model;
use crate::Selected;
use std::collections::HashSet;
use syn::ext::IdentExt;
use syn::{
    Attribute, Block, Expr, Fields, FnArg, ImplItem, ImplItemFn, Item, ItemFn, Member, Pat,
    ReceiverKind, ReturnType, Type, UnOp,
};

fn ident(expr: &Expr) -> Option<&syn::Ident> {
    let Expr::Path(path) = expr else { return None };
    (path.attrs.is_empty() && path.qself.is_none()).then(|| path.path.get_ident())?
}

fn base(expr: &Expr) -> Option<(&syn::Ident, bool)> {
    if let Expr::Call(call) = expr {
        if !call.attrs.is_empty() || ident(&call.func)? != "future" || call.args.len() != 1 {
            return None;
        }
        Some((ident(&call.args[0])?, true))
    } else {
        Some((ident(expr)?, false))
    }
}

/// Keys for state reads and assignments. The engine only binds future keys
/// while checking the postcondition, and only the original places can be written.
pub(super) fn place(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Field(field) if field.attrs.is_empty() => {
            let Member::Named(name) = &field.member else {
                return None;
            };
            let (receiver, future) = base(&field.base)?;
            if receiver != "self" {
                return None;
            }
            let prefix = if future { "future(self)" } else { "self" };
            Some(format!("{prefix}.{name}"))
        }
        Expr::Unary(u) if u.attrs.is_empty() && matches!(u.op, UnOp::Deref(_)) => {
            let (name, future) = base(&u.expr)?;
            if name == "self" || name == "future" {
                return None;
            }
            Some(if future {
                format!("*future({name})")
            } else {
                format!("*{name}")
            })
        }
        _ => None,
    }
}

fn type_id(ty: &Type) -> Option<&syn::Ident> {
    let Type::Path(path) = ty else { return None };
    path.qself.is_none().then(|| path.path.get_ident())?
}

fn scalar(ty: &Type) -> Result<&'static str, String> {
    match type_id(ty).map(ToString::to_string).as_deref() {
        Some("bool") => Ok("Bool"),
        Some("u8") => Ok("Aeneas.Std.U8"),
        Some("u16") => Ok("Aeneas.Std.U16"),
        Some("u32") => Ok("Aeneas.Std.U32"),
        Some("u64") => Ok("Aeneas.Std.U64"),
        Some("i8") => Ok("Aeneas.Std.I8"),
        _ => Err("expected a supported scalar in source state".into()),
    }
}

fn result(sig: &syn::Signature, allow_unit: bool) -> Result<&'static str, String> {
    match &sig.output {
        ReturnType::Default if allow_unit => Ok("Unit"),
        ReturnType::Type(_, t)
            if allow_unit && matches!(&**t, Type::Tuple(t) if t.elems.is_empty()) =>
        {
            Ok("Unit")
        }
        ReturnType::Type(_, t) => scalar(t),
        _ => Err("expected a scalar source result".into()),
    }
}

fn parameter(arg: &FnArg) -> Result<(String, &Type), String> {
    if let FnArg::Typed(arg) = arg
        && arg.attrs.is_empty()
        && let Pat::Ident(pat) = &*arg.pat
        && pat.attrs.is_empty()
        && pat.by_ref.is_none()
        && pat.mutability.is_none()
        && pat.subpat.is_none()
    {
        return Ok((pat.ident.to_string(), &arg.ty));
    }
    Err("expected a source parameter binding".into())
}

#[derive(Default)]
struct Inputs {
    types: Vec<String>,
    bindings: Vec<(String, String, String)>,
    // Each mutable input has a current place and a distinct post-state name.
    mutable: Vec<(String, String, String)>,
}

impl Inputs {
    fn push(&mut self, key: String, ty: &str, future: Option<String>) {
        let input = format!("v{}", self.types.len());
        self.types.push(ty.into());
        if let Some(after) = future {
            self.mutable.push((key.clone(), ty.into(), after));
        }
        self.bindings.push((key, ty.into(), input));
    }

    fn arguments<'a>(&mut self, args: impl Iterator<Item = &'a FnArg>) -> Result<(), String> {
        for arg in args {
            let (key, ty) = parameter(arg)?;
            self.push(key, scalar(ty)?, None);
        }
        Ok(())
    }

    fn model<'a>(
        self,
        attrs: &'a [Attribute],
        block: &'a Block,
        result: &str,
        unfold: Vec<String>,
    ) -> Result<Model<'a>, String> {
        let mut keys = HashSet::new();
        if self.bindings.iter().any(|(key, _, _)| !keys.insert(key)) {
            return Err("ambiguous source binding".into());
        }

        // hax represents both mutable interfaces by one right-nested product.
        // A method returning () keeps that first slot in the wrapper, even
        // though its extracted callee returns just the new receiver.
        let mut output = vec![result.to_string()];
        let mut writes = Vec::new();
        let mut post_bindings = Vec::new();
        let mut tail = String::from("p0");
        let count = self.mutable.len();
        for (index, (key, ty, after)) in self.mutable.into_iter().enumerate() {
            tail.push_str(".2");
            let value = if index + 1 == count {
                tail.clone()
            } else {
                format!("{tail}.1")
            };
            post_bindings.push((after, ty.clone(), value));
            output.push(ty);
            writes.push(key);
        }
        let output = if count == 0 {
            result.to_string()
        } else {
            format!("({})", output.join(" × "))
        };
        Ok(Model {
            attrs,
            block,
            inputs: self.types,
            bindings: self.bindings,
            post_inputs: vec![output.clone()],
            output,
            result: result.into(),
            writes,
            post_bindings,
            post_result: if count == 0 { "p0" } else { "p0.1" }.into(),
            unfold,
        })
    }
}

pub(super) fn scalar_function(f: &ItemFn) -> Result<Model<'_>, String> {
    let mut inputs = Inputs::default();
    inputs.arguments(f.sig.inputs.iter())?;
    inputs.model(&f.attrs, &f.block, result(&f.sig, false)?, vec![])
}

pub(super) fn reference(f: &ItemFn) -> Result<Model<'_>, String> {
    let mut args = f.sig.inputs.iter();
    let (name, ty) = parameter(args.next().ok_or("missing source borrow")?)?;
    let Type::Reference(r) = ty else {
        return Err("expected a leading scalar borrow".into());
    };
    if r.lifetime.is_some() || name == "future" {
        return Err("unsupported source borrow".into());
    }
    let mut inputs = Inputs::default();
    inputs.push(
        format!("*{name}"),
        scalar(&r.elem)?,
        r.mutability.map(|_| format!("*future({name})")),
    );
    inputs.arguments(args)?;
    for (key, _, _) in &inputs.bindings[1..] {
        if key == &name
            || key == "future"
            || (r.mutability.is_some() && key == &format!("{name}_future"))
        {
            return Err(format!("ambiguous source borrow binding {key}"));
        }
    }
    inputs.model(&f.attrs, &f.block, result(&f.sig, false)?, vec![])
}

struct Field<'a> {
    name: String,
    ty: String,
    enumeration: Option<&'a syn::ItemEnum>,
}

struct Method<'a> {
    owner: String,
    fields: Vec<Field<'a>>,
    path: String,
    function: &'a ImplItemFn,
}

fn unique<T>(mut items: impl Iterator<Item = T>, name: &str) -> Result<T, String> {
    match (items.next(), items.next()) {
        (Some(item), None) => Ok(item),
        (None, _) => Err(format!("missing source declaration {name}")),
        _ => Err(format!("ambiguous source declaration {name}")),
    }
}

// Only simple, unquoted components may be inserted into generated Lean names.
fn component(name: &str) -> Result<(), String> {
    if name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        Ok(())
    } else {
        Err(format!("unsupported source name {name}"))
    }
}

// Enum and variant identifiers are not subject to the ASCII-only method
// grammar. Rust identifiers cannot include Lean's name quotation delimiters.
fn enum_name(id: &syn::Ident) -> String {
    let name = id.unraw().to_string();
    if name.is_ascii() {
        name
    } else {
        format!("«{name}»")
    }
}

fn field_type<'a>(
    file: &'a syn::File,
    ty: &Type,
) -> Result<(String, Option<&'a syn::ItemEnum>), String> {
    if let Ok(ty) = scalar(ty) {
        return Ok((ty.into(), None));
    }
    // A declaration may use r#Name and its use site just Name. Resolve
    // both spellings before checking uniqueness, including in nested enums.
    let id = type_id(ty)
        .ok_or("expected a same-file enum field")?
        .unraw();
    let e = unique(
        file.items.iter().filter_map(|item| match item {
            Item::Enum(e) if e.ident.unraw() == id => Some(e),
            _ => None,
        }),
        &id.to_string(),
    )?;
    Ok((format!("_root_.subject.{}", enum_name(&e.ident)), Some(e)))
}

fn fields<'a>(file: &'a syn::File, owner: &str) -> Result<Vec<Field<'a>>, String> {
    let data = unique(
        file.items.iter().filter_map(|item| match item {
            Item::Struct(s) if s.ident.unraw() == owner => Some(s),
            _ => None,
        }),
        owner,
    )?;
    if !matches!(&data.fields, Fields::Named(f) if !f.named.is_empty()) {
        return Err(format!("expected named fields in {owner}"));
    }
    let mut seen = HashSet::new();
    let mut fields = Vec::new();
    for field in &data.fields {
        let name = field
            .ident
            .as_ref()
            .ok_or("missing source field name")?
            .to_string();
        component(&name)?;
        if !seen.insert(name.clone()) {
            return Err(format!("duplicate source field {owner}.{name}"));
        }
        let (ty, enumeration) = field_type(file, &field.ty)?;
        fields.push(Field {
            name,
            ty,
            enumeration,
        });
    }
    Ok(fields)
}

fn resolve<'a>(file: &'a syn::File, selected: &Selected) -> Result<Method<'a>, String> {
    let (owner, name) = selected
        .name
        .split_once("::")
        .ok_or("missing source method owner")?;
    component(owner)?;
    component(name)?;
    let fields = fields(file, owner)?;
    let methods = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Impl(i)
                if i.trait_.is_none()
                    && type_id(&i.self_ty).is_some_and(|id| id.unraw() == owner) =>
            {
                Some(i)
            }
            _ => None,
        })
        .flat_map(|i| &i.items)
        .filter_map(|item| match item {
            ImplItem::Fn(f) if f.sig.ident.unraw() == name => Some(f),
            _ => None,
        });
    let function = unique(methods, &selected.name)?;
    // Aeneas disambiguates a method that shares its name with a projection.
    let path = if fields.iter().any(|field| field.name == name) {
        format!("{owner}.impl.{name}")
    } else {
        format!("{owner}.{name}")
    };
    if selected.method.as_deref() != Some(&path) {
        return Err(format!("wrong Lean method path for {}", selected.name));
    }
    Ok(Method {
        owner: owner.into(),
        fields,
        path,
        function,
    })
}

pub(super) fn method<'a>(file: &'a syn::File, selected: &Selected) -> Result<Model<'a>, String> {
    let Method {
        owner,
        fields,
        path,
        function,
    } = resolve(file, selected)?;
    let mut args = function.sig.inputs.iter().peekable();
    let mut inputs = Inputs::default();
    let mut mutable = false;
    if let Some(FnArg::Receiver(r)) = args.peek() {
        mutable = match r.kind {
            ReceiverKind::Reference(_, None, None) => false,
            ReceiverKind::Reference(_, None, Some(_)) => true,
            _ => return Err("expected &self or &mut self".into()),
        };
        args.next();
        if fields.iter().any(|f| f.enumeration.is_some()) {
            if mutable || args.peek().is_some() {
                return Err("enum state requires a shared getter".into());
            }
            inputs.types.push(format!("_root_.subject.{owner}"));
            for field in fields.into_iter().filter(|f| f.enumeration.is_none()) {
                inputs.bindings.push((
                    format!("self.{}", field.name),
                    field.ty,
                    format!("(_root_.subject.{owner}.{} v0)", field.name),
                ));
            }
        } else {
            for field in fields {
                inputs.push(
                    format!("self.{}", field.name),
                    &field.ty,
                    mutable.then(|| format!("future(self).{}", field.name)),
                );
            }
        }
    }
    inputs.arguments(args)?;
    inputs.model(
        &function.attrs,
        &function.block,
        result(&function.sig, mutable)?,
        vec![format!("_root_.subject.{path}")],
    )
}

pub(super) fn layout(file: &syn::File, selected: &Selected) -> Result<String, String> {
    component(&selected.extracted)?;
    layout::check(file, &resolve(file, selected)?, &selected.extracted)
}
