# ADR 0069 — Helix as an embeddable runtime, with a versioned frame protocol

- **Status:** Proposed — the plan for the Helix side of mobile apps ([areeb-h/rust-mobile]),
  in five steps, each with its own exit criterion. Step 1 (D1) is done on the Helix side;
  step 2 (D2) is done.
- **Date:** 2026-11-28
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0055](0055-apps.md): apps as model–update–view; D5 (the wire becomes in-process IPC,
    "never a localhost port another local process could reach"); D7 (platforms are stages).
  - [ADR 0063](0063-the-app-platform.md): D1 (an app window opens no port — `src/localnet.rs`),
    D2 (the black box), D7 (mobile after the core is right).
  - [ADR 0021](0021-capability-sandbox.md): the capability gate; [ADR 0024](0024-total-runtime-no-host-panics.md):
    a limit is an error, never a crash.
  - [ADR 0068](0068-written-by-agents-verified-by-people.md) Part 1: scoped grants.

[areeb-h/rust-mobile]: https://github.com/areeb-h/rust-mobile

## Context

The mobile shell works, and it measured where the Helix side holds it back.

**How a phone runs a Helix app today.** The Android shell starts the `helix` executable as a
child process from the APK's native library directory. That process serves the app on
`127.0.0.1`. The shell's view — the system WebView, or since 2026-11-27 its native renderer
(Blitz + Stylo + Taffy drawn as Android Views) — loads the page, subscribes to frames over
SSE and posts events back. Measured on the emulator (rust-mobile `spike/RESULTS.md`,
`spike/NATIVE.md`):

| | WebView | Native views |
|---|---|---|
| Cold start → first screen | 537–697 ms | 267–419 ms |
| Tap → painted, p95 | 71 ms | 68 ms — most of it the localhost round trip, the same in both |
| App process memory | 88 MB | 37–45 MB; **plus** the Helix process, 20–24 MB |

**What that costs, and why it cannot stay:**

1. **iOS forbids it.** An iOS app cannot start a child process. As long as Helix is only an
   executable, a Helix app cannot ship on iOS at all.
2. **A port is an attack surface on a phone too.** Any app on the device can connect to
   `127.0.0.1`. The session token, the cookie and the Origin check defend it (ADR 0055 D5,
   ADR 0063 D1), but the desktop window already showed the better answer: no port, so
   nothing to defend.
3. **The wire is the latency.** Native rendering takes under 1 ms per tick in Rust and under
   1 ms in Java; the rest of a 68 ms tap is POST, `update`, and SSE through the loopback stack
   and two processes.
4. **Two copies of the world.** A second process means a second 10 MB binary in the APK, a
   second heap, and two lifecycles Android can kill separately.

**And one thing that is fragile today.** The native renderer reads the frames Helix sends —
`{ops, theme, css, util, effects, acks, title, client}`, ops `text`/`attrs`/`replace`/
`remove`/`move`/`insert` over a node wire of `[tag, [[name, value]…], [children…]]` — by
reading Helix's `src/view.rs` and `std/ui.helix`. Nothing states the format, nothing versions
it, and nothing in Helix's CI would notice a change that breaks it. The session tape had the
same problem: PR #46 changed how calls are fingerprinted and would have failed rust-mobile's
replay corpus on sessions that were fine; it was caught by reading the other repo, not by a
test.

**What Helix already has.** The seam exists. `std.ui`'s app loop runs over a listener and the
connections it yields; `src/localnet.rs` already gives it a listener fed by a channel instead
of a socket (`Link`: requests in, a callback for frames out), and the desktop window is its
one producer. Everything this ADR asks for is a second producer, a crate a host can link,
and a contract for what crosses.

**What stands in the way.** `src/lib.rs` is empty: every module is declared by `main.rs`.
And some state is process-wide by design — most importantly the capability authority, a
write-once `OnceLock` (an authority that could be replaced mid-run "is a thing an attacker
would look for"), which reads as **unconfined** when nothing installed it. An embedder that
forgot to install one would run apps with full authority. That default is right for a CLI
started by a person; it is wrong for a library.

## Decision

Helix becomes a library a native shell links, with one documented, versioned contract for
what crosses between the two: **frames down, events up**. The shell owns the platform —
windows, views, threads, permissions dialogs, FFI. Helix owns the app.

### D1 — The frame protocol is specified and versioned

`docs/frames.md` states the protocol both renderers (the page script and any native one)
consume and produce, and every frame says which version it is.

- **Down (Helix → renderer):** a frame is a JSON object. `v` (an integer, `1`) on every frame;
  `ops` (the patch operations, in order); `theme`; and, when they change, `css`, `util`,
  `effects`, `acks`; the first frame of a subscription also `title` and `client`. Each op and
  the node wire are specified with their paths' meaning (child indices from the app's top
  node, so `[]` is that node).
