//! Interruption and budgets (ADR 0074): a host's stop, a deadline and a step budget on one
//! evaluation, each ending it with an ordinary Helix error that `try` cannot catch.
//!
//! # Stops and deadlines: the trip wire
//!
//! A stop (`App::stop`) and a deadline (`helix run --timeout`) count nothing and read no
//! clock in the evaluator. Helix has no `while`: a program runs forever only through calls
//! and tail hops, and a comprehension over a huge range is finite but long. Every engine
//! already compares the call depth with a ceiling where a function is entered; that ceiling is
//! a runtime's [`Wire`], an `AtomicUsize` read `Relaxed` (a plain load). Stopping sets it to
//! 0, so the next entry takes the slow path it always had ([`past_ceiling_of`]), which asks why.
//! A tail call's hop, each 4096 elements of a comprehension stage, and native code compiled
//! under a wire compare with it too. The command line's deadline is a watchdog thread that
//! trips the wire; an embedded runtime starts no thread (ADR 0069), and a host times a run by
//! calling `App::stop` from its own timer.
//!
//! # Step budgets
//!
//! A step is a semantic event every engine has: **one entry into a function's body** (a call
//! of a declared `fn` or a lambda, direct, through a value, by method, or a tail call's hop)
//! and **one element entering one stage of a comprehension** (`map`, `filter`, `where`,
//! `count_where`, `position`, `any`, `all`, `reduce`, `scan`, `map_values`; a `for` loop is a
//! `reduce`). Never an instruction: the tree-walker, the VM and the JIT count the same number
//! for the same program, so a budget trips at the same point on all three and a replay trips
//! where the recording did. What an engine does faster does not change the count: a memoised
//! call charges what computing it cost the first time, and a native kernel charges each
//! element of each stage it fused.
//!
//! Counting is opt-in (`--steps`, `--count-steps`, `within`): a run that asks for none runs
//! the engines' uncounted instances, which compare with the wire and nothing else. One
//! [`Budget`] per counted evaluation, handed to the engine that runs it (the walker holds an
//! `Rc`, the VM a reference, JIT-compiled code the address of [`Budget::fuel`]). Its stack of
//! [`Scope`]s is the run's step limit (scope 0) and one per `within(limits, f)` running inside
//! it. [`Budget::step`] is a decrement and a branch; `fuel` counts the steps left before the
//! slow path must run, which looks at the wire and, under a `within` with a time limit, the
//! clock, adapting its interval so that happens about once a millisecond.
//!
//! # Where the state is
//!
//! Exactly one `thread_local!` (`HERE`, in ADR 0069's process-state table) carries what code
//! that is not handed the budget or the wire needs: what the next run on this thread is asked
//! for (the command line and an embedding set it before the pipeline), and the running budget
//! and armed wire, which an interpreter as it is made, the JIT's poll helper and the builtins
//! that block or run long (`sleep`, `wait`, `accept`, `read_int`, `lock_file`, `http_*`,
//! `run`, the heavy tensor and number builtins) reach.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::sync::atomic::{AtomicI64, AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::error::HelixError;

/// What a run is asked to stay within: the command line's `--steps`/`--timeout`, an
/// embedding's stop, and whether to report the steps it took (`--count-steps`).
#[derive(Clone, Default)]
pub(crate) struct Request {
    pub steps: Option<u64>,
    /// The run's trip wire: the host's (`App::stop` trips it), or `--timeout`'s (a watchdog
    /// trips it at the deadline it carries).
    pub wire: Option<Arc<Wire>>,
    /// Count steps and report them (`--count-steps`), even with no limit.
    pub count: bool,
}

impl Request {
    /// Whether anything is asked: a run with nothing asked counts nothing and checks nothing.
    pub(crate) fn any(&self) -> bool {
        self.counted() || self.wire.is_some()
    }

    /// Whether the run counts its steps: a step limit, or a count to report. A deadline and a
    /// stop count nothing: they trip the wire.
    pub(crate) fn counted(&self) -> bool {
        self.steps.is_some() || self.count
    }
}

// --- The trip wire. ------------------------------------------------------------------------

/// Why a wire tripped (`Wire::why`).
const WHY_NONE: u8 = 0;
const WHY_STOP: u8 = 1;
const WHY_DEADLINE: u8 = 2;

/// A runtime's trip wire: how a stop or a deadline reaches an evaluation without the evaluator
/// counting anything or reading a clock.
///
/// Every engine already compares the call depth with a ceiling at each function's entry (the
/// VM as it pushes a frame, the tree-walker as it enters a body). The ceiling is this
/// `AtomicUsize`, read `Relaxed` — a plain load on x86-64 and arm64, compared where the
/// constant was. To stop the evaluation, the stopper sets it to 0: the next entry fails the
/// comparison and takes the slow path it always had, [`past_ceiling_of`], which asks why (a stop,
/// a deadline, or a recursion that really is too deep) and raises that error. The places
/// that run without entering a function — a tail call's hop, a comprehension stage, native
/// code — compare against it where they already decide something: see ADR 0074.
///
/// Once tripped a wire stays tripped, and its error is the run's own: no `try` and no
/// `within` catches it.
pub(crate) struct Wire {
    /// [`crate::interp::MAX_CALL_DEPTH`], or 0 once tripped.
    ceiling: AtomicUsize,
    /// `WHY_*`: set before the ceiling falls (`Release`), so a reader that saw the ceiling at 0
    /// and reads it `Acquire` knows why.
    why: AtomicU8,
    /// `--timeout`'s deadline, and how it was spelled (for the message).
    deadline: Option<(Instant, String)>,
    /// Whether anything can trip it. An unarmed wire is what a run with nothing asked
    /// compares against: nothing holds it but the engines.
    armed: bool,
    /// The VM's fuel in a run without limits (ADR 0088): steps left before its slow path,
    /// which looks at the ceiling. A trip stores a large negative number here too, so the
    /// VM's next step usually sees a stop at once (its own store can race this one away; then
    /// the slow path sees the ceiling within `WIRE_INTERVAL` steps), and native code compiled
    /// to stop at the wire stores -1 as it stops, which the VM tests after each native call.
    /// Relaxed loads and stores: the same instructions as a plain integer.
    fuel: AtomicI64,
}

impl Wire {
    /// A wire a host or a deadline can trip.
    pub(crate) fn new(deadline: Option<(Instant, String)>) -> Arc<Wire> {
        Arc::new(Wire {
            ceiling: AtomicUsize::new(crate::interp::MAX_CALL_DEPTH),
            why: AtomicU8::new(WHY_NONE),
            deadline,
            armed: true,
            fuel: AtomicI64::new(0),
        })
    }

