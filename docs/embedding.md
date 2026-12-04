# Embedding Helix in a native app

`helix::embed` runs one Helix app inside another program's process — a native shell on Android
or iOS, or any Rust program — with no child process, no port and no executable memory. The app
decides what the screen is; the host draws it. What crosses between them is the frame protocol
([docs/frames.md](frames.md)): **frames down, events up**, as strings. The decision and its
reasons are [ADR 0069](adr/0069-an-embeddable-runtime.md) (D3, D4, D6, D7); this page is the
guide.

## A minimal host

```toml
# Cargo.toml of the host
[dependencies]
helix = { path = "../helix", default-features = false, features = ["mobile"] }
# The host's own profiles decide how a panic behaves, for Helix too: keep the default unwind.
[profile.release]
panic = "unwind"
```

The host's build flags reach Helix's dependencies too. Until Helix takes `curve25519-dalek`
5.1.0 (RUSTSEC-2026-0620, due 2026-12-06 under the tree's 7-day crate cooldown), do not build an
x86-64 host with `-C target-cpu=native` on AVX-512 hardware, `target-feature=+avx512ifma`, or
`--cfg curve25519_dalek_backend="avx512"`: those select the backend with the bug. Arm builds
(every phone) and Helix's own release builds are unaffected.

```rust
use std::sync::mpsc;
use std::time::Duration;
use helix::embed::{App, Config, Event, Exit, Grants, Program, Stream};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string("stopwatch.helix")?;
    let (frames, screen) = mpsc::channel::<String>();
    let app = App::start(Config {
        authority: Grants::none(),                     // nothing is allowed unless granted
        record: Some("session.jsonl".into()),          // the black box (optional)
        on_output: Box::new(|to, text| match to {      // print / elog; discarded by default
            Stream::Out => print!("{text}"),
            Stream::Err => eprint!("{text}"),
        }),
        ..Config::new(Program::source("stopwatch.helix", text), move |frame: &str| {
            let _ = frames.send(frame.to_string());    // runtime thread → the renderer's thread
        })
    })?;
    let first = screen.recv_timeout(Duration::from_secs(10))?; // the whole screen
    println!("{first}");
    app.send(Event::from_json(r#"{"msg":"start","value":null,"mods":""}"#)?)?;
    let patch = screen.recv_timeout(Duration::from_secs(10))?;  // what changed
    println!("{patch}");
    assert_eq!(app.stop(), Exit::Stopped);
    Ok(())
}
```

The program is an ordinary `ui.app` program: the same file runs with `helix run` in a browser,
with `window: true` in a desktop window, and here. `ui.app` takes the host's link by itself
(the `host_link()` builtin) and opens no port.

## The API

| Item | What it is |
|---|---|
| `App::start(Config) -> Result<App, StartError>` | Installs the authority, starts the runtime's thread, loads the program, and returns once it is about to run. |
| `App::send(&self, Event) -> Result<(), Stopped>` | One event, handled in order. From any thread. |
| `App::resend(&self) -> Result<(), Stopped>` | The whole screen again, through `on_frame`: for a renderer recreated while the app runs. From any thread. |
| `App::model(&self, Duration) -> Result<String, ModelError>` | The app's model now, as JSON, for `Config::restore` in a later process. |
| `App::is_running(&self) -> bool` | Whether the program is still running (it can end by itself). |
| `App::stop(self) -> Exit` | Ends the loop at its next wait, joins the thread, says how it ended. `Drop` does the same. |
| `Config` | `program`, `args`, `authority`, `record`, `restore`, `requests_in_flight`, `environment`, `on_frame`, `on_output`, `stack_size`. `Config::new(program, on_frame)` fills in the rest. |
| `Program` | `Source { name, text }` (one file; imports only the standard library) or `File(path)` (loaded as `helix run` loads it, with its project's `helix.toml` and `helix.lock`). |
| `Grants` | `none()`, then `read_files()`, `write_files()`, `network()`, `processes()`, `write_databases()`; the device families an app may request (ADR 0071): `camera()`, `photos()`, `location()`, `notifications()`, `clipboard()`, `contacts()`, `biometric()`, `sign_in()`, `share()`, `haptics()`, or `devices()` for all. |
| `Event` | `Event::from_json(text)`: a JSON object, as a renderer posts it (an event, or an environment report). `Event::result(key, json)`: the host's answer to a request. `Event::environment(&Environment)`: the device's environment changed. `Event::lifecycle(Lifecycle)`: the app went to the foreground or the background (ADR 0075). |
| `Environment` | `Environment::from_json(text)`: the device's environment as the JSON object `ui.environment` gives an app (theme, safe area, corner radius, reduced motion and transparency, contrast, pointer, size), for `Config::environment` and `Event::environment`. |
| `Lifecycle` | `Foreground` (on the screen, focused or not) or `Background` (not on the screen). |
| `Stream` | `Out` (`print`, `emit`, `write`) or `Err` (`elog`, and what the app's loop logs). |
| `Exit` | `Stopped`, `Finished`, `Failed(text)`, `Panicked(message)`. |
| `StartError`, `EventError`, `Stopped`, `ModelError` | Why something did not happen; each displays as the text to show. |

No signature names an internal type. `helix::cli` is the `helix` executable's and is hidden;
**a host must never call it** — `helix::cli::enter` would make the process the command line,
whose environment is read as authority and code, and no embedded app can start in it after.

## Threads

The program runs on a thread the runtime starts (named `helix-app`), with the stack the command
line gives a program (`Config::stack_size`: 128 MiB reserved in an optimised build, 1 GiB in a
debug one). Helix values never leave it.

- `on_frame` and `on_output` are called **on the runtime's thread**, in order. Hand each frame
  to the renderer's thread (rust-mobile already does this for the SSE frames it reads). A
  callback must not wait for the thread that calls `stop`: `stop` waits for the runtime.
- `send`, `resend` and `model` may be called from any thread; `App` is `Send` and `Sync`.
- The runtime starts no other thread: `stop` joins the one it started, and after it returns no
  frame and no output arrive. (Data-parallel builtins use rayon's global pool, which is the
  host's: Helix never sizes it.)

## Frames and events

The first frame is the whole screen (with the stylesheet, title and client); each one after it
patches the screen after an event or a timer. They are the bytes the command line sends a
browser over SSE for the same events — `tests/embed.rs` holds the embedded stopwatch to the
published fixture `tests/frames/stopwatch.frames.jsonl` — so a renderer that reads one reads
the other. Events are `{"msg", "value", "mods", "seq", …}` exactly as the page script posts
them; an environment report (`{"environment": {…}}`: safe area, theme, reduced motion, size…)
and a lifecycle report (`{"environment": {"lifecycle": "background"}}`) are events too. See
[docs/frames.md](frames.md).

## The device: its environment and the lifecycle

An app whose look follows the device — `theme: (m) => m.theme` with `ui.environment("env")` —
learns the device's theme from its host. Give it **before the first frame**, with
`Config::environment` (ADR 0075):

```rust
let env = Environment::from_json(r#"{"theme":"dark","safe_area":{"top":47,"right":0,"bottom":34,"left":0},
    "corner_radius":55,"reduced_motion":false,"reduced_transparency":false,"contrast":"no-preference",
    "pointer":"coarse","width":393,"height":852}"#)?;
let app = App::start(Config { environment: Some(env), ..Config::new(program, on_frame) })?;
```

`update` hears it (`{msg: "env", value: {…}}`) before the app's first view, so the first frame
is already dark, inside the safe area: no light frame, no second frame to correct it. The record
is the one `ui.environment` documents, lengths in density-independent pixels (Android's `dp`,
iOS's points); send what you know (a field left out is `missing`). When it changes — the person
switches to dark mode, the window is resized — send `Event::environment(&env)`; a report of what
the app already heard changes nothing. An app that does not listen is not touched: its first
frame is the same bytes with or without it.

Whether the app is on the screen is `Event::lifecycle` (ADR 0075):

| Platform | `Lifecycle::Foreground` | `Lifecycle::Background` |
|---|---|---|
| Android | `onStart` (also after a restored start) | `onStop` |
| iOS | `sceneWillEnterForeground` | `sceneDidEnterBackground` |

Paused but visible (Android's `onPause` in multi-window, an iOS scene that is inactive) is still
the foreground. An app that lists `ui.lifecycle("life")` hears `{msg: "life", value:
"background"}` once per change; one that does not runs nothing and draws nothing for it. The
runtime pauses nothing by itself: an app stops its timers by listing them only while it is shown
(`if m.running and m.shown then [ui.every(50, "tick")] else []`). **Keep the model after the
report**: send `Background`, then call `app.model(timeout)` — events are handled in order, so the
model kept is the one that heard it — and in the next process `Config::restore` starts from it;
send `Foreground` when its screen shows, as at every start.

## Host requests

An app asks its host for what only the device has — the share sheet, the clipboard, a haptic, a
notification, the camera — with `requests` (ADR 0071): a function of its model listing
`ui.request(msg, kind, args, key)`. The runtime sends each new key **once**, on a frame:

```json
{"ops": [], "requests": {"add": [{"args": {"quality": 0.8}, "key": "photo", "kind": "camera.take"}], "cancel": []}, "theme": "light", "v": 1}
```

The host carries it out and answers with the result, from any thread:

```rust
app.send(Event::result("photo", r#"{"status":"ok","value":{"path":"photos/cat.jpg"}}"#)?)?;
```

and the app's `update` gets `{msg: "photo", value: {status: "ok", value: {path: …}}, key: "photo"}`.
docs/frames.md, "Requests", has the statuses (`ok`, `cancelled`, `denied` with `rationale`,
`blocked`, `unsupported`, `error`), every kind's arguments and result, and the caps (arguments
16,384 characters of JSON, answers 65,536). What the host owes:

- **Answer each `add` once**, with the status that says what happened; **answer `unsupported`**
  for a kind it does not implement. Never re-ask on its own: asking is the app's decision.
- **On `cancel`**, stop what can be stopped and do not answer; an answer that arrives anyway is
  dropped and logged.
- **Ask the platform's permission yourself**, where the platform has one (Android's runtime
  permissions, iOS's usage prompts). Helix decides only whether the app may ask at all: a kind
  whose family `Config::authority` does not grant (`Grants::none().camera()`) is answered
  `refused` by the runtime and never reaches `on_frame`.
- **Return a file as a path** in the app's own storage, never its bytes.
- **Keep the requests in flight across the process** (D3). Android may end the process while the
  camera is open and deliver the photo to the next one. Keep, in the state you already save with
  `app.model(…)`, every key you were sent and have not answered (with its kind and arguments, to
  finish the work), and start the next process with `Config { restore: Some(model),
  requests_in_flight: keys, .. }`: those keys are in flight from the start and are **not sent
  again**, and the result, when the platform delivers it, goes in with `Event::result` as usual.
  A key the restored model no longer asks for comes back in the first frame's `cancel`.
- A frame dropped while the renderer starts over (after `App::resend`) may carry requests: read
  `requests` from every frame, applied or not. A host's requests are never failed for a lost
  renderer (a page's are, when every page that took one has closed): they wait for its answer.
- **Purposes.** For the camera, photos, location and contacts the platform shows the person why
  the app asks. The app says it in `helix.toml`, `[capabilities.purpose]` (`camera = "To
  photograph a receipt"`), and `helix effects --json` gives it with each kind, for the shell's
  `Info.plist` and its Android rationale.

A secret kind's answer (`sign_in.browser`) is recorded without its value (D6); `helix replay
app.helix session.jsonl --fixtures answers.json` replays it from a file. In tests, `ui.simulate`
runs the app with a fake host (D7).

## Authority

An embedded app has exactly what `Config::authority` grants, installed before any of its program
runs. The default is `Grants::none()`; nothing is ever unconfined.

- **The environment is never read**: `HELIX_CAP`, `HELIX_ALLOW_*`, `HELIX_PATH`, `HELIX_RECORD`
  mean nothing in a host's process, and neither its executable nor a `std/` directory beside it
  is read as code.
- A refusal is the command line's (`capability denied: `read_text` needs `fs-read` authority,
  which is not granted`), with a hint naming the grant (`Grants::none().read_files()`).
- The authority is installed **once per process**: a later app asking for another is refused
  (`StartError::Refused`), and so is a program whose `[capabilities]` ceiling differs from the
  one an earlier app ran under. Restart the process to change either.
- Whatever is granted, an embedded app has **no listener** (`listen` is refused), **no standard
  input** (`read_int` is an error), and **fetches no dependency** (a `url` dependency is refused
  while loading: depend on a vendored copy by `path`).
- `helix effects app.helix` lists what an app reaches, and the kinds of host request it makes
  (by a `ui.request` with a literal kind); map it to the platform's declarations
  (AndroidManifest, Info.plist) and grant the same here.

## Recording and replay

`Config::record: Some(path)` writes the session to `path` from the program's first line, in the
black box's format (ADR 0063 D2), naming the program as the command line does (its sources'
hash, its module count, `Config::args`, the Helix version). Replay it anywhere:

```
helix replay stopwatch.helix session.jsonl --engines
```

A replay reads, writes and sends nothing, and needs no permission. `tests/embed.rs` records the
stopwatch through `embed` and replays it with the `helix` binary on all three engines.

## Lifecycle

- `stop` (or dropping the `App`) ends the app's loop **at its next wait**: after the event in
  hand, never inside `update`. A program that never waits again — a script, an `update` that
  loops forever — is joined when it ends.
- **The OS ending the process.** Android's low-memory killer and iOS's termination of a
  suspended app give no warning, so keep the model when the app goes to the background:
  `app.model(timeout)` in `onSaveInstanceState`/`onStop` (Android) or
  `applicationDidEnterBackground`/`sceneDidEnterBackground` (iOS), and store the string where
  the platform keeps state (the saved-instance `Bundle`, a file). In the next process,
  `Config::restore: Some(model)` starts the app from it: its fields over `init`'s, and `init`
  if the view cannot draw it (the reason is logged to `Stream::Err`). A model holding something
  JSON cannot carry (a function, a connection) is `ModelError::NotJson`. A session recorded from
  a restored start records the restored model as its first, so it replays.
- **The renderer recreated, the app going on.** Android destroys and recreates an activity on a
  rotation, a theme or locale change, a window resize, or a return after the system reclaimed
  its views, while the process — and the app's runtime with it — keeps running. The new
  activity's renderer has no tree, and the frames after the first are patches. Call
  `app.resend()` once the new renderer exists (in `onCreate`/`onStart` of the new activity, or
  wherever it is attached): the app sends, through `on_frame`, the first frame a new subscriber
  gets for the screen as it now is — one `replace` of `[]`, the stylesheets with their hashes,
  the title, the client — so the host keeps no copy of the screen across the recreation. The
  frames already on their way are patches of the screen that was lost: the new renderer drops
  every frame until the first that carries `client`, which only a whole screen carries, and
  applies everything from there. The resend is handled after every event sent before it (they
  are in the screen it sends), loses and repeats no acknowledgement, changes nothing in the
  model, and leaves nothing in a recorded session. (Stopping the app and starting it again from
  `model` with `restore` also gives a new renderer a first frame, but restarts the app: its
  `main`, its timers, anything it holds.)
- **The background.** Tell the app (`Event::lifecycle(Lifecycle::Background)`, above): an app
  that listens stops its own timers. Nothing else is needed from Helix: an idle app sleeps in its
  wait, and when the OS freezes the process (Android's cached-app freezer, iOS suspension) the
  runtime's thread is frozen with it. The timers of an app that does not listen keep running
  until then.

## Errors and panics

- A program that does not load — a syntax or type error, arguments its `fn main` refuses, an
  import a `Program::Source` cannot have, a dependency that cannot be resolved — is
  `StartError::Program(text)`, the error as `helix run` prints it.
- One that fails while running ends with `Exit::Failed(text)`. A failing `update` or view does
  not end an app: the loop logs it (`Stream::Err`) and keeps the model, as it does in a browser.
- A Rust panic on the runtime's thread — a Helix bug, or one in the host's own `on_frame` or
  `on_output` — is caught at the thread's boundary and ends the app with
  `Exit::Panicked(message)`; it never unwinds into the host, and the process is free for the
  next app. **This needs the host's build to unwind**: Cargo applies only the root package's
  profiles, so a host whose profile says `panic = "abort"` (rust-mobile's workspace included)
  ends its process on a panic in the runtime, and Helix cannot prevent it. Helix sets no panic
  hook; the host's runs.

## iOS and Android (D7)

The phone build is `--no-default-features --features mobile`: no JIT, so no writable and
executable page; the VM gives the same answers. The embedded runtime starts no process and
opens no socket of its own (`tests/embed.rs` checks both while the stopwatch runs). A grant of
`processes()` lets an app run one where the platform allows it; iOS does not. Link the library
statically; C ABI, JNI and Swift glue are the shell's, since they need `unsafe`, which Helix
does not add.

## Not supported yet

- **Several apps in one process.** One runs at a time; the authority and ceiling are the
  process's. In a `--features python` build, one app in a process's life (CPython's names are
  the process's).
- **Interrupting a running `update`.** `stop` waits for it.
- **Hot reload on a device**, through the same channel (D7): a development-build feature of the
  shell, later.
- **A multi-file app without a filesystem.** `Program::Source` is one file; a multi-file app is a
  `Program::File` on disk (extracted from the APK's assets, for instance).
- **Choosing the engine.** An embedded app runs on the default engine of the build (the JIT where
  the build has it, else the VM); `HELIX_NOJIT`/`HELIX_NOVM` are the command line's.
