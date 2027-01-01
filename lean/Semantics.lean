-- Appended to Source.lean in the correspondence module.
namespace Verificable.Semantics

open Aeneas.Std
set_option autoImplicit false

-- Carry the range check in the term itself. The numeral notation can reuse a
-- proof of the same bound from Source and link the two definitions by name.
abbrev literal (w : UScalarTy) (n : Nat) (h : decide (n < 2 ^ w.numBits) = true) : UScalar w :=
  ⟨⟨n, of_decide_eq_true h⟩⟩

/-- Strict binary operators, indexed by operand and result type. -/
inductive Bin (w : UScalarTy) : Type → Type → Type where
  | add : Bin w (UScalar w) (UScalar w)
  | sub : Bin w (UScalar w) (UScalar w)
  | mul : Bin w (UScalar w) (UScalar w)
  | div : Bin w (UScalar w) (UScalar w)
  | rem : Bin w (UScalar w) (UScalar w)
  | eq : Bin w (UScalar w) Bool
  | ne : Bin w (UScalar w) Bool
  | lt : Bin w (UScalar w) Bool
  | le : Bin w (UScalar w) Bool
  | gt : Bin w (UScalar w) Bool
  | ge : Bin w (UScalar w) Bool
  | beq : Bin w Bool Bool
  | bne : Bin w Bool Bool
  | blt : Bin w Bool Bool
  | ble : Bin w Bool Bool
  | bgt : Bin w Bool Bool
  | bge : Bin w Bool Bool

/-- One width per function. A leaf holds a typed literal or the value of a
    Rust binder. Quantifying over those binders covers every substitution. -/
inductive Expr (w : UScalarTy) : Type → Type 1 where
  | uint : UScalar w → Expr w (UScalar w)
  | bool : Bool → Expr w Bool
  | bin {α β : Type} : Bin w α β → Expr w α → Expr w α → Expr w β
  | not : Expr w Bool → Expr w Bool
  | complement : Expr w (UScalar w) → Expr w (UScalar w)
  | ite {α : Type} : Expr w Bool → Expr w α → Expr w α → Expr w α
  | and : Expr w Bool → Expr w Bool → Expr w Bool
  | or : Expr w Bool → Expr w Bool → Expr w Bool

inductive Outcome (α : Type) where
  | ok : α → Outcome α
  | panic : Outcome α
  deriving Repr, DecidableEq

variable {w : UScalarTy} {α β : Type}

/-- A natural bounded by an operand fits without truncation. -/
def ofLe (x : UScalar w) (n : Nat) (h : n ≤ x.val) : UScalar w :=
  ⟨⟨n, Nat.lt_of_le_of_lt h x.hBounds⟩⟩

def complement (x : UScalar w) : UScalar w :=
  ⟨⟨2 ^ w.numBits - 1 - x.val, Nat.lt_of_le_of_lt (Nat.sub_le ..)
    (Nat.sub_lt (Nat.two_pow_pos _) (by decide))⟩⟩

/-- Primitive rules on natural numbers and Booleans. Overflow, underflow
    and zero divisors have explicit panic rules. -/