    /// The wire of a run with nothing asked: nothing can trip it.
    fn unarmed() -> Arc<Wire> {
        Arc::new(Wire {
            ceiling: AtomicUsize::new(crate::interp::MAX_CALL_DEPTH),
            why: AtomicU8::new(WHY_NONE),
            deadline: None,
            armed: false,
            fuel: AtomicI64::new(0),
        })
    }

    /// The ceiling the engines compare the call depth with.
    #[inline(always)]
    pub(crate) fn ceiling(&self) -> &AtomicUsize {
        &self.ceiling
    }

    /// The host's stop (`App::stop`).
    pub(crate) fn stop(&self) {
        self.trip(WHY_STOP);
    }

    fn trip(&self, why: u8) {
        // The first reason stands: a stop after the deadline is still the deadline's.
        let _ = self.why.compare_exchange(WHY_NONE, why, Ordering::Release, Ordering::Relaxed);
        self.ceiling.store(0, Ordering::Release);
        self.fuel.store(TRIPPED_FUEL, Ordering::Relaxed);
    }

    /// The VM's fuel in a run without limits (see the field).
    #[inline(always)]
    pub(crate) fn fuel(&self) -> &AtomicI64 {
        &self.fuel
    }

    /// Whether it has tripped.
    #[inline]
    pub(crate) fn stopped(&self) -> bool {
        self.why.load(Ordering::Acquire) != WHY_NONE
    }

    /// The error a tripped wire ends the run with; `None` while it stands. Its position is
    /// none (`0:0`): where a run is stopped is not where anything is wrong.
    pub(crate) fn error(&self) -> Option<HelixError> {
        match self.why.load(Ordering::Acquire) {
            WHY_STOP => Some(HelixError::new(crate::localnet::HOST_STOPPED, 0, 0)),
            WHY_DEADLINE => Some(
                HelixError::new(
                    format!(
                        "the program ran past its deadline (`--timeout {}`)",
                        self.deadline.as_ref().map(|d| d.1.as_str()).unwrap_or_default()
                    ),
                    0,
                    0,
                )
                .hint("give it longer with `--timeout`, or find the loop that does not end"),
            ),
            _ => None,
        }
    }

    /// Its error, if it has tripped, or if its deadline has passed: a builtin that waited up
    /// to the deadline does not wait on for the watchdog to notice.
    pub(crate) fn check(&self) -> Result<(), HelixError> {
        if let Some((at, _)) = &self.deadline
            && !self.stopped()
            && Instant::now() >= *at
        {
            self.trip(WHY_DEADLINE);
        }
        match self.error() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// How long until its deadline, if it has one. No clock is read without one.
    pub(crate) fn time_left(&self) -> Option<Duration> {
        self.deadline.as_ref().map(|d| d.0.saturating_duration_since(Instant::now()))
    }

    /// The error a run that ended with `e` reports: the wire's, once it has tripped (whatever
    /// the evaluation was doing when it noticed), rendered without a position.
    pub(crate) fn render(&self) -> Option<String> {
        let e = self.error()?;
        let mut out = format!("error: {}\n", e.message);
        if let Some(h) = e.hint.as_deref().filter(|h| !h.is_empty()) {
            out.push_str(&format!("help: {h}\n"));
        }
        Some(out)
    }
}

/// The slow path of every ceiling comparison: the depth passed the ceiling. Either the wire
/// tripped, and this is its error, or the recursion really is too deep.
#[cold]
#[inline(never)]
pub(crate) fn past_ceiling_of(wire: &Wire, line: usize, col: usize) -> HelixError {
    // The ceiling was read `Relaxed`; a 0 there was stored `Release` after `why` was set, so
    // this fence makes `why` visible.
    std::sync::atomic::fence(Ordering::Acquire);
    wire.error()
        .unwrap_or_else(|| crate::error::recursion_depth_err(crate::interp::MAX_CALL_DEPTH, line, col))
}

/// `--timeout`'s watchdog: a thread that trips the wire at its deadline, and ends early when
/// this is dropped (the run is over). Only the command line starts one; an embedded runtime
/// starts no watchdog (ADR 0069), and a host times a run by calling `App::stop` from its own
/// timer.
pub(crate) struct Watchdog {
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let (done, wake) = &*self.done;
        *locked(done) = true;
        wake.notify_all();
    }
}

/// A lock whose holder panicked is still the state it left: these hold flags and slots that a
/// panic cannot leave half-written.
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wait on `wake` with `guard` for at most `d` (`None`: until woken).
fn wait_on<'a, T>(wake: &Condvar, guard: MutexGuard<'a, T>, d: Option<Duration>) -> MutexGuard<'a, T> {
    match d {
        Some(d) => wake.wait_timeout(guard, d).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0),
        None => wake.wait(guard).unwrap_or_else(|e| e.into_inner()),
    }
}

/// Start the watchdog of a wire with a deadline; `None` without one.
pub(crate) fn watchdog(wire: &Arc<Wire>) -> Result<Option<Watchdog>, HelixError> {
    let Some((at, _)) = wire.deadline.as_ref() else {
        return Ok(None);
    };
    let at = *at;
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let (w, seen) = (wire.clone(), done.clone());
    std::thread::Builder::new()
        .name("helix-deadline".into())
        .spawn(move || {
            let (over, wake) = &*seen;
            let mut over = locked(over);
            // Until the run is over.
            while !*over {
                let now = Instant::now();
                if now >= at {
                    w.trip(WHY_DEADLINE);
                    return;
                }
                over = wait_on(wake, over, Some(at - now));
            }
        })
        .map_err(|e| HelixError::new(format!("could not start the thread that keeps `--timeout`: {e}"), 0, 0))?;
    Ok(Some(Watchdog { done }))
}

/// Which limit a scope's trip was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Steps,
    Time,
    /// The run's wire: a stop or `--timeout`.
    Wire,
}

#[derive(Clone, Copy, Debug)]
struct Trip {
    scope: usize,
    kind: Kind,
    /// The count when it tripped. Native code that is winding down after a trip still
    /// takes steps on its way out; they are not counted, so every engine reports the same.
    at: u64,
}

/// One set of limits: the run's (scope 0), or one `within`'s.
struct Scope {
    /// The used-step count past which this scope trips.
    steps_at: Option<u64>,
    /// The budget as given, for the message.
    steps: Option<u64>,
    deadline: Option<Instant>,
    /// How the time limit was given, for the message: `--timeout`'s text, or `within`'s ms.
    time_text: String,
}

/// What a tripped wire leaves in its fuel: far below zero, so no chunk taken from it (a
/// decrement, or a stage's elements) brings it back up.
const TRIPPED_FUEL: i64 = i64::MIN / 4;

