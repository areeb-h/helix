# The embedding benchmark

Where `helix::embed` spends instructions, time, bytes, memory and wake-ups — from `App::start` to
the first `on_frame`, per event, idle — and the same for the path it replaces (a `helix run` child
serving SSE on a localhost port), on the same machine and the same library build. The numbers,
the machine and the ranked list of what to optimise are in [`RESULTS.md`](RESULTS.md).

Everything runs on x86-64 Linux with valgrind (callgrind, DHAT), strace and Python 3 (standard
library only). Nothing needs the network.

## What is here

| | |
|---|---|
| `host/` | A crate of its own (its own workspace and lockfile, started from the root's) that links `helix` as a phone shell does: `default-features = false, features = ["mobile"]`. Its binaries: |
| `host/src/bench.rs` → `embed-bench` | Runs an app through `helix::embed`: first frame, events, ticks, idle wake-ups, threads, RSS, as JSON lines (`embed-bench --help`). mimalloc is its global allocator, as it is the `helix` executable's. |
| `embed-bench-sysalloc` | The same on the system allocator, which DHAT can see. |
| `host/src/child.rs` → `child-bench` | The same measurements over the old path: spawns `helix run app.helix --port P`, takes the session cookie from the link it prints, reads `/events` (SSE) on a thread and POSTs events on one keep-alive connection. Times are taken at the client. |
| `host/src/minimal.rs` → `minimal-host` | `docs/embedding.md`'s minimal host, for the size experiments. |
| `profile.toml` | The one profile every measurement uses (`embedbench`: opt-level 3, no LTO, 16 codegen units, symbols kept, `panic = "unwind"`). |
| `apps/clock.helix` | The smallest app with a standing `ui.every(1000, "tick")`, for the idle measurement. |
| `apps/starter/` | rust-mobile's starter (`templates/app/app.helix`, at rust-mobile `1cd3373`) and the `rm` library it imports (`ui/rm.helix`, `ui/rm_style.helix`), formatted by `helix fmt`: an app as an agent begins one, for the performance gate's `check` group. |
| `events/*.jsonl` | The events sent: stopwatch start/lap/stop/reset, a gallery tab switch three ways round. |
| `run.py` | Builds, runs, reads callgrind's dumps, writes JSON under `target/embed-perf/results/`. |

## Running

```
bench/embed/run.py build          # the hosts and the `helix` executable, in ONE cargo invocation
bench/embed/run.py all            # startup, events, phases, idle-ir, frames, wall, idle, memory
bench/embed/run.py size           # stripped sizes by profile and by feature, symbols by crate (slow:
                                  # one fat-LTO build per row, each in its own target directory,
                                  # deleted after it is measured)
```

Each measurement is also its own command (`startup`, `events`, `phases`, `idle-ir`, `frames`,
`wall`, `idle`, `memory`); `--apps stopwatch,gallery,clock` picks the apps, `--runs`, `--cycles`,
`--wall-cycles`, `--idle-secs` and `--phase-n` the repetitions. `--bin-dir` measures binaries
copied elsewhere. A build refuses to start with under 2 GB free; where `target/agents.lock` exists
(several worktrees sharing one target directory) every cargo command runs under it.

`build` makes the hosts and the `helix` executable in one cargo invocation (`-p helix-embed-bench
-p helix --bins`), so both link the same `libhelix` build, with the phone's features and no JIT.

## How each number is taken

- **Start-up phases** (`startup`). `embed-bench app --exit-at-first-frame` under callgrind, with
  a dump at the entry to each phase function (`App::start`, `Loader::load_file`, after
  `parse_after`, `types::check`, `fold::fold_program`, `ufcs::resolve_by_type`,
  `bytecode::compile_with_types`, `vm::run`, `host_link`, the session's `aes_keygen`, each
  `sha256`, each `view_*` builtin, `to_json`, the loop's wait, and the closure that hands a frame
  to `on_frame`). Each dump holds exactly the instructions between two such moments, on every
  thread; inside a segment, inclusive costs (callgrind_annotate) and self costs bucketed by crate
  and module say what it is. The cut points are the library's own functions, so the host needs no
  markers; `run.py` checks that each is still a symbol in the binary (an inlined or renamed one
  would silently never cut).
- **Per event** (`events`). The same, with dumps at `App::send`, the frame closure and the
  loop's wait: `send` is `App::send` → `on_frame`, `tail` is `on_frame` → the loop's next wait.
  The stopwatch's events go to a copy with its `ui.every(50, "tick")` removed (written by
  `run.py`), so no tick falls between an event and its frame; ticks are measured apart (`wall`).
- **Phases of one event** (`phases`). The VM runs `update`, `view`, the diff and the encoding in
  one go, so they are measured by difference: the app's file with its `main` renamed and a `main`
  that calls one piece N times on varying inputs, under callgrind with the `helix` executable, minus
  the same loop calling nothing.
- **Wall time** (`wall`). 20 fresh processes per number (first frame of a process whose files are
  in the page cache), 20 starts in one process, and 30 event cycles after a warm-up cycle with
  20 ms between events, for both paths. Median, p10, p90, min and max.
- **Idle** (`idle`, `idle-ir`). Each thread's voluntary and involuntary context switches over 30 s
  from `/proc/<pid>/task/*/status`, and the syscalls in the same window with `strace -f -c`
  attached; callgrind's instructions per loop round from dumps at the wait.
- **Memory** (`memory`, and `wall`'s `/proc` readings). VmHWM and VmRSS; DHAT's totals for
  start-up and for start-up plus about 100 events (their difference is the events').
- **Frames** (`frames`). Every frame written out and split by field.
- **Size** (`size`). `minimal-host` built at each profile and feature set, stripped with `strip`,
  gzipped (`-9`, about what an APK's deflate gives); `nm -S --size-sort --demangle` on the
  unstripped speed-tuned build, grouped by crate; the embedded `std/*.helix` text found in the
  stripped binary; `aarch64-unknown-linux-gnu` where `aarch64-linux-gnu-gcc` is installed.
