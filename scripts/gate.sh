#!/usr/bin/env bash
# The iteration gate: clippy + the full test suite + the VM/tree-walker parity diff,
# run on a fast profile. This is the check to run after every change.
#
# WHY THIS EXISTS: `[profile.release]` is a *shipping* profile — `lto = "fat"` +
# `codegen-units = 1` links the whole dependency tree (noodles, cranelift, parquet; polars
# too in a `dataframes` build) as one LLVM unit, which is many minutes and gigabytes in a
# single rustc. Running `cargo test
# --release` for routine gating paid that cost on every build. The `gate` profile
# (Cargo.toml) keeps `opt-level = 3` — so the differential fuzzers and perf tests run
# at full speed — but drops LTO and parallelises codegen, making a rebuild minutes
# faster and memory-light. Optimization level does not change any test's pass/fail, so
# this is a faithful gate; `release` is only needed to validate the actual shipped
# binary.
#
#   Usage: scripts/gate.sh [--quick] [gate|dev|release]     (default: gate)
#     gate    - opt-3, no LTO (fast + full-speed tests)   <- use this normally
#     dev     - unoptimized crate (fastest compile; slower fuzzers)
#     release - the real shipping build (fat-LTO, slow)   <- pre-ship only
#     --quick - the mid-iteration loop (see QUICK below). NOT the merge bar.
set -uo pipefail
cd "$(dirname "$0")/.."

QUICK=0
ARGS=()
for a in "$@"; do
  case "$a" in
    --quick) QUICK=1 ;;
    *) ARGS+=("$a") ;;
  esac
done
# GATE_QUICK=1 is the older spelling of --quick.
if [ "${GATE_QUICK:-0}" = "1" ]; then QUICK=1; fi

PROFILE="${ARGS[0]:-gate}"
case "$PROFILE" in
  # `postgres` is built into the gate (2026-09-04) so its wire-protocol tests — a fake
  # server proving what the client sends — run in every gate. It was the one feature whose
  # tests ran nowhere: not here, not in CI. It adds rustls to the build, once.
  gate)    TEST_ARGS=(--profile gate --features postgres); BIN=./target/gate/helix ;;
  dev)     TEST_ARGS=(--features postgres);               BIN=./target/debug/helix ;;
  release) TEST_ARGS=(--release --features postgres);      BIN=./target/release/helix ;;
  *) echo "unknown profile '$PROFILE' (use gate|dev|release)"; exit 2 ;;
esac

# Use mold if it's installed — a faster linker for the iteration loop. Scoped to this
# script on purpose: the shipping `release` build (and any machine/CI without mold)
# keeps the default linker, so this is a pure local speedup with zero portability risk.
if command -v mold >/dev/null 2>&1; then
  export RUSTFLAGS="${RUSTFLAGS:-} -Clink-arg=-fuse-ld=mold"
fi

rc=0
T0=$SECONDS
PHASE_T=$SECONDS
log() {
  printf '\n=== %s (prev phase %ss, total %ss) ===\n' "$1" "$((SECONDS - PHASE_T))" "$((SECONDS - T0))"
  PHASE_T=$SECONDS
}