/// The fuel a chunk gets when nothing needs polling: never reached in practice, and far from
/// `i64::MIN` however much native code subtracts before it calls back.
const HUGE: i64 = 1 << 60;
/// Steps between two looks at the wire when it is the only thing to poll: the engines see it
/// at every call anyway, so this is for native code, where it is some microseconds.
pub(crate) const WIRE_INTERVAL: i64 = 1 << 14;
/// Down to every step: a step that calls a builtin taking milliseconds is polled after each
/// one, so a deadline is late by at most one such step. The first chunk is short, and the
/// interval doubles from there while polls come too often.
const INTERVAL_MIN: i64 = 1;
const INTERVAL_START: i64 = 64;
const INTERVAL_MAX: i64 = 1 << 22;

/// The limits of one evaluation. See the module documentation.
pub(crate) struct Budget {
    /// Steps left before the slow path. JIT-compiled code decrements it through its address.
    fuel: AtomicI64,
    /// What `fuel` was set to when the chunk began.
    chunk: Cell<i64>,
    /// Steps taken before the chunk began.
    base: Cell<u64>,
    /// The count at which the VM must be asked again: its depth headroom (ADR 0088's loop
    /// folds the depth limit into the step's test). `u64::MAX` when no VM runs.
    room_at: Cell<u64>,
    /// Steps between two polls of the clock and the flag, adapted to about a millisecond.
    interval: Cell<i64>,
    last_poll: Cell<Option<Instant>>,
    scopes: RefCell<Vec<Scope>>,
    trip: Cell<Option<Trip>>,
    /// The run's armed wire, looked at by each poll.
    wire: Option<Arc<Wire>>,
    /// Report the count at the end (`--count-steps`).
    pub(crate) count: bool,
}

impl Budget {
    pub(crate) fn new(req: &Request) -> Rc<Budget> {
        // The run's deadline is its wire's, not the budget's: the budget counts steps only.
        let root = Scope { steps_at: req.steps, steps: req.steps, deadline: None, time_text: String::new() };
        let b = Budget {
            fuel: AtomicI64::new(0),
            chunk: Cell::new(0),
            base: Cell::new(0),
            room_at: Cell::new(u64::MAX),
            interval: Cell::new(INTERVAL_START),
            last_poll: Cell::new(None),
            scopes: RefCell::new(vec![root]),
            trip: Cell::new(None),
            wire: req.wire.clone().filter(|w| w.armed),
            count: req.count,
        };
        b.recompute();
        Rc::new(b)
    }

    /// One step. A decrement and a branch; everything else is [`Budget::slow`]'s.
    #[inline(always)]
    pub(crate) fn step(&self) -> Result<(), HelixError> {
        let f = self.fuel.load(Ordering::Relaxed) - 1;
        self.fuel.store(f, Ordering::Relaxed);
        if f < 0 {
            return self.slow();
        }
        Ok(())
    }

    /// The fuel itself, for the VM, which takes its steps from it directly.
    pub(crate) fn fuel(&self) -> &AtomicI64 {
        &self.fuel
    }

    /// The VM's depth headroom: at most `room` more steps (each may push a frame) before
    /// the next chunk, native code's included, so a push past the depth limit always meets
    /// the VM's slow path first.
    pub(crate) fn set_room(&self, room: i64) {
        let room = room.max(0);
        self.room_at.set(self.used().saturating_add(room as u64));
        let f = self.fuel.load(Ordering::Relaxed);
        if f > room {
            self.chunk.set(self.chunk.get() - (f - room));
            self.fuel.store(room, Ordering::Relaxed);
        }
    }

    /// The address of the fuel, for JIT-compiled code to decrement. Valid while the budget
    /// lives; the `Jit` that embeds it holds an `Rc` of it.
    #[cfg(feature = "jit")]
    pub(crate) fn fuel_ptr(&self) -> *mut i64 {
        self.fuel.as_ptr()
    }

    /// Steps taken so far, this one included.
    pub(crate) fn used(&self) -> u64 {
        (self.base.get() as i64 + (self.chunk.get() - self.fuel.load(Ordering::Relaxed))) as u64
    }

    /// Commit the chunk's steps to `base`, leaving an empty chunk.
    fn commit(&self) -> u64 {
        let used = self.used();
        self.base.set(used);
        self.chunk.set(0);
        self.fuel.store(0, Ordering::Relaxed);
        used
    }

    /// The slow path: the chunk ran out. Trips a limit, or starts the next chunk.
    #[cold]
    #[inline(never)]
    pub(crate) fn slow(&self) -> Result<(), HelixError> {
        if self.poll() { Err(self.trip_error()) } else { Ok(()) }
    }

    /// The slow path without the error: whether a limit has tripped (now or before). What the
    /// JIT's helper calls.
    pub(crate) fn poll(&self) -> bool {
        let used = self.commit();
        if let Some(t) = self.trip.get() {
            self.base.set(t.at);
            return true;
        }
        let mut tripped: Option<Trip> = None;
        // The clock is read only for a `within`'s time limit: a stop and `--timeout` are the
        // wire's, which is one load.
        let now = if self.has_deadline() { Some(Instant::now()) } else { None };
        if let Some(w) = &self.wire
            && w.stopped()
        {
            tripped = Some(Trip { scope: 0, kind: Kind::Wire, at: used });
        }
        if tripped.is_none() {
            let scopes = self.scopes.borrow();
            for (i, s) in scopes.iter().enumerate() {
                if s.steps_at.is_some_and(|at| used > at) {
                    tripped = Some(Trip { scope: i, kind: Kind::Steps, at: used });
                    break;
                }
                if let (Some(d), Some(n)) = (s.deadline, now)
                    && n >= d
                {
                    tripped = Some(Trip { scope: i, kind: Kind::Time, at: used });
                    break;
                }
            }
        }
        if let Some(n) = now {
            // About a millisecond between polls: a step on the VM is tens of nanoseconds, in
            // native code one, so a fixed count would be either too slow to stop or too eager.
            if let Some(last) = self.last_poll.get() {
                let e = n.saturating_duration_since(last);
                let iv = self.interval.get();
                if e < Duration::from_micros(250) {
                    self.interval.set((iv * 2).min(INTERVAL_MAX));
                } else if e > Duration::from_millis(2) {
                    self.interval.set((iv / 2).max(INTERVAL_MIN));
                }
            }
            self.last_poll.set(Some(n));
        }
        if let Some(t) = tripped {
            self.trip.set(Some(t));
            return true;
        }
        self.recompute();
        false
    }

    /// Whether a `within` with a time limit is open: the only reason a poll reads the clock.
    fn has_deadline(&self) -> bool {
        self.scopes.borrow().iter().any(|s| s.deadline.is_some())
    }

