# ADR 0069 — Helix as an embeddable runtime, with a versioned frame protocol

- **Status:** Proposed — the plan for the Helix side of mobile apps ([areeb-h/rust-mobile]),
  in five steps, each with its own exit criterion. Step 1 (D1) is done on the Helix side;
  steps 2 (D2), 3 (D5) and 4 (D3, D4, D6: `helix::embed`) are done; step 5 is rust-mobile's.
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
  specified in the API before step 4 lands, from what Android and iOS actually deliver —
  specified with step 4 (see its "As implemented", *Lifecycle*): `App::model` reads the model
  as JSON while the app runs, `Config::restore` starts a later process's app from it,
  `App::resend` sends the whole screen again to a renderer recreated while the app runs, and
  pausing needs nothing from Helix.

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
| 3 | D5: the audit, and each piece per-runtime or proven shareable | the audit table in this ADR; a test that a second `start` is refused — **done (2026-11-29):** the table (209 sites, every one classified, kept true by `scripts/process-state.py` in the gate and CI); the library reads no environment, executable or arguments but what `helix::cli::enter` hands it, so an embedded runtime reads none of the host's; `launch::start` refuses a second app, the command line's process and another authority, tested in a process of its own (see "As implemented") |
| 4 | D3 + D4 + D6: `helix::embed` | a Rust integration test drives the stopwatch through `embed` and receives the same frames, byte for byte, that the SSE path sends for the same events; an embedded app with `Grants::none()` is refused `read_text`, `http_get`, `run` by name; a session recorded through `Config::record` replays with `helix replay` — **done (2026-11-29):** `pub mod embed` (`App`, `Config`, `Program`, `Grants`, `Event`, `Stream`, `Exit` and four error types; `cli` hidden); `tests/embed.rs`, from the public API only, in the default and the phone build: the stopwatch's frames are the published SSE fixture byte for byte and pass the checker, with no socket and no child process; the three refusals in the command line's words; a recorded session replays with the `helix` binary on three engines, every screen identical, as the recorded program; every step-4 row of the audit table handled (see "As implemented") |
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
  (Since step 3 it reads its variables only from the process `cli::enter` handed over, and
  refuses in any other: see below.)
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

Step 3 (D5), where the decision above left a choice open:

