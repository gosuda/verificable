//! Which argument types the generator can build, decided before any build.
use super::{
    generation::Kind,
    listing::quote,
    mentions::{self, Import},
    names,
};
use std::collections::{HashMap, HashSet};
use syn::{Fields, GenericArgument, Item, PathArguments, Type, spanned::Spanned};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pass {
    Value,
    Shared,
    Mutable,
    /// An `Arc` passed by value. Overlapping calls get clones of one `Arc`.
    Counted,
}

/// One argument: an owned value the runner stores and how the call uses it.
#[derive(Clone, Debug)]
pub(super) struct Param {
    pub name: String,
    pub pass: Pass,
    pub storage: String,
    /// Turns the stored place into the borrowed one, for `&[T]` and `&str`.
    pub view: &'static str,
    /// The call can change it through a shared reference.
    pub changes: bool,
    /// The argument is an `Arc`, by value.
    pub counted: bool,
}

impl Param {
    pub fn mutable(&self) -> bool {
        self.pass == Pass::Mutable
    }

    /// True when overlapping calls use the same object.
    pub fn shared(&self) -> bool {
        matches!(self.pass, Pass::Shared | Pass::Counted)
    }

    /// The caller can see the call change it, so `future(...)` applies.
    pub fn settles(&self) -> bool {
        self.mutable() || self.shared() && self.changes
    }

    /// A contract sees another object with the value from before the call.
    /// The argument itself does not have that value any more.
    pub fn copied(&self) -> bool {
        !self.shared() || self.changes
    }
}

enum Shape {
    Struct(Box<Fields>),
    Enum(Vec<(String, Fields)>),
    Alias(Box<Type>),
    Opaque(&'static str),
}

pub(super) struct Types {
    text: String,
    shapes: HashMap<String, Shape>,
    /// Full paths behind the names that this file imports.
    pub imports: HashMap<String, Vec<Vec<String>>>,
    /// Types, modules and traits that this file declares.
    pub declared: HashSet<String>,
    /// Functions, constants and statics that this file declares.
    pub values: HashSet<String>,
}

pub(super) const ATOMICS: [&str; 11] = [
    "AtomicBool",
    "AtomicU8",
    "AtomicU16",
    "AtomicU32",
    "AtomicU64",
    "AtomicUsize",
    "AtomicI8",
    "AtomicI16",
    "AtomicI32",
    "AtomicI64",
    "AtomicIsize",
];

/// Types that change through a shared reference.
fn interior(path: &[&str]) -> bool {
    match path {
        ["std", "cell", "Cell" | "RefCell"]
        | ["std" | "tokio", "sync", "Mutex"]
        | ["std", "sync", "RwLock"] => true,
        // One name alone comes from `use std::sync::atomic::*`.
        ["std", "sync", "atomic", name] | [name] => ATOMICS.contains(name),
        _ => false,
    }
}

const NUMBERS: [&str; 14] = [
    "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32",
    "f64",
];

impl Types {
    pub fn new(text: &str, items: &[Item]) -> Self {
        let mut types = Self {
            text: text.to_owned(),
            shapes: HashMap::new(),
            imports: HashMap::new(),
            declared: HashSet::new(),
            values: HashSet::new(),
        };
        let mut imports: Vec<Import> = Vec::new();
        for item in items {
            let (id, shape) = match item {
                Item::Struct(s) if s.generics.params.is_empty() => {
                    (&s.ident, Shape::Struct(Box::new(s.fields.clone())))
                }
                Item::Enum(e) if e.generics.params.is_empty() => {
                    let variants = e
                        .variants
                        .iter()
                        .map(|v| (v.ident.to_string(), v.fields.clone()));
                    (&e.ident, Shape::Enum(variants.collect()))
                }
                Item::Struct(s) => (&s.ident, Shape::Opaque("is generic")),
                Item::Enum(e) => (&e.ident, Shape::Opaque("is generic")),
                Item::Type(t) if t.generics.params.is_empty() => {
                    (&t.ident, Shape::Alias(t.ty.clone()))
                }
                Item::Type(t) => (&t.ident, Shape::Opaque("is generic")),
                Item::Union(u) => (&u.ident, Shape::Opaque("is a union")),
                Item::Use(u) => {
                    mentions::imports(&u.tree, &[], &mut imports);
                    continue;
                }
                Item::Fn(syn::ItemFn {
                    sig: syn::Signature { ident, .. },
                    ..
                })
                | Item::Const(syn::ItemConst { ident, .. })
                | Item::Static(syn::ItemStatic { ident, .. }) => {
                    types.values.insert(ident.to_string());
                    continue;
                }
                Item::Mod(m) => {
                    types.declared.insert(m.ident.to_string());
                    continue;
                }
                Item::Trait(t) => {
                    types.declared.insert(t.ident.to_string());
                    continue;
                }
                _ => continue,
            };
            types.declared.insert(id.to_string());
            types.shapes.insert(id.to_string(), shape);
        }
        types.imports = names::targets(&imports);
        types
    }