# QUICK: the mid-iteration loop, in minutes rather than the full gate's 6-20. LOUDLY not the
# merge bar: no full CLI suite, no dual-engine campaign, no dfdiff, no vmparity, no checkall.
# It runs
#   1. clippy, exactly as the full gate does (`--all-targets -D warnings`);
#   2. the unit tests, of both crate roots (`--lib --bins`). Since ADR 0069 step 2 the module
#      tree, and with it every unit test, is the LIBRARY's (`src/lib.rs`); `src/main.rs` is the
#      command line and has none today. Before that, lib.rs was empty and the tests were the
#      bin's, so `--lib` alone ran ZERO tests while reporting success -- the old GATE_QUICK=1
#      loop ran exactly that, so it could not fail -- and naming one target can go stale again.
#      The step fails if no target ran a test (GATE_QUICK=1 now means --quick);
#   3. `helix check` and `helix fmt --check` on the .helix files that changed;
#   4. the CLI tests whose NAMES contain a word the table below gives for a changed file, plus
#      every CLI test whose `fn` line the diff adds. That table is the whole mapping: a test
#      runs because its name contains `markup`, not because anything inferred a dependency.
#      A change the table does not cover runs no CLI test, and says so.
# "Changed" is the diff from where this branch left origin/main (or HEAD when there is no
# origin/main), committed or not, plus untracked files.
if [ "$QUICK" = "1" ]; then
  echo "== QUICK GATE — NOT the merge bar: run 'bash scripts/gate.sh < /dev/null' before calling a change done =="
  BASE=$(git merge-base HEAD origin/main 2>/dev/null || git rev-parse HEAD)
  mapfile -t CHANGED < <( { git diff --name-only "$BASE"; git ls-files --others --exclude-standard; } | sort -u)
  echo "changed since ${BASE:0:12}: ${#CHANGED[@]} file(s)"

  # changed-file pattern -> words a related CLI test's name contains.
  words_for() {
    case "$1" in
      src/markup.rs|src/parser.rs|src/lexer.rs) echo "markup parse syntax" ;;
      src/module.rs|src/pkg.rs|src/registry.rs) echo "import module depend package lock manifest workspace" ;;
      src/main.rs|src/cli.rs|src/run.rs|src/climain.rs) echo "check lint cli help version args" ;;
      src/types.rs|src/types/*) echo "check type" ;;
      src/fold/*) echo "fold" ;;
      src/view.rs|std/ui.helix|src/style.rs|src/style_palette.rs|src/uidocs.rs) echo "ui_ view app markup style" ;;
      src/serve.rs|src/http.rs|src/net.rs|src/localnet.rs|src/cookiejar.rs) echo "http serve" ;;
      src/jit.rs|src/jit/*) echo "engine corpus jit" ;;
      src/vm.rs|src/vm/*|src/bytecode.rs|src/bytecode/*|src/interp.rs|src/interp/*|src/value.rs|tests/corpus/*) echo "engine corpus" ;;
      src/docs.rs|src/syntaxdocs.rs|src/apisearch.rs|src/envdocs.rs|docs/reference.md) echo "describe doc search reference" ;;
      src/fmt.rs) echo "fmt format" ;;
      src/emit_rust.rs) echo "emit rust" ;;
      src/effects.rs|src/capability.rs) echo "effects capab" ;;
      src/launch.rs) echo "capab cli build bundle replay watch" ;;
      src/doctest.rs) echo "test_ doc" ;;
      src/dataframe.rs|src/backend/*|src/framefmt.rs) echo "dataframe frame csv" ;;
      src/db.rs|src/pg/*) echo "db sql postgres" ;;
      src/python.rs|src/managed.rs) echo "python" ;;
      src/tape.rs|src/devwatch.rs) echo "replay watch" ;;
      src/bundle.rs|src/hbc.rs|src/appbuild.rs) echo "build bundle" ;;
      src/jitexplain.rs|scripts/jitlive.py) echo "explain jit" ;;
    esac
  }
  WORDS=()
  HELIX_CHANGED=()
  for f in "${CHANGED[@]}"; do
    for w in $(words_for "$f"); do WORDS+=("$w"); done
    case "$f" in
      tests/corpus/*) ;;  # negative fixtures that must NOT check; the corpus test pins them
      *.helix) [ -f "$f" ] && HELIX_CHANGED+=("$f") ;;
    esac
  done
  # The CLI tests this diff adds or edits the `fn` line of, by name.
  while read -r t; do WORDS+=("$t"); done < <(git diff "$BASE" -- tests/cli.rs | sed -n 's/^+fn \([a-z0-9_]*\)(.*/\1/p')
  mapfile -t WORDS < <(printf '%s\n' "${WORDS[@]}" | sed '/^$/d' | sort -u)

  log "clippy (--all-targets -D warnings)"
  CLOG=$(mktemp)
  cargo clippy --all-targets --features postgres -- -D warnings >"$CLOG" 2>&1 || rc=1
  grep -E "^error|^warning:" "$CLOG" | tail -8 || true
  tail -1 "$CLOG"
  rm -f "$CLOG"

  log "unit tests (--lib --bins, $PROFILE)"
  TLOG=$(mktemp)
  cargo test "${TEST_ARGS[@]}" --lib --bins >"$TLOG" 2>&1 || rc=1
  grep -E "test result:|FAILED|error\[|panicked" "$TLOG" | cut -c1-240 | tail -12
  # A run that ran nothing is a failure, not a pass — the trap the `--lib` loop fell into.
  if ! grep -qE "test result: (ok|FAILED)\. [1-9][0-9]* passed" "$TLOG"; then
    echo "the unit-test step ran no test — that is a failure, not a pass"
    rc=1
  fi
  rm -f "$TLOG"

  log "helix check + fmt --check on ${#HELIX_CHANGED[@]} changed .helix file(s)"
  cargo build "${TEST_ARGS[@]}" >/dev/null 2>&1 || rc=1
  if [ "${#HELIX_CHANGED[@]}" -gt 0 ]; then
    "$BIN" check "${HELIX_CHANGED[@]}" 2>&1 | tail -6 || rc=1
    "$BIN" fmt --check "${HELIX_CHANGED[@]}" 2>&1 | tail -6 || rc=1
  else
    echo "(none)"
  fi

  log "related CLI tests"
  if [ "${#WORDS[@]}" -gt 0 ]; then
    echo "names containing: ${WORDS[*]}"
    TLOG=$(mktemp)
    cargo test "${TEST_ARGS[@]}" --test cli -- "${WORDS[@]}" >"$TLOG" 2>&1 || rc=1
    grep -E "test result:|FAILED|error\[|panicked" "$TLOG" | cut -c1-240 | tail -12
    rm -f "$TLOG"
  else
    echo "no changed file is in the table in scripts/gate.sh, so no CLI test ran"
  fi

  log "process-state (src/ against ADR 0069's audit table)"
  python3 scripts/process-state.py 2>&1 | tail -12 || rc=1

  log "QUICK_RC=$rc — NOT the merge bar: the full gate is 'bash scripts/gate.sh < /dev/null'"
  exit "$rc"
