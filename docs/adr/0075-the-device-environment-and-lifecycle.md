# ADR 0075 — The device: an environment before the first frame, and the lifecycle

- **Status:** Proposed — built for embedding hosts on `claude/environment` (2026-12-04:
  `Config::environment`, `Environment`, `Event::environment`, `Event::lifecycle` and
  `Lifecycle` in `helix::embed`; `ui.lifecycle` in std.ui; the lifecycle report and the
  subscription's `env` in the loop; `ui.simulate`, `helix check --lint`), and held: an app that
  uses neither starts 1.6–3.1% slower (bench/embed/RESULTS.md 9.8), against the rule that what
  an app does not use costs it nothing measurable. The page script's part is held back too (see
  "The page"). See "As implemented".
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude (Helix and rust-mobile sessions)
- **Related:**
  - [ADR 0069](0069-an-embeddable-runtime.md): the embedded runtime, `Config`, the kept model
    (`App::model`, `Config::restore`), "Lifecycle".
  - [ADR 0071](0071-host-requests.md): the most recent std.ui input designed the same way.
  - [ADR 0072](0072-the-message-lint.md): what the message lint counts as sent.
  - [docs/frames.md](../frames.md) "Events (up)", [docs/embedding.md](../embedding.md).
  - Commit `1289426`: a change of theme alone reaches the page.

## Context

An app whose look follows the device lists `ui.environment("env")` and returns the device's
theme from `theme:`. The environment reaches it as an event: the page measures it and posts
it; a native host sends `{"environment": …}` through `App::send`. Both happen **after** the
first frame. So the Android calculator, whose `init` says light, draws its first frame light on
a dark phone, then receives the report and redraws dark: a flash of the wrong theme on every
launch. Since `1289426` the second frame at least arrives; the first is still wrong.