    pub fn primitive(&self, name: &str) -> bool {
        NUMBERS.contains(&name) || matches!(name, "bool" | "char" | "str")
    }

    /// A slice is stored as a Vec. Do not treat a user's type, or a
    /// collection inside another type, as a primitive argument.
    pub fn kind(&self, param: &Param) -> Kind {
        let Ok(ty) = syn::parse_str::<Type>(&param.storage) else {
            return Kind::Other;
        };
        self.argument_kind(&ty)
    }

    fn argument_kind(&self, ty: &Type) -> Kind {
        let path = match ty {
            Type::Paren(inner) => return self.argument_kind(&inner.elem),
            Type::Path(ty) => self.path(&ty.path),
            _ => return Kind::Other,
        };
        let names: Vec<_> = path.iter().map(String::as_str).collect();
        match names.as_slice() {
            ["std", "vec", "Vec"] => Kind::Length,
            [name] => match self.shapes.get(*name) {
                // buildable already rejected cycles.
                Some(Shape::Alias(inner)) => self.argument_kind(inner),
                Some(_) => Kind::Other,
                None if *name == "Vec" => Kind::Length,
                None => Kind::integer(name).unwrap_or(Kind::Other),
            },
            _ => Kind::Other,
        }
    }

    pub fn source(&self, ty: &Type) -> String {
        self.text[ty.span().byte_range()].to_owned()
    }

    /// Follow this file's imports, so an alias still names the real type.
    pub fn path(&self, path: &syn::Path) -> Vec<String> {
        let names: Vec<_> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let found = names::resolve(&names, &self.imports, &HashMap::new()).unwrap_or_default();
        // Without a single meaning, the name as written has no generator.
        let mut found = found.into_iter();
        match (found.next(), found.next()) {
            (Some(path), None) => path,
            _ => names,
        }
    }

    pub fn receiver(&self, receiver: &syn::Receiver, owner: &str) -> Result<Param, String> {
        let pass = match &receiver.kind {
            syn::ReceiverKind::Value => Pass::Value,
            syn::ReceiverKind::Reference(_, _, None) => Pass::Shared,
            syn::ReceiverKind::Reference(_, _, Some(_)) => Pass::Mutable,
            _ => return Err("explicitly typed receivers have no input generator".into()),
        };
        self.named(owner, &mut Vec::new())?;
        Ok(Param {
            name: "self".into(),
            pass,
            storage: owner.into(),
            view: "",
            changes: self.changes(owner),
            counted: false,
        })
    }

    pub fn param(&self, name: &str, ty: &Type, owner: Option<&str>) -> Result<Param, String> {
        let unsupported = |reason: String| format!("argument {name}: {reason}");
        let (pass, inner) = match ty {
            Type::Reference(r) if r.mutability.is_some() => (Pass::Mutable, &*r.elem),
            Type::Reference(r) => (Pass::Shared, &*r.elem),
            Type::Paren(p) => return self.param(name, &p.elem, owner),
            _ => (Pass::Value, ty),
        };
        let (storage, view) = match inner {
            Type::Slice(s) if pass != Pass::Value => {
                self.buildable(&s.elem, owner, &mut Vec::new())
                    .map_err(unsupported)?;
                (format!("::std::vec::Vec<{}>", quote(&s.elem)), "[..]")
            }
            Type::Path(p) if pass != Pass::Value && p.path.is_ident("str") => {
                ("::std::string::String".into(), "[..]")
            }
            _ => {
                self.buildable(inner, owner, &mut Vec::new())
                    .map_err(unsupported)?;
                (quote(inner), "")
            }
        };
        let storage = match owner {
            Some(owner) if storage == "Self" => owner.to_owned(),
            Some(_) if storage.contains("Self") => {
                return Err(unsupported("Self inside another type".into()));
            }
            _ => storage,
        };
        Ok(Param {
            name: name.into(),
            pass,
            changes: self.changes(&storage),
            storage,
            view,
            counted: self.counted(ty),
        })
    }

