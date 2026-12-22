---- MODULE Lock ----
\* A lock that two clients call. Every client makes every call in every state, so a call
\* that is refused is a step too, and `answer` says how it was answered.
VARIABLES holder, waiting, answer

Clients == {"a", "b"}
vars == <<holder, waiting, answer>>

TypeOK == /\ holder \in Clients \cup {"none"}
          /\ waiting \subseteq Clients
          /\ answer \in {"none", "ok", "wait", "not_held", "held_already"}

Init == holder = "none" /\ waiting = {} /\ answer = "none"

Acquire(c) ==
  \/ /\ holder = "none" /\ holder' = c /\ waiting' = waiting \ {c} /\ answer' = "ok"
  \/ /\ holder = c /\ answer' = "held_already" /\ UNCHANGED <<holder, waiting>>
  \/ /\ holder \notin {"none", c} /\ waiting' = waiting \cup {c} /\ answer' = "wait"
     /\ UNCHANGED holder

Release(c) ==
  \/ /\ holder = c /\ holder' = "none" /\ answer' = "ok" /\ UNCHANGED waiting
  \/ /\ holder # c /\ answer' = "not_held" /\ UNCHANGED <<holder, waiting>>

Next == \E c \in Clients : Acquire(c) \/ Release(c)
Spec == Init /\ [][Next]_vars
====
