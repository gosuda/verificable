-- Prepended to a fresh Correspondence.lean. These are the operations used by
-- the independent Rust interpreter. Each law equates the entire computation,
-- including failure, to the operator used by the pinned extraction.
import Subject.Extraction
import Hax

open Aeneas.Std

namespace Verificable.Source

variable {w : UScalarTy}

def checked (w : UScalarTy) (n : Nat) : RustM (UScalar w) :=
  if h : n < 2 ^ w.numBits then .ok ⟨⟨n, h⟩⟩ else .fail .panic

def add (x y : UScalar w) := checked w (x.val + y.val)
def mul (x y : UScalar w) := checked w (x.val * y.val)
def complement (x : UScalar w) : UScalar w := ⟨~~~x.bv⟩

def sub (x y : UScalar w) : RustM (UScalar w) :=
  if x.val < y.val then .fail .panic else .ok ⟨BitVec.ofNat _ (x.val - y.val)⟩

def quotient (x y : UScalar w) : RustM (UScalar w) :=
  if y.val = 0 then .fail .panic else
    .ok ⟨⟨x.val / y.val, Nat.lt_of_le_of_lt (Nat.div_le_self _ _) x.hBounds⟩⟩

def remainder (x y : UScalar w) : RustM (UScalar w) :=
  if y.val = 0 then .fail .panic else
    .ok ⟨⟨x.val % y.val, Nat.lt_of_le_of_lt (Nat.mod_le _ _) x.hBounds⟩⟩

theorem checked_eq (w : UScalarTy) (n : Nat) : checked w n = UScalar.tryMk w n := by
  unfold checked UScalar.tryMk UScalar.tryMkOpt
  by_cases h : n < 2 ^ w.numBits <;> simp [h, UScalar.ofNatCore, RustM.ofOption]

theorem add_eq (x y : UScalar w) : add x y = x + y :=
  checked_eq w (x.val + y.val)

theorem mul_eq (x y : UScalar w) : mul x y = x * y :=
  checked_eq w (x.val * y.val)

theorem sub_eq (x y : UScalar w) : sub x y = x - y := rfl
theorem complement_eq (x : UScalar w) : complement x = ~~~x := rfl

theorem quotient_eq (x y : UScalar w) : quotient x y = x / y := by
  change quotient x y = UScalar.div x y
  simp only [quotient, UScalar.div, bne_iff_ne, ne_eq, ite_not, BitVec.toNat_eq,
    UScalar.val]
  have zero : (0 : BitVec w.numBits).toNat = 0 := by simp
  simp only [zero]
  split <;> rfl

theorem remainder_eq (x y : UScalar w) : remainder x y = x % y := by
  change remainder x y = UScalar.rem x y
  simp only [remainder, UScalar.rem, bne_iff_ne, ne_eq, ite_not]
  split <;> rfl

-- Signatures in the scalar fragment are unsigned or Boolean. A local
-- expression consisting of literals can nevertheless use a signed suffix
-- or default to i32. Rust division truncates toward zero. Both division
-- and remainder panic on MIN with -1 as well as on a zero divisor.
namespace Signed

variable {w : IScalarTy}

def checked (w : IScalarTy) (n : Int) : RustM (IScalar w) :=
  if h : -2^(w.numBits - 1) ≤ n ∧ n < 2^(w.numBits - 1) then
    .ok (IScalar.ofIntCore n h)
  else .fail .panic

def add (x y : IScalar w) := checked w (x.val + y.val)
def sub (x y : IScalar w) := checked w (x.val - y.val)
def mul (x y : IScalar w) := checked w (x.val * y.val)
def complement (x : IScalar w) : IScalar w := ⟨~~~x.bv⟩

def divide (f : Int → Int → Int) (x y : IScalar w) : RustM (IScalar w) :=
  if y.val = 0 then .fail .panic else
    if x.val = IScalar.min w ∧ y.val = -1 then .fail .panic else
      .ok ⟨BitVec.ofInt w.numBits (f x.val y.val)⟩

def quotient (x y : IScalar w) := divide Int.tdiv x y
def remainder (x y : IScalar w) := divide Int.tmod x y

theorem checked_eq (w : IScalarTy) (n : Int) : checked w n = IScalar.tryMk w n := by
  simp only [checked, IScalar.tryMk, IScalar.tryMkOpt, IScalar.check_bounds_eq_inBounds,
    IScalar.inBounds]
  split <;> rfl

theorem add_eq (x y : IScalar w) : add x y = x + y := checked_eq w _
theorem sub_eq (x y : IScalar w) : sub x y = x - y := checked_eq w _
theorem mul_eq (x y : IScalar w) : mul x y = x * y := checked_eq w _
theorem complement_eq (x : IScalar w) : complement x = ~~~x := rfl

theorem quotient_eq (x y : IScalar w) : quotient x y = x / y := by
  change quotient x y = IScalar.div x y
  have h : BitVec.ofInt w.numBits (x.val.tdiv y.val) = x.bv.sdiv y.bv := by
    apply BitVec.eq_of_toInt_eq
    rw [BitVec.toInt_ofInt, BitVec.toInt_sdiv]
    rfl
  simp only [quotient, divide, IScalar.div, bne_iff_ne, ne_eq, ite_not,
    Bool.and_eq_true, decide_eq_true_eq, h]

