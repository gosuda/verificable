//! One by-value unsigned parameter supplies the bound. Declare the index
//! at zero, then the balance at the bound, all of the same width. Compare
//! `i < n` or `i + step < n`. Use `i += step` and `balance -= amount` once
//! each in either order, then return either variable. Both steps are
//! literals. A zero step or an unequal amount still goes to Lean.
//!
//! The invariant and distance use natural numbers, while RustM checks
//! the actual machine arithmetic. Nested loops, iterators, annotations
//! on the loop and other mutations are outside this proof rule.
use super::{literal, mutable, simple_name};
use syn::{BinOp, Block, Expr, ExprBinary, Ident, Local, Stmt};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Steps {
    increment: u64,
    decrement: u64,
    order: Order,
    return_index: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Order {
    IndexFirst,
    BalanceFirst,
    InGuard,
}

pub(super) fn analyze(
    ty: &Ident,
    index: &Ident,
    other: &Local,
    test: &ExprBinary,
    body: &Block,
    result: &Ident,
) -> Option<Steps> {
    let (balance, seed) = mutable(other, ty)?;
    let bound = simple_name(&test.right)?;
    let [
        Stmt::Expr(Expr::Binary(first), _),
        Stmt::Expr(Expr::Binary(second), _),
    ] = body.stmts.as_slice()
    else {
        return None;
    };
    if index == balance
        || bound == balance
        || simple_name(seed)? != bound
        || (result != index && result != balance)
        || !matches!(test.op, BinOp::Lt(_))
        || !first.attrs.is_empty()
        || !second.attrs.is_empty()
    {
        return None;
    }
    let balance_first = simple_name(&first.left)? == balance;
    let (add, sub) = if balance_first {
        (second, first)
    } else {
        (first, second)
    };
    if simple_name(&add.left)? != index
        || simple_name(&sub.left)? != balance
        || !matches!(add.op, BinOp::AddAssign(_))
        || !matches!(sub.op, BinOp::SubAssign(_))
    {
        return None;
    }
    let increment = literal(&add.right, ty)?;
    let order = match &*test.left {
        // Aeneas reuses this checked sum when updating the index.
        Expr::Binary(sum)
            if sum.attrs.is_empty()
                && matches!(sum.op, BinOp::Add(_))
                && simple_name(&sum.left)? == index
                && literal(&sum.right, ty)? == increment =>
        {
            Order::InGuard
        }
        e if simple_name(e)? == index => {
            if balance_first {
                Order::BalanceFirst
            } else {
                Order::IndexFirst
            }
        }
        _ => return None,
    };
    Some(Steps {
        increment,
        decrement: literal(&sub.right, ty)?,
        order,
        return_index: result == index,
    })
}

impl Steps {
    pub(super) fn audit(&self, name: &str, width: &str) -> String {
        let order = match self.order {
            Order::IndexFirst => "indexFirst",
            Order::BalanceFirst => "balanceFirst",
            Order::InGuard => "inGuard",
        };
        format!(
            "run_cmd Verificable.auditBalance `subject.{name} \"{width}\" {} {} .{order} {}",
            self.increment, self.decrement, self.return_index
        )
    }

    // A guard that checks the next index never continues at the bound.
    // Retain this fact to prove the guard itself safe at the maximum input.
    pub(super) fn proof(&self, name: &str, pre: &str, bound: &str) -> String {
        let (extra, init, facts) = if self.order == Order::InGuard {
            (
                format!(" ∧ (loopState.1.val = 0 ∨ loopState.1.val < {bound})"),
                "⟨Nat.zero_add _, Nat.zero_le _, Or.inl rfl⟩",
                "⟨loopTotal, loopBound, loopReachable⟩",
            )
        } else {
            (
                String::new(),
                "⟨Nat.zero_add _, Nat.zero_le _⟩",
                "⟨loopTotal, loopBound⟩",
            )
        };
        format!(
            r#"{pre}
  unfold _root_.subject.{name}_loop
  apply Aeneas.Std.loop_spec
    (fun loopState => loopState.1.val + loopState.2.val = {bound} ∧ loopState.1.val ≤ {bound}{extra})
    Nat.lt (fun loopState => {bound} - loopState.1.val) Nat.lt_wfRel.wf
  · exact {init}
  rintro ⟨loopIndex, loopBalance⟩ {facts}
  unfold _root_.subject.{name}_loop.body
  dsimp only [Aeneas.Std.PostCond.okAssertion, Aeneas.Std.PostCond.failAssertion,
    Aeneas.Std.PostCond.div, Std.Do.PostCond.noThrow, Std.Do.ExceptConds.false]"#
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{correspondence, input, proof};

    const F: &str = "#[hax_lib::ensures(|r| r == 0)]
        fn take(limit: u16) -> u16 {
            let mut pos = 0u16;
            let mut left = limit;
            while pos < limit { pos += 1; left -= 1; }
            left
        }";

    #[test]
    fn relates_the_actual_initial_values_guard_steps_order_and_result() {
        let input = input::parse(F).unwrap();
        let model = |source: &str| correspondence::script(source, &input, &[]).unwrap();
        let expected = model(F);
        assert!(expected.contains("Aeneas.Std.loop (fun (cursor, balance)"));
        assert!(expected.contains("Verificable.Source.add cursor"));
        assert!(expected.contains("Verificable.Source.sub balance"));
        assert!(expected.contains("ControlFlow.cont (t0, t1)"));
        assert!(expected.contains("ControlFlow.done balance"));
        for (from, to) in [
            ("0u16", "2u16"),
            ("left = limit", "left = 0u16"),
            ("pos < limit", "pos + 1 < limit"),
            ("pos += 1", "pos += 0"),
            ("left -= 1", "left -= 2"),
            ("pos += 1; left -= 1;", "left -= 1; pos += 1;"),
            ("left\n", "pos\n"),
            ("r == 0", "r == 1"),
        ] {
            let changed = F.replace(from, to);
            assert_ne!(model(&changed), expected, "{from}");
        }
    }

    #[test]
    fn uses_the_extracted_body_and_total_loop_rule() {
        let input = input::parse(F).unwrap();
        let template =
            "@[spec]\ntheorem take.spec.proof (limit : Std.U16) : take.spec limit := by sorry";
        let (script, audit) =
            proof::scripts_for(&input.targets, template, &[], &input.direct_calls).unwrap();
        for line in [
            "theorem take.spec.proof (limit : Std.U16) : take.spec limit := by",
            "apply Aeneas.Std.loop_spec",
            "loopState.1.val + loopState.2.val = «limit».val ∧ loopState.1.val ≤ «limit».val",
            "«limit».val - loopState.1.val) Nat.lt_wfRel.wf",
            "unfold _root_.subject.take_loop.body",
        ] {
            assert!(script.contains(line), "{script}");
        }
        assert!(
            audit.contains("Verificable.auditBalance `subject.take \"U16\" 1 1 .indexFirst false")
        );
        assert!(!audit.contains("Verificable.auditLeaf"));
    }
}
