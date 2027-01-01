-- Appended to Check after the audited Source.*.correct declarations.
namespace Verificable

open Lean Elab.Command

private def semanticTheorem (n : Name) : CommandElabM TheoremVal := do
  let some (.thmInfo thm) := (← getEnv).checked.get.find? n
    | throwError "missing semantics theorem {n}"
  for ax in ← collectAxioms n do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      throwError "unapproved axiom {ax} in {n}"
  return thm

run_cmd do
  for n in #[`Verificable.Semantics.eval_total, `Verificable.Semantics.eval_deterministic,
      `Verificable.Semantics.eval_iff_exec, `Verificable.Semantics.compile_eq_exec,
      `Verificable.Semantics.eval_iff_compile, `Verificable.Semantics.eval_ok_iff,
      `Verificable.Semantics.eval_panic_iff, `Verificable.Semantics.transfer] do
    let _ ← semanticTheorem n

-- Compare applications syntactically. Reduction could hide a missing,
-- repeated or permuted argument of a constant function.
private def isEvaluation (e ast out : Expr) : Bool :=
  e.isAppOfArity `Verificable.Semantics.Eval 4 && e.getArg! 2 == ast && e.appArg! == out

private def okValue (e v : Expr) : Bool :=
  e.isAppOfArity `Verificable.Semantics.Outcome.ok 2 && e.appArg! == v

private def evalOk (e ast v : Expr) : Bool :=
  e.isApp && isEvaluation e ast e.appArg! && okValue e.appArg! v

-- A reference to an unrelated helper could indirectly read the extracted
-- function. Admit only constructors of the two syntax families, their scalar
-- types and the closed literals emitted by the second reader.
private def semanticConstant (n : Name) : CommandElabM Bool := do
  if #[``Bool, ``true, ``false, ``Nat, ``OfNat.ofNat, ``instOfNatNat,
       `Aeneas.Std.U8, `Aeneas.Std.U16, `Aeneas.Std.U32, `Aeneas.Std.U64,
       `Aeneas.Std.UScalar, `Aeneas.Std.UScalarTy.U8, `Aeneas.Std.UScalarTy.U16,
       `Aeneas.Std.UScalarTy.U32, `Aeneas.Std.UScalarTy.U64,
       `Verificable.Semantics.Expr, `Verificable.Semantics.literal].contains n then
    return true
  let some (.ctorInfo c) := (← getEnv).checked.get.find? n | return false
  return c.induct == `Verificable.Semantics.Expr || c.induct == `Verificable.Semantics.Bin

def auditSemantics (fn : Name) (arity : Nat) (hasPre : Bool) : CommandElabM Unit := do
  let .str ns label := fn | throwError "invalid subject {fn}"
  let root := Name.str `Verificable.Semantics.Subjects label
  let source := Name.str `Verificable.Source label
  let kernel := (← getEnv).checked.get
  let mut parts := #[(fn, "body", arity), (fn ++ `post, "post", arity + 1)]
  if hasPre then parts := parts.push (fn ++ `pre, "pre", arity)
  for (subject, part, count) in parts do
    let ast := Name.str root part
    let some (.defnInfo d) := kernel.find? ast | throwError "missing expression {ast}"
    unless d.levelParams.isEmpty && d.safety == .safe && d.type.getForallArity == count &&
        d.type.getForallBody.isAppOfArity `Verificable.Semantics.Expr 2 do
      throwError "unexpected expression type {ast}"
    for dep in d.value.getUsedConstants do
      if ns.isPrefixOf dep || (`Verificable.Source).isPrefixOf dep then
        throwError "non-independent expression {ast} refers to {dep}"
      if (`Verificable.Semantics.Subjects).isPrefixOf dep then
        -- Lean can share an auxiliary proof of a numeral's range between
        -- expressions. It must prove a closed computation reduces to true.
        let thm ← semanticTheorem dep
        let_expr Eq _ lhs rhs := thm.type | throwError "unexpected proof {dep}"
        unless lhs.isAppOfArity ``Decidable.decide 2 && (lhs == rhs || rhs.isConstOf ``true) do
          throwError "unexpected literal check {dep}"
        for ref in thm.type.getUsedConstants do
          if ns.isPrefixOf ref || (`Verificable).isPrefixOf ref then
            throwError "non-independent literal check {dep}"
      else
        unless ← semanticConstant dep do
          throwError "unexpected expression dependency {dep} in {ast}"

    let eq ← semanticTheorem (Name.str root (part ++ "_compile"))
    let xs := (Array.range count).reverse.map mkBVar
    let expected := mkAppN (mkConst ast) xs
    let statement := eq.type.getForallBody
    unless eq.type.getForallArity == count && statement.isAppOfArity ``Eq 3 &&
        (statement.getArg! 1).isAppOfArity `Verificable.Semantics.compile 3 &&
        (statement.getArg! 1).appArg! == expected &&
        statement.appArg! == mkAppN (mkConst (Name.str source part)) xs do
      throwError "wrong expression compilation for {ast}"

    let iff ← semanticTheorem (Name.str root (part ++ "_iff"))
    let_expr Iff lhs rhs := iff.type.getForallBody | throwError "missing equivalence for {ast}"
    let args := xs.map fun x => x.liftLooseBVars 0 1
    unless iff.type.getForallArity == count + 1 &&
        isEvaluation lhs (mkAppN (mkConst ast) args) (mkBVar 0) &&
        rhs.isAppOfArity ``Eq 3 && rhs.getArg! 1 == mkAppN (mkConst subject) args &&
        rhs.appArg!.isAppOfArity `Verificable.Semantics.Outcome.toRustM 2 &&
        rhs.appArg!.appArg! == mkBVar 0 do
      throwError "wrong outcome equivalence for {ast}"

  let thm ← semanticTheorem (root ++ `correct)
  let mut contract := thm.type
  for _ in [:arity] do
    let .forallE _ _ rest .default := contract | throwError "missing argument for {fn}"
    contract := rest
  let xs := (Array.range arity).reverse.map mkBVar
  if hasPre then
    let .forallE _ guard rest .default := contract | throwError "missing guard for {fn}"
    unless evalOk guard (mkAppN (mkConst (root ++ `pre)) xs) (mkConst ``true) &&
        !rest.hasLooseBVar 0 do throwError "wrong guard for {fn}"
    contract := rest.lowerLooseBVars 1 1
  let_expr Exists _ witness := contract | throwError "missing witness for {fn}"
  let .lam _ _ pair .default := witness | throwError "invalid result binder for {fn}"
  let_expr And body post := pair | throwError "missing contract conjunct for {fn}"
  let args := xs.map fun x => x.liftLooseBVars 0 1
  let result := mkBVar 0
  unless evalOk body (mkAppN (mkConst (root ++ `body)) args) result &&
      evalOk post (mkAppN (mkConst (root ++ `post)) (args.push result)) (mkConst ``true) do
    throwError "wrong semantics contract for {fn}"
  IO.println s!"VERIFICABLE SEMANTICS {fn}"

end Verificable
