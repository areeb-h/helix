# ADR 0071 — Host requests: how an app reaches the device

- **Status:** Accepted (2026-12-03), not yet implemented on main (built at `a3a029a` on
  `claude/host-requests`, reverted for its start-up cost in `12132fe`). **Extended by
  [ADR 0087](0087-breaking-now.md) D (2026-12-05)**: keyed requests derived from the model
  become how an app performs every effect after it starts (files, network, background tasks,
  device kinds); answers arrive as the app's own variants carrying `Answer[T, F]`; it lands after
  std's front end is done at build time, which removes its start-up cost.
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