- **The audit is a script, and the gate runs it.** `scripts/process-state.py` tokenizes every
  file under `src/` (comments, strings and character literals neither make a site nor hide
  one; a declaration split over lines is one site; `#[cfg(test)]` items, `#[test]` functions
  and the files a `#[cfg(test)] mod x;` declares are left out, since a host never links them)
  and lists every `static`, every `thread_local!` item, every reader of the process
  (`std::env::var*`/`vars*`/`args*`/`current_exe`/`current_dir`/`temp_dir`, and the
  `launch::` readers below), every process-wide call (`#[global_allocator]`, `panic::set_hook`,
  `process::exit`, rayon's `ThreadPoolBuilder`/`build_global`, `mi_option_set`, any `libc::`
  call, `rustix` outside `net` and `event`, called or imported), every use of rayon's global pool, every read of
  stdin, and every `use` that would import one of those readers under another name. A site is
  keyed by its **file and name** — the item's, the variable's, or `call@enclosing_fn` — never
  by a count or a line, so an unrelated edit cannot fail it and a new site in a covered file
  still does. It fails on a site the table below does not name, on a row naming a site that is
  gone, on a category that is not one of D5's four, and on any reader of the environment, the
  executable or the arguments outside `src/main.rs` that does not go through `src/launch.rs`.
  `scripts/gate.sh` runs it (both the full and the quick gate), and so does CI's `lint` job.
  It was checked against the code three ways: against `rg` over the same tree (every `rg` hit
  that it does not list is in test-only code: `jit::ffi::NATIVE_CALLS`, `pkg::TEST_CACHE`,
  `deep::tests::COST`, the `HELIX_SOAK_*` reads in `vm/tests.rs`, the `temp_dir` reads of the
  test modules, `pg/connect.rs`'s `getsockopt` inside a `#[test]`); against a file of
  constructed cases (a `static` in a string, a raw string and a comment; `'"'`, `'\''` and
  `'static`; a declaration over two lines; `#[cfg(test)]` before other attributes; `use
  std::env::{self, var}`); and against the symbols the compiler kept: every one of the 53
  `helix::` symbols in `.data`, `.bss`, `.tdata` and `.tbss` of the `gate` build is a site it
  lists (the literal tables are folded into read-only data and have none). The step-2
  list named `NATIVE_CALLS` and `TEST_CACHE`, which are test-only, and missed the rest of
  `deep.rs`, `fold/`'s thread-locals and `DUMPING`, `render.rs`'s `BASE` and seven variables,
  `autodiff::EPOCH`, `regexes::CACHE`, `symbol::RC_NAMES`, `value::TYPE_NAMES`, `serve`'s
  `KEYS`/`COMMON_STRS`/`READ_SCRATCH`/`HELIX_STACK_MB`, `http::AGENT`, `registry`'s lazy
  `SET`/`MAP`, `dna::LUT`, `output::START`, `desktop`'s `exit` calls and `DISPLAY` reads, the
  package cache's and managed Python's `HOME`/`XDG_*`, `HELIX_REPLAY*`/`HELIX_RECORD`,
  `HELIX_NOFOLD`/`HELIX_NOSPECIALIZE`/`HELIX_FOLD_DUMP`, `read_int`'s stdin, and every
  `current_exe`/`current_dir` of the commands.

- **The seam: the library reads nothing of a process unless the executable hands it over.**
  `src/launch.rs` holds a write-once role: the first of `helix::cli::enter(Process)` and
  `launch::start` decides, for good, whether this process is **the command line** or **an
  embedded runtime**. A `Process` is three function pointers — `var_os`, `current_exe`,
  `args` — that only `src/main.rs` makes, from `std::env::var_os`, `std::env::current_exe` and
  `std::env::args`, as the first thing `run_cli` does. Every one of the library's 42 reads of
  a variable, its 9 of the executable's path and its one of the arguments now ask
  `launch::var`/`var_os`/`current_exe`/`args`, which call those pointers (when the library
  asks, exactly as each module called `std::env` itself, so the command line reads the same
  values at the same moments) and, in any process that did not `enter`, answer *unset*, *no
  executable* and *no arguments*. So the safe behaviour is the default for anything that is
  not the `helix` binary — a host gets it by linking the library, whether or not it starts an
  app — and only `main.rs` chooses the other. Concretely:
  - *Authority.* `capability::install_from_env` takes the reader as an argument and reads no
    environment itself; `helix::cli::install_authority_from_env` passes `launch::var`, and in a
    process that did not `enter` it **refuses** (an error, not an unconfined install). So no
    path a host can reach installs authority from `HELIX_CAP`/`HELIX_ALLOW_*`.
  - *The executable.* `bundle::embedded(exe)` reads the file it is given;
    `run_built_program` gives it `launch::current_exe()`, which outside the command line is an
    error, so a host's executable is never read as a `helix build` program and its trailer
    never installs a ceiling. `module::search_roots` reads `HELIX_PATH` and the executable's
    directory through `launch`, so a host has **no** search roots: neither its environment
    nor a `std/` planted beside its executable (or in `../lib/helix`) is read as Helix code;
    imports resolve against the project and the standard library compiled in. The commands
    that re-run `helix` as a child (`replay`, `test --engines`, the doc examples, `emit rust`,
    `run --watch`) get the executable the same way.
  - *The working directory* is not a reader the seam covers, because the CLI's commands
    legitimately start from it; the one place the loader read it, `module::load_source`
    (`helix eval` with imports), now takes the directory as an argument, so the loader itself
    reads no process state. The commands' own `current_dir`/`temp_dir` reads are in the table.
  - *Proof.* The library's unit tests run in a process that never entered the command line, so
    they are a host: `launch::tests::a_process_that_is_not_the_command_line_reads_nothing_of_itself`
    (`PATH` is set in that process and reads as unset; no executable; no arguments) and
    `the_command_lines_entries_read_nothing_outside_it` (`install_authority_from_env` refuses,
    `search_roots()` is empty, `run_built_program()` finds nothing). The script makes the rule
    structural: a `std::env` reader anywhere but `main.rs` fails the gate. The command line's
    behaviour is pinned by the suite as it was — the `HELIX_CAP`/`HELIX_ALLOW_*` refusals,
    `HELIX_PATH`, the built artifacts and their ceilings, `--watch`, replay — and the gate
    passes unchanged.

- **The public surface grows by two names**, both in `helix::cli`: `enter` and `Process` (27
  items). `Process`'s fields are public so `main.rs` can build one; a host that builds one and
  calls `enter` has chosen, explicitly, to hand Helix its environment — and then cannot start
  an embedded app in that process.

- **The second `start` is refused.** `launch::start(Authority) -> Result<Running, Refused>` is
  the internal entry step 4's `App::start` calls; it is `pub(crate)`, since D3 gives the public
  shape (`Config`) and step 4 adds it. In order: a process that entered the command line
  refuses (`Refused::CommandLine`: its environment is authority, an embedded app's never is);
  while an app runs, a second start is refused (`Refused::AppRunning`, D3: one at a time, by an
  atomic compare-and-swap, so two threads racing get one app); then the authority is installed
  with `capability::install_exactly_in`, and a different one than already installed is refused
  (`Refused::OtherAuthority`, D4: the write-once property kept, not worked around). The
  returned `Running` holds the process until it is dropped; a start after that, with the same
  authority, runs. A successful start clears the last run's process-wide per-run state (the
  tape's identity and session flag, the line→file map). Every refusal is an error with a
  message, never a panic. `enter` after `start` is refused too. Tests:
  `a_second_start_is_refused_while_one_runs` and `the_command_line_cannot_start_an_embedded_app`
  on cells of their own, and `a_second_start_in_one_process_is_refused`, which runs the
  process's own `start` in a child process of the test binary (so the authority it installs is
  not the test process's) and checks the refusal of a second app and of another authority,
  that `enter` is then refused, the restart, and the cleared state.

- **Per-run state.** Moved now, because the change is local and the command line cannot see
  it: the tape's process-wide `PROGRAM` and `SESSION_READ` and `module::FILE_LINES` are reset by
  `start` (`tape::new_run`), so a second run in one process never reports the first's program
  or treats the first's session as read. Everything per-thread (the tape's `MODE`…`SEGMENT_*`,
  `serve`'s `IS_SHARD` and counters, `fold`, `deep`, the parser's `GONE_USES`) is the runtime's
  own because D3 gives each app a thread of its own, started for it. The rest, with what step 4
  must change, is in the table's *step 4* entries and listed after it.

- **Panics: `panic = "abort"` stays, because it is the executable's alone.** Cargo applies
  only the root package's profiles; a dependency's `[profile.*]` is ignored. Measured with two
  scratch crates (Rust 1.100.1): a library whose `release` profile says `panic = "abort"`,
  panicking on a thread its host spawned, is caught at `join()` in the host's `--release`
  build (`cfg!(panic = "abort")` false); the same host with `panic = "abort"` in its own
  profile aborts the process (exit 134). So Helix's setting cannot stop D3's catch at the
  thread boundary, and changing it could only change the `helix` binary — no measurement was
  needed, since nothing changed. **What a host must set:** its own profile's `panic` must be
  `unwind` (the default) for the embedded runtime's thread boundary to catch a panic;
  rust-mobile's workspace must not set `panic = "abort"` in the profile it builds its native
  library with (profiles are the workspace root's, for every crate in the build).
  *Step 4:* `helix::embed` documents that in a host built with `panic = "abort"` a panic in the
  runtime ends the host (it can tell, `cfg!(panic = "abort")`), and its integration test runs
  in an `unwind` build. The library sets no panic hook (the executable's prints its one line; a
  host keeps its own), so the payload reaches `join()` unchanged.

**The audit table.** One row per site or tight group; *where* is the file and the line(s) when
the row was written (`scripts/process-state.py` keys on the file and the names in *what*, and
`--list` prints the current lines). Categories are D5's: **immutable** (safe to share as it
is), **policy** (installed once, by the executable or by `launch::start`), **per-run** (held
per thread, reset per run, or per object), **environment** (read only through `launch`, so
unset in an embedded runtime: replaced by a `Config` field in step 4 where an app needs it,
harmless otherwise). *Step 4:* marks what `helix::embed` must still change.

<!-- process-state:begin -->
| Where | What | Category | Decision | Why |
|---|---|---|---|---|
| `src/registry.rs:159–486` | `BUILTINS`, `UNIVERSAL_METHODS`, `ARRAY_METHODS`, `STRING_METHODS`, `HEADERS_METHODS`, `BYTES_METHODS`, `DNA_METHODS`, `TENSOR_METHODS`, `DF_METHODS`, `GROUPBY_METHODS`, `DICT_METHODS`, `RECORD_METHODS`, `TUPLE_METHODS`, `CONNECTION_METHODS`, `CURSOR_METHODS`, `NET_METHODS` | immutable | shared | `&'static` slices of literals, no interior mutability |
| `src/registry.rs:553,563,581` | `SET`, `MAP` | immutable | shared | `OnceLock`s built from the tables above; whoever builds first builds the same value |
| `src/docs.rs:39,1430` | `BUILTIN_DOCS`, `METHOD_DOCS` | immutable | shared | literal tables |
| `src/syntaxdocs.rs:43` | `SYNTAX` | immutable | shared | literal table |
| `src/envdocs.rs:44,234` | `ENV`, `INTERNAL` | immutable | shared | literal tables (the documentation of the variables, not reads of them) |
| `src/apisearch.rs:90` | `SYNONYMS` | immutable | shared | literal table |
| `src/stdimage.rs:51` | `IMAGES` | immutable | shared | the compiled-in images of std's parse (`include_bytes!`; ADR 0070) |
| `src/module.rs:627,713` | `EMBEDDED`, `TEXT` | immutable | shared | the compiled-in std texts, deflated (`include_bytes!`), and `OnceLock`s of each text inflated on first read: a fact about a constant of the binary, so whoever inflates first makes the same text |
| `src/interp/methods/dna.rs:593` | `LUT` | immutable | shared | a lookup table computed once from constants |
| `src/interp.rs:1947` | `TRY_KEYS` | immutable | shared | interned field names, the same in every run |
| `src/serve.rs:661,692,719,768` | `KEYS`, `COMMON_STRS` | immutable | shared (`COMMON_STRS` per thread, being `Rc`) | interned names and fixed strings |
| `src/value.rs:1195` | `TYPE_NAMES` | immutable | per thread (`Rc`) | the type names, fixed |
| `src/symbol.rs:50,134` | `INTERNER`, `RC_NAMES` | immutable | shared | append-only: a name, once interned, keeps its id and is never removed, so every run and thread agrees; behind an `RwLock`. Its cost is memory for every distinct name ever interned, which one app per process bounds by that app's names. `RC_NAMES` is a per-thread cache of it |
| `src/regexes.rs:42` | `CACHE` | immutable | per thread | a cache of a pure function (pattern → compiled regex) |
| `src/view.rs:612` | `READ` | immutable | per thread | a cache of a pure function (a view tree → its nodes), keyed by the tree's identity and holding it only weakly, so it answers for a live tree only and never keeps one alive; the last two trees read |
| `src/jit.rs:139` | `BACKEND_FAULT` | immutable | shared | a fact about the process, latched once (the OS refused executable memory, or Cranelift could not set up) and never cleared; its only effect is that the VM runs what the JIT would have, with the same answers |
| `src/jit.rs:196,212` | `USABLE`, `use rustix::thread` | immutable | shared | the kernel's answer to a read-only `membarrier` query (AArch64 Linux), which does not change while the process runs |
| `src/pathshow.rs:136` | `current_dir@shown_under_cwd` | environment | the working directory, to show a path relative to it | display only, for `helix check --lint` and `helix jit-explain`, commands |
| `src/http.rs:167` | `AGENT` | immutable | shared | one ureq agent with Helix's fixed policy (timeouts, no redirects, `proxy(None)`); its pool holds idle connections and nothing a program set (cookies are the program's own jar) |
| `src/capability.rs:186` | `AUTHORITY` | policy | write-once; installed by `install_authority_from_env` (command line, its environment through `launch`) or `launch::start` (exactly, refusing another) | ADR 0021, D4. *Step 4, done:* nothing installed reads as unconfined only in the command line (which installs first) and the library's unit tests; in any other process `current()` is `Authority::none()`, so no path a host reaches is ever unconfined |
| `src/capability.rs:195` | `CEILING` | policy | write-once; installed from the governing manifest at load (`module.rs`) or a built artifact's trailer; in an embedded runtime, exactly what the program declares, `None` included (`install_ceiling_exactly`) | it only narrows. *Step 4, done:* a program whose declared ceiling differs from the one an earlier app installed is refused (`StartError::Refused`), as another authority is |
| `src/launch.rs:64,66,69` | `ROLE`, `RUNNING`, `RAN` | policy | the process's role (command line or embedded), once; whether an app runs; whether one ever started | D3, D4: the seam and the guard. `RAN` makes a `python` build run one app in a process's life (see `GLOBALS`) |
| `src/embed.rs:497` | `catch_unwind@run` | policy | the runtime thread's boundary: a panic in it becomes `Exit::Panicked`, never an unwind into the host | D3, ADR 0024. Needs the host's `panic = "unwind"`, which Helix cannot set for it (step 3, "Panics") |
| `src/main.rs:23,24` | `global_allocator`, `GLOBAL` | policy | the executable's only | a host chooses its own allocator (step 2) |
| `src/main.rs:135,136` | `mi_option_set@run_cli` | policy | the executable's only | mimalloc's options, before any thread |
| `src/main.rs:190,196` | `libc::signal`, `set_hook@install_robustness_hooks` | policy | the executable's only | SIGPIPE and the panic hook are the process owner's |
| `src/main.rs:170,175` | `HELIX_THREADS`, `ThreadPoolBuilder@configure_thread_pool`, `build_global@configure_thread_pool`, `rayon` | policy | the executable's only | rayon's global pool is the process's; a host sizes its own |
| `src/main.rs:66,67,68,230,246` | `var_os@run_cli`, `current_exe@run_cli`, `args@run_cli`, `args@run`, `stdin@run` | environment | the executable reads its own process and hands the readers to `cli::enter` | the only `std::env` readers in the crate |
| `src/interp/ops.rs` | `rayon` | policy | rayon's global pool, the host's in an embedded runtime | results do not depend on the pool's size (`thread_count_changes_cpu_not_results`); the pool is not Helix's to size |
| `src/interp.rs` | `rayon` | policy | as above | as above |
| `src/interp/methods/mod.rs` | `rayon` | policy | as above | as above |
| `src/jit/ffi.rs` | `rayon` | policy | as above | as above |
| `src/backend/native/csv.rs` | `rayon` | policy | as above | as above |
| `src/backend/native/fast.rs` | `rayon` | policy | as above | as above |
| `src/backend/native/mod.rs` | `rayon` | policy | as above | as above |
| `src/backend/native/sort.rs` | `rayon` | policy | as above | as above |
| `src/backend/native/parquet_io/pages.rs` | `rayon` | policy | as above | as above |
| `src/backend/native/parquet_io/write.rs` | `rayon` | policy | as above | as above |
| `src/desktop.rs:94` | `BUILT_APP` | policy | set by `run_embedded` for a `helix build --app` artifact, before its program | never set in an embedded runtime, where `built_app()` is false |
| `src/desktop.rs:171–470` | `LINE`, `WINDOWED`, `exit@run_main` | per-run | the command line's window loop (`desktop::run_main`), which owns the main thread and exits the process | an embedded runtime never calls `run_main`: it runs on its own thread with the host's link (`host_link`, D3), and `app_window` finds no `LINE` there |
| `src/desktop.rs:183,184` | `DISPLAY`, `WAYLAND_DISPLAY` | environment | through `launch`; unset embedded | whether a window can open; an embedded app opens none |
| `src/module.rs:87` | `FILE_LINES` | per-run | replaced by every `run_program`, cleared by `start` | shards publish the same map; one app per process |
| `src/module.rs:147,150` | `HELIX_PATH`, `current_exe@search_roots` | environment | through `launch`: no search roots outside the command line | a host's environment or a `std/` beside its executable must never be read as code (D4) |
| `src/tape.rs:59–90` | `MODE`, `FILE`, `ENTRIES`, `DIVERGED`, `SEGMENT_BYTES`, `SEGMENT_FULL` | per-run | per thread | the runtime's thread is its own and new (D3) |
| `src/tape.rs:375,393` | `SESSION_READ`, `PROGRAM` | per-run | reset by `start` (`tape::new_run`) | a second run must not report the first's program, nor count the first's session as read |
| `src/tape.rs:380–632` | `HELIX_REPLAY`, `HELIX_RECORD`, `HELIX_REPLAY_VIEW`, `HELIX_REPLAY_ACCEPT` | environment | through `launch`: unset embedded | *Step 4 (D6), done:* the mode and the session path come from one place, `record_path()`: `HELIX_RECORD` on the command line, `Config::record` (`RECORD`) on an embedded runtime's thread; replaying stays the CLI's |
| `src/tape.rs:82` | `RECORD` | per-run | per thread: set by `helix::embed` on its runtime's own thread before the program runs, cleared after | D6: `Config::record` |
| `src/localnet.rs:176,180` | `HOST`, `STOP_RAISED` | per-run | per thread: the host's link, offered on the runtime's own thread before the program runs, taken once by `host_link()`, withdrawn after; and whether the loop has ended at the host's stop, cleared with each offer | D3: how `ui.app` gets the host's link, so it opens no port; the stop's error is not located in std's text (ADR 0070) when nothing reads it |
| `src/interp/builtins/output.rs:51` | `SINK` | per-run | per thread: where an embedded runtime's `print`/`emit`/`write`/`elog` go (`Config::on_output`), set before the program runs, cleared after | D3: output goes to the host, never to the host process's own streams |
| `src/serve.rs:178` | `RERUN` | per-run | set once by the command line; read only by `listen(port, shards)` | never set embedded. *Step 4, done:* `listen` is refused in an embedded runtime whatever it was granted (`capability::gate`), so no listener and no shard thread, which would outlive `stop`, is ever made there |
| `src/serve.rs:188,193,198,202` | `IS_SHARD`, `SSE_PENDING`, `INBUF_PENDING`, `READ_SCRATCH` | per-run | per thread | each shard and each runtime thread has its own |
| `src/serve.rs:226` | `HELIX_STACK_MB` | environment | through `launch`; the default embedded | *Step 4, done:* `Config::stack_size`, by default this function's answer without the variable (128 MiB optimised, 1 GiB debug) |
| `src/run.rs:111,224,238` | `HELIX_DOC_EXAMPLE`, `HELIX_NOVM`, `HELIX_NOJIT` | environment | through `launch`; unset embedded (the default engine) | engine choice is the oracle's A/B, not an app's |
| `src/cli.rs:56` | `var@install_authority_from_env` | environment | the reader of `HELIX_CAP`, `HELIX_ALLOW_FS`/`NET`/`PROCESS`/`DB`, from `launch`; refuses outside the command line | D4: a host's environment is never authority |
| `src/cli.rs:64,2462,2463` | `current_exe@run_built_program`, `args@run_embedded`, `current_exe@run_embedded` | environment | through `launch`: a host's executable is never read as a built program or ceiling | D4 |
| `src/cli.rs:663` | `HELIX_NOJIT` | environment | through `launch` | `helix jit-explain`, a command |
| `src/cli.rs:1986,2138,3636,3692` | `current_exe@run_emit_rust`, `current_exe@run_replay`, `current_exe@engine_divergence`, `current_exe@run_example_once` | environment | through `launch` | commands that run `helix` again as a child |
| `src/devwatch.rs:162` | `current_exe@run_watch` | environment | through `launch` | `helix run --watch` restarts `helix` |
| `src/bundle.rs:383` | `current_exe@build_with` | environment | through `launch` | `helix build`'s default runtime is the running `helix` |
| `src/cli.rs:938,2728` | `current_dir@run_eval`, `current_dir@cli_test` | environment | the commands' working directory | commands only; `load_source` takes the directory from its caller |
| `src/cli.rs:1979` | `temp_dir@run_emit_rust` | environment | `TMPDIR`, for `helix emit rust`'s check | a command |
| `src/cli.rs:3828` | `stdin@repl` | environment | the REPL's input | a command |
| `src/pkg.rs:1151` | `current_dir@cwd` | environment | `helix new`/`add`/`sync`/`verify` start from it | commands |
| `src/pkg.rs:832,836,838,840` | `HELIX_CACHE`, `LOCALAPPDATA`, `XDG_CACHE_HOME`, `HOME` | environment | through `launch`; no cache embedded | *Step 4, done:* an embedded app's `url` dependency is refused while it loads, before any cache or network is asked (`pkg::resolve`); it ships its dependencies by `path` |
| `src/managed.rs:45,47` | `XDG_DATA_HOME`, `HOME` | environment | through `launch` | managed Python (`managed` feature), a command |
| `src/render.rs:211–290` | `BASE`, `HELIX_RICH`, `NO_COLOR`, `HELIX_COLOR`, `HELIX_THEME`, `HELIX_BOX`, `HELIX_PLOT`, `COLUMNS`, `rustix::termios::tcgetwinsize` | environment | through `launch` (`BASE` caches them once); plain output embedded | how `print` draws on a terminal; harmless. Since step 4 only the command line's stdout counts as a terminal, so a host attached to one still gets its app's output plain |
| `src/fold/mod.rs:390–863` | `HELIX_NOFOLD`, `HELIX_NOSPECIALIZE`, `HELIX_FOLD_DUMP`, `DUMPING` | environment | through `launch` (`DUMPING` caches one); unset embedded | debugging switches; the fold's default is the program every engine runs |
| `src/backend/mod.rs:134,161` | `HELIX_DF_ENGINE` | environment | through `launch`; the native engine embedded | the dual build's oracle switch |
| `src/devwatch.rs:58,70,75,78` | `ENV_GENERATION`, `stdin@exit_with_supervisor`, `exit@exit_with_supervisor` | environment | through `launch`: `dev_generation()` is missing and `exit_with_supervisor` does nothing embedded | only a `--watch` child, whose supervisor set the variable, reads stdin and exits with it |
| `src/fold/mod.rs:61,62,63,67` | `ACTIVE`, `ABORTED`, `FUEL`, `MISSING` | per-run | per thread, scoped to one fold | |
| `src/deep.rs:68–308` | `DEPTH`, `HAS_PENDING`, `PENDING`, `WALK_STEPS`, `WALK_DEPTH`, `HAS_MEMO`, `MEMO`, `NEXT` | per-run | per thread, scoped to one walk or drop | `PENDING` is deferred garbage, freed on its thread |
| `src/autodiff.rs:68` | `EPOCH` | per-run | per thread | a monotonic tag; only its distinctness matters |
| `src/parser.rs:4755` | `GONE_USES` | per-run | per thread, drained by each parse | |
| `src/interp/builtins/mod.rs:14` | `ASSERTIONS_RUN` | per-run | a process-wide counter that only `helix test` reads, resetting it per file | an embedded app's assertions add to it and nothing reads it |
| `src/interp/builtins/output.rs:20,22` | `CAPTURING`, `CAPTURE` | per-run | armed only by `helix test` | off in every other run, embedded included |
| `src/interp/builtins/output.rs:583` | `START` | per-run | the origin of `clock_monotonic()`, once per process | its values only mean differences; a later run's are larger, which no program can tell from a long-running one |
| `src/limits.rs:1056,1059,1071` | `LINES`, `stdin@stdin_line` | environment | `read_int()` reads the process's stdin, on the command line (`stdin_line`); a reader thread (`helix-stdin`), started by the first read a limit could interrupt, then reads every later line in order, so a read a stop or a deadline ends leaves its line to the next read | *Step 4, done:* in an embedded runtime `read_int` is an error and reads nothing (the process's stdin is its host's; an app's input is its events), so `LINES` is never made there |
| `src/limits.rs:768` | `HERE` | per-run | per thread: what the next run is asked for (`--steps`, `--timeout`, an embedding's stop), the running step budget and the runtime's armed trip wire, installed by `run_program_then` for the run and restored after; and the thread's worker for long library calls (`off_thread`), kept from the first such call until the thread ends | ADR 0074: the only state of interruption and budgets outside the engines. The wire itself is per runtime (`App` holds it, an `Arc`); `--timeout`'s watchdog thread (`helix-deadline`) is the command line's only, never started embedded |
| `src/limits.rs:750` | `catch_unwind@start` | policy | a library call on the runtime thread's worker (`off_thread`, `Worker::start`): its panic is carried back and resumed on the runtime's thread, as if the call had run there, and the worker lives on for the next | ADR 0074, ADR 0024 |
| `src/limits.rs:1172` | `catch_unwind@helix_jit_poll` | policy | the JIT's poll helper, called from native code: a panic must not unwind across `extern "C"`, so it stops the native code instead | ADR 0074, ADR 0024 |
| `src/python.rs:227` | `GLOBALS` | per-run | the embedded CPython's `__main__` dictionary (`python` feature) | shared by every run in a process, as CPython is. *Step 4, done:* a `python` build runs one embedded app in a process's life (`launch::Refused::PythonOnce`, `RAN`); the `mobile` build has no `python` |
| `src/pg/connect.rs:141` | `libc::setsockopt` | per-run | per socket: keep-alive on one connection | not process state |
| `src/pg/stream.rs:404` | `libc::poll` | per-run | per descriptor | not process state |
| `src/http/wait.rs:140–184` | `use rustix::io`, `rustix::io::ioctl_fionbio`, `rustix::io::fcntl_setfd`, `rustix::io::FdFlags`, `rustix::io::FdFlags::CLOEXEC` | per-run | per socket: an HTTP connection is opened without blocking and then made blocking again, and (on Apple platforms, which cannot ask for it as the socket is made) closed on exec; `Errno` is the connect's answer | ADR 0074: not process state |
| `src/subprocess.rs:221` | `rustix::io::Errno`, `rustix::io::Errno::INTR` | per-run | the answer of a `poll` on one child's pipes | ADR 0074: not process state |<!-- process-state:end -->

**By category**, 209 sites under 156 names in 73 rows: **immutable** 39 sites (15 rows),
**policy** 60 (18; 45 of them the rayon-pool uses), **per-run** 41 (16), **environment** 69
(24). (Counted after merging the JIT's portability work, whose `jit::BACKEND_FAULT`,
`USABLE` and `membarrier` query and `pathshow`'s working-directory read the check named
until they had rows.) Changed in this step: every environment, executable and argument read outside `main.rs`
(through `launch`); `capability::install_from_env` (takes its reader); `bundle::embedded`
(takes the executable); `module::load_source` (takes its directory); `tape::new_run` and
`FILE_LINES` reset by `start`; `ROLE` and `RUNNING` added.

Step 4 added five sites — `launch::RAN`, the runtime thread's own `localnet::HOST`, `tape::RECORD`
and `output::SINK`, and the thread's `catch_unwind` — and folded the tape's three `HELIX_RECORD`
reads into one (`record_path`): 212 sites under 161 names in 77 rows. The rows step 3
marked *Step 4* now say what was done.

**Not enumerated by the script, decided here:**

- *Standard output and error.* `print`, `emit`, `write` and `elog` write to the process's
  streams (`interp/builtins/output.rs`), and so would an embedded app's: on Android, nowhere.
  *Step 4, done:* on an embedded runtime's thread they go to `Config::on_output` (`SINK`), in
  the pieces the command line writes, and so do the app loop's logs (they are `elog`) and a
  `--help` the program answers; an `Exit::Failed` carries the error text as D3 says. Nothing an
  embedded app runs writes to the host's own streams (the capability gate's audit line is
  `Audit` mode's, which an embedded app never has).
- *Detached threads.* A shard of `listen(port, shards)` and `exit_with_supervisor`'s reader
  live as long as the process; neither runs in an embedded runtime (see `RERUN` and
  `ENV_GENERATION` above). *Step 4, done:* `listen` is refused there and `--watch` is the
  command line's, so the runtime's own thread is the only one an embedded app starts, and
  `stop` joins it. *ADR 0074:* with one exception, so that `stop` is not kept waiting by a
  builtin: a matrix product, determinant, inverse or solve above 2²⁸ multiply-adds (`heavy`)
  runs in faer on a worker thread (`helix-blocking`) while the runtime's thread watches the
  trip wire. The worker is the runtime thread's, kept in `HERE` between calls, and ends when
  that thread does. A stop abandons the call: the worker holds only its own inputs (`Send`, no
  Helix value or state), finishes it by itself (its arguments' size, under ADR 0024's caps),
  drops its answer and ends; the next call starts another. `stop` joins the runtime's thread,
  not these. Requests, stream reads and child
  processes are waited on by the runtime's own thread, in slices (`src/http/wait.rs`), and
  `primes` and `lll` look at the wire as they go: none starts a thread.
- *Dependencies' own reads,* outside Helix's code: ureq 3 reads `ALL_PROXY`/`HTTPS_PROXY`/
  `HTTP_PROXY`/`NO_PROXY` while building its default config, and Helix's every agent then sets
  `proxy(None)` (src/http.rs, src/net.rs), so the read decides nothing; rayon reads
  `RAYON_NUM_THREADS` when the global pool starts (the host's pool, as above); mimalloc reads
  `MIMALLOC_*` only in a process that uses it as its allocator (the executable, or a host that
  chose it); polars reads `POLARS_*` and keeps its own pool (`dataframes`, not `mobile`);
  CPython reads `PYTHON*` (`python`, not `mobile`); `std::env::temp_dir` reads `TMPDIR` (the
  commands above). None of them reaches authority, code, or where a session is written.

Step 4 (D3, D4, D6, D7), where the decision above left a choice open:

- **The surface: one module, and the command line hidden.** `pub mod embed` holds exactly what
  the sketch needs, each item documented, and no signature names an internal type:
  - `App` — `start(Config) -> Result<App, StartError>`, `send(&self, Event) -> Result<(),
    Stopped>`, `resend(&self) -> Result<(), Stopped>` (the whole screen again; *Lifecycle*,
    below), `model(&self, Duration) -> Result<String, ModelError>`, `is_running(&self)`,
    `stop(self) -> Exit`, and `Drop`, which stops. `Send` and `Sync` (a test says so).
  - `Config` — the sketch's `program`, `args`, `authority`, `record`, `on_frame`, plus
    `on_output` (where output goes), `restore` (the lifecycle's) and `stack_size` (what
    `HELIX_STACK_MB` is on the command line). Public fields, so the sketch's struct literal
    works; `Config::new(program, on_frame)` fills in the rest (grant nothing, record nothing,
    discard output, the command line's stack), for `Config { record, ..Config::new(…) }`.
    `OnFrame` and `OnOutput` name the two callbacks' boxes.
  - `Program` — `Source { name, text }` (and `Program::source`) or `File(path)`.
  - `Grants` — `none()` (the `Default`), then `read_files`, `write_files`, `network`,
    `processes`, `write_databases`: the command line's `HELIX_ALLOW_*` categories, each a
    builder, private fields, so a grant is always spelled out. They become `Mode::Enforce`.
  - `Event` — `from_json(&str)`, which refuses what is not a JSON object (the loop's own rule
    for a body), and `as_json`.
  - `Stream` (`Out`, `Err`), `Exit` (`Stopped`, `Finished`, `Failed(text)`,
    `Panicked(message)`), and the errors: `StartError` (`Refused`, `Program`, `Panicked`,
    `Thread`), `EventError`, `Stopped`, `ModelError` (`Stopped`, `Timeout`, `NotJson`).

  **`helix::cli` is `#[doc(hidden)]`.** It stays public (the executable is another crate), and
  its module doc, `lib.rs` and `embed`'s docs say a host must never call it, `cli::enter` above
  all: entering makes the process the command line, whose environment is authority and code,
  and `App::start` then refuses (`Refused::CommandLine`). The Risks table's "one module is
  public" is therefore one documented module and one hidden one.

- **The link: `host_link()`, a builtin, and `ui.app` takes it.** `ui.app` asks for the host's
  link the way it asks for a window's: a new builtin, `host_link()`, answers `{link, model}`
  on an embedded runtime's thread — a `localnet::Link` fed by `App`'s channel, given once —
  and `missing` everywhere else, so every program the command line runs takes the path it took
  before. Its requests carry `transport: "host"` (a window's still say `"window"`), so the
  loop's guard skips the session for it as for a window, and answers the host's own route,
  `GET /__host/model`, on the host's link and on nothing else. The subscription is the first
  request `start` queues, so the first frame is the whole screen. `host_link` passes through
  the tape (it is how the app is reached, not what it reads), is in the capability test's
  harmless list (it reaches nothing but the host), has its docs entry, and makes the builtin
  count 174. Alternatives decided against: a host link from `app_window` (it would need the
  window flag set, and an app that never asked for a window would still have to), and a new
  listener method (more surface than one builtin).

- **`stop` is a closed link, and the loop ends at its wait.** Dropping `App`'s sender closes
  the link; once the link holds nothing more, `wait` raises `the host stopped this app`
  (`localnet::HOST_STOPPED`), so events sent before the stop are still handled, and the
  program ends at a wait, never inside `update`. The runtime reads that error, when it asked
  for the stop, as `Exit::Stopped`. Helix has no way to interrupt a running evaluation, so a
  program that never waits again (a script, an `update` that never returns) is joined when it
  ends; that is documented, not worked around. A window's link is unchanged: its closing ends
  the process.

- **Loading is `start`'s, running is the `Exit`'s.** The pipeline every way of running a
  program shares (`run::run_entry`, which `run_file_capture_args` now calls) takes a `ready`
  callback, called once the program is loaded, bound to its arguments, checked, folded and
  compiled, just before the engine runs it. `start` waits for it, or for the pipeline's error
  (`StartError::Program`, as the command line prints it). `Program::Source` loads through a
  store of its own (`module::load_alone`): the one file in memory and the standard library
  compiled in, and no filesystem at all, so not even the host's working directory is read as
  code; a multi-file app is a `Program::File`.

- **Authority (D4), each step-4 row.** `start` installs `Config::authority` through
  `launch::start` before the thread exists. `capability::current()` answers
  `Authority::none()` (enforce, nothing granted) when nothing is installed in any process but
  the command line and the library's unit tests, so no path a host reaches is ever unconfined.
  The ceiling cell holds `Option<Capabilities>`: an embedded runtime installs exactly what its
  program declares, `None` included, after loading and before running
  (`install_ceiling_exactly`), and a second app whose ceiling differs is
  `StartError::Refused`. A refusal's message is the command line's word for word; its hint
  names the host's grant (`Grants::none().read_files()` in `Config::authority`) instead of a
  variable that is not read there. `listen` is refused in the gate, before any grant is read
  (an embedded runtime has no listener, so no shard thread either). `read_int` is an error.
  A `url` dependency is refused while the program loads, before a cache or the network is
  asked; an app ships its dependencies by `path`. A `python` build runs one app in a process's
  life (`Refused::PythonOnce`), since CPython's `__main__` is the process's.

- **Output (D3).** A per-thread sink (`SINK`) on the runtime's thread sends `print`, `emit`,
  `write`, `elog` and a `--help` answer to `Config::on_output`, in the pieces the command line
  writes them, so one stream's pieces concatenated are the command line's stdout or stderr
  (a test compares them). `print` is plain there: only the command line's stdout counts as a
  terminal (`render.rs`).

- **The black box (D6).** The tape's mode and its file come from one function,
  `tape::record_path()`: `HELIX_RECORD` on the command line, `Config::record` (a per-thread
  `RECORD`) on an embedded runtime. The rest of the tape is unchanged, so the session is the
  same format and names its program the same way: the sources' hash (a `Program::Source` and
  the same file on disk hash the same, since names are not hashed), the module count,
  `Config::args` as its command line, the Helix version. A restored start records the restored
  model as the session's `init`, so it replays.

- **Panics.** The runtime thread's body is `catch_unwind`: a panic anywhere on it — a Helix bug,
  or the host's own `on_frame`/`on_output`, which run on it inside the loop — ends the app with
  `Exit::Panicked(message)`, releases the process for the next app, and never unwinds into
  the host (ADR 0024). A panic before the program runs is `StartError::Panicked`. As step 3
  measured, this needs the host's profile to unwind; the API docs, `docs/embedding.md` and this
  ADR say so, and `tests/embed.rs` asserts its own build unwinds. Helix sets no panic hook.

- **Lifecycle, from what the platforms deliver.** Android: an activity is told `onPause` and
  `onStop` when it leaves the screen and `onSaveInstanceState` to keep state in a small
  `Bundle`; a stopped app's process is cached, frozen by the cached-app freezer (Android 11+)
  and killed by the low-memory killer when memory is short, **with no callback**; when the
  person returns, a new process gets the saved `Bundle`. iOS: `sceneDidEnterBackground` (or
  `applicationDidEnterBackground`) with a few seconds to finish, then suspension (no CPU at
  all), then termination without notice; state is restored by the app at the next launch.
  What both need from Helix is therefore two things, and both are in the API: **read the
  model while it runs** (`App::model(timeout)`, answered on the loop between events, as hot
  reload's `/__dev/model` answers, `ModelError::NotJson` for a model JSON cannot carry), and
  **start from it in the next process** (`Config::restore`, adopted over `init` as hot reload
  adopts a kept model: its fields over `init`'s, `init` if the view cannot draw it, logged).
  **Pausing needs nothing:** an idle app sleeps in its wait, and the OS's freeze or suspension
  stops the runtime's thread with the process.

  **The renderer recreated while the app runs: `App::resend`** (added after step 4 landed,
  from rust-mobile's Android shell). Android destroys and recreates an activity — a rotation, a
  theme or configuration change, a return after the system reclaimed its views — while the
  process and the runtime keep running; the new activity's renderer has no tree, and every
  frame after the first was a patch, so the host had to keep its own copy of the screen alive
  across the recreation. `App::resend` asks the loop for the whole screen instead:
  - *How.* A request on the host's link, `GET /__host/screen`, answered by `host_route` like
    `GET /__host/model`, so only on the host's in-process link: over TCP (behind the session)
    and in a window it is the 404 of any unknown path, and a window's page cannot send it at
    all (`localnet::from_page`). It is a new subscription that **replaces** the host's: in the
    round that takes it, the old subscription is sent nothing and the new one the round's
    `first_frame` — so the host gets exactly one frame for that round, never a patch and then
    the whole screen.
  - *The wire: nothing new.* The frame is a new subscriber's first frame, byte for byte (the
    stylesheets with their hashes, the title, the client, the round's `acks`), so a renderer
    builds from it with the code that builds a first frame. A marker (`"resend": true`, a
    compatible top-level field) was decided against: the host knows it asked, and a renderer
    starting over must anyway drop the patches still on their way for the screen it lost, which
    it can do by what it already reads — only a first frame carries `client` (docs/frames.md
    now says so). frames.md's accepted set and its pin are unchanged.
  - *Order and acks.* Each request on the host's link is one round of the loop
    (`accept_poll` yields one connection per round), in the order the host sent it, so the
    screen shows every event sent before the resend, whose frames come first; acks ride on the
    frame of the round that took their event, and in a resend's round on the resend's frame,
    once — none lost, none repeated.
  - *The model and the black box.* It changes no model and draws no new screen (the round's
    tree is the one already drawn, and recorded, after the last change), so **the tape records
    nothing of it**: not an event, not a view, not an entry of its own. A replay is identical
    either way, because nothing a replay compares came from it; a marker entry would be one
    more kind a replay had to skip, for nothing. `tests/embed.rs` records the same session with
    and without resends among its events, requires the two files to be byte-identical, and
    replays the one with them on three engines.
  - *Tests* (`tests/embed.rs`, `tests/cli.rs`): `resend` at once is the SSE path's first frame
    (the fixture's first line); after events, it is the first frame of an app restored from the
    same model, byte for byte; an event's frame and its ack come before the resend sent right
    after it; the patches after a resend apply to it and build the next resend's screen; every
    frame passes the checker as one stream; only first frames carry `client`; `resend` on an
    ended app is `Err(Stopped)` (and after `stop` it does not compile: `stop` takes the `App`);
    `/__host/screen` and `/__host/model` over a `helix run` app's port are 404 (403 without the
    session) and send no frame, on three engines. No process-wide state was added.

  Deferred, each with its reason: telling the app it went to the background
  (`ui.lifecycle(msg)` beside `ui.environment(msg)`, a std.ui and frames.md addition no
  consumer needs yet: a host can stop and restore instead); several apps per process (D3).

- **D7, shown.** `cargo build --lib --no-default-features --features mobile` builds `embed`,
  and `tests/embed.rs` passes in that build and in the default one; CI's `mobile` job runs it
  (`cargo test --profile gate --no-default-features --features mobile --test embed`). The
  stopwatch test counts this process's sockets and child processes (Linux, `/proc`) before the
  app starts and while it runs: no socket is opened and no process started — the app is
  served over the link, and nothing in the embedded path spawns.

- **The exit criterion, proven** by `tests/embed.rs`, which uses only `helix::embed` and runs
  in a process that never entered the command line:
  - `the_stopwatch_sends_through_embed_the_frames_the_sse_path_sends`: the nine events of the
    SSE test, each one's frames awaited as that test awaits them; the stream equals
    `tests/frames/stopwatch.frames.jsonl` byte for byte — the fixture `tests/cli.rs` requires
    the SSE path to send on all three engines — and every frame passes `tests/frames/check.rs`.
  - `an_app_granted_nothing_is_refused_read_text_http_get_and_run_by_name`: the three refusals,
    caught and printed, are the command line's stdout under `HELIX_CAP=enforce` byte for byte;
    uncaught, the `Exit::Failed` text is the command line's error line for line but the hint.
  - `a_session_recorded_through_config_record_replays_with_helix_replay`: the session's start
    entry has the command line's fields; `helix replay examples/apps/stopwatch.helix … --engines`
    (the binary) exits 0 with "this is the program that was recorded", every screen identical,
    and "3 engines agree".
  - And beside them: one app at a time and the authority once; a panic in either callback is an
    `Exit`, and the next app starts; load errors are `start`'s; output is the command line's;
    no listener, no stdin, no fetch; the ceiling refused; a kept model restored.

- **What rust-mobile does on its side** (step 5): link `helix` with `default-features = false,
  features = ["mobile"]`, keep `panic = "unwind"` in the workspace profile it builds its native
  library with, start the app with `App::start` (the app's text as `Program::Source`, the
  grants its manifest declares, `record` where its black box goes), hand `on_frame`'s frames to
  the renderer it already has (the same frames it reads from SSE today), post its events with
  `send`, keep `App::model` in `onSaveInstanceState` and pass it back as `Config::restore`, and
  delete the child process, its port and its token. Its JNI bridge stays in `crates/native`.

## Not doing

- **A C ABI or JNI in Helix.** They need `unsafe`, which Helix forbids; the shell owns them.
- **A renderer in Helix.** The shell draws; Helix decides what the screen is (ADR 0055 D3).
- **Any listener in an embedded runtime** — no TCP port, no hot-reload socket in release.
- **Reading authority from the environment in an embedded runtime.**
- **Several apps in one process** (v1), and **the workspace split** until a consumer needs it.

## Risks

| Risk | Mitigation |
|---|---|
| The library surface grows into a second language API to keep stable | one module, `helix::embed`, is the API; `helix::cli` is public only for the executable, `#[doc(hidden)]`, and documented as never for a host; everything else stays crate-private |
| A host gets the authority default wrong | there is no default but `none`; the CLI's env-driven authority is not reachable from `embed` |
| Process-wide state leaks between runs, or one run's tape reaches another | one app per process; the audit (D5) before step 4 |
| The frame spec drifts from what the page script and the native renderer accept | the checker, the version and the fixture are one source, tested on every PR |
| Android's lifecycle (process death, background limits) needs something the loop cannot give | specified against what the platforms deliver before step 4 lands, not after |

## How it is verified

Each step's exit criterion is a test in Helix's CI, except step 5's numbers, which are
rust-mobile's measurement harness (`spike/measure.sh`) on the same emulator as today's table,
reported back into this ADR.