fi

# `-D warnings`, EXACTLY AS CI RUNS IT. Without it this step reported and moved on, so a
# change could be green here and red there — which is precisely what happened: threading two
# parameters into a JIT analysis pushed it to 8 arguments, `too_many_arguments` fired only in
# CI, and the local gate had said RC=0. A gate that disagrees with the gate is not a gate.
log "clippy (--all-targets -D warnings)"
CLOG=$(mktemp)
cargo clippy --all-targets --features postgres -- -D warnings >"$CLOG" 2>&1 || rc=1
grep -E "^error|^warning:" "$CLOG" | tail -8 || true
tail -1 "$CLOG"
rm -f "$CLOG"

log "tests ($PROFILE)"
TLOG=$(mktemp)
cargo test "${TEST_ARGS[@]}" >"$TLOG" 2>&1 || rc=1
grep -E "test result:|FAILED|error\[|panicked" "$TLOG" | tail -25

# THE DUAL-ENGINE DIFFERENTIAL CAMPAIGN. It once ran NOWHERE: when it was added, `native-df`
# was not in Cargo.toml's `default` (it is since ADR 0033 Stage 4; `dataframes`, the polars
# oracle, is the one a plain build lacks), this script ran a bare `cargo test`, and CI's
# only native-df step was a clippy WITHOUT `--all-targets` — so the test targets
# were never even compiled. 28 `#[test]` in src/backend/native/tests.rs, including
# every `mod against_the_oracle` comparison against the polars oracle, were written,
# reviewed, committed, and then executed by nothing. docs/testing.md told readers
# they ran through this script.
#
# Scoped to `backend::native` and given its OWN target dir: the feature set differs
# from the main build, so sharing a target dir would make the two invocations evict
# each other's cache on every gate run. ~47s warm, nearly all of it the crate
# recompile; the tests themselves are 0.02s.
# CLIPPY ON THE OTHER FEATURE SET. When this was written `src/backend/native/` was `#[cfg]`-ed
# out of a default build; since ADR 0033 Stage 4 it is `src/backend/polars.rs` (and every
# `cfg(feature = "dataframes")` path) that a default build drops, so the lint step above never
# sees a line of it — and a lint error there is a CI
# failure that a green local gate cannot predict. That happened TWICE in one day (a
# collapsible `if`, both times), which is the definition of a gate that does not gate.
# `target/dual` is the same directory the two steps below use, so this is a link, not a
# rebuild.
#
# `--no-default-features --features appliance` is deliberately NOT here: it shares no
# build artifacts with either target dir, so it would mean a third full compile of the
# crate on every gate run. It stays a CI-only check; this catches the overlapping
# majority, which is every line of the native backend.
log "clippy (--features dataframes -D warnings)"
CLOG=$(mktemp)
CARGO_TARGET_DIR=target/dual cargo clippy --all-targets --features dataframes -- -D warnings >"$CLOG" 2>&1 || rc=1
grep -E "^error|^warning:" "$CLOG" | tail -5 || true
rm -f "$CLOG"

