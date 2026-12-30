--------------------------- MODULE Spike1178 ---------------------------
(***************************************************************************)
(* SPDX-License-Identifier: AGPL-3.0 *)
(* Copyright (C) 2024-2026 Breakdown RS Contributors *)
(* Co-authored-by: deepseek-v4.1-flash (opencode-go) *)

(* Spike #1178 — TLA+ counterpart of the stateright model: AI-import       *)
(* worker lease + heartbeat + retry loop + shared provider breaker.        *)
(* Same parameters, same bound (MAX_NOW = 12 ticks), same monitors.        *)
(***************************************************************************)
EXTENDS Integers, FiniteSets, TLC

CONSTANTS W, LEASE, THRESHOLD, MAX_ATTEMPT, MAX_JOB_RETRIES, CAS_ATTEMPTS,
          TRIAL_WINDOW, PROBE_LEASE, STABLE_WINDOW, MAX_NOW

VARIABLE state

NONE == -1   (* typed sentinel: nil for optional tick fields *)
NONE_S == "none"   (* nil for the string-valued worker fields kind/term *)
NONE_OWNER == -1

max(a, b) == IF a > b THEN a ELSE b

min_open(flap) == IF flap >= 5 THEN 30 ELSE 2 ^ flap

flap_on_open(closedAt, now, cur) ==
  IF closedAt # NONE /\ now - closedAt < STABLE_WINDOW THEN cur + 1 ELSE 0

probe_at(now, flap, stored) ==
  max(now + min_open(flap), IF stored # NONE /\ stored > now THEN stored ELSE 0)

(* --- the pure breaker state machine (mirrors core::ai::provider_health) --- *)
on_failure(br, now) ==
  IF br.state = "half_open" THEN
    LET f == br.flap + 1 IN
    [state |-> "open", cf |-> br.cf + 1, flap |-> f,
     retryAt |-> probe_at(now, f, br.retryAt), opened |-> TRUE, closed |-> FALSE]
  ELSE IF br.state = "open" THEN
    [state |-> "open", cf |-> br.cf + 1, flap |-> br.flap,
     retryAt |-> probe_at(now, br.flap, br.retryAt), opened |-> FALSE, closed |-> FALSE]
  ELSE
    LET cf1 == br.cf + 1 IN
    IF cf1 < THRESHOLD THEN
      [state |-> "closed", cf |-> cf1, flap |-> br.flap,
       retryAt |-> NONE, opened |-> FALSE, closed |-> FALSE]
    ELSE
      LET f == flap_on_open(br.closedAt, now, br.flap) IN
      [state |-> "open", cf |-> cf1, flap |-> f,
       retryAt |-> probe_at(now, f, br.retryAt), opened |-> TRUE, closed |-> FALSE]

on_success(br) ==
  [state |-> "closed", cf |-> 0, flap |-> br.flap,
   retryAt |-> NONE, opened |-> FALSE, closed |-> TRUE]

on_probe_failure(br, now) ==
  [state |-> "open", cf |-> br.cf, flap |-> br.flap,
   retryAt |-> now + min_open(br.flap), opened |-> FALSE, closed |-> FALSE]

wrec(p, l, a, t, k, o, tm) ==
  [phase |-> p, lost |-> l, attempt |-> a, tries |-> t, kind |-> k,
   observed |-> o, term |-> tm]

Init ==
  /\ state = [
       now |-> 0,
       job |-> [status |-> "pending", owner |-> NONE_OWNER, leaseExpires |-> NONE,
                nextAttempt |-> NONE, holdUntil |-> NONE, retries |-> 0],
       br |-> [state |-> "closed", cf |-> 0, flap |-> 0, closedAt |-> NONE,
               retryAt |-> NONE, trial |-> FALSE, probeLease |-> FALSE,
               probeStarted |-> NONE],
       w |-> [x \in W |-> wrec("idle", FALSE, 0, 0, NONE_S, NONE, NONE_S)],
       probe |-> NONE,
       paidAfterLoss |-> FALSE,
       paidExpiredLease |-> FALSE,
       inflightOverlap |-> FALSE,
       staleOverwrite |-> FALSE,
       staleCas |-> FALSE,
       illegalFlap |-> FALSE
     ]

active(p) == p.phase # "idle" /\ p.phase # "done"

jobRunnable(j, now) ==
  j.status = "pending"
  \/ (j.status = "failed" /\ (j.nextAttempt = NONE \/ j.nextAttempt <= now))
  \/ (j.status = "running" /\ j.leaseExpires # NONE /\ j.leaseExpires <= now)

isDonor(j) == j.status = "failed" /\ j.holdUntil # NONE

admitsClaim(br) == br.state = "closed" \/ (br.state = "half_open" /\ br.trial)

admitsPaid(br) == br.state = "closed" \/ br.state = "half_open"

probeLeaseLive(br, now) ==
  br.probeStarted # NONE /\ br.probeStarted + PROBE_LEASE > now

due(br, now) == br.retryAt # NONE /\ br.retryAt <= now

inflightCount(w) == Cardinality({x \in W : w[x].phase = "inflight"})

(* --- clock + heartbeats ---------------------------------------------------- *)
TickCommon(failed) ==
  /\ state.now < MAX_NOW
  /\ LET s == state
         acts(x) == active(s.w[x]) /\ ~s.w[x].lost /\ x # failed
         ownerRenews == \E x \in W : acts(x) /\ s.job.status = "running" /\ s.job.owner = x
         lostSet == {x \in W : acts(x) /\ ~(s.job.status = "running" /\ s.job.owner = x)}
     IN state' = [s EXCEPT
          !.now = s.now + 1,
          !.job.leaseExpires = IF ownerRenews THEN s.now + 1 + LEASE ELSE s.job.leaseExpires,
          !.w = [x \in W |-> IF x \in lostSet
                            THEN [s.w[x] EXCEPT !.lost = TRUE]
                            ELSE s.w[x]]]

Tick == TickCommon(NONE)
TickHbFailed(x) == TickCommon(x)

(* --- worker loop ----------------------------------------------------------- *)
Claim(x) ==
  /\ state.w[x].phase = "idle"
  /\ jobRunnable(state.job, state.now)
  /\ admitsClaim(state.br)
  /\ state' = [state EXCEPT
        !.job.status = "running",
        !.job.owner = x,
        !.job.leaseExpires = state.now + LEASE,
        !.job.holdUntil = NONE,
        !.w = [state.w EXCEPT
                ![x] = wrec("loop", FALSE, 0, 0, NONE_S, NONE, NONE_S)]]

AbandonLost(x) ==
  /\ state.w[x].phase = "loop"
  /\ state.w[x].lost
  /\ state' = [state EXCEPT
        !.w = [state.w EXCEPT ![x] = [state.w[x] EXCEPT !.phase = "done"]]]