    fn named(&self, name: &str, seen: &mut Vec<String>) -> Result<(), String> {
        if seen.iter().any(|s| s == name) {
            return Err(format!("{name} is recursive"));
        }
        seen.push(name.to_owned());
        let result = match self.shapes.get(name) {
            None => Err(format!("{name} is not declared in this file")),
            Some(Shape::Opaque(reason)) => Err(format!("{name} {reason}")),
            Some(Shape::Alias(ty)) => self.buildable(ty, None, seen),
            Some(Shape::Struct(fields)) => self.fields(fields, name, seen),
            Some(Shape::Enum(variants)) if variants.is_empty() => {
                Err(format!("{name} has no values"))
            }
            Some(Shape::Enum(variants)) => variants
                .iter()
                .try_for_each(|(_, fields)| self.fields(fields, name, seen)),
        };
        seen.pop();
        result
    }

    fn fields(&self, fields: &Fields, owner: &str, seen: &mut Vec<String>) -> Result<(), String> {
        fields
            .iter()
            .try_for_each(|field| self.buildable(&field.ty, Some(owner), seen))
    }

    /// Use the ordinary generator rules for explicit type parameters too.
    /// An unsized str can still be used in a borrowed argument.
    pub fn concrete(&self, ty: &Type) -> bool {
        matches!(ty, Type::Path(p) if p.path.is_ident("str"))
            || self.buildable(ty, None, &mut Vec::new()).is_ok()
    }

    fn buildable(
        &self,
        ty: &Type,
        owner: Option<&str>,
        seen: &mut Vec<String>,
    ) -> Result<(), String> {
        let unknown = || Err(format!("no input generator for `{}`", quote(ty)));
        let path = match ty {
            Type::Paren(p) => return self.buildable(&p.elem, owner, seen),
            Type::Array(a) => return self.buildable(&a.elem, owner, seen),
            Type::Tuple(t) if t.elems.len() <= 4 => {
                return t
                    .elems
                    .iter()
                    .try_for_each(|ty| self.buildable(ty, owner, seen));
            }
            Type::Path(p) if p.qself.is_none() => &p.path,
            _ => return unknown(),
        };
        let mut arguments = Vec::new();
        for segment in &path.segments {
            match &segment.arguments {
                PathArguments::None => {}
                PathArguments::AngleBracketed(a) => {
                    for argument in &a.args {
                        let GenericArgument::Type(ty) = argument else {
                            return unknown();
                        };
                        arguments.push(ty);
                    }
                }
                _ => return unknown(),
            }
        }
        if let Some(id) = path.get_ident() {
            let id = if id == "Self" {
                owner.unwrap_or("Self").to_owned()
            } else {
                id.to_string()
            };
            if self.shapes.contains_key(&id) {
                return self.named(&id, seen);
            }
        }
        let full = self.path(path);
        let full: Vec<&str> = full.iter().map(String::as_str).collect();
        let arity = match full.as_slice() {
            [name] if NUMBERS.contains(name) => 0,
            ["bool" | "char" | "String"] | ["std", "string", "String"] => 0,
            ["std", "sync", "Condvar"] => 0,
            ["Vec" | "Option" | "Box"]
            | ["std", "vec", "Vec"]
            | ["std", "option", "Option"]
            | ["std", "boxed", "Box"]
            | ["std", "cell", "Cell" | "RefCell"]
            | ["std", "sync", "Arc" | "Mutex" | "RwLock"]
            | ["tokio", "sync", "Mutex"] => 1,
            ["std", "sync", "atomic", name] | [name] if ATOMICS.contains(name) => 0,
            ["Result"] | ["std", "result", "Result"] => 2,
            _ => return unknown(),
        };
        if arguments.len() != arity {
            return unknown();
        }
        arguments
            .into_iter()
            .try_for_each(|ty| self.buildable(ty, owner, seen))
    }

