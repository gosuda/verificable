//! Which argument types the generator can build, decided before any build.
use super::analyze::imports;
use std::collections::{HashMap, HashSet};
use syn::{Fields, GenericArgument, Item, PathArguments, Type, spanned::Spanned};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pass {
    Value,
    Shared,
    Mutable,
}

/// One argument: an owned value the runner stores and how the call uses it.
#[derive(Clone, Debug)]
pub(super) struct Param {
    pub name: String,
    pub pass: Pass,
    pub storage: String,
    /// Turns the stored place into the borrowed one, for `&[T]` and `&str`.
    pub view: &'static str,
}

impl Param {
    pub fn mutable(&self) -> bool {
        self.pass == Pass::Mutable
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
    imports: HashMap<String, Vec<String>>,
    /// Types, modules, traits and other names this file declares.
    pub declared: HashSet<String>,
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
        };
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
                    imports(&u.tree, &[], &mut types.imports);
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
        types
    }

    pub fn primitive(&self, name: &str) -> bool {
        NUMBERS.contains(&name) || matches!(name, "bool" | "char" | "str")
    }

    /// `use std::fmt;` makes `fmt::Debug` a path into std, not into a crate.
    /// The import itself is checked where it is declared.
    pub fn imported(&self, name: &str) -> bool {
        self.imports.contains_key(name)
    }

    pub fn source(&self, ty: &Type) -> String {
        self.text[ty.span().byte_range()].to_owned()
    }

    /// Follow this file's imports, so an alias still names the real type.
    pub fn path(&self, path: &syn::Path) -> Vec<String> {
        let mut names: Vec<_> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        if path.leading_colon.is_none()
            && let Some(full) = self.imports.get(&names[0])
        {
            names.splice(..1, full.iter().cloned());
        }
        if matches!(names[0].as_str(), "core" | "alloc") {
            names[0] = "std".into();
        }
        names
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
                (format!("::std::vec::Vec<{}>", self.source(&s.elem)), "[..]")
            }
            Type::Path(p) if pass != Pass::Value && p.path.is_ident("str") => {
                ("::std::string::String".into(), "[..]")
            }
            _ => {
                self.buildable(inner, owner, &mut Vec::new())
                    .map_err(unsupported)?;
                (self.source(inner), "")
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
            storage,
            view,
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

    fn buildable(
        &self,
        ty: &Type,
        owner: Option<&str>,
        seen: &mut Vec<String>,
    ) -> Result<(), String> {
        let unknown = || Err(format!("no input generator for `{}`", self.source(ty)));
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
            ["Vec" | "Option" | "Box"]
            | ["std", "vec", "Vec"]
            | ["std", "option", "Option"]
            | ["std", "boxed", "Box"]
            | ["std", "cell", "Cell" | "RefCell"] => 1,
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
            let (build, show) = match self.shapes.get(name) {
                Some(Shape::Struct(fields)) if self.named(name, &mut Vec::new()).is_ok() => {
                    let (pattern, text) = pieces(name, name, fields);
                    (construct(name, fields), format!("{pattern} => {text},"))
                }
                Some(Shape::Enum(variants)) if self.named(name, &mut Vec::new()).is_ok() => {
                    let last = variants.len() - 1;
                    let mut build = format!("match s.draw({last}, |_, rng| rng.up_to({last})) {{");
                    let mut show = String::new();
                    for (i, (variant, fields)) in variants.iter().enumerate() {
                        let path = format!("{name}::{variant}");
                        let arm = if i == last { "_".into() } else { i.to_string() };
                        build.push_str(&format!("{arm} => {},", construct(&path, fields)));
                        let (pattern, text) = pieces(&path, &path, fields);
                        show.push_str(&format!("{pattern} => {text},"));
                    }
                    build.push('}');
                    (build, show)
                }
                _ => continue,
            };
            out.push_str(&format!(
                "impl crate::rt::Arb for {name} {{\n    fn arb(s: &mut crate::choices::Source) -> Self {{ {build} }}\n    \
                 fn show(&self) -> ::std::string::String {{ match self {{ {show} }} }}\n}}\n"
            ));
        }
        out
    }
}

const BUILD: &str = "crate::rt::Arb::arb(s)";

fn construct(path: &str, fields: &Fields) -> String {
    match fields {
        Fields::Unit => path.to_owned(),
        Fields::Unnamed(f) => format!("{path}({})", vec![BUILD; f.unnamed.len()].join(", ")),
        Fields::Named(f) => {
            let fields: Vec<_> = f
                .named
                .iter()
                .filter_map(|f| Some(format!("{}: {BUILD}", f.ident.as_ref()?)))
                .collect();
            format!("{path} {{ {} }}", fields.join(", "))
        }
    }
}

/// A match pattern and the expression that prints what it binds.
fn pieces(path: &str, label: &str, fields: &Fields) -> (String, String) {
    let bound: Vec<_> = (0..fields.len())
        .map(|i| format!("verificable_{i}"))
        .collect();
    let shown = |name: &String| format!("crate::rt::Arb::show({name})");
    let (pattern, template) = match fields {
        Fields::Unit => (path.to_owned(), label.to_owned()),
        Fields::Unnamed(_) => (
            format!("{path}({})", bound.join(", ")),
            format!("{label}({})", vec!["{}"; bound.len()].join(", ")),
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
                format!("{label} {{{{ {} }}}}", text.join(", ")),
            )
        }
    };
    let arguments: String = bound.iter().map(|b| format!(", {}", shown(b))).collect();
    (pattern, format!("::std::format!({template:?}{arguments})"))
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
