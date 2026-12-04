# Changelog

## Unreleased

### Security

- **`parquet` 59.3.2 -> 59.3.3 (RUSTSEC-2026-0595).** parquet-rs wrote Bloom filters as plaintext
  when writing *encrypted* Parquet. Helix is not affected: its `parquet` dependency enables only
  the `snap`, `zstd`, `lz4` and `flate2-zlib-rs` features, never `encryption`, so the affected
  writer is not compiled into any build (v0.16.0 included). Updated anyway, because a fix is
  reachable inside the declared `"59"` range and the audit rule is to fix rather than list.
- **`curve25519-dalek` RUSTSEC-2026-0620 is listed in `.cargo/audit.toml` until 2026-12-06.**
  Its AVX-512 backend can compute a scalar multiplication on an attacker-chosen point wrongly
  (through `ed25519-dalek`, at worst a valid signature reads as invalid). Helix is not affected:
  no build selects that backend, and the binary holds only the `serial` and `avx2` backends. The
  fix, 5.1.0, was published the day the advisory was, inside the tree's 7-day cooldown on new
  crate versions, so it is taken when the cooldown passes rather than hours after release. A host
  building x86-64 with `-C target-cpu=native` on AVX-512 hardware should not until then
  (docs/embedding.md).

### Added

- **The device's environment before the first frame, and the lifecycle, for embedding hosts**
  (ADR 0075). `helix::embed::Config::environment` (an `Environment`, the record
  `ui.environment` gives) is heard by `update` before the app's first view, so an app whose
  `theme:` follows the device starts in the device's theme with no second frame to correct it.
  `ui.lifecycle(msg)` gives `update` "foreground" or "background" once per change, reported by
  the host with `Event::lifecycle(Lifecycle::Background)` (the report `{"environment": {"lifecycle": …}}`;
  any other value is refused); the runtime pauses nothing, so an app lists its timers only while
  shown. `Event::environment(&env)` reports a change. A renderer subscribing over TCP may send
  its environment with the subscription (`GET /events?env=…`). `ui.simulate` takes
  `{environment: …}` at start and both reports among its events; `helix check --lint` counts
  `ui.lifecycle`'s message as sent; `helix doc lifecycle`. Frames are unchanged: an app that
  uses neither sends the same bytes, at the same cost. The browser page and the desktop window
  do not send either report yet (ADR 0075 D8).
- **`helix check --lint` holds the view's messages against `update`** (ADR 0072). "the view
  sends `lpa`, but `update` has no arm for it — `update`'s `_ => m` drops it without a word"
  (with "did you mean `lap`?" when an arm is close), and "`update` handles `clear`, but nothing
  sends it". A message is followed from where it is written — markup's `click="…"`, a props
  record, `ui.every`/`ui.after`/`ui.environment`, and through the bodies of `ui.button`, an
  app's own wrappers or a library's (`rm.button`) to the prop that sends it. Both are notes, with
  a `help:` line, and each is reported only when it is certain: one arm this pass cannot read
  (a guard, a forwarding `_ => more(m, e)`) silences the first, and one message computed at run
  time (from the model, a menu's items in data) silences the second. Silent on every example app
  and corpus app; the two examples that let `_ => m` drop a message on purpose now say so with
  `"noop" => m`.
- **`pair.0`, `1..=10` and `x in xs`** (ADR 0073). A position after `.` is `pair[0]` (`t.1.0` is
  two), `a..=b` is `range(a, b + 1)`, and `x in xs` / `x not in xs` are `xs.contains(x)` /
  `not xs.contains(x)` — an element of an array, a substring of a string, a key of a dict. The
  parser writes each as its old spelling, so the bytecode is the same (a test compares it) and
  every error is the old spelling's: `t.5` on a pair is `t[5]`'s. `in` binds like `<` and does
  not chain; `not x in xs` is refused (it would test `not x`), naming `x not in xs`; inside a
  `let` value `in` still ends the value, so membership there goes in parentheses, and
  `let x = a in b in c` is refused as ambiguous; `..=` is not a `match` pattern, since a range
  pattern matches any number. The item is evaluated before the collection, as written (bound
  first when both sides do work). `a..=b` refuses an end of the largest Int, which has no next
  one, rather than wrap to an empty range: "`a..=b` cannot include the largest Int". `helix describe range`, `in` and `position` document them.
- **Host requests: how an app reaches the device** (ADR 0071). An app gives `ui.app` a
  `requests` function of its model, a list of `ui.request(msg, kind, args?, key?)`: the share
  sheet, the clipboard, a haptic, a link, a local notification, a permission's state, and the
  camera, photos, location, biometrics, sign-in and push kinds reserved for the shells. After
  each round that changed the model the runtime compares the list with the last one by key: a
  new key is sent to the host once, one that goes while in flight is cancelled, one that stays
  is left alone, and an answer for a key not in flight is dropped and said on the error stream.
  The answer is an ordinary event, `{msg, value: {status, …}, key}`, with one status of `ok`,
  `cancelled`, `denied`, `blocked`, `refused`, `unsupported`, `error`, so `update` stays pure
  and a recorded session replays it.
  - **The frame protocol, revision 1.1** (docs/frames.md, "Requests"): a frame carries
    `requests: {add: [{key, kind, args}], cancel: [key]}` only when one of the lists is not
    empty, so every frame of an app without requests, and the published fixture, are the same
    bytes as before; a frame's `v` stays `1`. The answer is the event body `{request, result}`.
  - **Every kind is a capability** (D4): ten new device families — `camera`, `photos`,
    `location`, `notifications`, `clipboard`, `contacts`, `biometric`, `sign_in`, `share`,
    `haptics` — granted by `camera = "on"` in `[capabilities]`, `HELIX_ALLOW_CAMERA=on` (one
    variable per family) under `HELIX_CAP`, or `Grants::none().camera()` in a host. A request
    outside them is answered `refused` by the runtime and never reaches the host — held where
    frames leave the runtime, not only in std.ui, so an app that takes the host's link itself
    and writes its own frames cannot reach a family it was not granted either. `helix
    effects` lists the kinds each function requests (by a `ui.request` with a literal kind), and
    `helix build --app` grants their families and writes the declarations that exist: the macOS
    entitlement and usage string for the camera, photos, location and contacts, and the Flatpak
    bus names for notifications and location. The usage strings are the app's own:
    `[capabilities.purpose]` in `helix.toml` (`camera = "To photograph a receipt"`), which
    `helix effects --json` also gives a mobile packager; `helix build --app` refuses an app that
    requests one of those families without its purpose. Under a declared ceiling, `helix check`
    warns, at its line, of a `ui.request` whose kind's family the ceiling does not grant, and
    `helix check --lint`'s message lint (ADR 0072) counts a request's message as sent: a
    misspelt one is "sent, not handled", and its result's arm is never "handled, not sent".
  - **No request is left waiting.** One whose every page closed before answering is answered
    `{status: "error"}` (never sent again by itself); with several tabs it waits while one that
    took it is open. An answer in a round whose view fails is given again, once, in the next.
  - **Survival** (D3): `Config::requests_in_flight` gives a restarted host's app the keys it
    sent before the process ended; they are not sent again, and their results arrive as the
    ordinary event. `Event::result(key, json)` is a host's answer.
  - **Small and private** (D6): arguments are at most 16,384 characters of JSON and answers at
    most 65,536, or the app gets an `error`. A secret kind's answer (`sign_in.browser`) is
    recorded without its value; `helix replay … --fixtures answers.json` replays it.
  - **A fake host for tests** (D7): `ui.simulate(spec, events, {requests, grants, in_flight})`
    runs the loop on every engine and answers what was sent, cancelled, dropped and still in
    flight. `examples/apps/share.helix` is the smallest app that uses it.
  - **The page script answers what a browser can** (D8): `share`, `clipboard.read`,
    `clipboard.write`, `haptic` (where `navigator.vibrate` exists), `open_url`, `notify.local`,
    `notify.cancel`, `location.current` (geolocation) and `permission.status`, acted on as the
    frame arrives so a click's user activation still holds; every other kind is `unsupported`.
  - An app without `requests` runs the loop it ran before, unchanged (an app with them runs
    `serve_asking`); its only new instruction reads one field per event. Measured interleaved
    against the base, the stopwatch and the clock take 0.1 to 2% FEWER instructions — the
    binary's layout, not this change — and send the same frame bytes (bench/embed/RESULTS.md 9.7).
- **`App::resend`: the whole screen again, for a renderer recreated while the app runs**
  (ADR 0069 step 4, "Lifecycle"). When Android recreates an activity (a rotation, a theme
  change, a return after the system reclaimed its views) the process and the app go on, but the
  new renderer has no tree and every frame after the first is a patch. `app.resend()` makes the
  app send, through `on_frame`, exactly the first frame a new subscriber gets for the screen as
  it now is — the stylesheets with their hashes, the title and the client included — so the host
  keeps no copy of the screen. It is handled after every event sent before it, loses and repeats
  no acknowledgement, changes no model and records nothing in a session, so a replay is the same.
  Nothing new on the wire: only a first frame carries `client`, which is how a renderer starting
  over finds its frame. It is the host's alone: `GET /__host/screen`, answered only on the host's
  in-process link, and a 404 over any port.

### Fixed

- **A change of theme alone now reaches the page.** A round that changed only what the app's
  `theme` returns (an app following the device's appearance through `ui.environment`, whose
  elements do not depend on it) sent no frame, so the page kept its old theme until something
  else changed. On a phone, a light device kept a dark app dark. Such a round now sends a frame
  with no operations and the new theme, to a browser and to an embedding host alike.

### Performance

The embedded path, measured with `bench/embed` (callgrind instructions; bench/embed/RESULTS.md
section 9 has every before/after). Nothing a program computes or a renderer receives changes:
the frames are the same bytes.

- **A view tree is read once per round, not three times.** `view_diff` and `view_classes` read a
  tree into nodes through a cache of the last two trees, keyed by the tree's identity and holding
  it weakly. A gallery tab switch takes 40% fewer instructions (59.4 M -> 35.3 M) and 32% less time;
  the stopwatch's events 22-25% fewer instructions.
- **std.ui's default design is a literal**, generated by `scripts/default-design.helix` and held
  by a test to `design({seed: "#4f46e5", material: "hybrid"})` computed afresh on all three
  engines. An app without a design of its own starts in 14% fewer instructions (stopwatch: 250 M -> 216 M).
- **An idle embedded app does not wake.** Over the host's link the loop sleeps until its next
  timer, or until the host does something, instead of waking once a second; an idle stopwatch's
  runtime thread goes from 30 wake-ups in 30 s to none. Sockets and windows are unchanged.
- **The standard library is not parsed again on every start** (ADR 0070). The parse of each
  compiled-in std module is made ahead of time and compiled in as an image (`src/stdimage/`),
  read back instead of lexing and parsing when the text to parse is byte for byte the
  compiled-in text — wherever it was found — and held to `encode(parse(text))` by a test, so a
  std or parser change that alters the tree fails the gate until the images are made again
  (`UPDATE_STD_IMAGE=1 cargo test --lib stdimage`); an edited std file is parsed at once in the
  meantime. Nothing after the parse is cached: the check, the fold and the compile depend on the
  app. A small app starts in 28% fewer instructions (stopwatch 217 M -> 156 M, clock 212 M ->
  151 M; the gallery 12% fewer) and a fresh process reaches its first frame ~30% sooner (stopwatch
  43.5 -> 30.3 ms here). Programs, errors and frames are byte-identical.
- **One copy of std's text in the binary, not two.** `EMBEDDED` was a `const`, copied at each use;
  as a `static` it saves 300 KB, which pays for the image: a stripped `helix` and a phone host are
  each ~45 KB smaller than before both changes.

## v0.16.0 — 2026-11-29

### Added

- **`helix::embed`: a Helix app inside a native shell, with no child process and no port**
  (ADR 0069 step 4). A host links the library and runs one app in its own process:
  `App::start(Config { program, args, authority, record, restore, on_frame, on_output,
  stack_size })`, `send(Event)`, `model()`, `stop()` (and `Drop`). The program runs on a thread
  of its own with the command line's stack; only strings cross — frames out, the same bytes a
  browser gets over SSE for the same events, and events in. `ui.app` takes the host's link by
  itself (the new `host_link()` builtin), so it opens no port. Authority is exactly the host's
  `Grants`, `none()` by default, installed before the program runs and never read from the
  environment; a refusal is the command line's, with a hint naming the grant. An embedded app
  has no listener (`listen` is refused), no standard input (`read_int` is an error), fetches no
  `url` dependency, and runs under one ceiling per process. Its output goes to the host
  (`on_output`), never to the host's streams. `Config::record` records a session that
  `helix replay` replays on every engine. A program that does not load is `start`'s error; one
  that fails, or a panic in the runtime's thread (the host's callbacks included), ends with an
  `Exit` the host reads, provided the host builds with `panic = "unwind"`. `App::model` and
  `Config::restore` keep an app across the OS ending its process. It builds and is tested in
  the phone build (`--no-default-features --features mobile`, CI's `mobile` job).
  `helix::cli` is now hidden from the documentation, and a host must never call it.
  `docs/embedding.md` is the guide.

### Changed

- **Helix is a library, and the `helix` executable a client of it** (ADR 0069 step 2). The
  language, the runtime, std.ui and the backends are the crate's library target; `src/main.rs`
  keeps the process (allocator, panic hook, SIGPIPE, thread pool) and the command line, and the
  commands are `helix::cli`, the only public module and not a stable API. Nothing a program or
  a command does changed; the unit tests run through `cargo test --lib`, and the stripped binary
  is within 0.1% of its size before (docs/adr/0069-an-embeddable-runtime.md, "As implemented").

- **The JIT runs on every released platform, not only x86-64 Linux.** On an Apple Silicon or
  Intel Mac, on arm64 Linux and on Windows, numeric `map`/`filter`/`reduce`/`scan` kernels and
  tail-recursive numeric functions ran in the bytecode loop — the same answers, many times
  slower — and nothing said so: `has_feature("jit")` answered `true` there, and `helix
  jit-explain` listed every site as "not built". They now compile to native code on every
  target Helix ships for (the static musl build of x86-64 Linux included). The reason they did
  not was the calling convention: the VM calls generated code as an `extern "C"` function, and
  the code was generated with the System V convention whatever the target, which is only the
  same thing on x86-64 Linux. It is now generated with each target's own C convention, and
  Helix declines if Cranelift's choice ever differs from the one that target's `extern "C"`
  means. Any other target (arm64 Windows, RISC-V, the BSDs) still runs the VM, and
  `has_feature("jit")` is `false` there. Where the operating system forbids generated code — a
  macOS app signed with the hardened runtime, which is what a notarized app built with `helix
  build --app` is; SELinux `execmem`; an arm64 Linux sandbox without the `membarrier` system
  call — Helix generates none and runs the VM, and asks for no exemption. `helix jit-explain`
  names which of these applies (`"engine": "unavailable"` with an `unavailable_reason`, and
  `"target"`), `jit_available` in its JSON is now true only when native code can be generated,
  and a program whose every site was refused for its shape reads DECLINED rather than "no
  codegen". Three hardening changes ride along, on Linux too: a compiled function with a frame
  larger than a page probes the stack on the way down, the rounding functions a pre-2008
  x86-64 CPU needs are supplied by Helix instead of looked up in the process (the lookup fails
  in a static binary, and the JIT library panics), and a refusal of executable memory is
  remembered for the process instead of recompiling on every run. CI's new `jit-platforms` job
  runs on each of those targets and fails on any where native code is not generated. The phone
  build (`--features mobile`) has no JIT, as before: the feature is not in that profile, and
  Android is not a target the JIT generates code for. Its dependency tree and every crate's
  features are what they were: the one addition the JIT needs from rustix (`thread`) comes
  with the `jit` feature.

### Fixed

- **The Python bridge refused the frames its own build makes.** `--features python` is a build
  with both DataFrame engines, where the native one answers, and the bridge handed Python only a
  polars frame: `examples/python/dataframe.helix` stopped at its first hand-off with "the Python
  bridge requires the Polars DataFrame backend". A frame of either engine now crosses exactly —
  `Int`/`Float`/`Bool`/`String` and an all-missing column become polars `Int64`/`Float64`/
  `Boolean`/`String`/`Null` with the same values and nulls (NaN stays a value, -0.0 its sign) —
  and `to_dataframe` brings a Python frame back onto the engine the run uses, not always polars.
  A Python column no Helix frame can hold exactly (`Date`, `UInt64`, …) is an error naming the
  column and the cast that fixes it; narrower integers and `Float32` widen, losing nothing.
  The python build no longer changes engine to make this work (ADR 0033, Stage 4 correction).
  CI's python job builds and runs now, where it only type-checked: the python tests with
  `polars`, its runtime and `numpy` installed from `ci/python-requirements.txt`, every wheel at
  an exact version and sha256 with no dependency resolution (a missing package fails rather than
  skips), and the example itself.
- **A numeric helper called with an Int fell off the JIT.** `fn f(x) = x * x * 0.5 + x` read
  its parameter as a Float (the `0.5` says so) and got only that specialization, so
  `range(n).reduce(0.0, (acc, i) => acc + f(i))` — an Int counter — was never offered to the
  JIT: 0 kernel sites, 0.85–1.0 s at n = 5M against 0.02 s for a Float argument (8.64 G
  instructions against 0.15 G under callgrind; `range(n).map(f)` 8.46 G → 0.33 G). Promoting
  the Int at the call would be wrong — the walker multiplies `x * x` as a wrapping Int and
  promotes only at the `0.5` — so an unannotated helper now also gets its all-Int reading, the
  one `fn f(x: Int)` always had, and a call takes the reading whose kinds equal its arguments'.
  `helix jit-explain` lists each function's readings (`f   mixed: (Float) -> Float, (Int) ->
  Float`; `mixed_readings` in `--json`), which is what says why a call did not compile.
  `tests/corpus/j17_int_arg_float_helper.helix` pins the three engines on overflow, rounding
  above 2^53, inf/NaN and a raising callee.

- **On Windows, every error named its file as `\\?\C:\…`.** The loader keeps each module under
  its canonical path, which is how two spellings of one file stay one module, and on Windows
  `std::fs::canonicalize` answers in the verbatim form: `--> \\?\D:\proj\app.helix:1:5`, which
  is not what anyone types or what Explorer shows. A path is now shown without the prefix
  wherever that names exactly the same file (`\\?\C:\…` as `C:\…`, `\\?\UNC\server\share\…` as
  `\\server\share\…`) and verbatim where it would not (260 UTF-16 units or more, a component
  Win32 would rewrite, a device name such as `NUL`): in the `-->` line of every error, `helix
  check --json`'s `file`, the loader's and the package manager's messages, `helix jit-explain`
  and lint notes, which also show a module relative to the working directory on Windows now,
  as they always did elsewhere. `source_path` answers in the same form, so a path built onto
  its answer with `/` works there (a verbatim path takes `/` literally). The canonical path is
  still what every comparison uses: module identity, de-duplication, confinement. Nothing
  changes on Linux or macOS. `src/pathshow.rs` has the rule and a test for each form, run on
  every platform; CI's Windows leg runs them and a CLI test of each place a path is shown.

## v0.15.0 — 2026-11-29

### Added

- **A stylesheet rides with its hash.** Frames carry `css_hash` with `css` and `util_hash` with
  `util` (SHA-256), a new top-level field, compatible within version 1 of the frame protocol; the
  page's `<style>` elements carry the hash of the sheet they hold, and the page script replaces
  a sheet only when the hash differs, so a reconnect or an unchanged restyle no longer makes it
  compare or re-read 70 KB of CSS. A native renderer can skip re-parsing the same way. The sheet
  is still SENT on every first frame: what a renderer needs never depends on what it says it
  kept (docs/frames.md, "Stylesheets").
- **The runtime hooks are public API, versioned with the frames.** The attributes the page
  script gives behaviour to — events, gestures, motion, focus, dialogs, scrolling — are listed in
  docs/frames.md ("Runtime hooks") and `helix describe hooks`, and are part of the frame
  protocol's version: one may be added within a version, none changed or removed without a new
  one, and a test holds the page script to exactly that list. The page script no longer finds
  anything by std.ui's class names: a menu kept on screen is `data-onscreen` (was
  `.context-menu`), a tree's row and its open/close control are `data-tree-select` and
  `data-tree-toggle` (were `.tree-row` and `.tree-twisty:not(.none)`), and a chart's bands are a
  `data-roving` group (were `.band`) — so the same behaviour works on any markup, and std.ui's
  components set the attributes. Each of those four has a prop (`onscreen`, `roving`,
  `tree_select`, `tree_toggle`; in markup `onscreen`, `tree-select`…), and every hook and every
  attribute the page sets on itself is reserved: a view's `data:` cannot set one.
- **The frame protocol is specified and versioned** (ADR 0069 D1, step 1): `docs/frames.md`
  states what an app's runtime sends a renderer and what it sends back — every top-level field
  of a frame and when it appears, the six patch operations and exactly how their paths and
  indices resolve, the node wire, the attributes a renderer reads, the events and their `seq`
  acknowledgements, and the requests over TCP and over the in-process link — precisely enough
  to write a renderer from. Every frame now carries `"v": 1`. Within a version a new top-level
  field may appear and is ignored by a consumer that does not know it; a new operation or a
  changed or removed field is a new version. The page script checks both: before, a frame with
  an operation it did not know was applied without it, silently, leaving a screen that was
  neither the old one nor the app's; now such a frame, or one of a version it does not read, is
  not applied at all — the page logs it by name, stops applying frames and sending events, and
  marks itself `data-stopped`. A conformance checker (`tests/frames/check.rs`, the accepted set
  as one source, its digest pinned per version) drives the stopwatch, the component gallery and
  the file manager over their real wire on all three engines and checks every frame: fields,
  operations, node shape, every path applied to a mirror of the tree, and that tree equal to
  the app's screen after every event; the three engines' streams must be byte-identical. The
  stopwatch's frames are published as `tests/frames/stopwatch.frames.jsonl` for native
  renderers' tests (rewritten with `UPDATE_FRAMES=1`).
- **`smooth:`, the smooth corner on any radius** (ADR 0060): `smooth:rounded-[20px]`,
  `smooth:rounded-xl`, `smooth:rounded-tl-card`. It writes `corner-shape: superellipse(1.5)` —
  a curve that eases in from the edge, as Apple's continuous corners do — with the radius scaled
  by 1.35 where the browser has `corner-shape`, so the corner is as deep as the circle it
  replaces; elsewhere it is that circle. A capsule (`rounded-full`, a control's token) stays one
  and `rounded-none` has no corner, so `smooth:` on those, on anything that is not a radius, or
  on an arbitrary value that is not one plain length (`[50%]`, `[calc(…)]`, `[var(--x)]`)
  produces nothing.
- **`export NAME = value` is documented as how a module exports a constant** (a stylesheet, a
  size table), and pinned by a test: it imports as a function does, by name
  (`import lib.theme.{STYLE}`) or through an alias (`th.STYLE`); an exported function may use
  the module's private constants; a private one is refused at the import, naming the module.
  `helix describe export` (and `helix search export`) now answer: there was no entry.
- **A parameter that hides a function is named.** `fn menu(label, icon = missing) = … icon(label)`,
  in a file that defines (or imports by name) `fn icon`, failed with "`icon` is a Missing, not a
  function" and the generic hint. The hint now says "`icon` here is the parameter `icon` of `menu`,
  which hides the function `icon` (line 1) …" — identically on all three engines, and from
  `helix check` when the checker or the fold meets it — and only when that is what happened.
  `helix check --lint` notes such a call before anything runs (a note, never a failure).
- **`helix check --lint` names a props key the renderer ignores.** `ui.el("button", {aira: …,
  onclick: "close", className: "b", href: "/"}, [])` rendered without a word. Each literal key in
  `ui.el(tag, {…}, kids)`, `ui.with_props(node, {…})` or a `{tag, props, children}` record that a
  node does not read gets a note with markup's own correction: `did you mean \`aria\`?`, the
  `click: "save"` a handler name stands for, `class`, `attrs: {for: …}`. A record built at run
  time, or a spread's fields, is not judged. What a node reads is now ONE list in `src/view.rs`
  (`NODE_PROPS`); markup's attribute names are derived from it instead of being a second copy.
- **`bash scripts/gate.sh --quick < /dev/null`**: clippy, the unit tests, `helix check`/`fmt
  --check` on the changed `.helix` files and the CLI tests a table in the script relates to the
  changed files (by words in their names), in minutes. It prints that it is NOT the merge bar.
  The old `GATE_QUICK=1` loop it replaces ran `cargo test --lib`, and the crate's library target
  is empty, so it ran no unit test at all.
- **A library is a dependency, documented as THE way to use one.** `[dependencies] rm = { path =
  "../rm" }` (or a GitHub tag archive as a `url`, pinned by its `sha256`) and `helix sync`, then
  `import rm`, `import rm.widgets.button.{button}` and `<rm.Button>` resolve from any file with
  no `HELIX_PATH` (AGENTS.md "Packaging", README, `helix describe import`). An end-to-end test
  covers a path dependency's own module, a nested module, a constant and its components in
  markup on all three engines and `helix check`.
- **`ui.app({stylesheet: "full" | "tokens" | "none"})`: a design system brings its own look.**
  std.ui always put its whole sheet on the page — tokens, reset, page look and every component —
  so a design system built on Helix had to fight it. `"tokens"` keeps only std.ui's custom
  properties (the design's colours, radii, paddings, shadows, type, fonts, springs, and
  `color-scheme`); `"none"` keeps only what the page's script needs to work: the springs and
  their transition values, the gesture rules (`touch-action`, no text selection while a drag
  holds, the dragged node above its siblings with no transition), the layer a shared-element
  morph draws its old node in, and reduced motion cutting every transition. The default,
  `"full"`, is the same bytes as before (the sheet is now written in pieces and joined in the old
  order), so every recorded screen still matches. In every mode the layer order, the utility
  generator and the app's unlayered `style` are unchanged, and a token utility still reads its
  token (`bg-accent` is `var(--accent)`): under `"none"` the running app names, once and after
  its link, each token a page's utilities read that no stylesheet on it defines. An unknown
  value is refused at `ui.app`, naming the three, before a port opens. Measured: a small app's
  stylesheet is 69,981 bytes full, 20,891 with tokens, 6,064 with none (first page 134,468 /
  85,378 / 70,551); the gallery's 72,416 / 23,326 / 8,499 (first page 247,034 / 197,944 /
  183,117).
