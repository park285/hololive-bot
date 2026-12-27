---- MODULE AlarmDispatchClaim ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Mutation, Workers, Members, NoWorker, LastTick, LeaseTTL, StaleAfter
VARIABLES clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
          pc, claimClock, unitLock, calls, invalidBegin, invalidSettlement,
          version, nextAt, snapVersion, futureRetryClaimed, invalidRelease, roomPaused

vars == <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
          pc, claimClock, unitLock, calls, invalidBegin, invalidSettlement,
          version, nextAt, snapVersion, futureRetryClaimed, invalidRelease, roomPaused>>

rowVars == <<version, nextAt, snapVersion, futureRetryClaimed, invalidRelease, roomPaused>>
Sym == Permutations(Workers) \cup Permutations(Members)

Init == /\ clock = 0
        /\ status = [m \in Members |-> "retry"]
        /\ lockedBy = [m \in Members |-> NoWorker]
        /\ expiresAt = [m \in Members |-> 0]
        /\ sendingStartedAt = [m \in Members |-> 0]
        /\ sentAtSet = [m \in Members |-> FALSE]
        /\ pc = [w \in Workers |-> "ready"]
        /\ claimClock = [w \in Workers |-> 0]
        /\ unitLock = NoWorker
        /\ calls = {}
        /\ invalidBegin = FALSE
        /\ invalidSettlement = FALSE
        /\ version = [m \in Members |-> 0]
        /\ nextAt = [m \in Members |-> 0]
        /\ snapVersion = [w \in Workers |-> [m \in Members |-> 0]]
        /\ futureRetryClaimed = FALSE
        /\ invalidRelease = FALSE
        /\ roomPaused = FALSE

ClockTick == /\ clock < LastTick /\ clock' = clock + 1
             /\ UNCHANGED <<status, lockedBy, expiresAt, sendingStartedAt, sentAtSet, pc,
                            claimClock, unitLock, calls, invalidBegin, invalidSettlement>>
             /\ UNCHANGED rowVars

BumpMemberFuture(m) ==
    /\ status[m] = "retry"
    /\ nextAt[m] = 0
    /\ version' = [version EXCEPT ![m] = @ + 1]
    /\ nextAt' = [nextAt EXCEPT ![m] = LastTick + 1]
    /\ UNCHANGED <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet, pc,
                   claimClock, unitLock, calls, invalidBegin, invalidSettlement,
                   snapVersion, futureRetryClaimed, invalidRelease, roomPaused>>

ClaimSnapshot(w) == /\ pc[w] = "ready"
                    /\ \A m \in Members : status[m] \in {"pending", "retry"}
                    /\ \E m \in Members : nextAt[m] <= LastTick
                    /\ pc' = [pc EXCEPT ![w] = "snapshot"]
                    /\ snapVersion' = [snapVersion EXCEPT ![w] = version]
                    /\ UNCHANGED <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
                                   claimClock, unitLock, calls, invalidBegin, invalidSettlement>>
                    /\ UNCHANGED <<version, nextAt, futureRetryClaimed, invalidRelease, roomPaused>>

SampleClaimClock(w) == /\ pc[w] = "snapshot"
                       /\ claimClock' = [claimClock EXCEPT ![w] = clock]
                       /\ pc' = [pc EXCEPT ![w] = "candidate"]
                       /\ UNCHANGED <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
                                      unitLock, calls, invalidBegin, invalidSettlement>>
                       /\ UNCHANGED rowVars

LockSendUnit(w) == /\ pc[w] = "candidate" /\ unitLock = NoWorker /\ unitLock' = w
                   /\ pc' = [pc EXCEPT ![w] = "picked"]
                   /\ UNCHANGED <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
                                  claimClock, calls, invalidBegin, invalidSettlement>>
                   /\ UNCHANGED rowVars

SkipLocked(w) == /\ pc[w] = "candidate" /\ unitLock # NoWorker
                 /\ pc' = [pc EXCEPT ![w] = "done"]
                 /\ UNCHANGED <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
                                claimClock, unitLock, calls, invalidBegin, invalidSettlement>>
                 /\ UNCHANGED rowVars

RowClaimableAt(w, m) ==
    /\ status[m] \in {"pending", "retry"}
    /\ (version[m] = snapVersion[w][m] \/ nextAt[m] <= claimClock[w])

AllReady == \A m \in Members : status[m] \in {"pending", "retry"}
AnyDue(w) == \E m \in Members : nextAt[m] <= claimClock[w]

ClaimableAt(w) ==
    IF Mutation = "SplitUnitClaim"
       THEN \E m \in Members : RowClaimableAt(w, m)
    ELSE IF Mutation = "StaleFutureClaim"
       THEN AllReady
    ELSE IF Mutation = "SkipStatusRecheck"
       THEN AnyDue(w)
       ELSE AllReady /\ AnyDue(w)