- **Up (renderer → Helix):** an event is `{msg, value, mods}` as the page script posts it
  today, with `seq` for the acknowledged-input rule (ADR 0055 D6) — specified the same way.
- **Compatibility.** Within a version, a new **top-level field** may be added and a consumer
  ignores fields it does not know. A new **op kind**, a change to an existing field's meaning,
  or a removal is a new version. A consumer that receives an op kind it does not know, or a
  version it does not support, stops with an error naming it — it never renders a screen it
  only partly understood.
- **Conformance, in Helix's CI.** A test replays real sessions (the stopwatch, the gallery,
  the file manager) on all three engines and checks every frame against the spec: required
  fields, op kinds, node shape, paths that resolve in the tree as it stands. The spec's
  version and the checker are one source, so changing what is accepted without changing the
  version fails the test.
- **A published fixture.** The frames of those sessions are written to `tests/frames/` and
  are what rust-mobile's renderer tests read, so both sides test against the same bytes.

### D2 — Helix is a library, and the executable is a client of it

The crate gains `src/lib.rs` declaring the modules; `src/main.rs` becomes the command line,
calling the library. The library's public surface is the embedding API (D3) and nothing else:
everything else stays `pub(crate)`, so the interpreter's internals do not become a contract
by accident. One crate, no workspace split yet: the split the mobile roadmap proposes
(`helix-core`, `helix-cli`, `helix-style`) waits until a second consumer needs a smaller
piece, because each crate boundary is an API to keep.

`unsafe` stays forbidden in Helix. The API is safe Rust. A C ABI, JNI, or Swift glue — which
need `unsafe` — live in the shell (rust-mobile already owns its JNI bridge in `crates/native`).

### D3 — The embedding API: one app, its own thread, channels across

```rust
let app = helix::embed::App::start(helix::embed::Config {
    program: Program::Source { name: "stopwatch.helix", text },   // or Program::File(path)
    args: vec![],
    authority: Grants::none(),          // D4: nothing is allowed unless granted here
    record: None,                       // D6: the black box, chosen by the host
    on_frame: Box::new(|frame: &str| { /* hand to the renderer's thread */ }),
})?;
app.send(Event::from_json(r#"{"msg":"start","value":null,"mods":{}}"#)?)?;
app.stop();                             // and `Drop` stops it too
```

- **Threads.** The program runs on a thread the runtime starts, with the big stack the CLI
  uses (`serve::eval_stack_size`). Helix values never cross it (they are `Rc`, not `Send`):
  only strings do — frames out through `on_frame`, events in through a channel. `on_frame` is
  called on the runtime's thread; marshalling to the platform's UI thread is the host's job,
  as it already is in rust-mobile.
- **The listener.** `ui.app` asks for a host link the way it asks `app_window` for a window's
  (`localnet::Link`); in an embedded runtime it gets the host's, so it opens **no port** and
  needs no network authority to show its own screen, exactly as ADR 0063 D1 reasons for the
  desktop window.
- **One app per process,** for v1. The process-wide state (D5) makes two runtimes in one
  process a hazard rather than a feature; `App::start` refuses a second while one runs.
- **Errors, never crashes.** A program that fails to load returns an error from `start`; one
  that fails while running ends with an `Exit` the host reads (the error text, as the CLI
  would print it). A Rust panic inside the runtime is caught at the thread boundary and
  reported the same way — it never unwinds into the host (ADR 0024).
- **Lifecycle.** `stop` ends the loop at its next wait; frames stop; the thread is joined.
  Pausing for the background and restoring a model after the OS kills the process are
  specified in the API before step 4 lands, from what Android and iOS actually deliver.

### D4 — An embedded app has exactly the authority its host gives it

- `App::start` installs the authority **before** any of the program runs, from
  `Config::authority`, and a library never falls back to unconfined: `Grants::none()` is the
  default, and a grant is named (files, network, processes, database) as the CLI's
  `HELIX_ALLOW_*` are, scoped as ADR 0068 Part 1 scopes them when that lands.
- **The environment is not read** for authority in an embedded runtime. `HELIX_CAP` and
  `HELIX_ALLOW_*` are how a person running the CLI says what they allow; in an app, the host
  says it, and an environment variable an attacker could set must not widen anything.