    /// Start the next chunk from what is committed: up to the nearest step limit, and no
    /// further than the polling interval when something must be polled.
    fn recompute(&self) {
        if self.trip.get().is_some() {
            // Below zero, so the next step and the VM's look after native code take the slow
            // path, which reports the trip. `chunk` with it, so the count stays the trip's.
            self.chunk.set(-1);
            self.fuel.store(-1, Ordering::Relaxed);
            return;
        }
        let used = self.base.get();
        let mut c = if self.has_deadline() {
            self.interval.get()
        } else if self.wire.is_some() {
            WIRE_INTERVAL
        } else {
            HUGE
        };
        for s in self.scopes.borrow().iter() {
            if let Some(at) = s.steps_at {
                c = c.min(at.saturating_sub(used).min(HUGE as u64) as i64);
            }
        }
        c = c.min(self.room_at.get().saturating_sub(used).min(HUGE as u64) as i64);
        self.chunk.set(c);
        self.fuel.store(c, Ordering::Relaxed);
    }

    /// Charge `k` steps at once — a memoised call's recorded cost — if they can be taken
    /// without reaching a step limit. `false` charges nothing: the caller computes for real,
    /// and trips exactly where the tree-walker would.
    pub(crate) fn try_charge(&self, k: u64) -> bool {
        if self.fuel.load(Ordering::Relaxed) >= k as i64 {
            self.fuel.store(self.fuel.load(Ordering::Relaxed) - k as i64, Ordering::Relaxed);
            return true;
        }
        let used = self.commit();
        let room = self
            .scopes
            .borrow()
            .iter()
            .filter_map(|s| s.steps_at)
            .map(|at| at.saturating_sub(used))
            .min();
        if room.is_some_and(|r| r < k) {
            self.recompute();
            return false;
        }
        self.base.set(used + k);
        self.recompute();
        true
    }

    /// Where the count stands, to [`Budget::rewind`] to.
    pub(crate) fn mark(&self) -> u64 {
        self.used()
    }

    /// Undo the steps since `mark`: native code that ran and was discarded (a poisoned kernel
    /// whose bytecode twin now runs the same elements again). A step limit it tripped is
    /// undone with it; a deadline or a stop is not.
    pub(crate) fn rewind(&self, mark: u64) {
        self.commit();
        self.base.set(mark);
        if self.trip.get().is_some_and(|t| t.kind == Kind::Steps) {
            self.trip.set(None);
        }
        self.recompute();
    }

    /// Whether a limit has tripped and not yet been caught: no `try` catches anything then.
    #[inline]
    pub(crate) fn tripped(&self) -> bool {
        self.trip.get().is_some()
    }

    /// The scope whose limit tripped, if one has.
    pub(crate) fn tripped_scope(&self) -> Option<usize> {
        self.trip.get().map(|t| t.scope)
    }

    /// Open a `within` scope; returns its index. `ms` is checked by the caller.
    pub(crate) fn push_scope(&self, steps: Option<u64>, ms: Option<f64>) -> usize {
        let used = self.commit();
        let deadline = ms.map(|m| Instant::now() + Duration::from_secs_f64(m / 1000.0));
        let mut scopes = self.scopes.borrow_mut();
        scopes.push(Scope {
            steps_at: steps.map(|n| used.saturating_add(n)),
            steps,
            deadline,
            time_text: ms.map(fmt_ms).unwrap_or_default(),
        });
        let i = scopes.len() - 1;
        drop(scopes);
        self.recompute();
        i
    }

    /// Close every scope from `len` on (a `within` returning, or an unwind past it). A trip
    /// of a closed scope is over: the `within` that owned it has answered.
    pub(crate) fn truncate_scopes(&self, len: usize) {
        if self.scopes.borrow().len() <= len {
            return;
        }
        self.commit();
        self.scopes.borrow_mut().truncate(len.max(1));
        if self.trip.get().is_some_and(|t| t.scope >= len) {
            self.trip.set(None);
        }
        self.recompute();
    }

    /// Poll now, without taking a step: for a builtin about to block, or that just did.
    pub(crate) fn check(&self) -> Result<(), HelixError> {
        if self.poll() { Err(self.trip_error()) } else { Ok(()) }
    }

    /// How long until the nearest deadline, if there is one.
    pub(crate) fn time_left(&self) -> Option<Duration> {
        let nearest = self.scopes.borrow().iter().filter_map(|s| s.deadline).min()?;
        Some(nearest.saturating_duration_since(Instant::now()))
    }



    /// The tripped limit's error. Its position is none (`0:0`): where a budget runs out is
    /// not the same place on every engine (a native kernel runs its stages interleaved, the
    /// VM one after another), and is not where anything is wrong; the run renders it without
    /// one ([`Budget::render`]), and `within` hands over only its text.
    pub(crate) fn trip_error(&self) -> HelixError {
        let Some(t) = self.trip.get() else {
            return HelixError::new("internal: a limit was reported that had not tripped", 0, 0);
        };
        let scopes = self.scopes.borrow();
        let s = &scopes[t.scope.min(scopes.len() - 1)];
        if t.kind == Kind::Wire
            && let Some(e) = self.wire.as_ref().and_then(|w| w.error())
        {
            return e;
        }
        let (msg, hint) = match (t.kind, t.scope) {
            (Kind::Wire, _) => return HelixError::new("internal: a wire was reported that had not tripped", 0, 0),
            (Kind::Steps, 0) => (
                format!("the program took more than its {} steps (`--steps`)", s.steps.unwrap_or(0)),
                "a step is one call, or one element of `map`, `filter`, `reduce` and the like; `helix run --count-steps` says how many a run takes".to_string(),
            ),
            (Kind::Steps, _) => (
                format!("the evaluation took more than the {} steps `within` allowed", s.steps.unwrap_or(0)),
                "a step is one call, or one element of `map`, `filter`, `reduce` and the like".to_string(),
            ),
            (Kind::Time, _) => (format!("the evaluation ran past the {} `within` allowed", s.time_text), String::new()),
        };
        let e = HelixError::new(msg, 0, 0);
        if hint.is_empty() { e } else { e.hint(hint) }
    }

    /// The run's error as the command line prints it: a tripped limit has no position.
    pub(crate) fn render(&self, e: &HelixError) -> Option<String> {
        if !self.tripped() {
            return None;
        }
        let mut out = format!("error: {}\n", e.message);
        if let Some(h) = e.hint.as_deref().filter(|h| !h.is_empty()) {
            out.push_str(&format!("help: {h}\n"));
        }
        Some(out)
    }
}

fn fmt_ms(ms: f64) -> String {
    if ms.fract() == 0.0 { format!("{} ms", ms as i64) } else { format!("{ms} ms") }
}