And an app cannot learn that it is no longer on the screen. A stopwatch's `ui.every(50,
"tick")` runs in the background until the OS freezes the process, and the only way a host had
to stop it was to stop the app and restore it (embedding.md, "Not supported yet").

## Decision

**D1. `Config::environment`: the device's environment at start.** `helix::embed::Config` gains
`environment: Option<Environment>`. `Environment::from_json(text)` takes exactly the record an
environment report carries today — `safe_area {top, right, bottom, left}`, `corner_radius`,
`theme`, `reduced_motion`, `reduced_transparency`, `contrast`, `pointer`, `width`, `height` —
and refuses only what is not a JSON object; the runtime keeps those nine fields, each of its
kind, as it keeps a report's (`environment_record`). No field is added: the locale and the text
scale are not in std.ui's environment, and no component reads them yet; each is its own
decision when one does. Lengths are density-independent pixels (CSS px, Android's dp, iOS's
points).

The runtime applies it **before the app's first view**: in `ui.app`, after the kept model is
restored and before the requests and the first view are computed, `update` hears `{msg, value:
<the record>}` if the model listens (`ui.environment(msg)`), by the same rule as every report
(once per message and record). The first frame is drawn from the model that heard it — the
same bytes as an app whose `init` was already dark — and no second frame follows. A later
report of the same record changes nothing; a change is an ordinary report
(`Event::environment(&env)` or `{"environment": …}` as before). An app that does not listen
is not touched: `update` does not run, and its first frame is the same bytes with or without
it.

**D2. `ui.lifecycle(msg)`: foreground and background.** A subscription like
`ui.environment`: it gives `update` `{msg, value: "foreground" | "background"}` once when the
model starts listing it (if a state has been reported) and once per change, never twice for the
same state on the same message. Two states, because the decision an app makes is one: am I on
the screen. **"background"** is not shown at all (Android after `onStop`, iOS's scene in the
background); **"foreground"** is on the screen, focused or not (Android between `onStart` and
`onStop` — a paused activity in multi-window is still visible; iOS active or inactive). Until a
state is reported the app is told nothing and is taken to be shown.

The host reports it with **`Event::lifecycle(Lifecycle::Foreground | Lifecycle::Background)`**,
the event body `{"environment": {"lifecycle": "foreground"}}`: a report like the environment's
(an environment report whose record has `lifecycle` is the lifecycle's, and leaves the
environment as it was). Any other value is refused (`400` over TCP, said on the app's error
stream) and never reaches `update`. It rides on the environment's key so that the loop reads no
more of an ordinary event than it did: a body of its own (`{"lifecycle": …}`) costs every event
one more field read, measured at +0.4% per stopwatch event.

**D3. The runtime pauses nothing by itself.** An app's timers are a function of its model, so
it stops its own:

```helix
fn update(m, e) = match e.msg {
  "life" => {...m, shown: e.value == "foreground"},
  …
}
subscriptions: (m) => (if m.running and m.shown then [ui.every(50, "tick")] else []).concat([ui.lifecycle("life")])
```

A stopwatch keeps time from the clock (the tick carries `now()`), so it is right when it comes
back. Pausing every timer in the background would be wrong for an app that must keep one (a
countdown that posts a notification), and would make the loop's timing depend on state the
model does not hold, which a replay could not reproduce.

**D4. Replay.** Both are ordinary events: what `update` heard is recorded as `{msg, value}`,
and a replay feeds it back. The environment given at start is recorded as the first event after
`start` (whose `init` is the restored model, as before), so the replay hears it before the first
screen it compares, as the app did.

**D5. The kept model.** A host reports `Background` and then calls `App::model`: events are
handled in order, so the model kept is the one that heard it. A process restored from it
(`Config::restore`) starts with no lifecycle state; the host reports `Foreground` when its
screen shows, as at every start, and the app, whose kept model may say it is hidden, hears it
(nothing was given to this process yet). `Config::environment` is applied over the restored
model, so a restored app on a phone that turned dark while it was gone starts dark.

**D6. The wire.** Frames do not change: an app that uses neither feature, and every app whose
renderer sends neither report, is sent the same bytes as before (`tests/frames/*.jsonl`
unchanged). What is new goes up: the report `{"environment": {"lifecycle": …}}`, and an optional query on
the subscription, `GET /events?env=<URL-encoded record>`, for a renderer that subscribes over
TCP knowing its environment (taken as a report, in the round that takes the subscription,
before its first frame; not JSON, ignored). The protocol's version and revision stay; the
frame checker's accepted set is unchanged.

**D7. Authority.** Nothing is granted. The environment and the lifecycle are inputs the app
asks for by listing them; neither carries a capability, and what reaches `update` is the nine
fields of D1 or one of the two words of D2, so a host or page cannot hand an app anything else
through them.

**D8. The page.** A browser knows `prefers-color-scheme` before it subscribes, and
`document.visibilitychange` maps onto D2 (a hidden tab or minimised window is "background").
The page script could send its environment with its subscription (D6) and its lifecycle on
`visibilitychange`, and the desktop window would get both through the same script (WebKitGTK
reports a minimised window's page as hidden). **This change does not alter the page script.**
Any edit to it changes `client` — the SHA-256 of the script, carried by every first frame —
for every app, including those that use neither feature, and that would break "an app that
uses neither sends byte-identical frames" (the published fixture's first line would differ in
that one field). The receiving side is in place and tested over TCP; the script's part (about
30 lines: measure before `connect`, `EventSource('/events?' + env)`, the window's subscription
carrying a `query`, a `visibilitychange` listener) waits for the owner's decision between:

1. accept the new `client` hash as what any page-script change costs (ADR 0071 changed it
   too), and land the script with its browser test;
2. load the script's new part only for an app whose spec lists `subscriptions` (decided once
   per page load), so other apps keep today's script and hash;
3. leave the browser and the window without it: there the environment arrives just after the
   first frame (today's behaviour) and an app is always "foreground".

Even with the script, the page as first loaded (`GET /`, drawn before any script runs) shows the
app's own theme until the first frame is applied; only the embedded host, which knows the
environment before the app starts, has no such moment.

## Consequences

- The calculator's first frame is dark on a dark phone, with no second frame.
- An app can stop its timers in the background and keep its model there, without its host
  stopping and restoring it.
- Two more inputs for an app to list; most apps list neither and pay nothing (measured, below).
- The web and the window keep today's behaviour until D8 is decided.

## Alternatives considered

- **The environment as part of the model** (the runtime writes `m.env`): rejected; the model
  is the app's, and an app that does not want it would carry it and its replays would depend on
  it.
- **The environment on the first frame's request** (the host's subscription carrying it, as a
  page's would): it works, but runs `update` and the view a second time in the first round; a
  value known before the app starts is cheaper applied before its first view.
- **Pausing timers in the background** in the loop: rejected, D3.
- **More states** (`paused`, `inactive`, `stopped`): rejected until an app needs one; a new
  word is an addition the app's `match` can ignore.
- **A body of its own for the lifecycle** (`{"lifecycle": "background"}`): clearer on the wire,
  but every event would be read for it (D2).

## As implemented

- **D1.** `src/embed.rs`: `Environment { json }` with `from_json` and `as_json`;
  `Config::environment` (default `None`); `Event::environment(&Environment)`. The text reaches
  the program through `host_link()`'s new `environment` field (`src/localnet.rs`, `Host`). In
  `std/ui.helix`, `ui.app` calls `hosted_env` after `restored` and before `begin_asking`, which
  runs the common rule `inputs_given` with `step` (so it is taped), and puts the record and
  what was given into the loop's `rt`. `tests/embed.rs`
  `the_first_frame_follows_the_environment_the_host_gave_at_start`: an app whose init is dark,
  started with a light environment, sends one frame, light, byte-identical to the first frame of
  the same app with a light init; nothing follows within 500 ms; the same environment sent again
  sends nothing; the stopwatch's first frame is the same bytes with and without an environment;
  the session replays on three engines.
- **D2.** `ui.lifecycle(msg)` returns `{lifecycle: msg}` and raises for a message that is not a
  string. `Lifecycle { Foreground, Background }` and `Event::lifecycle(state)`. In the loop, the
  environment's branch of `route` reads the report (`device_report`): a record with `lifecycle`
  is the lifecycle's, and anything but the two words is refused (`400`, and said). What was
  reported is kept in the runtime's `device` record (`env`, `life`, and what was given of each),
  which is `missing` until something is reported, so `environment_due` is one field read for an
  app nobody reports to (it was a little more before: it read the environment and looked for
  its message). The rule for both inputs is one function, `inputs_given(spec, model, dev, upd)`:
  one call of `subscriptions` finds both messages (`listens`), the lifecycle's looked for only
  when a state is held; the environment is given first, and what the model listens for is read
  again only if hearing it changed what there is to give. `tests/embed.rs`
  `a_lifecycle_report_reaches_update_and_an_app_that_does_not_listen_sends_no_frame`: a stopwatch
  that lists its tick only while shown stops ticking in the background and ticks again in the
  foreground; the model read after `Background` has heard it; the same state twice is one
  event; `paused` is refused and said; the stopwatch (which does not listen) sends no frame for
  it.
- **D4.** `a_session_with_lifecycle_events_replays` (embed) and
  `a_subscription_carries_the_environment_and_the_lifecycle_is_an_input` (TCP, `tests/cli.rs`)
  replay with `helix replay --engines`.
- **D6.** `GET /events` reads its query (`subscribed`) only when there is one; the host's own
  subscription has none. `a_subscription_carries_the_environment_and_the_lifecycle_is_an_input`:
  a subscription with `?env=` (light) is sent a light first frame while the app's own theme is
  dark, the subscription already open is sent the change, a query that is not JSON or not `env`
  changes nothing, a lifecycle report is heard once per change and `asleep` is `400`.
  `tests/frames/stopwatch.frames.jsonl` is unchanged and the stopwatch's frames match it.
- **`ui.simulate`** runs the same rule: `fakes.environment` is `Config::environment` (heard
  before the first screen), and `events` may hold `{environment: …}` reports, the
  lifecycle's among them. `tests/corpus/device_inputs.helix` pins D1–D3 on the three engines.
- **The message lint** counts `ui.lifecycle(msg)` as sending `msg`, as it counts `ui.every` and
  `ui.environment` (`src/msglint.rs`; `tests/lint/messages_lifecycle.helix`).
- **`helix doc lifecycle`**, and `environment`'s entry says how the first frame gets it.
- **D8** as decided above: the page script, `localnet::from_page` and
  `tests/frames/stopwatch.frames.jsonl` are unchanged.
- **Cost** (bench/embed/RESULTS.md 9.8). For an app that uses neither: frames byte-identical;
  per event within +0.25% (fewer instructions interpreted; the rest is the heap's and the
  binary's layout); **start-up +3.1% (stopwatch) and +1.6% (gallery)**, which is the type
  checker, folder and compiler going over the new std.ui code at every start. That does not
  meet "costs nothing measurable" (±0.1%); see RESULTS.md 9.8 for what would.