- If an authority is already installed in the process and differs from the one asked for,
  `start` refuses: the write-once property of `capability::AUTHORITY` is kept, not worked
  around.
- `helix effects` already lists what an app reaches; the shell maps that to the platform's
  permission declarations (AndroidManifest, Info.plist), as `helix build --app` maps it to a
  Flatpak manifest today (ADR 0063 D3). An app cannot be given an authority it was not
  declared to need.

### D5 — Process-wide state is listed, and each piece is either per-runtime or proven safe to share

The audit (`static`, `OnceLock`, `LazyLock`, environment reads; ~110 sites, most in
`registry.rs`, `tape.rs`, `serve.rs`, `fold/`, `deep.rs`, `render.rs`) is written into this ADR
when step 3 lands, each entry marked one of: **immutable tables** (the registry, docs — safe);
**policy** (authority, ceiling — installed once by `App::start`); **per-run** (the tape's
program identity, `BUILT_APP`, output capture — moved to the runtime's own state, or held
per thread where the runtime owns the thread); **environment-configured** (each read either
replaced by a `Config` field in an embedded runtime or documented as harmless).

### D6 — The black box works the same embedded

Recording and replay are not given up to embed: the host chooses the session file
(`Config::record`), the tape is the same format, and a session recorded inside an app replays
with `helix replay` on a laptop exactly as one recorded by the CLI does. rust-mobile's replay
corpus is copied into Helix's tests (`tests/replay/rust-mobile/`, with the apps it was
recorded from), so a Helix change that would fail it fails Helix's own CI first.

### D7 — iOS is designed in, not ported later

Nothing in steps 1–4 may assume a child process, a writable-and-executable page, or a TCP
listener: the library builds with `--no-default-features --features mobile` (no JIT), the
host links it statically, and the frames and events are the same on both platforms. Hot
reload on a device is a development-build feature of the shell, delivering new source through
the same channel; a release build has no listener for it.

## Order

| Step | What | Exit criterion |
|---|---|---|
| 1 | D1: `docs/frames.md`, `v` on every frame, the conformance test, the published fixture | every frame of the stopwatch, gallery and file-manager sessions passes the checker on three engines; the page script and rust-mobile's renderer accept `v: 1` — **done on the Helix side (2026-11-28):** `docs/frames.md`; `v: 1` on every frame; the page script refuses an unknown version or operation; `tests/frames/check.rs` and the three apps' wire tests in `tests/cli.rs`; `tests/frames/stopwatch.frames.jsonl`. rust-mobile's renderer accepts `v: 1` today (it ignores fields it does not know); refusing other versions is its change (see "As implemented") |
| 2 | D2: `src/lib.rs`; `main.rs` a client of it | the gate passes unchanged; binary size within 1% — **done (2026-11-29):** the module tree is the library's, `main.rs` is the process and the command line, the commands are `helix::cli`; the gate passes with every test it ran (the unit tests now through `--lib`); stripped size +0.08% (default, `gate`) and −0.02% (`mobile`, `release`) (see "As implemented") |
| 3 | D5: the audit, and each piece per-runtime or proven shareable | the audit table in this ADR; a test that a second `start` is refused |
| 4 | D3 + D4 + D6: `helix::embed` | a Rust integration test drives the stopwatch through `embed` and receives the same frames, byte for byte, that the SSE path sends for the same events; an embedded app with `Grants::none()` is refused `read_text`, `http_get`, `run` by name; a session recorded through `Config::record` replays with `helix replay` |
| 5 | rust-mobile links the library (its repo) | the Helix child process and its port are gone; tap → paint and cold start measured against today's table |

Steps 1 and 3 can run alongside 2. D6's corpus copy lands with or before step 1.

## As implemented

Step 1 (D1), where the decision above left a choice open:

- **What is checked is a live session, not a replayed one.** No recorded session reaches
  `GET /events`, so the checker drives each app over its real wire, exactly as its page does
  (the printed link traded for the cookie, the page's `Origin`, events shaped as the page
  sends them, with `seq`, `mods`, `drag`, `done`, `dropped`), and nothing in the session is
  relaxed for the test. After every event a second subscription is opened: its first frame is
  sent in a later round of the loop than the event's frame, so it is both the sync point and
  the app's whole screen — and the tree the main subscription's frames built must equal it.
  That is stronger than "every path resolves": a diff that resolved but built the wrong tree
  fails too.