/// `within`'s limits record, checked: `{steps?: Int >= 0, ms?: number >= 0}`, nothing else.
pub(crate) fn parse_within(v: &crate::value::Value, line: usize, col: usize) -> Result<(Option<u64>, Option<f64>), HelixError> {
    use crate::value::Value;
    let bad = |why: String| {
        HelixError::new(format!("`within` takes its limits as a record, {why}"), line, col)
            .hint("e.g. `within({ms: 50, steps: 100000}, () => work())`; either field may be left out")
    };
    let Value::Record(fields) = v else {
        return Err(bad(format!("not {}", crate::value::with_article(v.type_name()))));
    };
    let (mut steps, mut ms) = (None, None);
    for (k, val) in fields.iter() {
        match k.as_str() {
            "steps" => match val {
                Value::Int(n) if *n >= 0 => steps = Some(*n as u64),
                Value::Missing => {}
                other => return Err(bad(format!("and `steps` must be an Int of 0 or more, not {other}"))),
            },
            "ms" => match val {
                Value::Int(n) if *n >= 0 => ms = Some(*n as f64),
                Value::Float(f) if f.is_finite() && *f >= 0.0 => ms = Some(*f),
                Value::Missing => {}
                other => return Err(bad(format!("and `ms` must be a number of 0 or more, not {other}"))),
            },
            other => return Err(bad(format!("and `{other}` is not one of its fields (`steps`, `ms`)"))),
        }
    }
    Ok((steps, ms))
}

/// `within` called with the wrong number of arguments.
pub(crate) fn within_arity(n: usize, line: usize, col: usize) -> HelixError {
    HelixError::new(format!("`within` takes limits and a function, got {n} arguments"), line, col)
        .hint("e.g. `within({ms: 50}, () => work())`")
}

/// `within`'s second argument is not a function.
pub(crate) fn within_not_function(v: &crate::value::Value, line: usize, col: usize) -> HelixError {
    HelixError::new(
        format!("`within` runs a function, not {}", crate::value::with_article(v.type_name())),
        line,
        col,
    )
    .hint("wrap the work in a function of no arguments: `within({ms: 50}, () => work())`")
}

/// `within` reached as a method (`limits.within(f)`): it is called only as itself.
pub(crate) fn within_not_method(line: usize, col: usize) -> HelixError {
    HelixError::new("`within` is called as `within(limits, f)`, not as a method", line, col)
        .hint("write `within({ms: 50}, () => work())`")
}

/// `within` with no budget to scope: an interpreter run outside `helix run` and the embedding.
pub(crate) fn within_unmetered(line: usize, col: usize) -> HelixError {
    HelixError::new("`within` is not available here: this evaluation has no limits to scope", line, col)
}

// --- The one thread-local carrier. ---------------------------------------------------------

#[derive(Default)]
struct Here {
    /// What the next run on this thread is asked for.
    request: Option<Request>,
    /// The budget of the evaluation running on this thread, when it counts steps.
    active: Option<Rc<Budget>>,
    /// The armed wire of the runtime running on this thread, when it has one.
    wire: Option<Arc<Wire>>,
    /// The thread that runs this thread's long library calls while it watches the limits
    /// ([`off_thread`]), kept between calls once it has been started.
    worker: Option<Worker>,
}

/// A call [`off_thread`] hands to its worker.
type Job = Box<dyn FnOnce() + Send>;

/// A worker thread (`helix-blocking`), waiting on its desk between calls. It ends when this
/// thread does, or when a limit abandons the call it is running (it finishes that first).
struct Worker {
    desk: Arc<(Mutex<Desk>, Condvar)>,
}

/// What passes between a thread and its worker: the call, its answer (a panic is an answer),
/// and whether the worker is let go. One mutex and one condition for both ways, the same code
/// for every call (a channel would be one of each per type it carries).
#[derive(Default)]
struct Desk {
    job: Option<Job>,
    answer: Option<std::thread::Result<()>>,
    closed: bool,
}

impl Worker {
    fn start() -> Result<Worker, HelixError> {
        let desk = Arc::new((Mutex::new(Desk::default()), Condvar::new()));
        let at = desk.clone();
        std::thread::Builder::new()
            .name("helix-blocking".into())
            .spawn(move || {
                let (desk, wake) = &*at;
                loop {
                    let mut d = locked(desk);
                    let job = loop {
                        if let Some(job) = d.job.take() {
                            break job;
                        }
                        if d.closed {
                            return;
                        }
                        d = wait_on(wake, d, None);
                    };
                    drop(d);
                    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    locked(desk).answer = Some(answer);
                    wake.notify_all();
                }
            })
            .map_err(|e| HelixError::new(format!("could not start a thread to wait on: {e}"), 0, 0))?;
        Ok(Worker { desk })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let (desk, wake) = &*self.desk;
        locked(desk).closed = true;
        wake.notify_all();
    }
}

thread_local! {
    /// ADR 0074: the only thread-local of interruption and budgets. Per-run state: the request
    /// the command line or an embedding sets before the pipeline, and the running budget and
    /// wire for code that is not handed them (an interpreter as it is made, the JIT's poll
    /// helper, builtins that block or run long).
    static HERE: RefCell<Here> = RefCell::new(Here::default());
}

/// Ask the next run on this thread to stay within `req`.
pub(crate) fn request(req: Option<Request>) {
    HERE.with(|h| h.borrow_mut().request = req);
}

/// What this thread's run was asked for, taken.
pub(crate) fn take_request() -> Option<Request> {
    HERE.with(|h| h.borrow_mut().request.take())
}

/// The budget of the evaluation running on this thread, if it counts steps.
pub(crate) fn active() -> Option<Rc<Budget>> {
    HERE.try_with(|h| h.try_borrow().ok().and_then(|h| h.active.clone())).ok().flatten()
}

/// The armed wire of the runtime on this thread, if it has one.
pub(crate) fn armed_wire() -> Option<Arc<Wire>> {
    HERE.try_with(|h| h.try_borrow().ok().and_then(|h| h.wire.clone())).ok().flatten()
}

/// The wire an engine made now compares against: the runtime's, or an unarmed one of its own.
pub(crate) fn wire_here() -> Arc<Wire> {
    armed_wire().unwrap_or_else(Wire::unarmed)
}

/// Whether the evaluation on this thread is metered. Native kernels compiled under a budget
/// step through its fuel, which lives on this thread: they then run here, never on parallel
/// workers (asked only above the parallel threshold, so an unmetered run pays nothing). A
/// wire is not metering: kernels compare against it from any thread.
pub(crate) fn metered_here() -> bool {
    active().is_some()
}

/// Installs a budget and a wire as this thread's running ones until dropped.
pub(crate) struct Installed {
    prev: (Option<Rc<Budget>>, Option<Arc<Wire>>),
}

pub(crate) fn install(b: Option<Rc<Budget>>, w: Option<Arc<Wire>>) -> Installed {
    let prev = HERE.with(|h| {
        let mut h = h.borrow_mut();
        (std::mem::replace(&mut h.active, b), std::mem::replace(&mut h.wire, w))
    });
    Installed { prev }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let (b, w) = (self.prev.0.take(), self.prev.1.take());
        let _ = HERE.try_with(|h| {
            if let Ok(mut h) = h.try_borrow_mut() {
                h.active = b;
                h.wire = w;
            }
        });
    }
}