WillClaim(w, m) ==
    IF Mutation = "SplitUnitClaim"
       THEN RowClaimableAt(w, m)
       ELSE ClaimableAt(w)

ClaimDue(w) == /\ pc[w] = "picked" /\ unitLock = w /\ ClaimableAt(w)
               /\ status' = [m \in Members |-> IF WillClaim(w, m) THEN "leased" ELSE status[m]]
               /\ lockedBy' = [m \in Members |-> IF WillClaim(w, m) THEN w ELSE lockedBy[m]]
               /\ expiresAt' = [m \in Members |-> IF WillClaim(w, m) THEN claimClock[w] + LeaseTTL ELSE expiresAt[m]]
               /\ unitLock' = NoWorker /\ pc' = [pc EXCEPT ![w] = "claimed"]
               /\ version' = [m \in Members |-> IF WillClaim(w, m) THEN version[m] + 1 ELSE version[m]]
               /\ futureRetryClaimed' = (futureRetryClaimed \/ (\A m \in Members : nextAt[m] > claimClock[w]))
               /\ UNCHANGED <<clock, sendingStartedAt, sentAtSet, claimClock, calls, invalidBegin, invalidSettlement>>
               /\ UNCHANGED <<nextAt, snapVersion, invalidRelease, roomPaused>>

SkipUnclaimable(w) == /\ pc[w] = "picked" /\ unitLock = w /\ ~ClaimableAt(w)
                      /\ unitLock' = NoWorker /\ pc' = [pc EXCEPT ![w] = "done"]
                      /\ UNCHANGED <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
                                     claimClock, calls, invalidBegin, invalidSettlement>>
                      /\ UNCHANGED rowVars

BeginSendRequest(w) == /\ pc[w] = "claimed" /\ unitLock = NoWorker
                       /\ \A m \in Members : status[m] = "leased" /\ lockedBy[m] = w
                           /\ (expiresAt[m] > clock \/ (Mutation = "BeginAtExpiry" /\ expiresAt[m] = clock))
                       /\ status' = [m \in Members |-> "sending"]
                       /\ sendingStartedAt' = [m \in Members |-> clock]
                       /\ expiresAt' = [m \in Members |-> clock + LeaseTTL]
                       /\ pc' = [pc EXCEPT ![w] = "authorized"]
                       /\ invalidBegin' = (\E m \in Members : lockedBy[m] # w \/ expiresAt[m] <= clock \/ status[m] # "leased")
                       /\ UNCHANGED <<clock, lockedBy, sentAtSet, claimClock, unitLock, calls, invalidSettlement>>
                       /\ version' = [m \in Members |-> version[m] + 1]
                       /\ UNCHANGED <<nextAt, snapVersion, futureRetryClaimed, invalidRelease, roomPaused>>

SendPinnedRequest(w) == /\ pc[w] = "authorized" /\ calls' = calls \cup {w}
                        /\ pc' = [pc EXCEPT ![w] = "sentRequest"]
                        /\ UNCHANGED <<clock, status, lockedBy, expiresAt, sendingStartedAt, sentAtSet,
                                       claimClock, unitLock, invalidBegin, invalidSettlement>>
                        /\ UNCHANGED rowVars

SettleSend(w) ==
    /\ pc[w] = "sentRequest" /\ unitLock = NoWorker
    /\ Mutation = "SettleWithoutSendingFence" \/ (\A m \in Members : status[m] = "sending" /\ lockedBy[m] = w)
    /\ \E result \in {"sent", "cancelled"} :
         /\ status' = [m \in Members |-> result]
         /\ sentAtSet' = [m \in Members |-> result = "sent"]
         /\ roomPaused' = (result = "cancelled" /\ Mutation # "SkipRoomPause")
    /\ lockedBy' = [m \in Members |-> NoWorker]
    /\ expiresAt' = [m \in Members |-> 0]
    /\ pc' = [pc EXCEPT ![w] = "done"]
    /\ invalidSettlement' = (\E m \in Members : lockedBy[m] # w \/ status[m] # "sending")
    /\ UNCHANGED <<clock, sendingStartedAt, claimClock, unitLock, calls, invalidBegin>>
    /\ version' = [m \in Members |-> version[m] + 1]
    /\ UNCHANGED <<nextAt, snapVersion, futureRetryClaimed, invalidRelease>>

HeldBy(w, m) == status[m] = "leased" /\ (lockedBy[m] = w \/ Mutation = "ReleaseWithoutOwner")