- **Real timers are kept out of what is compared, not mocked.** The stopwatch posts its own
  ticks (its real 50 ms timer runs only between `start` and `stop`, and its first tick shows
  nothing; a session in which a second real tick arrived is detected by the clock it shows and
  run again). The gallery's and file manager's toasts are dismissed as they appear, so their
  one-second timer only stamps them. The file manager runs read-only on a folder whose times
  are fixed and old.
- **One source, pinned.** `VERSIONS` in `tests/frames/check.rs` is the accepted set; its
  canonical text's SHA-256 is pinned per version in `tests/cli.rs`
  (`the_frame_protocol_is_pinned_per_version`). Adding a top-level field is compatible but is
  still a deliberate step: the checker refuses a field the spec does not list, so the field is
  specified, then the digest re-pinned. Anything else fails with the steps for a new version.
  The same test requires `FRAME_VERSION` (runtime), `FRAME_V` and `OPS` (page script) and
  `docs/frames.md` to agree with the newest version.
- **The page script: stale reloads, unreadable stops.** A page from another runtime is told by
  `client`, checked first, and reloads — so a stale page reloads whatever version its new
  runtime speaks. A frame the page still cannot read (an unknown `v` or operation) came from
  the runtime that served it, so reloading would fetch the same page and loop; it is a bug, and
  the page stops: nothing of that frame is applied, the console names the version or the
  operation, `data-stopped` says it, the page is inert, and it sends no more events.
  `tests/ui/gallery.cjs` checks this in Chromium. Before, an unknown operation was skipped
  silently and the rest of the frame applied.
- **Only the stopwatch is published.** The gallery's first frame alone is about 200 KB (its
  whole tree and stylesheet); the gallery and file-manager streams are checked on every run but
  not written to `tests/frames/`. The
  fixture is rewritten only by `UPDATE_FRAMES=1` (the convention of `UPDATE_CORPUS=1`).
- **Four faults in the wire, found writing the spec, are fixed** (each with its own test in
  `tests/cli.rs`, failing on the binary before it):
  - *A slow reader's frame drains without another frame* (`listener.wait` watches a streaming
    connection with a backlog for room to write, and writes it; `std.ui` passes its streams).
    The bound on a slow reader is decided as: dropped when more than 4 MiB of EARLIER frames
    still wait for it as the next is sent (4 MiB per stream, 64 MiB per shard), so its cost is
    that plus one frame; dropping closes its socket at once, and it reconnects to a whole
    screen. (`a_frame_larger_than_its_readers_buffers_arrives_whole_without_another`,
    `a_subscriber_too_far_behind_is_dropped_and_comes_back`.)
  - *`theme` is `"light"` or `"dark"`*, checked in `theme_got` with the view (`drawn_of`): a
    bad value or a raising `theme` is a failing screen (events undone, logged, nothing sent;
    at startup, the app does not start), and the page refuses one too. The checker's `theme`
    was a string; it is now the two values the spec already named, and v1 was re-pinned for it
    — the spec did not change, the checker caught up with it. The page script changed, so the
    published fixture's `client` (its hash) did, and only that.
    (`a_theme_that_is_not_light_or_dark_is_refused_like_a_failing_view`.)
  - *Attribute names are unique* (without case): `class` and `style` from props and `attrs` are
    joined, any other repeat is an error in the view (`src/view.rs` `add_raw`); the checker
    refuses a duplicate, and v1 was re-pinned for that: a promise added to the node wire that
    no consumer can be broken by (none could rely on a repeated name). (`an_attribute_is_given_once`.)
  - *A first frame carries its round's `acks`*. (`a_subscriber_of_the_same_round_is_sent_its_acks`.)
- **The runtime hooks are part of the contract** (after step 1): the attributes a renderer
  gives behaviour to are listed in docs/frames.md and in `hooks` of `VERSIONS` (pinned with the
  version; a hook may be added within one), and `the_frame_protocol_is_pinned_per_version`
  requires the page script to honour each, read no other, and find nothing by a class name but
  its own `hx-` ones. Three lookups by std.ui's classes became hooks: `data-onscreen`,
  `data-tree-select`/`data-tree-toggle`, `data-roving`, each written by a prop of its own
  (`onscreen`, `tree_select`, `tree_toggle`, `roving`). Every hook, and every attribute the page
  sets on itself, is in `RUNTIME_DATA` (src/view.rs), so the `data:` prop cannot forge one; the
  pin test requires it. A native renderer implements behaviour from that table, not from std.ui's
  stylesheet. The black box's `style` hash and a frame's `css_hash` are one function
  (`sheet_hash`) over the same text.