/// Make `b` the running budget without a guard: a `within` that gives a run with none its
/// first budget, under the run's own [`Installed`] guard, which restores what was before.
pub(crate) fn set_active(b: Option<Rc<Budget>>) {
    let _ = HERE.try_with(|h| {
        if let Ok(mut h) = h.try_borrow_mut() {
            h.active = b;
        }
    });
}

/// A budget for a run that asked for none but names a `within`: it counts from here, and
/// looks at the runtime's wire.
pub(crate) fn budget_for_within() -> Rc<Budget> {
    Budget::new(&Request { wire: armed_wire(), ..Request::default() })
}

/// `--count-steps`: the steps the run took, on standard error, after it ends however it
/// ends.
pub(crate) fn report(budget: Option<&Rc<Budget>>) {
    if let Some(b) = budget
        && b.count
    {
        eprintln!("steps: {}", b.used());
    }
}

/// What a builtin about to block must keep an eye on: the runtime's armed wire, and the
/// running budget when a `within` with a time limit is open.
struct Watch {
    wire: Option<Arc<Wire>>,
    budget: Option<Rc<Budget>>,
}

impl Watch {
    fn check(&self) -> Result<(), HelixError> {
        if let Some(w) = &self.wire {
            w.check()?;
        }
        if let Some(b) = &self.budget {
            b.check()?;
        }
        Ok(())
    }

