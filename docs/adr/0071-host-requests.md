# ADR 0071 — Host requests: how an app reaches the device

- **Status:** Accepted — implemented (2026-12-03: `ui.request`, `requests:` and `ui.simulate` in std.ui; frame protocol revision 1.1; ten device families as capabilities; `Config::requests_in_flight` and `Event::result` in `helix::embed`; the page script's browser kinds). See "As implemented".
- **Date:** 2026-12-03
- **Deciders:** Areeb + Claude (Helix and rust-mobile sessions)
- **Related:**
  - [ADR 0055](0055-apps.md) and [ADR 0063](0063-the-app-platform.md): the app loop, subscriptions,
    the black box.
  - [ADR 0069](0069-an-embeddable-runtime.md): the embedded runtime, frames down and events up,
    the kept model (`App::model`, `Config::restore`).
  - [ADR 0021](0021-capability-sandbox.md): capabilities; `helix effects`; `helix build --app`
    inferring permissions.
  - [docs/frames.md](../frames.md): the frame protocol this extends.

## Context

An app can draw and receive events, and nothing else: it cannot take a photo, post a notification,
read the clipboard, open the share sheet or sign in through the browser. Every device feature the
mobile shells need is blocked on how an app asks the platform for something.

Two shapes were considered (with the rust-mobile session, which builds the Android shell):

- **A. Requests in the view.** The app puts `rm.request("photo", "camera", {...})` in its tree; the
  shell sees it, does the work and sends the result back as an event. It needs no Helix change, but
  rendering then triggers effects (the view is rebuilt after every message, so each request needs
  rules to fire once), Helix cannot see the request (`helix effects`, capabilities and permission
  inference miss it), and web apps get nothing.
- **B. Requests declared by the runtime**, as subscriptions already are.

## Decision

**D1. Requests are data derived from the model, like subscriptions.** An app may give `ui.app` a
`requests` function from the model to a list of `ui.request(msg, kind, args?, key?)`:

```helix
fn requests(m) = if m.taking_photo then [ui.request("photo", "camera.take", {quality: 0.8})] else []

fn update(m, e) = match e.msg {
  "shoot" => {...m, taking_photo: true},
  "photo" => match e.value.status {
    "ok" => {...m, taking_photo: false, photo: e.value.value.path},
    _ => {...m, taking_photo: false, notice: e.value.status},
  },
  _ => m,
}
```

After each round the runtime compares the list with the last one, by `key` (default: `msg`):

- a key that **appears** is sent to the host once, and is in flight until its result arrives;
- a key that **disappears** while in flight is cancelled (the host stops if it can; a late result
  for it is dropped and logged);
- a key that stays is left alone: re-rendering, re-running `requests` or an unrelated event never
  sends it again.

One-shot actions (a haptic, a copy, a local notification) use a fresh key each time
(`key: "buzz-{m.n}"`). `update` stays pure; the view never carries requests.

**D2. The result is an ordinary event**, `{msg, value}`, whose value is a record with one
`status`:

| `status` | Meaning | What the app should do |
|---|---|---|
| `ok` | done; `value` holds the result | use it |
| `cancelled` | the person backed out (closed the camera) | nothing, usually |
| `denied` | the platform refused permission **this time**; `rationale: true` when the platform advises explaining before asking again (Android's `shouldShowRequestPermissionRationale`) | explain, and let the person ask again later: re-add the request, with a new key, from a deliberate action |
| `blocked` | permission is refused **until the person changes it in settings** (Android after repeated denials or "don't ask again"; iOS after the first refusal) | say so, and offer `ui.request("settings", "settings.open_app")` |
| `refused` | the app's grants do not include this kind (D4); the platform was not asked | a programming error to fix; `helix check` flags it statically |
| `unsupported` | this host cannot do this kind (a browser without the API, an older OS) | hide the feature |
| `error` | it failed; `error` says why | report it |

Helix never re-asks on its own: Android lets an app prompt a limited number of times, so asking is
always the app's decision, made from an action of the person's. `ui.request(k, "permission.status",
{kind: "camera"})` answers `granted`, `denied`, `blocked` or `undetermined` **without prompting**,
so an app can choose what to show before it asks.

**D3. Requests survive the process.** Android may end an app while the camera is open; the photo is
delivered to the recreated activity. So:

- the request list is a function of the model, and the model is kept (`App::model` when the app
  goes to the background, `Config::restore` in the next process, ADR 0069). A restored app derives
  the same keys again;
- the host keeps, in its own saved state, every key it has sent and not yet answered (with its kind
  and arguments), and on restart passes them to the runtime as already in flight
  (`Config::requests_in_flight`). The runtime then does **not** send them again (the camera does not
  open twice) and the result, when the platform delivers it, arrives as the ordinary event;
- a result whose key the restored model no longer asks for is cancelled as in D1, and logged;
- a session recorded across the restart replays: the restored model is recorded first (as today),
  and the result is an event like any other.

**D4. Every kind is a capability.** New grants, one per family: `camera`, `photos`, `location`,
`notifications`, `clipboard`, `contacts`, `biometric`, `sign_in`, `share`, `haptics` (the last two
need no platform permission but are listed so an app's reach is complete). The `[capabilities]`
ceiling and `Grants` (embedded) decide; a request outside them gets `refused` and never reaches the
host. `helix effects` lists the kinds an app can request, and `helix build --app` and rust-mobile's
`mobile package` write the platform's declarations from that list: `AndroidManifest.xml`
permissions, `Info.plist` usage strings (from a description the app gives per kind), entitlements,
Flatpak portals. Nobody writes a manifest by hand.

**D5. The protocol.** Frames gain `requests: {add: [{key, kind, args}], cancel: [key]}` (absent when
empty, so today's frames are unchanged byte for byte); results come back as events. A renderer that
does not know a kind answers `unsupported`. The frame protocol's version moves to 1.1;
docs/frames.md lists each kind with its arguments and result.

**D6. What crosses is small.** A photo, a recording or a file comes back as a path in the app's own
storage, never as bytes in the event stream; arguments and results have a size cap. A result marked
secret (secure storage, sign-in tokens) is **redacted** from session recordings: replay feeds it
from a fixture instead.

**D7. Tests and replay.** Results are events, so recordings replay them. A test gives fakes:
`ui.simulate(app, events, {requests: {"photo": {status: "ok", value: {path: "fixtures/cat.jpg"}}}})`
runs an app's loop with a fake host on all three engines, including `denied`, `blocked` and the
restart of D3.

**D8. The web.** Helix's own page script answers the kinds browsers support (clipboard, share,
notifications, location, open a link); the rest answer `unsupported`. Browsers allow some only
during a person's action, so a request added in the round that a click started is sent with that
round's frame.

**D9. Cost.** An app without `requests` does no work for this; one with them pays one keyed list
comparison per round, as subscriptions do.

## First kinds

`share`, `clipboard.read`, `clipboard.write`, `haptic`, `open_url`, `notify.local`,
`notify.cancel`, `settings.open_app`, `permission.status`. Then `camera.take`, `photos.pick`,
`location.current`, `biometric.verify`, `sign_in.browser` (PKCE in a custom tab), `push.token`.
Each kind is its own small addition: arguments, result, capability, fake, docs.

## Consequences

- Device access is visible to the type checker's neighbours (effects, capabilities, manifests) and
  to replay, instead of living in the shell.
- The shells implement kinds against a documented protocol; rust-mobile does not build option A.
- `requests` is one more function an app may give; most apps never do.
- Permission handling is explicit in the app (D2). That is more code than a library that re-asks
  by itself, and is what the platforms' rules require.

## Alternatives considered

- **A, requests in the view** — rejected for the reasons in Context.
- **Requests from `update`** (Elm's commands: `update` returns a model and a list of commands) —
  rejected: it changes every `update`'s type, and a command fired from `update` is lost if the
  process ends before the host answers; a list derived from the model is restored with the model.
- **A blocking call** (`camera.take()` returning a photo) — impossible without stopping the app
  loop, and it would not survive the process.

## As implemented

What was built, decision by decision, and where it departs from the text above.

- **D1.** `ui.request(msg, kind, args?, key?)` returns `{request, msg, args, key}` and refuses
  (raises) a kind Helix does not know, a non-record `args`, or a key that is empty or over 128
  characters. `requests:` sits beside `subscriptions:` in `ui.app`'s spec. The comparison keeps
  key → `{msg, kind, flight}` for every key the model listed last and every key in flight; a
  key that was answered stays (not in flight) while the model still lists it, so it is not
  sent again, and leaves the table when the model stops listing it, so listing it again asks
  again. A key listed twice in one list is one request (the first; said). A `requests` that
  raises or returns something other than a list leaves the table as it was — a bug must not
  cancel a camera that is open. The list is compared only after a round that changed the
  model, and once at start.
  **No request is left waiting.** A request is in flight until a renderer that took it (a
  subscriber whose frame carried its `add`) answers; when every one has gone — a page reloaded
  or closed, found by a non-blocking peek of its socket (`is_open` on a streaming connection) —
  the runtime answers `{status: "error", error: "the page that took this request closed before
  answering"}` and never re-sends it (a notification must not fire twice). With several tabs it
  fails only when all that took it are gone. An embedding host's link never counts as gone (it
  keeps its requests across its renderer and the process). An answer that reached `update` in a
  round whose view failed is undone with that round and given again, untaped, at the start of
  the next round — exactly once (the recording holds it from the round it arrived in).
- **D2.** The answer reaches `update` as `{msg, value: <result>, key}`: `key` is added, so an
  app whose one-shots share a message can tell them apart. The host's answer on the wire is the
  event body `{"request": <key>, "result": {...}}` (a renderer knows the key, not the message).
  A result that is not a record with one of the seven statuses becomes `{status: "error",
  error}`. `permission.status` takes a family (`{kind: "camera"}`, as in the text above) and
  answers `{status: "ok", value: "granted" | "denied" | "blocked" | "undetermined"}`.
- **D3.** `Config::requests_in_flight: Vec<String>` reaches the app through `host_link()`'s new
  `in_flight` field. Keys the restored model asks for are in flight from the start and not sent;
  keys it no longer asks for go out in the first frame's `cancel`, and are said.
- **D4.** The families are `capability::FAMILIES`; each kind's family (and secrecy) is one table,
  `capability::KINDS`, which std.ui reads through the pure builtin `request_kind` and
  `helix build --app` reads directly. `open_url` is in the `share` family (it hands something to
  another app); `settings.open_app` and `permission.status` need none. Grants: `camera = "on"`
  in `[capabilities]`, `HELIX_ALLOW_CAMERA=on` (one variable per family, as every other
  category) under `HELIX_CAP`, `Grants::none().camera()` (or `.devices()`) in a host; std.ui asks
  the builtin `request_granted(family)`. With no gate at all (`helix run` with neither
  `HELIX_CAP` nor `[capabilities]`) every family is granted, as every other category is. A
  refused request is answered in the same round, before the screen is drawn (as is a request
  whose arguments are too large); an app that asks again after each such answer is stopped
  after eight passes, and said. `helix effects` reports, per function, each kind it requests
  through a `ui.request` whose kind is a literal (`--json`: `requests: [{kind, via}]`), and `?`
  for one whose kind is computed, with each kind's family and purpose in `--json`.
  `helix build --app` grants the families of the literal kinds (a computed kind is listed as not
  followed, so it is refused when made), holds them to a declared `[capabilities]` ceiling, and
  writes only the declarations that exist: macOS App Sandbox entitlements and `Info.plist` usage
  strings for the camera, photos, location and contacts, and Flatpak's
  `--talk-name=org.freedesktop.Notifications` and `--system-talk-name=org.freedesktop.GeoClue2`.
  **Purposes** are the app's: `[capabilities.purpose]` in `helix.toml` (`camera = "To photograph
  a receipt"`), one sentence per granted family (a purpose for a family the table does not
  grant, or for no family, is refused). The usage strings are those sentences, never a generic
  one: `helix build --app` refuses an app that requests the camera, photos, location or
  contacts without its purpose. `helix effects --json` carries them for rust-mobile's
  `mobile package`, which writes `AndroidManifest.xml` and the iOS strings. **`helix check`**
  warns (a warning: the program runs) of a `ui.request` whose literal kind needs a family the
  declared ceiling does not grant, at its file and line, with the grant to add; it is silent
  with no ceiling and for a computed kind. **The authority, not std.ui, has the last word.**
  std.ui's check is Helix code in the app's own process, and an app can take the host's link
  itself (`host_link()` before `ui.app` would) and write frames of its own. So every frame bound
  for a host or a window passes `localnet::screen_requests` where it leaves (`Link::push`): a
  frame that carries `requests` is parsed, each added request must be `{key, kind, args}` with
  a key of 1 to 128 characters, a known kind whose family the authority in force grants, and
  arguments within the cap of D6, and the frame is then written again from what was parsed, so
  a repeated key or an escaped `\u0072equests` cannot show the host something other than what
  was checked. A frame that fails is never delivered, and the program's `send` raises. Frames
  with neither `requests` nor a `\u` escape in their text cannot carry a request and are
  delivered unparsed (two substring searches). `helix run`'s browser page is not a host: an
  app granted `net` can serve any page it likes, whose browser APIs the browser's own
  permissions govern, as for any web page.
- **D5.** Frames carry `requests: {add: [{key, kind, args}], cancel: [key]}` only when one list
  is not empty, on every frame of the round that made them (a subscriber's patch and a first
  frame alike); requests made while no renderer is subscribed wait for the first frame one is
  sent. A renderer applies `cancel` before `add`; a key added and cancelled before any frame
  carried it is in neither. **The version.** docs/frames.md's own rules make a new top-level
  field a compatible addition within a version (a consumer ignores a field it does not know),
  so the wire's `v` stays `1` and "1.1" is the revision the document names; that is what keeps
  every existing frame, and the published fixture, the same bytes. The checker's accepted set
  for version 1 gained the field (`Kind::Requests`) and was re-pinned, as the pin's rule allows
  for an added field. With several renderers subscribed each is sent the requests and the first
  answer counts (the rest are dropped and said); a native host has one.
- **D6.** Arguments are capped at 16,384 characters of JSON (answered `error` without being
  sent) and answers at 65,536 (the app gets an `error` instead). The one secret kind is
  `sign_in.browser`; no secure-storage kind exists yet, so it is also the kind the tests use. Its
  answer is recorded as `{status, redacted: <key>}`, and `helix replay … --fixtures
  answers.json` (`HELIX_REPLAY_FIXTURES`) replays it from a JSON object of key (or message) to
  result; without one the replay says which event lacks its value.
- **D7.** `ui.simulate(spec, events, {requests, grants, in_flight})` runs the same comparison
  the loop runs with a fake host: a fake answers by key or message, with a result or a function
  of the arguments, delivered as its own round before the next event; `events` may hold host
  answers (`{request, result}`); it answers `{model, screens, sent, cancelled, dropped, events,
  in_flight}`. `tests/corpus/host_requests.helix` pins D1–D4, D6 and the restart on the three
  engines; `tests/embed_requests.rs` drives the real restart through `helix::embed`.
- **D8.** The page script carries out a frame's requests as the frame arrives (before the
  animation frame that applies it), so a click's user activation still holds. It does `share`,
  `clipboard.read`, `clipboard.write`, `haptic` (`navigator.vibrate`), `open_url` (http, https,
  mailto and tel only; not in an app's own window, which opens no other), `notify.local`,
  `notify.cancel`, `location.current` (`navigator.geolocation`, `{high_accuracy, timeout_ms}` →
  `{latitude, longitude, accuracy}`; refused is `blocked` when the browser's permission is now
  `denied`, else `denied`; a timeout or no position is `error`) and `permission.status`; the rest
  are `unsupported`. Its answers go through the same event queue (same origin, the
  session's cookie). A cancelled request is never answered.
- **D9.** An app that has `requests` runs `serve_asking`, chosen once at start; an app
  without them runs `serve`, the loop it ran before, byte for byte (with `step`, `frame`,
  `handle` and `guard`), and reads event bodies for answers not at all: its one new instruction
  is the field read that decides it, per event. Measured interleaved with bench/embed
  (RESULTS.md 9.7): the stopwatch's events and the clock's tick take 0.1 to 2% fewer instructions
  than the base — the binary's layout, deterministic per build and the size RESULTS.md 9.6 found
  between identical programs — and its frames are the same bytes. An app with requests pays one
  keyed comparison per round that changed its model.
- **The message lint** (ADR 0072, `helix check --lint`) follows `requests` as it follows
  `view` and `subscriptions`: a `ui.request(msg, …)` sends `msg`, so a misspelt request is
  "sent, not handled" (with the arm it is close to), its result's arm is never "handled, not
  sent", and a request whose message is computed silences the second finding as a computed
  button's does (`tests/lint/messages_requests*.helix`).
