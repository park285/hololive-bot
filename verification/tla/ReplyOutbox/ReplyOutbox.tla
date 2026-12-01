---- MODULE ReplyOutbox ----
EXTENDS Naturals, FiniteSets

Rows == {1, 2}
Tokens == 1..3
Checks == 1..2
MaxAttempts == 2
MaxGrants == 1
Active == {"pending", "submitting", "accepted", "retryable", "unknown"}
PredecessorBlocking == Active
Ready == {"pending", "retryable", "unknown"}
InFlight == {"submitting", "accepted"}
Statuses == Active \cup {"handoff_completed", "dead", "conflict", "manual_review", "discarded"}
DispatchResults == {"accepted", "unknown", "invalid", "retryable", "fatal"}
IrisStates == {"completed", "failed", "pending", "unknown"}
NoSub == [row |-> 1, ph |-> "free", att |-> 0, res |-> "none"]
NoChk == [row |-> 1, ph |-> "free", fresh |-> FALSE, req |-> 0, att |-> 0, grants |-> 0, hexp |-> FALSE]

VARIABLES st, tok, att, grants, req, expired, sub, chk, granted, staleSubmit, staleCheck, lateClaim

vars == <<st, tok, att, grants, req, expired, sub, chk, granted, staleSubmit, staleCheck, lateClaim>>
rowVars == <<st, tok, att, grants, req>>
ghostVars == <<granted, staleSubmit, staleCheck, lateClaim>>

Init ==
    /\ st = [r \in Rows |-> "pending"]
    /\ tok = [r \in Rows |-> 0]
    /\ att = [r \in Rows |-> 0]
    /\ grants = [r \in Rows |-> 0]
    /\ req = [r \in Rows |-> 0]
    /\ expired = [r \in Rows |-> FALSE]
    /\ sub = [t \in Tokens |-> NoSub]
    /\ chk = [c \in Checks |-> NoChk]
    /\ granted = [r \in Rows |-> FALSE]
    /\ staleSubmit = FALSE
    /\ staleCheck = FALSE
    /\ lateClaim = FALSE

Eligible(r) == st[r] \in Ready /\ \A p \in Rows : p < r => st[p] \notin PredecessorBlocking

SafetyExpired(r) == att[r] >= MaxAttempts + grants[r] \/ expired[r]

Touched(r) == [c \in Checks |-> IF chk[c].row = r THEN [chk[c] EXCEPT !.fresh = FALSE] ELSE chk[c]]

ClaimSafetyReview(r) ==
    /\ Eligible(r)
    /\ SafetyExpired(r)
    /\ st' = [st EXCEPT ![r] = "manual_review"]
    /\ tok' = [tok EXCEPT ![r] = 0]
    /\ chk' = Touched(r)
    /\ UNCHANGED <<att, grants, req, expired, sub, ghostVars>>

Claim(t, r) ==
    /\ sub[t].ph = "free"
    /\ Eligible(r)
    /\ ~SafetyExpired(r)
    /\ st' = [st EXCEPT ![r] = "submitting"]
    /\ tok' = [tok EXCEPT ![r] = t]
    /\ att' = [att EXCEPT ![r] = @ + 1]
    /\ chk' = Touched(r)
    /\ sub' = [sub EXCEPT ![t] = [row |-> r, ph |-> "sending", att |-> att[r] + 1, res |-> "none"]]
    /\ lateClaim' = (lateClaim \/ expired[r])
    /\ UNCHANGED <<grants, req, expired, granted, staleSubmit, staleCheck>>

Dispatch(t) ==
    /\ sub[t].ph = "sending"
    /\ \E res \in DispatchResults : sub' = [sub EXCEPT ![t].ph = "result", ![t].res = res]
    /\ UNCHANGED <<rowVars, expired, chk, ghostVars>>

DispatchStatus(res, a) ==
    CASE res = "accepted" -> "accepted"
      [] res = "unknown" -> IF a >= MaxAttempts THEN "manual_review" ELSE "unknown"
      [] res = "invalid" -> "manual_review"
      [] res = "permanent" -> "conflict"
      [] res = "retryable" -> IF a >= MaxAttempts THEN "dead" ELSE "retryable"
      [] OTHER -> "dead"

SettleSubmit(t) ==
    LET r == sub[t].row
        status == DispatchStatus(sub[t].res, sub[t].att)
    IN
    /\ sub[t].ph = "result"
    /\ sub' = [sub EXCEPT ![t].ph = "done"]
    /\ IF tok[r] = t /\ st[r] = "submitting"
          THEN /\ st' = [st EXCEPT ![r] = status]
               /\ tok' = [tok EXCEPT ![r] = 0]
               /\ chk' = Touched(r)
               /\ req' = IF status = "accepted" THEN [req EXCEPT ![r] = t] ELSE req
               /\ staleSubmit' = (staleSubmit \/ tok[r] # t)
          ELSE UNCHANGED <<st, tok, chk, req, staleSubmit>>
    /\ UNCHANGED <<att, grants, expired, granted, staleCheck, lateClaim>>

