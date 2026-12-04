# `helix::embed`: where the time, bytes, memory and wake-ups go

Measured 2026-11-29 with the harness in this directory (`README.md` says how each number is
taken). This is a measurement: nothing in Helix was changed to take it. The ranked list of what
to optimise, with the gain each would buy by these numbers, is at the end.

## Setup

| | |
|---|---|
| Helix | `main` at `821d4aa` (v0.16.0), library unmodified; harness on `claude/embed-perf` (the commit adding this file) |
| Features | `--no-default-features --features mobile` (http, mimalloc, native-df, regex; no JIT) for the hosts **and** the `helix` executable, built in one cargo invocation so both link the same library build |
| Profile | `bench/embed/profile.toml`: opt-level 3, no LTO, 16 codegen units, symbols kept, `panic = "unwind"` (the size section also measures fat LTO) |
| Toolchain | Rust 1.100.0, valgrind 3.22.0 (callgrind, DHAT), strace 6.8, Python 3.13 |
| Machine | x86-64 Linux 6.18 VM, 4 × Intel Xeon @ 2.10 GHz, 15 GB RAM, shared with other agents' builds (load average 2–3 during the wall-clock runs, which is why the spreads are wide; the instruction counts do not depend on it) |
| Apps | `examples/apps/stopwatch.helix` (3.3 KB), `examples/apps/gallery.helix` (the std.ui gallery: every component, a 10,000-row DataFrame), `bench/embed/apps/clock.helix` (the smallest app with `ui.every(1000)`) |
| Hosts | `embed-bench` (mimalloc as global allocator, as the `helix` executable has; mimalloc's default options), `embed-bench-sysalloc` (system allocator), `child-bench` (spawns `helix run`, reads SSE) |

Instruction counts (callgrind `Ir`) are the primary metric: they repeat to within ~0.1% run to
run (stopwatch start-up: 250,186,504 and 250,191,017 Ir in two runs). One caveat: valgrind hides
SHA-NI, so `sha256` runs its portable code under callgrind; natively it uses the CPU's SHA
instructions (x86 SHA-NI here, ARMv8 SHA2 on a phone), so its rows overstate the device by
roughly an order of magnitude.

## 1. Start-up: `App::start` to the first `on_frame`

callgrind Ir, cut at the entry to each phase function (the cut points are listed in `README.md`).
The process's own start and the host reading the file (0.39 ms, 1.6 M Ir) come before
`App::start` and are not counted.

| phase | stopwatch Ir | % | gallery Ir | % | clock Ir | % |
|---|---:|---:|---:|---:|---:|---:|
| `App::start`: authority, channel, the runtime's thread | 42,261 | 0.0 | 71,115 | 0.0 | 42,116 | 0.0 |
| the app: read, lex, parse | 1,141,954 | 0.5 | 11,912,042 | 2.3 | 307,583 | 0.1 |
| std.ui: resolve the import, copy the text, lex, parse | 63,893,210 | **25.5** | 63,800,924 | 12.5 | 63,885,830 | 26.1 |
| module load: namespacing, assemble, bind `main` | 10,519,338 | 4.2 | 12,477,999 | 2.4 | 10,355,420 | 4.2 |
| type check | 29,856,869 | 11.9 | 84,655,227 | **16.6** | 27,215,295 | 11.1 |
| fold + specialise (ADR 0050/0051) | 69,154,496 | **27.6** | 110,472,016 | **21.6** | 68,039,032 | 27.8 |
| receiver rewrite (ufcs) | 2,488,441 | 1.0 | 3,187,557 | 0.6 | 2,443,439 | 1.0 |
| bytecode compile | 27,541,147 | 11.0 | 38,771,304 | 7.6 | 27,114,848 | 11.1 |
| top level (std.ui's and the app's constants), `main`, `ui.app` | 92,610 | 0.0 | 90,669,572 | 17.7 | 86,958 | 0.0 |
| `ui.app`: restore, `design_of` (the default design's tokens) | 33,275,665 | **13.3** | 31,898 | 0.0 | 33,297,613 | 13.6 |
| session key and token (unused by an embedded app), `css_with` (the stylesheet) | 3,497,329 | 1.4 | 3,488,891 | 0.7 | 3,497,670 | 1.4 |
| sha256(CLIENT), theme, `view(init)` #1 | 3,523,827 | 1.4 | 21,197,747 | 4.1 | 3,447,318 | 1.4 |
| `view_classes` (parses the tree) | 106,514 | 0.0 | 14,801,709 | 2.9 | 46,347 | 0.0 |
| `utility_css`, `view(init)` #2, timers, subscriptions | 114,937 | 0.0 | 21,008,042 | 4.1 | 105,113 | 0.0 |
| loop round 1: the host's subscription | 35,792 | 0.0 | 39,944 | 0.0 | 36,425 | 0.0 |
| `view_diff(missing, tree)`: the tree as wire (parses it again) | 86,564 | 0.0 | 15,509,059 | 3.0 | 30,626 | 0.0 |
| sha256 of the stylesheet | 3,768,731 | 1.5 | 3,872,151 | 0.8 | 3,742,043 | 1.5 |
| sha256 of the utilities, the frame record | 7,104 | 0.0 | 340,757 | 0.1 | 30,509 | 0.0 |
| `to_json` of the first frame | 1,044,228 | 0.4 | 14,821,730 | 2.9 | 998,398 | 0.4 |
| **total** | **250,191,017** | 100 | **511,129,684** | 100 | **244,722,583** | 100 |

Grouped:

| | stopwatch | gallery | clock |
|---|---:|---:|---:|
| **front end** (load, lex, parse, check, fold, compile) | **81.8%** (204.6 M) | **63.7%** (325.3 M) | **81.5%** (199.4 M) |
| running the program's top level to `ui.app` | 0.0% | 17.7% (the gallery's own 10,000-row table) | 0.0% |
| std.ui set-up: design, stylesheet, session, client hash | 16.1% (40.3 M) | 4.8% | 16.4% |
| views, classes, utilities | 0.1% | 7.0% | 0.1% |
| first frame: subscription, diff, hashes, JSON | 2.0% | 6.8% | 2.0% |

Lexing vs parsing (inclusive `parse_after`; the rest of the segment is the top-level lex):

| | stopwatch | gallery | std.ui (each app) |
|---|---:|---:|---:|
| lex | 538,616 | 5,306,783 | 30.4 M |
| parse | 603,338 | 6,605,259 | 33.5 M |

What the code is, as self cost over the whole start-up: allocator 14%, string formatting
(`core::fmt`, `String` writes and clones) 12–13%, memcpy/memcmp 6.4%, hashing (SipHash) 4.9%:
together a third of the start-up is allocation, formatting and copying, spread over the
phases above. Inside the type checker, `core::fmt` alone is 28% (stopwatch) to 38% (gallery) of
its cost — `<str as Debug>::fmt`, `DebugTuple` and `String::write_str` at the top of its self
cost. Inside fold, the tree-walker evaluating pure calls is 55 M of 69 M inclusive, the
specialiser 30 M, and `Expr` clones 25 M (stopwatch).

**The clock is the fixed cost of std.ui.** It is the smallest app there is, and its start-up is
244.7 M Ir against the stopwatch's 250.2 M: std.ui's front end (199.4 M), its default design
(33.3 M) and its stylesheet and hashes (~11 M) are 98% of a small app's first frame.

Of std.ui's 289,884 bytes of text, 65,477 are the browser page script (`CLIENT`) and 10,838 the
replay viewer's JS and CSS: 26% of what is lexed and parsed on every start is code a native host
never runs (its only use embedded is `sha256(CLIENT)` for the first frame's `client` field).

### Wall time

ms, median [p10–p90], min–max; 20 fresh processes (files in the page cache: a warm launch) or 20
starts in one process.

| app | embedded, fresh process | embedded, restart in-process | child: spawn → link printed | child: spawn → first SSE frame at the client |
|---|---|---|---|---|
| stopwatch | **47.2** [39.4–51.4], 38.1–59.4 | 41.8 [39.6–58.6], 36.0–60.1 | 73.1 [52.8–79.8], 49.8–94.8 | **74.5** [54.1–81.7], 50.7–96.5 |
| gallery | **98.5** [84.1–124.0], 66.2–153.7 | 93.4 [76.2–121.5], 65.8–130.1 | 97.1 [82.7–115.1], 78.0–128.7 | **105.6** [89.3–123.6], 85.8–140.8 |

`App::start` itself returns at the end of the front end (52 ms of the 59 ms in one stopwatch
run): a host blocks that long unless it calls `start` off its UI thread. `App::stop` takes
1.5 ms (stopwatch) to 2.4 ms (gallery), median.

The child path costs a process spawn, a second 31 MB executable to load, a TCP session
handshake and SSE; the Helix work is the same. That is ~27 ms of the stopwatch's 75 ms here and
~7 ms of the gallery's. For both paths **the front end is most of a first frame**, which is why
the owner's field numbers for the two paths overlap (78–97 vs 78–113 ms): embedding removed the
spawn, not the work.

## 2. Per event: `App::send` → `on_frame`

callgrind Ir; the median over the cycles after the first (the first cycle is shown apart: it is
within 1–7% of the rest). `on_frame → wait` is what the loop does after handing the frame over,
before it waits again (timers, subscriptions, the loop's tail call).

| app | event | send → on_frame | on_frame → wait | frame bytes | first cycle |
|---|---|---:|---:|---:|---:|
| stopwatch | start | 590,466 | 35,192 | 262 | 626,546 |
| stopwatch | lap | 641,981 | 35,982 | 181 | 683,160 |
| stopwatch | stop | 660,522 | 38,165 | 261 | 657,947 |
| stopwatch | reset | 573,348 | 35,746 | 67 | 578,309 |
| gallery | tab switch | **57,835,975** | 1,510,254 | **344** | 58,147,703 |

The three tab switches (preferences, about, account) are within 0.1% of each other.

Inside `send → on_frame` (inclusive Ir of the native builtins; the rest is the VM running
`update`, `view` and the loop):

| | view_diff | view_classes | of which parsing the view tree (`view::parse`) | to_json | everything else |
|---|---:|---:|---:|---:|---:|
| stopwatch, start | 152,098 | 80,504 | 198,875 (34%) | 31,444 | 326,420 |
| gallery, tab | 25,585,766 | 13,820,241 | **34,426,068 (60%)** | 39,908 | 18,390,060 |

And each piece of a tab switch on its own, by difference (Ir per call; `phases`):

| | update | view | diff | classes | utility_css | encode (`to_json`) | html | first diff |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stopwatch | 9,902 | 104,804 | 324,895 | 146,841 | 63,444 | 51,700 | 167,640 | 218,591 |
| gallery | 5,261 | **19,255,427** | **25,454,176** | **13,791,461** | 1,733,465 | 40,723 | 13,246,607 | 17,933,568 |

For the gallery's tab switch: `update` 0.01%, `view` 33%, the diff 44%, `view_classes` 24%,
encoding 0.07%, so the four sum to 58.5 M against the 57.8 M measured live. **The view tree is
parsed from Helix values into the diff's nodes three times per event** (the old tree again, the
new tree in `view_diff`, the new tree again in `view_classes`), ~11.5 M each: that is the 60%.
Within parsing, `Props::get` (8.1 M self), `guard` (3.5 M) and `view::get` (2.2 M) lead: every
node looks up each of the renderer's props by name in its props record.

**HTML.** A native host uses none, and the embedded path renders none: `view_html` is never
called per event, on either path (the SSE path sends the same `ops`; HTML is only `GET /`'s page
and replays). Rendering the gallery's tree to HTML would cost 13.2 M, so that is not where the
time goes. What a native host receives and does not need is on the first frame: the page
script's hash (`client`). The 73 KB stylesheet it does need: rust-mobile's renderer styles the
frames with Stylo.

**Allocation per event** (DHAT, system allocator): stopwatch 779 blocks / 45 KB; gallery
**107,951 blocks / 5.3 MB** churned to change four attributes.

Wall time (ms, median [p10–p90], min–max, 29 cycles × each event, 20 ms apart):

| app | event | embedded: send → on_frame | child: POST → SSE frame at the client | bytes |
|---|---|---|---|---:|
| stopwatch | start | **0.32** [0.27–0.39], 0.25–0.67 | **0.63** [0.53–0.76], 0.42–0.83 | 262 |
| stopwatch | lap | 0.36 [0.31–0.45], 0.27–2.17 | 0.59 [0.53–0.77], 0.47–0.83 | 181 |
| stopwatch | stop | 0.38 [0.32–0.47], 0.28–1.47 | 0.70 [0.53–0.89], 0.50–1.43 | 261 |
| stopwatch | reset | 0.36 [0.32–0.47], 0.28–1.72 | 0.61 [0.50–0.75], 0.48–0.84 | 67 |
| gallery | tab switch | **9.19** [7.80–10.89], 6.97–13.54 | **11.33** [9.21–13.97], 7.83–19.50 | 344 |

The stopwatch's own timer (`ui.every(50)`, 10 s): 200 frames embedded, 199 through the child, 78
B each, 49.7 ms apart (p10–p90 49.5–50.7) on both paths.

## 3. Frames

| app | frame | bytes | css | util | ops | the rest |
|---|---|---:|---:|---:|---:|---:|
| stopwatch | first | 73,834 | **72,935 (98.8%)** | 2 | 582 | 315 |
| stopwatch | a patch (start) | 262 | – | – | 232 | 30 |
| stopwatch | a patch (reset) | 67 | – | – | 37 | 30 |
| gallery | first | 211,508 | 74,902 | 6,465 | 129,818 | 323 |
| gallery | a patch (tab) | 344 | – | – | 314 | 30 |

Every first frame carries the whole stylesheet (by design: docs/frames.md, "Stylesheets"); for
a small app it is almost all of the frame, and the runtime builds, hashes and JSON-escapes it on
every start (`css_with` + `sha256` + its share of `to_json`: ~8 M Ir, 3% of the stopwatch's
start-up).

## 4. Idle: wake-ups

30 s with the app idle after its first frame. Context switches from `/proc/<pid>/task/*/status`,
syscalls from `strace -f -c` attached for the same window.

| app | path | thread | wake-ups in 30 s | per second | syscalls in the window |
|---|---|---|---:|---:|---|
| stopwatch (no timers) | embedded | `helix-app` | 30 | **1.00** | futex 29 |
| stopwatch (no timers) | child | `helix` (the program's thread) | 30 | **1.00** | ppoll 30, accept4 30, recvfrom 30, ioctl 60 |
| clock (`ui.every(1000)`) | embedded | `helix-app` | 30 | 1.00 | futex 29 |
| clock (`ui.every(1000)`) | child | `helix` | 31 | 1.03 | ppoll 30, accept4 30, recvfrom 30, sendto 30, ioctl 60 |

(The host's own main thread, asleep in the harness, woke once.)

**An app with no timers wakes once a second anyway**, on both paths: `sleep_ms` in
`std/ui.helix` caps the wait at 1000 ms "so a closed client is still noticed". Each such round is
38,642 Ir of loop that finds nothing to do; a clock tick is 393,249 Ir. Embedded, the host's
link already wakes the wait the moment it is closed (`recv_timeout` returns `Disconnected`), so
the cap buys nothing there. On the child path each idle second also costs five syscalls.

## 5. Threads and memory

- **Threads**: after the first frame the embedded process has two, the host's and `helix-app`;
  rayon's global pool is never started by either app (the gallery's 10,000-row `randn` and its
  frames stay under the parallel threshold). The child `helix run` has two (its main thread and
  the program's). The runtime thread's 128 MiB stack is reserved, not committed.
- **Heap** (DHAT, system allocator): start-up allocates 456,015 blocks / 51.3 MB for the
  stopwatch and 995,727 / 89.9 MB for the gallery, with a peak of only **7.3 MB / 10.1 MB** live.
- **RSS** depends on the allocator far more than on the path:

| host | stopwatch peak RSS | gallery peak RSS | stopwatch first frame (ms) | gallery first frame (ms) | gallery tab (ms) |
|---|---:|---:|---|---|---|
| embedded, mimalloc, default options | 40.0 MB | 52.4 MB | 47.9 [38.3–59.7] | 84.3 [66.1–104.1] | 9.19 |
| embedded, mimalloc as the `helix` executable sets it (`purge_delay=1`, `purge_decommits=0`, here through `MIMALLOC_*`) | 31.8 MB | 41.8 MB | 54.3 [48.2–71.8] | 98.6 [85.2–114.2] | 9.66 |
| embedded, system allocator (glibc) | **20.0 MB** | **24.2 MB** | 67.6 [60.0–76.7] | 123.5 [113.1–132.8] | 11.92 |
| child `helix run` (+ a 2.8 MB client) | 33.4 MB after the first frame, 40.6 MB after 30 s idle with a subscriber | 45.0 MB | | | |

In instructions the system allocator costs a third more: the minimal host (system allocator)
spends 342.0 M Ir from its process's start to its first `App::send` (just after the first
frame), against 251.8 M for `embed-bench` (mimalloc) from its process's start to the first
frame.

The embedded host with mimalloc's defaults holds ~8–10 MB more than the `helix` executable,
because `src/main.rs` sets mimalloc's purge options and a host does not; neither is close to the
live heap. Steady state, embedded RSS is flat over 30–80 s idle; the child's grew from 33.4 to
40.6 MB in its first 30 s with a subscriber and then stays flat.

## 6. Size

`minimal-host` (docs/embedding.md's minimal host: start, one event, stop) linking `helix` with
`default-features = false, features = ["mobile"]`, x86-64, stripped with `strip`; each build in a
target directory of its own, deleted once measured. The speed column is the same host's whole
run on the stopwatch under callgrind (system allocator: the minimal host sets none), so the
profiles can be compared in instructions as well as bytes.

| profile | stripped | gzip -9 | stopwatch run, Ir | vs. opt 3 + fat LTO |
|---|---:|---:|---:|---|
| `release` defaults (opt 3, thin-local LTO, 16 CGUs, unwind) | 18,434,488 | 6,890,816 | 353,476,448 | +15% size, +3.8% Ir |
| opt 3, `lto = "fat"`, 1 CGU, unwind (Helix's own `release`, but unwinding) | **16,010,432** | 6,321,298 | **340,375,092** | — |
| opt 3, fat, 1 CGU, `panic = "abort"` | 14,949,392 | 5,800,607 | 332,741,349 | −6.6% size, −2.2% Ir |
| `opt-level = "s"`, fat, 1 CGU, unwind | 12,742,912 | 4,997,820 | 364,636,029 | **−20% size, +7.1% Ir** |
| `opt-level = "z"`, fat, 1 CGU, unwind | 12,198,336 | 4,665,210 | 502,920,511 | −24% size, **+48% Ir** |
| `opt-level = "z"`, fat, 1 CGU, abort (**rust-mobile's own `[profile.release]`**) | **11,315,104** | 4,252,190 | 493,936,561 | −29% size, **+45% Ir** |
| opt 3, fat, 1 CGU, unwind, **aarch64-unknown-linux-gnu** | 12,065,056 | 5,544,843 | | −25% (denser code; no NDK here, so the Linux target stands in for Android's, which docs/binary-size.md measured 28% under x86-64) |

Wall time of the same run (10 runs, a loaded machine): 64 ms median at opt 3 + fat, 68 ms at
`s`, 87 ms at `z` — the instruction counts are the better guide. **`opt-level = "z"` makes the
interpreter half as fast again; `"s"` buys most of its size for 7%.** rust-mobile's workspace
release profile is `z` + abort, so a phone build that does not override it per package pays the
+45%. (The owner's field numbers were taken with both builds tuned for speed.)

`panic = "abort"` saves 1.06 MB of unwind tables, but `helix::embed` then cannot catch a panic at
its thread's boundary (docs/embedding.md); 2.2% fewer instructions.

Each feature of `mobile`, taken out alone (opt 3, fat LTO, 1 CGU, unwind):

| build | stripped | marginal size of the feature |
|---|---:|---:|
| `mobile` (http + mimalloc + native-df + regex) | 16,010,432 | — |
| without `native-df` (parquet, zstd, bytes; `ui.data_table` then cannot draw a frame) | 13,335,504 | **2.67 MB** |
| without `http` (ureq, rustls, ring, webpki, psl…) | 13,175,424 | **2.84 MB** |
| without `regex` (std.ui cannot run without it) | 14,561,872 | 1.45 MB |
| without `mimalloc` (the host's choice: unused unless the host makes it its allocator, so LTO drops it) | 16,010,368 | 64 B |
| none of them: the language alone | 9,040,040 | (7.0 MB for all four) |

The largest crates, by the sizes of their symbols in the unstripped opt 3 + fat build (`nm -S
--size-sort --demangle`, grouped by the first path segment; 10.7 MB of symbols in a 16.0 MB
file — the rest is read-only data, unwind tables and headers): helix 3.24 MB, C and unnamed data
1.39 MB (ring's tables, zstd, libc glue), core 0.84, **parquet 0.80**, **psl 0.66** (the public
suffix list, for the cookie jar under `http`), rustls 0.39, alloc 0.32, regex-automata 0.30,
**rayon-core 0.23 + rayon 0.10** (a pool neither app starts), std 0.23, **ndarray 0.20 +
nano-gemm 0.17 + gemm 0.12 + faer 0.04 + matrixmultiply 0.03** (linear algebra), regex-syntax
0.16, ureq 0.15, aho-corasick 0.14, hashbrown 0.12, ring 0.09, curve25519-dalek 0.08, zlib-rs
0.06, serde_json 0.06, toml 0.05 + toml_parser 0.03 + tar 0.02 + flate2 0.04 (the package
manager: an embedded `Program::Source` never reads a manifest or fetches a dependency). The
largest symbols: ring's `ecp_nistz256_precomputed` (152 KB), the VM's dispatch loop (84 KB),
parquet's `read_column` (72 KB), `psl::list::lookup` (68 KB, and three more of its specialisations
in the top 12), `pkg::Manifest`'s TOML deserialiser (60 KB), `ureq::run` (57 KB).

**The standard library's text** compiled in (`include_str!` of `std/ui.helix` and
`std/model.helix`, found verbatim in every stripped binary): **293,032 bytes**, of which 76 KB is
the browser page script and the replay viewer.

Against the owner's estimates (17.7 MB embedded, 24.5 MB for the two libraries of the child
path): one library linking Helix is 16.0 MB at opt 3 + fat LTO here, 12.1 MB for aarch64, 11.3 MB
at rust-mobile's `z` + abort; the child path carried a whole second copy of the runtime (the
`helix` executable is 16.1 MB at the same profile, docs/binary-size.md).

## 7. Side findings

- **Two `helix run` apps can share one port.** `serve.rs` binds every listener with
  `SO_REUSEPORT`, so on Linux an app asked for a port another Helix app holds binds it too instead
  of moving to the next free one (`std/ui.helix`'s `listen_from` never sees "in use"), and the
  kernel then splits connections between the two: a session cookie fetched from one is refused
  (403) by the other. The harness hit it with an orphaned child and now picks a verified-free port
  (`run.py`, `free_port`).
- `ui.app` creates a session key and token (`aes_keygen`, `hmac_sha256`) for an embedded app,
  which has no port to defend: ~70 K Ir, harmless.
- `App::start` blocks its caller for the whole front end (~50 ms here); docs/embedding.md could say
  to call it off the UI thread.

## 8. What to optimise, ranked

Estimated from the numbers above. "Start-up" is the first frame; percentages are of the callgrind
total for that app, and ms are those percentages applied to this machine's medians (the phone's
78–97 ms first frame would scale the same way).

| # | Opportunity | Gain, from these numbers | Risk | Three engines |
|---|---|---|---|---|
| 1 | **Parse the view tree once per event, not three times**: keep the parsed form of the tree on screen (or have `view_diff` return the classes too, so `view_classes` does not re-parse) | gallery tab: −23 M of 57.8 M Ir, **−40%** (≈ −3.7 ms here); stopwatch events −20%; start-up −11.5 M for the gallery (−2%) | low: two native builtins, same output, checked by every frame test | kept: the builtins are shared by all three engines |
| 2 | **Precompile std.ui** — ship its front end's output instead of its text: an image of the parsed, checked, folded and compiled std.ui, keyed by its hash and the compiler's version | the fixed cost the clock measures: ~195 M Ir, **≈ 78% of the stopwatch's first frame** (≈ −37 ms of 47 here, ~60–70 ms on the phone), ≈ 38% of the gallery's | high: the type checker is whole-program and fold specialises std.ui's functions at the app's call sites (ADR 0051), so the image must carry what both need, or the app's half re-derives it; an engine that loads the image must be held to one that compiles the text (a differential test) | kept if the image is a cache of the same pipeline: the tree-walker can keep taking the source |
| 2a | …in stages, the first being **std.ui's parsed AST** (serialised at build time, or parsed once per process) | −63.9 M: **−25.5% stopwatch**, −12.5% gallery | low: the parser's output, compared with a fresh parse in a test | kept: every engine starts from the same AST |
| 2b | …and dropping the browser-only text from what an embedded build parses (`CLIENT`, the viewer: 26% of std.ui's bytes), with `sha256(CLIENT)` a build-time constant | a share of 2a's lexing (raw strings are 3.8 M of the lexer's 30 M) plus 3.4 M of hashing: ~−3% | low | kept |
| 3 | **Precompute the default design**: `default_design()` is `design({seed: "#4f46e5", material: "hybrid"})`, a pure call on literals computed at run time on every start | −33.3 M: **−13.3%** for every app without its own `design` (stopwatch, clock), ≈ −6 ms here | low: a constant (or a per-process cache) of a pure function | kept (fold-level or a constant all engines read) |
| 4 | **Cheaper fold**: its cost is the tree-walker evaluating pure calls (55 M incl.), the specialiser (30 M) and `Expr` clones (25 M) | fold is **27.6%** (stopwatch) / 21.6% (gallery); halving it ≈ −14% / −11% (mostly folded into #2 if std.ui is precompiled) | medium: fold decides what every engine runs | kept by construction (all engines run the folded program), as long as the folded program is the same |
| 5 | **No idle wake-up over a host link**: wait until the next timer (or the link closes) instead of at most 1000 ms | **1 → 0 wake-ups/s** for an idle app (38.6 K Ir and one futex wait each); on a phone the wake from deep idle is the cost, not the instructions | low: `sleep_ms` / `Link::wait` for the host and window transports; a closed link already wakes the wait | kept (the loop is Helix code every engine runs; timers unchanged) |
| 6 | **Allocator configuration for hosts**: document, or offer, the `helix` executable's mimalloc options; or choose the system allocator where RSS matters more than start-up | −8 to −11 MB RSS (≈ −20%) for +13–17% first-frame time with the purge options; −20 to −28 MB (−50%) for +40–45% with glibc | low (host-side); a doc change at least | n/a |
| 7 | **Type checker without `core::fmt`**: it formats (`Debug`) strings in its hot path | 28–38% of the checker: ≈ **−3.3% stopwatch, −6% gallery** start-up | low–medium: the diagnostics' text must not change | kept (the checker's output is unchanged) |
| 8 | **Faster `view::parse`** itself: read each node's props record once instead of looking up each renderer prop by name | `Props::get` + `guard` + `get` are 13.8 M of the gallery's 34.4 M of parsing; ≈ −10–15% of a tab switch on top of #1 | low | kept |
| 9 | **View once at start-up**: `runtime()` and `serve`'s first call each compute `view(init)` and parse it | gallery: −19.3 M (view) −11.5 M (parse) ≈ **−6%** of its first frame | low (std.ui) | kept |
| 10 | **Incremental view** (memoised subtrees, e.g. a `ui.lazy(key, f)`): a tab switch changes 4 attributes but rebuilds the whole tree | the view is 33% of a tab switch (19.3 M); most of it, plus most of the diff that remains after #1 | high: new API, and a cache key that must capture everything the subtree reads | kept if memoisation is of pure functions on equal arguments (all engines) |
| 11 | **Stylesheet work on start**: the 73 KB sheet is built (`css_with` 3.5 M), hashed (3.8 M) and JSON-escaped every start; it depends only on the design and the app's `style` | ≈ −3% stopwatch start-up (mostly hashing, which is far cheaper natively; see the caveat) | low | kept |
| 12 | **Size: `opt-level = "s"` for the phone** instead of `"z"` (rust-mobile's release) | `s` is 12.7 MB and +7% Ir; `z` is 11.3–12.2 MB and **+45–48% Ir**, against opt 3's 16.0 MB. Moving a `z` build to `s` removes ~27% of every instruction count for +0.5–1.4 MB | none (a profile) | kept |
| 13 | **Size: gate out what an embedded app cannot use**: the package manager (toml, tar, flate2, `pkg`: an embedded `Program::Source` never reads a manifest), linear algebra where no app calls it (ndarray, gemm, faer: ~0.55 MB), the public suffix list (0.66 MB, cookies under `http`) | ≈ 1.5 MB of 16.0 (−9%), more with rayon (0.33 MB) | medium: each needs a feature boundary and the gate-the-body pattern (ADR 0032) so every program still type-checks | kept (features change what exists, never what a program computes) |

Not worth doing: the JSON encoding of a patch (40–50 K Ir, 0.07% of a tab switch), `update`
(0.01%), the HTML render (not on the embedded path at all), the runtime's thread and channels
(`App::start`'s own work is 42 K Ir), and rayon (never started).

## 9. Changes, measured

Each change below is one commit, measured with this harness against the commit before it, on
the same machine (`run.py compare`): callgrind Ir (exact; ±0.1% run to run) and wall medians
(20 fresh processes, 30 event cycles; on a machine shared with other builds, so a wall change
under ~10% is within its noise, and the start-up rows in particular move ±10% with load).

### 9.1 A view tree is read once, not three times (`src/view.rs`)

`view_diff` and `view_classes` read a tree into nodes through `parsed`, which keeps the last two
trees it read, keyed by the identity of the tree's root and holding it only weakly: the round's
new tree is read by `view_diff`, then answered from the cache for `view_classes` and, next round,
as the old tree. A `Value` is immutable and `parse` a pure function of it, so the answer is the
same; an error is never cached, so it is raised where it was. Base: main at `df936b0` with the
harness.

| | before | after | change |
|---|---:|---:|---:|
| gallery tab switch: send → on_frame → wait (Ir) | 59,370,786 | 35,344,121 | **−40.5%** |
| stopwatch `start` (Ir) | 625,454 | 487,000 | −22.1% |
| stopwatch `lap` (Ir) | 677,785 | 522,285 | −22.9% |
| stopwatch `stop` (Ir) | 698,497 | 532,469 | −23.8% |
| stopwatch `reset` (Ir) | 608,962 | 458,772 | −24.7% |
| clock: one timer round (Ir) | 393,375 | 348,033 | −11.5% |
| stopwatch / gallery / clock start-up (Ir) | 250.18 / 511.16 / 244.70 M | 250.39 / 510.54 / 244.92 M | +0.1 / −0.1 / +0.1% |
| gallery tab switch, wall (ms) | 9.61 | 6.54 | **−32%** |
| stopwatch events, wall (ms) | 0.36–0.38 | 0.33–0.38 | −5 to −10% |

After it, reading the tree is 11.4 M of the tab switch's 35.3 M (32%), and `Props::get`, the
renderer looking each of its props up by name in every node's props record (the old item 8),
is 2.7 M of that: about 6% left on the table, for a name-to-index table that would have to be
kept in step with `RENDERED_PROPS` by hand. Not taken here.

### 9.2 The default design is a literal (`std/ui.helix`)

`default_design()` returned `design({seed: "#4f46e5", material: "hybrid"})`, computed on every
start of every app that brings no design of its own. It now returns that value written down
(11 KB, generated by `scripts/default-design.helix`). `tests/cli.rs`
(`the_default_design_is_its_seed_computed`) holds the literal to `design(…)` computed afresh on
all three engines, by a picture of both values that keeps their types (a dict is not a record),
their field order and the text of every number; a one-digit change to a float, or one character of
a colour, fails it. The stopwatch's first frame is byte-identical (the SSE and embedded frames
fixture tests, and `child-bench --frames-out` before and after). Before: 9.1's commit.

| | before | after | change |
|---|---:|---:|---:|
| stopwatch start-up (Ir) | 250,386,417 | 216,350,979 | **−13.6%** |
| clock start-up (Ir) | 244,917,581 | 210,810,632 | **−13.9%** |
| gallery start-up (Ir; it has its own design, and pays for reading the literal) | 510,535,645 | 514,008,329 | +0.7% |
| events (Ir) | | | −0.2 to −2.3% |
| stopwatch first frame, fresh process / in-process (ms) | 53.05 / 40.91 | 47.40 / 38.00 | −11% / −7% |
| gallery first frame, fresh process / in-process (ms) | 92.81 / 86.30 | 84.74 / 80.46 | (noise) |

Where it went (stopwatch): the design's 32.8 M at `ui.app` and 6.0 M of fold are gone; reading
the literal costs 3.3 M of lexing and parsing, 0.3 M of module load and 1.2 M of compiling,
which an app with its own design (the gallery) pays for nothing.

### 9.3 No idle wake-up over the host's link (`std/ui.helix`, `src/localnet.rs`)

The loop's wait was capped at a second "so a closed client is still noticed", which over a
socket it must be. Over the host's link nothing needs noticing: the link itself wakes the wait
when the host sends an event, asks for the model or lets go (stop, or a dropped `App`, closes the
channel). So over that link only, `sleep_ms` sleeps until the next timer is due, and with none
running until the host does something; `Link::wait` takes a host's wait up to `i32::MAX` ms
(a window's stays at most a minute). Sockets and windows are unchanged.
`tests/embed.rs` holds each wake: an idle app does not wake in 3.5 s (it woke 3 times before this
change: the test fails on the previous commit), an event is drawn at once, the stopwatch's own
50 ms timer keeps ticking, `App::model` is answered and `stop` returns within a second, a 1.3 s
timer fires when due and not before, and dropping the `App` ends it at once. Before: 9.2's
commit.

| | before | after |
|---|---:|---:|
| idle stopwatch, embedded: the runtime thread's wake-ups in 30 s | 30 | **0** |
| idle stopwatch, embedded: syscalls in the 30 s (strace -f -c) | futex 28 | **none** |
| idle stopwatch, embedded: loop rounds in 8 s under callgrind (38.6 K Ir each) | 8 | **0** |
| clock (`ui.every(1000)`), embedded: wake-ups in 30 s | 31 | 31 (its timer) |
| idle stopwatch, child `helix run`: wake-ups in 30 s | 30 | 30 (unchanged: a socket) |
| start-up and events (Ir) | | ±0.3% |
| stopwatch events / gallery tab switch, wall, interleaved A/B on a quiet machine (ms) | 0.31–0.36 / 5.23–5.58 | 0.30–0.37 / 5.25–6.05 |

(The sequential wall run after this change read events 20–30% slower; the same binaries
interleaved on a quiet machine, above, do not differ: that run was the machine's load.)

### 9.4 std.ui parsed once per process — measured, and rejected

**Reverted.** A phone app starts once per process, so this made the common path worse (+1.6% on
the first start, about 3.8 MB held for the process's life) to speed up restarts, and it widened
the change (lambda bodies `Rc` → `Arc`) for no gain on that path. The start-up win is to come from
a precompiled std.ui image instead (section 8, item 2). What was built and measured, for the
record (the harness's `run.py restart` reproduces the measurement):

In a process that runs apps for a host, the first load of a compiled-in std module keeps its
parse (`PARSED_STD`, a `OnceLock` per module), and every later load gets a copy instead of lexing
and parsing 300 KB again. A copy costs 5.0 M Ir against 72 M for the parse, measured on its own.
Two things had to be true for that. First, the AST must cross threads, since each app has a
thread of its own: lambda bodies, the AST's one `Rc`, are now `Arc`s. Second, a copy must own
every lambda body, as a fresh parse does: fold rewrites a body in place only where it is the one
owner, so a body shared with the kept copy would leave the program folded less.
`fold::owned_copy` gives each body its own allocation, both when the parse is kept and when it is
handed out. The tests: the kept parse's `Debug` text equals a fresh parse's (every node, name and
position) and no body in a copy is shared (`module::kept_std_tests`); a second start in a process
sends the same first frame and patch, byte for byte (`tests/embed.rs`). Only the compiled-in text
is kept, only in an embedded process; the command line, and a `HELIX_PATH` copy of `std/`, parse
every time as before. A parse that noted a use of a loop-local name (a note the checker reads) is
not kept. Before: 9.3's commit.

| | before | after | change |
|---|---:|---:|---:|
| stopwatch: **second** start in a process, to the first frame (Ir) | 215,820,880 | 151,984,598 | **−29.6%** |
| clock: second start (Ir) | 210,615,783 | 146,438,523 | **−30.5%** |
| gallery: second start (Ir) | 513,333,373 | 449,366,845 | −12.5% |
| stopwatch / gallery: restart in-process, wall (ms) | 39.45 / 90.01 | 27.02 / 68.78 | −32% / −24% |
| stopwatch / clock / gallery: **first** start (Ir; the copy kept) | 216.52 / 211.09 / 514.40 M | 220.05 / 214.49 / 517.88 M | **+1.6 / +1.6 / +0.7%** |
| RSS after the first frame, system allocator (the kept AST) | 19.4–19.8 MB | 23.4–23.6 MB | **+3.8 MB** for the process's life |
| peak RSS over two starts, system allocator | 25.0–25.5 MB | 23.4–23.6 MB | −1.8 MB (no second parse) |
| events (Ir; `Arc` for closures' bodies) | | | −0.2 to +0.5% |

The trade, plainly: a host that starts its app once per process pays 3.5 M Ir (1.6%) and about
4 MB for nothing. One that stops its app in the background and restores it in the foreground, as
docs/embedding.md tells a host to, gets back about 65 M Ir (30%) on every return after the first.
Keeping the parse only from the second load on would make the first start free, but leave the
first return paying the parse plus the copy; not done here.

### 9.5 Items 1–3 together, against main

Fresh runs of both builds, on the same machine, one after the other: "before" is main at
`4caf9e4` with this harness copied in, and "after" is this branch's head (9.1, 9.2 and 9.3; 9.4
reverted). The wall rows are an interleaved A/B (before, after, before, …) on a quiet machine:
20 fresh processes per first frame (40 for the gallery, whose spread is widest), 5 restarts in
each of 4 processes, and 10 event cycles after a warm-up cycle, in each of 4 processes.

| | before | after | change |
|---|---:|---:|---:|
| stopwatch start-up, `App::start` → first frame (Ir) | 250,642,259 | 216,951,019 | **−13.4%** |
| clock start-up (Ir) | 245,165,430 | 211,467,305 | **−13.7%** |
| gallery start-up (Ir; it has its own design, and pays for reading the literal) | 511,252,578 | 514,780,415 | +0.7% |
| stopwatch, second start in a process (Ir) | 249,898,641 | 216,286,371 | −13.5% |
| gallery tab switch, send → on_frame → wait (Ir) | 59,208,261 | 34,567,977 | **−41.6%** |
| stopwatch events (Ir) | 609,464–698,659 | 457,694–532,012 | **−22 to −25%** |
| clock tick, one loop round (Ir) | 393,611 | 346,748 | −11.9% |
| idle stopwatch, embedded: runtime-thread wake-ups in 30 s | 30 | **0** (and no syscall) | |
| clock (`ui.every(1000)`), embedded: wake-ups in 30 s | 30 | 30 (its timer) | |
| idle stopwatch, child `helix run`: wake-ups in 30 s | 30 | 30 (a socket: unchanged) | |
| stopwatch first frame, fresh process, wall (ms, median) | 60.10 | 49.40 | **−18%** |
| stopwatch restart in-process, wall (ms) | 46.90 | 44.53 | −5% |
| stopwatch events, wall (ms) | 0.39 | 0.35 | −10% |
| gallery first frame, fresh process, wall (ms; 40 runs; p10–p90 80–121 for both) | 99.98 | 95.02 | (within its spread) |
| gallery restart in-process, wall (ms) | 87.59 | 87.00 | −1% |
| gallery tab switch, wall (ms) | 11.33 | 7.02 | **−38%** |

Gate (`scripts/gate.sh` on this code, merged with main at 4caf9e4): `GATE_RC=0` (library 693
tests, CLI 464, embed 17, both clippies, dual-engine, dfdiff, vmparity, jitlive, checkall,
doclinks, process-state); on the gate binary `engineparity` (182 programs × 3 engines),
`deepvalues` and `opfuzz` (0 aborts, 0 divergences); `cargo audit` exits 0 (no
vulnerabilities; main's 7 allowed warnings). Not taken here:
the props lookup (9.1), the per-process parse (9.4, rejected), and the larger items of section
8 (a precompiled std.ui image, a cheaper fold, opt-level "s" for the phone).

### 9.6 std's parse compiled in (`src/stdimage.rs`, ADR 0070)

Section 8's item 2a, built as a build-time artifact rather than a per-process cache (9.4): the
parse of each compiled-in std module is committed as an image (`src/stdimage/ui.img`, 220 KB
against 300 KB of text) and the loader reads it back instead of lexing and parsing when the text
it is about to parse is byte for byte the compiled-in one. The tree read back is the parse (every
node, position and float bit, the loop-local notes, the sharing of lambda bodies), held to it by
`stdimage::tests`, which also compile stopwatch, gallery, clock and a `std.model` program both
ways and compare the folded tree and the bytecode, and compare errors that point into std.
Nothing after the parse is cached: namespacing, the check, the fold and the compile all depend on
the app (ADR 0070 says how). With it, a separate commit: `module::EMBEDDED` becomes a `static`,
because as a `const` every build held std.ui's text twice. Before: main at `1289426`.

| | before | after | change |
|---|---:|---:|---:|
| stopwatch start-up, `App::start` → first frame (Ir) | 217,479,393 | 156,290,595 | **−28.1%** |
| clock start-up (Ir) | 211,903,392 | 150,750,045 | **−28.9%** |
| gallery start-up (Ir) | 516,853,401 | 456,537,503 | **−11.7%** |
| std.ui: lex + parse (before) / image read (after), with module load (Ir, stopwatch) | 67,640,120 + 10,876,091 | 16,896,909 | −61.6 M |
| type check / fold / compile (Ir, stopwatch) | 29.98 / 63.60 / 28.92 M | 30.12 / 63.86 / 28.92 M | +0.5 / +0.4 / 0% |
| stopwatch events, send → on_frame (Ir) | 425,243–496,698 | 427,803–498,918 | +0.4 to +0.7% |
| gallery tab switch, send → on_frame (Ir) | 33.05–33.12 M | 33.41–33.52 M | +1.1% |
| stopwatch first frame, fresh process, wall (ms, median [p10–p90]) | 43.53 [40.83–60.03] | 30.30 [29.30–40.39] | **−30%** |
| stopwatch `App::start` returns, fresh process, wall (ms) | 42.03 | 29.09 | −31% |
| stopwatch restart in-process, wall (ms) | 40.05 | 29.79 | −26% |
| clock first frame, fresh process, wall (ms) | 41.19 [39.33–57.18] | 29.81 [28.62–37.38] | **−28%** |
| gallery first frame, fresh process, wall (ms) | 90.39 [87.00–111.14] | 83.08 [75.67–108.02] | −8% |
| gallery restart in-process, wall (ms) | 85.08 | 72.66 | −15% |
| stopwatch peak RSS at the first frame (mimalloc, median of 5) | 40.6 MB | 34.6 MB | −6 MB (no token stream) |
| `minimal-host`, stripped (bench profile) | 18,415,952 | 18,367,312 | −48,640 B |
| `helix`, stripped (bench profile) / gzip -9 | 19,935,704 / 7,501,438 | 19,890,520 / 7,505,479 | −45,184 / +4,041 B |

Where the size goes: the `static` alone takes 307 KB off (`minimal-host` 18,108,752); the image
puts 221 KB back and its reader ~37 KB. The text compresses better than the image, so gzipped the
two cancel. The image read itself is ~6 M Ir: per occurrence a `String` for every name (the tree
owns its strings), and a hash of the 300 KB text once per process to check the image is current
(under 0.5 M Ir, out of the top of the profile; the first cut, byte-indexed, took 2.0 M).

The check and the fold are 0.4–0.5% dearer, and events 0.4–1.1%, on the identical program (the
folded tree and bytecode are compared equal by the tests): the instructions differ in the
allocator's paths, the heap no longer shaped by the parse's garbage — an inference from the
program being the same, not traced function by function (callgrind's dumps were not kept).
The wall rows are an interleaved A/B (before, after, after, before, …): 30 fresh processes per
app and 5 restarts in each of 4 processes, on the shared machine (load average ~2).

Gate (`scripts/gate.sh` on this code): `GATE_RC=0` (library 705 tests, the 12 of `stdimage` among
them; CLI 464, embed 18, frames 3; both clippies, dual-engine, dfdiff, vmparity, jitlive,
checkall, doclinks, process-state); on the gate binary `engineparity` (182 programs × 3 engines),
`deepvalues` (281 × 3) and `opfuzz` (880 × 3; 0 aborts, 0 divergences); `cargo audit` exits 0.
And the change against its absence: main's gate binary and this one, run side by side on every
program that imports std, all of `tests/corpus`, and std errors written for the purpose
(fold-time and run-time raises inside std.ui and std.model, wrong arity, a misspelt export, a
user `fn every` and `fn type_of` beside `ui.every`, a project's own `std/ui.helix`), each on the
three engines (`--replay` for the apps) and under `check`, `check --json --lint` and `effects`,
and with `HELIX_PATH` pointing at a byte-identical std (read from the image) and at an edited one
(parsed): 1,038 runs over 164 programs, exit status, stdout and stderr byte-identical in all.

### 9.7 Host requests, for an app that has none (ADR 0071 D9)

ADR 0071 adds `requests:` to the loop. An app that has them runs `serve_asking`, the same round
plus the requests; an app without them runs `serve`, which is byte for byte the function it was
(and so are `step`, `frame`, `handle` and `guard`). Its one new instruction is in `route`: an
event body is read for a host's answer only when the app has requests (`st.rt.asks`). Base: the
roadmap branch at `bc2c2ea`; after: `claude/host-requests`. Both `embedbench` builds,
measured INTERLEAVED — base, after, base, after, base, after — with `run.py events` (the
stopwatch, 4 cycles of 4 events) and `run.py idle-ir` (the clock's tick rounds): the median of
the three runs, and the base's own spread across them.

| | before (3 runs) | after (3 runs) | change | base spread |
|---|---:|---:|---:|---:|
| stopwatch `start`, send → on_frame (Ir) | 456,954 | 455,145 | −0.40% | 0.04% |
| stopwatch `lap` | 490,575 | 490,198 | −0.08% | 0.03% |
| stopwatch `stop` | 498,530 | 496,513 | −0.40% | 0.01% |
| stopwatch `reset` | 427,807 | 425,685 | −0.50% | 0.02% |
| stopwatch on_frame → wait (4 events) | 37,070–40,043 | 36,459–39,262 | −1.6 to −2.0% | 0.00% |
| clock tick, one round (median of 8) | 352,180 | 351,420 | −0.22% | 0.005% |
| frames (bytes) | 262 / 181 / 261 / 67 | the same | 0 | |

Every row is FEWER instructions, not more: the loop an app without requests runs is the same
code, and the difference is the binary's (the std image and the strings it interns are laid out
differently), of the size 9.6 found between identical programs. It is deterministic per binary
(each column's runs agree within 0.05%), so it is not noise in the measurement; it is not this
change's cost either, which is one field read per event. Before the loop was split, with the
request code behind a flag inside the one loop, the same measurement read +0.20% for a tick and
+0.3 to +0.8% on the tail; with the code inline in every frame's construction, +0.7 to +0.9%
per event.

### 9.8 The device's environment and the lifecycle, for an app that uses neither (ADR 0075)

ADR 0075 adds `Config::environment` and `ui.lifecycle` (std.ui: about 60 lines of code). The
rule for it: an app that uses neither sends the same bytes and costs nothing measurable. Base:
`main` at `34c9929`; after: `claude/environment`. Both `embedbench` builds, measured
INTERLEAVED — base, after, base, after, base, after — with `run.py events` (the stopwatch, 4
cycles of 4 events; the gallery's three tabs), `run.py idle-ir` (the clock's tick rounds) and
`run.py startup`: the median of the three runs, and each column's spread across them (the
base's is the base-vs-base noise).

| | base (3 runs) | after (3 runs) | change | base spread | after spread |
|---|---:|---:|---:|---:|---:|
| stopwatch `start`, send → on_frame (Ir) | 455,376 | 455,907 | +0.12% | 0.04% | 0.06% |
| stopwatch `lap` | 490,328 | 491,264 | +0.19% | 0.02% | 0.06% |
| stopwatch `stop` | 496,631 | 496,838 | +0.04% | 0.01% | 0.06% |
| stopwatch `reset` | 425,761 | 426,724 | +0.23% | 0.10% | 0.07% |
| stopwatch on_frame → wait (4 events) | 37,618–40,637 | 37,615–41,016 | −0.01 to +0.93% | ≤0.57% | 0.00% |
| gallery tab, send → on_frame (3 tabs) | 33.06–33.15 M | 33.11–33.16 M | +0.02 to +0.18% | ≤0.03% | ≤0.02% |
| clock tick, one round (median of 8) | 352,548 | 353,465 | +0.26% | 0.01% | 0.17% |
| **stopwatch start-up**, `App::start` → first frame | 187,769,190 | 193,632,002 | **+3.12%** | 0.03% | 0.04% |
| **gallery start-up** | 480,748,361 | 488,400,936 | **+1.59%** | 0.00% | 0.02% |
| frames (bytes) | 262 / 181 / 261 / 67; 344 | the same | 0 | | |

**Per event the loop runs less, not more.** Nothing is reported to these apps, so
`environment_due` reads one field (`rt.device`) and returns: before, it read the environment
and tested for its message. The lifecycle's report rides on the environment's key
(`{"environment": {"lifecycle": …}}`), so `route` reads no more of an event than it did. In a
`lap`, callgrind's self cost of the VM's dispatch is −849 Ir; what is up (+352 Ir net) is the
allocator's slow path, `memcmp` and the view diff's allocations: the heap is laid out
differently after a different start-up, the effect 9.6 and 9.7 saw between identical programs.
A first version that gave the lifecycle its own body (`{"lifecycle": …}`, one more field read
on every event) and ran the two inputs' common rule on every event measured **+1.0%** per
stopwatch event (+4,800 Ir: two `get`s and `is_missing`s on the interpreted path); it is gone.

**Start-up is over, and cannot be under with any std.ui code.** The run itself, from the
program's start to the first frame, is the same (+14 k Ir of 13.1 M for the stopwatch; −187 k
for the gallery). The cost is std.ui's front end, which runs over all of std.ui at every
start whatever the app uses:

| stopwatch start-up, by phase (Ir) | base | after | change |
|---|---:|---:|---:|
| std.ui's image decoded | 19,624,801 | 20,220,726 | +595,925 |
| type check | 32,769,558 | 34,445,593 | +1,676,035 |
| fold | 77,951,373 | 80,234,494 | +2,283,121 |
| resolve | 3,635,887 | 3,756,668 | +120,781 |
| compile | 39,418,754 | 40,611,653 | +1,192,899 |
| the program, to its first frame | 13,138,349 | 13,152,263 | +13,914 |

What each part costs, measured with `helix run` on a two-line program that imports std.ui (std
from `HELIX_PATH`, so parsed; Ir of the whole process): the whole change +6.93 M; without its
`ui.simulate` support +5.33 M; without that and the subscription's `?env=` +4.40 M (the
embedded host's part alone, still +2.3% of the stopwatch's start-up). And the floor: one more
function in std.ui, `fn f(x) = x`, never called, costs +90 k Ir at every start (0.05%);
`ui.lifecycle`'s one-line constructor alone +320 k (0.17%). So ±0.1% admits about one small function: no
std.ui feature can meet it while std.ui is checked, folded and compiled whole at every start.

What would meet it:

1. **Front-end only what the program reaches**: check, fold and compile the std.ui
   definitions an app's program can reach (from `ui.app`, the loop, and what the app calls),
   not all of them. A feature an app does not use would then cost its start-up nothing, and
   every app would start faster than today (most of std.ui is components a given app does not
   use). The largest change; a framework item of its own.
2. **Put std.ui's checked and compiled form in the binary**, as ADR 0070 put its parse: a
   start would decode what it now computes. New std code would still cost its decode (here
   the "decoded" row is +0.3% alone) until (1).
3. **Accept the cost**: +3.1% stopwatch, +1.6% gallery start-up (+5.9 M and +7.7 M Ir), or
   about +2.3% for the host's part alone, without `ui.simulate` and `?env=`.