    fn time_left(&self) -> Option<Duration> {
        let w = self.wire.as_ref().and_then(|w| w.time_left());
        let b = self.budget.as_ref().and_then(|b| b.time_left());
        match (w, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

/// What a builtin about to block must keep an eye on, if anything can end the evaluation while
/// it waits: a stop, a deadline, a `within`'s time limit. A step limit cannot.
fn watch() -> Option<Watch> {
    HERE.try_with(|h| {
        let h = h.try_borrow().ok()?;
        let wire = h.wire.clone();
        let budget = h.active.clone().filter(|b| b.has_deadline());
        (wire.is_some() || budget.is_some()).then_some(Watch { wire, budget })
    })
    .ok()
    .flatten()
}

/// Whether something can end the evaluation while a builtin waits — so it must wait in
/// slices and look.
pub(crate) fn interruptible() -> bool {
    watch().is_some()
}

/// The longest a builtin blocks between two looks: how late a host's stop can be noticed
/// while a builtin waits (a deadline is waited for exactly).
const SLICE: Duration = Duration::from_millis(10);

/// Wait for `ready`, which is asked with how long it may block this time and answers `Some`
/// once it has what it waits for. Between asks the wire and the budget are looked at, so a
/// stop or a deadline ends the wait with that limit's error. When nothing can interrupt, one
/// ask that may block as long as it likes (`None`).
pub(crate) fn wait_for<T>(mut ready: impl FnMut(Option<Duration>) -> Option<T>) -> Result<T, HelixError> {
    let Some(w) = watch() else {
        loop {
            if let Some(v) = ready(None) {
                return Ok(v);
            }
        }
    };
    loop {
        w.check()?;
        let slice = w.time_left().map_or(SLICE, |l| l.min(SLICE));
        if let Some(v) = ready(Some(slice)) {
            return Ok(v);
        }
    }
}

/// How long a builtin waiting on a socket may block before it looks again: `None` when
/// nothing can end the evaluation meanwhile (one wait, as long as the socket's own timeout),
/// a slice otherwise, no longer than the nearest deadline leaves. A limit that has tripped is
/// the error.
pub(crate) fn next_slice() -> Result<Option<Duration>, HelixError> {
    let Some(w) = watch() else { return Ok(None) };
    w.check()?;
    // Never zero: a socket takes a zero timeout as none, and the next look raises the limit.
    Ok(Some(w.time_left().map_or(SLICE, |l| l.min(SLICE)).max(Duration::from_millis(1))))
}

/// A long loop of our own (a sieve, a lattice reduction) looks at the limits as it goes, every
/// so many of its steps: when a stop or a deadline can end the evaluation, and the loop is
/// longer than [`HEAVY_UNITS`]. A look does not make the result depend on timing: the loop
/// either finishes, with the answer it always gives, or ends with the limit's error.
pub(crate) struct Looks(Option<Watch>);

impl Looks {
    /// Looks for a loop of about `units` steps.
    pub(crate) fn new(units: u128) -> Looks {
        Looks(if units > HEAVY_UNITS { watch() } else { None })
    }

    /// Whether the loop may go on. When it may not, [`or_limit`] says why.
    #[inline]
    pub(crate) fn go(&self) -> bool {
        self.0.as_ref().is_none_or(|w| w.check().is_ok())
    }
}

/// The error of a builtin that failed, or of the limit that ended it, when one did: a request
/// whose socket wait a stop ended, a loop that stopped looking ([`Looks`]).
pub(crate) fn or_limit(e: HelixError) -> HelixError {
    match after_blocking() {
        Err(limit) => limit,
        Ok(()) => e,
    }
}

/// Run `work` — a computation in a library that cannot look at a limit itself — where a stop or
/// a deadline can end the wait for it: on this thread's worker when something can interrupt,
/// and here otherwise. Abandoned at a limit, it finishes by itself and its answer is dropped.
pub(crate) fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, HelixError> {
    if !interruptible() {
        return Ok(work());
    }
    // The answer comes back through a slot, so the hand-over and the wait for it are one
    // function for every `T` (`run_on_worker`), not one each.
    let slot = Arc::new(std::sync::Mutex::new(None));
    let put = slot.clone();
    run_on_worker(Box::new(move || {
        let v = work();
        *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
    }))?;
    let v = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    v.ok_or_else(|| HelixError::new("internal: a worker ended without its answer", 0, 0))
}

/// Run `job` on this thread's worker and wait for it, watching the limits. The worker is
/// started by the first call and kept for the next: waking it costs a few microseconds where
/// starting a thread costs tens to hundreds. A limit abandons the call: the worker finishes it
/// alone, its answer is dropped, and the next call starts another. A panic in `job` is this
/// thread's, as if it had run here.
fn run_on_worker(job: Job) -> Result<(), HelixError> {
    // Taken out while it runs: the slot stays empty if the call is abandoned.
    let kept = HERE.try_with(|h| h.try_borrow_mut().ok().and_then(|mut h| h.worker.take())).ok().flatten();
    let worker = match kept {
        Some(w) => w,
        None => Worker::start()?,
    };
    let (desk, wake) = &*worker.desk;
    locked(desk).job = Some(job);
    wake.notify_all();
    // A limit drops `worker`, which lets it go once it has finished the call.
    let answer = wait_for(|d| {
        let mut at = locked(desk);
        if at.answer.is_none() {
            at = wait_on(wake, at, d);
        }
        at.answer.take()
    })?;
    let _ = HERE.try_with(|h| {
        if let Ok(mut h) = h.try_borrow_mut() {
            h.worker = Some(worker);
        }
    });
    answer.unwrap_or_else(|p| std::panic::resume_unwind(p));
    Ok(())
}

/// How long a loop of our own may run between two looks at the limits ([`Looks`]): about a
/// millisecond's worth of its inner steps (a sieve's mark, a row of a Gram-Schmidt pass).
const HEAVY_UNITS: u128 = 1 << 20;

/// How much work a library call may do on the evaluation's own thread when something can
/// interrupt it: 2²⁸ multiply-adds. Handing a call to the worker and taking its answer back
/// costs 2 to 4 µs (up to 60 µs on a loaded machine); at this size the quickest of these calls (a matrix product, n = 645, on
/// several cores) takes about 3 ms, and the others 8 to 16 ms. Below it, a stop waits for the
/// call: that long here, a few times longer on a phone's core. ADR 0074 has the measurements
/// and the trade.
const OFF_THREAD_UNITS: u128 = 1 << 28;

/// A library call whose time its arguments' size does not bound — a matrix product is n³ on n²
/// numbers — and which cannot look at a limit itself. When a stop or a deadline can end the
/// evaluation and there is more than [`OFF_THREAD_UNITS`] of it, it runs on the thread's worker
/// ([`off_thread`]), so the limit ends the evaluation on time; the abandoned work is finite,
/// finishes by itself, and its answer is dropped. Otherwise it runs here, exactly as it did,
/// and with a step budget alone it is never moved: builtins take no steps.
pub(crate) fn heavy<T: Send + 'static>(units: u128, work: impl FnOnce() -> T + Send + 'static) -> Result<T, HelixError> {
    if units <= OFF_THREAD_UNITS || !interruptible() {
        return Ok(work());
    }
    off_thread(work)
}

/// One line of standard input for `read_int`, `None` at its end. Read here while nothing can
/// interrupt the read. Otherwise the line is read by a reader thread the first such read
/// starts, which then reads every later line too, in order: a read a limit ends leaves the
/// line it was waiting for to the next read, not to an abandoned thread.
pub(crate) fn stdin_line() -> Result<Option<String>, HelixError> {
    use std::io::BufRead;
    use std::sync::OnceLock;
    /// The lines the reader thread has read and no read has taken, whether input ended, and
    /// whether the reader has been started.
    type Lines = (Mutex<(std::collections::VecDeque<String>, bool, bool)>, Condvar);
    static LINES: OnceLock<Lines> = OnceLock::new();
    if !interruptible() && LINES.get().is_none() {
        let mut buf = String::new();
        return Ok(match std::io::stdin().lock().read_line(&mut buf) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(buf),
        });
    }
    let (lines, wake) = LINES.get_or_init(|| (Mutex::new((std::collections::VecDeque::new(), false, false)), Condvar::new()));
    let start = !std::mem::replace(&mut locked(lines).2, true);
    if start {
        let spawned = std::thread::Builder::new().name("helix-stdin".into()).spawn(|| {
            let Some((lines, wake)) = LINES.get() else { return };
            loop {
                let mut buf = String::new();
                let read = std::io::stdin().lock().read_line(&mut buf);
                let mut at = locked(lines);
                match read {
                    Ok(0) | Err(_) => at.1 = true,
                    Ok(_) => at.0.push_back(buf),
                }
                let ended = at.1;
                drop(at);
                wake.notify_all();
                if ended {
                    return;
                }
            }
        });
        // No reader: the input ends here, as a read that failed would.
        if spawned.is_err() {
            locked(lines).1 = true;
        }
    }
    wait_for(|d| {
        let mut at = locked(lines);
        if at.0.is_empty() && !at.1 {
            at = wait_on(wake, at, d);
        }
        match at.0.pop_front() {
            Some(line) => Some(Some(line)),
            None if at.1 => Some(None),
            None => None,
        }
    })
}

/// A builtin's own timeout in milliseconds, no longer than the nearest deadline leaves: what a
/// request on a socket is given, so the deadline ends it where nothing else can. `None` stays
/// `None` without a deadline.
pub(crate) fn clamp_ms(ms: Option<u64>) -> Option<u64> {
    let left = watch().and_then(|w| w.time_left()).map(|l| l.as_millis().min(u64::MAX as u128) as u64);
    match (ms, left) {
        (Some(m), Some(l)) => Some(m.min(l)),
        (m, l) => m.or(l),
    }
}

/// The running evaluation is about to wait (an app's loop between rounds): how long its
/// nearest deadline leaves, if one is in force, read without the clock when none is. The
/// wait's time is not its steps': the polling interval is not shortened for it.
pub(crate) fn before_wait() -> Option<Duration> {
    HERE.try_with(|h| {
        h.try_borrow().ok().and_then(|h| {
            let w = h.wire.as_ref().and_then(|w| w.time_left());
            let b = h.active.as_ref().and_then(|b| {
                b.last_poll.set(None);
                b.time_left()
            });
            match (w, b) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
        })
    })
    .ok()
    .flatten()
}

/// After a builtin blocked: a limit that tripped meanwhile.
pub(crate) fn after_blocking() -> Result<(), HelixError> {
    match watch() {
        Some(w) => w.check(),
        None => Ok(()),
    }
}

/// Sleep `d`, waking when a deadline passes or the host stops the run (`App::stop` unparks
/// the runtime's thread), and ending with that limit's error.
pub(crate) fn sleep(d: Duration) -> Result<(), HelixError> {
    let Some(w) = watch() else {
        std::thread::sleep(d);
        return Ok(());
    };
    let end = Instant::now() + d;
    loop {
        w.check()?;
        let now = Instant::now();
        if now >= end {
            return Ok(());
        }
        let mut wait = end - now;
        if let Some(l) = w.time_left() {
            wait = wait.min(l);
        }
        // A stop unparks this thread; a deadline is the wait's own end. A spurious wake
        // only looks again.
        std::thread::park_timeout(wait);
    }
}

/// The JIT's poll helper: called by native code when the fuel runs out. `1` stops the
/// native code (it returns at once, and the VM raises the limit); `0` continues. Never
/// unwinds: a panic here would cross an `extern "C"` boundary.
#[cfg(feature = "jit")]
pub(crate) extern "C" fn helix_jit_poll() -> i64 {
    std::panic::catch_unwind(|| match active() {
        Some(b) => b.poll() as i64,
        None => 0,
    })
    .unwrap_or(1)
}

/// `--timeout`'s duration: `500ms`, `2s`, `1.5s`, `3m`, `1h`, or a bare number of seconds.
pub(crate) fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let (num, mult) = if let Some(n) = s.strip_suffix("ms") {
        (n, 0.001)
    } else if let Some(n) = s.strip_suffix('s') {
        (n, 1.0)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60.0)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600.0)
    } else {
        (s, 1.0)
    };
    let x: f64 = num.trim().parse().ok()?;
    if !x.is_finite() || x < 0.0 || x * mult > 1.0e9 {
        return None;
    }
    Some(Duration::from_secs_f64(x * mult))
}

