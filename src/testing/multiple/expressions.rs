//! Compile the small input language to checked arithmetic. Only validated
//! parameter positions and canonical literals enter the generated program.
use super::Objectives;
use crate::{
    Error,
    testing::{
        distribution,
        types::{Param, Pass, Types},
    },
};
use std::collections::BTreeSet;
use syn::{BinOp, Expr, Lit, UnOp};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Type {
    Int,
    Bool,
}

fn unsupported() -> Error {
    Error::Input("use Boolean or integer inputs, unsuffixed literals, comparisons, &&, ||, ! and checked + - * / % in an input expression".into())
}

fn ty(p: &Param) -> Result<Type, Error> {
    match (p.pass, p.storage.as_str()) {
        (Pass::Value, "bool") => Ok(Type::Bool),
        (
            Pass::Value,
            "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize",
        ) => Ok(Type::Int),
        _ => Err(Error::Input(
            "input expressions require by-value bool or integer parameters up to 64 bits".into(),
        )),
    }
}

fn lower(expr: &Expr, params: &[Param], depth: u8) -> Result<(Type, String), Error> {
    use Type::*;
    let child = |e| lower(e, params, depth.checked_sub(1).ok_or_else(unsupported)?);
    match expr {
        Expr::Paren(e) if e.attrs.is_empty() => child(&e.expr),
        Expr::Path(e) if e.attrs.is_empty() && e.qself.is_none() => {
            let name = e.path.get_ident().ok_or_else(unsupported)?;
            let i = params
                .iter()
                .position(|p| name == p.name.as_str())
                .ok_or_else(|| Error::Input(format!("no input named {name} in this function")))?;
            Ok(match ty(&params[i])? {
                Int => (Int, format!("(args.{i} as ::std::primitive::i128)")),
                Bool => (Bool, format!("args.{i}")),
            })
        }
        Expr::Lit(e) if e.attrs.is_empty() => match &e.lit {
            Lit::Bool(b) => Ok((Bool, b.value.to_string())),
            Lit::Int(n) if n.suffix().is_empty() => {
                let n = n.base10_parse::<i128>().map_err(|_| unsupported())?;
                Ok((Int, format!("{n}i128")))
            }
            _ => Err(unsupported()),
        },
        Expr::Unary(e) if e.attrs.is_empty() => {
            let (kind, a) = child(&e.expr)?;
            match (e.op, kind) {
                (UnOp::Neg(_), Int) => Ok((Int, format!("({a}).checked_neg()?"))),
                (UnOp::Not(_), Bool) => Ok((Bool, format!("(!{a})"))),
                _ => Err(unsupported()),
            }
        }
        Expr::Binary(e) if e.attrs.is_empty() => {
            let (left, a) = child(&e.left)?;
            let (right, b) = child(&e.right)?;
            if left != right {
                return Err(unsupported());
            }
            let boolean = |op| Ok((Bool, format!("({a} {op} {b})")));
            let checked = |op| Ok((Int, format!("({a}).checked_{op}({b})?")));
            match (e.op, left) {
                (BinOp::Eq(_), _) => boolean("=="),
                (BinOp::Ne(_), _) => boolean("!="),
                (BinOp::Lt(_), Int) => boolean("<"),
                (BinOp::Le(_), Int) => boolean("<="),
                (BinOp::Gt(_), Int) => boolean(">"),
                (BinOp::Ge(_), Int) => boolean(">="),
                (BinOp::And(_), Bool) => boolean("&&"),
                (BinOp::Or(_), Bool) => boolean("||"),
                (BinOp::Add(_), Int) => checked("add"),
                (BinOp::Sub(_), Int) => checked("sub"),
                (BinOp::Mul(_), Int) => checked("mul"),
                (BinOp::Div(_), Int) => checked("div"),
                (BinOp::Rem(_), Int) => checked("rem"),
                _ => Err(unsupported()),
            }
        }
        _ => Err(unsupported()),
    }
}

fn expression(text: &str, params: &[Param], expected: Type) -> Result<String, Error> {
    if text.len() > 256 {
        return Err(Error::Input(
            "each input expression must fit in 256 bytes".into(),
        ));
    }
    let tree = syn::parse_str(text).map_err(|_| unsupported())?;
    let (kind, code) = lower(&tree, params, 20)?;
    if kind != expected {
        let message = match expected {
            Type::Int => "a search score must be an integer",
            Type::Bool => "a label condition must be Boolean",
        };
        return Err(Error::Input(message.into()));
    }
    Ok(format!("(|| ::std::option::Option::Some({code}))()"))
}

impl Objectives {
    pub(super) fn validate(&self) -> Result<(), Error> {
        let mut names = BTreeSet::new();
        if self.labels.len() > distribution::MAX_LABELS {
            return Err(Error::Input("too many input labels".into()));
        }
        for (label, _) in &self.labels {
            distribution::validate_label(label).map_err(|e| Error::Input(e.to_string()))?;
            if !names.insert(label) {
                return Err(Error::Input(format!("duplicate input label {label}")));
            }
        }
        for req in &self.requirements {
            if !names.remove(&req.label) || req.unit != distribution::Unit::Input {
                return Err(Error::Input(
                    "give at most one input requirement per declared label".into(),
                ));
            }
            req.validate().map_err(|e| Error::Input(e.to_string()))?;
        }
        Ok(())
    }

    pub(super) fn compile(&self, params: &[Param], types: &Types) -> Result<Option<String>, Error> {
        if self.labels.is_empty() && self.target.is_none() {
            return Ok(None);
        }
        // Measuring reconstructs only primitive values from the observed
        // choices. It cannot invoke the subject or a user-defined conversion.
        let mut tuple = String::new();
        for p in params {
            ty(p)?;
            if types.declared.contains(&p.storage) || types.imports.contains_key(&p.storage) {
                return Err(Error::Input(format!(
                    "input expressions require an unshadowed primitive type for {}",
                    p.name
                )));
            }
            // Check the actual Rust tuple too, before widening to i128.
            // This also excludes a different type from a wildcard import.
            tuple.push_str("::std::primitive::");
            tuple.push_str(&p.storage);
            tuple.push(',');
        }
        let labels = self
            .labels
            .iter()
            .map(|(_, text)| expression(text, params, Type::Bool))
            .collect::<Result<Vec<_>, _>>()?
            .join(",");
        let score = match &self.target {
            None => "::std::option::Option::None".to_owned(),
            Some(text) => expression(text, params, Type::Int)?,
        };
        Ok(Some(format!(
            "crate::rt::Observer {{ labels: {}, target: {}, measure: |s| {{ let args: ({tuple}) = crate::subject::verificable_tests::make_0(s); (::std::vec![{labels}], {score}) }} }}",
            self.labels.len(),
            self.target.is_some()
        )))
    }
}
