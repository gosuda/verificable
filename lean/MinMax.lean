module
public import CoreModels
public import Hax
@[expose] public section

-- hax emits a method on the primitive Ord dictionary. The pinned core
-- model supplies cmp.min and cmp.max on that same dictionary. Prove their
-- behavior on all inputs, including the two distinct tie rules, before
-- specializing the missing names in the external model hook.
namespace Verificable.MinMax
open Aeneas.Std
open CoreModels.core

theorem umin {w} (x y : UScalar w) :
    cmp.min mkUOrd x y = if y < x then RustM.ok y else RustM.ok x := by
  simp only [cmp.min, mkUOrd, Aeneas.Std.bind_ok,
    UScalar.lt_equiv, ← Nat.compare_eq_gt]
  cases compare x.val y.val <;> simp

theorem umax {w} (x y : UScalar w) :
    cmp.max mkUOrd x y = if y < x then RustM.ok x else RustM.ok y := by
  simp only [cmp.max, mkUOrd, Aeneas.Std.bind_ok,
    UScalar.lt_equiv, ← Nat.compare_eq_gt]
  cases compare x.val y.val <;> simp

theorem imin {w} (x y : IScalar w) :
    cmp.min mkIOrd x y = if y < x then RustM.ok y else RustM.ok x := by
  simp only [cmp.min, mkIOrd, Aeneas.Std.bind_ok,
    IScalar.lt_equiv, ← Int.compare_eq_gt]
  cases compare x.val y.val <;> simp

theorem imax {w} (x y : IScalar w) :
    cmp.max mkIOrd x y = if y < x then RustM.ok x else RustM.ok y := by
  simp only [cmp.max, mkIOrd, Aeneas.Std.bind_ok,
    IScalar.lt_equiv, ← Int.compare_eq_gt]
  cases compare x.val y.val <;> simp

end Verificable.MinMax
