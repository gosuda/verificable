//! Symbolic evaluation of the original syntax. An effect is a RustM bind:
//! failure stops evaluation before any later computation or output. The
//! environment maps source places to immutable Lean values, never textual
//! Rust substitutions or identifiers from Funs.lean.
mod balance;

use super::{
    Model, Signatures, state,
    types::{Ty, Types},
};
use syn::{BinOp, Block, Expr, Lit, Pat, Stmt, UnOp};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone)]
struct Value {
    ty: Ty,
    term: String,
}

impl Value {
    fn new(ty: Ty, term: impl Into<String>) -> Self {
        Self {
            ty,
            term: term.into(),
        }
    }

    fn unit() -> Self {
        Self::new(Ty::Unit, "()")
    }
}

#[derive(Default)]
struct Frame {
    vars: Vec<(String, Value)>,
    steps: Vec<String>,
}

impl Frame {
    fn bind_inputs(&mut self, inputs: &[(String, String, String)]) -> Result<()> {
        for (key, ty, value) in inputs {
            self.vars
                .push((key.clone(), Value::new(Ty::lean(ty)?, value)));
        }
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Value> {
        self.vars
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| format!("unbound source place {key}"))
    }

    fn set(&mut self, key: &str, value: Value) -> Result<()> {
        let (_, slot) = self
            .vars
            .iter_mut()
            .rev()
            .find(|(k, _)| k == key)
            .ok_or_else(|| format!("unbound source place {key}"))?;
        *slot = value;
        Ok(())
    }

    fn fork(&self) -> Self {
        Self {
            vars: self.vars.clone(),
            steps: vec![],
        }
    }

    fn finish(self, term: &str) -> String {
        let close = ")".repeat(self.steps.len());
        format!("{}{term}{close}", self.steps.concat())
    }

    fn output(self, result: Value, writes: &[String]) -> Result<String> {
        let mut values = vec![result.term];
        for key in writes {
            values.push(self.get(key)?.term);
        }
        Ok(self.finish(&format!("RustM.ok ({})", values.join(", "))))
    }
}

pub(super) struct Eval<'a> {
    types: Types,
    writes: &'a [String],
    signatures: Option<&'a Signatures>,
    next: usize,
}

impl<'a> Eval<'a> {
    fn new(writes: &'a [String]) -> Self {
        Self {
            types: Types::default(),
            writes,
            signatures: None,
            next: 0,
        }
    }

    pub(super) fn body(
        model: &Model<'_>,
        is_loop: bool,
        signatures: Option<&Signatures>,
    ) -> Result<String> {
        let mut eval = Eval::new(&model.writes);
        eval.signatures = signatures;
        let mut frame = Frame::default();
        frame.bind_inputs(&model.bindings)?;
        let out = if is_loop {
            eval.counter(&mut frame, model.block)?
        } else {
            eval.block(&mut frame, model.block)?
        };
        eval.types.unify(out.ty, Ty::lean(&model.result)?)?;
        Ok(eval.types.declarations()? + "  " + &frame.output(out, &model.writes)?)
    }

    pub(super) fn predicate(model: &Model<'_>, expr: &Expr, post: Option<&Pat>) -> Result<String> {
        let mut eval = Eval::new(&[]);
        let mut frame = Frame::default();
        frame.bind_inputs(&model.bindings)?;
        if let Some(pat) = post {
            frame.bind_inputs(&model.post_bindings)?;
            match pat {
                Pat::Ident(id) => frame.vars.push((
                    id.ident.to_string(),
                    Value::new(Ty::lean(&model.result)?, &model.post_result),
                )),
                Pat::Wild(_) => {}
                _ => return Err("unsupported source postcondition binder".into()),
            }
        }
        let out = eval.expr(&mut frame, expr)?;
        eval.types.unify(out.ty, Ty::Bool)?;
        Ok(eval.types.declarations()? + "  " + &frame.output(out, &[])?)
    }

    fn fresh(&mut self) -> String {
        let name = format!("t{}", self.next);
        self.next += 1;
        name
    }

    fn effect(&mut self, frame: &mut Frame, rhs: String) -> String {
        let name = self.fresh();
        frame
            .steps
            .push(format!("Aeneas.Std.bind ({rhs}) (fun {name} =>\n  "));
        name
    }