inductive Computes {w : UScalarTy} :
    {α β : Type} → Bin w α β → α → α → Outcome β → Prop where
  | add {x y : UScalar w} (h : x.val + y.val < 2 ^ w.numBits) :
      Computes .add x y (.ok ⟨⟨x.val + y.val, h⟩⟩)
  | addOverflow {x y : UScalar w} : 2 ^ w.numBits ≤ x.val + y.val → Computes .add x y .panic
  | sub {x y : UScalar w} : y.val ≤ x.val →
      Computes .sub x y (.ok (ofLe x (x.val - y.val) (Nat.sub_le ..)))
  | underflow {x y : UScalar w} : x.val < y.val → Computes .sub x y .panic
  | mul {x y : UScalar w} (h : x.val * y.val < 2 ^ w.numBits) :
      Computes .mul x y (.ok ⟨⟨x.val * y.val, h⟩⟩)
  | mulOverflow {x y : UScalar w} : 2 ^ w.numBits ≤ x.val * y.val → Computes .mul x y .panic
  | div {x y : UScalar w} : y.val ≠ 0 →
      Computes .div x y (.ok (ofLe x (x.val / y.val) (Nat.div_le_self ..)))
  | divZero {x y : UScalar w} : y.val = 0 → Computes .div x y .panic
  | rem {x y : UScalar w} : y.val ≠ 0 →
      Computes .rem x y (.ok (ofLe x (x.val % y.val) (Nat.mod_le ..)))
  | remZero {x y : UScalar w} : y.val = 0 → Computes .rem x y .panic
  | eq {x y : UScalar w} : Computes .eq x y (.ok (decide (x.val = y.val)))
  | ne {x y : UScalar w} : Computes .ne x y (.ok (decide (x.val ≠ y.val)))
  | lt {x y : UScalar w} : Computes .lt x y (.ok (decide (x.val < y.val)))
  | le {x y : UScalar w} : Computes .le x y (.ok (decide (x.val ≤ y.val)))
  | gt {x y : UScalar w} : Computes .gt x y (.ok (decide (x.val > y.val)))
  | ge {x y : UScalar w} : Computes .ge x y (.ok (decide (x.val ≥ y.val)))
  | beq {x y : Bool} : Computes .beq x y (.ok (decide (x = y)))
  | bne {x y : Bool} : Computes .bne x y (.ok (decide (x ≠ y)))
  -- Rust orders false before true. Both operands are already values.
  | blt {x y : Bool} : Computes .blt x y (.ok (!x && y))
  | ble {x y : Bool} : Computes .ble x y (.ok (!x || y))
  | bgt {x y : Bool} : Computes .bgt x y (.ok (x && !y))
  | bge {x y : Bool} : Computes .bge x y (.ok (x || !y))

/-- Left-to-right evaluation. A right operand needs a successful left
    operand. A branch or short-circuit rule only needs the selected arm. -/
inductive Eval {w : UScalarTy} : {α : Type} → Expr w α → Outcome α → Prop where
  | uint (x : UScalar w) : Eval (.uint x) (.ok x)
  | bool (b : Bool) : Eval (.bool b) (.ok b)
  | left {α β : Type} {op : Bin w α β} {a b : Expr w α} :
      Eval a .panic → Eval (.bin op a b) .panic
  | right {α β : Type} {op : Bin w α β} {a b : Expr w α} {x : α} :
      Eval a (.ok x) → Eval b .panic → Eval (.bin op a b) .panic
  | bin {α β : Type} {op : Bin w α β} {a b : Expr w α} {x y : α} {o : Outcome β} :
      Eval a (.ok x) → Eval b (.ok y) → Computes op x y o → Eval (.bin op a b) o
  | notPanic {a : Expr w Bool} : Eval a .panic → Eval (.not a) .panic
  | not {a : Expr w Bool} {b : Bool} : Eval a (.ok b) → Eval (.not a) (.ok (!b))
  | complementPanic {a : Expr w (UScalar w)} : Eval a .panic → Eval (.complement a) .panic
  | complement {a : Expr w (UScalar w)} {x : UScalar w} :
      Eval a (.ok x) → Eval (.complement a) (.ok (complement x))
  | ifPanic {α : Type} {c : Expr w Bool} {t f : Expr w α} :
      Eval c .panic → Eval (.ite c t f) .panic
  | ifTrue {α : Type} {c : Expr w Bool} {t f : Expr w α} {o : Outcome α} :
      Eval c (.ok true) → Eval t o → Eval (.ite c t f) o
  | ifFalse {α : Type} {c : Expr w Bool} {t f : Expr w α} {o : Outcome α} :
      Eval c (.ok false) → Eval f o → Eval (.ite c t f) o
  | andPanic {a b : Expr w Bool} : Eval a .panic → Eval (.and a b) .panic
  | andFalse {a b : Expr w Bool} : Eval a (.ok false) → Eval (.and a b) (.ok false)
  | andTrue {a b : Expr w Bool} {o : Outcome Bool} :
      Eval a (.ok true) → Eval b o → Eval (.and a b) o
  | orPanic {a b : Expr w Bool} : Eval a .panic → Eval (.or a b) .panic
  | orTrue {a b : Expr w Bool} : Eval a (.ok true) → Eval (.or a b) (.ok true)
  | orFalse {a b : Expr w Bool} {o : Outcome Bool} :
      Eval a (.ok false) → Eval b o → Eval (.or a b) o

