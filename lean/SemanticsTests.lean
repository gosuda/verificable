-- Prepend "import Check" in the verified workspace for cases/packet.rs.
-- The packet examples use the actual audited source theorems.
namespace Verificable.Semantics.PacketTests

open Aeneas.Std
set_option autoImplicit false

def increment (x : U8) : Expr .U8 U8 :=
  .bin .add (.uint x) (.uint 1#u8)

def increment.pre (x : U8) : Expr .U8 Bool :=
  .bin .lt (.uint x) (.uint 255#u8)

def increment.post (x r : U8) : Expr .U8 Bool :=
  .and (.bin .gt (.uint r) (.uint x)) (.bin .eq (.uint r) (increment x))

def validLength (x : U32) : Expr .U32 Bool :=
  .and (.bin .ne (.uint x) (.uint 0#u32)) (.bin .lt (.uint x) (.uint 4097#u32))

def validLength.post (x : U32) (r : Bool) : Expr .U32 Bool :=
  .bin .beq (.bool r)
    (.and (.bin .ge (.uint x) (.uint 1#u32)) (.bin .le (.uint x) (.uint 4096#u32)))

theorem increment_eq (x : U8) : compile (increment x) = Source.increment.body x := by
  simp only [increment, compile, Bin.compile, Source.increment.body,
    Aeneas.Std.bind_ok, Aeneas.Std.bind_pure]

theorem increment_pre_eq (x : U8) : compile (increment.pre x) = Source.increment.pre x := by
  simp only [increment.pre, compile, Bin.compile, Source.increment.pre, Aeneas.Std.bind_ok]

theorem increment_post_eq (x r : U8) :
    compile (increment.post x r) = Source.increment.post x r := by
  simp only [increment.post, increment, compile, Bin.compile, Source.increment.post,
    Aeneas.Std.bind_ok, Aeneas.Std.bind_pure]

theorem validLength_eq (x : U32) : compile (validLength x) = Source.valid_length.body x := by
  simp only [validLength, compile, Bin.compile, Source.valid_length.body,
    Aeneas.Std.bind_ok, Aeneas.Std.bind_pure]

theorem validLength_post_eq (x : U32) (r : Bool) :
    compile (validLength.post x r) = Source.valid_length.post x r := by
  simp only [validLength.post, compile, Bin.compile, Source.valid_length.post, Aeneas.Std.bind_ok]

theorem increment_correct (x : U8) :
    Eval (increment.pre x) (.ok true) →
    ∃ r, Eval (increment x) (.ok r) ∧ Eval (increment.post x r) (.ok true) := by
  apply transfer (increment.pre x) (increment x) (increment.post x)
  simp only [increment_pre_eq, increment_eq, increment_post_eq]
  exact Source.increment.correct x

theorem validLength_correct (x : U32) :
    ∃ r, Eval (validLength x) (.ok r) ∧ Eval (validLength.post x r) (.ok true) := by
  apply transfer (.bool true) (validLength x) (validLength.post x) _ (.bool true)
  intro _
  simp only [validLength_eq, validLength_post_eq]
  exact Source.valid_length.correct x

-- Both mistranslated bounds agree on false at 4096. Each independent
-- equality must still reject the change at this same input.
theorem boundary_mismatch :
    let x := 4096#u32
    let body : Expr .U32 Bool :=
      .and (.bin .ne (.uint x) (.uint 0#u32)) (.bin .lt (.uint x) (.uint 4096#u32))
    let post : Expr .U32 Bool := .bin .beq (.bool false)
      (.and (.bin .ge (.uint x) (.uint 1#u32)) (.bin .le (.uint x) (.uint 4095#u32)))
    Eval body (.ok false) ∧ Eval post (.ok true) ∧
      compile body ≠ Source.valid_length.body x ∧
      compile post ≠ Source.valid_length.post x false := by
  dsimp only
  refine ⟨eval_exec _, eval_exec _, ?_⟩
  rw [← validLength_eq, ← validLength_post_eq]
  simp only [compile_eq_exec]
  change RustM.ok false ≠ RustM.ok true ∧ RustM.ok true ≠ RustM.ok false
  simp

-- The body equation also covers failure outside the precondition.
example : Source.increment.body 255#u8 = .fail .panic := by
  rw [← increment_eq, ← eval_panic_iff]
  exact eval_exec _

example : Eval (increment.post 255#u8 0#u8) (.ok false) := eval_exec _
example : Eval (.bin .sub (.uint 0#u8) (.uint 1#u8)) .panic := eval_exec _
example : Eval (.bin .mul (.uint 256#u16) (.uint 256#u16)) .panic := eval_exec _
example : Eval (.bin .div (.uint 7#u32) (.uint 2#u32)) (.ok 3#u32) := eval_exec _
example : Eval (.bin .rem (.uint 7#u64) (.uint 2#u64)) (.ok 1#u64) := eval_exec _
example : Eval (.bin .rem (.uint 7#u64) (.uint 0#u64)) .panic := eval_exec _
example : Eval (.complement (.uint 1#u8)) (.ok 254#u8) := eval_exec _

def panicTest : Expr .U8 Bool :=
  .bin .eq (.bin .div (.uint 1#u8) (.uint 0#u8)) (.uint 0#u8)

example : Eval (.ite (.bool false) panicTest (.bool true)) (.ok true) := eval_exec _
example : Eval (.ite panicTest (.bool true) (.bool true)) .panic := eval_exec _
example : Eval (.and (.bool false) panicTest) (.ok false) := eval_exec _
example : Eval (.and (.bool true) panicTest) .panic := eval_exec _
example : Eval (.or (.bool true) panicTest) (.ok true) := eval_exec _
example : Eval (.or (.bool false) panicTest) .panic := eval_exec _
example : Eval (w := .U8) (.bin .bne (.not (.bool false)) (.bool false)) (.ok true) := eval_exec _
example : Eval (.bin .bne (.bool true) (.not panicTest)) .panic := eval_exec _
example : Eval (.bin .beq panicTest (.bool false)) .panic := eval_exec _

-- Check all four Boolean pairs against the order on 0 and 1.
example (x y : Bool) :
    Eval (w := .U8) (.bin .blt (.bool x) (.bool y)) (.ok (decide (x.toNat < y.toNat))) ∧
    Eval (w := .U8) (.bin .ble (.bool x) (.bool y)) (.ok (decide (x.toNat ≤ y.toNat))) ∧
    Eval (w := .U8) (.bin .bgt (.bool x) (.bool y)) (.ok (decide (x.toNat > y.toNat))) ∧
    Eval (w := .U8) (.bin .bge (.bool x) (.bool y)) (.ok (decide (x.toNat ≥ y.toNat))) := by
  cases x <;> cases y <;> exact ⟨eval_exec _, eval_exec _, eval_exec _, eval_exec _⟩

-- Even when the left value determines the comparison, the right side runs.
example : Eval (.bin .blt (.bool true) panicTest) .panic := eval_exec _
example : Eval (.bin .ble (.bool false) panicTest) .panic := eval_exec _
example : Eval (.bin .bgt (.bool false) panicTest) .panic := eval_exec _
example : Eval (.bin .bge (.bool true) panicTest) .panic := eval_exec _

example (x : Bool) :
    Eval (.bin .eq (.ite (.bool x) (.uint 1#u8) (.uint 0#u8)) (.uint 1#u8)) (.ok x) := by
  cases x <;> exact eval_exec _

end Verificable.Semantics.PacketTests

-- The audit must insist on the actual arity and the actual guard.
/-- error: unexpected expression type Verificable.Semantics.Subjects.increment.body -/
#guard_msgs in
run_cmd Verificable.auditSemantics `subject.increment 2 true

/-- error: missing witness for subject.increment -/
#guard_msgs in
run_cmd Verificable.auditSemantics `subject.increment 1 false

/-- error: missing expression Verificable.Semantics.Subjects.valid_length.pre -/
#guard_msgs in
run_cmd Verificable.auditSemantics `subject.valid_length 1 true

namespace Verificable.Semantics

def wrapped (b : Bool) : Expr .U8 Bool := .bool b
def Subjects.indirect.body (b : Bool) : Expr .U8 Bool := wrapped b

/-- error: unexpected expression dependency Verificable.Semantics.wrapped in Verificable.Semantics.Subjects.indirect.body -/
#guard_msgs in
run_cmd Verificable.auditSemantics `subject.indirect 1 false

def Subjects.special.body (b : Bool) : Expr .U8 Bool := .bool b
def VerificableSource (b : Bool) := Aeneas.Std.RustM.ok b
theorem Subjects.special.body_compile :
    compile (Subjects.special.body false) = VerificableSource false := rfl

/-- error: wrong expression compilation for Verificable.Semantics.Subjects.special.body -/
#guard_msgs in
run_cmd Verificable.auditSemantics `subject.special 1 false

end Verificable.Semantics