ReleaseLeased(w) == /\ pc[w] = "claimed"
                    /\ status' = [m \in Members |-> IF HeldBy(w, m) THEN "retry" ELSE status[m]]
                    /\ lockedBy' = [m \in Members |-> IF HeldBy(w, m) THEN NoWorker ELSE lockedBy[m]]
                    /\ expiresAt' = [m \in Members |-> IF HeldBy(w, m) THEN 0 ELSE expiresAt[m]]
                    /\ nextAt' = [m \in Members |-> IF HeldBy(w, m) THEN clock ELSE nextAt[m]]
                    /\ version' = [m \in Members |-> IF HeldBy(w, m) THEN version[m] + 1 ELSE version[m]]
                    /\ pc' = [pc EXCEPT ![w] = "done"]
                    /\ invalidRelease' = (invalidRelease \/ \E m \in Members : HeldBy(w, m) /\ lockedBy[m] # w)
                    /\ UNCHANGED <<clock, sendingStartedAt, sentAtSet, claimClock, unitLock,
                                   calls, invalidBegin, invalidSettlement>>
                    /\ UNCHANGED <<snapVersion, futureRetryClaimed, roomPaused>>

RecoverExpiredLeased == /\ unitLock = NoWorker /\ \E m \in Members : status[m] = "leased" /\ expiresAt[m] < clock
                        /\ status' = [m \in Members |-> IF status[m] = "leased" /\ expiresAt[m] < clock THEN "retry" ELSE status[m]]
                        /\ lockedBy' = [m \in Members |-> IF status[m] = "leased" /\ expiresAt[m] < clock THEN NoWorker ELSE lockedBy[m]]
                        /\ expiresAt' = [m \in Members |-> IF status[m] = "leased" /\ expiresAt[m] < clock THEN 0 ELSE expiresAt[m]]
                        /\ nextAt' = [m \in Members |-> IF status[m] = "leased" /\ expiresAt[m] < clock THEN clock ELSE nextAt[m]]
                        /\ version' = [m \in Members |-> IF status[m] = "leased" /\ expiresAt[m] < clock THEN version[m] + 1 ELSE version[m]]
                        /\ UNCHANGED <<clock, sendingStartedAt, sentAtSet, pc, claimClock, unitLock,
                                       calls, invalidBegin, invalidSettlement>>
                        /\ UNCHANGED <<snapVersion, futureRetryClaimed, invalidRelease, roomPaused>>

QuarantineStaleSending == /\ unitLock = NoWorker
                          /\ \E m \in Members : status[m] = "sending" /\ clock > sendingStartedAt[m] + StaleAfter
                          /\ status' = [m \in Members |-> IF status[m] = "sending" THEN "quarantined" ELSE status[m]]
                          /\ lockedBy' = [m \in Members |-> IF status[m] = "sending" THEN NoWorker ELSE lockedBy[m]]
                          /\ expiresAt' = [m \in Members |-> IF status[m] = "sending" THEN 0 ELSE expiresAt[m]]
                          /\ version' = [m \in Members |-> IF status[m] = "sending" THEN version[m] + 1 ELSE version[m]]
                          /\ UNCHANGED <<clock, sendingStartedAt, sentAtSet, pc, claimClock, unitLock,
                                         calls, invalidBegin, invalidSettlement>>
                          /\ UNCHANGED <<nextAt, snapVersion, futureRetryClaimed, invalidRelease, roomPaused>>

Next == \/ ClockTick \/ RecoverExpiredLeased \/ QuarantineStaleSending
        \/ \E m \in Members : BumpMemberFuture(m)
        \/ \E w \in Workers : ClaimSnapshot(w) \/ SampleClaimClock(w) \/ LockSendUnit(w) \/ SkipLocked(w)
                              \/ ClaimDue(w) \/ SkipUnclaimable(w) \/ BeginSendRequest(w) \/ SendPinnedRequest(w) \/ SettleSend(w)
                              \/ ReleaseLeased(w)
        \/ UNCHANGED vars

Spec == Init /\ [][Next]_vars
SendNeedsLiveLease == ~invalidBegin
SettlementNeedsSendingOwner == ~invalidSettlement
SettledStaysSent == \A m \in Members : sentAtSet[m] => status[m] = "sent"
RoomPauseMatchesCancellation == \A m \in Members : roomPaused <=> status[m] = "cancelled"
AtMostOneTransportCall == Cardinality(calls) <= 1
StaleClaimLeavesFutureRetry == ~futureRetryClaimed
ReleaseNeedsLeaseOwner == ~invalidRelease
UnitAtomic == \A m1, m2 \in Members :
    status[m1] = status[m2] /\ lockedBy[m1] = lockedBy[m2]
====
