# Worked example: a policy as a state machine

In the syntax of [ADR 0080](../adr/0080-declared-types.md) and [0081](../adr/0081-exhaustive-match.md),
not built yet, so not run. The PIN lockout rules of `examples/rules/lockout.helix` (which mobile-os's auth service
runs, through `helix emit rust`), with the lock's states declared. The untyped file keeps
`{failures, wait_until}` and decides in `if` chains whether a guess may be checked; nothing in its
types says a waiting lock must not check a PIN, and `std.model` proves it after the fact over 951
reachable states. Here the states are variants and each transition names the state it starts
from and the states it may reach, so an illegal transition is an error where it is written.

```helix

## How long the lock screen refuses PIN guesses after wrong ones, as a state machine with declared
## states (ADR 0080-0082, syntax not yet built). The rules are examples/rules/lockout.helix's.
## `helix emit rust` reads the declared types as the service's enums: no `## rust:` lines needed.

export WIPE_AT = 10
export LONGEST = 3600000

## The lock. Times are a monotonic clock in milliseconds, passed in by the service.
export type Lock = Ready(failures: Int)                  # a PIN may be checked
                 | Waiting(failures: Int, until: Int)    # wrong PINs: no check before `until`
                 | Wiping                                # too many: the phone must be wiped

## What became of a guess.
export type Guess = Accepted | Rejected(wait: Int) | Refused(left: Int)

## What survives a restart: the count, and the wait still left.
export type Saved = {failures: Int, wait_left: Int}

fn wait_for(failures: Int) -> Int = if failures < 5 then 0 else if failures == 5 then 60000
  else if failures == 6 then 300000 else if failures < 9 then 900000 else LONGEST

export fn new() -> Ready = Ready(failures: 0)

## Missing or damaged: the longest wait, and one guess before the wipe. Never a fresh start.
export fn restore(saved: Saved?, now: Int) -> Waiting =
  if saved.is_missing() then Waiting(failures: WIPE_AT - 1, until: now + LONGEST)
  else Waiting(failures: max(saved.failures, 0), until: now + max(saved.wait_left, 0))

## Only a waiting lock ticks. It becomes ready or keeps waiting: never wiping.
fn tick(s: Waiting, now: Int) -> Ready | Waiting =
  if now >= s.until then Ready(failures: s.failures) else s

## Only a ready lock checks a PIN.
fn check(s: Ready, correct: Bool, now: Int) -> (Lock, Guess) =
  if correct then (Ready(failures: 0), Accepted) else do {
    failures = s.failures + 1
    wait = wait_for(failures)
    next = if failures >= WIPE_AT then Wiping
      else if wait == 0 then Ready(failures: failures)
      else Waiting(failures: failures, until: now + wait)
    (next, Rejected(wait: wait))
  }

## A guess the service was given, in whatever state the lock is.
export fn guess(s: Lock, correct: Bool, now: Int) -> (Lock, Guess) = match s {
  Ready(..) => check(s, correct, now),
  Waiting(..) => do {
    t = tick(s, now)                                   # a wait may have ended since
    match t {
      Ready(..) => check(t, correct, now),
      Waiting(until: u) => (t, Refused(left: u - now)),
    }
  },
  Wiping => (s, Refused(left: LONGEST)),
}

export fn save(s: Lock, now: Int) -> Saved = match s {
  Ready(failures: f) => {failures: f, wait_left: 0},
  Waiting(failures: f, until: t) => {failures: f, wait_left: max(t - now, 0)},
  Wiping => {failures: WIPE_AT, wait_left: LONGEST},
}

export fn wipe_due(s: Lock) -> Bool = match s { Wiping => true, _ => false }
```

What the declarations buy:

- `check` takes a `Ready` lock. No code path can check a PIN on a lock that is waiting or being
  wiped: it does not type.
- `tick` returns `Ready | Waiting`. A wait can end or go on, but not end in a wipe.
- `guess` and `save` are checked exhaustively over `Lock`, so a fourth state (say, `Disabled`
  for a lock the user turned off) makes both fail checking until they decide it.
- `Guess` is a declared union, so the `## rust: pub enum Guess { … }` line of the untyped file
  goes: `emit rust` reads the declaration (ADR 0082, stage 5). A function typed on one variant
  (`check(s: Ready, …)`) emits as taking the enum and matching, with the other arms proved
  unreachable here.
