import Init

namespace SendUnitClaimAtomicity

inductive DeliveryStatus where
  | pending
  | retry
  | leased
  | sending
  | sent
  | quarantined
  | dlq
  | cancelled
  deriving DecidableEq, Repr

structure Member where
  id : Nat
  snapVersion : Nat
  curVersion : Nat
  status : DeliveryStatus
  nextAttemptAt : Nat
  claimed : Bool
  deriving DecidableEq, Repr

def isReadyStatus : DeliveryStatus → Bool
  | .pending => true
  | .retry => true
  | _ => false

def isDue (now : Nat) (m : Member) : Bool :=
  decide (m.nextAttemptAt ≤ now)

def allReady (members : List Member) : Bool :=
  members.all (fun m => isReadyStatus m.status)

def anyDue (now : Nat) (members : List Member) : Bool :=
  members.any (isDue now)

def unitEligible (now : Nat) (members : List Member) : Bool :=
  allReady members && anyDue now members

def applyUnitClaim (now : Nat) (members : List Member) : List Member :=
  if unitEligible now members then
    members.map (fun m => { m with status := .leased, claimed := true })
  else
    members

def legacyRowClaimable (now : Nat) (m : Member) : Bool :=
  isReadyStatus m.status && (decide (m.curVersion = m.snapVersion) || isDue now m)

def applyLegacyRowClaim (now : Nat) (members : List Member) : List Member :=
  members.map (fun m =>
    if legacyRowClaimable now m then
      { m with status := .leased, claimed := true }
    else
      m)

theorem unit_claim_atomic (now : Nat) (members : List Member)
    (hFresh : ∀ m ∈ members, m.claimed = false) :
    ∀ m1 ∈ applyUnitClaim now members, ∀ m2 ∈ applyUnitClaim now members,
      m1.claimed = m2.claimed := by
  intro m1 h1 m2 h2
  unfold applyUnitClaim at h1 h2
  by_cases hElig : unitEligible now members = true
  · simp only [hElig, ↓reduceIte, List.mem_map] at h1 h2
    rcases h1 with ⟨_, _, rfl⟩
    rcases h2 with ⟨_, _, rfl⟩
    rfl
  · simp [hElig] at h1 h2
    rw [hFresh m1 h1, hFresh m2 h2]

theorem unit_claim_only_eligible (now : Nat) (members : List Member)
    (hFresh : ∀ m ∈ members, m.claimed = false)
    {m' : Member} (hMem : m' ∈ applyUnitClaim now members) (hClaimed : m'.claimed = true) :
    ∀ m ∈ members, isReadyStatus m.status = true := by
  unfold applyUnitClaim at hMem
  by_cases hElig : unitEligible now members = true
  · unfold unitEligible at hElig
    rw [Bool.and_eq_true] at hElig
    simpa [allReady, List.all_eq_true] using hElig.1
  · simp [hElig] at hMem
    have hFalse := hFresh m' hMem
    rw [hClaimed] at hFalse
    contradiction

theorem unit_claim_requires_due (now : Nat) (members : List Member)
    (hFresh : ∀ m ∈ members, m.claimed = false)
    {m' : Member} (hMem : m' ∈ applyUnitClaim now members) (hClaimed : m'.claimed = true) :
    ∃ m ∈ members, isDue now m = true := by
  unfold applyUnitClaim at hMem
  by_cases hElig : unitEligible now members = true
  · unfold unitEligible at hElig
    rw [Bool.and_eq_true] at hElig
    simpa [anyDue, List.any_eq_true] using hElig.2
  · simp [hElig] at hMem
    have hFalse := hFresh m' hMem
    rw [hClaimed] at hFalse
    contradiction

theorem legacy_per_row_predicate_splits :
    ∃ m1 m2 : Member,
      ∃ a ∈ applyLegacyRowClaim 10 [m1, m2],
      ∃ b ∈ applyLegacyRowClaim 10 [m1, m2],
        a.claimed ≠ b.claimed := by
  let m1 : Member := ⟨1, 0, 0, .pending, 5, false⟩
  let m2 : Member := ⟨2, 0, 1, .retry, 20, false⟩
  refine ⟨m1, m2, { m1 with status := .leased, claimed := true }, ?_, m2, ?_, by decide⟩
  · simp [applyLegacyRowClaim, legacyRowClaimable, isReadyStatus, isDue, m1, m2]
  · simp [applyLegacyRowClaim, legacyRowClaimable, isReadyStatus, isDue, m1, m2]

def readyAndDue (now : Nat) (members : List Member) : Prop :=
  (∀ m ∈ members, m.status = .pending ∨ m.status = .retry) ∧
  ∃ m ∈ members, m.nextAttemptAt ≤ now

theorem eligibility_exact (now : Nat) (members : List Member) :
    unitEligible now members = true ↔ readyAndDue now members := by
  have ready (s : DeliveryStatus) :
      isReadyStatus s = true ↔ s = .pending ∨ s = .retry := by
    cases s <;> decide
  simp [unitEligible, allReady, anyDue, isDue, readyAndDue, ready]

theorem eligible_claim_all (now : Nat) (members : List Member)
    (h : readyAndDue now members) :
    applyUnitClaim now members =
      members.map (fun m => { m with status := .leased, claimed := true }) := by
  rw [applyUnitClaim, ite_eq_left ((eligibility_exact now members).mpr h)]

theorem ineligible_unchanged (now : Nat) (members : List Member)
    (h : ¬readyAndDue now members) : applyUnitClaim now members = members := by
  rw [applyUnitClaim, ite_eq_right (mt (eligibility_exact now members).mp h)]

end SendUnitClaimAtomicity
