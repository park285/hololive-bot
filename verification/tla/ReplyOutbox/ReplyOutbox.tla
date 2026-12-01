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
IrisStates == {"none", "pending", "completed", "failed"}
Verdicts == {"none", "completed", "failed"}
NoSub == [row |-> 1, ph |-> "free", att |-> 0, res |-> "none"]
NoChk == [row |-> 1, ph |-> "free", fresh |-> FALSE, req |-> 0, att |-> 0, grants |-> 0, hexp |-> FALSE]

VARIABLES st, tok, att, grants, req, expired, sub, chk, iris, granted, holding, verdict, attAtHorizon

vars == <<st, tok, att, grants, req, expired, sub, chk, iris, granted, holding, verdict, attAtHorizon>>
rowVars == <<st, tok, att, grants, req>>
ghostVars == <<granted, holding, verdict, attAtHorizon>>

Init ==
    /\ st = [r \in Rows |-> "pending"]
    /\ tok = [r \in Rows |-> 0]
    /\ att = [r \in Rows |-> 0]
    /\ grants = [r \in Rows |-> 0]
    /\ req = [r \in Rows |-> 0]
    /\ expired = [r \in Rows |-> FALSE]
    /\ sub = [t \in Tokens |-> NoSub]
    /\ chk = [c \in Checks |-> NoChk]
    /\ iris = [q \in Tokens |-> "none"]
    /\ granted = [r \in Rows |-> FALSE]
    /\ holding = [t \in Tokens |-> FALSE]
    /\ verdict = [r \in Rows |-> "none"]
    /\ attAtHorizon = [r \in Rows |-> 0]

Eligible(r) == st[r] \in Ready /\ \A p \in Rows : p < r => st[p] \notin PredecessorBlocking

SafetyExpired(r) == att[r] >= MaxAttempts + grants[r] \/ expired[r]

Touched(r) == [c \in Checks |-> IF chk[c].row = r THEN [chk[c] EXCEPT !.fresh = FALSE] ELSE chk[c]]

ClaimSafetyReview(r) ==
    /\ Eligible(r)
    /\ SafetyExpired(r)
    /\ st' = [st EXCEPT ![r] = "manual_review"]
    /\ tok' = [tok EXCEPT ![r] = 0]
    /\ chk' = Touched(r)
    /\ UNCHANGED <<att, grants, req, expired, sub, iris, ghostVars>>

Claim(t, r) ==
    /\ sub[t].ph = "free"
    /\ Eligible(r)
    /\ ~SafetyExpired(r)
    /\ st' = [st EXCEPT ![r] = "submitting"]
    /\ tok' = [tok EXCEPT ![r] = t]
    /\ att' = [att EXCEPT ![r] = @ + 1]
    /\ chk' = Touched(r)
    /\ sub' = [sub EXCEPT ![t] = [row |-> r, ph |-> "sending", att |-> att[r] + 1, res |-> "none"]]
    /\ holding' = [holding EXCEPT ![t] = TRUE]
    /\ UNCHANGED <<grants, req, expired, iris, granted, verdict, attAtHorizon>>

Dispatch(t) ==
    /\ sub[t].ph = "sending"
    /\ \E res \in DispatchResults : sub' = [sub EXCEPT ![t].ph = "result", ![t].res = res]
    /\ UNCHANGED <<rowVars, expired, chk, iris, ghostVars>>

DispatchStatus(res, a) ==
    CASE res = "accepted" -> "accepted"
      [] res = "unknown" -> IF a >= MaxAttempts THEN "manual_review" ELSE "unknown"
      [] res = "invalid" -> "manual_review"
      [] res = "retryable" -> IF a >= MaxAttempts THEN "dead" ELSE "retryable"
      [] OTHER -> "dead"

SettleSubmit(t) ==
    LET r == sub[t].row
        status == DispatchStatus(sub[t].res, sub[t].att)
        reuse == req[r] # 0 /\ iris[req[r]] \in {"pending", "completed"}
    IN
    /\ sub[t].ph = "result"
    /\ sub' = [sub EXCEPT ![t].ph = "done"]
    /\ holding' = [holding EXCEPT ![t] = FALSE]
    /\ IF tok[r] = t /\ st[r] = "submitting"
          THEN /\ st' = [st EXCEPT ![r] = status]
               /\ tok' = [tok EXCEPT ![r] = 0]
               /\ chk' = Touched(r)
               /\ IF status = "accepted" /\ ~reuse
                     THEN /\ req' = [req EXCEPT ![r] = t]
                          /\ iris' = [iris EXCEPT ![t] = "pending"]
                          /\ verdict' = [verdict EXCEPT ![r] = "none"]
                     ELSE UNCHANGED <<req, iris, verdict>>
          ELSE UNCHANGED <<st, tok, chk, req, iris, verdict>>
    /\ UNCHANGED <<att, grants, expired, granted, attAtHorizon>>