- The property "a correct PIN during a wait is never accepted" is still `std.model`'s: it is about
  values (`now < until`), not about which state a value is in. Its `explore` takes the same typed
  functions.

## The mistakes it catches

### An illegal transition: checking a PIN on a waiting lock (line 47)

The `Waiting(..)` arm of `guess`, written without the tick:

```text
error: `check` takes a Ready lock, but `s` is Waiting here
  --> lockout.helix:47:24
   |
47 |   Waiting(..) => check(s, correct, now),
   |                        ^
help: tick it first: `t = tick(s, now)` gives Ready | Waiting, and `check` goes in `t`'s `Ready(..)` arm
```

### The same, written as the untyped file does (line 46)

`guess` as one `if`, with `may_check` and `wait_left` from the untyped file typed on `Lock`:

```text
error: `check` takes a Ready lock, but `s` may be Waiting or Wiping here
  --> lockout.helix:46:35
   |
46 |   if may_check(s, now) then check(s, correct, now) else (s, Refused(left: wait_left(s, now)))
   |                                   ^
help: a Bool test does not narrow `s`; match on `s` and call `check` in its `Ready(..)` arm
```

This is the shape the untyped rules have today. `may_check` returning `true` says, in a value,
what the `Ready` pattern says in a type; only the pattern is something the checker can follow.

### A transition to a state it may not reach: `tick` ending in a wipe (line 31)

```text
error: `tick` returns Ready | Waiting, but this branch is Wiping
  --> lockout.helix:31:59
   |
31 |   if now >= s.until then Ready(failures: s.failures) else Wiping
   |                                                           ^^^^^^
help: a waiting lock can only become ready or keep waiting; add Wiping to `tick`'s return type if
      waiting may end in a wipe
```

### A state not decided: the `Wiping` arm of `save` deleted (line 60)

```text
error: this `match` does not handle every Lock: `Wiping` has no arm
  --> lockout.helix:57:46
   |
57 | export fn save(s: Lock, now: Int) -> Saved = match s {
   |                                              ^^^^^^^
help: add `Wiping => …`, or `_ => …` if ignoring the rest is what you mean
```

Untyped, the same `match` with a forgotten state raises "no `match` arm matched the value" at run
time, in the auth service, at the one moment it matters: when the phone must be wiped.

### A misspelt result: `Refuse(left: LONGEST)` (line 54)

```text
error: `Refuse` is not defined
  --> lockout.helix:54:17
   |
54 |   Wiping => (s, Refuse(left: LONGEST)),
   |                 ^^^^^^
help: did you mean `Refused`? (a variant of Guess, line 14)
```

Today the untyped file's `{Refuse: left}` passes `helix check`: it is a record with a different
key. `helix emit rust` then refuses it with "in `guess`: `Guess` is not a declared struct", which
points at the enum rather than at the misspelt key (planted in the corpus study).

### A state built without its count: `Waiting(until: now + wait)` (line 40)

```text
error: `Waiting` is missing its `failures`
  --> lockout.helix:40:12
   |
40 |       else Waiting(until: now + wait)
   |            ^^^^^^^^^^^^^^^^^^^^^^^^^^
help: `Waiting(failures: Int, until: Int)` is declared at line 10; a wait that forgets the count
      would let the next wrong PIN start counting from zero
```

## What types do not catch

- The schedule itself: five minutes where fifteen was meant is a number, and `wait_for` is tested
  by its doc examples and `std.model`, as today.
- A clock that goes backwards. The rules take a monotonic time; a type `Int` does not say which
  clock it came from (units of measure, S13, could: `Int<ms_monotonic>`).
