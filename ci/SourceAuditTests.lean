-- Run from the good ci/loops.sh workspace after all three module replays.
import Check

open Aeneas.Std

-- Check the statement on the independently interpreted functions. It must
-- work at arbitrary inputs, with the original precondition when present.
example (x : U8) :
    ∃ r, Verificable.Source.count.body x = .ok r ∧
        Verificable.Source.count.post x r = .ok true :=
  Verificable.Source.count.correct x

example (x y : U64) (h : Verificable.Source.advance.pre x y = .ok true) :
    ∃ r, Verificable.Source.advance.body x y = .ok r ∧
        Verificable.Source.advance.post x y r = .ok true :=
  Verificable.Source.advance.correct x y h

/-- error: missing source definition Verificable.Source.count.pre -/
#guard_msgs in
run_cmd Verificable.auditCorrespondence `subject.count true false

/-- error: missing source theorem Verificable.Source.layout_count -/
#guard_msgs in
run_cmd Verificable.auditCorrespondence `subject.count false true

-- A theorem about one input and a circular definition both type check.
-- Neither constitutes an independent equality on the entire domain.
def Fixture.sample (x : Bool) := RustM.ok x
def Verificable.Source.sample.body (x : Bool) := RustM.ok x
theorem Verificable.Source.sample.body_eq :
    Fixture.sample false = Verificable.Source.sample.body false := rfl

/-- error: wrong source correspondence for Fixture.sample -/
#guard_msgs in
run_cmd Verificable.auditCorrespondence `Fixture.sample false false

def Fixture.circular (x : Bool) := RustM.ok x
def Verificable.Source.circular.body := Fixture.circular
theorem Verificable.Source.circular.body_eq :
    Fixture.circular = Verificable.Source.circular.body := rfl

/-- error: reference to extraction Fixture.circular in Verificable.Source.circular.body -/
#guard_msgs in
run_cmd Verificable.auditCorrespondence `Fixture.circular false false

namespace SourceFixture
open Verificable.Source

-- Intermediate bitwise complements are lifted by the pinned extractor.
def lifted (x : U16) : RustM U16 := do
  let y ← lift (~~~x)
  RustM.ok (~~~y)

def inverted (x : U16) := RustM.ok (complement (complement x))

example : lifted = inverted := by
  funext x
  relate_source "Fixture.inverted" [lifted, inverted]

-- Normalization of (result == 7) == flag. No assumptions on the output.
def normalized (r : U8) (flag : Bool) :=
  if r = 7#u8 then RustM.ok flag else
    if flag then RustM.ok false else RustM.ok true

def direct (r : U8) (flag : Bool) := RustM.ok (decide (decide (r = 7#u8) = flag))

example : normalized = direct := by
  funext r flag
  relate_source "Fixture.normalized" [normalized, direct]

-- Normalization may occur after a checked operation. No assumption rules
-- out x = 255 here. The two programs must also agree on the failing path.
def afterCheck (x r : U8) (flag : Bool) : RustM Bool := do
  let next ← x + 1#u8
  if next > x then normalized r flag else RustM.ok false

def sourceCheck (x r : U8) (flag : Bool) : RustM Bool := do
  let next ← Verificable.Source.add x 1#u8
  if next > x then direct r flag else RustM.ok false

example : afterCheck = sourceCheck := by
  funext x r flag
  relate_source "Fixture.afterCheck" [afterCheck, sourceCheck, normalized, direct]

-- Rust writes x + 1 twice. In the extraction the second comparison can
-- reuse the first result. Neither addition is evaluated on the false arm
-- of candidate > x, which includes x = 255.
def reused (x candidate : U8) : RustM Bool := do
  if candidate > x then
    let next ← x + 1#u8
    if candidate ≤ next then RustM.ok (decide (candidate = next))
    else RustM.ok true
  else RustM.ok true

def repeated (x candidate : U8) : RustM Bool := do
  let inRange ← if candidate > x then do
      let next ← Verificable.Source.add x 1#u8
      RustM.ok (decide (candidate ≤ next))
    else RustM.ok false
  if !inRange then RustM.ok true
  else
    let next ← Verificable.Source.add x 1#u8
    RustM.ok (decide (candidate = next))

example : reused = repeated := by
  funext x candidate
  relate_source "Fixture.reused" [reused, repeated]

-- The reused value can itself be the result, including when it appears
-- under another guard.
def cachedResult (x y : U8) : RustM U8 := do
  if x < 255#u8 then
    let next ← x + 1#u8
    if y ≤ next then RustM.ok next else RustM.ok 0#u8
  else RustM.ok 0#u8

def repeatedResult (x y : U8) : RustM U8 := do
  let test ← if x < 255#u8 then do
      let next ← Verificable.Source.add x 1#u8
      RustM.ok (decide (y ≤ next))
    else RustM.ok false
  if test then Verificable.Source.add x 1#u8 else RustM.ok 0#u8

example : cachedResult = repeatedResult := by
  funext x y
  relate_source "Fixture.cachedResult" [cachedResult, repeatedResult]

-- Rust's default i32 and both division failure conditions.
example : Signed.add 1#i32 2#i32 = .ok 3#i32 := by rfl
example : Signed.quotient 4#i32 0#i32 = .fail .panic := by rfl
example : Signed.remainder 4#i32 0#i32 = .fail .panic := by rfl
example : Signed.quotient (Signed.complement 127#i8) (Signed.complement 0#i8) =
    .fail .panic := by
  unfold Signed.quotient Signed.divide
  rw [IScalar.min_IScalarTy_I8_eq, I8.min_eq]
  rfl
example : Signed.remainder (Signed.complement 127#i8) (Signed.complement 0#i8) =
    .fail .panic := by
  unfold Signed.remainder Signed.divide
  rw [IScalar.min_IScalarTy_I8_eq, I8.min_eq]
  rfl

-- A panic is observable even when a later continuation ignores the result.
example : Aeneas.Std.bind (Verificable.Source.add 255#u8 1#u8)
    (fun _ => RustM.ok true) = .fail .panic := by
  have h : Verificable.Source.add 255#u8 1#u8 = .fail .panic := by rfl
  rw [h, Aeneas.Std.bind_fail]
example : Verificable.Source.sub 0#u8 1#u8 = .fail .panic := by rfl
example : Verificable.Source.mul 65535#u16 2#u16 = .fail .panic := by rfl
example : quotient 42#u32 0#u32 = .fail .panic := by rfl
example : remainder 42#u64 0#u64 = .fail .panic := by rfl

end SourceFixture