AdmitRefused(x) ==
  /\ state.w[x].phase = "loop"
  /\ ~state.w[x].lost
  /\ ~admitsPaid(state.br)
  /\ state' = [state EXCEPT
        !.w = [state.w EXCEPT ![x] = [state.w[x] EXCEPT !.phase = "terminal", !.term = "held"]]]

PaidCallStart(x) ==
  /\ state.w[x].phase = "loop"
  /\ ~state.w[x].lost
  /\ admitsPaid(state.br)
  /\ LET s == state
         staleOwn == s.job.status # "running" \/ s.job.owner # x
         expired == ~staleOwn /\ (s.job.leaseExpires = NONE \/ s.job.leaseExpires <= s.now)
     IN state' = [s EXCEPT
          !.w = [s.w EXCEPT ![x] = [s.w[x] EXCEPT !.phase = "inflight"]],
          !.paidAfterLoss = s.paidAfterLoss \/ staleOwn,
          !.paidExpiredLease = s.paidExpiredLease \/ expired,
          !.inflightOverlap = s.inflightOverlap \/ (inflightCount(s.w) + 1 > 1)]

CallReturn(x, out) ==
  /\ state.w[x].phase = "inflight"
  /\ LET s == state
         nw ==
           IF out = "success" THEN [s.w[x] EXCEPT !.phase = "casRead", !.kind = "success", !.tries = 0]
           ELSE IF out = "retryable" THEN [s.w[x] EXCEPT !.phase = "casRead", !.kind = "failure", !.tries = 0]
           ELSE [s.w[x] EXCEPT !.phase = "terminal", !.term = "failed"]
     IN state' = [s EXCEPT !.w = [s.w EXCEPT ![x] = nw]]