def Outcome.bind (o : Outcome α) (k : α → Outcome β) : Outcome β :=
  match o with
  | .ok x => k x
  | .panic => .panic

def checked (w : UScalarTy) (n : Nat) : Outcome (UScalar w) :=
  if h : n < 2 ^ w.numBits then .ok ⟨⟨n, h⟩⟩ else .panic

def Bin.exec : {α β : Type} → Bin w α β → α → α → Outcome β
  | _, _, .add, x, y => checked w (x.val + y.val)
  | _, _, .sub, x, y =>
    if x.val < y.val then .panic else .ok (ofLe x (x.val - y.val) (Nat.sub_le ..))
  | _, _, .mul, x, y => checked w (x.val * y.val)
  | _, _, .div, x, y =>
    if y.val = 0 then .panic else .ok (ofLe x (x.val / y.val) (Nat.div_le_self ..))
  | _, _, .rem, x, y =>
    if y.val = 0 then .panic else .ok (ofLe x (x.val % y.val) (Nat.mod_le ..))
  | _, _, .eq, x, y => .ok (decide (x.val = y.val))
  | _, _, .ne, x, y => .ok (decide (x.val ≠ y.val))
  | _, _, .lt, x, y => .ok (decide (x.val < y.val))
  | _, _, .le, x, y => .ok (decide (x.val ≤ y.val))
  | _, _, .gt, x, y => .ok (decide (x.val > y.val))
  | _, _, .ge, x, y => .ok (decide (x.val ≥ y.val))
  | _, _, .beq, x, y => .ok (decide (x = y))
  | _, _, .bne, x, y => .ok (decide (x ≠ y))
  | _, _, .blt, x, y => .ok (!x && y)
  | _, _, .ble, x, y => .ok (!x || y)
  | _, _, .bgt, x, y => .ok (x && !y)
  | _, _, .bge, x, y => .ok (x || !y)

def exec : {α : Type} → Expr w α → Outcome α
  | _, .uint x => .ok x
  | _, .bool b => .ok b
  | _, .bin op a b => (exec a).bind fun x => (exec b).bind fun y => op.exec x y
  | _, .not a => (exec a).bind fun b => .ok (!b)
  | _, .complement a => (exec a).bind fun x => .ok (complement x)
  | _, .ite c t f => (exec c).bind fun b => if b then exec t else exec f
  | _, .and a b => (exec a).bind fun x => if x then exec b else .ok false
  | _, .or a b => (exec a).bind fun x => if x then .ok true else exec b

theorem computes_exec (op : Bin w α β) (x y : α) : Computes op x y (op.exec x y) := by
  cases op <;> simp only [Bin.exec, checked]
  case add =>
    split
    · exact .add ‹_›
    · exact .addOverflow (Nat.le_of_not_lt ‹_›)
  case sub =>
    split
    · exact .underflow ‹_›
    · exact .sub (Nat.le_of_not_lt ‹_›)
  case mul =>
    split
    · exact .mul ‹_›
    · exact .mulOverflow (Nat.le_of_not_lt ‹_›)
  case div =>
    split
    · exact .divZero ‹_›
    · exact .div ‹_›
  case rem =>
    split
    · exact .remZero ‹_›
    · exact .rem ‹_›
  all_goals constructor

theorem Computes.exec_eq {op : Bin w α β} {x y : α} {o : Outcome β}
    (h : Computes op x y o) : op.exec x y = o := by
  cases h with
  | add h | mul h => rw [Bin.exec, checked, dite_eq_left h]
  | addOverflow h | mulOverflow h => rw [Bin.exec, checked, dite_eq_right (Nat.not_lt.mpr h)]
  | sub h => rw [Bin.exec, ite_eq_right (Nat.not_lt.mpr h)]
  | underflow h | divZero h | remZero h => rw [Bin.exec, ite_eq_left h]
  | div h | rem h => rw [Bin.exec, ite_eq_right h]
  | _ => rfl