log "dual-engine differential (native default + polars oracle)"
# `--lib`: the unit tests are the library's since ADR 0069 step 2. This step said `--bins` while
# they were the bin's, and a filter that matches nothing reports `ok. 0 passed` -- so, as in the
# quick gate, a run that ran no test fails.
CARGO_TARGET_DIR=target/dual cargo test "${TEST_ARGS[@]}" --features dataframes --lib backend::native >"$TLOG" 2>&1 || rc=1
grep -E "test result:|FAILED|error\[|panicked" "$TLOG" | tail -5
if ! grep -qE "test result: (ok|FAILED)\. [1-9][0-9]* passed" "$TLOG"; then
  echo "the dual-engine step ran no test — that is a failure, not a pass"
  rc=1
fi
rm -f "$TLOG"

# ...AND THEN THE WHOLE-PROGRAM DIFF, which until now ran nowhere either. ADR 0036
# created `dfdiff.sh` precisely because the verb-level campaign above was green while
# SIXTEEN semantic divergences were live: the deltas hid in expression shapes no verb
# test built. docs/testing.md and docs/execution-engine.md both describe it as a gate.
# It was not one — it ran only when a human typed it, which is the same shape as the
# 28 tests above being "executed by nothing", one layer up.
#
# The test step does NOT produce the binary this needs (`cargo test --lib` builds the
# test harness, not the plain bin), so the link is explicit. Measured on this box: 363ms
# to link against the already-warm deps, 2.9s for 120 programs under both backends.
log "dfdiff (every tracked program under BOTH DataFrame backends)"
CARGO_TARGET_DIR=target/dual cargo build "${TEST_ARGS[@]}" --features dataframes >/dev/null 2>&1 || rc=1
bash scripts/dfdiff.sh 2>&1 | tail -2 || rc=1

log "vmparity (BIN=$BIN)"
if [ ! -x "$BIN" ]; then cargo build "${TEST_ARGS[@]}" >/dev/null 2>&1 || rc=1; fi
# `|| rc=1` is load-bearing and was missing: `pipefail` makes the pipeline carry
# vmparity's status, but nothing assigned it to `rc`, so the phase could not fail the
# gate even once the script itself started exiting non-zero. `checkall` one phase below
# always had it; this line did not.
BIN="$BIN" bash scripts/vmparity.sh 2>&1 | tail -2 || rc=1

# NATIVE CODE IS GENERATED HERE, or the parity above compared the VM with itself. Falling
# off the JIT is silent, so nothing else in this gate can tell a working JIT from one that
# declined everything; this fails unless `jit-explain` reports known kernels compiled, and
# its selftest fails unless the same check rejects the binary with the JIT switched off.
# Under 2 s. (On a target the JIT does not generate code for, this phase fails: that is
# the truth about the gate on that machine, not a bug in it.)
log "jitlive (native code is generated; the check can fail)"
python3 scripts/jitlive.py --bin "$BIN" --selftest 2>&1 | tail -1 || rc=1
python3 scripts/jitlive.py --bin "$BIN" 2>&1 | tail -1 || rc=1

# Everything above RUNS its programs, so none of it covers a `bench/` program that needs
# a generated fixture before it will start — which is how nine of them rotted against
# ADR-0017's namespace flattening until a release build tripped over one. ~30 ms.
log "checkall (every .helix type-checks)"
BIN="$BIN" bash scripts/checkall.sh 2>&1 | tail -1 || rc=1

# Every relative `.md` link in docs/ and the top-level docs resolves. ADR cross-references
# rotted to seventeen dead links before anything read them. Stdlib Python, ~50 ms.
log "doclinks (every relative .md link resolves)"
python3 scripts/doclinks.py 2>&1 | tail -6 || rc=1

# Every piece of process-wide state is in ADR 0069's audit table (D5), and nothing outside
# src/main.rs reads the environment, the executable or the arguments but through src/launch.rs,
# so an embedded runtime reads none of the host's (D4). A new static, thread-local, environment
# read or process-wide call fails here until the table says what it is. Stdlib Python, ~0.2 s.
log "process-state (src/ against ADR 0069's audit table)"
python3 scripts/process-state.py 2>&1 | tail -12 || rc=1

log "GATE_RC=$rc"
exit "$rc"