CasRead(x) ==
  /\ state.w[x].phase = "casRead"
  /\ state.w[x].tries < CAS_ATTEMPTS
  /\ LET s == state
         nw == [s.w[x] EXCEPT
                  !.phase = "casPending",
                  !.observed = [state |-> s.br.state, cf |-> s.br.cf, flap |-> s.br.flap,
                                closedAt |-> s.br.closedAt, retryAt |-> s.br.retryAt]]
     IN state' = [s EXCEPT !.w = [s.w EXCEPT ![x] = nw]]

CasApply(x) ==
  /\ state.w[x].phase = "casPending"
  /\ LET s == state
         obs == s.w[x].observed
         dec == IF s.w[x].kind = "success" THEN on_success(obs) ELSE on_failure(obs, s.now)
         won == obs.state = s.br.state /\ obs.cf = s.br.cf
         newBr ==
           [state |-> dec.state,
            cf |-> dec.cf,
            flap |-> dec.flap,
            closedAt |-> IF dec.closed THEN s.now ELSE s.br.closedAt,
            retryAt |-> dec.retryAt,
            trial |-> IF dec.state = "half_open" THEN s.br.trial ELSE FALSE,
            probeLease |-> IF dec.closed THEN FALSE ELSE s.br.probeLease,
            probeStarted |-> IF dec.closed THEN NONE ELSE s.br.probeStarted]
         legalReset ==  ~((dec.flap < s.br.flap) /\
                          ~(s.br.state = "closed" /\ dec.state = "open" /\
                            (s.br.closedAt = NONE \/ s.now - s.br.closedAt >= STABLE_WINDOW)))
         wNext ==
           IF won THEN
             IF s.w[x].kind = "success" THEN
               wrec("terminal", s.w[x].lost, s.w[x].attempt, s.w[x].tries,
                    s.w[x].kind, s.w[x].observed, "succeeded")
             ELSE IF dec.opened THEN
               wrec("terminal", s.w[x].lost, s.w[x].attempt, s.w[x].tries,
                    s.w[x].kind, s.w[x].observed, "held")
             ELSE IF s.w[x].attempt >= MAX_ATTEMPT THEN
               wrec("terminal", s.w[x].lost, s.w[x].attempt, s.w[x].tries,
                    s.w[x].kind, s.w[x].observed, "failed")
             ELSE
               wrec("backoff", s.w[x].lost, s.w[x].attempt + 1, s.w[x].tries,
                    s.w[x].kind, s.now + 1, NONE_S)
           ELSE IF s.w[x].tries + 1 >= CAS_ATTEMPTS THEN
             IF s.w[x].kind = "success" THEN
               wrec("terminal", s.w[x].lost, s.w[x].attempt, s.w[x].tries + 1,
                    s.w[x].kind, s.w[x].observed, "succeeded")
             ELSE IF s.w[x].attempt >= MAX_ATTEMPT THEN
               wrec("terminal", s.w[x].lost, s.w[x].attempt, s.w[x].tries + 1,
                    s.w[x].kind, s.w[x].observed, "failed")
             ELSE
               wrec("backoff", s.w[x].lost, s.w[x].attempt + 1, s.w[x].tries + 1,
                    s.w[x].kind, s.now + 1, NONE_S)
           ELSE
             wrec("casRead", s.w[x].lost, s.w[x].attempt, s.w[x].tries + 1,
                  s.w[x].kind, s.w[x].observed, NONE_S)
     IN state' = IF won
        THEN [s EXCEPT
               !.br = newBr,
               !.probe = IF dec.closed THEN NONE ELSE s.probe,
               !.job.holdUntil = IF dec.closed /\ s.job.status = "failed"
                                 THEN NONE ELSE s.job.holdUntil,
               !.staleCas = s.staleCas \/
                              (obs.flap # s.br.flap \/ obs.closedAt # s.br.closedAt
                               \/ obs.retryAt # s.br.retryAt),
               !.illegalFlap = s.illegalFlap \/ ~legalReset,
               !.w = [s.w EXCEPT ![x] = wNext]]
        ELSE [s EXCEPT !.w = [s.w EXCEPT ![x] = wNext]]

BackoffDone(x) ==
  /\ state.w[x].phase = "backoff"
  /\ state.now >= state.w[x].observed   (* observed carries the backoff deadline *)
  /\ state' = [state EXCEPT
        !.w = [state.w EXCEPT ![x] = [state.w[x] EXCEPT !.phase = "loop", !.observed = NONE, !.term = NONE_S]]]

