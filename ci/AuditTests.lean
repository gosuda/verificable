import Audit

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

end Fixture
