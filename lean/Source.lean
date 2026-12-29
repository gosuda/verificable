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

-- Different placements of a continuation around a conditional give the
-- same left-to-right evaluation, even when an arm panics or diverges.
theorem bind_if {α β : Type} (p : Prop) [Decidable p] (x y : RustM α) (k : α → RustM β) :
    Aeneas.Std.bind (if p then x else y) k =
      if p then Aeneas.Std.bind x k else Aeneas.Std.bind y k := by
  split <;> rfl

end Verificable.Source