ReclaimExpired(r) ==
    /\ st[r] = "submitting"
    /\ st' = [st EXCEPT ![r] = IF ~expired[r] /\ att[r] < MaxAttempts + grants[r] THEN "pending" ELSE "manual_review"]
    /\ tok' = [tok EXCEPT ![r] = 0]
    /\ chk' = Touched(r)
    /\ UNCHANGED <<att, grants, req, expired, sub, ghostVars>>

HandoffClaim(c, r) ==
    /\ chk[c].ph = "free"
    /\ st[r] = "accepted"
    /\ tok[r] = 0
    /\ chk' = [d \in Checks |-> IF d = c
                    THEN [row |-> r, ph |-> "checking", fresh |-> TRUE, req |-> req[r],
                          att |-> att[r], grants |-> grants[r], hexp |-> expired[r]]
                    ELSE Touched(r)[d]]
    /\ UNCHANGED <<st, tok, att, grants, req, expired, sub, ghostVars>>

HandoffDecision(k, iris) ==
    CASE iris = "completed" -> "handoff_completed"
      [] iris = "room_not_joined" -> "dead"
      [] iris = "failed" -> IF ~k.hexp /\ k.att < MaxAttempts + k.grants THEN "retryable" ELSE "dead"
      [] iris = "pending" -> "reschedule"
      [] OTHER -> "manual_review"

HandoffSettle(c) ==
    LET k == chk[c]
        r == k.row
    IN
    /\ k.ph = "checking"
    /\ \E iris \in IrisStates :
          LET decision == HandoffDecision(k, iris) IN
          IF st[r] = "accepted" /\ tok[r] = 0 /\ k.fresh /\ req[r] = k.req
             THEN /\ st' = IF decision = "reschedule" THEN st ELSE [st EXCEPT ![r] = decision]
                  /\ chk' = [d \in Checks |-> IF d = c THEN [chk[c] EXCEPT !.ph = "done"] ELSE Touched(r)[d]]
                  /\ staleCheck' = (staleCheck \/ req[r] # k.req)
             ELSE /\ chk' = [chk EXCEPT ![c].ph = "done"]
                  /\ UNCHANGED <<st, staleCheck>>
    /\ UNCHANGED <<tok, att, grants, req, expired, sub, granted, staleSubmit, lateClaim>>

GrantReplay(r) ==
    /\ st[r] = "manual_review"
    /\ grants[r] < MaxGrants
    /\ st' = [st EXCEPT ![r] = "pending"]
    /\ tok' = [tok EXCEPT ![r] = 0]
    /\ grants' = [grants EXCEPT ![r] = @ + 1]
    /\ chk' = Touched(r)
    /\ granted' = [granted EXCEPT ![r] = TRUE]
    /\ UNCHANGED <<att, req, expired, sub, staleSubmit, staleCheck, lateClaim>>

HorizonPasses(r) ==
    /\ att[r] >= 1
    /\ ~expired[r]
    /\ expired' = [expired EXCEPT ![r] = TRUE]
    /\ UNCHANGED <<rowVars, sub, chk, ghostVars>>

Next ==
    \/ \E r \in Rows : ClaimSafetyReview(r) \/ ReclaimExpired(r) \/ GrantReplay(r) \/ HorizonPasses(r)
    \/ \E t \in Tokens, r \in Rows : Claim(t, r)
    \/ \E t \in Tokens : Dispatch(t) \/ SettleSubmit(t)
    \/ \E c \in Checks, r \in Rows : HandoffClaim(c, r)
    \/ \E c \in Checks : HandoffSettle(c)

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ st \in [Rows -> Statuses]
    /\ tok \in [Rows -> {0} \cup Tokens]
    /\ att \in [Rows -> 0..3]
    /\ grants \in [Rows -> 0..MaxGrants]
    /\ req \in [Rows -> {0} \cup Tokens]
    /\ expired \in [Rows -> BOOLEAN]
    /\ \A t \in Tokens : sub[t].row \in Rows /\ sub[t].ph \in {"free", "sending", "result", "done"}
    /\ \A c \in Checks : chk[c].row \in Rows /\ chk[c].ph \in {"free", "checking", "done"} /\ chk[c].fresh \in BOOLEAN
    /\ granted \in [Rows -> BOOLEAN]
    /\ staleSubmit \in BOOLEAN /\ staleCheck \in BOOLEAN /\ lateClaim \in BOOLEAN

SubmitSettlementFenced == ~staleSubmit

HandoffSettlementFenced == ~staleCheck

RoomOrder ==
    \A p, r \in Rows : (p < r /\ st[r] \in InFlight /\ st[p] \in Active) => granted[p]

AttemptsBounded == \A r \in Rows : att[r] <= MaxAttempts + grants[r]

NoClaimAfterHorizon == ~lateClaim
====