- **The stylesheet is recognised by its hash, and still sent whole** (after step 1): `css_hash`
  and `util_hash` ride with their sheets (a new top-level field, so v1, re-pinned), and the
  checker requires each with its sheet and equal to its SHA-256. Skipping the sheet on a
  reconnect when the subscriber says it holds it was decided against: a first frame must be all
  a renderer needs whatever it kept or lost, and it costs one sheet per subscription, not per
  frame (docs/frames.md, "Stylesheets").
- **What rust-mobile's renderer changes** (`crates/native/src/frame.rs`, its repo): read `v`
  before anything else and refuse a frame whose `v` is missing or not `1` with a `FrameError`
  naming it; check every operation's kind before applying any (today an unknown kind is
  refused only when reached, after the operations before it were applied, and the styles,
  theme, acks and title before the operations); and point its frame tests at Helix's
  `tests/frames/stopwatch.frames.jsonl`. It may also keep the hash of the sheet it parsed and
  skip a frame's `css`/`util` whose `css_hash`/`util_hash` is the same.

Step 2 (D2), where the decision above left a choice open:

- **The split.** `src/lib.rs` declares every module `main.rs` declared, unchanged (the `bio`,
  `gff`, `sam` and `vcf` stubs of a build without `bio` included), plus two:
  - *Runtime* — the library, crate-private: everything that was a module, and `src/run.rs`, the
    pipeline every way of running a program shares, taken out of `main.rs` unchanged
    (`run_source`, `run_file_capture`, `Entry`, `run_archive_capture`, `run_file_capture_args`:
    load, bind argv to `fn main`, tape, run; `run_program`: check, fold, UFCS, engine;
    `render_err`, `strip_mangling`). A shard worker of `listen(port, shards)` (`serve.rs`)
    re-runs a program through it, so it could not stay on the CLI's side: the runtime would
    have depended on the command line.
  - *Commands* — `src/cli.rs`, `pub mod cli`: the rest of what was `main.rs` (`git show -B -M`
    shows it as the rename it is), the command bodies, the REPL front end, `helix test`'s runner,
    the linter, `replay`, `describe`, `build`. They stay in the library because each is built on
    internals (the AST, the checker, the registry, the docs tables, the module loader): keeping
    them in the executable's crate would have made those internals `pub`, which is the accident
    D2 exists to prevent. The modules only the commands reach — `apisearch` (with `envdocs`
    and `syntaxdocs`), `bundle` (with `appbuild`), `doctest`, `emit_rust`, `fmt`, `hbc`,
    `jitexplain`, `managed` — are still declared at the root: moving them under `cli` would
    have changed every path to them for no reader's benefit, and a host's linker drops what
    nothing calls. `climain` (binding a command line to `fn main`) is the runtime's, reached
    from `run.rs`, since a host passes arguments too (D3's `Config::args`).
  - *Executable* — `src/main.rs`: what belongs to a process and is chosen by whoever owns it,
    never by a library — the global allocator and mimalloc's options (`purge_delay`,
    `purge_decommits`), SIGPIPE's disposition, the panic hook, `HELIX_THREADS` (rayon's global
    pool), the last flush of stdout — and the command line: which command the arguments name,
    and the help text. **A host chooses its own allocator**: the library sets no
    `#[global_allocator]` in any build, and the `mimalloc` feature only gives the executable
    one. The same holds for the panic hook and SIGPIPE, which a library has no business setting
    in someone else's process.