theorem eval_exec (e : Expr w α) : Eval e (exec e) := by
  induction e with
  | uint x => exact .uint x
  | bool b => exact .bool b
  | bin op a b ha hb =>
    rw [exec]
    cases h : exec a with
    | panic => exact .left (h ▸ ha)
    | ok x =>
      cases k : exec b with
      | panic => exact .right (h ▸ ha) (k ▸ hb)
      | ok y => exact .bin (h ▸ ha) (k ▸ hb) (computes_exec op x y)
  | not a ha =>
    rw [exec]
    cases h : exec a with
    | panic => exact .notPanic (h ▸ ha)
    | ok _ => exact .not (h ▸ ha)
  | complement a ha =>
    rw [exec]
    cases h : exec a with
    | panic => exact .complementPanic (h ▸ ha)
    | ok _ => exact .complement (h ▸ ha)
  | ite c t f hc ht hf =>
    rw [exec]
    cases h : exec c with
    | panic => exact .ifPanic (h ▸ hc)
    | ok b =>
      cases b
      · exact .ifFalse (h ▸ hc) hf
      · exact .ifTrue (h ▸ hc) ht
  | and a b ha hb =>
    rw [exec]
    cases h : exec a with
    | panic => exact .andPanic (h ▸ ha)
    | ok x =>
      cases x
      · exact .andFalse (h ▸ ha)
      · exact .andTrue (h ▸ ha) hb
  | or a b ha hb =>
    rw [exec]
    cases h : exec a with
    | panic => exact .orPanic (h ▸ ha)
    | ok x =>
      cases x
      · exact .orFalse (h ▸ ha) hb
      · exact .orTrue (h ▸ ha)

theorem Eval.exec_eq {e : Expr w α} {o : Outcome α} (h : Eval e o) : exec e = o := by
  induction h <;>
    simp only [exec, *, Outcome.bind, Bool.false_eq_true, eq_self, ite_true, ite_false]
  exact Computes.exec_eq ‹_›

theorem eval_iff_exec (e : Expr w α) (o : Outcome α) : Eval e o ↔ exec e = o :=
  ⟨Eval.exec_eq, fun h => h ▸ eval_exec e⟩

theorem eval_total (e : Expr w α) : ∃ o, Eval e o := ⟨_, eval_exec e⟩

theorem eval_deterministic {e : Expr w α} {o₁ o₂ : Outcome α}
    (h₁ : Eval e o₁) (h₂ : Eval e o₂) : o₁ = o₂ :=
  h₁.exec_eq.symm.trans h₂.exec_eq

-- Bridge to the computations used by the source correspondence check.
def Bin.compile : {α β : Type} → Bin w α β → α → α → RustM β
  | _, _, .add, x, y => Source.add x y
  | _, _, .sub, x, y => Source.sub x y
  | _, _, .mul, x, y => Source.mul x y
  | _, _, .div, x, y => Source.quotient x y
  | _, _, .rem, x, y => Source.remainder x y
  | _, _, .eq, x, y => .ok (decide (x = y))
  | _, _, .ne, x, y => .ok (x != y)
  | _, _, .lt, x, y => .ok (decide (x < y))
  | _, _, .le, x, y => .ok (decide (x ≤ y))
  | _, _, .gt, x, y => .ok (decide (x > y))
  | _, _, .ge, x, y => .ok (decide (x ≥ y))
  | _, _, .beq, x, y => .ok (decide (x = y))
  | _, _, .bne, x, y => .ok (x != y)
  | _, _, .blt, x, y => .ok (decide (x < y))
  | _, _, .ble, x, y => .ok (decide (x ≤ y))
  | _, _, .bgt, x, y => .ok (decide (x > y))
  | _, _, .bge, x, y => .ok (decide (x ≥ y))

def compile : {α : Type} → Expr w α → RustM α
  | _, .uint x => .ok x
  | _, .bool b => .ok b
  | _, .bin op a b =>
    Aeneas.Std.bind (compile a) fun x => Aeneas.Std.bind (compile b) fun y => op.compile x y
  | _, .not a => Aeneas.Std.bind (compile a) fun b => .ok (!b)
  | _, .complement a => Aeneas.Std.bind (compile a) fun x => .ok (Source.complement x)
  | _, .ite c t f => Aeneas.Std.bind (compile c) fun b => if b then compile t else compile f
  | _, .and a b => Aeneas.Std.bind (compile a) fun x => if x then compile b else .ok false
  | _, .or a b => Aeneas.Std.bind (compile a) fun x => if x then .ok true else compile b

def Outcome.toRustM : Outcome α → RustM α
  | .ok x => .ok x
  | .panic => .fail .panic