theorem remainder_eq (x y : IScalar w) : remainder x y = x % y := by
  change remainder x y = IScalar.rem x y
  have h : BitVec.ofInt w.numBits (x.val.tmod y.val) = x.bv.srem y.bv := by
    rw [IScalar.val, IScalar.val, ← BitVec.toInt_srem, BitVec.ofInt_toInt]
  simp only [remainder, divide, IScalar.rem, bne_iff_ne, ne_eq, ite_not,
    Bool.and_eq_true, decide_eq_true_eq, h]

end Signed

-- Aeneas lifts an intermediate pure value such as the first ! in !!x.
-- Only this constructor is pure. A bind of a checked operation still
-- propagates its failure, even if its result is discarded.
theorem lift_eq {α : Type} (x : α) : Aeneas.Std.lift x = RustM.ok x := rfl

-- Different placements of a continuation around a conditional give the
-- same left-to-right evaluation, even when an arm panics or diverges.
theorem bind_if {α β : Type} (p : Prop) [Decidable p] (x y : RustM α) (k : α → RustM β) :
    Aeneas.Std.bind (if p then x else y) k =
      if p then Aeneas.Std.bind x k else Aeneas.Std.bind y k := by
  split <;> rfl

end Verificable.Source

namespace Verificable.Source
-- Aeneas may coerce the two Booleans to propositions before comparing
-- them. Convert the result back to equality of the original truth values.
theorem prop_equality (p q : Prop) [Decidable p] [Decidable q] [Decidable (p = q)] :
    decide (p = q) = decide (decide p = decide q) := by
  by_cases hp : p <;> by_cases hq : q <;> simp [hp, hq]

-- Boolean equalities are sometimes extracted as nested conditionals.
-- Move successful branches under ok before proving the resulting Boolean
-- proposition. This rule cannot discard a failure from either branch.
theorem ok_if (p : Prop) [Decidable p] (x y : Bool) :
    (if p then RustM.ok x else RustM.ok y) = RustM.ok (if p then x else y) := by
  split <;> rfl

theorem decide_bool_true (x y : Bool) :
    decide (x = y) = true ↔ (x = true ↔ y = true) := by
  cases x <;> cases y <;> decide

-- The extractor may reuse a checked result (for example x + 1 in both
-- arms of a short-circuit expression). Keep its equation in the continuation
-- only. Failure and divergence must still be equal before we get there.
theorem same_bind {α β : Type} {m : RustM α} {f g : α → RustM β}
    (h : ∀ x, m = .ok x → f x = g x) :
    Aeneas.Std.bind m f = Aeneas.Std.bind m g := by
  cases m with
  | ret x => simpa only [Aeneas.Std.bind_ok] using h x rfl
  | vis i k =>
    cases i
    simp only [Aeneas.Std.bind_vis]
    apply congrArg
    funext arg
    exact arg.elim
  | div => simp only [Aeneas.Std.bind_div]

theorem same_branch {α : Type} {p : Prop} [Decidable p] {a b x y : RustM α}
    (h₁ : a = x) (h₂ : b = y) :
    (if p then a else b) = (if p then x else y) := by
  rw [h₁, h₂]

-- A checked addition in a guard can supply the next index too. Compare
-- the full step on every state before using same_bind to justify reuse.
theorem same_loop {α β : Type} {f g : α → RustM (ControlFlow α β)} {init : α}
    (h : ∀ state, f state = g state) :
    Aeneas.Std.loop f init = Aeneas.Std.loop g init := by
  rw [funext h]

open Lean Elab Tactic

elab "relate_source " label:str " [" decls:ident,* "]" : tactic => do
  let names := decls.getElems
  evalTactic (← `(tactic| simp only [$[$names:ident],*, add_eq, sub_eq, mul_eq,
    quotient_eq, remainder_eq, Signed.add_eq, Signed.sub_eq, Signed.mul_eq,
    Signed.quotient_eq, Signed.remainder_eq, complement_eq, Signed.complement_eq, lift_eq,
    Aeneas.Std.bind_tc_eq, Aeneas.Std.bind_assoc,
    Aeneas.Std.bind_ok, Aeneas.Std.bind_pure, bind_if, Aeneas.Std.uncurry_apply_pair,
    prop_equality, decide_eq_true_eq, Bool.decide_coe, decide_not, Bool.not_true, Bool.not_false,
    Bool.false_eq_true, eq_self, ite_true, ite_false]))
  -- A Boolean equality may be extracted as a nest of conditionals.
  -- Prove this on the two actual terms, never normalize the source copy.
  unless (← getUnsolvedGoals).isEmpty do
    evalTactic (← `(tactic| try grind only))
  unless (← getUnsolvedGoals).isEmpty do
    evalTactic (← `(tactic| try
      try simp only [Bool.not_eq_true', decide_eq_false_iff_not, ite_not]
      repeat' first
        | apply same_bind
          intro arg result
          try simp only [result, Aeneas.Std.bind_ok]
        | apply same_loop
          intro state
        | apply same_branch
      all_goals try simp only [ok_if]
      all_goals
        first
        | rfl
        | apply congrArg RustM.ok
          apply Bool.eq_iff_iff.mpr
          simp only [Bool.ite_eq_true_distrib, decide_bool_true, decide_eq_true_eq,
            Bool.not_eq_true, Bool.false_eq_true, eq_self]
          grind only))
  unless (← getUnsolvedGoals).isEmpty do
    throwError "VERIFICABLE MISMATCH {label.getString}\n{← getMainGoal}"
  IO.println s!"VERIFICABLE RELATED {label.getString}"

end Verificable.Source
