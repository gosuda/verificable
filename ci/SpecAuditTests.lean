-- Run in the good workspace created by ci/loops.sh, with its real Funs and Specs.
import VerificableProof
import SpecAudit

open Aeneas.Std Std.Do

run_cmd Verificable.auditSpec `subject.count 1 false
run_cmd Verificable.auditSpec `subject.advance 2 true

-- Use both kinds of correspondence theorem with the actual hax obligations.
example (x : U8) : ∃ r, subject.count x = .ok r ∧ subject.count.post x r = .ok true :=
  (subject.count.spec.correspondence x).mp (subject.count.spec.proof x)

example (x y : U64) (h : subject.advance.pre x y = .ok true) :
    ∃ r, subject.advance x y = .ok r ∧ subject.advance.post x y r = .ok true :=
  (subject.advance.spec.correspondence x y).mp (subject.advance.spec.proof x y) h

/-- error: unexpected precondition for subject.advance -/
#guard_msgs in
run_cmd Verificable.auditSpec `subject.advance 2 false

/-- error: missing concrete definition subject.count.pre -/
#guard_msgs in
run_cmd Verificable.auditSpec `subject.count 1 true

/-- error: missing input of subject.advance -/
#guard_msgs in
run_cmd Verificable.auditSpec `subject.advance 3 true

namespace SpecFixture
noncomputable section

def sample := subject.advance
def sample.pre := subject.advance.pre
def sample.post := subject.advance.post

-- Give each variation the same name in a temporary kernel environment.
-- All three references must still be present in each negative control.
open Lean Elab.Command in
private def check (variant : Name) : CommandElabM Unit := withoutModifyingEnv do
  let some (.defnInfo d) := (← getEnv).checked.get.find? variant
    | throwError "missing fixture {variant}"
  let deps := d.value.getUsedConstants
  for n in [``sample, ``sample.pre, ``sample.post] do
    unless deps.contains n do throwError "missing {n} in {variant}"
  liftCoreM <| addDecl <| .defnDecl { d with «name» := `SpecFixture.sample.spec }
  Verificable.auditSpec ``sample 2 true

def original (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post x y r).holds ⌝ ⦄
run_cmd check ``original

def trivialized (x y : U64) : Prop :=
  ((sample.pre x y).holds →
   ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post x y r).holds ⌝ ⦄) ∨ True
example (x y : U64) : trivialized x y := .inr trivial
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``trivialized

def stronger (x y : U64) : Prop :=
  ((sample.pre x y).holds ∧ x = y) →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post x y r).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``stronger

def vacuous (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ False ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post x y r).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``vacuous

def swappedPre (x y : U64) : Prop :=
  (sample.pre y x).holds →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post x y r).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``swappedPre

def swappedCall (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ sample y x ⦃ ⇓ r => ⌜ (sample.post x y r).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``swappedCall

def deadCall (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ (let _unused := sample x y; RustM.ok y)
  ⦃ ⇓ r => ⌜ (sample.post x y r).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``deadCall

def swappedPost (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post y x r).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``swappedPost

-- Even a consistent permutation can prove the wrong statement at (x, y).
def permuted (x y : U64) : Prop :=
  (sample.pre y x).holds →
  ⦃ ⌜ True ⌝ ⦄ sample y x ⦃ ⇓ r => ⌜ (sample.post y x r).holds ⌝ ⦄
example (x y : U64) : permuted x y := subject.advance.spec.proof y x
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``permuted

def duplicated (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post y y r).holds ⌝ ⦄
-- advance.post ignores its first input. Reduction would hide the substitution.
example (x y : U64) : duplicated x y = original x y := rfl
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``duplicated

def ignoredResult (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ _r => ⌜ (sample.post x y y).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``ignoredResult

def trivialPost (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓ r => ⌜ (sample.post x y r).holds ∨ True ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``trivialPost

def mayThrow (x y : U64) : Prop :=
  (sample.pre x y).holds →
  ⦃ ⌜ True ⌝ ⦄ sample x y ⦃ ⇓? r => ⌜ (sample.post x y r).holds ⌝ ⦄
/-- error: wrong spec assembly for SpecFixture.sample -/
#guard_msgs in
run_cmd check ``mayThrow

axiom hole : RustM Bool
def assumed := subject.count
def assumed.post (_x _r : U8) := hole
def assumed.spec (x : U8) : Prop :=
  ⦃ ⌜ True ⌝ ⦄ assumed x ⦃ ⇓ r => ⌜ (assumed.post x r).holds ⌝ ⦄
/-- error: unapproved axiom SpecFixture.hole in SpecFixture.assumed.spec.correspondence -/
#guard_msgs in
run_cmd Verificable.auditSpec ``assumed 1 false

end
end SpecFixture