TerminalWrite(x) ==
  /\ state.w[x].phase = "terminal"
  /\ LET s == state
         fence == s.job.status = "running" /\ s.job.owner = x
         nj ==
           IF s.w[x].term = "succeeded" THEN
             [s.job EXCEPT !.status = "succeeded", !.owner = NONE,
                         !.leaseExpires = NONE, !.holdUntil = NONE, !.nextAttempt = NONE]
           ELSE IF s.w[x].term = "failed" THEN
             [s.job EXCEPT !.retries = s.job.retries + 1, !.owner = NONE,
                         !.leaseExpires = NONE, !.holdUntil = NONE,
                         !.status = IF s.job.retries + 1 >= MAX_JOB_RETRIES THEN "dead" ELSE "failed",
                         !.nextAttempt = IF s.job.retries + 1 >= MAX_JOB_RETRIES THEN NONE ELSE s.now + 1]
           ELSE
             [s.job EXCEPT !.status = "failed", !.owner = NONE, !.leaseExpires = NONE,
                         !.holdUntil = IF s.br.retryAt = NONE THEN s.now + 1 ELSE s.br.retryAt,
                         !.nextAttempt = IF s.br.retryAt = NONE THEN s.now + 1 ELSE s.br.retryAt]
     IN state' = [s EXCEPT
          !.job = IF fence THEN nj ELSE s.job,
          !.w = [s.w EXCEPT ![x] = [s.w[x] EXCEPT !.phase = "done"]]]

(* --- provider watch sweep -------------------------------------------------- *)
BeginProbe ==
  /\ state.now < MAX_NOW  (* no time bound needed, kept for symmetry with the code *)
  /\ isDonor(state.job)
  /\ state.probe = NONE
  /\ ~probeLeaseLive(state.br, state.now)
  /\ ( (state.br.state = "open" /\ due(state.br, state.now))
       \/ (state.br.state = "half_open" /\ (~state.br.trial \/ due(state.br, state.now))) )
  /\ state' = [state EXCEPT
        !.probe = state.now,
        !.br = [state.br EXCEPT !.state = "half_open",
                                !.probeLease = TRUE,
                                !.probeStarted = state.now]]

FinishProbe(usable) ==
  /\ state.probe # NONE
  /\ LET s == state
         fenced == s.br.probeLease /\ s.br.probeStarted = s.probe
         newBr ==
           IF usable THEN
             [s.br EXCEPT !.state = "half_open", !.cf = 0, !.retryAt = s.now,
                         !.trial = FALSE, !.probeLease = FALSE, !.probeStarted = NONE]
           ELSE
             LET dec == on_probe_failure(s.br, s.now) IN
             [s.br EXCEPT !.state = dec.state, !.cf = dec.cf, !.flap = dec.flap,
                         !.retryAt = dec.retryAt, !.trial = FALSE,
                         !.probeLease = FALSE, !.probeStarted = NONE]
     IN state' = [s EXCEPT
          !.probe = NONE,
          !.br = IF fenced THEN newBr ELSE s.br]

GrantTrial ==
  /\ isDonor(state.job)
  /\ state.br.state = "half_open"
  /\ ~state.br.trial
  /\ ~state.br.probeLease
  /\ due(state.br, state.now)
  /\ state' = [state EXCEPT
        !.br = [state.br EXCEPT !.trial = TRUE,
                                !.retryAt = state.now + TRIAL_WINDOW],
        !.job = [state.job EXCEPT !.nextAttempt = state.now]]

Next ==
  \/ Tick
  \/ \E x \in W : TickHbFailed(x)
  \/ \E x \in W : Claim(x)
  \/ \E x \in W : AbandonLost(x)
  \/ \E x \in W : AdmitRefused(x)
  \/ \E x \in W : PaidCallStart(x)
  \/ \E x \in W, out \in {"success", "retryable", "permanent"} : CallReturn(x, out)
  \/ \E x \in W : CasRead(x)
  \/ \E x \in W : CasApply(x)
  \/ \E x \in W : BackoffDone(x)
  \/ \E x \in W : TerminalWrite(x)
  \/ BeginProbe
  \/ \E usable \in {TRUE, FALSE} : FinishProbe(usable)
  \/ GrantTrial

Spec == Init /\ [][Next]_state

Bound == state.now <= MAX_NOW

P1 == ~state.paidAfterLoss
P2 == ~state.paidExpiredLease
P3 == ~state.staleOverwrite
P5 == ~state.staleCas
P6 == ~state.illegalFlap
P7 == ~state.inflightOverlap

====
