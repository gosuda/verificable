module

public import Refund
import all Refund

namespace Refund

set_option maxHeartbeats 200000

/-- Keep the executable transition definitionally identical to the one below. -/
public theorem sharedStep (c : Input) : (model c).step = step c := rfl

/-- A successful load justified the later subtraction, provided CAS still matches. -/
private def enough (amount : Nat) : Position → Prop
  | .loaded read => amount ≤ read
  | _ => True

private theorem attemptSafe {method : Method} {amount balance retries : Nat}
    {p : Position} {op : Op} {u : Update}
    (safe : method ≠ .split) (valid : enough amount p)
    (h : attempt method amount balance retries p op = some u) :
    enough amount u.position ∧ u.balance + paid amount u.position = balance + paid amount p := by
  unfold attempt at h
  split at h <;> grind [enough, paid]

private def Invariant (c : Input) (s : State) : Prop :=
  enough c.amountA s.a ∧ enough c.amountB s.b ∧ s.balance + approved c s = c.initial

private theorem preserved {c : Input} {s t : State} {a : Action} (safe : c.method ≠ .split)
    (before : Invariant c s) (h : step c s a = some t) : Invariant c t := by
  obtain ⟨ha, hb, conserved⟩ := before
  unfold step at h
  split at h
  · obtain ⟨u, hu, rfl⟩ := Option.map_eq_some_iff.mp h
    obtain ⟨valid, balance⟩ := attemptSafe safe ha hu
    exact ⟨valid, hb, by unfold approved at *; dsimp; lia⟩
  · obtain ⟨u, hu, rfl⟩ := Option.map_eq_some_iff.mp h
    obtain ⟨valid, balance⟩ := attemptSafe safe hb hu
    exact ⟨ha, valid, by unfold approved at *; dsimp; lia⟩

private theorem initValid (c : Input) : Invariant c (model c).initial := by
  simp [Invariant, enough, approved, paid, model]

private theorem runSafe {c : Input} (safe : c.method ≠ .split) (trace : List Action) {s t : State}
    (before : Invariant c s) (h : Schedule.run (model c).step s trace = some t) : Invariant c t := by
  induction trace generalizing s with
  | nil =>
    change some s = some t at h
    exact Option.some.inj h ▸ before
  | cons a rest ih =>
    rw [Schedule.run] at h
    obtain ⟨u, hu, hrest⟩ := Option.bind_eq_some_iff.mp h
    exact ih (preserved safe before hu) hrest

/-- A sufficiently funded buyer can really be approved. -/
public theorem casApproves (initial a b : Nat) (h : a ≤ initial) :
    let c : Input := ⟨.cas, initial, a, b⟩
    Schedule.run (model c).step (model c).initial [⟨.a, .load⟩, ⟨.a, .cas⟩] =
      some { balance := initial - a, a := .finished (some initial) true } := by
  simp [Schedule.run, model, step, attempt, h]

public theorem mutexApproves (initial a b : Nat) (h : a ≤ initial) :
    let c : Input := ⟨.mutex, initial, a, b⟩
    Schedule.run (model c).step (model c).initial [⟨.a, .critical⟩] =
      some { balance := initial - a, a := .finished none true } := by
  simp [Schedule.run, model, step, attempt, h]

/-- For any initial funds and individual amounts, after any valid prefix.
    Neither the state limit nor the scheduler bounds are hypotheses. -/
public theorem conservation (c : Input) (safe : c.method ≠ .split)
    (trace : List Action) (s : State)
    (h : Schedule.run (model c).step (model c).initial trace = some s) :
    s.balance + approved c s = c.initial ∧ approved c s ≤ c.initial := by
  obtain ⟨_, _, balance⟩ := runSafe safe trace (initValid c) h
  exact ⟨balance, by lia⟩

/-- The first counterexample returned by the deterministic search. -/
public theorem doubleApproval :
    let c : Input := ⟨.split, 10000, 7000, 7000⟩
    let t : State := ⟨3000, .finished (some 10000) true, .finished (some 10000) true, 0⟩
    Schedule.run (model c).step (model c).initial
      [⟨.a, .load⟩, ⟨.b, .load⟩, ⟨.a, .store⟩, ⟨.b, .store⟩] = some t ∧
      approved c t = 14000 ∧ approved c t > c.initial ∧
      t.balance + approved c t ≠ c.initial ∧ (model c).failed t = true := by decide

public theorem retryThenDecline :
    let c : Input := ⟨.cas, 10000, 7000, 7000⟩
    let t : State := ⟨3000, .finished (some 10000) true, .pending, 1⟩
    Schedule.run (model c).step (model c).initial
      [⟨.a, .load⟩, ⟨.b, .load⟩, ⟨.a, .cas⟩, ⟨.b, .cas⟩] = some t ∧
      (model c).step t ⟨.b, .load⟩ = some { t with b := .finished none false } := by decide

/-- Both buyers cannot be approved when their requests exceed the funds. -/
public theorem noDoubleApproval (c : Input) (safe : c.method ≠ .split)
    (excess : c.initial < c.amountA + c.amountB)
    (trace : List Action) (s : State)
    (h : Schedule.run (model c).step (model c).initial trace = some s)
    (ra rb : Option Nat) : ¬(s.a = .finished ra true ∧ s.b = .finished rb true) := by
  obtain ⟨_, limit⟩ := conservation c safe trace s h
  rintro ⟨ha, hb⟩
  unfold approved at limit
  rw [ha, hb, paid, paid] at limit
  lia

/-- After losing CAS, a smaller request can retry and spend the exact remainder. -/
public theorem retryThenApprove :
    let c : Input := ⟨.cas, 10000, 7000, 3000⟩
    Schedule.run (model c).step (model c).initial
      [⟨.a, .load⟩, ⟨.b, .load⟩, ⟨.a, .cas⟩, ⟨.b, .cas⟩, ⟨.b, .load⟩, ⟨.b, .cas⟩] =
      some ⟨0, .finished (some 10000) true, .finished (some 3000) true, 1⟩ := by decide

end Refund
