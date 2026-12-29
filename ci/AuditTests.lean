import Audit
import Aeneas

-- Independent regression cases for the kernel declaration audit. No test
-- definitions are imported by the verifier or included in the published crate.
namespace Fixture

example : True := by
  verificable_goals "solved" => trivial
    using "vrml"

def inc (n : Nat) := n + 1
def inc.pre (n : Nat) := n < 255
def inc.post (n r : Nat) := n < r
def inc.spec (n : Nat) := inc.pre n → inc.post n (inc n)
theorem inc.spec.proof (n : Nat) : inc.spec n := by
  verificable_goals "inc" => unfold inc.spec inc.post inc
    using "grind"
run_cmd Verificable.audit `Fixture.inc 1 true

/-- error: incomplete extraction for Fixture.inc.spec -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.inc 1 false

/-- error: missing theorem Fixture.none.spec.proof -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.none 1 false

def missing (n : Nat) := n
def missing.spec (n : Nat) := missing n = n
theorem missing.spec.proof (n : Nat) : missing.spec n := rfl
/-- error: missing concrete definition Fixture.missing.post -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.missing 1 false

def omitted (n : Nat) := n
def omitted.post (n r : Nat) := n ≠ r
def omitted.spec (n : Nat) := omitted n = n ∧ True
theorem omitted.spec.proof (n : Nat) : omitted.spec n := ⟨rfl, trivial⟩
/-- error: incomplete extraction for Fixture.omitted.spec -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.omitted 1 false

def weakened (n : Nat) := n
def weakened.pre (n : Nat) := n < 16
def weakened.post (n r : Nat) := n = r
def weakened.spec (n : Nat) := weakened.post n (weakened n)
theorem weakened.spec.proof (n : Nat) : weakened.spec n := rfl
/-- error: incomplete extraction for Fixture.weakened.spec -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.weakened 1 true

theorem other.spec.proof (_n : Nat) : True := trivial
/-- error: wrong theorem type for Fixture.other.spec.proof -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.other 1 false

def extra.spec (n : Nat) := n < n
theorem extra.spec.proof (n : Nat) (h : extra.spec n) : extra.spec n := h
/-- error: wrong theorem type for Fixture.extra.spec.proof -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.extra 1 false

def swapped.spec (x y : Nat) := x + y = y + x
theorem swapped.spec.proof (x y : Nat) : swapped.spec y x := Nat.add_comm y x
/-- error: wrong theorem type for Fixture.swapped.spec.proof -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.swapped 2 false

def assumed (n : Nat) := n
def assumed.post (n r : Nat) := n ≠ r
def assumed.spec (n : Nat) := assumed.post n (assumed n)
axiom hole (n : Nat) : assumed.spec n
theorem assumed.spec.proof (n : Nat) : assumed.spec n := hole n
/-- error: unapproved axiom Fixture.hole in Fixture.assumed.spec.proof -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.assumed 1 false

def admitted (n : Nat) := n
def admitted.post (n r : Nat) := n ≠ r
def admitted.spec (n : Nat) := admitted.post n (admitted n)
#guard_msgs (drop warning) in
theorem admitted.spec.proof (n : Nat) : admitted.spec n := by sorry
/-- error: unapproved axiom sorryAx in Fixture.admitted.spec.proof -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.admitted 1 false

-- A local declaration captures the name of a trusted function in a contract.
def Capture.accept (_ : Bool) := true
def captured (n : Nat) := n
def captured.post (n r : Nat) := Capture.accept (r == n + 1) = true
def captured.spec (n : Nat) := captured.post n (captured n)
theorem captured.spec.proof (n : Nat) : captured.spec n := rfl
/-- error: unexpected reference to Fixture.Capture.accept in Fixture.captured.post -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.captured 1 false

def excluded (n : Nat) := n
def excluded.pre (n : Nat) := Capture.accept (n < 0) = false
def excluded.post (n r : Nat) := r = n + 1
def excluded.spec (n : Nat) := excluded.pre n → excluded.post n (excluded n)
theorem excluded.spec.proof (n : Nat) : excluded.spec n := nofun
/-- error: unexpected reference to Fixture.Capture.accept in Fixture.excluded.pre -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.excluded 1 true

def detour (n : Nat) := n
def detour.post (n r : Nat) := n = r
def detour.spec (n : Nat) := detour.post n (detour n) ∨ inc n = n
theorem detour.spec.proof (n : Nat) : detour.spec n := .inl rfl
/-- error: unexpected reference to Fixture.inc in Fixture.detour.spec -/
#guard_msgs in
run_cmd Verificable.audit `Fixture.detour 1 false

-- A tuple pattern in a postcondition and a field access stay acceptable.
structure Pair where
  left : Nat
def both (n : Nat) := (n, n)
def both.post (n : Nat) (r : Nat × Nat) := match r with
  | (a, b) => (Pair.mk a).left = n ∧ b = n
def both.spec (n : Nat) := both.post n (both n)
theorem both.spec.proof (n : Nat) : both.spec n := ⟨rfl, rfl⟩
run_cmd Verificable.audit `Fixture.both 1 false

def Reading.get (value : Nat) := value
def Other.get (value : Nat) := value
def wrapper (n : Nat) := Reading.get n
run_cmd Verificable.auditCall `Fixture.wrapper `Fixture.Reading.get

/-- error: Fixture.wrapper does not call Fixture.Other.get -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.wrapper `Fixture.Other.get