- **The public surface is `helix::cli` and nothing else**, documented in `src/lib.rs` as not a
  stable API and not for hosts. It is 25 functions, each the executable's view of one command
  (`fn(&[String]) -> ExitCode` and the like, no internal type in any signature). Seven of them
  are small entry points named for what `main.rs` asks, where it had reached into an internal
  module: `check_engine_selection`, `install_authority_from_env` (the CLI's env-driven
  authority, ADR 0021), `run_built_program` (a `helix build` artifact's program),
  `run_new`/`run_add`/`run_sync`/`run_verify` (`pkg`). So the Risks table's "one module,
  `helix::embed`, is public" will be two when step 4 lands, and step 4 decides whether `cli`
  then goes `#[doc(hidden)]`. Note that `install_authority_from_env` is reachable by a host
  today; until step 4 the only safe answer is that nothing but `main.rs` calls `helix::cli`.
- **Unsafe.** Helix is not `#![forbid(unsafe_code)]` and was not before: the JIT's runners, the
  SIMD kernels, two socket options in `pg`, and `main.rs`'s mimalloc options and SIGPIPE are
  `unsafe`, each block with its `// SAFETY:` (docs/memory-safety.md). The package's lints
  (`unsafe_op_in_unsafe_fn = "deny"`, clippy's `undocumented_unsafe_blocks = "deny"`) are
  `[lints]` in Cargo.toml, so they apply to both crate roots without a line in either. D2's
  "`unsafe` stays forbidden" therefore means what the embedding API needs: no new `unsafe`, and
  a safe API; it does not describe the crate as it stands.
- **The tests.** The unit tests moved with their modules: `cargo test --lib` runs them (666
  passed, 7 ignored, on the gate's `--features postgres`, the same set `--bin helix` ran; no
  `#[test]` line changed), and the bin target has none. `[lib] doctest = false`: the doc comments
  hold Helix, not Rust, and no doctest ran before. `scripts/gate.sh --quick` runs `--lib --bins`
  and keeps its guard that a step which ran no test fails; the full gate's dual-engine step said
  `--bins backend::native`, which after the move matches nothing and reports `ok. 0 passed`, so
  it says `--lib` and has the same guard now. The integration tests still find the binary by
  `CARGO_BIN_EXE_helix`; `tests/cli.rs` still includes `src/doctest.rs` by `#[path]`, since the
  library keeps it private. No `cfg` named `main`, `bin` or `test` a crate root, no
  `include_str!` path moved (`std/ui.helix`, `std/model.helix`, `view.rs` are relative to files
  that stayed put), and there is no `build.rs`.
- **Size and start-up, measured.** Stripped bytes, x86_64 Linux, Rust 1.100.0; before is
  6ed9e4f, after is cd8a5b8 (the merge of 6434b90 after it changes only the version):

  | Build | Before | After | |
  |---|---|---|---|
  | default, `cargo build --profile gate` | 23,500,648 | 23,520,184 | +0.08% |
  | `--no-default-features --features mobile`, `release` | 16,321,040 | 16,318,416 | −0.02% |

  Cold start in instructions (callgrind `Ir`, three runs each, median; within one binary the
  runs agree to 0.02%): `helix run` of a three-line program; a one-button `std.ui` app's first
  screen through `ui.replay`; `examples/apps/stopwatch.helix --replay` (seven screens):

  | Build | small program | first screen | stopwatch |
  |---|---|---|---|
  | `gate`, default | 3.561 → 3.574 M (+0.4%) | 206.51 → 208.71 M (+1.1%) | 217.95 → 220.27 M (+1.1%) |
  | `release`, `mobile` | 1.807 → 1.811 M (+0.2%) | 185.98 → 184.88 M (−0.6%) | 196.81 → 195.67 M (−0.6%) |

  The two profiles move the same programs in opposite directions by about 1%, inside the 2–4%
  that builds differ by in code layout alone, so neither is a regression or an improvement:
  the move changed which functions share a codegen unit, not what runs. (`gate` has no LTO, so
  a call from `main.rs` into the library is a call across crates; only the dispatch makes one.)

## Not doing

- **A C ABI or JNI in Helix.** They need `unsafe`, which Helix forbids; the shell owns them.
- **A renderer in Helix.** The shell draws; Helix decides what the screen is (ADR 0055 D3).
- **Any listener in an embedded runtime** — no TCP port, no hot-reload socket in release.
- **Reading authority from the environment in an embedded runtime.**
- **Several apps in one process** (v1), and **the workspace split** until a consumer needs it.

## Risks

| Risk | Mitigation |
|---|---|
| The library surface grows into a second language API to keep stable | one module, `helix::embed`, is public; everything else stays crate-private |
| A host gets the authority default wrong | there is no default but `none`; the CLI's env-driven authority is not reachable from `embed` |
| Process-wide state leaks between runs, or one run's tape reaches another | one app per process; the audit (D5) before step 4 |
| The frame spec drifts from what the page script and the native renderer accept | the checker, the version and the fixture are one source, tested on every PR |
| Android's lifecycle (process death, background limits) needs something the loop cannot give | specified against what the platforms deliver before step 4 lands, not after |

## How it is verified

Each step's exit criterion is a test in Helix's CI, except step 5's numbers, which are
rust-mobile's measurement harness (`spike/measure.sh`) on the same emulator as today's table,
reported back into this ADR.
