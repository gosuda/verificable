//! Interpret both locals and their assignments in source order. Only the
//! successful continuation of the first update can run the second one.
use super::{Eval, Frame, Result, Ty, Value};
use crate::input::simple_name;
use syn::{BinOp, Expr, ExprWhile, Local, Pat, Stmt};

impl Eval<'_> {
    fn seed(&mut self, frame: &mut Frame, local: &Local) -> Result<(String, Value)> {
        let pat = match &local.pat {
            Pat::Type(t) => &*t.pat,
            pat => pat,
        };
        let Pat::Ident(binding) = pat else {
            return Err("missing loop variable".into());
        };
        let init = local.init.as_ref().ok_or("missing loop seed")?;
        Ok((binding.ident.to_string(), self.expr(frame, &init.expr)?))
    }

    pub(super) fn balance(
        &mut self,
        frame: &mut Frame,
        index: &Local,
        balance: &Local,
        w: &ExprWhile,
        result: &Expr,
    ) -> Result<Value> {
        let (index, start) = self.seed(frame, index)?;
        let (balance, initial) = self.seed(frame, balance)?;
        if index == balance || frame.get(&index).is_ok() || frame.get(&balance).is_ok() {
            return Err("ambiguous source loop variable".into());
        }
        let mut iter = frame.fork();
        iter.vars
            .push((index.clone(), Value::new(start.ty, "cursor")));
        iter.vars
            .push((balance.clone(), Value::new(initial.ty, "balance")));
        let test = self.expr(&mut iter, &w.cond)?;
        self.types.unify(test.ty, Ty::Bool)?;
        let mut more = iter.fork();
        for stmt in &w.body.stmts {
            let Stmt::Expr(Expr::Binary(step), _) = stmt else {
                return Err("unexpected source loop update".into());
            };
            let key = simple_name(&step.left)
                .ok_or("missing loop place")?
                .to_string();
            if (key != index && key != balance)
                || !matches!(step.op, BinOp::AddAssign(_) | BinOp::SubAssign(_))
            {
                return Err("invalid source loop update".into());
            }
            let by = self.expr(&mut more, &step.right)?;
            let before = more.get(&key)?;
            let after = self.binary(&mut more, before, &step.op, by)?;
            more.set(&key, after)?;
        }
        let next = format!("({}, {})", more.get(&index)?.term, more.get(&balance)?.term);
        let update = more.finish(&format!("RustM.ok (ControlFlow.cont {next})"));
        let result = simple_name(result).ok_or("invalid loop result")?;
        let out = iter.get(&result.to_string())?;
        let body = iter.finish(&format!(
            "if {} then ({update}) else RustM.ok (ControlFlow.done {})",
            test.term, out.term
        ));
        let rhs = format!(
            "Aeneas.Std.loop (fun (cursor, balance) => {body}) ({}, {})",
            start.term, initial.term
        );
        Ok(Value::new(out.ty, self.effect(frame, rhs)))
    }
}