ReclaimExpired(r) ==
    /\ st[r] = "submitting"
    /\ st' = [st EXCEPT ![r] = IF ~expired[r] /\ att[r] < MaxAttempts + grants[r] THEN "pending" ELSE "manual_review"]
    /\ tok' = [tok EXCEPT ![r] = 0]
    /\ chk' = Touched(r)
    /\ holding' = [holding EXCEPT ![tok[r]] = FALSE]
    /\ UNCHANGED <<att, grants, req, expired, sub, iris, granted, verdict, attAtHorizon>>

HandoffClaim(c, r) ==
    /\ chk[c].ph = "free"
    /\ st[r] = "accepted"
    /\ tok[r] = 0
    /\ chk' = [d \in Checks |-> IF d = c
                    THEN [row |-> r, ph |-> "checking", fresh |-> TRUE, req |-> req[r],
                          att |-> att[r], grants |-> grants[r], hexp |-> expired[r]]
                    ELSE Touched(r)[d]]
    /\ UNCHANGED <<st, tok, att, grants, req, expired, sub, iris, ghostVars>>

HandoffDecision(k, obs) ==
    CASE obs = "completed" -> "handoff_completed"
      [] obs = "failed" -> IF ~k.hexp /\ k.att < MaxAttempts + k.grants THEN "retryable" ELSE "dead"
      [] obs = "pending" -> "reschedule"
      [] OTHER -> "manual_review"

HandoffSettle(c) ==
    LET k == chk[c]
        r == k.row
    IN
    /\ k.ph = "checking"
    /\ \E obs \in {iris[k.req], "unknown"} :
          LET decision == HandoffDecision(k, obs) IN
          IF st[r] = "accepted" /\ tok[r] = 0 /\ k.fresh /\ req[r] = k.req
             THEN /\ st' = IF decision = "reschedule" THEN st ELSE [st EXCEPT ![r] = decision]
                  /\ chk' = [d \in Checks |-> IF d = c THEN [chk[c] EXCEPT !.ph = "done"] ELSE Touched(r)[d]]
                  /\ verdict' = IF obs \in {"completed", "failed"} THEN [verdict EXCEPT ![r] = obs] ELSE verdict
             ELSE /\ chk' = [chk EXCEPT ![c].ph = "done"]
                  /\ UNCHANGED <<st, verdict>>
    /\ UNCHANGED <<tok, att, grants, req, expired, sub, iris, granted, holding, attAtHorizon>>

GrantReplay(r) ==
    /\ st[r] = "manual_review"
    /\ grants[r] < MaxGrants
    /\ st' = [st EXCEPT ![r] = "pending"]
    /\ tok' = [tok EXCEPT ![r] = 0]
    /\ grants' = [grants EXCEPT ![r] = @ + 1]
    /\ chk' = Touched(r)
    /\ granted' = [granted EXCEPT ![r] = TRUE]
    /\ UNCHANGED <<att, req, expired, sub, iris, holding, verdict, attAtHorizon>>

HorizonPasses(r) ==
    /\ att[r] >= 1
    /\ ~expired[r]
    /\ expired' = [expired EXCEPT ![r] = TRUE]
    /\ attAtHorizon' = [attAtHorizon EXCEPT ![r] = att[r]]
    /\ UNCHANGED <<rowVars, sub, chk, iris, granted, holding, verdict>>

IrisFinishes(q) ==
    /\ iris[q] = "pending"
    /\ \E s \in {"completed", "failed"} : iris' = [iris EXCEPT ![q] = s]
    /\ UNCHANGED <<rowVars, expired, sub, chk, ghostVars>>

Next ==
    \/ \E r \in Rows : ClaimSafetyReview(r) \/ ReclaimExpired(r) \/ GrantReplay(r) \/ HorizonPasses(r)
    \/ \E t \in Tokens, r \in Rows : Claim(t, r)
    \/ \E t \in Tokens : Dispatch(t) \/ SettleSubmit(t) \/ IrisFinishes(t)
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
    /\ iris \in [Tokens -> IrisStates]
    /\ granted \in [Rows -> BOOLEAN]
    /\ holding \in [Tokens -> BOOLEAN]
    /\ verdict \in [Rows -> Verdicts]
    /\ attAtHorizon \in [Rows -> 0..3]

ClaimHolderKeepsRow ==
    \A t \in Tokens : holding[t] => st[sub[t].row] = "submitting" /\ tok[sub[t].row] = t

HandoffVerdictMatchesIris ==
    \A r \in Rows : verdict[r] # "none" => iris[req[r]] = verdict[r]

RoomOrder ==
    \A p, r \in Rows : (p < r /\ st[r] \in InFlight /\ st[p] \in Active) => granted[p]

AttemptsBounded == \A r \in Rows : att[r] <= MaxAttempts + grants[r]

NoAttemptAfterHorizon == \A r \in Rows : expired[r] => att[r] = attAtHorizon[r]
====