    /// True when a value of this type can change behind a shared reference.
    /// Only called for types that have a generator.
    pub fn changes(&self, source: &str) -> bool {
        syn::parse_str(source).is_ok_and(|ty| self.reaches(&ty, &interior))
    }

    /// Whether a copy of an `Arc` in this type can give other code access to
    /// state that a call changes.
    pub fn shares(&self, source: &str) -> bool {
        let arc = |path: &[&str]| path == ["std", "sync", "Arc"];
        self.changes(source) && syn::parse_str(source).is_ok_and(|ty| self.reaches(&ty, &arc))
    }

    /// Whether it has a slice, a vector or a string. The generator limits
    /// their length.
    pub fn grows(&self, source: &str) -> bool {
        let grows =
            |path: &[&str]| matches!(path, ["Vec" | "String"] | ["std", "vec" | "string", _]);
        syn::parse_str(source).is_ok_and(|ty| self.reaches(&ty, &grows))
    }

    /// Whether threads can share the state in it. Cells stay on one thread.
    pub fn synchronized(&self, source: &str) -> bool {
        let cell = |path: &[&str]| matches!(path, ["std", "cell", _]);
        self.changes(source) && !syn::parse_str(source).is_ok_and(|ty| self.reaches(&ty, &cell))
    }

    pub fn tokio_lock(&self, source: &str) -> bool {
        let lock = |path: &[&str]| path == ["tokio", "sync", "Mutex"];
        syn::parse_str(source).is_ok_and(|ty| self.reaches(&ty, &lock))
    }

    /// Whether this type or anything stored in it has such a path.
    fn reaches(&self, ty: &Type, test: &dyn Fn(&[&str]) -> bool) -> bool {
        contains(ty, &|ty| {
            let Type::Path(p) = ty else { return false };
            let full = self.path(&p.path);
            let full: Vec<_> = full.iter().map(String::as_str).collect();
            let name = p.path.get_ident().map(ToString::to_string);
            let any = |fields: &Fields| fields.iter().any(|f| self.reaches(&f.ty, test));
            test(&full)
                || match name.and_then(|name| self.shapes.get(&name)) {
                    Some(Shape::Struct(fields)) => any(fields),
                    Some(Shape::Enum(variants)) => variants.iter().any(|(_, fields)| any(fields)),
                    Some(Shape::Alias(ty)) => self.reaches(ty, test),
                    _ => false,
                }
        })
    }

    /// A static of this type holds the same value in every run.
    pub fn constant(&self, ty: &Type) -> bool {
        self.fixed(ty, &mut Vec::new())
    }