/// `--steps`'s count: digits, with `_` between them allowed.
pub(crate) fn parse_steps(s: &str) -> Option<u64> {
    if s.is_empty() || s.starts_with('_') || s.ends_with('_') {
        return None;
    }
    s.replace('_', "").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(steps: Option<u64>) -> Rc<Budget> {
        Budget::new(&Request { steps, ..Request::default() })
    }

    #[test]
    fn a_budget_of_n_allows_exactly_n_steps() {
        for n in [0u64, 1, 2, 7, 4096, 10_000] {
            let b = budget(Some(n));
            for i in 0..n {
                assert!(b.step().is_ok(), "step {} of {n}", i + 1);
            }
            assert!(b.step().is_err(), "step {} of {n}", n + 1);
            assert!(b.tripped());
            assert!(b.step().is_err(), "a trip is sticky");
        }
    }

    #[test]
    fn the_count_is_exact_with_no_limit() {
        let b = budget(None);
        for _ in 0..12_345 {
            b.step().unwrap();
        }
        assert_eq!(b.used(), 12_345);
    }

    #[test]
    fn a_charge_beyond_the_budget_is_refused_and_charges_nothing() {
        let b = budget(Some(10));
        for _ in 0..4 {
            b.step().unwrap();
        }
        assert!(!b.try_charge(7));
        assert_eq!(b.used(), 4);
        assert!(b.try_charge(6));
        assert_eq!(b.used(), 10);
        assert!(b.step().is_err());
    }

    #[test]
    fn a_scope_trips_before_the_run_and_closing_it_clears_the_trip() {
        let b = budget(Some(100));
        b.step().unwrap();
        let s = b.push_scope(Some(3), None);
        assert_eq!(s, 1);
        for _ in 0..3 {
            b.step().unwrap();
        }
        assert!(b.step().is_err());
        assert_eq!(b.tripped_scope(), Some(1));
        b.truncate_scopes(1);
        assert!(!b.tripped());
        assert_eq!(b.used(), 5);
        b.step().unwrap();
    }

    #[test]
    fn an_outer_limit_trips_inside_a_larger_scope() {
        let b = budget(Some(5));
        b.push_scope(Some(1_000), None);
        for _ in 0..5 {
            b.step().unwrap();
        }
        assert!(b.step().is_err());
        assert_eq!(b.tripped_scope(), Some(0));
    }

    #[test]
    fn a_rewind_undoes_steps_and_their_step_trip() {
        let b = budget(Some(3));
        let m = b.mark();
        for _ in 0..3 {
            b.step().unwrap();
        }
        assert!(b.step().is_err());
        b.rewind(m);
        assert!(!b.tripped());
        assert_eq!(b.used(), 0);
    }

    #[test]
    fn a_stop_trips_a_budget_at_its_next_poll() {
        let wire = Wire::new(None);
        let b = Budget::new(&Request { wire: Some(wire.clone()), ..Request::default() });
        for _ in 0..10_000 {
            b.step().unwrap();
        }
        wire.stop();
        let mut n = 0;
        while b.step().is_ok() {
            n += 1;
            assert!(n <= WIRE_INTERVAL);
        }
        assert_eq!(b.trip_error().message, crate::localnet::HOST_STOPPED);
    }

    #[test]
    fn a_tripped_wire_drops_the_ceiling_and_says_why() {
        let wire = Wire::new(Some((Instant::now() + Duration::from_secs(3600), "1h".into())));
        assert_eq!(wire.ceiling().load(Ordering::Relaxed), crate::interp::MAX_CALL_DEPTH);
        assert!(wire.check().is_ok());
        assert!(past_ceiling_of(&wire, 1, 1).message.contains("recursion"), "an untripped wire past its ceiling is a deep recursion");
        wire.trip(WHY_DEADLINE);
        wire.stop();
        assert_eq!(wire.ceiling().load(Ordering::Relaxed), 0);
        assert!(wire.error().unwrap().message.contains("`--timeout 1h`"), "the first reason stands");
    }

    #[test]
    fn a_watchdog_trips_its_wire_at_the_deadline_and_not_after_the_run() {
        let wire = Wire::new(Some((Instant::now() + Duration::from_millis(20), "20ms".into())));
        let dog = watchdog(&wire).unwrap();
        let t = Instant::now();
        while !wire.stopped() {
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
        drop(dog);
        let wire = Wire::new(Some((Instant::now() + Duration::from_millis(50), "50ms".into())));
        drop(watchdog(&wire).unwrap());
        std::thread::sleep(Duration::from_millis(100));
        assert!(!wire.stopped(), "a run that ended first is not tripped after it");
    }

    #[test]
    fn library_calls_share_one_worker_which_a_stop_abandons() {
        // Each test runs on its own thread, so this `HERE` and its worker are the test's own.
        let wire = Wire::new(None);
        let _here = install(None, Some(wire.clone()));
        let name = || std::thread::current().id();
        let first = off_thread(name).unwrap();
        assert_ne!(first, std::thread::current().id(), "an interruptible call runs on the worker");
        assert_eq!(off_thread(name).unwrap(), first, "the next call reuses the worker");
        let panicked = std::panic::catch_unwind(|| off_thread(|| panic!("in the worker")));
        assert!(panicked.is_err(), "a panic in the call is the caller's");
        assert_eq!(off_thread(name).unwrap(), first, "and the worker lives on");
        // A stop abandons a call in progress; the worker finishes it, and the next call, once
        // the wire is a new one, gets a worker of its own.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let stopper = {
            let wire = wire.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                wire.stop();
            })
        };
        let e = off_thread(move || wait.recv_timeout(Duration::from_secs(10)).is_ok()).unwrap_err();
        assert_eq!(e.message, crate::localnet::HOST_STOPPED);
        stopper.join().unwrap();
        let _ = go.send(());
        let _again = install(None, Some(Wire::new(None)));
        assert_ne!(off_thread(name).unwrap(), first, "an abandoned worker is not reused");
    }

    #[test]
    fn durations_and_counts_parse() {
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("2s"), Some(Duration::from_secs(2)));
        assert_eq!(parse_duration("1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("x"), None);
        assert_eq!(parse_duration("-1s"), None);
        assert_eq!(parse_steps("1_000_000"), Some(1_000_000));
        assert_eq!(parse_steps("_1"), None);
        assert_eq!(parse_steps("1e6"), None);
    }
}