- **A replay tells a changed stylesheet from a changed screen.** A recorded screen was one hash
  of its tree, theme and stylesheet, so any CSS change — a Helix upgrade's std.ui, a design
  system's new tokens — made every screen of every session "differ". Each screen now also
  records `tree` (the HTML and its theme: the screen's identity) and `style` (the stylesheet)
  apart, beside the old `screen` hash, which older Helix versions compare — so a session recorded
  now still replays on them. A replay says "12 of 12 screens identical; the stylesheet changed"
  and names it in its error; the corpus gate prints such a session as `STYLE` and counts it apart;
  the viewer marks its screens "drawn with another stylesheet"; `--accept` takes it in one step,
  rewriting only the hashes. It still fails by default: a restyle is a visible change, and a gate
  that let it through would ship one nobody looked at. Sessions recorded before (only `screen`)
  are compared exactly as they were, and an accept records the split from then on.
- **`ui.environment(msg)`: the window's environment as app input.** In `subscriptions`, it sends
  `{safe_area: {top, right, bottom, left}, corner_radius, theme, reduced_motion,
  reduced_transparency, contrast, pointer, width, height}` once when the model starts listening
  and again on every change, never twice for the same record. The page measures it (media
  queries, the window's size, an `env(safe-area-inset-*)` probe; `corner_radius` is `missing` in
  a browser); a native host sends the same record as the event body `{"environment": {…}}`. Only
  those nine fields reach `update`, each of its kind (anything else in a report is dropped, a
  wrong kind is `missing`), and they arrive as an ordinary event, so the black box records and
  replays them exactly.
- **`data:` is a prop, like `aria:`.** `data: {variant: "primary", size: "sm"}` is
  `data-variant="primary" data-size="sm"` (`_` becomes `-`; a number or Bool is its text;
  `missing` leaves it out). The runtime's own hooks are `data-*` attributes too, so a name that is
  one of them (`data-click`, `data-key`, `data-drag`, `data-modal`, `data-theme`, …) is refused
  with what sets it, and any name that is not lower-case letters, digits and `-` starting with a
  letter is refused: a variant taken from data can never become an event wire. Markup's
  `data-variant="…"` is now the same `data` prop, checked by the same rule when the program is
  parsed (before, it was an HTML attribute, and `data-click="…"` in markup made a click wire).
  ARIA states (`aria-checked`, `aria-selected`, `aria-current`, `aria-pressed`) already worked
  through `aria:` and are now documented and pinned.
- **`ui.spring(response, damping)`**: a design system's spring — a response in seconds
  (SwiftUI's) and a damping ratio — as `{easing, ms, duration}`, the CSS
  `transition-timing-function` sampled into `linear(…)` by the same code as the design's own
  springs (`spring_ratio_curve`), and the duration it implies. The same text on all three
  engines. `ui.spring(prop, stiffness, damping)` is unchanged.
- **The cascade is documented** (`helix describe styling`, and AGENTS.md's app section): the two
  layers and their order, where the app's `style` lands (unlayered, after std.ui's), how
  utilities are ordered, which token names utilities read, and how a library ships its CSS — one
  string the app passes as `style:`, its component rules inside `@layer hx-components` so the
  utilities still beat them. `helix describe environment` documents `ui.environment`, its
  message shape for a native host and its privacy property.
- **The mobile shell's replay corpus is tested here** (ADR 0069 D6). Sessions recorded on
  Android by areeb-h/rust-mobile, with the apps they came from, are in `tests/ui/rust-mobile/`
  and replay on all three engines in `a_mobile_shells_replay_corpus_still_replays`. That
  repository gates its changes on them, so a Helix change that would break them fails here
  first. They also pin that sessions recorded by Helix b3f898d keep replaying: with that
  compatibility path removed, the test fails at the first `file_exists` call.
- **`for` loops, and `+=` (ADR 0066, phase 1).** `for x in xs { total += x }` now runs, and
  means what it looks like — without anything in the language becoming mutable. A loop is
  notation the parser turns into the `reduce` it stands for, so the checker, the three
  engines and the JIT see a fold and agree about it as they already did.
  - **What survives the loop.** A name the body assigns that was bound BEFORE the loop (an
    earlier line of the `do` block, a parameter, a name an enclosing loop carries) is carried
    from one iteration to the next and holds the last value afterwards. A name first bound
    inside the body, and the loop's own variable, belong to one iteration; reading one after
    the loop is the unknown-name error, with a hint that says why and what to do.
  - **Forms.** `for x in xs`, `for (k, v) in d.items()`, `for [a, b, ...rest] in rows`, over
    anything `reduce` takes: an array, `range(n)`, `0..n`. Loops nest. A loop is a statement —
    a line of a `do` block or of another loop, or a top-level statement, where the names it
    carries must be `mut` — and has no value.
  - **`name += value`**, and `-=`, `*=`, `/=`, is `name = name + value` wherever a binding to
    an existing name is allowed; on a name that is not bound it is refused.
  - **What it does not do, each refused by name with the alternative:** `break` and `continue`
    (cut the sequence first: `xs.take_while(p)`, `xs.filter(p)`), a loop used as a value
    (`xs.map(…)`), an assignment inside `if` (`total = if c then total + x else total`). `while`
    keeps its hint. A loop over something that is not a sequence says so as a loop — "`for`
    needs something to iterate — an Array, a `range(…)`, `d.items()` — and this is an Int" —
    from `helix check` and at run time alike, and `for x in xs:`, `for (i = 0; …)`,
    `for (i in 1:3)` and `foreach` each get the loop's own spelling in their hint.
  - **`for` is still a name** everywhere a loop cannot start (it is an HTML attribute in markup),
    so no program that ran changes meaning. `helix fmt` lays a loop body out as a block's;
    `helix describe for` and `helix search loop` answer; `helix emit rust` refuses a loop in a
    rule by name. See `examples/language/loops.helix`.
- **The agent benchmark** (ADR 0068 Part 0): `scripts/agentbench.py` and eight tasks in
  `bench/agents/tasks/` — a CSV report, a command-line tool, JSON, a regression, two stateful
  modules, a reported bug to fix, and tests that must catch broken implementations. An agent
  gets only `helix` and `AGENTS.md`; a recording wrapper logs every call it makes, and a hidden
  check runs its program on inputs it never saw, on all three engines. CI runs `--selftest`
  (every check passes its reference solution and fails a broken one and the untouched files);
  `.github/workflows/agentbench.yml` runs a real agent weekly when the repository has a key.
  The agent's `helix` runs with the network and processes denied and none of its credentials.
- **A `mobile` build profile**: `cargo build --release --no-default-features --features mobile`
  is what a std.ui app needs on a phone — `http`, `mimalloc`, `native-df` and `regex` — and
  leaves out the JIT (iOS forbids it; Android's W^X policy is unverified), polars, the genomics
  readers and the database drivers. `appliance` is unchanged and still cannot run a UI app
  (`std.ui` calls `re_match`); builds that used `appliance,regex` for this can name `mobile`.
  A new CI job replays five example apps' sessions (all but the file manager's) on every
  engine of the phone build and the default build and requires identical screens, serves the
  stopwatch, checks that `HELIX_CAP=enforce` refuses network and process authority the same
  way in both (`scripts/mobilediff.sh`), and cross-builds for `aarch64-linux-android` (API 28)
  at the `release` profile, failing over a stripped size budget of 12.7 MB — the first
  measured aarch64 build, 11.5 MB stripped and 5.3 MB gzipped, plus 10% (docs/binary-size.md). `has_feature("mobile")` answers for it.
- **The black box tapes the whole program, and `helix replay` gates a corpus** (ADR 0063 D2).
  A recording starts with the program, not with `ui.app`: what `main` reads before the app
  starts is the `start` entry's `effects`, answered on a replay (before, a top-level read ran
  for real during a replay). Write methods (`write_to`, a database `execute`) are taped like
  builtins, so a replay writes nothing. Every taped call is fingerprinted with its arguments,
  so a replay that reads another file or URL stops at that call and names it. The `start`
  entry records which program ran (a hash of every module in load order, its arguments and
  Helix's version), and a replay runs with the recorded command line unless `-- args` says
  otherwise. `helix replay app.helix <folder>` replays every session in it (`*.jsonl`, at any
  depth) as a corpus, each in its own process, and fails if any screen differs: real sessions
  become regression tests with no test code. `--view` writes a self-contained viewer of every
  screen as replayed, what led to it and whether it matched; `--accept` takes an intended
  change by rewriting only the screens, refusing when the app now reads something else.
  Replaying costs an app no permission: the viewer, the recording and an accepted session are
  written by the runtime where the person running Helix said, so `helix build --app` infers no
  file-system permission for them.
- **Hints for common guesses.** `read_file`/`read_lines` point at `read_text(path)`,
  `write_text`/`write_file` at `s.write_to(path)`, an Array's `push`/`append` at
  `xs.concat([x])`, and `dict(pairs)` at `pairs.to_dict()`; a method name that is an
  unambiguous prefix of one in the receiver's own table is suggested (`df.col` → `column`).

### Fixed

- **An app's last frame could stay half-delivered.** A frame larger than its reader's socket
  buffers was written as far as the kernel took it and the rest kept for the next frame — and
  the loop's `wait` never woke for it, so an app with nothing new to say left the page short of
  its screen indefinitely. `listener.wait` now also watches each streaming connection that has
  a backlog for room to write (and only then: never for reading, so a closed subscriber cannot
  make the loop spin) and writes it before returning; `std.ui` hands it its subscriptions. A
  reader is now judged too slow by what was already waiting for it when the next frame comes
  (more than 4 MiB), not by that backlog with the new frame in it — which had dropped a reader
  keeping up whenever one frame was larger than 4 MiB and the buffers, in a reconnect loop. A
  dropped subscriber's socket is closed and its backlog released at once; it reconnects and is
  sent the whole screen. (A connection that failed mid-write also released its backlog from the
  shard's budget twice.)
- **A theme other than `"light"` or `"dark"` reached the page as it was** — into every frame,
  and unescaped into the page's `<html data-theme="…">`, where a string from the model could
  close the attribute; a `theme` that raised was silently `"light"`. Now anything else an app's
  `theme` gives, or a `theme` that raises, is refused like a failing view: the round's events
  are undone, the error names `theme` and what it returned, and no frame is sent; at startup
  the app does not start. The page script refuses such a frame too.
- **An element could carry one attribute name twice** — a `class` prop and `attrs.class`, an
  `id` both ways, `aria: {label}` and `attrs["aria-label"]` — and which one showed depended on
  the renderer (an HTML parser keeps the first, `setAttribute` the last) while the diff compared
  only the first. Attribute names are now unique, compared without case: `class` and `style`
  given both ways are joined into one (the prop's first), and any other name given twice is an
  error in the view. The frame checker refuses a duplicate.
- **A page that subscribed in the same round as an event was never told it was answered.** The
  round's `acks` went only to the subscribers already there; a reconnecting page or a second tab
  could wait forever for the acknowledgement of an edit. A first frame now carries its round's
  `acks` too.
- **std.ui: the rows of a list inside a card were rounder than the list.** A card's nested
  surface was `max(4, card − padding)` — 8 px in the default design — while the rows of a list
  there were rounded against a card-radius list (18 px), so the corners nested inside out.
  `ui.geometry()` now gives a card's nested surface at least a control's radius plus a list's
  inset (never more than the card's: 14 px by default) and adds `row_in_card`, its rows' radius,
  which a list inside a card uses (`--r-row-in-card`). Surfaces nested in a card (its lists,
  tables, insets, board columns, stacks, carousels) are rounder by that much. ADR 0056 amended.
- **std.ui: icons that were characters.** The dialog's close button was a "✕", the caret of a
  menu's or popover's button a "▾", and the gallery's copy and more buttons ("⧉", "⋯") and the
  file manager's command-palette button ("⌘") were text, drawn by whatever font the platform
  has (a different shape on each, or a missing-glyph box). They are the icon set's `close`,
  `chevron_down`, `copy`, `more_h` and `command`.
- **std.ui: four icons had square corners.** `copy`, `grid`, `archive` and `lock` were drawn as
  square-cornered boxes in an icon set whose boxes are rounded; they are redrawn with rounded
  corners.
- **std.ui: controls on a touch screen were 38 px tall.** Where the pointer is coarse, controls
  are now at least 44 px tall (WCAG 2.5.5 and both platforms' guidance), in the dark as in the
  light — the rule names the dark mode's selector, which a rule on `:root` alone loses to — and
  in a `ui.scoped` design; a capsule's resting radius grows with the height, so it stays one.
- **std.ui: a swipe row's actions showed as a coloured fringe** at the edge of the closed row,
  through its anti-aliased corner. They are transparent until the row is open, dragged, focused
  on one of them, or springing back (opacity, so Tab still reaches them).
- **std.ui: a select's arrow was a filled triangle**, the one menu that did not carry the stroked
  chevron the others do. It is now two strokes meeting in a V, centred on the field.
- **std.ui: board cards were darker than their columns in the dark**, where a raised surface is a
  lighter one. A board card is now `--surface-3` on its `--surface-2` column in the dark.
- **Utility classes: `rounded-card` and the other geometry radii lacked the components' corner
  shape.** They now carry it as std.ui's own components do — the design's `--corner` (a
  control's `--corner-ctl`) with the radius scaled by its `--smooth` — so `rounded-card` has
  the corners of a `ui.card` whatever the design's corners are; per-side and per-corner forms set
  the matching `corner-*-shape`. A design that sets neither (the default) has round corners, as
  before. Tailwind's own sizes are unchanged. The gallery's check compares against a real card.
- **A module a dependency does not have names the dependency.** `import rm.widgets.nope` with
  `rm` in `[dependencies]` said "expected `rm/widgets/nope.helix` beside this file or under the
  project root" — a directory it was never looked for in. It now says "`rm` is the dependency
  declared in `<root>/helix.toml`, whose source is `<dir>`, and it has no `widgets/nope.helix`".
  An import whose first name is nothing nearby adds that a library is a dependency, and how to
  declare one.
- **Markup calls a library's capitalised components.** `<rm.Card>` with a module that defines
  `fn Card` failed ("`card` is not exported by module `rm`"): the parser snake-cased every
  qualified tag. On an imported module a tag now keeps its spelling and the loader calls `Card`
  when the module exports it, else `card`, so a library reads as std.ui does
  (`<rm.Button variant="primary">Save</rm.Button>`). Tested with a path dependency and with
  `import lib.rm as rm`, props and children, three engines and `helix check`. A component
  imported by name (`import rm.{badge}` then `<Badge>`) is still not a tag — a selectively
  imported function takes no named arguments — and the error now says so instead of pointing
  at std.ui's `<ui.Badge>`.
- **Recording killed programs that ran cleanly without it.** With `HELIX_RECORD` set, every
  taped call is fingerprinted by its arguments — a write method's receiver among them — and
  the fingerprint was a hash of the arguments written out as JSON. A value that holds one part
  many times was written out as the whole tree it stands for and aborted the process for lack
  of memory; a value nested a million deep overflowed the stack. The fingerprint is now a hash
  of the value's structure, each shared part hashed once and every level on its own stack
  segment, and equal values match however they are shared. What the tape writes down is
  measured first, the same way: a value too large (over 256 MiB) or too deep (over 100 JSON
  levels, the depth at which a session line could no longer be read back, which made the
  whole session unreadable) is noted as unrecorded, the live run is unaffected, and a replay
  that needs it refuses at that step and says why.
- **`helix replay` passed when it had compared nothing.** An empty session, a file that is not
  a session, a session with no screen in it, and an app file that never starts an app
  (`ui.app`) each reported success ("replayed 0 events: 0 of 0 screens identical"), so a
  corpus gate counted them as passing. Each is now a failure that says why.
- **A recorded program held everything it read.** The calls of a program's startup are kept
  until `ui.app` writes the session's first line, and a step's until the step is written; a
  program that never starts an app never wrote them, so with `HELIX_RECORD` set it held every
  file and response it read, without limit. What one part of a run holds is now bounded
  (256 MiB written down): the call that passes it is noted, nothing later is kept, and a replay
  stops at the note and says why.
- **Two failing sessions with the same name shared one viewer.** `helix replay … --view` on a
  corpus named each viewer by the session's file name, so `a/s.jsonl` and `b/s.jsonl` both
  wrote `s.html`. Names that collide now get their folder (`a/s.html`, `b/s.html`); every
  viewer stays inside the `--view` folder.
- **A corpus folder with a link back up the tree counted one session as 41.** The walk
  followed links to folders as far as the kernel would resolve them. It no longer follows
  them, and each session is counted once, by the file it is.

- **A value that holds one part many times hung, or killed the process.** `[x, x]` wrapped
  sixty times is sixty-one arrays and 2^60 leaves — small in memory, astronomically large as
  a tree — and nearly every operation treated it as the tree. `==`, `!=`, `unique`,
  `contains`, `frequencies`, `assert_eq` and tuple `<` never finished. Worse, anything that
  BUILT a tree from one ran the machine out of memory and died, on all three engines:
  `v + 1` and the other elementwise operations, `abs`/`sqrt`/`is_nan`, sorting such tuples
  (the check that keys agree position by position), `tensor(v)` (whose element count
  overflowed), printing a dict, and a `to_table`/`to_markdown`/`to_html`/`write_csv` cell.
  Each walk now answers once per distinct container (`deep::once`): a comparison costs the
  containers it meets, and elementwise arithmetic returns a result that shares wherever its
  input did. Text that would pass the one-string cap is refused in about a second (it took
  twenty to thirty to fill the cap one leaf at a time, where it did not crash first); a
  table or CSV cell that long shows its opening and an ellipsis; `tensor` past a billion
  elements is refused in `zeros`' own words. Values that do not share pay two counter
  updates per container compared: +0.1–0.6% on record, dict and string workloads, +0.75% on
  one made only of comparisons, sorting and printing.
- **A deeply nested value killed the process.** A program can nest a value as deep as its
  memory allows — a tail-recursive loop wrapping an accumulator, `build(n - 1, [acc])` or
  `{next: acc}`, makes a million levels in under a second — but almost everything the runtime
  then did with it recursed once per level on the native stack and died with `fatal runtime
  error: stack overflow` on all three engines: printing or interpolating it, `==`/`!=`,
  `to_json`/`write_json`, `unique`, `frequencies`, `contains`, `index_of`, a `match` guard,
  sorting or comparing nested tuples, arithmetic and `abs`/`sqrt`/`is_nan` over nested arrays,
  `to_table`/`to_markdown`/`to_html`/`write_csv` — 87 operations by the first count — and, at a
  few million levels (a chain of dicts far fewer), merely letting the value go out of scope.
  Every walk over a value now continues on heap-allocated stack as it deepens (as deep Helix
  calls already did), and freeing a container counts how deep it has gone and finishes the
  rest from the top of the stack (`src/deep.rs`), so any value a program can build it can
  also print, compare, serialize and drop. Three of those walks were also slow in depth, which
  would have turned the crash into a hang: printing copied every level's text once per level
  above it (now written into one buffer), tuple `<` compared each pair in full before
  descending into it (now one pass), and `tensor` measured a nested array's first row twice
  per level — exponential, so a 60-deep `[[[…[1]…]]]` would never have finished (now once,
  and a tensor is limited to 64 axes, NumPy's limit). A value that holds one sub-value many
  times (`[x, x]` wrapped forty deep) prints to more text than any memory holds: that is now
  the one-string cap's error, not an allocator abort. The cost on ordinary programs is +0.2%
  of instructions across the examples; printing records, tuples and strings got faster.
- **Growing a string or array past 1 GB killed the process.** A loop that doubled a value with
  `replace`, `re_replace`, `concat`, `join`, `html_escape`, `to_json`, `hex_encode`, `flatten`,
  an array spread `[...xs, ...xs]`, or a large `windows` died with `memory allocation of N
  bytes failed` (SIGABRT) on all three engines, and `try` could not catch it. Every operation
  whose result can be larger than its inputs now works out the result's size before building
  it and refuses past the limits Helix already had — 1 GiB for one string (as `repeat` and
  interpolation do), 1 GiB of elements for one array (as `map` does): `` `replace` would exceed
  1073741824 bytes `` or `` `concat` would build an array of more than 1024 MB, which is too
  large ``, each with a hint, the same on every engine. This covers the string methods
  `replace`, `replace_first`, `re_replace`, `concat`, `upper`, `normalize`, `chars`, `split`,
  `re_split`, `re_find_all`; `html_escape`, `url_encode`, `base64_encode`, `hex_encode`,
  `to_json` and `write_json`; `Bytes` `concat`, `to_hex` and `to_base64`; and the array
  methods `concat` (with spreads and the `reduce` fast path), `join`, `flatten` (so
  `flat_map`), `windows`, `chunks`, and `Dna` `windows` and `kmers`. Ordinary inputs pay only
  an O(1) bound. A result under the limit that the system still has no memory for is a clean
  error too ("there is not enough memory to hold …"), and `hex_encode` no longer takes
  minutes on large input.
- **A sharded server's listening sockets leaked into the programs it ran.** `listen(port, n)`
  with `n > 1` made its sockets without close-on-exec, so any program the app ran with `run`
  inherited them and could accept the app's connections. They are close-on-exec now,
  as a single listener's always were, and a test checks the flag in `/proc`.
- **A JIT map called some compiled kernels with the wrong signature.** An integer `map` whose
  body has an ordering comparison (`xs.map(x => if x > 2 then x else 0)` over a shared Int
  array) could call a 4-argument kernel through a 5-argument type. Results were right on
  x86-64, but it was undefined behaviour. The VM now records which build it holds.
- **Memory-allocator options could race with worker threads.** With `HELIX_THREADS` set, the
  thread pool started before mimalloc's options were written; they are written first now.
- **Two package tests changed environment variables while other test threads read them**,
  which is unsound; they use a per-thread override instead.
- **`helix emit rust` and some error messages depended on the Rust that built Helix.** String
  literals and header names were escaped by Rust's own `Debug`, whose output changed in Rust
  1.98 and 1.100, so `emit rust --check` could fail between two builds of the same Helix.
  Helix escapes them itself now (printable ASCII as is, everything else `\u{…}`); the
  example rules emit byte-identical files.
- **A second destructure in the REPL collided with the first.** Every REPL line was parsed
  with the destructure-temporary counter at 0, so a second `{a, b} = r` in a session rebound
  the first line's hidden `$rec0` and failed, naming it ("`$rec0` is immutable"). The count is
  now carried across lines, as two lines of a script already did; the same for `[a, b] = xs`.
- **The event-loop server kept every connection open.** `respond` never closed an event-loop
  connection, so an HTTP/1.0 client, or one that sent `Connection: close`, waited for its own
  timeout reading to end-of-stream. The server now closes the connection when the client did
  not ask to keep it (RFC 9112 §9.3: 1.1 unless `close`, 1.0 only with `keep-alive`).
- **The selected command-palette row failed contrast.** Its footnote text was drawn at 85%
  opacity on the accent colour, under 4.5:1; it is full strength now (the icon keeps the
  softer look, which needs only 3:1). Found by a newer axe-core in CI.

### Changed

- **Apps start faster.** Most of what an app costs before its first screen is reading and
  preparing its program and `std.ui`, and much of that was waste. The parser copied its table
  of function signatures (some 300 with `std.ui`) for every string-interpolation hole; holes
  now share it. The constant folder, trying top-level calls before the program runs, built a
  "did you mean" hint over every name in scope for each name it did not hold — errors it then
  threw away unseen; it no longer does. And the bytecode compiler collected two sets of every
  function's name for each comprehension it compiled, to ask the JIT's analyses about it; it
  now keeps them. Measured in instructions executed (callgrind), against `main` with the
  same build profile: a program that only imports `std.ui` and prints a line 338.9 → 192.9
  million (−43.1%), the stopwatch replay 360.1 → 204.1 million (−43.3%),
  `bench/general/app.helix` 554.9 → 400.8 million (−27.8%), the gallery replay 1,528.5 →
  1,358.9 million (−11.1%). Output and errors are unchanged on all three engines, and the
  JIT compiles the same kernels. Where start-up goes now is in `bench/general/RESULTS.md`.
- **Code the JIT does not compile runs about a quarter faster.** Records, strings, closures,
  `match`, dicts, method calls — everything that is not a numeric kernel — runs on the
  bytecode VM, and a third of what the VM executed was its own dispatch loop: each
  instruction was run through a closure that the compiler was assumed to inline and did not,
  so every instruction paid for a call that wrote eighteen references to the stack first. The
  loop now runs inside that closure, entered once. Measured in instructions executed
  (callgrind): the 56 runnable examples together 8.15 → 6.20 billion (−23.9%), the three rule
  model tests −24% to −27%, record, closure, `match` and call-heavy programs −25% to −31%,
  string and dict programs −18%. Output and errors are unchanged on all three engines. The
  programs and the numbers are in `bench/general/`. With the four VM and two start-up
  changes that follow, measured against `main`: the examples 8.23 → 5.69 billion (−30.8%),
  record, closure, `match` and call-heavy programs −36% to −40%, the rule model tests −33%
  to −37%, string and dict programs −21% to −23%, app replays −31% to −37%.
- **The VM keeps the running function's position in registers.** Between a call and a return
  the VM re-read the current frame for every instruction — which function, where in it, where
  its locals start — and wrote the position back. Those are now locals of the loop, reloaded
  only when a call, a return or a caught error changes the frame. A further −8.0% of
  instructions across the 56 examples (5.69 billion, from 8.15 at the start of this work),
  −7% to −11% on record, closure, `match` and rule code.
- **Reading a field of a local record does not copy the record's handle.** `p.f` was two VM
  instructions: push `p` (a reference-count increment), then find the field and drop `p`
  again. It is now one that reads the field where the record sits. −5% to −7% of instructions
  on record-heavy programs, −2.5% to −4.9% on the rule model tests; values and error
  messages are the same.
- **Building a record allocates once less.** `{a: x, b: y}` and `{...m, k: v}` copied their
  values into a temporary list before moving them into the record. They now move straight
  from the VM's stack: −4% to −6% of instructions on programs that build many records.
- **An app starts sooner.** Before running anything, the JIT asks which functions can reach
  themselves through calls, and it answered by checking every pair of functions — every body
  walked once per function in the program, seven times over. A program that imports `std.ui`
  has some 300 functions, and this was a fifth of an app's whole run. Each body is now walked
  once. Instructions executed for a scripted session: `examples/apps/orbit.helix --replay`
  −30%, `gallery.helix --replay` −16%, a 210-event todo app −24%. The JIT's decisions are the
  same (`helix jit-explain` prints the same for every example).
- **Rendering a view reads each node's props once.** Turning a view into HTML looked up every
  prop the runtime knows on every node, and each lookup asked the symbol table for the name
  of every field. The names are now fetched once per node: a 210-event todo app −6.7% of
  instructions, `gallery.helix --replay` −5.5%. The HTML is byte-identical.
- **One renderer for a value's text.** `print`, interpolation, `Display` and every table or
  CSV cell now go through the same writer (`write_text` in `src/value.rs`), so they cannot
  disagree about how a value is written; the printed form of every value is unchanged.
- **`to_json` writes JSON directly.** It used to build a `serde_json` tree and serialize that;
  it now writes straight into one buffer, byte-for-byte what the old route wrote (checked
  against it on 20,000 random values), without the intermediate tree. One visible difference:
  when a record holds more than one value JSON cannot represent, the error names the first in
  key order rather than in declaration order.
- **`scripts/deepvalues.py` in CI.** 281 programs build a value 100,000 deep of each container
  kind — and of each kind holding the level below TWICE, which is 2^100000 leaves — and apply
  every operation that takes one, on all three engines with a 4 MB evaluator stack. Four hard oracles: no abort, engines agree, no run past its time limit (a walk that is
  quadratic in depth takes hours at this depth), and each operation does what it must — deep
  values are supported, so a change that refused them with an error fails too. On the
  previous release it reports 489 aborts on the deep shapes alone.
- **One pinned Rust version.** `rust-toolchain.toml` pins Rust 1.100.0 for local builds, CI and
  the release builds, so a tag always builds with the same compiler. A weekly job
  (`stable-canary.yml`) tries the newest stable, and the MSRV job still checks 1.96.
- **Less `unsafe`, and every block justified.** The server's socket setup and readiness wait
  and the terminal-width query use safe `rustix` calls instead of raw `libc`. Each remaining
  `unsafe` block (the JIT boundary, SIMD, start-up) has a `SAFETY:` comment, which clippy now
  requires.
- **Build guards.** Clippy refuses the "algebraic" float operations, which would let results
  differ between engines. Cargo warns about unused dependencies. New crate versions are taken
  only after a week (`.cargo/config.toml`); an urgent fix can still be taken deliberately with
  `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow`.
- **An unannotated `fn main` parameter with a literal default binds as that default's type.
  This changes behaviour:** in `fn main(path, top = 10)`, `--top 3` used to bind the String
  `"3"` while the checker typed `top` as Int, so `xs.take(top)` failed inside `main`. A
  parameter whose default is a literal Int, Float or Bool (negatives included) now converts
  as if it were annotated — the same conversion, the same error naming the flag, a bare
  `--flag` for a Bool, and the type in `--help`. A program that relied on getting the text
  must annotate the parameter `: String` or give it a String default (ADR 0037, "As
  implemented").

## v0.14.0 — 2026-11-21

### Added

- **Apps (ADR 0063: compete by being different).**
  - **A windowed app opens no port.** `ui.app({window: true})` runs in a native window whose
    page loads through a private `helix:` URL scheme, with events and frames going through the
    web view's own message channel. Nothing listens on the network: no other process can reach
    the app, and it needs no network permission. Before, it served on `127.0.0.1` behind a token.
    `tests/ui/window.sh` checks a real window: no listening socket, a click reaches `update`,
    and the frame reaches the page.
  - **The black box: sessions that replay exactly.** `HELIX_RECORD=s.jsonl helix run app.helix`
    records every event, what `update` and `view` read from the world while handling it (each
    impure builtin's result or error: the clock, files, responses), and a hash of every screen.
    `helix replay app.helix s.jsonl` plays it back without reading, writing or sending anything —
    the tape answers — and says whether every screen came out identical, on any machine. Add
    `--engines` to check all three. A bug report becomes a file that reproduces the bug.
  - **`helix build app.helix --app`: a native app whose permissions come from its code.** It
    produces the platform's own bundle (an AppDir with a `.desktop` file on Linux, a `.app`
    with an entitlements file on macOS, an `.exe` on Windows) that always opens in its own
    window. Its permissions are INFERRED from the code by the same analysis as `helix effects`,
    printed with the code that needs each one, written to `permissions.json`, and enforced by
    the capability sandbox. The examples need nothing (Orbit, the gallery) or exactly file
    access (Files). A reach the analysis cannot follow is named at build time. A `[capabilities]`
    block in `helix.toml` stays an upper bound: code that needs more fails the build.
  - `has_feature("desktop")` answers; it was missing from the list.
- **Rules written and proved in Helix, shipped as Rust (ADR 0065).**
  - `helix emit rust rule.helix -o policy.rs` writes plain Rust from a rule: `std` only, no
    `unsafe`, formatted, clippy-clean, one Rust function per Helix function. The public API is
    declared in `## rust:` lines in Rust's own syntax. Generated call sequences are run through
    the Helix rule and written as Rust `#[test]`s, so the Rust is checked against the Helix it
    came from; `--check` makes CI fail when the checked-in file differs.
  - `import std.model`: `model.explore(init, inputs, step, check)` visits every state a rule
    can reach over a finite set of inputs, checks a property on every step, and returns a
    shortest failing sequence when one breaks.
  - State that survives a restart: `Save<T>` in a signature makes the emitter write a versioned,
    checksummed text format for a struct. `load` refuses anything `save` did not write, and
    the emitted tests prove every cut and every changed byte is refused.
  - Rules also get top-level integer and boolean constants, enum variants with no value
    (`{Accepted: true}`), `Default` for a no-argument `new`, and their `##` docs as `///`.
  - `examples/rules/lockout.helix` is the PIN lockout mobile-os's auth service needs. A
    restart can't reset the count or shorten the wait, a damaged save gives the longest wait,
    and a guess is never accepted during a wait. All of this is checked on 951 reachable
    states; three planted bugs were each caught in one or two steps.
  - `examples/rules/updates.helix` decides when the phone downloads, installs and restarts
    into an update. On every reachable step it never restarts during a call, with the screen
    on, while media plays, off charge, outside 01:00–05:00, or before 30 minutes idle, and it
    always restarts when every condition allows. Rules can take input records with public
    fields (`&Phone`), with per-field test domains.
  - `examples/rules/freezer.helix` is mobile-os's app freezer, with its Rust API. Its eight
    safety properties hold on all 80 reachable states (7,040 steps), and three planted bugs
    were each caught with a 1- to 3-step counterexample.
- **Helix on mobile-os (ADR 0064).**
  - A built app's Linux bundle carries a Flatpak manifest whose sandbox is generated from the
    code: Orbit and the gallery get no network and no files; Files gets the home folder. The
    `.desktop` entry is marked for phone mode.
  - `ui.tokens(design, "gtk" | "css" | "json", mode)` exports a design's colours, sizes and
    springs, with how many contrast pairs were checked. `examples/tools/design_tokens.helix`
    writes them from the command line and fails if any pair is below WCAG — a shell can
    generate its palette in CI. GTK's own CSS parser accepts the `gtk` output.

- **Made for AI agents to get right (from a study of five agents building apps).**

  Five fresh agents built a todo app, a dashboard, a signup wizard, a memory game and a CLI tool
  using only the binary, `AGENTS.md` and the examples, and logged every mistake. All five
  finished, and four had a first full draft that checked. Their friction was finding things,
  and failures that made no noise. Changes:

  - **Finding things:**
    - `helix doc ui` lists every app component with its parameters, read from the library
      itself, and `helix doc ui.text_input` gives one in full with the markup to write.
    - `describe` and `search` find components too.
    - `helix describe events` lists every event and prop, the key-chord names and the motion
      presets.
    - `helix search` uses every word, and when nothing has them all it shows the closest
      matches instead of silently dropping words.
    - `helix check --lint` no longer buries the user's notes under a hundred about the built-in
      library.
    - `helix eval` honours `import`.
    - `helix test --help` explains test files.
  - **Errors that were silent, or gave the wrong advice:**
    - A mistyped prop (`clik="save"`) or a React spelling (`onDoubleClick`, `onChange`,
      `htmlFor`, `tabIndex`) is an error that names the Helix one. `onChange` explains that
      Helix's `input` is every keystroke.
    - An event Helix doesn't have (`blur`, `onMouseEnter`, `onKeyUp`) says so, and what to use
      instead.
    - `x == missing` is refused, with `.is_missing()` and `??` named; the run-time error for a
      `missing` condition explains the comparison.
    - `&&` and `||` say "Helix writes `and`/`or`".
    - A raw string ending in a quote is explained.
    - `assert_eq("1", 1)` shows `"1" != 1`.
    - A misspelled component gets "did you mean", and an unknown `ui.` name gets "did you mean"
      or `helix doc ui`.
    - A relative file path that is missing suggests `source_path(…)`.
    - `--lint` names classes that look like utilities but produce no CSS.
    - A failing replay names the event that caused it.
  - **Behaviour fixes:**
    - Markup kept two spaces between holes (`{a} {b}`).
    - A click's `value={7}` reached `update` as the text `"7"` in a browser but as `7` in a
      replay; it is now `7` in both.
    - Doc examples in a file with `fn main` ran `main`.
    - An uncalled `fn test_…()` in a test file was skipped silently; each now runs as a test
      of its own.
  - **Things agents expected and Helix lacked:**
    - array spread `[head, ...rest]`;
    - descending DataFrame sort `df.sort(-@price)` (both backends);
    - a record field inside a query (`where(@region == m.region)`, `sort(m.sort_col)`);
    - a one-shot timer `ui.after(ms, msg)`;
    - 3D utilities (`rotate-y-180`, `perspective-*`, `backface-hidden`, `transform-3d`);
    - an app's own `<main>` root no longer nests inside the runtime's.

    `AGENTS.md` has a new "Building an app" section with a complete small app.
  - **More checks and help:**
    - `helix check --lint` flags HTML that cannot nest: a list or a block inside a
      `<button>`, a non-`<li>` child of a list, a block inside a `<p>`, interactive content
      inside a link or button.
    - A `fn main` tool's `--help` puts each `## --name: …` doc line beside that option, and
      shows a `missing` default as "(optional)".
    - ADR 0062 records the study and the rule it set: make the guess work, else refuse it with
      the fix, else note it.
  - **Second round** (three new agents: a quiz, an expense tracker, a notes app):
    - `ui.Segmented`, `ui.RadioGroup` and `ui.Chips` take plain strings (`options={["a", "b"]}`)
      as well as `(value, label)` pairs. Plain strings used to render as letters.
    - Several sort keys: `sort_by(p => (p.team, -p.score))`. `sort`, `min` and `max` now order
      tuples as `<` always has, so `xs.enumerate().sort()` works (ADR 0025 addendum). A list
      key is refused with the tuple spelling.
    - `{price:.2f}` inside markup text formats the value, as it does in a string.
    - A failing replay points at the line in your `update`, not into the library.
    - An unknown `variant` on a component is an error that lists the variants.
    - `helix doc len` prints the entry; `helix doc ui.table` suggests `ui.data_table`.
    - A not-exported import names every missing name, not only the first.
    - A keyword used as a name (`fn f(then)`) says it is reserved.
    - `helix check --lint` also reads class names in lists and in `if` branches.
    - `helix test` labels a test file's top level "(top level)", apart from its `test_…`
      functions, and a doc example whose expected output swallowed the prose below it says
      to end the output with a bare `##` line.
    - `helix describe test` (and `helix search doctest`) explains test files, `fn test_…` and
      doc examples. `ui.app`, `ui.replay`, `ui.check` and `ui.icon` are documented.
    - `AGENTS.md`: `/` always gives a Float, and only `export`ed names can be imported.

- **Orbit (`examples/apps/orbit.helix`)**, an app written only in markup and utility classes:
  - a focus timer with a live ring;
  - a board whose cards drag between columns (or move with Alt + arrows);
  - habits that bounce when ticked;
  - a weekly chart;
  - a ⌘K command palette;
  - toasts with Undo;
  - accent, material and dark mode that recompute the whole design live.

  Its scripted session replays identically on all three engines.

- **Markup: write views as elements (ADR 0061).**
  - **What you write.** `<li class="row" click="open" value={f.id}>{f.name}</li>` is the
    record `ui.el` builds, read by the parser, so the checker and the three engines see only
    records, arrays and calls.
  - **Attributes.** Runtime props go by name (`class`, `click`, `key`, `enter`, `drag-axis`).
    `aria-label` goes into `aria`, and other attributes go into `attrs`. A bare attribute is
    `true`, `"…"` interpolates, `{expr}` takes any expression, and `{...rec}` spreads props.
  - **Children.** A `{…}` child may be a node, text, a number, a list (flattened), or
    `missing` or a Bool (which render nothing). `<>…</>` is a list.
  - **Components.** A capitalised tag calls any function by its parameter names, with
    `children` for the children: `<TodoItem label="x" done />` calls `todo_item`. Every
    `std.ui` component works as a tag, e.g. `<ui.Button caption="Save" msg="save" />`.
  - **Errors.** They point inside the markup, including those from a hole. `className` and
    `onClick` are refused with the Helix spelling.
  - **Comparisons are unchanged.** `a <b` still compares, because markup starts only where a
    value cannot have just ended.
- **Shorter markup:**
  - `class:done={it.done}` adds a class while a condition holds;
  - `{if busy then <Spinner />}` needs no `else` inside markup;
  - `{items.map(<li>{it}</li>)}` loops without a lambda;
  - a component may be defined below its first use.
- **More of Tailwind.** About 50 more of the classes people copy from Tailwind examples now
  work, for instance:
  - `decoration-2`, `underline-offset-4`, gradient stop positions (`from-10%`);
  - the v3 names `bg-gradient-to-*`, plus `bg-conic`, `bg-clip-text` and `drop-shadow-*`;
  - `scroll-mt-*`, `skew-*`, `max-w-screen-*`, logical corners, table display values and
    blend modes;
  - the variants `not-*`, `has-*`, `group-data-[…]`, bare `data-[open]`, `inert`, `rtl`/`ltr`,
    `supports-[…]`, `forced-colors`, `file:`, `marker:`, and `before:`/`after:`.

  `before:`/`after:` accept only empty content (`content-['']`), so a class can never put text
  on the page. Bracketed variants accept only a state, a tag, or one `data-`/`aria-`
  attribute, and the tests try to break out of them.
- **A busy port no longer stops an app.** If 8080 (or the `--port` asked for) is taken,
  `ui.app` uses the next free port and says so. Under `--watch` each reload finds the same
  port, and if the port has been taken in the meantime, the supervisor prints the app's new
  link.
- **Views are easier to build without markup too.**
  - A child may be a string, a number, a list or `missing`.
  - `class` takes a list, as `clsx` does.
  - `style` takes a string.

- **Utility classes: Tailwind's vocabulary, generated by Helix (ADR 0060).**
  - **How it works.** Write `p-4 rounded-xl bg-accent hover:bg-accent/90 md:grid-cols-3` and
    the runtime writes the CSS for exactly the classes the view uses, as it renders. There is
    no build step and no Node. The page receives new CSS only when new classes appear.
  - **What it covers.** Tailwind v4's spacing, type, radii, shadows and exact palette, with
    `/opacity`, gradients, rings, filters, transitions and transforms. Variants include
    `hover:`, `focus-visible:`, `group-hover:`, `dark:`, `md:`, `max-md:`, `@md:`,
    `data-[state=open]:` and `aria-selected:`, plus `!` and negatives.
  - **Helix's tokens by name.** `bg-accent`, `text-muted`, `bg-card`, `rounded-card`,
    `p-card`, `shadow-2`, `text-title-2` and `ease-spring` follow the app's design, light
    and dark.
  - **Safety.** Bracketed values pass a strict whitelist, so a class from data can never
    escape its rule.
  - **New builtins:** `view_classes` and `utility_css`.

- **Utilities win over components.** The component stylesheet moved into the `hx-components`
  cascade layer, with utilities in `hx-utilities` after it, so a utility on a component always
  applies.
- **Renamed classes.** The library's own classes that shared a name with a utility were
  renamed: `grid` → `hx-grid`, `gap-N` → `hx-gap-N`, the outline button's `outline` →
  `outlined`, and `ring` → `progress-ring`.
- **Root font size.** `html` keeps the browser's font size, so `rem` follows the person's
  setting.

- **Rich interactions (ADR 0059):**
  - **Swipe actions on rows** (`ui.swipe_row`, `ui.swiped`). Swipe a row toward the start to
    reveal its actions, as in Mail. Tap to close; keyboard focus on an action reveals it too.
  - **Dragging between containers and onto targets.** Containers that share a
    `reorder_group` trade rows (`ui.board`, `ui.moved_between`), and anything with `drop`
    takes a row let go over it. Alt with ← → moves a card to the next column.
  - **`ui.carousel`.** It scrolls and snaps natively, with momentum, and has buttons and dots
    that track the slide in view.
  - **`ui.symbol`.** Icons bounce, wiggle, pulse or swap when their trigger changes.
  - **Readable charts.** Hovering or focusing a line or bar chart shows a crosshair and the
    values, in CSS, with ← → between points.
- **Motion v3 (ADR 0058):**
  - **Container transforms.** A tile opening into its card is revealed by a clip that grows
    from the tile's box, so nothing stretches. The tile fades out as a ghost of itself moving
    with it.
  - **`ui.stack`, a navigation stack.** Screens are pushed and popped with spring slides. The
    top screen can be swiped back from its left edge, and the screen beneath follows the
    finger. Its back button names where it goes.
  - **Cascades.** Things that arrive together arrive one after another, with no setting.
  - **`ui.large_title` and `ui.toolbar_title`.** Apple's large title shrinks into the toolbar
    as the page scrolls, driven by the scroll on the compositor. The file manager uses it.
- **Gestures, as view props (ADR 0057).** The page does the dragging, with no round trip.
  When it is let go, the app gets one event, and the node springs to wherever the next frame
  puts it, at the speed it was thrown.
  - **The props:**
    - `drag` (with `drag_axis` and `drag_commit`) sends the node's `value` with
      `drag: {dx, dy, vx, vy}`;
    - `reorder` on a container sends `{key, from, to}`;
    - `resize` on a divider sends the size it would give;
    - `handle` marks what grabs.
  - **Keyboard paths:** a divider's arrows, Alt with ↑ ↓ on a row, and Escape.
  - **The frame that answers a gesture names it** (`acks`), so the page never guesses.
- **New components:**
  - `ui.split_view` with `ui.resized`, and `ui.sortable` with `ui.reordered`;
  - `ui.tree`, WAI-ARIA's tree view and its keys;
  - `ui.disclosure` and `ui.accordion`, whose height springs open;
  - `ui.popover`, `ui.spinner`, and `ui.progress(label, missing)` for a bar with no known end.
- **Swipes on existing components:** toasts can be swiped away sideways, and the sheet pulled
  down by its grabber.
- **The file manager has a resizable sidebar of folders**, a tree read with the same rules as
  the list: a link is never in it.
- **A file manager, `examples/apps/files.helix`, built on `std.ui`.** Run it with
  `helix run examples/apps/files.helix --root ~/Documents --window`.
  - **Browsing:** a sidebar, a toolbar with back, forward and up, search, and list or icon views.
  - **Previews:** text, CSV tables, images, and what a folder holds.
  - **Gestures:** the keyboard (arrows, Enter, Backspace, `/`, Ctrl+K, F2, Delete), double
    click, a right-click context menu and a command palette.
  - **It stays inside its root.** A name with a path in it is refused, and every folder on the
    path is re-checked each time.
  - **It never follows a symbolic link.** A link is shown as a link, and is never opened,
    previewed or entered.
  - **It only reads unless started with `--write`.** With it, it can make folders, rename, and
    move things to a Trash inside the root, with Undo. It never deletes, and a rename or move
    never replaces anything.
  - **Tested.** A CLI test attacks it on all three engines and checks the disk afterwards. A
    browser test drives it in Chromium with axe in light and dark.
- **`file_info(path)`** answers `{name, kind, size, modified}` without following links (lstat),
  so a program confined to a folder can see that a name leads elsewhere before it follows it.
  It needs `fs-read`.
- **Desktop gestures in views:**
  - `dblclick` and `contextmenu` (which sends the pointer's position);
  - `keydown` with `shortcuts`, given as chords such as "Ctrl+K"; in a text field only the
    chords that don't edit text get through;
  - `reveal`, which scrolls a node into view when it becomes the revealed one;
  - `copy`, which puts text on the clipboard when clicked;
  - click events now say which modifier keys were held.
- **`ui.context_menu`** (kept on screen at any edge), **`ui.command_palette`** with
  `ui.palette_matches` (prefix, then word start, then letters in order), and more icons.

- **A design engine for apps** ([ADR 0056](docs/adr/0056-design-engine.md)).
  - **Colour from one seed.** `ui.design({seed: "#4f46e5", material, shape, density})` computes
    every colour of a light and a dark palette from the seed, in OKLCH. Each text colour is
    moved just far enough to reach WCAG AA on every surface it sits on.
    `ui.contrast_report(design)` lists the pairs. A sweep of the hue circle in every material
    checks 1,440 pairs, and all pass.
  - **Concentric corners.** Every corner is computed: an inner corner is its container's radius
    minus the padding between them, so nested curves share a centre (`ui.geometry` returns the
    numbers).
  - **Three materials.** `tonal` uses solid surfaces layered by tone. `glass` is translucent,
    over a backdrop the design generates. `hybrid`, the default, keeps content solid and puts
    glass on toolbars, rails, menus, sheets and toasts. Glass opacity is solved so that text
    stays legible over its own backdrop.
  - **Graceful on weak machines.** Glass draws as solid surfaces without GPU compositing, with
    reduce transparency, and with high contrast.
  - **Shape and density.** Choose sharp, soft or round corners (capsule controls), and
    comfortable or compact spacing.
  - **Live designs.** `design:` may be a function of the model, so the page restyles live.
    `ui.scoped(design, node)` gives part of a view its own design.
- **Type, interaction feedback and pressed shapes from Apple's and Google's guidance.**
  - **A type scale after Apple's text styles.** It runs from large title to caption, with
    tracking computed from each size.
  - **Material's state layers.** Hover is 8%, focus and press 10%, drag 16%, and disabled 38%.
  - **Pressed shapes.** A pressed control's corners ease in, as in Material 3's buttons.
  - **Retuned springs.** Material 3's stiffnesses, damped so that nothing wobbles.
- **Motion, version 2.**
  - **Two spring families.** Spatial springs move things and effects springs fade things; each
    comes in fast, default and slow (`motion(prop, "spatial")`).
  - **Velocity carries over.** A list re-ordered mid-animation bends toward the new order
    instead of restarting.
  - **Shared elements.** The `share` prop morphs one element into the next with the same
    name, so a segmented control's selection glides between options.
  - **Batched frames.** Frames are applied once per display refresh, and every animation runs
    on the compositor.
- **New components in `std.ui`:**
  - a built-in icon set (`ui.icon`);
  - `segmented`, `chips`, `radio_group` and `stepper`;
  - `ring`, `skeleton`, `sheet`, and toasts with an action (Undo);
  - `list` and `list_item`, `avatar` and `avatars`;
  - `stat_tile` and `sparkline`;
  - `breadcrumbs`, `search_field`, `kbd` and `fab`;
  - the app frame: `shell`, `rail` and `toolbar`, where the toolbar floats over content that
    scrolls beneath it.

  Switches, checkboxes, sliders, buttons, menus and dialogs are restyled. Scrollbars are thin
  and themed, and appear while scrolling. `examples/apps/design-lab.helix` shows the three
  materials side by side.

- **An app in its own native window** (ADR 0055 Phase 4, built with `--features desktop`).
  `ui.app({…, window: true})` — or `helix run examples/apps/gallery.helix --window` — shows the
  app on the platform's web view (WebKitGTK, WebView2, WKWebView) in a native window instead
  of a browser tab; closing it ends the app. A window shows only the app's own
  `http://127.0.0.1` page: any other URL is refused, navigation away is refused inside it, and
  pages cannot open more windows. `open_window(url, title, width, height)` exists in every
  build and answers false where no window can open (a build without `desktop`, a machine with
  no display), and `std.ui` falls back to the browser — so the same app runs everywhere. A
  program that never asks for a window never touches the windowing system.

### Fixed

- **Typing quickly into a field no longer loses characters.** A frame answering an older
  keystroke could arrive after newer typing had been sent and answered, and replace it ("rose"
  became "r"). Each edit now carries a `seq`, and a field accepts a value from the app only
  once a frame has acknowledged its latest edit. A browser test holds the page's animation
  frames to make the race certain.

- **A window that cannot open now falls back to the browser.** `open_window` answered `true`
  as soon as `DISPLAY` or `WAYLAND_DISPLAY` was set, and the app ended when the window failed.
  With a variable that names no running server (an `ssh` session, a stopped X server, a
  container) the app now checks that the display really opens, answers `false`, and serves
  in the browser as it would with no display at all.
- **The file manager asks the disk again before every read and change.** Between a listing
  and an action, a listed name could be swapped for a symbolic link, and the app trusted what
  it had seen. Through that gap it could preview a file outside its root, restore into or make
  a folder in a folder that had become a link, or follow a `.trash` that is a link. A rename
  onto a dangling link replaced it. Two same-named files trashed in one millisecond destroyed
  one of them. Each is now checked with `lstat` just before acting. The palette's Recent opens
  only folders it went to, and sizes no longer read "1024 KB".
- **An app takes changes only from its own page.** Every port of 127.0.0.1 is one site, so a
  page served from any other local port could POST `/event` with the session cookie attached.
  A POST whose `Origin` or `Sec-Fetch-Site` names another origin is now refused.
- **`std.ui` draws odd data instead of raising.** A NaN or infinite value in a table or a
  chart, an empty sparkline, a ring or progress bar of 0 of 0, and a table offset past the end
  all draw now. Before, each raised: the event was undone, or the app could not start (a CSV
  with "NaN" in it would not open). A `missing` field value is empty, not the word "missing".
  Tab ids with spaces no longer break `aria-controls`. Grey seeds get a graphite accent
  instead of an olive one.
- **A `design:` or `subscriptions` function that fails keeps the app running.** A design
  that raises or returns something else keeps the last design and logs why. Malformed timers
  are dropped, periods are at least 10 ms, and `ui.every` checks its arguments.
- **The page script, driven in Chromium:**
  - a focused field shows a value the app sends it (a search cleared by Escape);
  - menus skip disabled items;
  - context menus stay on screen, and overlays play their arrival and exit;
  - frames no longer undo the browser's scroll anchoring;
  - a retargeted layout animation keeps its direction, and a shared-element morph is not
    restarted by unrelated frames;
  - the command palette and sheets hold shortcuts and Tab as dialogs do;
  - Ctrl+Shift+H is not Ctrl+H;
  - closing an overlay returns focus to what opened it;
  - a hidden tab no longer queues frames.

## v0.13.0 — 2026-11-07

### Added

- **Hot reload: `helix run --watch app.helix`.** Save a file and the open app shows the new
  code with its state kept: the model, the session, the page (no browser reload — in our
  Chromium run the edit was on screen 267 ms after the save, CSS included). The supervisor
  watches every file the program loads, and CHECKS the program before reloading: a save that
  does not check prints its error and the running app carries on. The model is restored over
  the new `init`, so a field added since is filled in; if the new view cannot draw it, the
  app starts from `init` and says why. The handover needs no authority the app does not
  already hold — no file, no secret in the environment: the model and session cross on the
  app's own authenticated HTTP, on routes that exist only under `--watch` (a 404 otherwise).
  `dev_generation()` tells a program which start it is (missing outside `--watch`). A
  supervisor that is killed takes its app with it,
  so the port is never left held.

- **`import std.ui` works from any directory: the app library is compiled into `helix`.** It
  was `examples/apps/ui.helix`, which only a file beside it could import, so an installed
  Helix could not build an app at all. It is now `std/ui.helix`, embedded in the binary as
  the last rung of the import ladder — after the importing file's directory, the project and
  `HELIX_PATH` — so a copy on disk still wins (pin or patch it with `HELIX_PATH`), and a
  `helix build` executable carries it. The loader always searched `std/` beside the
  executable, but nothing ever shipped there; this is the first standard-library module.
  `helix search app` (or `gui`, `dashboard`, `button`) and `helix describe app` now find it.

- **`view_html(tree)` and `view_diff(old, new)`: an app's view rendered and diffed in Rust
  (ADR 0055 Phase 1).** A view is data — `{tag, props, children}` records and text nodes —
  and these are the two things the app runtime does with it every frame. `view_html` is the
  first paint, byte-for-byte what the Helix renderer it replaces produced, 6.5× faster (a
  2,000-node view: 5.37 ms → 0.83 ms). `view_diff` answers the patch operations that bring a
  client from one view to the next — `text`, `attrs`, `replace`, `insert`, `remove`, `move` —
  matched by `key` when every child has a unique one, so a new list item is one insert and a
  reordered one is one move. Applying the worst case in Chromium (all 200 rows of a table
  changed) dropped from a 11.6 ms morph to 5.1 ms, inside a 60 fps frame.
- **The app runtime (`examples/apps/ui.helix`) answers only its session.** Each run prints a
  link carrying a fresh 256-bit token, which the browser trades for an `HttpOnly;
  SameSite=Strict` cookie; any request without it is refused (403), and so is one whose `Host`
  is not this machine (421), which stops DNS rebinding. Before this, any local process or web
  page that could reach the port could drive the app.
- **Subscriptions: `ui.every(ms, msg)`.** An app lists its timers as a function of its model,
  and each tick reaches `update` as an ordinary event carrying the clock — so a recorded
  session replays exactly, ticks included. `examples/apps/stopwatch.helix` shows it.
- **`ui.open_url(url)`** opens the system browser without a shell; both example apps take
  `--open`.

- **A component library and design system for apps (ADR 0055 Phase 2).** `ui.helix` now
  carries tokens (space, type, radii, elevation, colour in light and dark, three springs) and
  components: `column`/`row`/`cluster`/`grid`, `card`, `button` (default, primary, ghost,
  danger) and `icon_button`, `text_input`, `textarea`, `select`, `checkbox`, `toggle`, `slider`,
  `form` with validators (`required`, `min_length`, `pattern`, `check`), `tabs`, `menu`,
  `dialog`, `toasts`, `tooltip`, `progress`, `badge`, a virtualised `data_table` over a
  DataFrame, and `line_chart`, `scatter_chart` and `bar_chart`. Each is accessible by
  construction — labels, ARIA roles and states, keyboard paths, visible focus, reduced motion —
  and `examples/apps/gallery.helix` shows them all. Checked in Chromium with axe-core in light
  and dark, with zero violations, by `tests/ui/gallery.cjs`, which CI now runs.
- **`view_html` reads the props components need**: `id`, `role`, `aria` (a record of ARIA
  attributes), `value`, the events `change`, `submit`, `dismiss` and `scroll`, the motion hooks
  `enter`, `exit` and `layout`; and a Bool in `attrs` is an HTML boolean attribute.

### Fixed

- **A view cannot inject markup or script (security).** A view is often built from what a
  person typed, so the renderer now stops injection for every app: a tag or attribute name
  must be a plain name (a tag of `img src=x onerror=…` was written into the page as a live
  element, and an attribute dict's keys could be anything); `<script>`, `<iframe>`,
  `<object>`, `<embed>`, `<base>`, `<meta>` and `<link>` are refused, as are inline `on…`
  handlers, `srcdoc`, and SVG animation of `href`; and a `href`/`src`/`action`/… that runs
  script when followed — `javascript:`, however it is spelled or spaced, `vbscript:`, or a
  `data:` document to navigate to — is replaced by `about:blank#blocked`, because a URL is
  usually data and one bad link must not take the view down.
- **One bad request or one failing view no longer stops an app.** A `POST /event` body that
  was not an event record raised out of `parse_json` and ended the server for everyone; now it
  is a 400. A view that raised did the same; now the events of that round are undone, so the
  model goes back to what the screen shows, and the error is logged. A `theme` or
  `subscriptions` function that raises falls back to light and no timers.
- **Typing after Submit could reach `update` before it.** While a request was in flight, the
  client merged a new keystroke into ANY waiting event of the same field, which moved it ahead
  of a submit queued after it — the submit saw text typed later. It now merges only into the
  last waiting event.
- **A virtualised table could show no rows.** The window started at the scroll offset the
  browser last reported, which after the data shrank could lie far past the end: a 5-row table
  at 180,000 px rendered nothing. The window is clamped to the data; an offset that is not a
  number yet means the top.
- **Charts with no data raised**, and stopped an app whose first screen had no results yet.
  They now draw an empty frame that says "No data" (and is announced so).
- **A spring with no stiffness or no damping** made a `NaN` easing curve, which browsers
  silently ignore, or asked for a 2-hour transition; it is now refused with an explanation, and a
  very lightly damped spring is cut at 4 s.
- **An empty number field sent 0.** `Number('')` is 0, so clearing a field read as zero; it
  now sends `missing`.
- **A patch that replaced the focused input's subtree dropped focus and the text being
  typed.** The client now restores focus, caret, a focused field's text and keyed scroll
  positions across such a frame.

## v0.12.0 — 2026-11-06

### Added

- **Helix scored against NIST's certified answers: `examples/statistics/nist.helix`.** The
  Statistical Reference Datasets are how statistical software is audited — data plus results
  NIST certified in 500-digit arithmetic. Twenty of them (eleven linear regressions, nine
  summary-statistics files) are committed as published (`examples/data/nist/`, with their
  SHA-256 sums), parsed by the program itself, and every statistic is scored by its LRE, the
  number of significant digits that agree with the certified value (McCullough, 1998). Beside
  each score is the most any double-precision program can get on the same inputs, computed in
  exact rational arithmetic by `examples/data/nist/ceiling.py` (standard-library Python, no
  shared code). Every certified statistic is within one digit of that ceiling, on all three
  engines, and the program fails — and the example-parity gate with it — if one is not. It is
  the README's new Accuracy section.

### Changed

- **A regression without an intercept reports the uncentered R².** With `intercept = false`,
  `multiple_regression` and `least_squares` measured R² against the mean — a model a fit
  through the origin cannot express, which can make R² negative — so NIST's certified R² for
  NoInt1 and NoInt2 agreed in 0 digits. It is now measured against the zero model (`1 −
  rss/Σy²`), as R, SAS, Stata and NIST define it, and `adj_r_squared` uses `n` rather than
  `n − 1` for the baseline (R's `summary.lm`). With an intercept nothing changes. A program
  that compared a no-intercept R² with an intercepted one should compare residual sums of
  squares instead.

### Fixed

- **Regression is accurate to the last digit a double can hold, where it was 0 on NIST's
  hardest file.** `multiple_regression`, `least_squares` and `linear_regression` solved the
  normal equations — `XᵀX` inverted by Gauss-Jordan — which squares the condition number of
  the problem. Against NIST's certified values that was 0 correct digits on Filip (a NaN
  standard error), 6.1 on the Wampler polynomials, 7.3 on Longley and 10.8 on Pontius. They
  now factor `X` itself by Householder QR and refine the solution with Björck's
  augmented-system iteration, residuals accumulated in compensated (FMA) arithmetic: 7.6,
  15.0, 14.6 and 13.5 — each the exact-arithmetic ceiling — and every other certified
  coefficient, standard error and R² within a digit of it. R² is taken from whichever of the
  residual and explained sums is smaller, so neither a fit that explains little (Wampler5,
  R² ≈ 0.002) nor one that explains nearly everything (Filip) loses digits to cancellation.
  `linear_regression` is now the same fit as `multiple_regression([xs], ys)`, so the two
  agree; its intercept went from 12.8 to 14.1 digits on Norris. RSS is summed from the
  residuals' double-length values and R² formed as `(tss − rss)/tss` in one rounding, so
  an exact R² of 0.6 prints as `0.6`. The one released baseline that prints a fitted slope
  to every digit (`examples/numerics/random.helix`) moved in its last digit, to the
  correctly rounded exact answer (0.12 ulp from it, where it was 0.88 — recorded in
  `tests/compat/MIGRATIONS.md`).
- **A fit no longer depends on the units of its predictors.** The normal equations refused
  any pivot below an absolute `1e-12`, so `multiple_regression([[1e-7, 2e-7, 3e-7, 4.5e-7]],
  y)` was "undefined … collinear predictors" while the same data in plain units fitted. The
  rank test is now relative to the largest diagonal of `R`.

### Performance

- **A regression costs about three and a half times what it did** — 12 → 42 µs for 200
  points and five parameters, of which the refinement is about half. That is the price of the digits above,
  paid deliberately; the repository's model-selection examples run in the same time as
  before, being dominated by everything else they do.

## v0.11.0 — 2026-11-04

### Added

- **`@name` pins the column in every column-name position, and a `with` or `agg` key can say
  so: `df.with({@name: e})` (ADR 0054).** Since v0.10.0 a String binding in scope names the
  column wherever a frame verb expects a column's name — `sort`, `select`, `group`, an
  aggregation's value, `column`, `unique`, `rename`, a join key, a `with` key — and `@name` was
  the way back to the column literally called that. `column`, `unique` and `rename` refused it
  ("found a value of type Record"); they take it now. A `with` key had no way back at all: with
  `name = "Ada"` in scope, `P.with({name: "z"})` defines a column called `Ada` — the binding
  winning, as it should for a library's parameter — and there was no spelling for the column
  called `name`. `{@name: "z"}` is that spelling, in `with` and `agg`; an `@` key anywhere
  else is a parse error, and one that reaches a `with` whose receiver is not a frame is refused
  at run time rather than becoming a field called `"@name"`. And `helix check --lint` now notes
  a top-level String used as a bare `with`/`agg` key — the script shape of that capture — while
  staying silent for function parameters, function bodies and anything a lambda or `let`
  rebinds. ADR 0054 also records the v0.10.0 rule itself, which until now lived only in this
  file and a corpus comment.

- **A PostgreSQL result larger than memory is read a page at a time: `cur = c.cursor(sql,
  params?, batch?)`, then `cur.next()` for each page (ADR 0044 addendum).** The statement is
  prepared, planned and bound exactly as `query` binds it — the same rows in the same order,
  the same plan, the same formats — but to a named portal on the server, Executed for `batch`
  rows (10 000 unless said) at a time: one round trip a page, and nothing read that was not
  asked for. The end is an EMPTY frame with the result's columns, answered again by every
  later `next()` at no round trip — so `fn drain(cur, n) = let page = cur.next() in if
  page.count() == 0 then n else drain(cur, n + page.count())` reads everything. A portal lives
  inside a transaction: on the connection's own value the cursor has one of its own, begun in
  the round trip that reads the first page, committed after the last, rolled back if the value
  is dropped before then (the connection answers nothing else meanwhile, and says so); on a
  transaction's value it reads inside that transaction, which keeps answering statements
  between pages. `timeout=` bounds each page, not the whole cursor. A page that fails ends the
  cursor and frees the connection, and so does a COMMIT that fails after the last page — raised
  by that `next()`, because over a statement that writes it undid what the pages said.
  `type_of(cur)` is `"Cursor"`, and it answers `next()` and nothing else. Live against
  PostgreSQL 17: a million rows in ten pages cost 0.79x the whole read, in a hundred
  pages 0.89x — a page's price is its round trip.

- **Positional destructuring, `[a, b] = xs` — in `let`, in a `do` block, after `where` and as
  a statement (ADR 0053).** `a, b = pair` had unpacked a tuple or an array as a top-level
  statement since the beginning, and nowhere else; records had all four positions since ADR
  0046. Now `let [a, b] = p in …`, `do { [h, ...t] = xs … }`, `… where [x, y] = v`,
  `[person, posts] = db.query([q1, q2])`, with `mut` and `export` as for any assignment, and
  a trailing `...rest` that takes what is left (an array's rest is an array, a tuple's a
  tuple). The value is a tuple or an array of exactly as many parts as the pattern names —
  the wrong length is an error, as it always was for `a, b = …` and as `xs[5]` is — and the
  same sentence on every engine. The checker types a tuple's parts one by one (`[n, s] =
  (1, "x")`: an Int and a String), refuses a tuple of the wrong length before anything runs,
  and with it `p[0]` on a known tuple is that element's type and `p[2]` on a pair is refused
  at check time. The bare statement `a, b = xs` is now the same form under the hood: one
  desugar, one node (`Expr::Part`), and the separate statement node, VM op and checker arm it
  had are gone. `(a, b) = t` is refused with a hint naming the brackets; nested patterns are
  not a thing. Pinned by `positional_destructuring_binds_by_position_in_every_form` and the
  corpus program `arr_destructure`.

- **A PostgreSQL login is bound to the TLS session it runs over (`SCRAM-SHA-256-PLUS`).** TLS
  proves the other end holds a certificate issued for this name, SCRAM proves it knows the
  password, and neither proves they are the SAME other end: a relay holding a mis-issued
  certificate terminates TLS, passes the SCRAM messages through untouched, and both checks
  pass. The client now signs a hash of the certificate it was shown into the SCRAM transcript
  (RFC 5929 `tls-server-end-point`), the server compares it with the one it presented, and a
  relay makes the proof fail. No round trip, one hash, on by default — and not something the
  network can switch off: a client that could have bound and was not offered the chance SAYS
  so in the exchange, and a server that did offer refuses. `channel_binding=require` refuses
  to log in unbound (saying why); `channel_binding=disable` is for a connection a proxy
  re-encrypts on purpose, where a bound login can only fail — and the error that ends such a
  login names that spelling. A certificate whose signature names no hash (Ed25519) has no
  binding defined and logs in unbound. Verified live against PostgreSQL 17, and in the gate:
  a fake PostgreSQL behind real TLS performs the server side of SCRAM independently of the
  client. `scram.rs`, which had no tests, now reproduces RFC 7677's published exchange.
  (ADR 0044's last security "honest cost".)

- **Several PostgreSQL statements share one round trip: `c.query([q1, q2, q3])`.** The
  2026-09-20 profile said where a small query's time is: 7–13 µs of this client's code inside
  a 150–190 µs round trip. Nothing done to one statement makes a page of five queries faster;
  sending the five together does. `query` and `execute` take an ARRAY of statements — each a
  SQL String or the record `{sql, params}` a query builder renders to — and answer an Array of
  frames (or of `{affected, rows}`), in order. Measured live on PostgreSQL 17: five lookups by
  primary key 998 → 281 µs (3.6x), a page of three different queries 682 → 347 (2.0x), a
  "flight" of one exactly what the statement costs alone. Each statement is framed as it would
  be alone — prepared once, described once, fixed-width columns in binary — and ONE Sync ends
  them, which makes a flight one transaction without anyone saying `begin`: every statement
  takes effect or none does, and an error names the statement it belongs to (`statement 2 of
  3: …`). IT CANNOT DEADLOCK: written first and read afterwards, a request larger than the
  socket buffers against an answer larger than them stops both ends for ever (the server
  blocked sending, the client blocked writing); a flight goes out on a socket that does not
  block, what comes back set aside as it arrives — under TLS by driving the record layer
  directly. Verified with 7 MB out against 14 MB back, in the clear and under TLS. Two things
  the live server taught that the fake one had wrong: after `DEALLOCATE ALL` EVERY name of a
  flight is stale, so a stale name makes the flight forget (and close) all it binds and go
  again once; and a `COPY` followed by other statements makes a real server END THE CONNECTION,
  so a flight containing one is refused before anything is sent. The gate also gained its
  first TLS data-path tests: a certificate made at test time, rustls's own server as the peer.

- **How long a PostgreSQL statement may take is the URL's to say: `?timeout=`.** The only bound
  was this client's own read timeout — thirty seconds of silence, not the caller's to move —
  so a statement that computes for 31 s before its first row could not be run at all, and one
  that outlived the wait was abandoned: the connection closed (its reply was still coming)
  and the server left working on an answer nobody would read. `timeout=N` asks the SERVER to
  end a statement that runs past N seconds (`statement_timeout`, in the startup packet, no
  round trip): an ORDINARY error — the server stops the statement itself, `57014`, the message
  says where the limit lives — and the connection carries on. `timeout=0` is as long as it
  takes. Saying nothing changes nothing, except that the error which ends that wait now names
  the way out. `connect_timeout=N` bounds the TCP connection (10). Every connection also asks
  the kernel to probe a peer that has been quiet for a minute (TCP keepalive; Unix), so "as
  long as it takes" never means "forever" when the host at the other end has gone. Verified
  live: `timeout=2` ends a 5 s statement at 2 s and the next query answers; `timeout=0` sits
  through 33 s.

- **An Array is a PostgreSQL parameter, and so is Bytes.** `c.query("select * from people
  where id = any($1)", [[3, 1, 2]])` binds the list as ONE parameter — one prepared statement
  for a list of any length, where `in ($1, $2, …)` is a different statement text for every
  count (so a different entry in the statement cache, parsed again each time the length
  changes) and fails outright past 65 535 values. The Array is written as the server's array
  literal: numbers and booleans bare, `missing` as the bare word `NULL`, and a String ALWAYS
  quoted with `\` and `"` escaped — always, because a bare element is where the traps are
  (`NULL` would be a null, `a,b` two elements, `{` a nesting, leading spaces would vanish).
  It is data for the server's array parser, never SQL. Nested Arrays are further dimensions,
  to PostgreSQL's own six. Verified against the server's parser element for element — commas,
  quotes, backslashes, braces, the text `NULL`, empty strings, non-ASCII, a newline, a
  `missing` — and with 70 000 keys in one parameter. `Bytes` binds as `bytea` (hex). The field
  build's ORM carries this grammar in Helix today, with a fast path through `to_json` held to
  a careful slow one; it can now pass the Array.

- **A PostgreSQL transaction, as a value (ADR 0047 D5 — the open item since writes landed).**
  `tx = c.begin()` answers a connection value that speaks for the transaction: `tx.query`,
  `tx.execute`, then `tx.commit()` or `tx.rollback()`. ONE THAT IS DROPPED WITHOUT COMMITTING
  ROLLS BACK — values are reference-counted, so an error raised between `begin` and `commit`
  unwinds past `tx` and the rollback has been sent by the time a `try` around it answers. A
  function that begins, writes twice and commits therefore commits both or neither, with
  nothing to remember; the callback shape other languages need for that (`transaction(fn)`)
  is three lines of library over it, and `type_of(tx)` is `"Connection"`, so a model layer
  takes it unchanged. While a transaction is open its value is the only way into the session
  (a statement through the connection itself would land inside it silently, so it is
  refused); a transaction that failed cannot commit — the server answers `COMMIT` with
  `ROLLBACK` and no error, so `commit()` rolls back by name and raises; `begin("repeatable
  read")` on a read-only connection is how several queries see one snapshot; isolation is one
  of three fixed sentences, never caller text. Verified live on PostgreSQL 17 under the
  walker, the VM and the JIT.

### Performance

- **A string built in a record field is linear, on every engine.** A fold that carries a
  string beside other state — `reduce({s: "", k: 0}, (a, i) => {s: "{a.s}x", k: a.k + 1})`,
  the shape a fold of two values must take since `mut` is top-level only — copied the whole
  string every step: 6.8 s at n=512,000. So did the same record threaded through recursion
  (7.5 s). When the interpolation's head is the last read of that field on every path, the
  string is now taken out of the record (if nothing else holds it) and extended in place:
  0.14 s and 0.60 s (the tree-walker, which takes the same way: 7.7 s → 0.21 s and 8.4 s →
  0.35 s). Twelve ways the take could be observable — a kept init, a second read, a
  lambda, error order and more — print exactly what they printed before, on all three engines
  (`tests/corpus/str_field_take`; ADR 0029 amendment).

- **Draining a dict in a fold is linear, and a dict that is only overwritten no longer grows
  with its writes.** `remove` copied the whole map per call — 9.3 s to remove 32,000 keys one
  at a time, 17x per 4x the input — because a remove "cannot be an append" to the log `insert`
  writes. It can: it appends a tombstone now, and the same fold takes 0.15 s, on a bare
  accumulator or through a record field. And the log recorded every WRITE, not every key, so a
  ten-key counter, rate limiter or `last_seen` table kept every overwritten value alive: 687 MB
  after 4,000,000 inserts. At each power-of-two log length the dict now settles into a fresh
  map if half of what it holds is dead weight — 16 MB for the same run, and ~3x faster
  (0.81 s → 0.25 s at 1,000,000 writes, best of five interleaved) for no longer allocating it. A fold of distinct keys, where there is nothing
  to reclaim, keeps its peak memory and its time within noise. Answers are unchanged, on all
  three engines, byte for byte against the previous binary (`dict_log_tombstones` in the
  corpus). `helix check --lint` no longer calls a dict accumulated in a record field O(n²):
  through the same log it has been linear, and the note contradicted the runtime.

- **A PostgreSQL transaction's `BEGIN` rides with its first statement.** `tx = c.begin()` sent
  `BEGIN` in a round trip of its own; it sends nothing now, and the transaction's first exchange
  — a statement, a flight or a cursor — carries it. PostgreSQL takes a transaction's snapshot at
  its first statement, not at `BEGIN`, so it is the same transaction a round trip sooner:
  `begin`, one update and `commit` took 545 us and take 390 (paired median
  0.71). A transaction that sends nothing never reaches the server. And a name gone stale in
  a transaction's first exchange (a pooler's other backend, `DEALLOCATE ALL`) is now prepared
  again after a rollback — the transaction held nothing of the caller's yet — where it used to
  fail the transaction.

- **Building a text column hashes each cell once.** The native engine stores text
  dictionary-encoded, and every string column — `dataframe()`, `read_csv`, `read_parquet`,
  `to_dataframe`, a database result — is built by one hash-consing builder. Its index was a
  `HashMap<DictKey, u32>`, and std's map cannot look a key up by `&str` and insert an owned
  one on a miss without hashing twice (`get`, then `insert`), and a third time whenever the
  map grows, since it keeps 7 bits of a hash and recomputes the rest. For a column of distinct
  values — names, ids, free text — that was most of the work: 76 ns a cell. The index is now
  a `hashbrown::HashTable` of CODES that is handed each hash: computed once, equality a look
  at the dictionary, each entry's hash kept beside it so growth re-reads no string. 52 ns a
  distinct cell at 1 000 values, 49 where it was 94 at 100 000; a repeated value costs what it
  did. STILL SipHash under a per-builder random key — cells are data from files, sockets and
  strangers, and `foldhash`, 3 ns faster, says of itself that it does not resist an attacker
  who can observe timings. `hashbrown` is no new crate: it is what std's map is made of and
  was already compiled into every build. Found by following the PostgreSQL driver's profile
  into the engine: once a result was decoded in place, interning was what a text-heavy read
  had left. Numbers are in the commit.

- **A PostgreSQL result is decoded where it arrives, and a statement's columns are remembered.**
  Measured from outside the process first: a small query has 7–13 µs of client code in a
  150–190 µs round trip, so nothing was left there; a result of any size was HALF client —
  54 ns a cell, all of it allocation. Each message was a fresh `Vec`, each cell a `String`
  that a number was parsed out of in a second pass, and each text column was then interned by
  the engine, which hashed those strings and mostly threw them away. Now a message's body is
  lent from the read buffer (`Stream::next_msg`), numbers are parsed from those bytes into the
  vectors the engine keeps (`ColData::IntValid`/`FloatValid`), and text is interned as it
  arrives through the engine's own builder, moved to the seam for it (`backend::strbuild`,
  `ColData::StrBuilt`) — one allocation per distinct value, not per cell. And what a statement
  returns is kept with its name: from its second run the server is not asked to describe the
  result again, and `int2`/`int4`/`int8`/`bool`/`float8` cross in BINARY — the same values
  (`float8` text is exact from PostgreSQL 12, which is what binary floats are gated on;
  `float4` and `numeric` stay text, because `1.1` must not become `1.100000023841858`), minus
  the server printing every float as its shortest round-trip decimal, which was 250 µs of a
  1 000 x 4 float read and nothing a client could ever speed up. Live against PostgreSQL 17:
  1 000 rows x 7 mixed columns 701 → 546 µs, 1 000 x 4 `float8` 610 → 384, 10 000 x 7 5.61 →
  3.77 ms; small round trips unchanged. The remembered columns cannot go stale
  unnoticed — the server answers `0A000` rather than return a different shape, verified under
  a prepared `select *` for add, rename, retype, drop and widen. ADR 0044's addendum has the
  table and what was measured and declined (a 64 KiB buffer: 1.00x).

- **A PostgreSQL connection prepares each statement once (field build, §1.61).** Every query
  was Parsed from scratch as the unnamed statement, so the server parsed, analysed and
  rewrote the same text on every call — measured by the field build against pgx and GORM on
  one PostgreSQL 17 as the whole gap to GORM on a small query, 23–57 µs of a ~150 µs round
  trip, and one a library cannot close: SQL-level `EXECUTE p($1)` refuses a bound parameter.
  A connection from `postgres_open` now Parses each distinct text once under a name and only
  Binds and Executes it after that: at most 256, the least recently used closed in the round
  trip that parses its replacement. Invisible to a caller — a statement the server no longer
  has (`26000`) or whose result type changed under it (`0A000`) is prepared again once, a name
  a user's `PREPARE` already took (`42P05`) falls back to the unnamed statement, a text that
  does not parse is never remembered — and proven so against PostgreSQL 17, case by case. One
  exchange is also ONE write now, where Parse, Bind, Describe, Execute and Sync were five
  flushed writes: five syscalls, five segments, five records under TLS. And a result is READ
  THROUGH A BUFFER: every backend message was two unbuffered `read` calls — its 5-byte header,
  then its body — so a 1 000-row result was ~2 000 syscalls, which, not text parsing, was
  most of what that read cost against pgx. The one-shot verbs keep the unnamed statement and
  gain the buffer and the single write. Numbers are in ADR 0044's addendum and the commit. Pinned by
  `a_connection_prepares_a_statement_once`, `a_statement_the_server_forgot_is_prepared_again`
  and `the_least_recently_used_statement_is_closed_when_the_cache_is_full`, against a fake
  server that now knows statement names, `Close` and how to forget.

### Fixed

- **`helix check` no longer refuses a runnable `concat` of mixed element types.** The
  checker typed `xs.concat(ys)` as an array of `xs`'s element type, ignoring what the
  arguments add, so `a.concat([{inner: a}])[3].inner` on an Array of Strings was "a value
  of type String has no field `inner`", and `[5].concat(["s"])[1].upper()` was "an Int has
  no method `upper`". Because `helix run` checks first, those programs never ran on any
  engine. The element type is now the join of the receiver's and every argument's (a real
  mix is `Unknown`), and a same-typed concat keeps its precision:
  `["a"].concat(["b"])[0] + 1` is still refused. A sweep of the other constructs that merge
  values (`if`, `match`, array and record literals, tuples, `reduce`, `scan`, `map`, dicts)
  found no other false positive. Pinned by `tests/corpus/concat_mixed_types` and
  `concat_joins_every_arguments_element_type`.

- **Recursion to the depth limit answers on the tree-walker whatever the function's
  shape.** The walker recurses on the native stack, and one Helix call costs it 3.8 KB to
  13 KB there depending on the function's shape — not the ~1 KiB the stack sizing assumed.
  So with the fixed 128 MiB stack, a recursive call inside a record literal, an array, a
  `map` callback or a few nested parentheses died of SIGABRT short of the 20,000-call limit
  (they need 143 to 247 MiB), where the VM and JIT answered; a debug build aborted
  `examples/language/recursion.helix`. Every walker call now checks the stack it has left
  and continues on a fresh segment below a red zone (`stacker`, already in the tree through
  polars), so recursion reaches the same limit with the same error on every engine, even at
  `HELIX_STACK_MB=2`. Pinned by `recursion_to_the_depth_limit_answers_on_every_engine_and_stack`.

- **A value that holds its own buffer no longer leaks.** A dict's log and a shared array's
  buffer keep values behind a shared, mutable cell, so `d.insert("self", d)` — or the same
  through a record, a closure, or two dicts holding each other's older views, or
  `a.concat([a])` for an array of strings — stored an `Rc` to the buffer inside it: a
  reference cycle no drop frees. 0.4 to 1.8 KB leaked per call on all three engines (a dict
  holding itself, 100k → 400k calls: 103 → 375 MB peak). Such an append now takes the copying
  path (`value::reaches`, a budgeted scan with a per-buffer "may hold a view" flag so plain
  shapes are skipped in O(1)): every answer identical, memory flat at 19 MB, and the dict and
  array benchmarks within noise. `docs/memory-safety.md`, which called such cycles
  "structurally impossible" because it found no interior mutability in `src/`, now says
  where the interior mutability is and what keeps it acyclic. Pinned by
  `a_value_holding_its_own_buffer_is_freed` and `tests/corpus/no_rc_cycles`.

- **The example-parity gate checks exit status and all three engines.** `scripts/vmparity.sh`
  compared the default engine's combined output with the tree-walker's and nothing else: an
  example that exited 0 on one engine and 42 on another passed, as did one that failed the
  same way everywhere, and the VM never ran (found by an outside review, which reproduced it
  with a stub binary). Every runnable example must now succeed, and the JIT, the VM and the
  tree-walker must agree on output and exit status; both stubs now fail all 46 examples.

- **The README's claims match the evidence.** Its benchmark table had drifted from the
  results file it cites (k1 quoted at 0.08 s against C's 0.11 s where the file says 0.25 s
  against 0.30 s, and four other rows); it now copies `bench/kernels/RESULTS.md`'s single run
  (2026-08-13, `3f91177`) with all ten kernels, its date and commit, and a count taken from
  those rows. "Proven bit-identical" is "differentially tested", with what that evidence
  covers; and "runs at C speed" / "at or beyond single-threaded C" is "within a small factor
  of single-threaded C", which is what the table shows.

- **Dependencies with published vulnerabilities are updated, and `cargo audit` is green
  again.** `rustls` 0.23.40 → 0.23.46, `rustls-webpki` 0.103.13 → 0.103.16 and
  `webpki-roots` 1.0.8 → 1.0.11 — the TLS under every `http_get` and `postgres_open`, which
  carried four advisories including a ServerHello that could downgrade later connections'
  key exchange (RUSTSEC-2026-0349) and certificate verification that could accept distrusted
  intermediates (RUSTSEC-2026-0382) — plus `h2`, `quinn-proto`, `tokio`, `zstd`/`zstd-safe`/
  `zstd-sys` (memory-safety advisories published 2026-10-16), `anyhow`, `event-listener`,
  `memmap2` 0.9 and two yanked crates. Every update is semver-compatible and resolves under
  the declared `rust-version` (1.96). What `cargo audit` still reports is three warnings it
  already allows: two unmaintained crates, and `memmap2` 0.2.3, which a dependency pins to an
  old major version.

- **A `--features python` build compiles again.** `ArrayData::Shared` — the append-only
  buffer an accumulated array lives in — had no arm in the CPython conversion, so the python
  build has failed to compile since that buffer landed. CI's job for it was red; it crosses
  now as the values it holds, the way a lazy `zip` does.

- **A CSV the reader refuses says what to do about it.** An empty file, an unterminated quoted
  field, non-UTF-8 bytes and a duplicate column name each stopped with an error and no
  `help:` line — 61 of the newcomer programs in `scripts/stranger.py` ended there. Each now
  carries one (a quote inside a quoted field is `""`; re-encode, or `read_bytes(path)`; a
  header line is required; rename one of the duplicate columns), and the stranger ratchet's
  baseline tightens from 303 to 265.

- **`- -9223372036854775808` is i64::MIN, not an internal error, in a debug build.** The
  parser folds a minus into an integer literal, and the one integer only writable negatively
  folds to i64::MIN; minus THAT was folded with a plain `-`, which wraps in a release build
  and aborted a debug one ("internal error … attempt to negate with overflow"). It wraps now,
  as `-x` always has at run time. Seven differential fuzz tests hit it in the dev-profile
  test run CI performs — a run nothing had reached since the python step began failing.
  Pinned by the corpus program `neg_min_literal`, which fails on the previous code in a
  debug build.

- **CI is green on the current toolchain.** Clippy 1.99 flags passing a closure by reference
  where it is already a function value (17 sites in `src/pg/mod.rs` and `src/writers.rs`) and
  `chunks_exact(3)` where `as_chunks::<3>()` says the same at compile time (`Dna.codons`).
  And `fold::tests::what_the_sandbox_refuses_stays_a_call` recursed 1,000 deep on a test
  thread's 2 MiB stack, which an unoptimized build overflows — a SIGABRT that ended the
  dual-engine test run CI performs in the dev profile, unseen because the python step before
  it had already failed. It runs on the stack `main` gives evaluation now.

- **Transaction control is never a cached name: a `commit` could fail, and strand its
  connection, after `DEALLOCATE ALL` or a pooler's backend switch.** `begin`, `commit` and
  `rollback` went through the prepared-statement cache like any statement, and a cached name can
  go stale. Inside a transaction a stale name cannot be prepared again — the error fails the
  transaction — so a stale COMMIT lost the transaction's work and left the session in a failed
  transaction nothing on the connection could end: the next query answered `25P02` and
  `begin()` was refused. Found live while building the cursor, whose own `rollback` hit the
  same thing. Transaction control now goes as the unnamed statement, which cannot go stale;
  `begin`, one update and `commit` measured 1.006x the parent's time, paired. Pinned by
  `transaction_control_is_never_cached`, shown to fail on the parent's code.

- **CI's `--no-default-features --features appliance` clippy job, red since 449f258.** The
  JIT's `**` host call was the walker's rule copied verbatim, and nothing referenced the copy
  in a build without the JIT. The rule is now ONE function (`interp::pow_rule` / `float_pow`)
  that the walker's scalar and array paths, the VM and the JIT's host call all decide by — the
  same bits wherever `x ** y` runs, and a kernel that cannot drift from the walker. The
  machine code of the evaluator and of the VM's loop is instruction-for-instruction what it
  was. And `cargo check --no-default-features` built with five dead-code warnings (an engine's
  fields and functions, in a build with no engine); it builds with none.

- **`postgres_open` tries every address a name resolves to.** It tried only the first, and
  `localhost` is two on most machines — `::1` first — so a server listening on IPv4 alone was
  "connection refused" by name and fine by number.

- **A Bool column holds `missing`, like the other three (field build §1.58) — and a nullable
  `boolean` from PostgreSQL is a Bool column, not text.** `dataframe({flag: [true, missing]})`
  was refused (`boolean column `flag` cannot contain `missing``) while `[1, missing]`,
  `[1.5, missing]` and `["x", missing]` were not, and a `boolean` column holding NULL came
  back from `query` as the STRINGS `"t"`/`"f"` — so a model declaring `bool?` rendered good
  SQL and could not hold its own rows. The engines never needed anything: `read_csv` had
  always built such a column from an empty cell, and `where` (three-valued: a missing flag is
  kept by neither `flag` nor `not flag`), `sort`, `group`, `unique`, `join`, `to_json` and
  the CSV and parquet round trips all handled it, identically on the oracle. What was missing
  was a way to SAY it at the seam a program builds frames through: `ColData::BoolValid`.
  Pinned by `tests/corpus/df_nullable_bool`, which the dual-engine diff runs too.

- **A PostgreSQL connection whose exchange did not finish is never used again.** A read that
  timed out, a socket that dropped, a text cell that was not UTF-8 — each ended the read
  where it stood and left the server's remaining replies on the wire, with the connection
  still open: the NEXT statement on it would have read them as its own rows, silently. An
  error the server reports is now read to `ReadyForQuery` and the connection carries on; a
  cell that is not its column's type is reported after the rest of the result has been read;
  and a failure that leaves the protocol state unknown closes the connection, so every later
  call says `this connection is closed — an earlier statement on it failed with: …` instead
  of touching the socket. A timeout says `the server did not answer within 30 s` where it
  said `Resource temporarily unavailable (os error 11)`. And `execute("copy t from stdin")`,
  which makes the server wait for rows this connection cannot be handed, is refused the
  moment the server asks — an ordinary error at once, where it was the whole 30 s and then a
  dead connection. Pinned by `a_connection_whose_exchange_did_not_finish_is_never_used_again`,
  `a_bad_cell_is_an_error_and_the_connection_carries_on` and
  `a_copy_from_stdin_is_refused_at_once_and_the_connection_carries_on`; all three verified
  against a live PostgreSQL 17 as well.

- **A call through a record built at run time was never specialized, and `P = People.on(db)`
  is exactly that (field build, §1.62).** The API an ORM recommends — bind the connection
  once, call verbs on the result — paid four to five times what the unbound model paid:
  `People.on(runtime).sql(spec)` 4.95 µs against `People.sql(spec)`'s 0.9. The load-time
  sandbox can never hold `P`, since `db` is I/O, so `P.sql(spec)` stayed a dynamic method call
  and nothing about `spec`'s shape was used. The initializer is now evaluated ABSTRACTLY
  (`src/fold/bound.rs`) — over values the sandbox holds, records built symbolically, the
  program's own functions followed, everything else unknown — to find which closure a field
  is CERTAIN to hold: `sql` arrives through the spread of the held model and nothing later
  overrides it, so it is the model's own closure whatever `db` is. The CALL is devirtualized to
  the same function `People.sql(spec)` becomes; the record `P` is never rewritten, because
  `People.sql == P.sql` is `true` in Helix and an optimization may not change that. Their
  reproducer's fourth row meets its first. Also: a capture hoisted for a devirtualized closure
  is held by the sandbox at once, so the FIRST call site to reach a closure is inlined to its
  constant as the later ones always were. Pinned by
  `a_call_through_a_record_built_at_run_time_is_devirtualized_and_the_record_untouched` and
  `a_bound_model_renders_the_same_on_every_engine` (`M.sql == B.sql` on every engine, each
  pass off).

- **Specialization stopped four calls from the call site, recursion included, and what it
  made there depended on which call the walk met first (field build, §1.63).** A depth cap of
  four charged a recursion a level per tree level, so a library's helper chain — `M.sql ->
  sql -> _sql_lean -> _where -> _psql` — put a predicate's leaves out of reach: a two-comparison
  render cost 4.94 µs where a standalone renderer of the same tree folded to 1.04. And the
  clone memo carried no depth, so a clone first made deep — its inner calls left generic —
  was what a later shallow site reused: adding a never-called function changed a live call
  from 1.9 µs to 1.0. A recursion spends no depth now (the once-per-chain rule, not a count,
  is what ends it), the cap is a sanity ceiling of sixteen distinct frames with the node
  budget as the bound, the memo is consulted before the ceiling, and each entry carries the
  depth it was made at and whether the ceiling cut it short, so a shallower site remakes a
  clone that had less room — and only that one: a clone not cut short is made once. Their
  reproducer's five rows fold alike now. Four documents that disagreed with the code are
  corrected: ADR 0050's statement of where the fold runs (after the checker and BEFORE the
  receiver-directed rewrite), ADR 0051's and the plan's caps, and a test comment. Pinned by
  `a_recursion_spends_no_depth_so_a_deep_chain_still_folds`,
  `a_clone_made_deep_is_remade_for_a_shallower_site` and
  `a_deep_chain_renders_the_same_on_every_engine`.

- **`helix fmt` wrote `{...a,...b}`.** "Nothing hugs a `...` on either side" is right for the
  spread's operand and was also applied to the gap before it, so a spread that was not first
  in its brace lost the comma's space — `{...a, ...b}` and `{x: 1, ...r}` were "unformatted".
  It went unseen because the only formatted spread in the tree came first, until v0.10.0's
  release-claims program wrote two: that file is added by the release commit, after the gate
  has run, so the release gate never formatted it and the first gate afterwards failed on it.
  A comma before a spread keeps its space now, and `docs/RELEASING.md` says to run `helix fmt
  --check` on the claims program before the release commit. Pinned in the formatter's own
  table (`a_match_body_and_a_try_are_not_a_record_and_a_call`).

## v0.10.0 — 2026-09-14

### Added

- **Reductions along an axis on the tape, and `reshape`/`flatten`.** A tracked tensor
  answered `sum()` and `mean()` whole; `variable(x).sum(1)` was "`sum` takes no arguments
  on a tracked value", so a row-wise softmax — batched cross-entropy, attention — was one
  `sum` away from differentiable (a field build's finding, after `gradient(loss, w)` on a
  tensor leaf trained a 66 049-parameter network in less time than the scalar tape needed
  for 41). `sum(k)`, `mean(k)`, `max(k)` and `min(k)` carry gradients now — the forward is
  the plain tensor's; the backward puts the axis back: a lane's gradient to every element
  (`sum`), over the lane's length (`mean`), or all of it to the lane's first extreme
  (`max`/`min`, ties-to-first as the whole-tensor pair). `reshape(shape)` and `flatten()`
  join the tape as metadata, the gradient reshaped back, so `exp(x) / exp(x).sum(1).reshape([n, 1])`
  is a differentiable row-wise softmax. On a tracked tensor an integer argument to
  `max`/`min` is an axis, as on a plain one; a number or tensor is the elementwise twin
  (`v.max(2.0)`, `max(v, other)`). Pinned by the tape's unit tests and
  `axis_reductions_carry_gradients_on_every_engine`. Along the way the panicking-call
  ratchet learned that an inline `#[cfg(test)]` module is test code: it had counted
  `vm.rs`'s tests as sixty-two of its sixty-five budgeted calls, and four budgets fell to
  their true counts.

- **A column expression is a value (ADR 0052).** `@age > lo and @city == c` — how a frame
  verb's condition was always spelled — is a value anywhere else: the record that describes
  it, `{kind: "bin", op: "and", left: {kind: "bin", op: ">", left: {kind: "col", name: "age"},
  right: {kind: "lit", value: lo}}, right: …}`, node for node the frame engine's own grammar
  (`col`, `lit`, `bin`, `not`, `neg`, `is_missing`, `is_nan`, `is_finite`, `str`). A library
  reads it like any record — an ORM renders `age > $1 and city = $2` and binds the values —
  and a frame verb takes it back through a name: `p = @age > lo` then `df.where(p)`, with the
  frame's own checks. The specializer (ADR 0051) sees the shape, so a library's rendering of
  a condition is a load-time constant and only the values are work; a helper whose clone
  reduces to a record or array literal with nothing to run in its leaves is inlined at its
  call site with the arguments in for the parameters, so a recursive renderer's `{s, n, ps}`
  results compose at load time. The field build's `{"age >": 30}` (a dict, opaque to the
  specializer) and `[["age", ">", 30]]` were the same condition rebuilt by hand; both stay
  valid. The argument list of a frame verb's NAME stays the frame's on any receiver — a
  record's `where` receives a predicate through a binding — and a program that relied on
  `@age > 30` outside a frame verb being a check-time error no longer sees one (none could
  run). The inlining reaches the field build's existing spellings too — their clause builders
  return `{s, n, ps}` records — measured on their harness, the previous commit's binary
  against this one, both fresh, interleaved, min of three: `where eq` 2.039 → 0.830 µs,
  `delete` 1.857 → 0.780 µs, `update` 1.842 → 1.693 µs, `OR two branches` 6.129 → 5.775 µs,
  `prepared bind only` 0.252 → 0.230 µs, the rest within noise, statements identical, `check`
  of the harness 19.7 → 20.2 ms. `helix doc column` has the encoding. Pinned by the `predicate` module's tests,
  `a_predicate_at_a_call_site_renders_to_its_text`,
  `a_column_expression_is_a_value_on_every_engine` (three engines, each pass off) and the
  corpus program `predicates_are_values.helix`.

- **An array literal at a call site is knowledge its elements carry into the callee (ADR
  0051, field build §1.50a).** `sql({order: ["-age"], any_of: [{city: v}, {age: w}]})`
  says how many elements `order` and `any_of` have and what each one is, so inside the
  clone a comprehension over them is unrolled — `order.map(_ord1(m, it))` over the strings
  the site wrote, `any_of.reduce(…)` over `any_of[0]`, `any_of[1]` whose shapes reach the
  clause builder they are handed to — the same idea one level down. A call of the
  program's own function with literal arguments is evaluated where it stands, so the
  unrolled map is the array of what `_ord1` answers, and a method on a name bound to a
  literal — the `join` over that array — is the method on the literal. A clone that
  reduces to one of its parameters or to a literal is not kept: the call site becomes the
  argument or the literal, so a validating wrapper (`_wants_rec("page", p, eg)` is `p`) is
  seen through and a clause builder that became `["city = $1"]` is that array where it is
  called; the alias a `let` then binds is the name it aliases. And a name an expression
  binds itself — a lambda's parameter, the `it` of a method's body — is the sandbox's own,
  so `["page"].all(SPEC_KEYS.contains(it))` folds; no comprehension with a parameter ever
  had. `order by`, `any_of` and `page` clauses render as constants now, as `where` did.
  Pinned by `an_array_literal_at_a_call_site_reaches_the_comprehension_inside`,
  `a_clone_that_is_its_parameter_or_a_literal_is_inlined`,
  `a_comprehension_with_a_parameter_over_a_literal_receiver_folds`, and
  `element_knowledge_reaches_a_comprehension_on_every_engine` (three engines, each pass off).
  Measured on the field's harness, the budget commit's binary against this one, both built fresh, interleaved, min of three runs of its median of 5 trials of 2 000: `order+limit+offset` 2.698 → 0.702 µs, `OR two branches` 7.666 → 6.454 µs, `keyset cursor` 4.848 → 1.600 µs, `page offset` 1.326 → 0.682 µs, `where eq` 2.498 → 2.118 µs, `where+limit` 3.170 → 2.684 µs, `update` 3.302 → 1.933 µs; `helix check` of the harness 18.4 → 19.7 ms; the rendered statements identical.

- **`HELIX_FOLD_DUMP` shows what the load-time passes made.** `HELIX_FOLD_DUMP=sql$ helix
  run app.helix` prints, on stderr, every clone, seen-through closure and hoisted capture
  whose name contains `sql$`, as the tree the compiler will see; `1` prints all of them and
  `all` the whole program, rewritten call sites included. `jit-explain`'s twin for ADR 0050
  and 0051 — it is what found the field build's starved call sites (§1.50). Documented with
  the other switches: `helix doc HELIX_FOLD_DUMP`, and the reference's environment section.

- **A function is compiled for what its call site knows (ADR 0051).** A call passing a
  record literal — `M.sql({where: {city: req.city}, limit: 10})`, the values still from the
  request — a top-level name the load-time sandbox holds, or a scalar literal, is pointed at
  a clone of the callee made once for exactly that, in which every question the shape or the
  constant answers is answered in place (`spec.limit?` is `missing`, `spec.keys()` a literal,
  the model's `m.table` its string) and which the fold then reduces to the work the runtime
  values need. A method through a record built at load — the object API a library closes
  over a model — becomes a direct call of the closure it holds, so the rule reaches it. The
  clone is then reduced as far as what is known reaches: a sub-expression closed under the
  sandbox is evaluated where it stands, a `map` or `reduce` over the one-element array a
  shape's `items()` produces is unrolled, a lambda applied to known arguments becomes a
  `let`, a tuple bound by one answers `c[0]` and `c.count()` — so the text of a where clause
  is a constant and only the value's parameter is work. The field build's rendered query: `where eq` 5.362 → 3.542 µs, `where+limit` 5.531 → 4.831 µs, `OR two branches` 10.260 → 8.485 µs (min of five trials of 2 000). `HELIX_NOSPECIALIZE=1` is the A/B switch.
  Along the way the fold learned literal receivers, operators on literals, fields of held
  records, interpolations of held names and the branch a literal condition selects — and a
  name bound locally is never the global of that name.

- **A pure call with literal arguments is evaluated when the program loads (ADR 0050).** A
  call to one of the program's own functions whose arguments are literals — or names bound to
  literals at the top level — is evaluated once, in a sandboxed tree-walker, and replaced by
  its value's literal; so is a call through a function-valued field of a record the sandbox
  holds, `User.sql({where: {city: "oslo"}})`, a library's object API. The field build measured
  its render at 4.2 µs whether the spec was literal or computed, and every spec key the library
  grew taxed every query that ignored it (field build, 1.46a; the user's decision): a literal
  render costs nothing at run time now. Purity is decided by running, not by analysis: the
  sandbox refuses an impure builtin, any authority, a Python object, a frame, a name it does
  not hold, a write to a mutable global, a recursion past 256 and more work than a budget —
  what a loop, a method or a builtin is handed or produces — and a refusal leaves the call
  exactly as written — a fold never changes what a program computes, only when.
  A raise the program would meet unconditionally at the top level — a `limit: "1; drop"` the
  library refuses — is reported before anything runs, as a type error is, and `helix check`
  sees it; under `if`, `match`, `try`, a lambda or inside a function the call stays and raises
  at run time as before. Pinned by the `fold` module's tests and
  `constant_folding_is_invisible_except_where_it_refuses_early` (three engines).

- **More than one `...spread` in a record literal, later ones winning.** `{...A, ...B}` was
  refused ("a record update takes one `...spread`, not two"), so two independent query fragments
  — Eloquent's scopes, GORM's chained conditions, here just records — could not be merged, and
  there was no workaround: `Record` has no `merge`, and `items().concat(…).to_dict()` answers a
  Dict, a different type in sorted rather than written order (field build, 1.49, found by
  writing ordinary ORM code). A record update is now its PARTS in written order — the spread
  first, then any number of spreads and named fields — each spread contributing a record's (or
  a dict's) fields, each named field one value, a later part winning, which is what
  `{...base, field: value}` already meant for a field. Both engines fold the parts through one
  routine; the VM batches named fields into the existing `UpdateRecord` (a single-spread program
  compiles exactly as before) and emits `SpreadRecord` for each further spread; the checker
  merges known shapes in order, so a typo after a merge is refused, and answers an open record
  once a spread's shape is unknown. A field named twice in one literal is still refused; a
  spread that is not first still is. The reference gained a `spread` entry (the form had none).
  Pinned by the corpus program `record_spreads` (three engines),
  `record_spreads_apply_in_order_on_both_engines`, `two_spreads_merge_their_shapes_later_winning`
  and `two_spreads_merge_on_every_engine`.

- **`rec.map_values(f)` and `dict.map_values(f)`: the same keys, each value replaced.** The
  binder is the value; a second binder is the key, `(v, k) => …` (lodash's `mapValues`
  order), so `{id: "int", name: "text"}.map_values((v, k) => k)` turns a column spec into a
  record of column NAMES with the same shape — the one shape-preserving construction a
  library needed for compile-time column checking and did not have (field build, 1.44a's
  second half: `items().map(…).to_dict()` answers a Dict, a different type in a different
  order). A dict maps in key order; `missing` propagates; a bare function name is applied,
  `rec.map_values(upper)`; a same-named field does not shadow it — a record's own method wins
  over a field of the name, as `keys` does (ADR 0045's order: method, field, free fn). On both
  engines it is a keyed comprehension — the values, or
  `(value, key)` pairs, through the same binder loop as `map`, rebuilt under the original
  keys — and the checker types the body ONCE PER FIELD, so the result keeps the record's
  shape, a typo after it is refused before anything runs, and a body that fails for one field
  is refused in the body's own words. The shape rule (one argument; one or two binders) is
  one function the walker, the compiler and the checker share. Pinned by the corpus program
  `record_map_values` (three engines), `map_values_agrees_on_both_engines`,
  `map_values_types_the_body_once_per_field` and `map_values_keeps_the_keys_on_every_engine`.

- **A destructure may rename a field: `let {select: sel, limit} = spec in …`.** `{a: x}` was
  refused and pointed at `x = spec.a`; in the module that defines the verbs a spec names,
  `let {select} = spec` bound the Array over the function, so the query builder shaped
  exactly like ADR 0046's motivating example could not use the form (field build, 1.43). The
  rename is the same desugar with the binder chosen, in `let`, in `do` and at the top level.
  The reference gained a `destructure` entry (it had none). Pinned by
  `a_destructure_may_rename_a_field`; ADR 0046 addendum.

- **`to_int(s, base)`, `xs.corr(ys)` / `xs.cov(ys, ddof?)`, `df.records()` / `df.schema()`.** Four
  primitives the field's fifth report listed as absent, verified absent on main. `to_int("ff",
  16)` reads a string's digits in a base from 2 to 36 (a leading `-` allowed, a `0x` prefix
  refused), free and as `"ff".to_int(16)`. `corr` is the method spelling of `correlation`
  and `cov` takes the ddof `var` takes; a missing anywhere makes either missing. `records()`
  is the rows as records — the shape `to_json` serializes, without the round trip — and
  `schema()` is each column's name and Helix type (`Int`, `Float`, `Bool`, `String`,
  `Missing`), the same names on both frame engines. Pinned by the corpus program
  `df_records_schema` (three engines, both backends) and
  `the_pair_statistics_and_based_to_int_refuse_in_words`.

- **`group(@k).agg({n: count(), m: mean(@v), hi: max(@v * 2)})`, and grouped `median`,
  `first`, `nunique`.** A GroupBy computed one aggregate of one column per call, so the ordinary
  analytics query — count, mean and max of a group — was three group-bys and two joins (field
  build, 1.37). `agg` takes a record whose values are aggregate calls over column expressions,
  the syntax `where`/`with` already read, groups ONCE, and answers the keys plus one column per
  field in the order written; a field's name is the output column, under the column-name rule
  `with` uses. The doctrine is unchanged on both backends: `count` counts rows including
  missing, every other aggregate answers missing when the group holds one, a NaN propagates,
  groups come out in first-seen order. `first` answers the first row's value verbatim; `nunique`
  counts distinct present values. Pinned by the corpus program `df_group_agg` (three engines and
  both frame backends) and `group_agg_refuses_in_words`.

- **`Record`, `Dict`, `Tuple`, `Function` and `Any` are type names, a lambda's parameters
  take annotations, and `Int` means Int.** `fn f(x: Int)` was parsed and enforced all along,
  but only `Int`, `Float`, `Num`, `String`, `Bool`, `Array`, `DataFrame`, `Tensor` and `Dna`
  could be written — and every interesting parameter of a library is a record, a dict, a
  tuple or a function (field build, 1.45a). The four open kinds refuse a wrong KIND of
  argument at the call and stay open inside the body (fields, elements and methods answer as
  an unannotated parameter's do); `Any` is the permissive top, written down. `(x: Int) => x`
  annotates a lambda exactly as a `fn` (1.45b — the lambda parser already read the
  annotation and dropped it). And an `Int` annotation refuses a Float where the numeric
  tower waved it through: `type_of(1.5)` is `"Float"`, so static and dynamic agree; `Float`
  still admits an Int and `Num` both (1.45c). The `fn` syntax entry documents the names.
  Pinned by `annotations_name_every_value_kind`, `lambda_annotations_and_int_means_int` and
  `annotated_lambdas_and_open_kinds_run_on_every_engine`.

- **`xs.reduce(0, add)` and `xs.scan(0, f)` take a bare bound function.** The folding function
  is the second argument, and the bare-name rule (a bare bound name is the function it names)
  reached every single-function verb and `zipmap`'s pair but not the two folds: they were
  refused with "name both binders". The pair rule now covers them — `($za, $zb) => add($za,
  $zb)`, the same wrapper `zipmap` uses — on every engine. Pinned by
  `a_bound_function_is_the_folding_function_of_reduce_and_scan`.

- **`import lib.*`, and `import lib.* except {a, b}`.** Every export of a module, unqualified,
  minus the names declined — so a library that chains through unqualified imports (the only
  way a module's verbs reach method position) no longer costs an import list that grows with
  the library (field build, 1.27.3). The glob is still the caller opting in, in one place;
  two guards keep it honest: a glob name that is a builtin is refused unless the file also
  imports that name by itself (`import lib.{abs}` beside the glob) or declines it
  (`except {abs}`), and an `except` name must be an export. A glob that brings in nothing is
  refused; two globs supplying one name is the existing collision error, with `except` in the
  hint. `import lib.{a} as x` and `import lib.* as x` are refused in words (the names bind
  directly; before, the `as x` failed as the next statement). Pinned by
  `a_glob_import_brings_every_export_unqualified` and
  `a_glob_import_is_refused_where_it_would_surprise`; ADR 0019 addendum.

- **A default may be a literal container of literals** — `= {}`, `= []`, `= (1, 2)`,
  `= {retries: 3}` — on a `fn` and on a lambda. An options record could not have an empty
  default before, and there was no reading under which `{}` is not a constant. Anything
  not a literal inside is still refused, with the same sentence.

- **Lambda defaults, and function values that keep them.** `(x, n = 10) => x + n` declares
  a trailing default exactly as a `fn` does — a literal constant, defaults last, parsed by
  the same parameter parser — and a call short of the parameters by at most that many is
  padded at run time on every engine. The same padding gives a function VALUE its
  declaration's defaults: `h = g; h(2)` with `fn g(a, b = 5)` used to be refused for
  arity, because only a call BY NAME was filled by the parser. The checker knows the range,
  so `f()` is refused at check time in the runtime's words: `` `f` takes 1 to 2 arguments,
  got 0 ``. Zero cost on the equal-count path — measured, not assumed: 3M tail calls and
  2M calls under `HELIX_NOJIT=1` at 1.000× against a clean build of the previous commit,
  after a first shape that routed the equal case through a `Result`-returning helper had
  cost the tail loop 5–9%. The equal case is the one comparison it always was; only a
  short or long call enters a cold helper. Pinned by
  `a_lambda_declares_defaults_and_a_function_value_keeps_them` and the corpus program
  `lambda_defaults`.

- **PostgreSQL writes: `postgres_execute(url, sql, params?)`, and `postgres_open(url,
  "write")` with `execute(sql, params?)` on the connection** (ADR 0047). The answer is
  always `{affected, rows}`: the count from the server's completion tag, and a frame of
  what the statement returned — empty unless it has a `RETURNING`, which is how an inserted
  id comes back in the same round trip. Parameters bind as values, exactly as in
  `postgres_query`. A write is a different SESSION — the startup packet omits the read-only
  default only for one opened to write — and spends a grant of its own, `db-write`
  (`HELIX_ALLOW_DB=write`, or `db = "write"` in `[capabilities]`), alongside `net`: granting
  the network still keeps a program read-only against every database it can reach. `execute`
  on a read-only connection is refused before a byte is sent, with the spelling that opens a
  writable one. One statement is one transaction; a transaction spanning statements is the
  open item.

  Verified here against a fake wire server that checks what the client sends — the
  read-only parameter present for a query, absent for a write — and answers rows and a tag;
  the gate now builds `--features postgres`, so those tests run in every gate (they were the
  one feature whose tests ran nowhere). Live verification is the field build's.

  ```helix
  db = postgres_open(url, "write")
  db.execute("insert into people (name) values ($1) returning id", ["Ada"]).rows
  postgres_execute(url, "delete from people where age < $1", [18]).affected
  ```

- **Record destructuring: `let {where, limit} = spec in …`** — and `{where, limit} = spec`
  inside a `do { }` block or as a top-level statement, where `mut` and `export` apply per
  field (ADR 0046). One binding per named field; an absent field is
  `missing`, the answer `get` gives, because a spec record's fields are optional by nature.
  The reads are field reads — one symbol scan per name — not `get` dispatches: a renderer
  that read six keys through `Record.get` per call (38% of the call, a field report
  measured) reads them in one line and one scan each. The checker refuses a name a KNOWN
  record cannot have (`record has no field `limt`` — `did you mean `limit`?`), both layers
  refuse a receiver without fields in one sentence, and `{a: x}` is refused with the
  spelling that does what was meant. Pinned on both DataFrame backends by the corpus
  program `rec_destructure`.

  Measured on one binary, interleaved min-of-7, 2M calls, six lookups of which three are
  present: **392 → 358 ns per call (1.10×)**. Honest reading: on a three-field record the
  `get` dispatch itself is ~40 ns, so the 38% a field profile attributed to six of them
  must come from a different shape (larger records, or dict-backed specs) that this
  measurement does not reproduce. The line is the point; the speed is a bonus.

  ```helix
  fn render(spec) = let {where, limit, order} = spec in …
  render({where: "id = $1"})     # limit and order are `missing`
  ```

- **`rec.f(args)` calls a function held in field `f`.** Both halves refused it — with a
  hint that said, in its own words, "the object-API spelling `r.go(3)` is what everyone
  writes first". The language knew what people wanted and declined it; it was the single
  rule blocking `User.find(1)` in a library without importing every verb.

  ```helix
  w = {f: (x) => x + 1}
  w.f(1)        # 2 — used to be: `f` is a field of this record, not a method
  (w.f)(1)      # 2 — still valid, the same call
  ```

  **Precedence is the whole decision, and it was already settled by construction.** The
  five real Record methods are matched *before* the field fallback in both halves, so
  `{get: f}.get(k)` keeps its meaning. The order is: a real method, then a function-valued
  field, then a free `fn` of that name (UFCS) — a field is more specific than a free name,
  so it wins that tie. Each boundary is asserted from both sides, because the failure on
  either side is silent.

  Engines: the walker calls the `FuncVal` through `call_function`; the VM extracts the chunk
  index and upvalues from a `VmFunc` or a `Closure` and pushes a frame — `Op::CallValue`
  step for step, minus the function value on the stack. A capturing lambda is the second
  VM path and is tested as its own case. Arity is checked at run time exactly as for
  `(rec.f)(args)`: the checker's record arm receives no argument types, and checking there
  for one spelling would make the two spellings disagree.

- **`Dict.get(k, default?)`**, the shape `Record.get` has always had. Two sibling types
  answering the same question, and only one of them could say "or this instead" — so
  `?? default` was a workaround for something the other simply had. Reported from the field
  alongside an ORM build.

  **Absence is not a missing value**, on both types: a key that is PRESENT with a `missing`
  value answers `missing`, not the default. Getting that wrong would launder a real
  `missing` in the data into a caller-chosen number, which is the ADR 0001 distinction
  `expect` exists to make loud. Both edges are asserted on both types, so they cannot drift
  apart.

### Changed

- **`std()`, `var()` and `cov(ys)` are the sample estimate by default (ADR 0049).** Two
  defaults disagreed inside one language: the array verbs divided by n while the grouped frame
  `std(@col)` divided by n − 1 on both backends, so the same column answered two numbers (the
  field build's population-versus-sample question; the user's decision). Everything that
  computes a spread now divides by n − 1 — `std`, `var`, `cov`, `summary().std`, `zscores()`,
  `normalize()`, `standard_error()`, `coefficient_of_variation()` — the pandas, R and Excel
  default and the one the grouped verb always had; `std(0)`, `var(0)`, `cov(ys, 0)` are the
  population's. A spread over one value is `missing`, never an error (the answer a one-row
  group already gave; the old "needs more than 1 value(s)" refusal is gone). Pinned by
  `the_sample_estimate_is_the_default_on_every_engine` (three engines) and the corpus program
  `df_records_schema` (both frame backends).

- **`/` is IEEE 754 division: `x / 0` is `inf`, `0 / 0` is NaN, never an error (ADR 0048).**
  The same arithmetic had two answers by carrier — `tensor([1.0, 0.0]) / 0` was `[inf, NaN]`
  while `1.0 / 0.0` raised — and the raise was the one thing that kept `/` off the native path:
  a JIT kernel with a division carried a poison out-param, a compare per element, a flag, and on
  any zero a discarded result and a re-run on bytecode to raise the walker's sentence (field
  build, 1.30; the user's decision). A zero divisor now answers ±inf or NaN on scalars, arrays,
  tensors, frame columns on both backends and in native code alike; the dividing kernels are
  plain `fdiv`; `//` and `%` keep raising on zero, and so does an exact rational. A NaN reaching
  an ordering comparison still raises with the `is_nan` hint (ADR 0036 policy 5) — the guard
  moved from the division to the comparison, where a NaN would become a wrong answer. Pinned by
  the corpus program `ieee_division` (three engines, both frame backends),
  `division_is_ieee_on_every_engine` and `division_by_zero_is_ieee_under_the_jit`.

- **An open-kind annotation filters the kind and keeps the argument's shape.** `fn define(spec:
  Record) = {c: spec.columns}` refused `define(["id", "name"])` — the wrong kind, a real
  beginner's mistake — and, under call-site specialization, erased the shape it had just
  admitted, so `define({columns: …}).c.nmae` passed while the unannotated `define` refused it:
  a library had to choose which mistake to catch (field build, 1.44b). `Record`, `Dict`,
  `Tuple`, `Function` and `Array` now FILTER at the call and then take the argument's shape into
  the body, exactly as an unannotated parameter does; `Any` stays the opt-out, and a closed
  annotation (`Int`, `Float`, `String`, …) keeps itself. Precision only, as before: a body that
  does not type under the argument keeps the definition's answer. Pinned by
  `an_open_kind_annotation_filters_the_kind_and_keeps_the_shape`.

- **A call through a function-valued field, or a function value, checks the lambda's
  annotations and arity.** `r = {f: (x: Int) => x}` followed by `r.f("s")` passed `helix check`
  where `g = (x: Int) => x; g("s")` was refused — the annotations vanished the moment the lambda
  was stored in a record, and a record of lambdas called as methods is the recommended way to
  build a library here (field build, 1.45e: 25 annotated exports, 15 annotated field lambdas,
  none of them enforced through `M.sql(…)`). `rec.f(x)` and `(rec.f)(x)` are checked as a call
  by name is — one `check_call` for all three spellings — in the runtime's own words: "`f` takes
  1 argument, got 2", "argument 1 of `f` should be Int, found a value of type String"; a value
  the checker cannot type stays permissive, and a record's own method still wins over a field
  of its name. Pinned by `a_call_through_a_field_or_a_value_checks_the_lambda` and
  `a_field_call_and_an_open_kind_annotation_are_checked_on_every_engine` (three engines).

- **`raise` has the type `Never`.** `if bad then raise("…") else {rec}` typed as Unknown —
  `raise` was `Unknown`, and Unknown absorbs every join — so a constructor that validates
  inline lost the shape call-site specialization had just given it, and the field build hoisted
  its guards into a helper to get it back (1.44a). `Never` is the bottom of every `join`: the
  branch that raises contributes no value, `x ?? raise("k required")` has `x`'s type, a `-> Int`
  body may be a raise, and in every other position a `Never` reads as Unknown does, so nothing
  that ran is refused. Pinned by `raise_has_the_type_never_and_vanishes_under_join` and
  `a_constructor_that_validates_inline_keeps_its_shape` (three engines).

- **A literal key reads a known shape the way `.k` does, and `x ?? d` on a present field is
  `x`'s type.** `spec.get("columns")`, `spec.expect("columns")` and `spec.columns ?? []` all
  answered Unknown where `spec.columns` answered the field's type (field build, 1.44a) — and a
  library reads an OPTIONAL spec field with exactly those, which is where every constructor
  lost the shape it was handed. `get("k")` now has the field's type, and `missing` — or the
  default's type — when the shape lacks the name; `expect("k")` the field's type on a hit (a
  miss raises at run time and is not refused); and `x ?? d` where `x` is `r.k` or `r.get("k")`
  on a shape that provably holds `k` as a value is `x`'s type, since the default never applies.
  A key held in a variable stays Unknown, as the shape is. Pinned by
  `a_literal_key_reads_the_field_the_way_a_dot_does`.

- **An argument-dependent record shape reaches the call site.** `fn mk(s) = {c: s.columns}`
  followed by `mk({columns: {id: 1, name: 2}}).c.nmae` passed `helix check`, same file or
  through `import`: a function was typed once at its definition with an unannotated parameter
  as `Unknown`, and every call answered that stored return type, so the one shape a library
  constructor has — the one computed from its argument — never left the function (field build,
  1.44). A call whose arguments are informative now re-types the body with them (annotated
  parameters keep their annotation), memoized per argument-type tuple, recursion-guarded and
  budgeted, with the compiler's receiver routing frozen so a call-site type never overwrites
  the definition's. The answer is used only when it is more precise; a body that does not
  type under the call's arguments keeps the definition's permissive answer, so this adds
  precision and never rejects a program that ran. What it does refuse is what a literal
  record already refused: a field the returned shape cannot have. `x: Any` opts a parameter
  out (a laundering `fn launder(x: Any) = x` stays opaque on purpose). And because a
  constructor's result is a known shape now, a destructure answers `missing` for an absent
  field of any known shape — absence is a spec record's normal case — and refuses a name only
  when the record is a literal written right there, the typo case ADR 0046 wanted. Pinned by
  `a_call_specializes_an_unannotated_function_on_its_arguments` and
  `an_argument_dependent_shape_crosses_the_module_boundary`.

- **A Float of extreme magnitude prints in exponent form.** `print(1e21)` printed
  `1000000000000000000000.0`, `"{1.5e300}"` was a 303-character string, and a value past 2^53
  printed positional digits the double does not hold (`27021597764222980.0`); Helix parsed
  `1.5e300` and `to_float("1e400")` but could not print one (field build, 1.34). Every printer —
  `print`, interpolation, the REPL's grouped form, frame cells, CSV, the PostgreSQL parameter
  text — goes through one function, which now prints |x| ≥ 1e16 and 0 < |x| < 1e-4
  as `2.702159776422298e16` / `1e-5`: the shortest round-trip digits and a plain exponent, the
  window Python's `repr` uses, so positional form is kept exactly while every printed digit is
  significant. The form re-parses as the same Float; `2.0` still reads as a Float; `inf` and
  `NaN` are unchanged. The REPL's grouped printer used to switch to exponent form at 1e15 on its
  own; it takes the decision from the same function now. `to_json` is left as serde's own
  spelling — a wire format that already switched at 1e16 and round-trips bit-identically. Pinned by
  `a_float_of_extreme_magnitude_prints_in_exponent_form`; six compat baselines and four corpus
  goldens moved (`tests/compat/MIGRATIONS.md`).

- **An arity refusal reads `takes` at every layer, for every kind of function.** User
  functions said `expects` (checker, VM, walker) while builtins said `takes` — except the
  builtins routed through the shared helper, which said `expects` too. One helper now:
  `` `f` takes 2 arguments, got 1 ``, or `` takes 1 to 2 arguments `` with defaults. Licensed
  in `tests/compat/MIGRATIONS.md` (message-only).

- **Range arity reads the same from both halves.** Writing the test for `Dict.get` turned
  up the same drift one family over:

  ```
  r.get("a", 1, 2)   checker:  `get` takes 1 to 2 arguments, got 3
  d.get("a", 1, 2)   runtime:  `get` expects 1 or 2 arguments, got 3
  ```

  The checker has a systematic arity formatter — "takes no arguments" / "takes exactly N"
  / "takes at least N" / "takes A to B" — and the runtime spelled range arity by hand at
  three sites in different words. The systematic form wins; `range` already said "takes 1
  to 3 arguments" from both halves, so it is what the tree mostly spoke.

  Recorded and not fixed here: the arity family has a second split, between a USER
  function ("expects N arguments") and a builtin ("takes N arguments"). Both are internally
  consistent, so no program sees two answers for one refusal — which is the property under
  test. Making them one word is a separate change with its own pins.

- **UFCS is decided by the receiver at every layer.** The parser still rewrote `x.f(a)`
  into `f(x, a)` at parse time — by NAME — whenever `f` was a declared fn no type owned.
  That was the last parse-time decision ADR 0045 left standing, and it is why a record's
  own function-valued field could never win against a same-named free fn: the rewrite
  fired before either engine saw a method. It is gone.

  What replaced it, because removing it alone was not enough: with nothing in its place,
  `range(0, n).map(it.f(1))` measured **25 → 108 ns per element** — the JIT's kernel
  analysis admits a `Call` and not a `Method`, so the comprehension stopped fusing. So the
  decision now lives at the layer that knows the receiver:

  - a pass after the checker (`src/ufcs.rs`) makes the call a call where the receiver's
    type is PROVEN and rules the method reading out — `jit-explain` reports "1 kernel
    site offered, 1 compiled" for both spellings again;
  - both engines decide the rest at run time, same order: real method, then a
    function-valued field, then the declared fn with the receiver first. The VM peeks at
    the receiver before dispatch (no failed dispatch, no error object), scans a per-site
    list of the types that own the name, compares field names as interned symbols, and
    enters through `CallFn`'s own entry — memo, JIT specializations and all.

  Measured on one binary, interleaved min-of-15, method spelling against direct:

  | receiver | ratio (min / median) |
  |---|---|
  | Int, in a range-map | 0.976× / 1.042× |
  | Record | 1.021× / 1.019× |

  `x.f(y)` costs what `f(x, y)` costs. A shadowed name is still not the fn, a type that
  owns the name still keeps its method, and `registry::is_any_method` — the rewrite's only
  caller — is gone with it.

- **One refusal, one sentence.** The checker said `type Int has no method \`nope\`` where
  the runtime said `an Int has no method \`nope\`` — the same rejection reached by two
  routes a caller cannot choose between. A receiver whose type is known refuses in the
  checker; the same receiver through a parameter is `Unknown`, so the checker steps aside
  and the runtime answers. The checker now speaks the runtime's sentence.

  The runtime's form won on evidence rather than taste: the sibling family — `` `f` is an
  Int, not a function `` — already ran `with_article` on both sides, so an article was
  already the house style and `type Int` was the outlier.

  **`docs/dx-plan.md` estimated ~40 pins across 14 files; it was four.** Most of what
  `grep` matched was the sentence that did not move. Unifying onto the majority form is
  what made a change that had been deferred for months cheap.

  **What was actually hard was finding the producers.** Enumerating — forcing the same
  refusal through a literal receiver and a parameter receiver, then diffing — found three
  things grep did not:

  - `types.rs::unknown_method` was one of **three** checker producers. Fixing it left
    `Array` and `String` agreeing while `Int` still diverged through
    `types/synth.rs`'s scalar fallback, and `Record` through a hardcoded string.
  - `interp/comprehensions.rs::not_an_array` is a **runtime** path that spoke the
    **checker's** sentence, so unifying the checker alone would have *inverted* the drift
    on `x.map(it)` rather than closing it.
  - Three more sites built the right words by hand (`a Tensor`, `a DataFrame`,
    `a Connection`) — correct only because someone typed the right article for a
    consonant.

  The enumerator is kept as the guard
  (`a_refusal_reads_the_same_from_the_checker_and_the_runtime`), covering seven receiver
  types across four refusal families. Sabotaged three ways; each producer is caught by a
  different case, which is the property that matters — a guard catching one of three is
  how this drift survived in the first place.

  The article was, accidentally, how you could tell which half refused, and this cycle used
  it twice to diagnose. That is not a reason to keep two sentences: `helix check` answers
  the same question outright, and a diagnostic that works by reading grammar is not one
  anyone can rely on.

### Fixed

- **The panicking-call ratchet had stopped counting most of the VM.** The guard that bounds
  `unwrap`/`expect`/`borrow` on user-reachable paths was taught, in the same commit that put
  axis reductions on the tape, that an inline `#[cfg(test)]` module is test code — by cutting
  each file at that attribute. `src/vm.rs` carries an inline `mod frame_size` at line 637 of
  3 349, so everything below it, the entire run loop, stopped being counted and its reported
  budget fell from 65 to 3. Only the module's own span is skipped now, and the budgets it
  reports are true again (`vm.rs` back to 65; `sam.rs`, `cookiejar.rs` and `autodiff.rs` keep
  the lower counts their end-of-file test modules really earned). A guard with a hole is
  worse than a smaller guard, because the number it reports is trusted — the same sentence
  the test already carried about an earlier hole in it.

- **A recursive function specialized against a record could take a clone per level, and
  seconds to load (field build, §1.60).** Their tree test went from 29 s to 155 s; `import
  ui.expr` took 0.82 s to load and 0.014 s with either pass off. The file's tokenizer,
  `_tk(st, i, acc)`, called as `_tk({s: s, cs: s.chars(), n: s.length()}, 0, [])`, recursed
  with knowledge that changed at every level — the index one literal higher, the
  accumulator one element longer — and every level earned a clone of its own: 390 of `_tk`,
  624 of `_scan_str`, until the budget ran out. The checker's §1.48 in the load path. A
  recursion is specialized once per chain now: a recursive call in which any position
  shrinks against the clone being made (a predicate's subtree, `render(p.left, n)`) keeps
  all its knowledge, since a finite structure ends; a call in which nothing shrinks has its
  changed positions generalized to `Any`, so the chain reaches a clone that recurses into
  itself — the tokenizer is two clones. Their reproducer, the tokenizer's first 100 lines,
  loads in 8 ms instead of 579 ms (12 clones instead of 1 014), with identical output; the
  ORM harness is untouched. Pinned by
  `a_recursion_that_grows_its_knowledge_is_specialized_once_per_chain`, beside the
  predicate renderer test that still folds all the way down.

- **A duplicate top-level `fn` was accepted in silence, the first one winning (field
  build, §1.59).** `fn tag(n)` at line 65 and a new `fn tag(v)` at line 606 of a 900-line
  test file, same arity: no diagnostic anywhere — the header the second one set was never
  set, and a test asserted against a function three lines above the one it defined. With a
  different arity the symptom was an arity error at a call site in the callee's module,
  pointing at a comment line. It bit the same file twice in an hour. A second `fn` of a
  name is refused by `check` now — and so by `run` and `bundle`, which check first —
  naming the first: "`tag` is defined twice: first at line 65, and again here", at the
  second definition; the rule a top-level VALUE binding always had (`x = 1` then `x = 2` is
  refused as a reassignment). Rebinding a function's name with a value (`fn f(x) = x` then
  `f = 5`) was already refused the same way, so every top-level name follows one rule now;
  each module's names are its own. Pinned by
  `a_duplicate_top_level_fn_is_refused_naming_the_first` and the corpus's
  `dup_fn_refused.helix`.

- **A binding called by name lost its binding under specialization (field build, §1.53).**
  Their renderer fans out over an array of closures with `fs.map(let f = it in f(p, s, c))`,
  and `helix check` said ok while the run died with "`f` is not a known function" on every
  engine, with the pass on, for any template of eight or more instructions — the size at
  which `link` reaches that arm. The element-knowledge pass saw a name read only through
  identifier nodes, and a call's callee is a name, not a node: the alias rule replaced the
  identifiers, dropped the binding and left the call; the dead-binding rule would have
  dropped `let a = fs[0] in a(p)` as unread once `fs` was known. A name is read by a call
  of it now, and a call by name of a replaced name is a call through the value —
  `it(p, s, c)`, `(f) => f(p)` with the element in for `f`. Pinned by
  `a_name_called_by_name_is_read_and_replaced_as_a_value` and
  `a_binding_called_by_name_survives_specialization_on_every_engine`.

- **Later call sites of a program were starved of their clones (field build, §1.50).** The
  field's harness renders thirteen cases from one file, and its tenth, `page offset`, ran
  SLOWER after the partial evaluator — 2.55 → 3.54 µs — while the same call in a file of
  its own rendered in 1.28 µs; `keyset` and `OR` never reached a clone at all. Nothing about
  those cases was the cause. The specializer capped clones by COUNT, sixty-four per program
  and eight per function, and a reduced body reaches more callees, so the harness's count
  ran out earlier in the file and everything after went through the generic `M$sql` — which
  call site loses to a count is decided by its position in the file. A clone now costs its
  body's size against one budget for the program, 262 144 nodes (sixty-four of the largest
  body allowed — the same worst case; a helper's clone costs little), with no count per
  function; and a clone in which nothing answered to what was known is not kept and returns
  what it took. The harness, four binaries built fresh, interleaved, min of three runs of
  its median of 5 trials of 2 000: `page offset` 3.570 → 1.318 µs, `keyset cursor`
  7.146 → 4.871 µs, `OR two branches` 9.631 → 7.703 µs, `prepared bind only` 0.612 → 0.306 µs,
  `where eq` 2.633 → 2.475 µs; the other cases within the ±2% two fresh builds of one source
  show; the rendered statements identical; `helix check` of the harness 18.6 → 19.4 ms, the
  price of the clones it now gets. Found
  along the way: `count`, `first` and `last` are frame verbs, whose ARGUMENTS the pass
  leaves as written, and the guard also left `ords.count()` on a `let`-bound `[]`
  unanswered; with no arguments on a known sequence they are answered now, so
  `if ords.count() == 0 then "" else …` is its branch. Pinned by
  `specialization_is_transitive_and_budgeted` and
  `a_frame_verb_with_no_arguments_on_a_known_sequence_is_answered`.

- **A specialized clone could be typed through a freed address (field build, §1.51).** With
  five distinct closures reaching one higher-order function over the object API, `helix
  check` said ok and the program died at run time with "`count` takes 3 arguments, got 1"
  at a `c.count()` on a two-element array — for that program and for no smaller one. The
  checker's type map is keyed by node address; the specializer recorded the addresses of a
  function's nodes when it started and copied types through them whenever a clone was made,
  and by then a fold had freed one of those nodes and a typed node had been allocated there,
  so the clone's `c` received that node's type — one under which `count` is not a method —
  and the receiver-directed rewrite made `c.count()` the module's `count(c)`. A function's types are snapshotted by value when it
  is recorded now, a clone takes them from the snapshot, and every node any pass drops or
  replaces is forgotten, the slot included — after the checker and the fold, every entry of
  the map names a live node (`every_type_the_fold_leaves_names_a_live_node`; the
  reproducer's shape runs on every engine in
  `a_clone_is_typed_from_a_snapshot_not_from_addresses_a_fold_may_free`).
  Measured against the previous commit's binary, both passes on, interleaved, min: `where eq` 2.631 → 2.625 µs, `where+limit` 3.341 → 3.288 µs, `keyset` 4.815 → 4.859 µs, `OR two branches` 7.702 → 7.712 µs, empty spec 1.056 → 1.060 µs (the field's harness, min of five trials of 2 000); `helix check` of the field's harness 18268 → 17950 µs, of their reproducer 14895 → 15284 µs, of the corpus program 5956 → 5702 µs (min of 30 launches), and over the corpus's 194 programs 340 → 347 ms (min of 5, six rounds).

- **A spread of a `Dict`-annotated parameter was refused by `check`.** `fn f(d: Dict) =
  {...d, x: 1}` drew "`...` record update needs a record, got Dict" while the program ran (a
  dict spreads as its string keys on every engine): the checker's spread arm admitted `Unknown`
  and `Record` and refused every other type, and the `Dict` annotation is neither. It answers
  an open record now, as a dict literal's spread always did.

- **A record field the checker could not type was refused when called.** `fn mk(f: Any) =
  {f: f, a: 1}` followed by `mk(g).f(1)` ran — the field holds a function — and `check`
  refused it as "`f` is a field of this record, not a method", the sentence meant for a field
  holding a number. A field typed `Unknown` (or `Function`, or `Never`) is callable and
  answers Unknown, as a call through any Unknown does; a field the checker KNOWS holds a
  non-function is still refused. Pinned by `an_unknown_field_may_be_called`.

- **`helix check` on a precedence-climbing parser took 3.7 s and 3.2 GB; it takes 9 ms and
  25 MB.** Call-site specialization guarded recursion by function AND argument tuple, and a
  structurally recursive function hands itself a strictly larger type each level —
  `_lassoc(ts, {node: {l: s.node, …}, …}, …)`, the left-association loop of the field build's
  expression parser — so the guard never tripped and the nesting ran to the 2 000 budget with
  linearly growing record types (field build, 1.48; found when the field's gate stopped fitting
  two minutes: `ui/expr.helix` 18 ms → 3 721 ms and 42 MB → 3.2 GB, every module importing it
  likewise, all three engines alike because it is the checker; in a test thread's smaller stack
  the same program overflows the stack). The in-progress guard is by NAME now: a call to a
  function whose body is being specialized, under any arguments, answers the stored signature —
  the monomorphic-recursion rule — so nesting is bounded by the number of functions and every
  type by the program's own structure. Measured on the field's file: 3.1–4.7 s and 3.5 GB → 9 ms
  and 25 MB; `import ui.compile` 3 854 → 11 ms; the field's `ui_test` suite 13.9 s → 0.28 s; a
  sweep of all 79 field files finds none over 50 ms; the corpus check control 358 → 343 ms (min
  of 5). Nothing is refused that was not: the answer at the cut is the permissive one. Pinned
  by `a_growing_recursion_is_specialized_once_per_chain`, which counts specializations.

- **`helix effects` no longer fails open, and separates what a function does from what it
  carries.** A function that received an effectful function by name (`apply1(slurp, p)` with
  `apply1(f, x) = f(x)`) reported `no authority, reproducible` while `slurp` one line above read
  `fs-read`: a callee that arrived as a value contributed nothing, so unknown collapsed to pure —
  the dangerous direction for an audit tool (field build, 1.29). And a constructor that returns
  closures (`define(table) = {save: (row) => row.write_to(table)}`) reported the closures'
  authority as its own (1.47). The report now has two buckets per function. **does** — its own
  calls closed over the call graph, plus every function it hands to a callee that calls it: a
  parameter callee is discharged at a call site that passes a named function or a lambda, so
  `apply1(slurp, p)` is `fs-read` and `apply1((q) => q + 1, x)` is pure. **carries** — what the
  lambdas it returns or stores and the functions it passes on can do, on its own row. Where a
  callee cannot be seen — a parameter called with nothing passed yet, a method no type owns (a
  record field holding a function), a local not bound to a lambda — the verdict is `unknown
  authority` with the call that forced it, never `no authority`. UFCS calls (`p.slurp()`) and
  top-level lambda bindings (`handler = (r) => …`) resolve; a program `check` rejects gets no
  verdict at all (1.29a: a misspelled builtin read as pure). JSON adds `unknown_via` and
  `carries`; `deterministic` is false while a callee is unknown. Pinned by
  `effects_reaches_through_a_function_value_and_says_unknown_where_it_cannot` and
  `effects_refuses_a_program_check_rejects`.

- **A function-valued field answers before the comprehension and frame-verb families, on
  every engine.** ADR 0045's order — method, field, free fn — held for `count`, `find`,
  `save`, and not for `all`, `map`, `where`, `filter`, `any`, `reduce`, `select`, `group`,
  `with`, `join`: the compiled families only reached the dynamic method op when a free fn
  of the name was declared, and the walker's comprehension shortcut fired first. So
  `User.all(db)` was refused on all three engines with "a Record has no method `all`", and
  `q.select(1)` was refused by the VM and answered by the walker — a three-engine divergence
  a field build caught. Every family now takes the receiver split whether or not a fn is
  declared, and the walker consults the field before its shortcut. Pinned by the corpus
  program `rec_field_precedence` under both DataFrame backends.
- **`xs.map(mk(0, it).sql)` stays a projection.** The implicit-`it` rewrite that reads a
  bound path (`xs.map(util.double)`) as `util.double(it)` also fired on a receiver that is
  a call, so `.sql` became `.sql(it)` and was refused as "a field, not a method" — on every
  engine and in the checker. Only a path of names is a bound function now.
- **`where {a, b} = spec` destructures** in a `where` clause (ADR 0035 meets ADR 0046), and
  a malformed clause is named as one — with the destructuring shape in its help — rather
  than falling into "expected end of line after statement".
- **`try` carries the help.** `{ok, value, error, help}`: `help` is the error's hint, where
  every actionable spelling lives, or `missing`. No program could read it (field build), so
  no test could assert the guidance existed. The record is one field wider; a program that
  printed a whole `try` record shows it.
- **A capability refusal names the grant that is missing.** A write needs `db-write` and
  `net`; with `HELIX_ALLOW_DB=write` set and the network not granted, the refusal said
  `db-write` — the grant the program had. It says `net` now, with `net`'s help.
- **A `Floats` array's `map` reaches native code for every body the Int-source kernels
  take.** `xs.map(to_int(it))`, `sign`, `floor`/`ceil`/`round`/`trunc`, `it / 2.0`,
  `it * (1.0 / 2.0)`, `min(it, 2.0)`, a `let`, a user `Float` function — over a `Floats`
  array — ran at interpreter speed while `jit-explain` said "compiled" (field build,
  1.31/1.32): the Int-source specialization existed, the Float-source one did not, and a
  `Floats` receiver had only the monomorphic `+ - *` kernel. The mixed family's per-node
  typing now builds with the element a Float — four passes, Int-proven or value-scalar
  captures × a Float or an Int root, the poison out-param carrying `/` and the rounders
  exactly as it does for an Int source. Measured on 2M floats, JIT on against off: `to_int`
  2.1× → 26×, `sign` 2.0× → 25×, `floor` 2.0× → 25×, `it / 2.0` 2.4× → 22×,
  `it * (1.0 / 2.0)` 1.9× → 25× (`abs`, the control, 22–26× throughout). Every shape agrees
  with the walker bit-for-bit and a raising body poisons to the walker's exact error, pinned
  by `float_source_typed_map_kernels_agree_and_engage`, which also asserts the native
  counter moved. Pinning `floor(it / s)` with a Float `s` found a second gap on the way: the
  analysis behind every value-scalar and indexed build had no arm for the four rounders
  while its unindexed twin did, so no such build existed for any rounding body on ANY
  source — `range(…).map(floor(it / s))` declined to the bytecode loop too. It has the arm,
  and the matrix its last cell: an Int source with a runtime Float capture and an Int root
  builds ("mapmiv"), so that range map runs native as well. And a third marshal closes the
  cliff under the commonest map there is: `range(…).map(it * s)` with a Float `s` ran at
  1.0× against 16× for the literal `it * 0.5`, because the Int-proven build declines a Float
  capture at dispatch and the value-scalar analysis must refuse `Int * capture` for a capture
  that might be an Int. Every capture a runtime Float is a proof the dispatch can make, and
  under it a capture promotes exactly where the walker promotes it — so the FLOAT-PROVEN
  builds (both sources, both roots) take `it * s`, `it + s`, `to_int(it * s)`: measured
  1.0× → 16× on 3M elements. An Int capture at the same site still takes the i64 build and
  wraps as the walker wraps.
- **`String.normalize(form?)`.** A String is indexed by code point, which sets the expectation
  that "é" is one thing — and two spellings of it, precomposed or `e` plus a combining acute,
  compared unequal, hashed apart and deduped apart, with no way to repair that in the language
  (field build, 1.35: a name typed on macOS did not equal the same name typed on Linux, and a
  lookup missed with no error anywhere). `s.normalize()` is NFC; `"nfd"`, `"nfkc"`, `"nfkd"` on
  request; an unknown form is refused by name. The String docs now say what `length`, `count`
  and `chars` count: Unicode scalar values — not bytes, not grapheme clusters. The
  `unicode-normalization` crate (pure Rust) is the one new dependency.
- **`std(ddof?)` and `var(ddof?)`.** `[1, 2, 3, 4].std(1)` is the sample standard deviation
  (divide by n−1) and `std(0)` the population one; the same for `var`. The walker already
  parsed the argument — only the documented signature `std()` stood in the way, and the checker
  refused `std(1)` as "takes no arguments" (field build, 1.36). Which one `std()` gives with no
  argument changed in this same release: it is the sample estimate (ADR 0049, under Changed).
  `helix doc Array.std` and the reference say which one you get.
- **A negative `take`/`drop` count is an error, on every type.** Array clamped it to 0 —
  `[1, 2, 3].take(-1)` was `[]` and `drop(-1)` the whole array, silently — while String raised
  "`take` needs a non-negative count" (field build, 1.33); Bytes clamped too. One sentence
  everywhere now. Zero and past-the-end still clamp, as documented.
- **A quoted key in a record brace.** `{city: "oslo", "age >=": 18}` is a record whose second
  field is spelled with an operator — the query-builder shape the field build's ORM lands on
  (1.27.4) — where it used to be refused as a mixing of the two brace forms, so adding one
  operator re-spelled every key of the clause and turned the record into a Dict (a different
  type, iterated in a different order). The brace stays a record: written order kept, the field
  reachable as `rec.get("age >=")`, printed back quoted when its spelling is not an identifier
  (`{"age >=": 18, city: "oslo"}` re-parses). A bare key in a Dict brace is still refused.
- **The transcendentals and `**` reach native code.** `exp`, `ln`, `log2`, `log10`, `sin`,
  `cos`, `tan`, `asin`, `acos`, `atan`, `sinh`, `cosh`, `tanh`, `cbrt`, `degrees`, `radians`,
  `erf`, `normal_cdf`, `normal_pdf`, `relu`, `sigmoid` and `a ** b` in a `map`, a `reduce`
  or a Float function compiled whole. The coverage doc called them a "permanent exclusion" —
  a kernel's result had to match the host libm bit for bit, and Cranelift has no instruction
  for them. They match by construction: each kernel call reaches an `extern "C"` shim that IS
  the Rust function the walker applies, one function compiled once and executed by both
  engines on the same bits; `**` is the walker's own `powi`/`powf` rule. `Int ** Int` declines
  (an Int unless it overflows, when the walker answers a Float — a kind no typed kernel can
  promise per element), and a NaN result is a value in both engines, never a raise. The
  array-source scalar float reduce (`xs.reduce(0.0, (acc, x) => …)`) lowers through the typed
  pair the tuple form always used, so it takes these too — and its old untyped gate admitted an
  Int-ROOTED body (`(acc, x) => 2`) for a kernel that wrote `2.0` into an accumulator the walker
  turns into an `Int`; the typed gate declines it, and the engines agree. Pinned by
  `transcendentals_and_pow_in_kernels_agree_and_engage` on three engines, every name.
- **A conditional in a map body reaches native code.** `xs.map(if it > 5.0 then it else 0.0)`
  — relu, the commonest activation — was never offered to the JIT (field build, 1.31; the
  coverage doc's listed cliff): the i64 analysis rejects a Float literal, and neither the
  monomorphic `f64` kernel nor the typed analyses had an `if`. Every typed body takes one
  now — `and`/`or` over the six comparisons, both branches of one kind (an `if` whose branches
  differ yields an Int or a Float per element, which no packed buffer can hold, so it declines
  and the walker answers), a NaN meeting an ordering comparison poisoning to the walker's
  "cannot compare", `==` on a NaN staying IEEE. Pinned by
  `a_conditional_in_a_typed_map_body_agrees_and_engages` on three engines.
- **`jit-explain` names each `map` site's specializations, and says when a source kind has
  none.** "compiled" counted any specialization, so a site with an Int-source build and no
  Float-source one read the same as one with both. A row now reads `compiled (i64) — a
  Float source runs the bytecode loop`; the JSON carries `specializations`,
  `serves_int_source` and `serves_float_source`.
- **A bare bound function is the argument of EVERY verb that takes one.** `xs.filter(pos)`
  and `xs.where(pos)` were refused ("`filter` expects a yes/no test, but the expression
  produces a value of type Function") while `xs.all(pos)` was accepted — a field build's
  finding — and the verbs the parser desugars never saw the rule at all: `xs.position(f)`
  answered `missing`, `take_while(f)` everything, `flat_map(f)` and `zipmap(ys, f)` arrays
  of function values, `min_by(f)` a comparison error, exit 0 (a roadmap item had recorded
  the class). One rule now, for `map`/`any`/`all`, `filter`/`where`/`count_where`,
  `flat_map`, `take_while`/`drop_while`/`position`, `sort_by`/`min_by`/`max_by` and
  `zipmap`: a bare name is the function it names — and a record's field or a free fn still
  receives the value it names. A frame's `where`/`filter` keeps reading a bare name as its
  column (`df.where(strong)`), through a parameter or a closure too: the frame reading
  takes the path the wrapper came from, at the one place both engines resolve a column
  expression (`ast_to_colexpr`), which is what retired the parser's exemption for those two
  verbs. Pinned by `a_bound_function_is_the_argument_of_every_verb_that_takes_one` and the
  corpus program `verbs_bound_fn` under both DataFrame backends.
- **A multi-file program resolves the origin too.** The module loader — which renames every
  top-level name to its module and offsets every line into the flat program — never visited
  the origin of a synthesized lambda: `R.all(U)` was "`U` is not defined" in a program with
  an `import`, and only there, reported at a position the offset never reached (the field
  build read it as "the wrong file"), and `L.map(u.twice)` could not name a module's
  function (field build, 1.41). Every walker that rewrites or reads an expression visits the
  origin and the defaults now: the loader, the UFCS pass, the generic visitor (which also
  collects a frame predicate's captures) and the parser's relocation. Pinned by
  `a_bound_origin_resolves_through_the_module_loader`, on three engines, including the
  selective-import UFCS spelling and the refusal's position.
- **`count_where` refuses in its own name.** Its refusals said `filter`, a verb the user
  never wrote: the parser spells `xs.count_where(p)` as a filter followed by a count, and
  the inner node now keeps the verb's name, which every engine reads as a third spelling of
  the filter family (as `where` is) — the same loop, the same fusion, `jit-explain` reporting
  the same two sites — so "`count_where` expects a yes/no test" and "an Int has no method
  `count_where`", on every engine and from the checker (field build, 1.42).
- **A method that does not exist is reported before its argument.** `{a: 1}.nonexistent(it
  * 2)` and `[1].nonexistent(it * 2)` said "`it` is not defined here" (field build, 1.40):
  the checker read the argument before the receiver answered. Array and Record answer first
  now, as String, Tensor and Tuple already did; the refusal flows on to the UFCS fallbacks
  as a value, exactly as theirs does.
- **A bare bound name as a `map`/`any`/`all` argument reaches a function value as the
  value.** The parser reads `xs.map(double)` as `(it) => double(it)` for the array reading
  and used to hand that wrapper to a record's field too: `R.all(U)` gave `all` a function
  where `U` belonged, and the checker refused it as "`U` is a String, not a function"
  (the field build's narrowed finding, after the precedence fix). The wrapper keeps its
  origin now, and a record's field or a free fn via UFCS receives the origin; arrays keep
  the rewrite, and the JIT keeps fusing `xs.map(double)`, typed or through a parameter.
- **A tuple default on a lambda.** `(x, t = (1, 2)) => …` was refused as an unclosed
  tuple: the lambda lookahead ended the default at the first comma, inside the parentheses.
- **`helix doc Connection` lists `execute`.** The write verb was undiscoverable from the
  type; the method table had `query` alone.
- **Two things the new `help` field found on its first day.** The frame's own
  unknown-method arm answered "DataFrame methods: …" (every name) where the general
  builder answers "no similar method — `helix doc DataFrame` lists all DataFrame methods",
  and the two engines reached different arms for `df.map(1)` through a parameter: the
  message agreed, the help did not, and nothing could see it. One wording now. And a parser
  hint recommended `p.0` / `p.1` for a tuple, which is not a spelling Helix has — `p[0]`.
- **A function is equal to itself.** `f == f` was false, `[w].contains(w)` was false,
  `[w, w].unique()` had two elements and `assert_eq(f, f)` failed — every function fell
  through equality to `false`, on all three engines. A function now equals a function of
  the same code with equal captured values: the one definition both engines compute the
  same way (the walker captures free names by value, the VM keeps them as upvalues; a
  top-level `fn` captures nothing on either). So `mk(1) == mk(1)`, `mk(1) != mk(2)`, and
  two lambdas from two sites are never equal. The walker needed the lambda body SHARED
  with the AST (`Rc`) to say "same site" — which also stopped every closure creation from
  deep-copying its body.
- **A default parameter is visible to a call written above its definition.** The parser
  filled defaults while parsing a CALL, from a table that knew only the functions parsed
  so far, so `fn use(x) = g(x)` above `fn g(a, b = 10)` was refused for arity by the
  checker and both engines, and `g(x, b: 5)` was refused as "only supported for
  user-defined functions" — about a function three lines down. Signatures are now
  pre-scanned with the definition's own parameter parser before the first call is parsed,
  inside interpolations too; the lexical `fn`-name scan that only ever fed a since-removed
  rewrite is gone with it.
- **The receiver answers before the arguments are read.** `"s".map(it)` said `it` was
  unbound while `(5).map(it)` said an Int has no `map` — the String, Dna, Tuple and Tensor
  arms of the checker read the arguments before deciding whether the method existed. All
  four now decide first, so the same mistake reads the same way whatever the receiver's
  type.
- **`a Array has no method`.** The runtime's no-method error built its sentence with a
  hardcoded `"a {}"`, while every other runtime mention of a type went through
  `value::with_article`:

  ```
  5      →  an Int has no method `nope`     ✓
  [1]    →  a Array has no method `nope`    ✗
  ```

  `with_article`'s own doc comment names this exact case — "Every other vowel-initial name
  here (`Int`, `Array`) takes 'an'" — so the helper already documented the right answer and
  this path walked past it. One spelling per concept, and the helper is the spelling.

  The guard covers every type the runtime can name, on all three engines, and pins `Unit`
  as the deliberate exception the helper documents: the rule is about **sound**, so it is
  "a Unit" for the same reason it is "a user". Verified red before the fix.

  **The same sentence from the checker was wrong for longer, and pinned as correct.**
  Three runtime sites build "`x` is <article> <T>, not a function" through the helper;
  `types/synth.rs` built it with a literal `"a"`:

  ```
  fn f(x) = x + 1
  f = 5
  print(f(1))        →  error: `f` is a Int, not a function
  ```

  That spelling was the **expected output** in `tests/corpus/m1b_assign_over_fn.expected`,
  so the corpus agreed with it. And a guard for exactly this already existed —
  `src/vm/tests.rs` asserts no message says "a Int" or "a Array" — but every program it
  checks goes through `run_vm`, which cannot reach the checker at all. A guard watching one
  of two producers, with the miss recorded as the answer. Both are fixed, the golden is
  corrected, and the guard now says in as many words what its reach is and where the other
  half is covered.

  Found while sizing the larger **error-family drift** recorded in `docs/dx-plan.md` — the
  checker says `type Array has no method`, the runtime says `an Array has no method`. That
  remains a separate, coordinated change (about 40 pins across 14 files and four corpus
  goldens), and this cycle adds the case for making it twice over: the Tuple bug hid inside
  that gap with the runtime fixed while the checker still refused, and this grammar bug hid
  inside it behind a golden.

- **`to_array` gave a different answer depending on how the binary was built.** Everything
  that was not a Tensor or a tracked Node fell through to the Python bridge, whose
  non-python arm blames the feature for any value at all:

  ```
  to_array([1, 2, 3])
  stock build         →  error: Helix was built without Python support
  --features python   →  [1, 2, 3]        (its own identity arm)
  ```

  Same program, two answers, decided by a build flag — the class this project spends most
  of its guards on — and the message blamed a feature for what was never a Python
  question. An Array is now identity in every build, a Tuple is told about `values()`, and
  whatever is left is named by its TYPE: in a build without python no `PyObject` can
  exist, so nothing reaching there is one.

  The distinction lives in `python::to_array`, where the cfg already is, rather than as a
  second call path at the call site — the first attempt split the caller instead and left
  the bridge uncalled, which `-D warnings` correctly rejected as dead code.

  `python.import` still answers "built without Python support", which is right and has its
  own tests. The new test asserts the negative too: no value the language can classify may
  answer a type question with a build flag.

### Performance

- **Asking a value's type is one instruction, and allocates nothing.** `type_of` is how a
  Helix program dispatches — `let ty = type_of(v) in if ty == "Record" …` is in every
  library's hot path — and it was an ordinary builtin call: a frame, an argument vector,
  and two heap allocations to name one of twenty-three fixed words. The VM compiles
  `type_of(x)` to a dedicated op now (only where the name is the builtin; a program that
  binds `type_of` itself keeps its own function, on every engine), and the name it pushes
  is interned once per thread, so the walker stops allocating too. A type question in the
  VM costs 45 ns instead of 77. Measured on the web field build's template renderer, whose
  two hot dispatchers each ask one per hole (fresh builds, interleaved, min of three, their
  own output sha unchanged): a 200-row four-hole render 0.726 → 0.675 ms, the same rows
  through a component 1.445 → 1.374 ms. Where the remaining time goes is recorded in
  `docs/dx-plan.md` under §1.52: about 30% of a hole is its two dispatcher layers and the
  escape, and the rest is the closure chain the linker builds, which is interpreter call
  cost.

- **The allocator holds a freed page for one millisecond before returning it.** mimalloc's
  `purge_delay` was 0 — return at once — for peak RSS in short-lived processes. With
  transparent huge pages allowed, a page reset the moment it is freed is re-faulted as a
  2 MiB huge page the next time it is touched: two megabytes zeroed for the next iteration's
  allocation. At 1 ms the map-chain workload runs 12 % faster, a 2M-row group-by 2.5 %, a
  29 MB CSV read 3 %, `helix check` over the corpus 5 %, with peak RSS equal or lower on every
  workload measured — and, unlike mimalloc's default 10 ms, without the 12 MB the
  CSV-then-group-by shape gains at 10 ms. Measured on one box, interleaved, min of five; the
  table is in `src/main.rs` beside the setting (ADR 0016).

- **A Float accumulator over an Int array folds natively.** `xs.reduce(0.0, (acc, x) => acc +
  x)` — the natural spelling of a running sum — ran the bytecode loop at 1.0× while every other
  fold fused at 12 to 46×, because the fused f64 fold reads f64 elements and an Int array fell
  through (field build, 1.46d — this is the `reduce` in their table). The scalar f64 fold now
  has an Int-source twin that reads i64 and promotes exactly where the interpreter does.
  [measured: 17.2x (12 ms JIT, 206 ms VM) over 200k Ints]. `jit-explain` says which source a fused fold serves
  (`f64-source`, `int-source`).

- **`Record.keys()` / `items()` allocate nothing per key.** Enumerating a record handed out a
  fresh `String` and `Rc` per field name on every call — each behind the interner's read lock —
  so `keys()` on a two-field record cost 105–240 ns and `items()` 155–335 ns, ~575 ns of a
  3000 ns render in the field (1.46.3). The interned name is now shared as one `Rc<String>` per
  distinct name from a per-thread cache (`Symbol::as_rc_string`), which `keys`, `items` and
  the record-to-dict key conversion clone. Measured on a 300k-call loop over a three-field record: keys 45 -> 40 ms (1.12x), items 52 -> 46 ms (1.13x) — the
  allocations were a slice of the per-call cost, not the bulk of it; what remains is the
  result array and the dispatch, which only iterating without materialising (1.46c)
  removes. Output is byte-identical.

- **`any`/`all` run as native searches.** Over 200k Ints the two ran the bytecode loop at
  1.0× while `filter` and `count_where` ran 16× native (field build, 1.46.4: `all` measured
  0.8×, slower with the JIT on). The predicate is the shape a filter admits, so it is now
  offered to the JIT on the same terms — the i64 comparison subset, and the F64Proof twin for a
  `Floats` source with the same NaN poison protocol — and lowered to a SEARCH: the first
  element whose predicate is the deciding value ends the loop, exactly where the bytecode
  short-circuits; a lazy range is generated a chunk at a time and stops at the first chunk
  that decides. [measured: all 12.50x, any 12.58x over 200k Ints, 20 repetitions]. A Value
  array — the one that can hold `missing` — keeps three-valued logic on the oracle path, and
  `jit-explain` lists the sites as `any`/`all`. Pinned by `any_and_all_search_natively_and_agree`
  and `jit_explain_lists_any_and_all_sites`.

- **A call frame was 72 bytes, and 40 of them were a memo key most calls never use.**
  Every call pushes a `Frame`, and it carried `Option<MemoKey>` inline — the automatic
  cache's key, on every call including the ones that can never memoize. Boxed, the field
  is 8 bytes and the frame is **40**.

  The measurement that found it also answers a question worth stating plainly: **a call is
  free when its arguments are all numeric.** The JIT specializes it away. The cost appears
  the moment one argument is not a number:

  ```
  f(x) = x + 1                    -3.2 ns/iter over the inline expression
  f(x, t)  with a Str argument    91.3
  f(r)     taking a record       131.9
  ```

  So the per-call overhead a String- or Record-threading program pays IS the VM's own call
  path, and the frame was the largest single thing in it. Measured after, min-of-15
  interleaved at load 0.92: a call taking a record **1.067x**, everything else within
  noise, and `scripts/perf-verify.sh` reports no wall or RSS regression across B1..B7 —
  `b3_groupby` 0.04s → **0.03s** with RSS down on three workloads.

  The frame's size is now a **budget** (`vm::frame_size`), asserted rather than printed,
  and its failure message names the fix — the same discipline `Op` already keeps for
  itself. Verified by sabotage: un-boxing the key reports "a call frame grew to 72 bytes
  (budget 40)".

- **Not done, because the measurement said not to: taking a uniquely-held base in
  `{...base, k: v}`.** A record spread copies the base's fields unconditionally, and the
  obvious fix is to take them when the `Rc` is unshared — ADR 0029's take-append-store
  argument, one construct over. Measured, it is not worth it:

  | | ratio |
  |---|---|
  | shared 8-field base | 0.966x |
  | unique 8-field base | 1.170x |
  | fold with a 3-field accumulator | **0.967x** |

  The fold is the case that motivated it, and it does not benefit at all: `reduce` holds
  the accumulator in a local *and* on the stack, so the refcount is never 1. Reverted.
  Recorded here because the idea is a natural one to have twice.

  What the same measurement did establish: a spread costs **~100 ns fixed + ~5.6 ns per
  base field**, and is *cheaper* than rebuilding the same record from a literal (280 ns vs
  573 ns at 32 fields). A field build's 0.64 µs was five or six spreads, not one slow one.

### Added

- **A Tuple answers `count()`, `length()` and `values()`, and `helix doc Tuple` works.**
  It answered nothing at all before — not its length, and not the doc command, which
  replied *"unknown type `Tuple`"*:

  ```
  (1, "a", true).count()   →  error: type Tuple has no method `count`
  helix doc Tuple          →  error: unknown type `Tuple`. Try one of: Array, String, …
  ```

  That is hard to defend for a type the stdlib hands back from `enumerate`, `zip`, `top`,
  `frequencies` and both `items()` methods, and that ADR 0025 orders with `<` and accepts
  in `min_by`. Nothing recorded it as a decision — "tuples own nothing, by design" was an
  inference drawn from the silence, by a field build and by me. The silence was a gap, and
  it cost that build a hand-rolled `count / 2`.

  `values()` is the explicit bridge to the Array surface, named as Record and Dict name the
  same operation. A tuple deliberately gains nothing sequence-shaped of its own: no `map`,
  no `filter`, no `first`. Going through `values()` says at the call site that you are
  treating a fixed-size positional product as a sequence. A **homogeneous** tuple types as
  an `Array` of that element, so `(3, 1, 2).values().sum()` type-checks; a mixed one gives
  `Array<Unknown>` rather than a guess that would pass the checker and fail at run time.

  **The interesting half was the split.** Teaching the runtime alone left this:

  ```
  (1, 2).count()                  →  error: type Tuple has no method `count`
  {a: 1}.items().map(it.count())  →  [2]        ← worked
  ```

  Same `Value::Tuple`, two answers. The second receiver is `it`, whose static type is
  Unknown, so the checker waves it through to the runtime that now answers; a literal tuple
  has type `Tuple`, and the checker's receiver router had no arm for it. The two messages
  say which side spoke — `type Tuple has no method` is the checker, `a Tuple has no method`
  is the runtime — and the regression test asserts both receivers for that reason.

- **`has_feature(name)` — ask before calling, instead of provoking the failure.** ADR 0032
  gates the BODY, not the name: `re_match` in an appliance build still exists,
  type-checks and describes itself, and running it says what to rebuild with. What a
  *program* could not do was ask BEFORE calling, so a library that wanted to degrade
  gracefully had to provoke the error and catch it. A field build carries exactly that as
  a standing workaround.

  ```helix
  fn norm(s) = if has_feature("regex") then s.re_replace("[^a-z]", "") else s.lower()
  ```

  That is the same charge `type_of` was added to remove, in the words of its own doc
  comment: a language that can only discover something by provoking an error charges an
  exception for a question — measured there at 36x a plain lookup.

  Measured across two real builds of the same source: the default answers
  `regex=true, jit=true, native-df=true, appliance=false`; `--no-default-features
  --features appliance` answers `regex=false, jit=false, native-df=true, appliance=true`.

  **An unknown name is an ERROR, not `false`.** A typo answered with `false` would send a
  program down its fallback path forever, on every build, with nothing to see — the exact
  shape of a silent wrong answer this project keeps removing. Every feature Cargo.toml
  defines answers truthfully: `appliance, bio, database, dataframes, default, http, jit,
  managed, mimalloc, native-df, postgres, python, regex`.

  It reads a compile-time constant, so it is pure — `helix effects` reports
  `no authority, reproducible`. Its regression test asserts each answer against the
  compiler's own `cfg!` rather than against a fixed value, so it stays true in an
  appliance build and goes red if an arm is wired to the wrong feature.

- **`join` takes an options record, so the join TYPE can come from a binding.** It could
  only be a trailing string *literal*, so a library had to branch over five constants:

  ```helix
  fn on(l, r, k, how) = l.join(r, k, how)      # error: no column `left`
  fn on(l, r, how)    = l.join(r, @id, how)    # error: no column `left`  <- key PINNED
  ```

  The second line is the diagnosis: with the key pinned there is nothing for `how` to be
  confused with, and it still fails. The type was recognised by its SYNTAX, so every bare
  name in the argument list landed in the key set. Now:

  ```helix
  fn on(l, r, k, how) = l.join(r, k, {how: how})     # inner | left | right | outer | full
  l.join(r, @id, "left")                             # existing sugar, unchanged
  ```

  **Why a record rather than reading the value.** The tempting fix is "the last argument
  is the type if its value is a join kind". It trades a refusal for a wrong answer:
  `l.join(r, k1, k2)` where `k2` is `"left"` and no such column exists is a clean
  "no column `left`" today, and would silently become a left join on `k1` alone — a typo'd
  key quietly changing the join. Positional varargs plus an optional trailing value of the
  same type cannot be disambiguated, so the disambiguation is written down instead. A
  record can never be a key, so it works at any key count, leaves every existing call
  untouched, and extends to future options without another positional slot. It is the
  idiom `http_request({method, url, body?, headers?})` already uses.

  Misplaced options say so (`join options must come last`) rather than falling into the
  generic key error, and an unknown option is refused rather than ignored.

- **A string literal is a join key.** `df.select("price")` has always named a column, but
  `join` was the one name position that refused one, because a string was only matched at
  the trailing index where it means the join type. A string BEFORE the last argument is now
  a key — unambiguous only because the options record marks the type. A lone trailing
  string keeps its existing meaning, so `l.join(r, "id")` still reads `"id"` as the type
  and refuses for want of a key rather than silently changing what shipped.

- **`df.rename(old, new)`** — the same column under a different name, in the same
  position. A frame had no way to say this, and it was the last thing blocking a generic
  relation-attach in a library: aligning a child's foreign key to a parent's key IS a
  rename.

  ```helix
  fn attach(child, parent, fk, pk) = child.rename(fk, pk).join(parent, pk)
  attach(posts, users, "author_id", "id").columns()   # ["post", "id", "name"]
  ```

  Both arguments are ordinary evaluated strings, like `unique`'s and `column`'s, so a
  library passes its own parameters straight through — no new syntax, and none of ADR
  0028's name-position machinery. The `with`-value route could never express this: in an
  EXPRESSION position ADR 0028 makes a binding its *value*, so `f.with({to: from})`
  inserts the literal text `"author_id"` rather than that column's data. A rename is two
  NAME positions, which the language already spells.

  **Renaming onto an occupied name is refused**, with a message that says what it would
  have cost — silently discarding that column is a wrong answer wearing the shape of a
  successful call. Renaming a column to *itself* is a no-op rather than a collision:
  refusing it would make `rename(fk, pk)` fail exactly when the child already used the
  parent's name, which is the case a caller is least able to predict.

  Implemented once, as a **provided** trait method — "copy the column under the new name,
  then project in the original order" — rather than twice, so the two DataFrame backends
  agree here by construction instead of by two implementations that happen to match. The
  cost is two column-set rebuilds where a native relabel would need one; that is worth
  overriding when a measurement asks, and none has.

### Fixed

- **A column name captured from an enclosing scope resolved on one engine and not the
  other.** ADR 0028 says a binding in scope names the column; the VM implements that by
  carrying the call site's LOCALS in the column-verb op, and a lambda's capture is not a
  local of its own frame:

  ```
  fn f(d, lo) = ((x) => x.where(@ts > lo))(d)
  tree-walker: 2        VM / JIT: no column or variable named `lo`
  ```

  The capture was not merely unread — it was never **created**. A column verb's arguments
  are never compiled as expressions, so nothing ever asked to resolve a name inside them,
  so no upvalue was ever registered; the list would have been empty however carefully it
  was consulted. The compiler now offers every bare name in those arguments to
  `resolve_upvalue`, which mints the capture when the enclosing environment has one, and
  both engines consult the same three scopes in the same order: locals, then upvalues,
  then globals — the order a parameter shadowing a capture requires.

  Found by a field build within a day of v0.9.0, because nothing in the corpus put a frame
  predicate inside a lambda. Seven shapes are now covered on all three engines, and an
  enclosing `let` resolves as well, which is the same rule.

- **`with` and `join` now take a column name from a binding.** `select`/`sort`/`group`
  resolve a bare word through the column-name rule — a binding in scope wins, `@name` pins
  the column. ADR 0028 decided that for the positions where a name is READ and left the
  DEFINING position open in as many words ("does the same rule apply to the name being
  DEFINED?"); a join key it never reached at all. Both kept the old behaviour, and both
  failed in the two different ways the ADR was written to prevent:

  ```
  fn rename(f, to) = f.with({to: @author_id})
  rename(df, "id").columns()      # ["author_id", "to"]  -- a WRONG ANSWER, no error

  fn on(l, r, k) = l.join(r, k)
  on(a, b, "id")                  # no column `k` in the left frame  -- a REFUSAL
  ```

  Both are "a library's own parameter names are reserved words in data it has never seen",
  which is the sentence ADR 0028 opens with — and the argument that settled the read
  positions is about the library author's blindness to the caller's schema, which defining
  a column shares exactly. A `with` record's KEY and a join key are name positions, not
  expressions, so they now resolve the way every other name position does, and only a
  `Str` binding counts — a name bound to a number or a frame is a type
  mistake, not a column, and treating it as one would turn that mistake into a silent
  lookup of something that can never exist. All three engines agree across eight shapes.

  All three engines had *agreed* on the old behaviour, so the differential oracle could
  never have found this: unanimous is not the same as correct.

- **A clock test could fail on a host event.** `now()` was asserted to advance across two
  processes, unconditionally, on the reasoning that a WSL2 clock resync could only make the
  advance too small. A resync can step the clock **backward**, and then that assertion fired
  before the retry loop below it — whose condition the same step trips — ever ran:

  ```
  bash `date`      helix now()      advance
  1788318926.990   1788318926.333   -0.660   (bash itself: -0.655)
  ```

  The two agree to 5 ms, so `now()` was reporting the wall clock it was given, correctly.
  The claim is now made against this process's own `SystemTime`, which a resync moves
  identically — so it cannot flake, and it is strictly stronger: it also catches
  milliseconds reported as seconds, a timezone baked into the value, and the wrong epoch,
  none of which "is it bigger than zero" could see. Verified by sabotage: a +3600s and a
  +200s offset both go red, a +30s offset stays green inside the stated window.

- **A `String` or `Bool` argument silently cost up to 46x, by falling off the automatic
  memo cache.** The cache keyed on `Int` and `Float` only, so threading a tag through a
  recursion — an ordinary shape — quietly turned a linear function exponential again:

  ```
  fib(30), identical work, only the ARGUMENT SHAPE differs
  f(n)                     0.006s
  f(n, tag)   tag: Str     0.230s      -> 0.005s
  f(s)        s: Record    0.439s      -> unchanged, and deliberately so
  ```

  A `Str` keys up to 64 bytes (`MEMO_MAX_KEY_BYTES`); past the cap the call is not
  memoized, which is correct and merely uncached — never a truncated key, which would let
  two different strings collide and return a wrong answer. A Record, Array or frame is
  still never a key: those are `Rc`-shared structures of unbounded size, so hashing one
  means walking it on every call and then retaining it for the life of the table.

  **The two halves of the rule are now one definition.** Eligibility was a list at the
  call site (`all(matches!(v, Int | Float))`) while the projection carried an unreachable
  `_ => MemoArg::Int(0)` for everything else. They agreed, so nothing was wrong — but
  nothing held them together, and the failure drift produces is the worst kind available:
  every ineligible value keys as the SAME `Int(0)`, so unrelated calls collide and return
  each other's results, silently, with all three engines agreeing. Eligibility is now
  *defined* as "every argument projects".

  Verified by sabotage: projecting `Str` to a constant returns `1094600 1094600` where the
  answers must differ, and `Bool` likewise `89000 89000`. Removing the length cap stays
  green, correctly — an uncapped key is still a right key, only an unbounded one — and the
  test says so rather than implying coverage it does not have.

- **The performance gate reported PASS when every workload failed to run.**
  `perf-verify.sh` is what enforces "no regression", and it `cd`s to `bench/crosslang`
  before measuring — so a binary path given relative to where the caller stood stopped
  resolving. Every run then failed to the script's own sentinel, and 999/999 is 1.00:

  ```
  b1_scalar    999s->999s (1.00)   1024K->1024K (1.00, +0MB)
  ...
  PASS — candidate has no wall/RSS regression vs baseline
  ```

  Seven dead workloads, reported as a perfect result, by the one gate whose whole job is
  to refuse that. Found by running it. Three fixes, smallest first: both paths are
  absolutized *before* the `cd`, which makes the documented usage work rather than merely
  fail loudly; a preflight runs one workload on each binary and exits 2 if either cannot;
  and the sentinel is treated as a failure wherever it survives instead of as a number to
  divide. Verified by sabotage — the original relative-path call now measures correctly,
  a missing binary and a binary that cannot run a workload both exit 2 with the reason.

### Documentation

- **Float arguments are memoized, and three places said they were not.** The exclusion was
  real once and was replaced rather than kept: floats key by `to_bits`, so bit-identical
  floats share a result, `+0.0` and `-0.0` key separately instead of wrongly sharing, and a
  NaN keys against itself. Measured: `fibf(32.0)` runs in 0.005s against 0.006s for the
  integer `fib(32)`, while the same recursion made non-memoizable takes 0.124s at
  `fibn(28.0)` — 25x longer on a quarter of the work. `caching-and-memory.md` also now
  states the rule that follows from this and was nowhere written down: a **non-number**
  argument is never a key, so a function taking a Record or String spec is not memoized.

## v0.9.0 — 2026-09-01

### Changed

- **A method call is resolved by its receiver, not by its name.** (ADR 0045.) UFCS was
  gated at PARSE time on `registry::is_any_method` — a global test on a name, made at a
  point where the receiver does not exist. Every good verb name is some type's method, so

      where  select  first  count  all  any  join  sort  take  drop
      insert  get  keys  values  filter  map  sum  min  max  unique

  were all unusable by a user's own library: `fn where(q, c)` two lines above `q.where(c)`
  was invisible, and the call died with ``type Record has no method `where` ``. A query
  builder, an ORM, a pipeline DSL — none could be written in Helix, and nothing said why.

  A failed dispatch now retries as `name(recv, args…)` against a declared `fn`, then
  against a builtin. A type that OWNS the name never falls back, so an array keeps its
  comprehension and a DataFrame keeps its column verb — **in the same program**, chosen by
  what the verb is called on:

  ```
  fn where(b, c) = { tbl: b.tbl, conds: b.conds.concat([c]) }

  q("people").where("age > 40").select("name").all()   # the user's verb
  [1, 2, 3].where(it > 1)                              # the comprehension
  frame.where(@age > 40)                               # the column verb
  ```

  The two families the compiler routes by TYPE — `select`/`group`/`with`, and the
  comprehension loops — have no dispatch to fail, so they now emit BOTH readings behind a
  new `Op::ReceiverIs`, the receiver-test opcode `docs/dx-plan.md` said this would need.
  The receiver is compiled once into a hidden local, so its side effects happen once
  whichever branch runs. The tree-walker CALLS that opcode's predicate rather than
  restating it, and a wrong-arity fallback raises from the one `arity_err` both engines
  already share.

  A local, a global, or an alias (`h = id`) of the same name still shadows the function,
  identically on both engines. The parser's own desugars (`sort_by`, `take_while`,
  `zipmap`, `position`, …) still win, which is recorded in `docs/dx-plan.md` rather than
  left to be discovered. Nothing is spent on the success path: the argument clone the old
  fallback made BEFORE dispatch is gone, because `call_method` only borrows them.

  Found and fixed on the way: `Op::DfColumnVerb` raised its own sentence for a
  non-DataFrame receiver ("expected a DataFrame, got Record") where the tree-walker raised
  the ordinary method error — a pre-existing divergence, reachable whenever the checker
  could not pin the receiver down.

- **The native DataFrame engine is the default; polars is now the oracle only.**
  (ADR 0033 Stage 4.) `default` and `bio` pull `native-df`. Polars stays behind the
  `dataframes` feature because an engine cannot be its own evidence —
  `scripts/dfdiff.sh` running every tracked program under both engines is what says
  the replacement means the same thing, so the oracle outlives the default it
  replaced.

  | | with polars | shipped now |
  |---|--:|--:|
  | binary (full features) | 120 MB | **31 MB** |
  | stripped | 77 MB | **20 MB** |
  | crates compiled | 1,566 | **192** |
  | startup (like-for-like) | 4.9 ms | **2.96 ms** |
  | startup (appliance profile) | — | **2.5 ms** |

  **The feature that adds a second engine inverted**: a dual-engine build is
  `--features dataframes` now, not `--features native-df`. A dual build also
  DEFAULTS to native, so a dev binary answers exactly as a shipped one does —
  it defaulted to polars, which would have had every developer and every CI job
  exercising the oracle while every user ran the shipped engine.

  Every verb is faster. At 1.6M rows on materialised frames with every output
  consumed, min-of-7 (polars → native): `group` 20.7 → **5.2 ms**, `join`
  84.6 → **29.9**, `unique("col")` 9.0 → **3.2**, `with` 49.0 → **19.8**, `sort`
  74.5 → **38.1**, `where` 26.0 → **13.6**, `unique` 33.2 → **23.4**.

  `--features python` still requires `pyo3-polars`; it is the one configuration
  where polars reaches a shipped binary.

### Fixed

- **A single `import` line silently disabled two features.** `module::load` namespaces
  every top-level name once a second file is involved (`fn where` is stored as
  `m0$where`), and two lookups asked for the name written in the source instead:

  - the ADR 0045 **UFCS fallback** — a method call site says `where`, because a method name
    is not a top-level name and must not be rewritten. The lookup missed, and "no such
    function" is indistinguishable from "no fallback", so the call died with the pre-UFCS
    error. The feature was present in exactly the files that do not need it and absent from
    every file that does — a library's consumer always has an import.
  - **`fn main`** (ADR 0037) — `climain::find` matched `name == "main"`, so a program that
    took command-line arguments became one that refused them, and D6's refusal of an
    unbindable parameter stopped firing with it.

  A method call site now carries the name its fallback resolves to, filled by the loader
  with the same precedence a free call gets; `climain::find` takes the entry module's
  prefix (matching any `*$main` would have let an imported library's `main` hijack the
  entry point). Neither was reachable by any existing test, because every UFCS corpus
  program and every `fn main` test is a single file — the regression test is a multi-file
  one.

- **`helix effects` leaked the loader's namespaced names.** A multi-file program rewrites
  every top-level name to `m<N>$name`; error messages strip that before display, and the
  report did not — so it printed `m8$version` and `m9$_status`, a spelling that appears in
  no source file and that nobody can grep for. Both the text and `--json` forms show the
  names the source uses now.

- **A `Connection` did not own its method names.** It was in no method table, so
  `type_owns_method` answered false and a user's own `fn query(c, sql)` silently took a
  call meant for the database — matching arities, no error, a program that never reaches
  the server. `helix doc Connection` now answers too.

- **A frame or a group reaching a function as an untyped parameter lost its verbs.**
  Every DataFrame verb is routed by TYPE, and when the checker could not prove the
  receiver the compiler guessed — evaluating the arguments as values, where a frame verb's
  arguments are column names:

  ```
  fn adults(f) = f.where(age > 40)     # bare column names, ADR 0039's own spelling
  walker: 2                            VM / JIT: `age` is not defined
  ```

  A `@column` argument was the only hint that switched the route, and a bare name carries
  none — so the shape that broke is the one a database helper is written in. The same
  guess was in `sort`, `drop_missing`, `drop_nan` and every grouped aggregation
  (`g.mean(v)` → "`v` is not defined"), so the fix covers the family: both readings behind
  `Op::ReceiverIs`, decided on the value. **Twenty cases across the two receivers now agree
  on all three engines, where twelve diverged.**

  One consequence worth naming: the String predicates a query has had since v0.7.0
  (`@name.starts_with(p)`, `re_match`, and a bare `name.starts_with("a")`) now survive
  a receiver the checker cannot prove, so a helper that takes a frame as a parameter
  reads exactly like the one that takes a connection. That is one query surface rather
  than two, and it is what the routing fix buys beyond the bug it closes.

  It costs nothing measurable: an unproven receiver never fused anyway (the chain analysis
  cannot see an array through a parameter), so guard off → on leaves the unproven/pinned
  ratio at 1.335 → 1.341 on 4M elements. `map` is untouched — a frame owns no `map`, so
  there was never a second reading to choose between.

  Six error-wording divergences went with it: a group was refused only after its arguments
  were evaluated, so the message named `v` rather than `sort`; `scan` on a bad receiver
  reported "no method `map`", naming a call that appears nowhere in the source; and four
  sentences were written once per engine. Each is a single constructor now.

- **A split's other branch skipped ordinary method dispatch.** The first version of the
  fix below sent every non-frame receiver straight to the user's function, so a type that
  OWNS the name lost its own method: `Array` owns `join`, and `xs.join(",")` through an
  untyped parameter went to a four-parameter `fn join` — the tree-walker answered and the
  VM raised. Every split now emits the ordinary `Op::Method` with the fallback attached,
  which is the same rule the walker runs, rather than re-deciding it.

- **A user's `fn join` was taken by the DataFrame's `join`, and the engines disagreed.**
  `join` is compiled by type like the column verbs, but with no requirement that an
  argument mention a `@column` — a key may be written bare — so an `Unknown` receiver
  routed to the frame join whatever the arguments were. It took a chain to reach: a record
  literal types as `Record` and declines, while a user verb's unannotated return is
  `Unknown`. The tree-walker dispatched on the runtime value and answered; the VM raised
  ``` `join` takes 1 argument, got 3 ```. It now emits both readings behind
  `Op::ReceiverIs` like the other two families.

- **A doc example could not expect padded output.** The expectation lives in a `##`
  comment, where trailing spaces are invisible and every formatter strips them — so they
  are trimmed from the expectation, and must be. The comparison then trimmed only the END
  of the whole output, which reaches the last line and no other, so a fixed-width column
  anywhere above it could match nothing writable. Both sides are compared line by line now.
  Leading whitespace is still significant: indentation is structure.

- **The doc-example lint could be satisfied by an example that never runs.**
  `helix test` reads `>>>` examples from `##` doc comments only — a plain `#` is prose.
  The lint counted a `>>>` on any comment line, so `# >>> f(21)` cleared the finding and
  executed nowhere. A codebase that comments with `#` throughout would have closed every
  finding that way and finished with a green lint over examples nothing runs, which is the
  one thing the rule exists to prevent. The lint now requires `##`, says so in the message,
  and a test asserts the two AGREE rather than testing either alone.

- **The long-`let` lint had its two constructs the wrong way round.** `do { … }` and
  `let a = …, b = … in …` lower to the same node, while `let … in let … in` is a nest of
  single-binding nodes — so the rule fired on `do` blocks, advising `do { … }`, which they
  already were, and never fired on a chain at any length, which is its actual target. The
  node records which form it was written as, and the rule counts the chain.

- **A password could reach an error message.** `postgres_query`'s URL parser echoed the
  whole raw URL back when it failed to parse. An error is the most widely copied text a
  program produces, and a credential that reaches one has escaped.

- **`read_csv` accepted ragged rows on one engine and refused them on the other.**
  A short row pads with missing and a long row truncates to the header — the
  behaviour `tests/cli.rs` records as policy, because files real pipelines emit
  should stay countable and readable column-wise. The native engine errored
  instead. Making `read_csv` strict is a decision that belongs in an ADR, not a
  side effect of swapping engines.

- **A bad join key did not say which frame was missing it, on the native engine.**
  `validate_join_keys` is the seam's shared diagnostic — "so every backend produces
  identical Helix error messages" — but it had exactly one caller, in
  `backend/polars.rs`. Native fell through to a generic column lookup and dropped
  the only part a join error needs. A `#[cfg_attr(not(feature = "dataframes"),
  allow(dead_code))]` on the validator had been quietly accepting that a
  native-only build compiled it unused.

- **`helix` told you to rebuild with the engine you already had.** The hint for an
  unavailable `HELIX_DF_ENGINE` named a fixed feature; it now names the feature
  that supplies the MISSING engine.

- **A `now()` test failed about one gate run in four.** WSL2 resyncs the guest wall
  clock against the host, so `now()` can advance less than a `sleep` while
  `clock_monotonic` reports it correctly. The test retries rather than skipping,
  because skipping would make a real defect indistinguishable from a host
  correction — a guard that cannot fail.

### Internal

- **Five corpus programs, covering ground the differential had never touched.**
  All three divergences above were invisible for one reason: of 157 corpus files,
  **none read a CSV** and none joined on a bad key. A differential is evidence only
  for what its corpus exercises. `df_ragged_csv`, `df_join_bad_key`,
  `df_unique_keys`, `df_group_keys` and `df_join_dense_edges` take dfdiff from 129
  to 134 programs.

- **`bench/df/`** — a DataFrame benchmark that refuses to measure above load 1.5,
  asserts both engines printed the same thing before reporting any timing, and
  treats a divergence as outranking every number. Every program consumes its result
  through `.column(...)`: a lazy engine answers `.count()` without materialising
  anything, and timed that way polars read 0.11 ms for a sort that costs 74 ms.


### Added

- **PostgreSQL, spoken directly.** (ADR 0044.) `postgres_query(url, sql, params?)` returns
  a DataFrame; `postgres_open(url)` returns a connection that answers
  `c.query(sql, params?)`. Behind `--features postgres`, verified against a live
  **PostgreSQL 19 Beta 3**.

  ```
  db = postgres_open("postgres://user:pw@host/db")
  db.query("select name, age from people where age > $1", [40])
    .where(@age < 55)
    .select(@name)
  ```

  **Zero new dependencies.** The wire protocol has been frozen since 2003 (18 added 3.2,
  19 carries it backward-compatibly, and `libpq` still requests 3.0), and SCRAM-SHA-256
  needs only `sha2`/`hmac`/`base64`/`OsRng` — all already core. `libpq` would have ended
  the binary's no-system-dependency property; a driver crate would have brought an async
  runtime into a synchronous language.

  **TLS is on by default, and the server cannot turn it off.** `libpq` defaults to
  `sslmode=prefer`, and so does Go's `pgx`: if the server answers "no TLS", the session
  continues in plaintext and the password exchange is readable by anyone on the path.
  Helix has two modes rather than six — `verify-full` (the default: TLS, chain to a trusted
  root, hostname checked) and `disable` (plaintext, spelled out by the person who wants
  it). `require` and `verify-ca` are refused *with the reason*, because each is a trap with
  a name; a private or provider CA is a file (`sslrootcert=`), never a switch that turns
  checking off. An unknown `sslmode` value or an unknown parameter is an error, not a
  silent default. Measured cost: **+1.4 ms per connection, nothing per query.**

  **Read-only from the first byte**, sent as a startup parameter rather than a
  `begin transaction read only` — so the session is read-only before a statement could be
  sent, at zero round trips. An `insert` or a `create table` comes back as SQLSTATE 25006
  from the server, not from a client-side blocklist.

  **There is no `close` to forget.** Helix values are reference-counted, so a connection's
  socket shuts when the last handle goes — deterministically, the same rule `Lock` relies
  on. Five queries cost **20.7 ms through five connections and 6.0 ms through one**;
  a `pg_stat_activity` check pins that three connections opened inside a function are gone
  when it returns.

  Parameters are values (`$1`, never string interpolation), `NULL` reads as `missing`,
  unknown column types read as text rather than failing, and the capability label is `net`
  — refused without it, like every other network verb.

- **`[capabilities]` in `helix.toml` is a real authority ceiling.**

  ```toml
  [capabilities]
  fs = "read"     # omitted | "read" | "write" | "all"
  net = "on"      # omitted | "on"
  process = "on"  # omitted | "on"
  ```

  The manifest used to *refuse* this table on purpose: `deny_unknown_fields` was added
  because a `[capabilities]` block that parsed and did nothing "looked like it restricted a
  program's authority and did nothing at all — the worst shape a security control can have".
  This is that block finally meaning something.

  - **Present means enforced.** A table that declares `net` and says nothing about `fs`
    denies both filesystem effects, **with no environment variable anywhere**. A declaration
    that only takes effect when someone remembers to set a variable is not a declaration.
  - **The environment narrows, never widens.** `HELIX_ALLOW_FS=all` against `fs = "read"`
    still denies writes. That is what makes the file worth reading: it states the most the
    program can do on *any* machine, under any deployment. `HELIX_CAP=audit` cannot weaken a
    declared ceiling either — audit *allows* the access it logs, so honouring it would let
    the environment widen authority by spelling a mode.
  - **But it can narrow.** `fs = "all"` declared with `HELIX_ALLOW_FS=read` denies writes, so
    a deployment may hold a program to less than it declared.
  - **Absent means today's behaviour**, so nothing existing breaks. Default-deny would break
    every program, and security that makes a tool unusable gets turned off wholesale.

  A dependency's `[capabilities]` is **not** consulted: a library cannot grant itself
  authority the importing program did not declare. A misspelled grant (`fs_read = "on"`) is
  refused rather than read as an absent one, and an unparseable value (`net =
  "example.com:443"`, which is what ADR 0021's eventual host:port design would suggest) names
  the key and says why.

- **`installing_a_package_executes_no_code`** guards a property that was an accident.
  Resolving a dependency reads bytes, verifies a hash and unpacks an archive — no `setup.py`,
  no `postinstall`, no `build.rs` — so a compromised package cannot act until a program
  imports and calls it. Unlike the unwrap budget it is modelled on, it has **no raise path**;
  and it was verified to *fail* (injecting a `Command::new` reports the file and line), not
  merely to pass.

### Changed

- **A package name is validated where its author can fix it.** The identifier rule was
  enforced on a *consumer's* dependency key while a package's own `name` went unchecked, so a
  package could call itself `my-package` and hand the error to whoever depended on it.
- **A dependency key must agree with the package it points at.** `helix add ui --path ./web`
  wrote a key `ui` pointing at a package named `web`, and since `import ui.x` resolves
  *through the key*, the program imported a package under a name its author never chose.
  Refused now, naming both. A target with no manifest declares no name and so cannot
  disagree — that stays allowed.


- **`helix build` says which runtime a program needs.** `--runtime` made the artifact's
  size a choice; it did not make it an informed one. The only way to learn whether a
  program touched a DataFrame, a genomics reader or the HTTP client was to build against a
  smaller runtime and watch it fail at run time.

  ```
  built standalone executable: prog (6.7 MB)
  needs: http, regex
  ```

  or, when nothing optional is reached, the suggestion **and what else it costs** — because
  the first line alone reads as "costs nothing":

  ```
  needs: no optional feature
    `--no-default-features` would serve this program; that also drops jit and mimalloc,
    which change speed, not answers
  ```

  **The classification was measured, not reasoned about** — every candidate run against a
  `--no-default-features` runtime. Guessing got four wrong: `read_bed` / `dna` / `align`
  need nothing despite living in the genomics module; `read_json` returns Helix values, not
  a frame; **`listen` is ungated, because `http` gates the client, not the server** — which
  is exactly why a minimal runtime still serves HTTP; and `re_replace` looked ungated only
  because the probe called it with the wrong arity, so an arity error masked the gate.

  Getting it backwards matters in one direction: telling someone they do not need
  `dataframes` hands them an artifact that dies on its first frame. So the pass walks the
  exhaustive `visit::walk_stmt` (a new `Expr` variant fails compilation rather than being
  skipped), `every_builtin_declares_its_feature` pins the gated set, and the pass
  over-reports rather than under-reports.

### Changed

- **`build`, `new`, `add`, `sync` and `verify` print one report structure.** Five
  hand-rolled `println!` blocks is five chances to drift; one structure renders a terminal
  an aligned, coloured block and a pipe flat `label: value` lines, from the same rows in
  the same order.

  The plain form's *shape* is part of the contract — one fact per line, no alignment
  padding to strip, and no multi-byte separator in a line a script splits. Rendering it
  found three defects: a 212-byte artifact reported as `0.0 MB` (the same category error as
  an axis tick printed with the value formatter), the rich middle dot leaking into piped
  output, and notes running off the terminal to wrap mid-word under the value column.

  `helix sync` now shows each package beside its hash prefix, since the hash is the point of
  a lockfile.


- **`helix build` bundles a program AND everything it imports.** Any program with an
  `import` was refused outright, so a Helix program with a library could not be shipped at
  all. Nothing in the design required that: the overlay held one source string, while the
  module loader had already collected every module's source. The workaround — inlining by
  hand — pushed a field user into reimplementing Helix's lexer, where they got the `{{`
  doubling convention wrong and desynchronised 15 KB into one token.

  **A bundled program is loaded by the same resolver an interpreted one uses.** `load_file`
  and the whole import ladder are untouched; only the three questions they ask of the world
  — does this path exist, what is its canonical form, what does it contain — are answered
  from the bundle's archive instead of the filesystem. So an import cannot resolve one way
  from source and another way from a bundle, which is a stronger property than two
  implementations that agree today.

  Modules are keyed by their path **relative to the project root**, recorded at the moment
  of resolution rather than derived afterwards from a canonical path — only the resolver
  knows which rung of the ladder matched. Two consequences fall out:

  - Errors inside a bundled dependency name the module (`util.helix:1:32`), not the build
    machine's directory layout, which storing canonical paths would ship inside every
    artifact.
  - **Two files claiming one key is refused, naming both.** A package dependency outranks
    the project root in the ladder, so a dep's `mathlib/go.helix` and a project file reached
    as a sibling at that path are distinct files with one key. The pinned case *interprets
    correctly* — both modules load, printing `2 1` — so silently archiving one of them
    would have shipped an artifact that answers differently from the program it was built
    from.

  `listen(port, shards)` works in a bundle: a shard cannot re-read a path, because a bundled
  program has none, so it re-enters through the archive.

  The overlay is versioned `HLXBND02` and **`HLXBND01` is still read** — `--runtime` means
  the binary that writes an overlay and the one that reads it need not be the same version.

### Fixed

- **A write that fails is an error, not a bug report — and not silence.** The four output
  sinks disagreed about what a failed write means, and both answers were wrong.

  `print` used `println!`, which **panics** on a failed write. `helix run prog.helix >
  /dev/full` reached the user as

  ```text
  error: internal error (.../stdio.rs:1166): failed printing to stdout:
         No space left on device (os error 28)
  help: this is a bug in Helix; please report it with the program that triggered it.
  ```

  with exit 134 and a core dump — telling the author of a correct program to file a Helix
  bug because a disk filled up. ADR 0024 says user input never aborts the host.

  `emit` / `write` / `elog` went the other way and discarded the error, on the stated
  grounds that "errors writing to a closed pipe are the consumer's business". That was true
  when written and **expired when `main.rs` restored `SIGPIPE` to `SIG_DFL`**: a closed pipe
  now kills the process by signal, like any other Unix tool, and never surfaces as an
  `Err`. So that arm could only ever swallow a *genuine* failure — reporting success for
  output that never landed.

  All four now report `could not write to stdout: <cause>` and exit non-zero.

- **The last line a program prints must reach the device.** Rust flushes stdout as the
  process exits and **discards the result**, so a program whose output never landed still
  exited 0. A single `print` to a full device reported success while writing nothing, while
  enough output to overflow the line buffer failed correctly — the worst shape a bug can
  take, working on the big case and lying on the small one. `main` now flushes stdout
  itself and makes a failure there the exit code.

  The flush is on the exit path rather than in `print` deliberately: putting it in `print`
  would buy correctness with a syscall per line forever.

### Changed

- **`print` costs 2.5x less.** Measured on 200,000 lines piped to `/dev/null`, minimum of
  five runs, same binary configuration before and after:

  | | before | after |
  |---|--:|--:|
  | wall time | 0.25 s | **0.10 s** |
  | overhead per call | 1.20 us | **0.45 us** |

  Three removals, no behaviour change:

  - **`RenderOpts::auto()` now detects the environment once.** It ran per `print`: an
    `isatty`, a `TIOCGWINSZ` ioctl, six `env::var` lookups and three string matches — two
    syscalls for every line a program ever wrote. Nothing can change the answer under a
    running program, since no builtin sets an environment variable. Terminal *width* stays
    live, because a terminal can be resized and rich output is human-paced; the piped path,
    which is where a program writes a million lines, never asks.
  - **The capture copy is no longer built when capture is off.**
    `captured(&format!("{s}\n"))` allocated a second copy of every line printed, purely to
    pass it to a function whose first act is to return `false` unless `helix check` armed
    the sink.
  - **One argument takes a direct path.** `join` on a one-element `Vec` allocates a second
    `String` to copy the first into; `print(x)` now hands the rendered value straight back.

### Added

- **`helix build --runtime <path>` — a bundle that does not carry its own interpreter.**
  `helix build` produced a self-contained executable by embedding the runtime, which is the
  right default and the wrong only option: a directory of twenty tools shipped twenty copies
  of the same interpreter. Pointing a bundle at a runtime already on the machine takes it
  from **2.4 GB to 6.7 MB, byte-identical in behaviour**.

  A bundle is refused as a runtime. Nesting one inside another would produce a file that
  looks like a program, runs like a program, and re-enters the loader a second time.

- **`HELIX_PLOT=braille | blocks | ascii` — the glyphs a chart draws with.**

  This exists for the reason `HELIX_BOX=ascii` does, and the measurement came first: every
  row a plot emits is *exactly* the same width, in every glyph set, pinned by
  `plot_rows_are_column_exact`. So a plot that arrives sheared into scattered dots is not a
  bug on this side to hunt — it is the terminal's FONT rendering the braille dots at a
  different advance width from the braille blank (U+2800) they are padded with, and nothing
  here can repair a font. What this side can do is offer a set the font certainly has.

  Resolution falls `2x4` → `2x2` → `1x4` dots per cell. The ASCII ramp picks by the mean row
  of the lit dots rather than collapsing the cell, so a rising curve still rises — a
  fallback that renders but cannot be read would be worse than none.

### Changed

- **An axis tick is a POSITION, and stopped being formatted as a value.** `fmt_num`
  preserves what a reader needs to round-trip a result. That is correct for a printed value
  and wrong for a label, and reusing it made a sine plot's top tick read
  `9.974949866040545` — seventeen significant digits to say "about ten", in a gutter that
  then had to be that wide on **every row of the plot**. Three significant figures is the
  whole requirement: **the gutter went from 21 columns to 8.**

  Whole numbers stay whole (an axis from 0 to 10 says `10`, not `10.0`) and anything outside
  a readable range falls back to an exponent rather than growing the gutter without bound.

  Histogram bucket bounds are deliberately **unchanged**: `1.5–4` describes the data's own
  boundaries, which a reader may need exactly. That is a value, not an axis.

- **A multi-line record starts every value at one column.** The multi-line form is only
  reached when a record is too wide to inline, which is exactly the case where a reader
  scans *down* the values rather than reading across one pair — and `count: 7` above
  `median: 3.0` above `min: 1.5` started them at three different columns for no reason.
  `summary()` is the surface where this showed most, being the most-called introspection in
  the language.

  The pad is measured from the plain key, not the painted one: colouring may have wrapped it
  in escapes that occupy no columns, and padding by the painted width would misalign exactly
  when colour is on.

- **A bar carries its value at its own end, not at a shared right margin.** Right-aligning
  the numbers bought a comparison the chart already makes — length IS the comparison in a
  bar chart — and paid for it by stranding each number up to a bar-width from the bar it
  belongs to. On `[1, 5, 2, 8]` at a wide terminal the `1` sat about a hundred columns from
  its own bar, which is where the association between the two is lost. Adjacent, the numbers
  trace the bars' own profile, so the comparison survives *and* the association returns.

- **A denied capability names a grant that exists.** The refusal pointed at a single
  variable regardless of which effect was denied, so following it verbatim did not lift the
  denial. Each effect now names its own: `HELIX_ALLOW_FS=read`, `=write`, `HELIX_ALLOW_NET`,
  `HELIX_ALLOW_PROCESS`. The process hint additionally says what granting it means — a
  subprocess reaches whatever ITS permissions allow, including the filesystem and network
  you just declined (ADR 0037 D3).

- **`helix` with no arguments and no terminal refuses instead of hanging.** It started an
  interactive session and then waited forever on a pipe that would never carry a keystroke.
  It now exits 2 and names the likeliest cause — a binary built by `helix build`, which is
  stripped and cannot find its entry — while keeping the discovery map (`helix help`,
  `helix doc [Type]`, `helix describe <name>`) that made bare `helix` the place a new user
  lands.

## v0.8.0 — 2026-08-30

### Added

- **`html_escape(s)` — the escaper every server-rendering program was hand-rolling.** There
  was one inside the compiler for `to_html` and no way to reach it, so every program wrote
  its own — which is how a four-of-five escaper spreads.

  One implementation now backs both. It **scans before allocating**: text with nothing to
  escape is returned unchanged, sharing the original string, where the old form ran four
  sequential `replace` passes and allocated four times per cell regardless. And it escapes
  the fifth character (see Changed).

- **`DataFrame.tail(n)` and `DataFrame.slice(offset, len)` — the row window.** A frame had
  `head(n)` and nothing else, so a sorted frame could not be cut into chunks: reclustering a
  store means starting somewhere other than row 0.

  `tail` is **not** sugar over `slice` — expressing it as one needs the row count, which a
  lazy frame does not cheaply have, so `df.tail(5)` would silently materialize a frame you
  were careful to keep lazy.

  Both **clamp rather than refuse**: an offset past the end is an empty frame and a length
  past the end is short. Same rule as `read_at`, for the same reason — that is how a final
  partial chunk reads, and erroring would force the caller to compute the row count first. A
  NEGATIVE offset is refused, because that question already has an answer (`tail`).

  Note `.where(p).slice(0, n)` and `.slice(0, n).where(p)` are different questions — the
  first n matching rows, versus the matching rows among the first n. Both are pinned.

- **`dataframe(dict)` — a schema that is not syntax.** `dataframe()` took a RECORD, and
  record fields are source text, so a column could not be named at run time. A store whose
  chunk schema comes from the data could not build a frame at all.

  ```helix
  dataframe(names.reduce(dict(), (acc, n) => acc.insert(n, column_for(n))))
  ```

  **Column order differs from the record form, deliberately:** a record keeps the order
  written, a dict is sorted, so `dataframe(d)` yields columns in sorted name order. A Dict
  has no insertion order, so inventing one would be a claim about where the frame came from
  that nothing supports. Both are deterministic; `select` fixes an order that matters. A
  non-string key is refused by name rather than stringified, since `1` and `"1"` would
  otherwise merge into one column. See ADR 0043.

- **`Bytes` — a value that holds what a `String` cannot.** ADR 0041's storage substrate named
  its own ceiling: a Helix `Str` is UTF-8 by definition, so `read_at` had to refuse a slice
  that splits a character, and a packed integer, a bitmap, a compressed block or a hash
  digest had no representation at all.

  ```helix
  b = read_bytes_at("db/pages", 4096, 4096)   # a page `read_at` must refuse
  print(b.byte_at(0), b.to_hex(), b.length())
  b.write_at("db/pages", 8192)                # update one page in place
  ```

  **Widening `String` was never the alternative.** If a `Str` could hold arbitrary bytes,
  every string operation would have to answer "what if this is not text" — `upper`, `chars`,
  `split`, every regex verb — and somewhere the answer would be wrong, silently. Two types
  means each one's operations are total.

  The surface mirrors `String` where the operation means the same thing (`length`/`count`,
  `is_empty`, `take`/`drop`, `slice`, `concat`, `write_to`/`append_to`). Where they differ,
  they differ for a reason: `byte_at` is O(1) and answers an `Int` where `char_at` is O(i)
  and answers a string, and **`to_string()` can fail** — it refuses by name rather than
  substituting U+FFFD, which would silently change the data on the way out. In:
  `read_bytes`, `read_bytes_at`, `from_hex`, `from_base64`, `"…".to_bytes()`.

  **Ordered lexicographically by byte** — the order a key index is built on, and the same
  order `to_hex()` produces, so `a < b` and `a.to_hex() < b.to_hex()` always agree. `sort`,
  `min` and `max` accept them, because a type that compares with `<` but cannot be sorted is
  a split of the kind this project treats as a bug.

  **Prints as hex, in full, never truncated.** An elision would hide exactly the byte a
  reader is hunting, and printed output is a frozen format here — a `…` could not be removed
  later without a versioned event.

  Out of the first cut and refused BY NAME rather than silently accepted: a dict key (use
  `to_hex()`, which preserves the ordering), JSON (use `to_base64()` — base64 in JSON would
  not round-trip, since it would come back a `Str`), and DataFrame columns. See ADR 0042.

- **`lock_file` / `try_lock_file` — a lock the KERNEL holds, so it releases when its holder
  dies.** `create_new` is atomic and is the right answer for a content-addressed write, but
  as a lock it has the one flaw that matters: the file is still there after the holder
  crashes, and the next process cannot tell a live writer from a corpse. Every remedy at
  that level is a guess — a PID that may have been reused, a timestamp that may be a long
  pause, a heartbeat that is one more thing to get wrong.

  A kernel lock lives on an open file description, so it is released by `release()`, by the
  handle being dropped, by the process exiting, **and by SIGKILL**. Measured both ways in
  one test: after `kill -9`, the kernel lock is free and the lock file still reports busy.

  ```helix
  l = try_lock_file("db/.lock")        # `missing` if another process has it
  if l.is_missing() then ... else ...  # `== missing` PROPAGATES (ADR 0001) — use is_missing
  ```

  `try_lock_file` answering `missing` is an ANSWER, not a failure: a store that reports
  "another process has this open" beats one that hangs with no output. A `Lock` answers
  `release()` (idempotent, and says whether *this* call released it), `held()` and `path()`.

  **Advisory on every platform** — they exclude other lock takers, not other writers. Named
  here rather than discovered during a corruption.

- **A durable-storage substrate: `rename`, `fsync`, `sync_dir`, `create_new`, `file_size`,
  `read_at`, `write_at`, `truncate`, `remove_dir`.** A correct storage engine could not be
  written in Helix, and a field report building a versioned store established exactly why:
  the filesystem surface had no `rename`, so write-temp-then-rename was inexpressible, and
  no `fsync`, so "written" meant "reached the page cache" — which a power loss discards.

  These land as ONE set rather than the three that were blocking, because a partial
  durability story is worse than none: a program that calls `fsync` and skips `sync_dir`
  believes it committed and, after a crash, did not. A durable commit is exactly
  `write` → `fsync` → `rename` → `sync_dir`.

  ```helix
  "seq=1".write_to(tmp)
  fsync(tmp)              # the CONTENTS are on the device
  rename(tmp, head)       # the commit, atomic — no reader sees a half-written file
  sync_dir(dir)           # the NAME is on the device
  ```

  `rename` refuses to cross a filesystem rather than degrading to copy-then-delete, because
  that copy reintroduces the window it exists to remove. `create_new` is atomic where
  `file_exists` then `write_to` races, which makes it both a lock and a safe
  content-addressed write. `read_at`/`write_at` make access O(page) instead of O(file), so
  an index lookup no longer pays for the whole dataset. `remove_dir` is empty-only and
  never recursive — a recursive delete is one typo from removing a tree nobody named.

  **`sync_dir` answers `false` where the platform cannot flush a directory** (Windows
  exposes no way through the standard library) rather than `true`. A durability claim that
  cannot be kept is the shape of lie that loses data on exactly one platform, so the answer
  is testable instead.

  All nine are capability-gated, and `fs-read` does not imply `fs-write`. The honest limit:
  a Helix `Str` is UTF-8, so `read_at` refuses a slice that splits a character rather than
  substituting U+FFFD — this supports a text-structured store, and arbitrary binary needs a
  `Bytes` type the language does not yet have. See ADR 0041.

- **`[workspace]` in `helix.toml` — a directory can be a package without being the module
  root.** `helix.toml` was carrying two meanings at once: *this is a distributable package*
  (what `helix add <name> --path <dir>` consumes) and *in-project imports are anchored
  here*. Import resolution stops at the NEAREST manifest walking up, so a repo with a
  manifest per package made each package its own module root, and `import ui.parse`
  written inside `ui/` resolved to `ui/ui/parse.helix`. A manifest at the repo root did not
  help, because the nested one still won.

  ```toml
  [workspace]
  members = ["ui", "web", "nn"]
  ```

  The root anchors; the members stay packages. Nothing changes for a project that does not
  opt in, and a package a workspace does not list is untouched — one vendored inside an
  unrelated workspace is not that workspace's business. Two refusals rather than silence: a
  member that does not exist is named (left quiet it would self-anchor that package, which
  is the failure this ends), and a member's own `[dependencies]` is refused rather than
  resolved against a manifest that is no longer the root.

  Reported from the field with a three-way measured table, after a fix from this side that
  did not work. See ADR 0040.

- **`helix check --lint` examines everything the entry point imports.** It read only the
  file it was handed, so in any project with a library — which is every project with a
  library — `helix check --lint app.helix` printed `ok` and said nothing about the code the
  app is mostly made of. A field report measured what that cost: an O(n^2) accumulation
  lived in an imported training loop for a whole release cycle, found only by copying the
  tree and linting the copy file by file. The loader already holds every module's source —
  it must, to render an error against the right file — so the traversal was there for the
  taking. Notes name the module they came from, and a module reached twice is reported
  once.

### Changed

- **`to_html` now escapes the apostrophe.** The internal escaper handled `&`, `<`, `>` and
  `"` and left `'` alone — and inside a single-quoted attribute (`<a title='...'>`) an
  unescaped apostrophe closes the attribute, so everything after it is markup. Output
  containing `'` changes: it is now `&#39;`. If you diff generated HTML, that is the
  difference.

  `&#39;` rather than `&apos;` because the named form is XML and HTML5 only and is undefined
  in HTML4.

### Fixed

- **A fold that accumulates an ARRAY in a record field is no longer quadratic.** ADR 0029
  makes amortized-linear accumulation a language guarantee, and this was the shape it did
  not reach — the one `mut` being top-level only *forces*, since a fold carrying two values
  must carry them in a record. Measured on a release build with startup subtracted, at
  n=160,000: **2591 ms → 36 ms**, and the class changed from quadratic (27.9x per 4x the
  input) to linear (3.3x).

  `Op::ConcatIntoLocal` makes a bare accumulator linear by taking the value out of its
  local slot, which leaves the `Rc` unique so the append extends in place. Through a record
  field there is no slot: reading `acc.xs` clones the `Rc` while the record still holds one,
  so every step copied the whole accumulator. `concat` on a shared receiver now returns a
  view of an APPEND-ONLY buffer instead. Sharing is safe by construction rather than by
  analysis — the buffer only grows and each value freezes its own length, so a value reads
  only a prefix that is already settled and two values cannot observe each other. Appending
  is O(1) for the newest view; extending an older one copies, which is O(n) exactly when the
  program really did branch.

  It is a property of `concat`, not a recognised syntax, so `a.b.xs.concat(e)`,
  `{...a, xs: a.xs.concat(e)}` and `step(a, i).concat(e)` are all linear too.

  **Still quadratic, and now named precisely:** a DICT in a record field (16.6x per 4x,
  **71 s** at n=128,000 — `insert` clones the whole map per step) and a string built by
  interpolation in a record field (10.1x). `helix check --lint` was narrowed to the dict
  case rather than deleted; keeping the array note would be a checker contradicting the
  runtime, which is how a checker gets ignored.

- **A failed import now says where imports are anchored, and what chose that anchor.**
  `cannot find module `ui.parse`` with *expected … under the project root* was true and
  unusable: the root is the entire answer and nothing printed it. It now names the
  directory and whether a `helix.toml` set it or the entry file's own directory did, and
  calls out the doubled-segment case by name — `ui` being both the first segment and the
  root's own name is a precise signal, not something to leave to deduction. This replaces a
  three-experiment investigation with one command.

- **`sum`, `mean`, `var` and `std` now say they use compensated summation.** The Float
  paths are Kahan-Babuska-Neumaier, which makes them a DIFFERENT operation from adding the
  elements left to right rather than merely a faster one — and that was documented nowhere,
  in a language whose point is numerical work. The consequence is not theoretical: a field
  report replaced a collected array plus `.mean()` with a hand-rolled running sum to make an
  accumulation linear, and concluded it was bit-identical. Measured across six realistic
  training-loss shapes, five differ in the last bits, including a 313-step decaying loss.
  `sum() / count()` IS `mean()` exactly; `reduce(0.0, (a, x) => a + x)` is the naive sum and
  is not.

- **An unknown key in `helix.toml` now names the running build's version.** Unknown keys are
  refused rather than ignored — a silently discarded section looks like it took effect,
  which is how a `[capabilities]` block once appeared to restrict authority and did
  nothing. But *unknown field* reads as "your manifest is malformed" when the cause is
  often "your manifest is newer than your binary", and there was no way to tell those
  apart. `[workspace]` is the first key with that problem: it is refused by 0.7.0.

## v0.7.0 — 2026-08-28

### Added

- **Regular expressions on String** — `re_match`, `re_find`, `re_find_all`, `re_replace`,
  `re_captures`, `re_split`.

  **A regex cannot hang your program, and that is the reason for the engine rather than a
  side effect of it.** The engine is finite-automata based, so matching is linear in the
  input and no pattern/input pair blows up. The classic catastrophic-backtracking case
  finishes here in under a millisecond and hangs Python. ADR 0024 says user input must
  never abort the host; a backtracking engine would contradict that exactly where it
  matters most, for a language that serves HTTP. The price is backreferences and
  lookaround — which are what make backtracking necessary — and the error says so.

  The names say `re_` because `contains`, `replace`, `split` and `index_of` already exist
  and take LITERAL text. Whether `.` means "any character" or "a dot" should not be
  something a reader infers from which overload they picked.

  One trap this surfaced is caught rather than documented: Helix strings interpolate
  `{...}`, so `"([0-9]{4})"` silently becomes `([0-9]4)`. `helix check` refuses it and
  names raw strings as the fix.

- **`helix search <words>` — find a capability by what it DOES**, not by a name you
  already have. It searches names, signatures, docs and notes, plus the LANGUAGE FORMS and
  the ENVIRONMENT, because neither has a name to look up.

  Every word must match, so saying more narrows rather than empties; a term matches at a
  word boundary, so `raw` no longer answers with `d`raw`n at random`; and a small synonym
  table maps the word a reader arrives with to the word the catalog uses — `regex` finds
  entries that say "regular expression", and the listing says out loud when it widened a
  query. `helix describe match` and `helix describe HELIX_CAP` now answer too.

- **The environment is documented and discoverable** — fifteen `HELIX_*` variables in
  `helix search`, `helix describe` and the reference, including the CAPABILITY SANDBOX.

  A field report established the sandbox is complete and enforcing, and that the only way
  to discover it was to grep the compiler: `helix search sandbox` answered nothing. A
  security feature nobody can find is one nobody uses. A test walks `src/` for every
  `HELIX_*` the source reads and fails unless each is documented or declared internal with
  a reason, so the catalog is complete by construction rather than by diligence.

- **`HELIX_ALLOW_PROCESS=on|all`** grants subprocess authority under the sandbox. Until
  now `process` was hardcoded ungrantable, so `run` was denied under every active mode
  with no way to allow it — turning the sandbox on broke every program that shells out.

- **A server can close a connection**: `conn.close()` now works on an accepted
  connection, not only on an `http_stream`. See Fixed for why this was urgent.

- **A request knows who sent it and which HTTP it is** — `request()` carries `peer` and
  `version` alongside `method`, `path`, `query`, `headers` and `body`.

  `peer` is `{address, port}`, a record rather than `"1.2.3.4:5678"` so rate limiting can
  group by address without re-parsing — which is where the naive split meets IPv6. It is
  called `peer` and not `client_ip` because behind a reverse proxy it IS the proxy, and
  `X-Forwarded-For` means something only when the proxy is one you run. Both were present
  in the socket and discarded; the address was literally bound to `_peer`.

  `version` is `"1.0"`/`"1.1"`/`"2.0"`, and an unrecognisable request line answers `"1.0"`
  deliberately: 1.0 means close unless asked otherwise, so the guess cannot leak a
  connection.

- **A response body can be sent in pieces** — `conn.stream(response)`, then `send` for
  each piece, then `close`.

  ```helix
  c.stream({status: 200, html: shell})
  c.send(slow_part)
  c.close()
  ```

  A document slow to produce could not be flushed as it was produced: the first byte
  waited for the last. `send` frames the next piece by what you opened — an SSE event
  after `sse()`, a body chunk after `stream()` — so there is one write verb rather than
  two differing only in framing. The framing follows the CLIENT: HTTP/1.1 gets
  `Transfer-Encoding: chunked`, HTTP/1.0 gets `Connection: close` and raw bytes, which is
  the only correct answer for 1.0 and is decidable only because the request now carries
  `version`. `close` writes the terminating chunk — without it a client waits for an end
  that never comes, which presents as a hang rather than as truncation.

- **`helix check --lint` names a quadratic accumulation.** ADR 0029 guarantees
  amortized-linear accumulation, and the guarantee stops at a record field: measured over
  8x the input, a bare accumulator is 3.8x and `reduce({xs: [], k: 0}, …)` is 22.8x. That
  shape is not niche — `mut` is top-level only, so a fold carrying two values carries them
  in a record, which is what AGENTS.md teaches. The lint states the class and the measured
  ratios; ADR 0026 says a performance cliff is a diagnostic or a fix and never silence.

- **A DataFrame query can ask String questions** (ADR 0039): `starts_with`, `ends_with`,
  `contains` — all literal text — and `re_match` for a regular expression.

  ```helix
  df.where(@gene.re_match("""^BRCA"""))
  df.with({hit: @tissue.starts_with("b")})
  ```

  For a language whose ground is VCF, FASTQ, GFF and CSV, this is the first query anyone
  types, and until now every one of them answered *"this expression isn't supported inside
  a DataFrame query yet"* — while pointing at line 1 of the program, because that arm alone
  hardcoded its position.

  It was never *impossible*: `to_json().parse_json()` -> filter -> `to_dataframe()` closes
  the loop. It cost **2,174 ms** on 200k rows where the same regex over one column costs
  **57 ms**, the difference being a whole frame serialized to JSON text and rebuilt.

  Both backends evaluate these through **Helix's own scalar kernel**, not polars' string
  namespace — polars' `contains` is a regex where Helix's is literal text, and its
  non-strict form answers an all-null column for a bad pattern instead of raising. One
  probe of that kernel, before any row, settles arity, argument type, an invalid pattern
  and the no-regex build, identically on both sides and with no row number, because a type
  error is not a cell error.

  `missing` propagates, as everywhere: `missing.starts_with("h")` is `missing`, not
  `false`. That rule is only *visible* under `with` — `where` drops the row either way —
  which is exactly why a corpus program pins the column and not just the count.

  The pattern must be constant for the query (a literal or a variable, not another
  column), which is what makes "compiled once per query, never per row" a property of the
  shape rather than a promise.

- **Helix can read a SQLite database, and a query is a DataFrame** (ADR 0038, Stage 1;
  `--features db`).

  ```helix
  users = sqlite_query("app.db", "select name, age from users where age > ?", [30])
  print(users.where(@age > 40).group(@city).mean(@age))
  ```

  Rows-of-records would land *next to* the frame surface instead of joining it; a frame
  plugs into `where`/`group`/`sort`/`join`/`write_csv` — everything a `read_csv` result
  can do. It is built through the ADR 0012 seam, so it works on the native backend as
  well as polars. SQL `NULL` becomes `missing`, and a column's type is discovered from
  its rows (SQLite types values, not columns), widening Int → Float → Str.

  **Parameters bind as values, and there is no string-building form** — the same call
  ADR 0037 made for subprocesses. A parameter carrying `x' or 1=1 --` matches a user
  literally so named, which is to say nothing.

  **It opens READ-ONLY, which is what makes the `fs-read` capability label true** rather
  than convenient: `delete from users` is refused by SQLite itself. A typo in the path
  also fails instead of silently creating an empty database. Writing gets its own verb
  and its own `fs-write` label (Stage 2).

  Feature-gated with the *body* gated, not the name: without `--features db` the builtin
  still exists, type-checks and describes itself, and running it says what to rebuild
  with. Measured cost on the appliance profile: **+1.9 MB (15%)**, from bundled SQLite C
  source — so the binary keeps its no-system-dependency property.
- **A Helix program can be a tool: `fn main` IS the command line** (ADR 0037 D1).
  `helix run tool.helix --threads 8` used to run the program and **discard the arguments
  in silence** — the worst of the three possible behaviours, because the command looks
  like it worked.

  The binding rule is not new. It is the rule Helix already uses at a call site, so
  `tool 10 3`, `tool --a 10 --b 3` and `tool --b 3 --a 10` agree exactly as `go(10, 3)`,
  `go(a: 10, b: 3)` and `go(b: 3, a: 10)` do. Every parameter is nameable or positional,
  a parameter with a default may be omitted, and a `Bool` defaulting to `false` also takes
  the bare `--verbose`. `--name=value` works too.

  `--help` is generated from the declaration and the `##` doc comment above `main`, and is
  answered **without running the program** — a script's top level is its program, so
  running it to print help would run the tool.

  Every refusal names the thing: a missing required parameter, an unknown option, and a
  bad conversion (`--threads eight` → *"`--threads` expects an Int, but got `eight`"*). A
  program that declares no `main` now **refuses** arguments instead of ignoring them.
  `helix check` refuses a `main` whose parameter cannot come from a string (`Array`,
  `Tensor`, `DataFrame`, `Dna`) before it ever runs.

  It is implemented as a **desugar**: argv becomes literal expressions and a `main(…)`
  call is appended to the program, so the type checker validates the call like any other
  and all three engines run identical code — no new evaluator path to keep in agreement.
- **`assert_error(try expr, "substring"?)`** — assert that something FAILED, and that
  it said why. The idiom it replaces (`r = try f()` then
  `assert(r.error.contains("…"))`) checks the right thing but, on failure, prints
  `assertion failed` and nothing else — not the message it got, not the value it got
  instead. This shows both:

  ```
  assertion failed: expected an error containing `overflow`, but it said: division by zero
  assertion failed: expected an error, but it succeeded with 2
  ```

  In a language that pins error text as part of its contract, the message is the thing
  under test, so an assertion about it has to show it. Takes the record `try` already
  produces rather than a callback, and counts as an assertion (so a file whose only
  check is `assert_error` does not trip the runner's "asserted nothing" rule).
- **`helix test --engines` — every test becomes a differential test.** After a test file
  passes, it is re-run under the bytecode VM and the tree-walker, and any difference in
  exit status, stdout or stderr fails the run.

  No other test runner can offer this, because no other language ships three
  implementations of itself that must agree byte-for-byte. `pytest`, `jest` and
  `cargo test` can each tell you a test passed; none can tell you it passes *the same
  way* under three independent evaluators. That agreement is Helix's entire correctness
  story — and until now only the compiler's own suite could reach it, while a user's
  tests ran on one engine. That is the same shape ADR 0036 spent a release paying for on
  the DataFrame backends: an axis the tests could not see.

  It also catches a **non-deterministic test** for free, because a test that is not a
  pure function of its input disagrees with itself across runs. The report says so
  rather than blaming the engines: it cannot tell the two causes apart, so it names both
  and tells you how to (run it twice on one engine).

  Opt-in: it costs two extra child processes per file (measured 7 ms → 37 ms for a
  one-file suite), which is cheap in CI and not worth paying on every local save. Each
  engine runs in a CHILD process — three in-process runs would share the JIT, the memo
  tables and the module line map, and a differential oracle that contaminates its own
  control column proves nothing.
- **`helix jit-explain <script>`** — which numeric kernel sites the compiler offered the
  JIT, where they are, and which got native code. `--json` for tools.

  `AGENTS.md` has listed silent JIT fallback as a footgun since the JIT shipped, with an
  eligibility diagnostic recorded as *planned*: the answer stays correct and the program
  gets much slower, so the only symptom is a wall-clock number with nothing to compare it
  against. Now a reader can ask.

  It is careful about what it blames. Three states are kept apart — the JIT switched off
  (`HELIX_NOJIT=1` or no feature), the JIT enabled but with no codegen for this target
  (x86-64 Linux only today, which covers neither aarch64 release build nor macOS), and a
  genuine per-site refusal. Only the last prints `DECLINED`; reporting it for the other
  two would tell every Apple-Silicon reader their loops are shaped wrong. It compiles but
  does **not** run the program, so asking the question never executes anything.

  Two families are reported, because the JIT has two: *kernel sites* (a `map`/`filter`/
  `reduce`/`scan` body, reached through a `TryJit*` op) and *whole functions* entered by
  name, which is how a tail-recursive numeric function becomes a native loop. A sweep of
  the tracked tree found **24 compiled functions** in that second family, including
  `bench/kernels/k2_mandelbrot.helix`, whose native code is three functions and zero
  kernel sites.

  It does not yet say *why* a shape was refused: the eligibility predicates in
  `jit::analysis` answer `bool`, not a reason, and a plausible-sounding guess would send
  the reader to rewrite the wrong thing.
- **`helix check --json`** — diagnostics as data: `{ok, checked, failed, files: [{file,
  ok, diagnostics: [{severity, file, line, col, message, hint, rendered}]}]}`. Tools
  were scraping caret-annotated text with regexes to recover a line number.

  It keeps `rendered` — byte-identical to the human output — rather than replacing prose
  with an error code. That is deliberate and measured: putting 14 mistakes an agent
  plausibly makes through `helix check` found **eleven whose help text names the exact
  fix** (`to_json(x)` answers *"`to_json` is a method: `x.to_json()`"*; a C-style body
  answers *"`fn f(x) = x + 1`"*), so the prose is the part that repairs the mistake and
  a machine format that dropped it would be a downgrade.

  The load path is what actually needed fixing: parse errors — the most common failure —
  were rendered to a `String` inside the module loader, so no caller could recover a line,
  a column or a hint. `module::Diag` now carries both halves, and `module::load` is a
  thin wrapper over it, so every existing caller is unchanged. `--lint` notes come
  through as `severity: "note"` and, as in the human output, change neither `ok` nor the
  exit code.
- **`helix describe <Type>`** — one receiver type's whole method table as JSON: per
  method the signature, doc, example, expected output, notes and capability effect, plus
  the universal methods. DataFrame's entry is ~6% of the size of the full catalog, so the
  question you have *before* you know any names is answerable without reading 120 KB.
  `helix doc <Type>` prints the same table for a human.

### Changed

- **A build between releases no longer claims to BE the last release.** The tree now
  carries a marker naming the release it is working toward, so `helix --version` on a
  `main` build reads `0.7.1-dev` rather than the version that shipped (`scripts/post-release.sh`, ritual
  step 7). The next release is a minor by the policy in `docs/RELEASING.md` — this
  section carries a `### Changed` entry — so the marker names `0.7.0`.

- **The toolchain floor accepts and orders a `-dev` marker.**

  `scripts/release.sh` bumped the version at release time and nothing moved it again, so
  between releases a build from `main` reported the version it had just SHIPPED. A field
  report found the consequence precisely: `now()` landed eight commits after the v0.6.0
  tag, both the released binary and a main build reported `helix 0.6.0`, and a project
  needing `now()` could not say so. `helix = ">=0.6.0"` is satisfied by the very binary
  that lacks it — so the user met "`now` is not a known function" at run time instead of
  the one clear sentence the manifest check exists to give.

  `0.6.0 < 0.6.1-dev < 0.6.1`, so a manifest can now say `">=0.6.1-dev"` and mean "newer
  than the 0.6.0 release". The rank is a fourth component rather than a stripped suffix:
  stripping alone would make a dev build compare EQUAL to the release it has not become,
  and so claim to satisfy `>=0.6.1`.

  `-dev` is the only pre-release spelling accepted. `-rc1` and `-alpha.2` order against
  each other by convention alone, and a version that cannot be compared is not a version.

  **What it does not buy**, stated plainly: it is a monotone counter, not a feature probe.
  Every commit in a release window reports the same string, so the floor says "newer than
  the last release", never "has `now`". For an addition, `helix describe now` is the
  precise instrument and already exits non-zero for a name this build lacks. The marker
  earns its keep on what nothing can probe — a semantics change, which
  `tests/compat/MIGRATIONS.md` records this project already shipping once.

  **Transitional wart**: an older binary meeting `">=0.6.1-dev"` complains that it "must
  be a minimum version" — a syntax error — rather than "your binary is too old". That is
  why the parser ships one release ahead of the first marker.

### Fixed

- **SECURITY: three requests could kill a server.** `curl --http1.0 -H 'Connection: close'`
  — no auth, no body, no volume, using a header any HTTP/1.0 client sends by default.

  `Net` had fifteen methods and the only `close()` was the outbound client's, so a server
  had no way to hang up at all. An accept loop calling `close()` on an accepted connection
  — the obvious spelling, and the only one — was refused, the raise unwound the loop, and
  the process died. On a sharded server it was worse than a crash: shards died one at a
  time while the server kept answering, so it read as healthy until it was not.

  Found by a field report typing one curl on a hunch. The regression test binds a real
  socket and sends the exact attack over TCP, because no gate that never opens a socket
  can execute an accept loop.

- **SECURITY: the capability sandbox failed open on a typo.** `HELIX_CAP` fell into a
  catch-all meaning `off`, so `HELIX_CAP=enfroce` in a Dockerfile or a systemd unit
  silently ran the program fully authorised. A control that fails open on a misspelling is
  bad; one that does it quietly is worse, because the program works and nothing prompts a
  second look. An unrecognised mode is now refused with exit 2. `HELIX_CAP=` stays `off`,
  because that is how a shell unsets an inherited variable.

- **A capability grant that did not parse was silently denied.** Silent is the problem,
  not the denial: ADR 0021 describes net authority as a host:port allowlist, which is the
  eventual design and not what phase 1 parses — so a reader following it writes
  `HELIX_ALLOW_NET=example.com:443`, believes they granted access, and meets "capability
  denied" from a program they authorised with nothing pointing at the variable. `./data`,
  `rw` and `yes` were the same trap. All refused at startup now.

- **`\"` inside an interpolation hole.** A hole admits two spellings of the same nested
  string and `\"` meant opposite things in them, so `"x{"a\"b"}y"` closed the string at
  the escape, re-opened it at the real close, and ran to end of input as *"unterminated
  `{` interpolation"*. A nested string now owns its own escapes; both spellings work.

- **A malformed version in Helix's own `Cargo.toml` could abort a user's program.** The
  toolchain-floor check carried `parse_semver(...).expect(...)` on the hot path, and under
  `panic = "abort"` that meant an invariant about THIS crate's build was asserted at run
  time inside every user's binary — on every `helix run` in a project declaring a floor.
  ADR 0024 says a total runtime never aborts the host. The invariant moved to the gate
  (`the_crate_version_is_a_version`); an unparseable own-version now simply leaves the
  floor unenforced instead of stopping everything.

- **`helix new` has a test, and it immediately caught a bug in this work.** It had none
  anywhere. It writes a manifest declaring a toolchain floor, and the assertion is the
  round trip: the binary that wrote it must be able to open it.

  A first draft derived a LOWER floor from the marker so older binaries could read the
  manifest. On a `0.7.0-dev` tree that computed `0.7.0` — a version that has not shipped
  and that the writing binary does not satisfy — because it assumed a marker is always a
  patch marker. **Deriving was the error, not the arithmetic.** A project scaffolded by a
  0.7.0-dev binary that declares `>=0.6.0` invites a 0.6.0 binary to open it and fail
  later on whatever the author writes: the silent wrong answer this project treats as its
  worst failure. The scaffold now names the version that wrote it. The cost is that a
  pre-marker binary reports that floor as a syntax complaint rather than "your binary is
  too old" — loud and imprecise beats quiet and wrong.

- **`helix jit-explain` reports `file:line`, not a position in nothing.** The line a
  kernel site carries is a position in the MERGED module space — every imported file
  concatenated — so on a multi-module program it named no file the reader has open. A
  field report measured it: `app.helix` is 298 lines and the tool reported compiled sites
  at 1539, 2179 and 2345, real positions in a 2,443-line merged program of `app` + `ui/`
  + `web/`. For a tool whose stated job is "which kernels compiled, **and where**", that
  was the job half done. Sites now read `web/limit.helix:67`, and `--json` keeps the
  merged position alongside so downstream correlation still works. Single-file programs
  keep the bare `line:col` — the file is the argument you just typed.

- **`scripts/release.sh` survives a marker.** Measured before the fix: `patch` died with
  `bash: dev: unbound variable`, and `minor` was correct only by accident (its branch
  never reads the patch component, so the marker was silently discarded). `0.6.1-dev` +
  `patch` is now `0.6.1` — stripping the marker IS the bump; incrementing as well would
  skip a version.

- **A tag that disagrees with `Cargo.toml` is refused before anything is published.**
  `release.yml` never read the version, and its per-platform smoke steps run
  `helix version` while asserting nothing, so a forgotten marker would have published six
  green assets all reporting `0.6.1-dev`. The only check that would have noticed runs at
  ritual step 6 — after the publish.

- **An unsupported expression in a DataFrame query now points at itself.** The refusal
  hardcoded position `0, 0`, alone among its sibling arms, so the error a reader is most
  likely to meet in a query underlined line 1 — in the one place they most need to be told
  where. It also now names the String tests among what a query supports.


- **`helix test` no longer wanders into build output.** In this repository it collected
  four *failing* `*_test.helix` files out of `target/` — scratch from earlier builds —
  and reported them among the results, so the runner's own output was untrustworthy in
  the project that ships it. Any tree holding a `node_modules` or `__pycache__` had the
  same shape.

  Only unambiguously machine-generated names are skipped (`target`, `node_modules`,
  `__pycache__`); `dist`, `build` and `venv` are deliberately **not**, because each is
  plausibly somebody's own directory. The asymmetry is the reason for the short list:
  running an extra test is visible noise, while hiding a real one is silence — the exact
  failure this project already paid for once. So the skip is **reported** ("did not
  descend into …, name one explicitly to run tests inside it"), and naming a directory
  explicitly still runs it, because the check applies when *descending*, never to the
  root you asked for.

- **A Float now survives `to_json` → `parse_json` bit-identically.** It did not:
  `(-0.21453773034276893).to_json().parse_json()` answered `-0.2145377303427689` —
  one ULP away, and `!=` its own source literal. A model checkpoint written and read
  back was not the model that was saved.

  Neither half of the round trip was where the fault looked like it was.
  Serialization was always correct (`to_json` emits the shortest round-trip
  spelling), and Helix's own parser was always correct (`to_float` on that same
  17-digit string is exact). The loss was on the JSON *read* path: `serde_json` was
  declared without its `float_roundtrip` feature, so it parsed with a fast
  best-effort algorithm that is permitted to land a bit away. `0.1`, `0.2`, `0.3`,
  `pi` and `e` all round-tripped fine, which is why a hand-picked battery of "hard"
  values would have reported success — `src/json.rs` now proves the property over
  **20,000 random f64 bit patterns**, including subnormals and the extremes, and
  `tests/cli.rs` proves it survives the language surface on all three engines.

  Measured cost of the exact parser: **1.04×** on 300,000 floats (5 MB of JSON),
  26 ms → 27 ms, min-of-7.

## v0.6.0 — 2026-08-25

### Changed — one semantics: frames, arrays and scalars answer the same question (ADR 0036)

**This release changes answers.** ADR 0034 stated the doctrine — *a column expression
means exactly what the same expression means on scalars* — and then recorded three
deltas against the polars backend and deferred closing them. A release sweep found
**fifteen**, five of which were recorded nowhere — and running these notes against the
built artifact found a **sixteenth**. [ADR
0036](docs/adr/0036-one-semantics.md) closes all of them and replaces the delta list
with a rule: a divergence is a bug in whichever side disagrees with the language.

Every change below was verified on both DataFrame backends and all three engines.
`scripts/dfdiff.sh` runs every tracked program under both engines and reports **0
undeclared divergences**.

**Arithmetic in a frame now matches arithmetic on scalars.** On the polars backend
(the default):

| expression | was | now |
|---|---|---|
| `@a / 10` on `41` | `4` (integer division) | `4.1` |
| `@b / 10` on `[41, 38]` | `[4.1000000000000005, …]` | `[4.1, 3.8]` |
| `@a % -3` on `7` | `-2` (floored) | `1` (euclidean) |
| `@a // 2` | refused inside a query | `-4` (euclidean) |
| Int `@a / 0` | `missing` | error naming the row |
| Float `@a / 0.0` | `inf` | error naming the row |
| `0.0 / 0.0` | `NaN` | error naming the row |
| `@s + "y"` on a String column | `"xy"` | error, as on scalars |

The second row is the subtlest and affected every division by a constant in every
query: polars rewrites division-by-a-constant into multiplication by the reciprocal,
and `41.0 * 0.1` is not `41.0 / 10.0`. It only triggers at two rows or more, so a
one-row test reports agreement.

The **last** row is the one that got away and is worth knowing about. `+` `-` `*` `**`
lowered straight to polars' own operators — and polars' `+` on two `str` columns
concatenates — so `@s + "y"` answered `"xy"` with exit 0 while `"x" + "y"` was refused
on scalars and inside `map`. Every gate in the repo was green over it, for one reason:
no tracked program adds to a String column, so no differential run ever evaluated the
expression. It was caught by running this table against the release binary, which is
now part of the release ritual.

**Two of these change WHICH ROWS a query returns**, not how a number prints:
`where(@x / @y == 2)` on `x=[4,5], y=[2,2]` was 2 rows and is now 1; `where(@x / @y > 0)`
over a zero divisor was a silently shorter frame and is now an error.

**`.where(a).where(b)` is sequential** — the frame you filtered is the frame you filter
again. polars fused adjacent filters and evaluated both over every row, which was
invisible until a predicate could raise: `.where(not is_nan(@v)).where(@v > 2.0)` raised
on rows the first filter had already removed, so the guard the error tells you to write
did not work. Measured cost of the fix: 1.00x on a limited query, 1.04x on a streaming
write, 1.09x on a full scan.

**A NaN is a failed computation, not absent data**, and nothing converts one into the
other now:

| expression | was | now |
|---|---|---|
| `[1.0, nan, 3.0].max()` | `missing` | `NaN` |
| `[1.0, nan, 3.0].spread()` | **`2.0`** — a wrong number | `NaN` |
| `group(@g).max(@v)` over a NaN | `1.0` (skipped) | `NaN` |
| `[1.0, nan, 3.0].argmin()` | `missing` | `1` (the NaN's index) |
| `nan > 2.0`, `where(@v > 2.0)` | `true`, row kept | error + the guard to write |
| `[3.0, sqrt(-1.0), 1.0].sort()` | `[NaN, 1.0, 3.0]` | `[1.0, 3.0, NaN]` |
| `[nan, nan].unique()` | `[NaN, NaN]` | `[NaN]` |
| `1.0 % 0.0` | `NaN` | error |

`spread` was the worst: not missing, not NaN, but a plausible and confidently wrong
number in the stats surface, because it folded with Rust's `f64::min`/`f64::max` —
IEEE-754-2008 `minNum`, which ignores a NaN by design and was **removed** in 754-2019.

**Sorting places every NaN last, sign-independently.** The old rule ordered by sign bit,
which is unobservable from Helix and put the same printed value at both ends of one
sorted array: `[3.0, sqrt(-1.0), abs(sqrt(-1.0)), 1.0].sort()` was
`[NaN, 1.0, 3.0, NaN]`. `-0.0 < 0.0` is kept and now holds in a frame too.

**`==` stays IEEE** — `nan == nan` is `false` at every depth. Keys are a *separate*
relation in which all NaNs are one identity, which is what makes `unique` idempotent
and a hash join implementable. Both relations are now named and cannot leak into each
other. This knowingly reverses one clause of ADR 0001's 2026-07-17 amendment; the
argument is that the clause was never implemented — arrays obeyed it, frames did not.

### Added

- **`nan`** joins `pi`/`e`/`inf` as a literal. If your program binds `nan` as a
  variable name, rename it (`mut nan = …` still shadows, as for any constant).
- **`.drop_nan()`** on arrays and DataFrames — the single visible opt-out from NaN
  propagation, parallel to `.drop_missing()`. `xs.drop_nan().max()` is the `nanmax`
  spelling. The two verbs remove different things: neither touches the other's value.
- **`is_nan()` and `is_finite()` work inside a DataFrame query**, in both the
  free-function and method spellings. Until now they were a parse-time refusal on a
  column, which made the runtime's own advice — "guard it first with `is_nan(x)`" —
  impossible to follow where it was most needed.
- **`HELIX_DF_ENGINE` is validated.** Naming an engine the build does not have was
  silently ignored, so `HELIX_DF_ENGINE=native` on a released binary gave you polars
  with no diagnostic — and the two disagreed. It now refuses by name and says what the
  build contains.

### Testing — the gates that were not gating

- **The dual-engine DataFrame campaign now runs.** 28 tests in
  `src/backend/native/tests.rs`, including every `mod against_the_oracle` comparison
  against the polars oracle, executed in **no gate at all**: `native-df` is not a
  default feature, `scripts/gate.sh` ran a bare `cargo test`, and CI's only `native-df`
  step was a `clippy` without `--all-targets`, so the test targets were never compiled.
  They were written, reviewed, committed, and run by nothing — while `docs/testing.md`
  told readers they ran through the gate. The gate now runs them in their own target
  directory; CI runs the full `native-df` suite on a compile it was already paying for.
- **Version-compatibility baselines** (`tests/compat/`): what a released version
  actually computed — exit, stdout, stderr for 119 deterministic programs — captured by
  `scripts/capture-compat.sh` and **never rewritten**. Every other gate in this repo
  compares the tree against itself and so proves only consistency; this is the only one
  that can answer "does the program I wrote six months ago still compute the same
  number?". There is deliberately no environment variable that blesses a drift: an
  intentional change is recorded in `tests/compat/MIGRATIONS.md` with its reason, and
  that file accumulates into a checkable list of every user-visible behavior change.
  This matters now specifically — ADR 0033 Stage 4, ADR 0034's arithmetic deltas, the
  row-order-to-Neumaier switch, and the 0.6.0 polars tightenings are all queued to
  change printed numbers, and nothing recorded what v0.5 did.

## v0.5.1 — 2026-08-24

### Fixed

- **Int↔Float comparison is exact above 2^53** on every engine and every path
  (`==`, ordering, `min`/`max`, `sort`, `unique`, `frequencies`): the widening
  collapse (`i64 as f64`) made `[2^53+1, (2^53).0].max()` answer the strictly
  smaller number depending on order, and called two different numbers equal —
  equality is transitive again (`interp::ops::int_float_cmp`).
- **`helix check` catches guaranteed rebind errors**: `x = 1` then `x = 2`,
  `pi = 3`, and `mut f = ...` over a reached `fn` all checked "ok" and died at
  run time — the checker now refuses them with the runtime's exact wording,
  while every legal shadowing idiom (mut rebind chains, re-declaring `mut`,
  `mut` before a same-named `fn`, duplicate `fn`, `mut e = ...`) stays legal.
- **`helix check` catches method arity** for String/DNA/Array/Record receivers,
  fed by the same signature strings `helix doc` prints (`"ATG".upper(1, 2)`
  checked "ok" and died at run time).
- **Module files can no longer shadow the seeded constants**: `export pi = 3`
  (or `fn pi()`) in a module silently rebound pi module-wide, where the same
  line in a single-file program refuses; the loader now refuses identically
  (`mut pi = ...` remains an explicit, legal shadow).
- **`import m.{f}` keeps f's parameter defaults** — the selective spelling
  silently dropped what the qualified call kept, so `greet("ada")` was an arity
  error. Named arguments on a selective import now get an honest error naming
  the situation instead of calling `f` a builtin.
- **Native frame fixes**, pinned by dual-backend tests: CSV round-trips the
  empty string (`""` is a string, a bare empty field is missing — both
  directions were lossy); integer-looking CSV fields too big for i64 stay text
  instead of rounding through 1e20; `-0.0`/`0.0` collapse as one group/join/
  unique key; a join whose key dtypes differ refuses instead of answering an
  empty frame; `group(...).min/max` on a String column answers lexically.
- **`respond` validates `status`**: `status: 9999` wrote a protocol-invalid
  wire line and a non-Int status silently became an empty 200, discarding the
  payload — both now refuse with `status must be an integer between 100 and
  599`. A present-but-wrong `jar:` on `http_request` is a teaching error
  instead of a silent cookieless request. Duplicate `df.select(@a, @a)` refuses
  in Helix's own words on the polars backend too (its error recommended
  `.alias(...)`, an API Helix does not have).
- **`[].norm()` is `+0.0`** (Rust's empty float sum is `-0.0`, and
  `sqrt(-0.0)` is `-0.0` — a negative empty-vector norm).
- **Message and doc polish**: `parse_cookies` docs say what it returns (a Dict,
  last value wins); the `to_dataframe([])` hint no longer recommends a refused
  idiom; record field-list hints print in canonical sorted order; the static
  slice help names tensors; `helix test --json` emits a JSON document even for
  a missing path; multi-line doc-test failures keep their indent.

## v0.5.0 — 2026-08-23

### Performance — the native engine wins its own matrix (ADR 0033 Stages 2–3)

- **Native is faster than the polars backend on all 16 verbs** of the 5M-row
  matrix on the dev box (min-of-3, every result cell-compared against the polars
  backend). Ratios are native's time as a fraction of the polars backend's:
  filters ~0.01x, with-arithmetic 0.14x, groups 0.36–0.48x, join 0.85x, unique
  0.58x, sort + parquet write 0.53x. One machine, one workload, and the
  comparison is against our own polars backend's use of a lazy query engine —
  not a universal "faster than polars" claim.
- **The crossover happened at the 1M anchor first** (ADR 0033 Stage 3), then the
  full matrix fell in four passes: dictionary-encoded string columns, hand-built
  parquet pages, lazy per-column decode, and page-level predicate pushdown (the
  predicate runs once per distinct dictionary value, not once per row). polars
  remains the default backend and the oracle — Stage 4 (flipping the default) is
  deliberately not taken.

### Added — the native engine reads and writes parquet, and CSV goes parallel (ADR 0033 Stage 2)

- **A native parquet reader and writer** (zstd): the appliance build reads and
  writes the sibling engine's files. The writer hand-rolls the RLE codec and
  page-level IO (write_parquet 0.38x); the reader decodes columns lazily with
  deferred gathers — `count()` reads the footer only, a full-materialize read
  lands at 0.01x, a filtered scan at 0.58x.
- **CSV is parallel in both directions**: write_csv 0.39x, read_csv 0.84x
  against the polars backend on the same matrix.

### Added — the consolidated field review, answered (2026-08-24)

- **The differentiable surface closes over the elementary family.** Every routed
  unary (tan, asin, acos, atan, sinh, cosh, log2, log10, cbrt, degrees, radians,
  erf, normal_cdf, normal_pdf) joins relu/sigmoid/tanh/exp/ln/sqrt/sin/cos/abs on
  the tape; `max`/`min`/`clamp`/`hypot` carry gradients (ties route to the FIRST
  argument — the same convention relu's kink sets, so `max(a, b)` and the field
  idiom `a + relu(b - a)` agree everywhere); Array `.max()`/`.min()` fold tracked
  elements; **unary minus works on a tracked value** (`-v` is `0.0 - v`); and the
  method and free spellings agree — `v.to_array()` and `v.tan()` fall through to
  the free builtins, while tape-owned names keep the tape's errors. What still
  refuses (floor/ceil/trunc/round/sign) refuses HONESTLY: the error names the op
  and the way out (`value_of`), never "expected a number, found a Node".
- **An unrecognized field in an `http_request`/`http_stream` record is a hard
  error** naming the field and listing the ones read — `cookies:` (for `jar:`)
  had silently produced a cookie-less session; a typo'd `timeout_ms` left a
  request with no total deadline. The helix.toml unknown-key rule, one layer down.
- **`headers(pairs)`** constructs the case-insensitive Headers type (wire order,
  repeats kept, injection-validated) so test doubles can be the type live
  responses carry. **`url_decode_lenient`** never raises on any string (malformed
  `%` stays literal) — the server-edge twin of the strict decoder.
  **`url_encode(s, set)`** names RFC 3986's grammars ("segment", "query",
  "fragment", "userinfo"). **`to_dataframe(rows)`** builds a frame natively from
  an array of records (previously python-gated with no bridge at all).
  **`flat_map`/`count_where`** (parser desugars), String **`replace_first`** and
  **`last_index_of`** (character index, like `index_of`). `dna` is idempotent.
- **`helix describe <name>`** answers about ONE name — with a signature, a doc
  sentence, ONE executed example, a `differentiable` flag, and a `notes` channel
  for semantic surprises (last-wins, raises-on, seed-threaded); `helix doc <Type>`
  lists per-method signatures and doc lines. Every example with an output is run
  by the gate, so the documentation cannot drift. `helix test` states its version
  first, on every path.
- **Errors that teach, per the review's evidence**: a failed format spec names
  the `{{`/`}}` escape (the CSS/JSON brace trap); `try(f()).ok` explains that
  `try` binds tighter and how to bind first; a doc-example failure with a `...`
  continuation states the one-line rule.

### Added — tooling, organization, and the generated reference (2026-08-24)

- **`where` clauses** (ADR 0035): `fn f(c) = LOOKUP.get(c) ?? "…" where LOOKUP = …`
  — the scaffolding after the point, desugared to `let … in` at parse time (the
  engines cannot drift). fn definitions only; `where` remains an ordinary name.
- **`helix test --json`** — one JSON document (version, totals, per-event
  file/line/code/expected/got) with exit codes identical to the prose mode.
- **`helix check --lint`** — advisory notes for the field corpus's real traps
  (`reduce(dict(), …)` with the last-wins warning, `0 - x` now that unary
  minus is universal, `export fn` without an executable doc example). Never
  changes the exit code.
- **`helix doc --markdown` and docs/reference.md** — the full stdlib reference
  (357 names: signature, doc line, notes, executed example) generated from the
  docs table; a gate test regenerates and byte-compares it, so the committed
  reference cannot go stale.
- **A tracked exponent differentiates**: the full `a ** b` node (d/db =
  a^b·ln a) replaces the refusal; a non-positive base under a tracked exponent
  still refuses, saying why. The receiver lift is gated on the tape's own
  method names, and a tracked value in a plain op's error is called "a tracked
  value" with a pointer at describe's `differentiable` flag.
- **The codebase reorganized**: `interp/builtins` (11 topical modules) and
  `interp/methods` (per-type files) replace the two fattest files in the tree —
  verbatim moves, gate-proven behavior-identical. `scripts/release.sh` +
  docs/RELEASING.md codify the versioning policy and release ritual;
  `scripts/gate.sh` prints per-phase timings and gains a loudly-labeled
  `GATE_QUICK=1` iteration loop.

### Changed

- **Records print in canonical sorted field order.** `==` always ignored order
  and `to_json` always sorted; now the printer agrees, so a doc example
  documents the value rather than the construction route — `{name: "gc",
  arguments: 1}` and its `parse_json` twin both print
  `{arguments: 1, name: "gc"}`. A program that depended on insertion-order
  printing must sort its expectations once.
- **The frozen frame footer singularizes**: a one-row frame prints `(1 row)`.
  This is a versioned change to the frozen format (spec rule 5), made now,
  before the plural could ossify as a permanent cosmetic wart.

### Fixed

- **A tz-aware timestamp no longer aborts the process**: the polars backend
  prints tz-aware datetimes as UTC text instead of panicking mid-print.

## v0.4.0 — 2026-08-23

**The trust release.** Everything here is about what a program can rely on: an HTTP
client that is secure by default (ADR 0031, all four steps), frames whose semantics
are the language's own (ADR 0033/0034), printed output no environment variable can
bend, binaries that start on a 2022 Linux and fit on a small one, and a method call
that can never capture the wrong thing. The minor version moves because
`print(df)`'s bytes changed — everything else is additive or stricter.

### Security — the HTTP client earns its defaults (ADR 0031)

- **Header injection is refused before the wire**, both directions: a CR/LF (or any
  C0 control) in a header name or value is a positioned error at construction —
  request and response alike.
- **`Headers` is a type**, not a Dict: case-insensitive lookup (`get`/`get_all`/
  `has`/`keys`/`values`/`items`), wire order preserved, repeated headers kept — an
  HTTP/2-style lowercase response and an HTTP/1.1 one read identically.
- **Per-request `total_ms`/`connect_ms`/`read_ms`/`max_body`** — every limit that
  trips is an error naming itself, never a truncated body pretending completeness.
- **Redirects enforce the boundary rules**: `Authorization`/`Cookie`/
  `Proxy-Authorization` stripped when the origin changes (not configurable),
  `https` never silently downgrades, non-http(s) schemes refused, ten hops max,
  and the chain comes back as data (`redirects`). QUERY keeps its method and body
  through 301/302 per RFC 10008.
- **A cookie jar** (`cookie_jar()`), explicit program-held state threaded per
  request — never ambient. Supercookies are structurally refused via the Public
  Suffix List (`Domain=.co.uk` falls back to host-only); `Secure` never crosses
  plain http; `Max-Age` beats `Expires`; expired cookies evict on read and write.

### Added — the appliance profile (ADR 0032)

`--no-default-features --features appliance` builds a **9.3 MB** helix (was
51.8 MB) with the FULL language surface: every DataFrame, genomics, and JIT verb
still exists, type-checks, and describes itself — running one names the feature to
rebuild with. Feature gates: `dataframes` (polars), `bio` (noodles + needletail),
`jit` (cranelift; bytecode is identical either way — the flag changes speed, never
output), `native-df` (the new engine below, included in appliance). Defaults
unchanged: `cargo install helix` is still the full flagship.

### Changed — printed DataFrames have a Helix-owned format (ADR 0033, Stage 0)

`print(df)` and `"{df}"` interpolation now emit Helix's own frozen table text
instead of the engine's (polars') display:

```text
region  samples    af
------  -------  ----
east         12   0.5
(1 rows)
```

Why it changed: the old text was whatever the DataFrame engine printed — it varied
with `POLARS_FMT_*` environment variables (the same program, different bytes, based
on the caller's environment) and would have changed again with any engine change.
The new format is deterministic, environment-insensitive, engine-independent, and
identical across all three engines; cells format exactly as the language's own
scalars (`2.0` floats, `missing`, ungrouped integers). Scripts that parsed the old
box-drawn table must switch to `write_csv`/`to_json` (which were always the stable
interfaces) or the new format. Interactive rich rendering is unchanged.

### Added — a native DataFrame engine (ADR 0033 Stage 1, ADR 0034)

Builds without polars can now carry working DataFrames: `--features native-df`
brings an eager, deterministic engine whose column expressions run through the
interpreter's own scalar kernel — a frame expression means exactly what the same
expression means on scalars, including euclidean `%`, true division, and
division-by-zero as a positioned error naming the row. Aggregations implement
the missing-propagation doctrine directly; joins and groups are deterministic by
construction. The appliance profile now includes it: full frame pipelines
(read_csv/where/with/sort/group/join/write_csv) in a 9.3 MB binary. The default
build still uses polars; a dual build (`--features native-df` on top of default)
runs both engines and is differential-tested verb by verb.

### Fixed

- **UFCS could capture a Python attribute call**: `np.round(1.5)` was rewritten to
  `round(np, 1.5)` because dynamic-dispatch receivers resolve attributes at run
  time. The parser rewrite now covers user-defined functions only; builtin
  chaining is restored by a runtime fallback that fires only after method dispatch
  fails on the receiver — provably additive, and excluded for PyObject/Node/
  DataFrame/GroupBy receivers.
- **The event-loop server's request headers** had drifted to a case-sensitive Dict
  on the concurrent path while the blocking path got the `Headers` type —
  `get("content-type")` missed at 55k req/s. One shared parser now serves both.
- **Release binaries start on 2022-era Linux again**: the gnu artifacts silently
  inherited the CI runner's glibc 2.39 floor (locking out Ubuntu 22.04, Debian 12,
  and every RHEL); both gnu builds are now pinned to a 2.35 floor, the workflow
  asserts the artifact matches what the installer advertises, and `install.sh`
  auto-selects the static musl build on musl distros and any glibc below the floor.

### Performance

- **Serving**: `listen(port, shards)` composed with the event loop measures
  317–336k req/s on a 6-core box (~2x a node 24 cluster at equal workers), p50
  0.29 ms — near-linear scaling; the previously recorded ~90k ceiling was a host
  power-management measurement artifact, now documented.
- **Old hardware**: serving 100 connections fits under a hard 20 MB memory cap at
  full throughput; a 40%-throttled core sustains 21k req/s. Keep-alive buffers
  shrink after large bodies (was: 300 idle connections could pin 300 MB), inbound
  reads gained a 64 MiB per-shard budget mirroring the SSE side, and every eval
  thread's stack reservation dropped 1 GiB -> 128 MiB (measured ~1 KiB/frame;
  strict-overcommit VPSes can actually spawn shards now; `HELIX_STACK_MB`
  overrides).

## v0.3.0 — 2026-08-20

**The language-surface release.** A 13-library / 117-module / 15,260-line review of
v0.2.7 arrived with its claims already probed against the released binary, and this is
the answer to it — plus the tensor bridge the nn build was blocked on, and the pieces a
web library could not be written without. The minor version moves because programs can
now say things they could not say before, not because anything they said has changed.

### Added — the language

- **A function can be called in method position.** `x.f(a)` means `f(x, a)` when `f` is
  no type's method, so your own functions chain like built-in ones:
  `{w: 2, h: 3}.scaled(2).area()`. This removes the method-vs-function split rather than
  documenting it — the review's complaint was that `to_array(t)` is a function,
  `a.matmul(b)` is a method, and you learn which one error at a time. It is also what
  people usually want from classes: methods on your own types, with no new kind of
  entity, no inheritance, and no mutable object identity. Strictly additive by
  construction: the rewrite is gated on the name belonging to no type, so no call that
  resolved before can change meaning, and a misspelled method still gets the method
  error with its did-you-mean.
- **Range patterns in `match`** — `200..300 => "success"`. Half-open, `lo <= x < hi`,
  the convention `range(lo, hi)` and `xs[lo:hi]` already use, so adjacent bands tile
  exactly: nothing lands in two of them and nothing falls between. A range asks about
  magnitude, so `2.5` matches `0..5`; literal patterns keep their existing strictness.
  An impossible range (`5..0`, `3..3`) is refused where it is written.
- **Dict literals** — `{"Content-Type": "application/json"}`. A quoted key makes a brace
  a Dict; a bare name still makes it a Record. A record field is a NAME, so a map whose
  keys are not names — every HTTP header, every JSON object, every table transcribed
  from a document — could previously only be written
  `[("Content-Type", "…")].to_dict()`, a constructor shaped like a fold.
- **Block comments** — `#[ … ]#`, spanning lines, and **nesting**, so a region that
  already contains one can be commented out whole.
- **The scalars→tensor bridge.** `tensor([[w11, w12], [w21, w22]])` over tracked
  scalars builds a tracked tensor, so a trainable layer's weights can be ordinary
  variables and its forward pass an ordinary BLAS `matmul`. `t[i]` and `t[a:b]` on a
  tracked tensor stay on the tape, and `shape`/`count`/`ndim` read the value.

### Added — the library

- `s.split_once(sep)` → `(before, after)` or `missing`. Splitting at the FIRST separator
  is the commonest parsing step there is and had no direct spelling; the idiom it
  replaces recovered the tail by arithmetic on the first part's length.
- `s.index_of(needle)` → the first match's **character** index, the unit every other
  String method counts in, so it feeds straight back into `drop`/`take`/`s[a:b]`.
- `xs.windows(n)` and `xs.chunks(n)` — `Dna` had `windows`; an array had to hand-roll it.
- `s.concat(t)` — the sibling of `Array.concat`.
- `url_encode` / `url_decode` (RFC 3986). Without them a query string cannot be built
  correctly, and the hand-rolled version cannot be right: percent-encoding is defined
  over UTF-8 **bytes**, so `café` must become `caf%C3%A9`.
- `parse_cookies` and `parse_set_cookie`. Builtins rather than string code because the
  naive version is wrong in a way that looks right — an `Expires` attribute contains a
  comma, so splitting `Set-Cookie` on `,` tears the date in half.
- `to_dict` now takes a pair **however it is written**: `(k, v)` or a two-element array.
  That is why the review found seventeen `reduce(dict(), …)` folds — tables transcribed
  as arrays of arrays could not use the verb that exists.
- `{...dict, k: v}` — a Dict spreads into a record, the request-builder shape.

### Fixed

- **Three shapes that could produce a silently wrong program**, all now refused at check
  time: `try(() => f())` reported SUCCESS (building a closure cannot fail, so error
  handling written that way never fired); `fn relu(x) = relu(x)` defined infinite
  recursion under a shadowed builtin; and a top-level value used above its binding said
  only "not defined", with no hint that a `fn` may be used above its definition and a
  value may not.
- **HTTP connections are reused.** `get`/`post`/`request` each built a fresh agent, and
  the agent IS the connection pool — every call opened a new TCP connection and redid
  the TLS handshake. For a loop against one API host that handshake dominated the
  request.
- **The recursion-depth error names the cause**: the cap only ever binds a NON-tail
  shape, since tail and mutual-tail recursion run to millions of levels, and the message
  never said so.
- **`helix fmt`** was rendering `xs[0:2]` as `xs[0: 2]`, `match x { … }` as
  `match x {…}`, and `try (a / b)` as `try(a / b)` — three cases of a rule written for
  one construct meeting a token it also owns elsewhere. The last is the spelling the
  language's own precedence error recommends.

### Notes

- Everything here is pinned on all three engines. The release was preceded by a
  cross-feature sweep — dict literals inside match arms, UFCS inside interpolation,
  block comments between match arms, ranges beside guards — with zero divergences.
- The HTTP client's remaining gaps are known and specified rather than half-built: a
  cookie jar, method-preserving redirects (which RFC 10008 requires for QUERY),
  per-request timeouts, and case-insensitive header lookup. The QUERY method itself
  already works through `http_request`, verified end to end.

## v0.2.7 — 2026-08-19

**The stabilization release.** Before opening the next feature tier, everything the
last six releases added was put under an adversarial sweep: six agents, ~450 probe
programs, each run on all three engines and against the released v0.2.6 binary. This
release is what the sweep found — two criticals in v0.2.6's own `let` widening, three
silent-wrong-gradient shapes in the autodiff tape, a nondeterministic join, and three
ways `helix test` could misreport what it ran. No new features; every fix is pinned.

### Fixed — the JIT

- **A `let` in a float reduce body no longer aborts the process or silently prints
  `inf`.** v0.2.6 admitted `let` into the kernel's eligibility analyses and its codegen
  but not into the predicate that decides whether a kernel is built with its *poison
  cell* — the mechanism that carries a raised error out of a compiled loop. So `let`
  bodies were built without one. A user function called in a binding's initializer
  (`let d = sq(i * 1.0) in a + d`) then reached codegen that cannot represent it and
  aborted: exit 134, uncatchable by `try`, where both interpreters print `14.0`. A
  division by zero under a `let` was worse — the JIT printed `inf` and exited 0 where
  both interpreters raise `division by zero` and exit 1: a wrong answer *and* a wrong
  exit code from the flagship engine. Both were the same missing case, which now
  recurses into every binding initializer and the body. The kernel still engages
  (~30× on the 200k×64 correlation shape); the poison cell costs nothing measurable.

### Fixed — autodiff

- **A tracked value refuses mismatched shapes exactly where a plain one does.**
  `variable(tensor([1.0, 2.0])) + tensor([1.0, 2.0, 3.0])` silently returned the left
  operand unchanged — no addition performed, no error raised — and asking for a
  gradient through it aborted the process (exit 134, uncatchable) inside the backward
  pass. Both symptoms were one defensive fallback answering for a user's shape mistake;
  the tape now raises the same `cannot broadcast tensors of shape [2] and [3]` the
  plain expression raises. Legitimate broadcasting (the bias-add shape) is unaffected.
- **A tracked exponent is refused rather than silently frozen.** `gradient(2.0 ** x, x)`
  returned `0.0` — the exponent was read as a constant and dropped from the graph —
  where the true derivative is `2^x · ln 2`. It now reports "a tracked value can only be
  raised to a constant scalar power", the error already documented for tensor
  exponents. A constant exponent (`x ** 2.0`) is unaffected; a differentiable `a ** b`
  is a feature, not a silent zero.
- **A variable that does not feed the loss has gradient zero.** The backward pass zeroes
  only the nodes the loss reaches, so a variable left over from an earlier `gradient(…)`
  call reported *that* call's accumulation instead: in a training loop, one parameter's
  gradient could be another loss's. Nodes now carry the identity of the pass that
  touched them, and a variable from any other pass reads zero.
- **`gradient(x ** 0, x)` is `0.0` at `x = 0`** (was `NaN`).

### Fixed — DataFrames

- **Grouped aggregation after a join is deterministic.** Join output order was decided
  per plan execution, and `.column()` re-executes the plan — so two column reads of one
  grouped-after-join frame could pair keys from one ordering with values from another,
  at exit 0, with no warning. In the sweep's 500-group probe roughly 490 of 500 rows
  silently mispaired; even a two-group frame tore in 16 of 40 runs. Joins now pin
  reading order, the same guarantee `.sort()` already makes. The `.sort(key)` and
  `.cache()` workarounds are no longer needed.

### Fixed — `helix test`

- **The file walk terminates on symlinked directories.** A directory symlink pointing
  into its own tree made the runner count one test file 41 times and report success;
  two such links made it recurse until killed. Both collectors now share one walker
  that remembers where it has been.
- **Overlapping roots count each test once.** `helix test dir dir/module.helix` re-ran
  and re-counted that module's doc examples, reporting more passing tests than exist.
  Doc sources are now gathered across all roots and deduplicated by canonical path, as
  the test-file list already was — that list's adjacent-only deduplication had missed
  interleaved walks and differently-spelled paths too.
- **A doc example whose last line is `print(…)` can pass.** The harness wraps an
  example's final line in `print(…)` when the example documents output, so one that
  already printed emitted its value and then `()`. The failure report showed
  `expected: 3` against `got: 3` — identical to the eye, the real difference invisible.

### Notes

- Every fix above is pinned by tests that run on all three engines. The sweep's
  remaining findings are recorded in [`docs/dx-plan.md`](docs/dx-plan.md) with their
  mechanisms rather than fixed in haste: a grouped `i64` sum that wraps where the array
  path promotes, the frame/array disagreement on sorting `missing`, backend error text
  that names no Helix concept, and two name-resolution gaps around imported module
  names.
- The sweep's four other agents found no cross-engine divergence at all across 126
  fold fast-path programs, 87 CLI-surface programs, and the aggregate/eligibility
  families — the three-engine oracle held everywhere it was not explicitly broken by
  the two defects above.

## v0.2.6 — 2026-08-16

The reduce-eligibility family completed, and the autodiff aggregates closed.

### Performance

- **`let` in a float reduce body takes the JIT kernel** — the last live reduce trap
  (~19–23× in the field, measured 33× kernel engagement here: 51 ms vs 1,706 ms
  interpreted on the 200k×64-tap correlation shape). The old guidance — "write the
  subexpression twice; the native loop with a redundant op beats the interpreted one
  with CSE" — is dead: bindings are scoped in the analyses and the codegen exactly as
  the walker scopes them, sequential visibility included, with nested shadowing
  restoring on scope exit. Rebinding the accumulator or counter, and indices that
  mention a local, decline to the general path and stay bit-identical.

### Added

- **`.mean()` and `.product()` carry gradients** on arrays of tracked values, joining
  v0.2.5's `.sum()` — `mean` differentiates as fold-add over a divide (gradient exactly
  1/n), `product` accumulates repeated-element gradients (`[a, b, a]` gives d/da = 2ab).
  `.max()`/`.min()` remain unsupported on tracked arrays deliberately: a tie's
  subgradient needs a design decision, not a guess.
- **Pinned: `variable(tensor(…))` differentiates through `matmul`** — tensor-aware
  autodiff has existed in the tape and is now under test on all three engines
  (`gradient(w.matmul(w).sum(), w)` returns the analytic gradient exactly). A trainable
  layer's forward pass can be a real BLAS `matmul` when its parameters are created as a
  tensor variable. The scalars→tensor bridge (`tensor([w, …])` from tracked scalars)
  remains open.

## v0.2.5 — 2026-08-16

Two field reports from the llm/nn library builds, answered.

### Performance

- **A reduce's initial value may be any expression** — the last silent JIT cliff. A
  non-literal init (`reduce(a0, …)`, the natural ODE-integrator spelling) never
  compiled: identical body, identical answer, 21–53× slower. Four compile-time gates
  required a `Float` *literal* as a stand-in for a check the dispatch already makes on
  the runtime value — so a non-literal init now enters the float kernel family and the
  runtime decides. Parameter init at 100M iterations: **3,117 → 64 ms**. An init that
  turns out to be an `Int` falls back to the bytecode loop with a bit-identical answer.

### Added

- **The autodiff surface the nn library needed**: `sin`, `cos`, and `abs` gain
  derivative arms on the tape (`abs` uses the same subgradient convention at its kink
  that `relu` always has); `.sum()` on an array of tracked values folds on the tape, so
  the two spellings of a sum carry gradients alike instead of silently forking by
  capability; and `to_array(tensor)` flattens **natively** (row-major) — it was
  Python-gated, which put a feature wall exactly between the BLAS tensor path and the
  autodiff tape on a stock binary.

## v0.2.4 — 2026-08-16

**The linear-accumulation release** — [ADR 0029](docs/adr/0029-linear-accumulation.md)
implemented in full: building a collection one element at a time in a fold is
amortized-linear **on every engine, for every spelling** — arrays, dicts, and strings —
or it declines to the copy path and stays correct. The v0.2.3 field report measured the
released walker at the O(n²) signature (×2.1 → ×2.8 → ×5.2 ratios); this release is the
answer.

### Performance

- **The tree-walker's fold is linear** — the last engine with the append wall. The VM's
  take-append-store discipline transplanted: 262k array appends **6,768 → 23 ms**
  (294×), 64k dict inserts **17,689 → 16 ms** (1,100×). The walker's reduce also stops
  boxing packed receivers up front just to iterate them.
- **The string-interpolation fold is linear on all three engines** — previously
  quadratic everywhere (`13.6–14.6×` per 4×n; no engine had a fast path). The new
  `AppendStrIntoLocal` op and its walker twin render the tail first, so every fallible
  step happens with the accumulator untouched; a non-string init still formats exactly
  as before; a format spec on the accumulator hole still takes the general path (it
  re-pads, so append would be wrong); growth is fallible (a refused reservation reports
  instead of aborting). After: 4×n costs ~1.8×.
- **Duplicate fold binders `(a, a)` never take the fast paths** (shipped as a
  correctness guard in v0.2.2; the fast paths added here inherit it).

Every fix is pinned two ways: a complexity-class test (n vs 4n in one process — a
quadratic regression fails the gate rather than waiting for a field report) and a
semantics table byte-identical across all three engines *and* against the previous
release — self-referencing arguments, shared inits, scan's snapshot history, mid-fold
error restore, and the string fold's format-spec and non-string-init edges.

## v0.2.3 — 2026-08-15

Two fixes, both found by re-verifying v0.2.2's claims against the installed release —
the survivors of that audit.

### Fixed

- **The module-namespace guard now reaches string interpolation.** v0.2.2 fixed
  `print(mod.position(…))` but `emit("{mod.position(…)}")` still failed for all seven
  comprehension-lowered names — and the interpolated form is the idiomatic print, so the
  fix had missed exactly where users hit the bug first. An interpolation hole is parsed
  by a fresh parser; the import-namespace set now rides into it the same way function
  signatures always did.
- **`helix fmt` no longer indents a column-0 comment into the previous function's
  body.** Trigger: a nested lambda wrapped across lines — its closing brackets sit at
  line *end*, and the indent tracker only unwound *leading* closers, leaving a dead
  step for the next flush-left line to inherit. Dead steps are now discarded per line;
  all 54 example files still reformat to byte-identity.

## v0.2.2 — 2026-08-15

**The discoverability release** — plus the two deepest performance fixes since the
append wall, and four wrong answers removed. Everything below was driven by field
reports from the language's heaviest users (the #19 review and the physics-library
build); every fix is pinned by a test confirmed to fail on v0.2.1 first.

### Fixed

- **`helix test a.helix b.helix` ran only the first file, silently** ("running 1 test
  file") while `helix check` accepted many — anyone verifying two modules in one command
  believed both passed. Every path argument is now a root; files and directories mix.
- **Duplicate fold binders `(a, a)` diverged across engines**: the accumulator fast path
  matched by binder name, so `[[1],[2]].reduce([], (a, a) => a.concat([9]))` answered
  `[9, 9]` on the VM/JIT and `[2, 9]` on the walker — silent, exit 0. All engines now
  agree on the correct last-write-wins answer.
- **Qualified module calls beat comprehension sugar**: seven receiver-blind parse-time
  desugars (`position`, `sort_by`, `take_while`, `drop_while`, `min_by`, `max_by`,
  `zipmap`) intercepted `mymod.position(a, b, c, d)` and rejected a module's own 4-arg
  export. The parser now knows import namespaces; methods on them resolve to the module.
- **`unique()` on a large packed array could abort the process** — the general method
  dispatch boxed the whole buffer first (80M ints → 1.9 GB before one comparison). Now a
  packed fast path with fallible growth: refuses cleanly where memory genuinely runs out,
  and is 15–25% faster where it doesn't.
- **`helix test <file>` on a documented module** now answers what the directory run
  answers, instead of passing its examples and failing the file for asserting nothing in
  one output.

### Performance

- **The i64 map kernel admits affine indices**: `a[2*i]` 486 → 27 ms at 10M (16×), the
  3-point stencil `a[i] + a[i+1] + a[i+2]` 1871 → 31 ms at 20M (**50×**), measured
  against the v0.2.1 release binary. Values bit-identical on all three engines,
  including out-of-bounds and negative-index behaviour.
- **Array-of-strings accumulation is linear**: the fold spelling
  `lines.reduce([], (acc, s) => acc.concat([s]))` went **235.8 s → 61 ms** at 256k
  pieces (a `Values` arm in `concat_in_place`, guarded by a non-numeric witness that
  makes representation change impossible by construction).

### Added

- **`helix.toml` is a real manifest**: `description`, `authors`, `license`,
  `repository`, `keywords` — and `helix = ">=X.Y.Z"`, an **enforced toolchain floor**:
  an older binary opening the project reports *"this project requires Helix >= X, and
  this binary is Y"* once, instead of failing sixty confusing ways on unknown syntax.
  `version` must be comparable MAJOR.MINOR.PATCH. `helix new` writes the full template.
- **`helix describe` carries signatures** derived by probing the checker's own tables —
  accepted arities and per-arity return types (`round`: 1 arg → `Int`, 2 → `Float`),
  `null` where the checker genuinely does not constrain them, never fabricated.
- **`helix doc <name>` reverse lookup**: a method or builtin by name answers with every
  owner type, its effect, and an example receiver — the question users actually arrive
  with, previously answered by "error: unknown type".
- **`expect(k)` on Dict and Record** — the loud lookup: raises at the miss (with a
  one-edit did-you-mean over the collection's own keys) where `get`/`d[k]` keep
  ADR 0001's propagating `missing`.
- **Queries can name missingness**: `where(@v.is_missing())`, its `not` negation, and
  `drop_missing()` on DataFrames. `where(@v == missing)` still selects nothing — that is
  ADR 0001 semantics, and now there is an honest spelling for the real question.
- **The map at the door**: bare `helix` points at `helix help` / `helix doc` /
  `helix describe`; `AGENTS.md` at the repo root carries the commands, the three-engine
  correctness model, and the wrong-answer footguns.
- **Errors teach**: `prefix_sum` steers to `cumsum`/`scan`; an undefined name in a
  string hole explains interpolation and the `{{ }}` escape; `fn` inside `do {}` names
  the rule; unknown methods point at `helix doc <Type>` instead of dumping 79 names;
  reassigning `e`/`pi`/`inf` says what the constant is instead of suggesting a shadow.

## v0.2.1 — 2026-08-15

**The trust release.** No new features and no breaking API: seven wrong answers removed,
every one pinned by a regression test that was first confirmed to fail against the v0.2.0
binary, on all three engines. Three were release blockers found by a ~4,000-program stress
fleet within a day of v0.2.0 shipping; the deepest were on the DataFrame/Polars seam, not
in the language core.

### Fixed

- **Grouped `f64` `sum`/`mean` was nondeterministic** — the same pure expression could give
  a different answer across runs (and even twice within one program), because Polars'
  partitioned group-by merges intra-group values in a scheduling-dependent order. Grouped
  aggregations are now built so they structurally cannot take that path; the regression
  test evaluates the same query 30× in one process. This restores ADR 0020 reproducibility
  and un-blinds the three-engine differential oracle.
- **Grouped aggregations skipped `missing`** (ADR 0001 inverted): a group containing an
  unknown reported a number, and an all-`missing` group reported `sum` `0.0` —
  indistinguishable from a genuine zero. They now propagate `missing` per group, matching
  the array and whole-column paths. `count` is the deliberate exception: it counts rows,
  as `[1.0, missing].count()` always has.
- **Oversized collection materialization could abort the host** (SIGABRT, exit 134, not
  catchable) — the one ADR 0024 violation found. Three causes, all fixed: the tree-walker
  materialized packed arrays up front just to iterate them; the packed builder arms could
  overshoot their budget on `Vec` doubling; and the byte budget was checked only after the
  push. All three engines now refuse with the same catchable error, in the same words.
- **`.sum()`/`.mean()` returned `NaN` where IEEE-754 returns `±inf`** — Neumaier
  compensation went non-finite with the running sum. The compensation (and its accuracy on
  finite data) is kept; the non-finite case now answers what python3 and NumPy answer.
- **`erf` was the only math builtin not computed to double precision** (~1.4e-7 absolute
  error, discontinuous at 0, unbounded relative error near 0). It now matches python3's
  `math.erf` bit-for-bit across the tested grid, and `normal_cdf` routes through `erfc`,
  fixing the left tail — the p-value case — which no `erf` accuracy alone could fix.
- **DNA IUPAC arithmetic**: `gc_content` counted `S` ("G or C" — GC by definition) as
  non-GC, so `dna("S")` read 0.0 and `dna("GCS")` read *lower* than `dna("GC")`. The
  policy, now uniform and documented: a base participates iff its GC-ness is certain
  (`S` is GC, `W` is not; `N R Y K M B D H V` are excluded from numerator and denominator
  alike — the rule `N` always had). A sequence with no classifiable base answers `missing`,
  never a fabricated `0.0`, and that propagates through `mean_gc`, which had been averaging
  all-`N` sequences in as `0.0`.
- **`try 1 + 1` produced a true but useless error** ("got a Record", with no record in
  sight — it parses as `(try 1) + 1`). The error now explains that `try` binds tighter
  than the operator and shows the parenthesized fix. Ordinary record operands keep the
  ordinary message.

### Hardened

- **`sort` tie order is now a contract, not an accident**: DataFrame `sort` pins
  `maintain_order`. No misbehaviour was ever reproduced (300k rows, int and string keys),
  but unstable tie order is unspecified and every `.column()` re-executes the lazy plan,
  so the pin makes the stability ADR 0020 assumes survive any Polars upgrade.

## v0.2.0 — 2026-08-13

**The consistency release.** Every breaking change this project has decided is in this one
version, so upgrading is one deliberate step instead of a drip. Each break below names the
ADR that argued it; each was landed with its blast radius measured first, and the ordering
changes are specified cell-by-cell by `tests/ordering_matrix.rs` (247 pinned
expression/answer pairs, identical on all three engines).

The theme is one sentence: **a library author must be able to write correct code without
knowing anything about the caller** — not their schema, not their manifest, not which
builtins a future Helix adds.

### Breaking

- **One order, one domain** ([ADR 0025](docs/adr/0025-ordering.md), all four questions).
  `sort`, `argsort`, `sort_by`, `min`/`max`, `min_by`/`max_by` and `argmin`/`argmax` now
  agree about what can be ordered and what `missing` means:
  - `argsort` (and therefore `sort_by`) adopts `sort`'s policy: an array with `missing`
    **errors** with the same message and hint, and DNA orders. Before, `xs.sort()` and
    `xs.sort_by(it)` disagreed with each other.
  - `min`/`max` widen to `sort`'s type domain: strings and DNA now reduce
    (`["b","a"].min()` is `"a"`), so `min() == sort().first()` holds everywhere. The
    reduction policy is unchanged: `missing`/NaN still propagate as `missing`.
  - `min_by`/`max_by` and the **method** `argmin`/`argmax` adopt the reduction policy:
    `missing`/NaN propagate instead of raising leaked internals (`` `if` condition is
    `missing` ``, `index 0 is out of bounds`), and the empty array gets a named error.
    `xs.argmax()` and `argmax(xs)` now give the same answer to the same question.
  - Signed-zero ties on `argmin`/`argmax`/`min_by` remain IEEE first-wins, now documented
    with runnable examples in `examples/language/ordering.helix` (the gate executes them
    on all three engines, so the documentation cannot drift).
- **In a DataFrame query, a bare name means the binding, not the caller's column**
  ([ADR 0028](docs/adr/0028-query-name-resolution.md)). `fn above(frame, cutoff) =
  frame.where(@value > cutoff)` no longer changes meaning when the caller's data happens
  to have a `cutoff` column. `@name` still pins the column side; a bare name with no
  binding in scope is still a column. This was the last known silent wrong answer.
- **A top-level `fn` is file-scoped** ([ADR 0027](docs/adr/0027-builtin-shadowing.md)).
  It is callable above its own definition, and shadowing a builtin is retroactive for the
  whole file — a name means one thing per file. This removed a silent three-engine
  divergence, and it is what lets future Helix releases add builtins without breaking
  published libraries that already use those names.

### Fixed

- **A consumer's dependency can no longer capture a library's private import.** A file's
  own sibling now wins over a dependency key, so installing a package named `helpers`
  cannot rewire another library's `import helpers`. The failure was silent (exit 0,
  `check` ok, all three engines agreeing) and is now pinned by the one test able to see it.
- **Growing an array or dict in a fold is linear.** 256k `acc.concat([x])` appends went
  6.49s → 0.04s (158×) and 4M run in 0.25s; `Dict.insert` follows. The accumulator is
  taken, extended and stored as one VM instruction, so nothing observes it mid-move.
- **A `reduce` body can call a user function with a float signature** — 1.84s → 0.05s at
  n=20M (the kernel used to decline outright). A `/0` or NaN comparison inside the callee
  still raises the exact interpreter error.
- Mutual recursion and forward references compile and run on all three engines, with
  mutual tail calls constant-space to 1M frames.

### Added

- `raise(message[, help])` — a library can reject an argument in its own words, with a
  `help:` line, instead of `assertion failed: …`. Caught by `try` like any error.
- `source_path(rel)` — resolves against the directory of the file the call is written in,
  so a package can ship and read its own data regardless of the process working directory.
- `chars()` — a string as an array of characters (Unicode scalars). The previous
  spelling, `replace("", "\t").split("\t")`, was both undiscoverable and wrong.
- `helix test` runs your `## >>>` doc examples on all three engines and fails a test file
  that asserts nothing. A facade re-export (`export f = lib.f`) keeps defaults and named
  arguments. `helix verify` hashes a dependency's data files, not just its source.

### Upgrading

If your code never shadows a builtin, never names a `min_by` parameter after a DataFrame
column, and never sorts arrays containing `missing`, v0.1.1 programs run unchanged. The
repository's own corpus, examples and benchmarks needed **zero** edits beyond the ordering
test matrix itself; the one fixture that deliberately pinned the old shadowing behaviour
was regenerated.

## v0.1.1 — 2026-08-11

**The first installable release.** `v0.1.0` is published but nobody can install from it, and
this release exists to replace it rather than to add anything.

### What was wrong with v0.1.0

Probed against the live release: `helix-x86_64-unknown-linux-gnu.tar.gz` → **404**,
`SHA256SUMS` → **404**. Four of six platforms uploaded, and the installers refuse to install
what they cannot verify, so even those four were unreachable. Three independent causes:

- The profile-guided Linux build died in its training step on
  `bench/crosslang/b3_groupby.helix`, which still called `io.read_csv(…)` — a spelling
  ADR-0017 removed. **Nine** benchmark programs had rotted the same way; nothing in CI ever
  compiled them, because every gate the project had *runs* its programs and these need a
  250 MB generated fixture first.
- Six build jobs each called `action-gh-release`, which creates-if-missing, so six of them
  raced to create one release. The musl job died mid-upload.
- The checksum job was skipped for a failed dependency, and the incomplete release went
  public anyway.

### Fixed

- **The release is built as a draft and published last.** One job creates it, every build
  uploads into it, and publishing is gated on all six platforms plus `SHA256SUMS` being
  present. A failure now leaves an invisible, re-runnable draft instead of a broken public
  artifact.
- **Every build smoke-tests the binary it produced** where the runner can execute it, and
  the musl job asserts the artifact is genuinely static — the one machine that would
  otherwise discover it is the air-gapped one with no way to fix it.
- **`workflow_dispatch` takes a `dry_run` input** (default on) that builds and smoke-tests
  all six platforms while writing nothing, so the pipeline can be checked without publishing
  something to check it with.
- The nine stale benchmark programs are repaired and verified by running them.

### New

- **`helix check <script>…`** — type-check without running or writing anything. Takes many
  paths in one process; `scripts/checkall.sh` covers all 85 tracked programs in ~0.03 s and
  runs in CI, which is what closes the gap that let the benchmarks rot. It never executes
  the program, and it is honestly *only* a type check: code that checks clean can still fail
  at run time.

### Toolchain and hygiene

- All five CI jobs now block. Clippy is at zero warnings with `-D warnings` (no `#[allow]`
  suppressions); MSRV 1.96 is verified rather than asserted; `cargo audit` is green, with two
  advisories fixed by upgrade (crossbeam-epoch, quinn-proto) and four that have no reachable
  fix documented in `.cargo/audit.toml`, each with the crate that blocks it.
- `CONTRIBUTING.md` added.
- The Docker build context went from 1.3 GB to 9 MB — `.dockerignore` was not excluding
  `website/node_modules`, `website/.next` or the generated benchmark fixtures.

**No language changes.** A `v0.1.0` program runs identically on `v0.1.1`.

## v0.1.0 — 2026-08-11

First tagged release. Incomplete — see above; use `v0.1.1`.