    fn fixed(&self, ty: &Type, seen: &mut Vec<String>) -> bool {
        let path = match ty {
            Type::Paren(p) => return self.fixed(&p.elem, seen),
            Type::Reference(r) => return r.mutability.is_none() && self.fixed(&r.elem, seen),
            Type::Slice(s) => return self.fixed(&s.elem, seen),
            Type::Array(a) => return self.fixed(&a.elem, seen),
            Type::Tuple(t) => return t.elems.iter().all(|ty| self.fixed(ty, seen)),
            Type::FnPtr(_) => return true,
            Type::Path(p) if p.qself.is_none() => &p.path,
            _ => return false,
        };
        if let Some(id) = path.get_ident().map(ToString::to_string)
            && let Some(shape) = self.shapes.get(&id)
        {
            if seen.contains(&id) {
                return true;
            }
            seen.push(id);
            return match shape {
                Shape::Struct(fields) => fields.iter().all(|f| self.fixed(&f.ty, seen)),
                Shape::Enum(variants) => variants
                    .iter()
                    .all(|(_, fields)| fields.iter().all(|f| self.fixed(&f.ty, seen))),
                Shape::Alias(ty) => self.fixed(ty, seen),
                Shape::Opaque(_) => false,
            };
        }
        let full = self.path(path);
        let full: Vec<_> = full.iter().map(String::as_str).collect();
        let known = match full.as_slice() {
            [name] => {
                self.primitive(name)
                    || matches!(*name, "String" | "Vec" | "Box" | "Option" | "Result")
            }
            ["std", "time", "Duration"]
            | ["std", "cmp", "Ordering"]
            | ["std", "string", "String"]
            | ["std", "vec", "Vec"]
            | ["std", "boxed", "Box"]
            | ["std", "option", "Option"]
            | ["std", "result", "Result"] => true,
            _ => false,
        };
        known
            && path
                .segments
                .iter()
                .all(|segment| match &segment.arguments {
                    PathArguments::None => true,
                    PathArguments::AngleBracketed(a) => a
                        .args
                        .iter()
                        .all(|a| matches!(a, GenericArgument::Type(ty) if self.fixed(ty, seen))),
                    PathArguments::Parenthesized(_) => false,
                })
    }

    /// The names that a local type name can stand for.
    pub fn meanings(&self, name: &str) -> HashSet<String> {
        let mut found = HashSet::new();
        let mut open = vec![name.to_owned()];
        while let Some(name) = open.pop() {
            if !found.insert(name.clone()) {
                continue;
            }
            if let Some(Shape::Alias(ty)) = self.shapes.get(&name) {
                let tokens = self.source(ty).parse().unwrap_or_default();
                open.extend(mentions::Mentions::new(tokens).names);
            }
            open.extend(
                self.imports
                    .get(&name)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .cloned(),
            );
        }
        found
    }

    /// An `Arc` argument stands for state that other calls also hold.
    pub fn counted(&self, ty: &Type) -> bool {
        matches!(ty, Type::Path(p) if self.path(&p.path) == ["std", "sync", "Arc"])
    }

