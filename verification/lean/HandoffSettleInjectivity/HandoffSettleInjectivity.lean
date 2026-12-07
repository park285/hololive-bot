import Init

namespace HandoffSettleInjectivity

inductive HandoffAction where
  | complete
  | reissue
  | exhaust
  | quarantine
  | pauseRoom
  | closed
  deriving DecidableEq, Repr

structure HandoffClaim where
  irisRequestId : String
  generation : Nat
  claimXid : String
  deriving DecidableEq, Repr

structure RequestState where
  irisRequestId : Option String
  generation : Nat
  nextCheckAt : Option Nat
  checkedAt : Option Nat
  settledAction : Option HandoffAction
  settledClaimXid : Option String
  deriving DecidableEq, Repr

def project (action : HandoffAction) (c : HandoffClaim) (t : Nat) : RequestState :=
  match action with
  | .reissue =>
      { irisRequestId := none
        generation := c.generation + 1
        nextCheckAt := none
        checkedAt := none
        settledAction := some .reissue
        settledClaimXid := some c.claimXid }
  | _ =>
      { irisRequestId := some c.irisRequestId
        generation := c.generation
        nextCheckAt := none
        checkedAt := some t
        settledAction := some action
        settledClaimXid := some c.claimXid }

def admit (irisId : String) (gen nextCheck : Nat) : RequestState :=
  { irisRequestId := some irisId
    generation := gen
    nextCheckAt := some nextCheck
    checkedAt := none
    settledAction := none
    settledClaimXid := none }

def closedBy (expected : HandoffAction) (c : HandoffClaim) (s : RequestState) : Bool :=
  decide (s.irisRequestId = some c.irisRequestId) &&
  decide (s.generation = c.generation) &&
  decide (s.nextCheckAt = none) &&
  s.checkedAt.isSome &&
  decide (s.settledAction = some expected) &&
  decide (s.settledClaimXid = some c.claimXid)

def reissuedFrom (c : HandoffClaim) (s : RequestState) : Bool :=
  decide (s.irisRequestId = none) &&
  decide (s.generation = c.generation + 1) &&
  decide (s.nextCheckAt = none) &&
  decide (s.checkedAt = none) &&
  decide (s.settledAction = some .reissue) &&
  decide (s.settledClaimXid = some c.claimXid)

def confirms (expected : HandoffAction) (c : HandoffClaim) (s : RequestState) : Bool :=
  match expected with
  | .reissue => reissuedFrom c s
  | _ => closedBy expected c s

def legacyClosedBy (c : HandoffClaim) (s : RequestState) : Bool :=
  decide (s.irisRequestId = some c.irisRequestId) &&
  decide (s.generation = c.generation) &&
  decide (s.nextCheckAt = none) &&
  s.checkedAt.isSome

theorem confirms_sound_self (action : HandoffAction) (c : HandoffClaim) (t : Nat) :
    confirms action c (project action c t) = true := by
  cases action <;> simp [confirms, project, closedBy, reissuedFrom]

theorem confirms_injective
    (expected actual : HandoffAction) (c1 c2 : HandoffClaim) (t : Nat)
    (hConf : confirms expected c1 (project actual c2 t) = true) :
    expected = actual ∧
    c1.generation = c2.generation ∧
    c1.claimXid = c2.claimXid ∧
    (actual ≠ .reissue → c1.irisRequestId = c2.irisRequestId) := by
  cases expected <;> cases actual <;>
    simp [confirms, project, closedBy, reissuedFrom] at hConf
  all_goals
    first
    | exact ⟨rfl, (of_decide_eq_true hConf.1.2).symm, hConf.2.symm, fun _ => hConf.1.1.symm⟩
    | exact ⟨rfl, hConf.1.symm, hConf.2.symm, fun h => absurd rfl h⟩

theorem admit_clears_confirmation (expected : HandoffAction) (c : HandoffClaim)
    (irisId : String) (gen nextCheck : Nat) :
    confirms expected c (admit irisId gen nextCheck) = false := by
  cases expected <;> simp [confirms, admit, closedBy, reissuedFrom]

theorem legacy_closed_by_collides :
    ∃ c1 c2 : HandoffClaim,
      c1.claimXid ≠ c2.claimXid ∧
      legacyClosedBy c1 (project .pauseRoom c2 1) = true := by
  let c1 : HandoffClaim := ⟨"iris-1", 0, "xid-worker-a"⟩
  let c2 : HandoffClaim := ⟨"iris-1", 0, "xid-worker-b"⟩
  exact ⟨c1, c2, by decide, by decide⟩

end HandoffSettleInjectivity