theorem Outcome.toRustM_injective : Function.Injective (Outcome.toRustM (α := α)) := by
  intro a b h
  cases a <;> cases b <;> simp_all [Outcome.toRustM]

theorem Computes.compile_eq {op : Bin w α β} {x y : α} {o : Outcome β}
    (h : Computes op x y o) : op.compile x y = o.toRustM := by
  cases h with
  | add h | mul h =>
    simp only [Bin.compile, Source.add, Source.mul, Source.checked, dite_eq_left h, Outcome.toRustM]
  | addOverflow h | mulOverflow h =>
    simp only [Bin.compile, Source.add, Source.mul, Source.checked,
      dite_eq_right (Nat.not_lt.mpr h), Outcome.toRustM]
  | @sub x y h =>
    rw [Bin.compile, Source.sub, ite_eq_right (Nat.not_lt.mpr h), Outcome.toRustM]
    apply congrArg RustM.ok
    apply UScalar.eq_of_val_eq
    exact Nat.mod_eq_of_lt (Nat.lt_of_le_of_lt (Nat.sub_le x.val y.val) x.hBounds)
  | underflow h => rw [Bin.compile, Source.sub, ite_eq_left h, Outcome.toRustM]
  | div h => rw [Bin.compile, Source.quotient, ite_eq_right h, Outcome.toRustM, ofLe]
  | divZero h => rw [Bin.compile, Source.quotient, ite_eq_left h, Outcome.toRustM]
  | rem h => rw [Bin.compile, Source.remainder, ite_eq_right h, Outcome.toRustM, ofLe]
  | remZero h => rw [Bin.compile, Source.remainder, ite_eq_left h, Outcome.toRustM]
  | eq => simp [Bin.compile, Outcome.toRustM, UScalar.eq_equiv]
  | ne | bne =>
    rw [Bin.compile, Outcome.toRustM]
    apply congrArg RustM.ok
    apply Bool.eq_iff_iff.mpr
    simp
  | @blt x y | @ble x y | @bgt x y | @bge x y =>
    cases x <;> cases y <;> rfl
  | _ => rfl

theorem complement_eq (x : UScalar w) : Source.complement x = complement x := by
  apply UScalar.eq_of_val_eq
  exact BitVec.toNat_not

theorem Eval.compile_eq {e : Expr w α} {o : Outcome α} (h : Eval e o) :
    compile e = o.toRustM := by
  induction h <;> simp only [compile, *, Outcome.toRustM, Aeneas.Std.bind_ok, Aeneas.Std.bind_fail,
    complement_eq, Bool.false_eq_true, eq_self, ite_true, ite_false]
  exact Computes.compile_eq ‹_›

theorem compile_eq_exec (e : Expr w α) : compile e = (exec e).toRustM :=
  (eval_exec e).compile_eq

theorem eval_iff_compile (e : Expr w α) (o : Outcome α) : Eval e o ↔ compile e = o.toRustM := by
  rw [eval_iff_exec, compile_eq_exec, Outcome.toRustM_injective.eq_iff]

theorem eval_ok_iff (e : Expr w α) (x : α) : Eval e (.ok x) ↔ compile e = .ok x :=
  eval_iff_compile e (.ok x)

theorem eval_panic_iff (e : Expr w α) : Eval e .panic ↔ compile e = .fail .panic :=
  eval_iff_compile e .panic

/-- No other failure or divergence is possible in this fragment. -/
theorem compile_total (e : Expr w α) : (∃ x, compile e = .ok x) ∨ compile e = .fail .panic := by
  obtain ⟨o, h⟩ := eval_total e
  cases o with
  | ok x => exact .inl ⟨x, h.compile_eq⟩
  | panic => exact .inr h.compile_eq

/-- Apply a verified contract to the original expressions at this substitution.
    The same result is used in both the body and the postcondition. -/
theorem transfer (pre : Expr w Bool) (body : Expr w α) (post : α → Expr w Bool)
    (h : compile pre = .ok true → ∃ r, compile body = .ok r ∧ compile (post r) = .ok true) :
    Eval pre (.ok true) → ∃ r, Eval body (.ok r) ∧ Eval (post r) (.ok true) := by
  simpa only [eval_ok_iff] using h

end Verificable.Semantics
