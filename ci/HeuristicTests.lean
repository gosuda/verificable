import Vermilion.Obligations

-- A product comparison suggests nlinarith, but the conclusion needs
-- Boolean reasoning. The original goal must still reach grind.
set_option trace.vrml.ladder true in
theorem capacityFits (height width limit : Nat) (h : height * width < limit) :
    decide (height * width < limit) = true := by
  fail_if_success nlinarith
  vrml

#print axioms capacityFits

-- The false twin exposes the entire attempt order. Renaming the arguments
-- must not affect the prediction. Keep every original rung exactly once.
/--
error: vrml: no ladder rung closed the goal (tried [nlinarith, grind, omega,
simp_all, simp_omega, simp_grind, simp_disch_omega, split_ifs, split_ifs_hyps,
split_clip_ifs, guard_split, clip_nlinarith, simp_nlinarith, scalar_saturate])
-/
#guard_msgs (whitespace := lax) in
example (a b c : Nat) (h : a * b < c) : decide (a * b < c) = false := by
  vrml
