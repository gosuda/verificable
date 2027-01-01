//! Expand owned, named fields in declaration order. Two uses of the same
//! struct share one declaration but must never share their scalar inputs.
//! Nested fields use same-file, non-generic structs with scalar leaves.
//! References, aliases, enum leaves and recursive types have no such layout.
use super::{Binding, Definitions, key, scalar, simple, validate_fields};
use std::collections::HashSet;
use syn::{Expr, ExprField, Fields, Item, ItemEnum, ItemStruct, Member, Type, spanned::Spanned};

// A short chain of declarations with two children per node can expand to
// exponentially many places. Bound expansion independently of syntax depth.
pub(crate) const MAX_NESTING: usize = 16;
pub(crate) const MAX_PLACES: usize = 128;

pub(super) struct State {
    pub scalars: Vec<Binding>,
    pub dependencies: Vec<(String, String)>,
    // Enum getters take the original receiver as one input.
    pub record: Option<Record>,
}

pub(super) struct Record {
    name: String,
    fields: Vec<(String, Value)>,
}

enum Value {
    Scalar(usize),
    Struct(Record),
}

impl Record {
    pub(super) fn initializer(&self, prefix: &str) -> String {
        let mut fields = Vec::new();
        for (name, value) in &self.fields {
            let expr = match value {
                Value::Scalar(i) => format!("{prefix}field{i}"),
                Value::Struct(inner) => inner.initializer(prefix),
            };
            fields.push(format!("{name}: {expr}"));
        }
        format!("{} {{ {} }}", self.name, fields.join(", "))
    }
}

#[derive(Default)]
struct Collector<'a> {
    scalars: Vec<Binding>,
    enums: Vec<&'a ItemEnum>,
    structs: Vec<&'a ItemStruct>,
    active: HashSet<String>,
}

impl<'a> Collector<'a> {
    fn record(
        &mut self,
        s: &'a ItemStruct,
        defs: &Definitions<'a>,
        prefix: &str,
    ) -> Result<Record, String> {
        let name = key(&s.ident);
        if !self.active.insert(name.clone()) {
            return Err(format!("cyclic struct dependency on {name}"));
        }
        if self.active.len() > MAX_NESTING {
            return Err(format!("receiver exceeds {MAX_NESTING} struct levels"));
        }
        if !simple(&s.generics) {
            return Err("expected a non-generic struct".into());
        }
        defs.data_attributes(&s.attrs)?;
        if !matches!(&s.fields, Fields::Named(f) if !f.named.is_empty()) {
            return Err("expected at least one named field".into());
        }
        validate_fields(&s.fields)?;
        let mut fields = Vec::new();
        for f in &s.fields {
            let id = f.ident.as_ref().unwrap().to_string();
            let path = format!("{prefix}{id}");
            let value = if let Ok(ty) = scalar(&f.ty) {
                let index = self.scalars.len();
                self.scalars.push(Binding { name: path, ty });
                Value::Scalar(index)
            } else if let Type::Path(p) = &f.ty
                && p.qself.is_none()
                && let Some(ty) = p.path.get_ident()
                && let Some(Some(Item::Struct(child))) = defs.names.get(&key(ty))
            {
                let ty = key(ty);
                if !ty.starts_with(|c: char| c.is_ascii_alphabetic()) || !ty.is_ascii() {
                    return Err(format!("expected a simple ASCII struct name for {path}"));
                }
                let inner = self.record(child, defs, &format!("{path}."))?;
                if !self.structs.iter().any(|s| s.ident == child.ident) {
                    self.structs.push(child);
                }
                Value::Struct(inner)
            } else {
                let e = defs
                    .enumeration(&f.ty)
                    .map_err(|reason| format!("unresolved field {path} ({reason})"))?;
                if !prefix.is_empty() {
                    return Err(format!("unsupported enum in nested field {path}"));
                }
                self.enums.push(e);
                continue;
            };
            if (!prefix.is_empty() || !self.structs.is_empty()) && self.scalars.len() > MAX_PLACES {
                return Err(format!(
                    "nested receiver exceeds {MAX_PLACES} scalar fields"
                ));
            }
            fields.push((id, value));
        }
        self.active.remove(&name);
        Ok(Record {
            name: s.ident.to_string(),
            fields,
        })
    }
}

pub(super) fn resolve<'a>(
    s: &'a ItemStruct,
    defs: &Definitions<'a>,
    code: &str,
) -> Result<State, String> {
    let mut data = Collector::default();
    let record = data.record(s, defs, "")?;
    if !data.enums.is_empty() {
        if !data.structs.is_empty() {
            return Err("cannot combine nested structs with enum state".into());
        }
        return Ok(State {
            scalars: data.scalars,
            dependencies: defs.dependencies(code, data.enums)?,
            record: None,
        });
    }
    let mut dependencies = Vec::new();
    for child in data.structs {
        let text = code
            .get(child.span().byte_range())
            .ok_or("invalid struct source range")?;
        dependencies.push((key(&child.ident), text.to_owned()));
    }
    Ok(State {
        scalars: data.scalars,
        dependencies,
        record: Some(record),
    })
}

// Return the root separately, so the caller can enforce the different rules
// for self and future(self) without losing any path component.
pub(super) fn path(mut field: &ExprField) -> Result<(&Expr, String), String> {
    let mut names = Vec::new();
    loop {
        let Member::Named(name) = &field.member else {
            return Err("expected a named scalar field".into());
        };
        if !field.attrs.is_empty() {
            return Err("unsupported field attribute".into());
        }
        names.push(name.to_string());
        match &*field.base {
            Expr::Field(parent) => field = parent,
            base => {
                names.reverse();
                return Ok((base, names.join(".")));
            }
        }
    }
}
