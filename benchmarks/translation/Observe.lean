import Subject.Extraction

open Aeneas.Std

-- These are observations for comparison with rustc. They supply no proofs.
def observe {α : Type} (m : RustM α) (render : α → String) : String :=
  match m.match with
  | .ok value => render value
  | .vis (.fail .panic) _ => "panic"
  | .vis (.fail .undef) _ => "undef"
  | .div => "div"

def main : IO Unit := do
  for x in [:256] do
    let i : U8 := ⟨BitVec.ofNat _ x⟩
    IO.println s!"increment({x}) {observe (subject.increment i) (fun v => toString v.val)}"
    IO.println s!"increment.pre({x}) {observe (subject.increment.pre i) toString}"
    for r in [:256] do
      let j : U8 := ⟨BitVec.ofNat _ r⟩
      IO.println s!"increment.post({x},{r}) {observe (subject.increment.post i j) toString}"
  for n in (List.range 4098 ++ [2^32 - 1]) do
    let i : U32 := ⟨BitVec.ofNat _ n⟩
    IO.println s!"valid_length({n}) {observe (subject.valid_length i) toString}"
    for b in [false, true] do
      IO.println s!"valid_length.post({n},{b}) {observe (subject.valid_length.post i b) toString}"