/-- error: missing method Fixture.deleted -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.wrapper `Fixture.deleted

-- Use the same RustM do-notation as the extracted methods, including the
-- different continuations for a scalar result and a unit write.
open Aeneas.Std RustM

structure Cell where
  value : Nat
  tag : Nat

def Cell.set (self : Cell) (x : Nat) : RustM (Nat × Cell) :=
  ok (self.value, { self with value := x })

def store (n t x : Nat) : RustM (Nat × Nat × Nat) := do
  let (r, s) ← Cell.set ⟨n, t⟩ x
  ok (r, s.value, s.tag)
run_cmd Verificable.auditCall `Fixture.store `Fixture.Cell.set

def dead (n t x : Nat) : RustM (Nat × Nat × Nat) := do
  if n < n then
    let (r, s) ← Cell.set ⟨n, t⟩ x
    ok (r, s.value, s.tag)
  else ok (n, n, t)
/-- error: wrong arguments or return state for Fixture.dead calling Fixture.Cell.set -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.dead `Fixture.Cell.set

def wrongInput (n t x : Nat) : RustM (Nat × Nat × Nat) := do
  let (r, s) ← Cell.set ⟨x, t⟩ n
  ok (r, s.value, s.tag)
/-- error: wrong arguments or return state for Fixture.wrongInput calling Fixture.Cell.set -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.wrongInput `Fixture.Cell.set

def oldState (n t x : Nat) : RustM (Nat × Nat × Nat) := do
  let (r, s) ← Cell.set ⟨n, t⟩ x
  ok (r, n, s.tag)
/-- error: wrong arguments or return state for Fixture.oldState calling Fixture.Cell.set -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.oldState `Fixture.Cell.set

def wrongOrder (n t x : Nat) : RustM (Nat × Nat × Nat) := do
  let (r, s) ← Cell.set ⟨n, t⟩ x
  ok (r, s.tag, s.value)
/-- error: wrong arguments or return state for Fixture.wrongOrder calling Fixture.Cell.set -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.wrongOrder `Fixture.Cell.set

def wrongResult (n t x : Nat) : RustM (Nat × Nat × Nat) := do
  let (r, s) ← Cell.set ⟨n, t⟩ x
  ok (s.value, r, s.tag)
/-- error: wrong arguments or return state for Fixture.wrongResult calling Fixture.Cell.set -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.wrongResult `Fixture.Cell.set

def Cell.clear (self : Cell) : RustM Cell := ok { self with value := 0 }
def clear (n t : Nat) : RustM (Unit × Nat × Nat) := do
  let s ← Cell.clear ⟨n, t⟩
  ok ((), s.value, s.tag)
run_cmd Verificable.auditCall `Fixture.clear `Fixture.Cell.clear

def oldUnit (n t : Nat) : RustM (Unit × Nat × Nat) := do
  let s ← Cell.clear ⟨n, t⟩
  ok ((), n, s.tag)
/-- error: wrong arguments or return state for Fixture.oldUnit calling Fixture.Cell.clear -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.oldUnit `Fixture.Cell.clear

-- An unqualified "ok x" emitted for raw can resolve to Percent.ok.
def Percent.ok (x : Nat) : RustM Nat := RustM.ok (x / 2)
def Percent.raw (x : Nat) : RustM Nat := ok x
def raw (x : Nat) := Percent.raw x
/-- error: unexpected reference to Fixture.Percent.ok in Fixture.Percent.raw -/
#guard_msgs in
run_cmd Verificable.auditCall `Fixture.raw `Fixture.Percent.raw

def pick (x _y : Nat) : RustM Nat := RustM.ok x
def forward (a _b c : Nat) := pick c a
run_cmd Verificable.auditLeaf `Fixture.pick
run_cmd Verificable.auditDirect `Fixture.forward `Fixture.pick 3 #[2, 0]

/-- error: unexpected reference to Fixture.pick in Fixture.forward -/
#guard_msgs in
run_cmd Verificable.auditLeaf `Fixture.forward

/-- error: wrong direct call from Fixture.forward to Fixture.pick -/
#guard_msgs in
run_cmd Verificable.auditDirect `Fixture.forward `Fixture.pick 3 #[0, 2]

/-- error: invalid direct call from Fixture.forward to Fixture.pick -/
#guard_msgs in
run_cmd Verificable.auditDirect `Fixture.forward `Fixture.pick 3 #[3, 0]

/-- error: missing helper Fixture.gone -/
#guard_msgs in
run_cmd Verificable.auditDirect `Fixture.forward `Fixture.gone 3 #[2, 0]

def ignored (a b : Nat) : RustM Nat := do
  let _ ← pick a b
  ok b
/-- error: wrong direct call from Fixture.ignored to Fixture.pick -/
#guard_msgs in
run_cmd Verificable.auditDirect `Fixture.ignored `Fixture.pick 2 #[0, 1]

def conditional (a b : Nat) : RustM Nat := if a < a then pick a b else ok b
/-- error: wrong direct call from Fixture.conditional to Fixture.pick -/
#guard_msgs in
run_cmd Verificable.auditDirect `Fixture.conditional `Fixture.pick 2 #[0, 1]

end Fixture