    /// Match arms for a generated record or enum with a custom field printer.
    pub fn field_arms(&self, name: &str, show: fn(&str) -> String) -> Option<String> {
        let shape = self.shapes.get(name)?;
        self.named(name, &mut Vec::new()).ok()?;
        let arm = |path: &str, fields| {
            let (pattern, text) = pieces(path, fields, show);
            format!("{pattern} => {text},")
        };
        match shape {
            Shape::Struct(fields) => Some(arm(name, fields)),
            Shape::Enum(variants) => Some(
                variants
                    .iter()
                    .map(|(variant, fields)| arm(&format!("{name}::{variant}"), fields))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// Local types with a generator, ready to be implemented once each.
    pub fn implementations(&self, kept: &HashSet<String>) -> String {
        let mut out = String::new();
        let mut names: Vec<_> = self
            .shapes
            .keys()
            .filter(|name| kept.contains(*name))
            .collect();
        names.sort_unstable();
        for name in names {
            let (build, show, copy) = match self.shapes.get(name) {
                Some(Shape::Struct(fields)) if self.named(name, &mut Vec::new()).is_ok() => {
                    let (pattern, text) = pieces(name, fields, shown);
                    (
                        construct(name, fields, &built),
                        format!("{pattern} => {text},"),
                        format!("{pattern} => {},", construct(name, fields, &copied)),
                    )
                }
                Some(Shape::Enum(variants)) if self.named(name, &mut Vec::new()).is_ok() => {
                    let last = variants.len() - 1;
                    let mut build = format!("match s.draw({last}, |_, rng| rng.up_to({last})) {{");
                    let (mut show, mut copy) = (String::new(), String::new());
                    for (i, (variant, fields)) in variants.iter().enumerate() {
                        let path = format!("{name}::{variant}");
                        let arm = if i == last { "_".into() } else { i.to_string() };
                        build.push_str(&format!("{arm} => {},", construct(&path, fields, &built)));
                        let (pattern, text) = pieces(&path, fields, shown);
                        show.push_str(&format!("{pattern} => {text},"));
                        let copied = construct(&path, fields, &copied);
                        copy.push_str(&format!("{pattern} => {copied},"));
                    }
                    build.push('}');
                    (build, show, copy)
                }
                _ => continue,
            };
            out.push_str(&format!(
                "impl crate::rt::Arb for {name} {{\n    fn arb(s: &mut crate::choices::Source) -> Self {{ {build} }}\n    \
                 fn show(&mut self) -> ::std::string::String {{ match self {{ {show} }} }}\n    \
                 fn copy(&self) -> ::std::option::Option<Self> {{ ::std::option::Option::Some(match self {{ {copy} }}) }}\n}}\n"
            ));
        }
        out
    }
}

fn built(_: usize) -> String {
    "crate::rt::Arb::arb(s)".into()
}

/// The names come from [`pieces`].
fn copied(i: usize) -> String {
    format!("crate::rt::Arb::copy(verificable_{i})?")
}

fn construct(path: &str, fields: &Fields, value: &dyn Fn(usize) -> String) -> String {
    let all = fields.iter().enumerate();
    let all: Vec<_> = all
        .map(|(i, f)| match &f.ident {
            Some(id) => format!("{id}: {}", value(i)),
            None => value(i),
        })
        .collect();
    match fields {
        Fields::Unit => path.to_owned(),
        Fields::Unnamed(_) => format!("{path}({})", all.join(", ")),
        Fields::Named(_) => format!("{path} {{ {} }}", all.join(", ")),
    }
}

/// A match pattern and the expression that prints what it binds.
fn pieces(path: &str, fields: &Fields, show: impl Fn(&str) -> String) -> (String, String) {
    let bound: Vec<_> = (0..fields.len())
        .map(|i| format!("verificable_{i}"))
        .collect();
    let (pattern, template) = match fields {
        Fields::Unit => (path.to_owned(), path.to_owned()),
        Fields::Unnamed(_) => (
            format!("{path}({})", bound.join(", ")),
            format!("{path}({})", vec!["{}"; bound.len()].join(", ")),
        ),
        Fields::Named(f) => {
            let ids: Vec<_> = f.named.iter().filter_map(|f| f.ident.as_ref()).collect();
            let pattern: Vec<_> = ids
                .iter()
                .zip(&bound)
                .map(|(id, b)| format!("{id}: {b}"))
                .collect();
            let text: Vec<_> = ids.iter().map(|id| format!("{id}: {{}}")).collect();
            (
                format!("{path} {{ {} }}", pattern.join(", ")),
                format!("{path} {{{{ {} }}}}", text.join(", ")),
            )
        }
    };
    let arguments: String = bound.iter().map(|b| format!(", {}", show(b))).collect();
    (pattern, format!("::std::format!({template:?}{arguments})"))
}

fn shown(field: &str) -> String {
    format!("crate::rt::Arb::show({field})")
}

pub(super) fn opaque(ty: &Type) -> bool {
    contains(ty, &|ty| matches!(ty, Type::ImplTrait(_)))
}

pub(super) fn borrows(ty: &Type) -> bool {
    contains(ty, &|ty| match ty {
        Type::Reference(_) => true,
        Type::Path(p) => p.path.segments.iter().any(|s| {
            matches!(&s.arguments, PathArguments::AngleBracketed(a)
                if a.args.iter().any(|a| matches!(a, GenericArgument::Lifetime(_))))
        }),
        _ => false,
    })
}

fn contains(ty: &Type, test: &dyn Fn(&Type) -> bool) -> bool {
    test(ty)
        || match ty {
            Type::Paren(p) => contains(&p.elem, test),
            Type::Reference(r) => contains(&r.elem, test),
            Type::Slice(s) => contains(&s.elem, test),
            Type::Array(a) => contains(&a.elem, test),
            Type::Ptr(p) => contains(&p.elem, test),
            Type::Tuple(t) => t.elems.iter().any(|ty| contains(ty, test)),
            Type::Path(p) => p.path.segments.iter().any(|s| {
                matches!(&s.arguments, PathArguments::AngleBracketed(a)
                    if a.args.iter().any(|a| matches!(a, GenericArgument::Type(ty) if contains(ty, test))))
            }),
            _ => false,
        }
}