    fn block(&mut self, frame: &mut Frame, block: &Block) -> Result<Value> {
        let base = frame.vars.len();
        let mut out = Value::unit();
        for stmt in &block.stmts {
            out = match stmt {
                Stmt::Local(local) => {
                    let Pat::Ident(id) = &local.pat else {
                        return Err("unsupported source binding".into());
                    };
                    let init = local.init.as_ref().ok_or("uninitialized source binding")?;
                    let rhs = self.expr(frame, &init.expr)?;
                    // Use a fresh binder even if the local shadows a parameter.
                    let name = self.fresh();
                    frame
                        .steps
                        .push(format!("(let {name} := {};\n  ", rhs.term));
                    frame
                        .vars
                        .push((id.ident.to_string(), Value::new(rhs.ty, name)));
                    Value::unit()
                }
                Stmt::Expr(e, semi) => {
                    let rhs = self.expr(frame, e)?;
                    if semi.is_some() { Value::unit() } else { rhs }
                }
                _ => return Err("unsupported source statement".into()),
            };
        }
        frame.vars.truncate(base);
        Ok(out)
    }

    fn expr(&mut self, frame: &mut Frame, e: &Expr) -> Result<Value> {
        match e {
            Expr::Call(c) => self.call(frame, c),
            Expr::MethodCall(c) => self.minmax(frame, c),
            Expr::Path(p) => frame.get(
                &p.path
                    .get_ident()
                    .ok_or("qualified source name")?
                    .to_string(),
            ),
            Expr::Lit(l) => match &l.lit {
                Lit::Bool(b) => Ok(Value::new(Ty::Bool, b.value.to_string())),
                Lit::Int(n) => {
                    let (ty, term) = self.types.literal(n, false)?;
                    Ok(Value::new(ty, term))
                }
                _ => Err("unsupported source literal".into()),
            },
            Expr::Tuple(t) if t.elems.is_empty() => Ok(Value::unit()),
            Expr::Paren(p) => self.expr(frame, &p.expr),
            Expr::Block(b) => self.block(frame, &b.block),
            Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => {
                let Expr::Lit(l) = &*u.expr else {
                    return Err("expected a negated integer literal".into());
                };
                let Lit::Int(n) = &l.lit else {
                    return Err("expected an integer literal".into());
                };
                let (ty, term) = self.types.literal(n, true)?;
                Ok(Value::new(ty, term))
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => {
                let value = self.expr(frame, &u.expr)?;
                let op = if value.ty == Ty::Bool {
                    "Bool.not".to_owned()
                } else {
                    self.types.operation(value.ty, "complement")?
                };
                Ok(Value::new(value.ty, format!("({op} {})", value.term)))
            }
            Expr::Unary(_) | Expr::Field(_) => {
                frame.get(&state::place(e).ok_or("unknown source read")?)
            }
            Expr::If(i) => {
                let test = self.expr(frame, &i.cond)?;
                self.branch(
                    frame,
                    test,
                    |s, f| s.block(f, &i.then_branch),
                    |s, f| match &i.else_branch {
                        Some((_, no)) => s.expr(f, no),
                        None => Ok(Value::unit()),
                    },
                )
            }
            Expr::Assign(a) => self.assign(frame, &a.left, &a.right, None),
            Expr::Binary(b) => {
                use BinOp::*;
                if matches!(
                    b.op,
                    AddAssign(_) | SubAssign(_) | MulAssign(_) | DivAssign(_) | RemAssign(_)
                ) {
                    return self.assign(frame, &b.left, &b.right, Some(&b.op));
                }
                let lhs = self.expr(frame, &b.left)?;
                match b.op {
                    And(_) => self.branch(
                        frame,
                        lhs,
                        |s, f| s.expr(f, &b.right),
                        |_, _| Ok(Value::new(Ty::Bool, "false")),
                    ),
                    Or(_) => self.branch(
                        frame,
                        lhs,
                        |_, _| Ok(Value::new(Ty::Bool, "true")),
                        |s, f| s.expr(f, &b.right),
                    ),
                    _ => {
                        let rhs = self.expr(frame, &b.right)?;
                        self.binary(frame, lhs, &b.op, rhs)
                    }
                }
            }
            _ => Err("unsupported source expression".into()),
        }
    }

    // Each checked expression contributes its own bind before the comparison.
    // Only immutable values remain at the point where we choose a result.
    fn minmax(&mut self, frame: &mut Frame, call: &syn::ExprMethodCall) -> Result<Value> {
        let method = crate::input::minmax::method(call).ok_or("unsupported source method")?;
        let receiver = self.expr(frame, &call.receiver)?;
        let ty @ Ty::Integer(_) = self.types.resolve(receiver.ty) else {
            return Err("expected a typed integer receiver".into());
        };
        let argument = self.expr(frame, &call.args[0])?;
        self.types.unify(ty, argument.ty)?;
        let (x, y) = (receiver.term, argument.term);
        let (less, other) = if method == "min" { (&y, &x) } else { (&x, &y) };
        let rhs = format!("if {y} < {x} then RustM.ok {less} else RustM.ok {other}");
        Ok(Value::new(ty, self.effect(frame, rhs)))
    }

    // Use the original scalar signature and the current lexical bindings.
    // Earlier operands, checked argument expressions and the selected arm
    // of a branch stay in RustM, including failure before or during a call.
    fn call(&mut self, frame: &mut Frame, call: &syn::ExprCall) -> Result<Value> {
        let id = crate::input::simple_name(&call.func).ok_or("indirect source call")?;
        let name = id.to_string();
        if !call.attrs.is_empty() || frame.get(&name).is_ok() {
            return Err(format!("ambiguous source call to {name}"));
        }
        let (params, result) = self
            .signatures
            .and_then(|s| s.0.get(&name))
            .ok_or_else(|| format!("cannot resolve {name} to a same-file scalar function"))?;
        if params.is_empty() || call.args.len() != params.len() {
            return Err(format!("wrong argument count for {name}"));
        }
        let mut args = Vec::new();
        for (arg, ty) in call.args.iter().zip(params) {
            let value = self.expr(frame, arg)?;
            self.types.unify(value.ty, Ty::lean(ty)?)?;
            args.push(value.term);
        }
        let rhs = format!("_root_.Verificable.Source.«{name}».body {}", args.join(" "));
        Ok(Value::new(Ty::lean(result)?, self.effect(frame, rhs)))
    }

    fn assign(
        &mut self,
        frame: &mut Frame,
        place: &Expr,
        e: &Expr,
        op: Option<&BinOp>,
    ) -> Result<Value> {
        let key = state::place(place).ok_or("unknown source write")?;
        if !self.writes.contains(&key) {
            return Err(format!("write to immutable source place {key}"));
        }
        // Rust evaluates the RHS first for both ordinary assignments and
        // compound assignments on primitive integers.
        let rhs = self.expr(frame, e)?;
        let before = frame.get(&key)?;
        self.types.unify(before.ty, rhs.ty)?;
        let after = match op {
            Some(op) => self.binary(frame, before, op, rhs)?,
            None => rhs,
        };
        frame.set(&key, after)?;
        Ok(Value::unit())
    }

    fn binary(&mut self, frame: &mut Frame, lhs: Value, op: &BinOp, rhs: Value) -> Result<Value> {
        use BinOp::*;
        let ty = self.types.unify(lhs.ty, rhs.ty)?;
        let (a, b) = (lhs.term, rhs.term);
        let op = match op {
            Add(_) | AddAssign(_) => "add",
            Sub(_) | SubAssign(_) => "sub",
            Mul(_) | MulAssign(_) => "mul",
            Div(_) | DivAssign(_) => "quotient",
            Rem(_) | RemAssign(_) => "remainder",
            Ne(_) => return Ok(Value::new(Ty::Bool, format!("({a} != {b})"))),
            _ => {
                let cmp = match op {
                    Eq(_) => "=",
                    Lt(_) => "<",
                    Le(_) => "≤",
                    Gt(_) => ">",
                    Ge(_) => "≥",
                    _ => return Err("unsupported source operator".into()),
                };
                return Ok(Value::new(Ty::Bool, format!("(decide ({a} {cmp} {b}))")));
            }
        };
        let op = self.types.operation(ty, op)?;
        let term = self.effect(frame, format!("{op} {a} {b}"));
        Ok(Value::new(ty, term))
    }

    // Fork the symbolic store after evaluating the test. Only the selected
    // branch executes in RustM. Join its value and every modified place,
    // including any field left unchanged by the other branch.
    fn branch(
        &mut self,
        frame: &mut Frame,
        test: Value,
        yes: impl FnOnce(&mut Self, &mut Frame) -> Result<Value>,
        no: impl FnOnce(&mut Self, &mut Frame) -> Result<Value>,
    ) -> Result<Value> {
        self.types.unify(test.ty, Ty::Bool)?;
        let (mut left, mut right) = (frame.fork(), frame.fork());
        let a = yes(self, &mut left)?;
        let b = no(self, &mut right)?;
        let ty = self.types.unify(a.ty, b.ty)?;
        let mut writes = Vec::new();
        for key in self.writes {
            let old = frame.get(key)?.term;
            if left.get(key)?.term != old || right.get(key)?.term != old {
                writes.push(key.clone());
            }
        }
        let rhs = format!(
            "if {} then ({}) else ({})",
            test.term,
            left.output(a, &writes)?,
            right.output(b, &writes)?
        );
        let out = self.effect(frame, rhs);
        if writes.is_empty() {
            return Ok(Value::new(ty, out));
        }
        let mut tail = out.clone();
        for (i, key) in writes.iter().enumerate() {
            tail.push_str(".2");
            let projected = if i + 1 == writes.len() {
                tail.clone()
            } else {
                format!("{tail}.1")
            };
            frame.set(key, Value::new(frame.get(key)?.ty, projected))?;
        }
        Ok(Value::new(ty, format!("{out}.1")))
    }

    // Interpret the loop syntax again. The invariant plan is only for the
    // contract proof. In particular, the expected guard, direction, start
    // and checked step do not come from that plan or the extracted iterator.
    fn counter(&mut self, frame: &mut Frame, block: &Block) -> Result<Value> {
        if let [
            Stmt::Local(index),
            Stmt::Local(balance),
            Stmt::Expr(Expr::While(w), _),
            Stmt::Expr(result, None),
        ] = block.stmts.as_slice()
        {
            return self.balance(frame, index, balance, w, result);
        }
        let [
            Stmt::Local(init),
            Stmt::Expr(Expr::While(w), _),
            Stmt::Expr(Expr::Path(ret), None),
        ] = block.stmts.as_slice()
        else {
            return Err("unexpected source loop shape".into());
        };
        let pat = match &init.pat {
            Pat::Type(t) => &*t.pat,
            pat => pat,
        };
        let Pat::Ident(counter) = pat else {
            return Err("missing source counter".into());
        };
        let start = self.expr(frame, &init.init.as_ref().ok_or("missing loop seed")?.expr)?;
        let name = counter.ident.to_string();
        let [Stmt::Expr(Expr::Binary(step), _)] = w.body.stmts.as_slice() else {
            return Err("unexpected source loop update".into());
        };
        if !ret.path.is_ident(&name)
            || !matches!(&*step.left, Expr::Path(p) if p.path.is_ident(&name))
            || !matches!(step.op, BinOp::AddAssign(_) | BinOp::SubAssign(_))
        {
            return Err("unexpected source loop result or step".into());
        }
        let mut iter = frame.fork();
        let index = Value::new(start.ty, "cursor");
        iter.vars.push((name, index.clone()));
        let test = self.expr(&mut iter, &w.cond)?;
        self.types.unify(test.ty, Ty::Bool)?;
        let mut more = iter.fork();
        let by = self.expr(&mut more, &step.right)?;
        let next = self.binary(&mut more, index, &step.op, by)?;
        let update = more.finish(&format!("RustM.ok (ControlFlow.cont {})", next.term));
        let body = iter.finish(&format!(
            "if {} then ({update}) else RustM.ok (ControlFlow.done cursor)",
            test.term
        ));
        let rhs = format!("Aeneas.Std.loop (fun cursor => {body}) {}", start.term);
        Ok(Value::new(start.ty, self.effect(frame, rhs)))
    }
}
