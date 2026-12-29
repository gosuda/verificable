module

public import Schedule

/-! Two buyers each attempt one conditional refund. All amounts are natural
numbers. One action is a load, a stale store, a strong CAS or a critical section. -/

namespace Refund
open Lean

public inductive Method where
  | split | cas | mutex
  deriving DecidableEq

public structure Input where
  method : Method
  initial : Nat
  amountA : Nat
  amountB : Nat

public inductive Buyer where
  | a | b
  deriving DecidableEq

public inductive Op where
  | load | store | cas | critical
  deriving DecidableEq

public structure Action where
  buyer : Buyer
  op : Op
  deriving DecidableEq

/-- Keep the successful load even after writing, as in the Rust control.
    On a failed CAS discard the stale value and go back to the load. -/
public inductive Position where
  | pending
  | loaded (read : Nat)
  | finished (read : Option Nat) (approved : Bool)
  deriving DecidableEq

public structure State where
  balance : Nat
  a : Position := .pending
  b : Position := .pending
  retries : Nat := 0
  deriving DecidableEq

@[expose] public def paid (amount : Nat) : Position → Nat
  | .finished _ true => amount
  | _ => 0

@[expose] public def approved (c : Input) (s : State) : Nat :=
  paid c.amountA s.a + paid c.amountB s.b

public structure Update where
  balance : Nat
  position : Position
  retries : Nat

/-- Atomicity is a modeling assumption. Only the split store writes without
    comparing its saved balance to the current balance. -/
@[expose] public def attempt (method : Method) (amount balance retries : Nat) :
    Position → Op → Option Update
  | .pending, .critical =>
    if method ≠ .mutex then none
    else if amount ≤ balance then some ⟨balance - amount, .finished none true, retries⟩
    else some ⟨balance, .finished none false, retries⟩
  | .pending, .load =>
    if method = .mutex then none
    else if amount ≤ balance then some ⟨balance, .loaded balance, retries⟩
    else some ⟨balance, .finished none false, retries⟩
  | .loaded read, .store =>
    if method = .split then some ⟨read - amount, .finished (some read) true, retries⟩
    else none
  | .loaded read, .cas =>
    if method ≠ .cas then none
    else if read = balance then some ⟨read - amount, .finished (some read) true, retries⟩
    else some ⟨balance, .pending, retries + 1⟩
  | _, _ => none

/-- The transition used by both the schedule adapter and the proofs. -/
@[expose] public def step (c : Input) (s : State) (action : Action) : Option State :=
  match action.buyer with
  | .a => (attempt c.method c.amountA s.balance s.retries s.a action.op).map
      fun u => ⟨u.balance, u.position, s.b, u.retries⟩
  | .b => (attempt c.method c.amountB s.balance s.retries s.b action.op).map
      fun u => ⟨u.balance, s.a, u.position, u.retries⟩

@[expose] public def actions : List Action :=
  [⟨.a, .load⟩, ⟨.a, .store⟩, ⟨.a, .cas⟩, ⟨.a, .critical⟩,
   ⟨.b, .load⟩, ⟨.b, .store⟩, ⟨.b, .cas⟩, ⟨.b, .critical⟩]

public def label (action : Action) : String :=
  (match action.buyer with | .a => "A." | .b => "B.") ++
  (match action.op with
   | .load => "load" | .store => "store" | .cas => "cas" | .critical => "critical")

@[expose] public def finished : Position → Bool
  | .finished .. => true
  | _ => false

public def observe (m : Method) (p : Position) : Json :=
  let (pc, read, approved) : String × Option Nat × Option Bool := match p with
    | .pending => (if m = .mutex then "critical" else "load", none, none)
    | .loaded n => (if m = .cas then "cas" else "store", some n, none)
    | .finished n ok => ("done", n, some ok)
  Json.mkObj [("pc", toJson pc), ("read", toJson read), ("approved", toJson approved)]

@[expose] public def model (c : Input) : Schedule.Model State Action where
  initial := { balance := c.initial }
  actions := actions
  covers := by
    rintro ⟨buyer, op⟩
    cases buyer <;> cases op <;> decide
  label := label
  step := step c
  done s := finished s.a && finished s.b
  failed s := s.balance + approved c s != c.initial
  snapshot s :=
    -- Two successful requests can exceed a Rust u64. Avoid JSON float rounding.
    let total := approved c s
    let exact := if total < UInt64.size then toJson total else toJson (toString total)
    (Json.mkObj [
      ("balance", toJson s.balance), ("A", observe c.method s.a), ("B", observe c.method s.b),
      ("retries", toJson s.retries), ("approved", exact)]).compress

end Refund
