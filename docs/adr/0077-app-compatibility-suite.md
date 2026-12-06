# ADR 0077 — The app compatibility suite: one set of scenarios, the runtime and every renderer

- **Status:** Accepted — the format and the headless and web runners are implemented, with the
  six scenarios; each fix lands with the scenario that failed without it (D4). D5.1 is done,
  and D5.3's page half (the focused field kept in view). The Android runner is rust-mobile's
  (`spike/scenario.py`, run in its device workflow: there is no KVM where this was written).
  D5.3's report fields, D5.4's additions and D5.5 are planned
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude (Helix and rust-mobile sessions)
- **Related:**
  - [ADR 0055](0055-apps.md) D6: a focused control owns its value; the app confirms with `acks`.
  - [ADR 0063](0063-the-app-platform.md) D2 (the black box) and D5 (the UI is an API).
  - [ADR 0069](0069-an-embeddable-runtime.md): `helix::embed`, `App::send`, `App::resend`,
    `App::model`, `Config::restore`.
  - [ADR 0072](0072-the-message-lint.md): the static half of "a message no arm handles".
  - [docs/frames.md](../frames.md): the protocol every runner here reads.
  - rust-mobile: `crates/native` (the Android renderer), `spike/android-shell`, the `device` job.

## Context

Milestone 2 of the mobile track is "reliable app development". People building real apps with
Helix and rust-mobile hit invalid generated strings, layout problems, buttons that did nothing,
crashes, and **typing that lost focus**. Some of these were the Android renderer's or the
packaging's, not Helix's, but a person sees one product, and each repository's tests could only
see its own half:

- `ui.replay` and `helix replay` prove that `update` and `view` give the same screens on three
  engines. They never type, never focus, never lay out, never rotate.
- `tests/frames/check.rs` proves the frames are well formed and build the app's screen. It holds
  no notion of *which* node is which, so a frame that rebuilds the field being typed into passes.
- `mobile shot` and `tests/ui/gallery.cjs` drive Chromium, but fill a field in one call
  (`fill`), which is not typing.
- rust-mobile's `device` job taps through one app by label, and checks texts.

Frame parity cannot establish focus, keyboard behaviour or layout. They need interaction tests:
the same event sequences, typed and tapped as a person does, run against the runtime alone and
against each renderer, with assertions about what a person sees.

### What was found (2026-12-04), before anything here was built

Typed with Playwright, one key at a time, into a std.ui app (`tests/scenarios/apps/notes.helix`)
on Helix main `12132fe`:

1. **Keystrokes lost.** A field without an `id` or `key`, under an element shown only while
   something is true (`{if m.error != "" then <p>…</p>}`): the first key clears the error, the
   paragraph goes, and the runtime's diff, which compares unkeyed children **by position**,
   `replace`s every sibling after it — the field among them. The page script restores focus by
   `data-key` or `id`, and this field has neither: focus went to `<body>` and **all 137 typed
   characters were lost** (0 of 137 arrived). *Where:* Helix (the diff); the page script cannot
   recover a node it cannot name. *Fixed* by D5.1 (notes-1 passes headless and on the web).
2. **Focus blinks.** The same with std.ui's `ui.text_input`/`ui.textarea`, which carry an `id`:
   a hint appearing above them (`{if m.body != "" then <p>Unsaved</p>}`) replaced them, the page
   script found the new node by `id` and focused it again. The text arrived, but each such frame
   fired `focusout`/`focusin`: on a phone the soft keyboard closes and reopens, and an IME's
   composition (the word being typed) is cut. *Where:* Helix (the diff). *Fixed* by D5.1
   (notes-3).
3. **The native renderer cannot restore at all.** `crates/native` keys every Android view by its
   Blitz node id, and a `replace` makes new nodes: the `EditText` is destroyed and a new one made,
   with the keyboard and the caret gone, whatever the node's `key` or `id`. *Where:* rust-mobile
   (the renderer), made constant by 1-2. A hand-over by `key` or `id` is written on rust-mobile's
   branch, held until the emulator reproduces the loss (D4).
4. **The keyboard can hide the field.** With a field focused near the bottom, the viewport
   shrunk as a soft keyboard shrinks it (360×640 → 360×340): the field stayed below the visible
   area, before and after typing. A phone's browser scrolls it into view itself; the page script
   and the native renderer do not, and the app is never told the keyboard is there (the
   environment report has no keyboard inset). *Where:* the renderers; Helix (the environment).
   *Fixed* in the page script (D5.3; notes-2 passes on the web); the report's inset is planned.
5. **The component gallery is wider than a phone.** Every button of its first screen, pressed
   in Chromium at 412×915: its header's actions row (`.actions`, 564 px in a 364 px header)
   does not wrap, the page grows to 588 px, and the Actions menu sits past the right edge where
   a tap cannot reach it. *Where:* the example's layout (std.ui's toolbar does not wrap it).
   *Fixed*: the row wraps.
6. **The rm starter does not load on Helix main.** It uses `ui.request` and `ui.simulate` (host
   requests, ADR 0071), which main reverted after `34c9929`; rust-mobile pins `34c9929`.
   *Where:* the pin; rust-mobile repins when ADR 0087 step D gives keyed requests (see
   Consequences).

## Decision

### D1 — A scenario is data, one format for both repositories

A scenario is a JSON file, `*.scenario.json`: what a person does, and what must then be true.

```json
{
  "scenario": 1,
  "name": "type a paragraph without losing focus",
  "app": "apps/notes.helix",
  "device": {"width": 360, "height": 780, "text_scale": 1.0, "theme": "light"},
  "steps": [
    {"tap": {"name": "New note"}},
    {"tap": {"label": "Title"}},
    {"type": "The quick brown fox jumps over the lazy dog."},
    {"expect": {"focused": {"label": "Title"}, "value": "The quick brown fox jumps over the lazy dog.",
                "selection": [44, 44], "model": {"title": "The quick brown fox jumps over the lazy dog."}}}
  ]
}
```

- **`app`** is relative to the scenario file; a runner may be given another (rust-mobile runs its
  scenarios against the starter as `mobile new` makes it).
- **`device`**: `width` and `height` in CSS pixels (dp), `text_scale` (1.0 is the platform's
  default), `theme` (`light`/`dark`). Each is optional; a step `{"device": {...}}` changes them
  mid-scenario (rotation is `{"device": {"width": 780, "height": 360}}`, or `{"rotate": true}`).
- **Targets** name what a person sees, never a path: `{"name": "Save"}` (an accessible name: a
  button's text, `aria-label`), `{"label": "Title"}` (a field by its label: `<label for>` or
  `aria-label`), `{"role": "tab", "name": "Done"}`, `{"text": "Buy milk"}`, `{"key": "3"}`,
  `{"id": "draft"}`. A target matches exactly one thing or the step fails, naming the candidates.
- **Steps:** `tap`, `type` (one key at a time: `{"type": "...", "delay_ms": 0}`), `key` (`Enter`,
  `Backspace`, `Escape`), `select` (`{"select": [0, 5]}`, the focused field's selection), `back`
  (the system Back), `keyboard` (`{"keyboard": 300}`: a soft keyboard of that height opens; `0`
  closes it), `device`, `rotate`, `recreate` (the renderer is made again while the app runs:
  Android's activity recreation, a page reload), `restart` (the process ends and starts again
  from the kept model: `App::model` then `Config::restore`), `wait` (ms), `each` (below), and
  `expect`.
- **Assertions** (`expect`): `model` (a record whose every given field, at any depth, must equal
  the app's), `focused` (a target, or `null` for nothing), `value` (the focused field's text),
  `selection` (`[start, end]` in UTF-16 units, as both platforms count), `visible` (a target, or
  `"focused"`: its whole box inside the viewport less the keyboard), `shows` (a text on screen),
  `hides` (one not on screen), `theme`, `screen` (`"same"`: the screen as before the last
  `recreate` or `restart`), `changed` (whether the last press changed the model), and
  `diagnostics` (what went wrong since the last `expect`: a rebuilt focused field, an `update`
  or view that raised, a page error; and the runtime's notes, D5.5. `[]` means none; a text in
  the list allows a note containing it). A focused field rebuilt under the person fails every
  `expect`, whatever it asks.
- **`each`** exercises every control of a kind on the current screen: `{"each": {"role":
  "button"}, "then": [...steps], "reset": true}` taps each in turn (from the same state when
  `reset`), runs `then` after each, and fails naming the control. Disabled controls, and those
  under another layer, are not pressable and are not pressed. "Every button does something" is
  `then: [{"expect": {"diagnostics": [], "changed": true}}]`; a screen where pressing the selected
  option rightly changes nothing asks only for no diagnostics. `"results": {"Retry": {"shows":
  "Budget.csv uploaded"}}` is what one control in particular must leave, checked after it is
  pressed: a generic check cannot know that Retry should retry, and an action that sends another
  control's message, or loses its value, changes the model all the same.

A runner that cannot check an assertion says so and skips it (`skip: visible (headless)`); it
never passes it silently. The format is versioned by `"scenario": 1`; a runner refuses a version,
a step or an assertion it does not know, naming it.

### D2 — Three runners

| Runner | Where | What it is | What it can check |
|---|---|---|---|
| **headless** | Helix, `tests/scenarios.rs` | The app through `helix::embed`, with a mirror of the screen that gives every node an identity as a renderer does (a node keeps its identity through `attrs`, `text` and `move`; `replace` and `insert` make new ones) and plays the page script's part: it resolves targets, sends the events the page would send (with `seq`s, honouring `acks`), and holds the focused field's text and caret as the page does | model, focused (by identity: a rebuilt field is a lost focus), value, selection, shows/hides, theme, screen after `recreate` (`App::resend`) and `restart` (`App::model` + `Config::restore`), diagnostics. Not `visible` (no layout) |
| **web** | Helix, `tests/scenarios/web.cjs` (rust-mobile vendors it) | `helix run` in Chromium with Playwright (`require('playwright')`, already installed where it runs; no other browser) | everything, `visible` included; `keyboard` shrinks the viewport by the keyboard's height, as Android's `adjustResize` does; `text_scale` scales the root font size; `recreate` reloads the page; `restart` restarts `helix run` (the model is kept by `--watch`'s handover, D5.4); `back` does what rust-mobile's Android shell does to a page (Escape to the topmost thing that dismisses, else the top screen's back button), and is skipped on a page with neither |
| **android** | rust-mobile, `spike/scenario.py` | The packaged app on the emulator (adb, `uiautomator dump`, `input text`), in the `device` job. Keys it loses there ("Milk" typed as "Mi") are not the renderer's: each was injected while the app's window had no input focus (InputDispatcher: "Waiting because no window has focus") and never reached the app, and the renderer's log shows every key that was delivered received, sent and answered. Typing a character at a time with the focus waited for lost more; what takes the window's focus (the runner's own `uiautomator`/`dumpsys` on a two-core emulator, or the app's activity) is open, so the runner types a word at a time | focused, value, visible (bounds against the window less the IME, from `dumpsys`), shows/hides, `back` (the key), `recreate` ("don't keep activities", Home, relaunch), `restart` (`am kill` in the background, relaunch), `device` and `rotate` (`wm size`, font scale, night mode, rotation); `model` through a developer build's `dump-model` intent, which writes the live model to the app's files. Skipped: selection and theme (not in the accessibility dump), changed, diagnostics |

The headless runner is the reference: a scenario that fails there fails on every renderer, so
it runs in Helix's gate on every change; the web runner runs in Helix's CI and rust-mobile's
`ui` job; the Android runner in rust-mobile's `device` job (an emulator needs KVM, which the
development machines do not have).

### D3 — The suite: six scenarios, run on the rm starter and a std.ui app

1. **Type a paragraph** (137 characters, one key at a time, with and without a delay) into each
   kind of field — a text input, a textarea, a field under a conditional element — and keep
   focus, value and caret throughout.
2. **The keyboard opens and the active field stays visible**, near the bottom of a screen.
3. **Navigate away and back** (a pushed screen, a tab) without losing the draft or the screen.
4. **Recreate the renderer, and restart the process**, and come back to the same screen and
   model.
5. **Every button** on each screen does something, with no diagnostic.
6. **Narrow (320×568), large text (2.0), dark mode and rotation**: the field and the primary
   action stay visible and usable.

Helix runs them on `tests/scenarios/apps/notes.helix` (the std.ui pattern that lost keystrokes)
and on `examples/apps/gallery.helix`; rust-mobile on `templates/app/app.helix`.

### D4 — A failure is reproduced by a scenario before it is fixed

Each fix lands in its own commit with the scenario that failed without it, and each runtime fix
states its measured cost (`bench/embed/run.py startup` and `events`, callgrind, against main).

### D5 — What the runtime owes the renderers

1. **Stable identity across frames (done, this ADR).** When a parent's unkeyed children change
   in number, the diff matches them from both ends: the children that are the same thing from
   the front (both text, or elements with the same tag and `key`; form fields also with the same
   `id`, `name` and messages), then, at the first that is not, the run that is the same from the
   back; only the children between are diffed by position, inserted or removed. A conditional
   element that comes or goes is an `insert` or a `remove`, and the siblings after it are left
   alone — the field among them, with its focus, caret, IME composition and Android view.
   Children whose number is unchanged take today's positional diff exactly, so their frames are
   byte for byte what they were, and that path does nothing it did not do before. When the
   number changed, the front run is diffed as it is matched (the tag and key are compared once,
   as before), the back run is looked for once, nothing is allocated, and with nothing matching
   at the back the frames are again exactly the positional diff's. Keyed
   children (`data-key`, all unique) are matched by key as before. Nothing changes on the wire.
2. **Focus and selection preserved (renderers, using 1).** A renderer that must rebuild the focused
   node (its tag or key changed) moves focus, value and selection to the node with the same `key`
   or `id`, as the page script does; rust-mobile's renderer does the same for its `EditText`.
   The runtime does not carry focus in frames: focus is the person's, held by the renderer
   (ADR 0055 D6), and identity is what lets the renderer hold it.
3. **Insets and the keyboard (the page's half done).** The page script scrolls the focused
   field into view, as far as it takes, when the window or the visual viewport changes size
   (notes-2: a field under a 300 px keyboard). It does it in the environment report's handler,
   which already runs on a resize, and the script is no longer than before (start-up hashes it:
   its length is start-up time). Planned: the environment report gains `keyboard` (the soft
   keyboard's height in CSS px, `0` when closed) and `text_scale` (the platform's font scale), so
   an app can lay out around the keyboard and the suite can assert on large text; renderers keep
   the focused field visible when the keyboard opens (`visible: "focused"`). Additive fields of
   the report: no new protocol version.
4. **Lifecycle and restore (exists; planned additions).** `App::resend` and `Config::restore` are
   the runtime's half and the suite holds them to "the same screen" (`screen: "same"`). Planned:
   `ui.lifecycle(msg)` (foreground and background) beside `ui.environment(msg)`, and an initial
   environment in `Config`, so the restored first frame already has the device's theme.
5. **Event diagnostics (planned).** A runner, and `helix run` in development, hears when an event
   names a message no arm of `update` handles (the event fell into `_ => m`, read from ADR 0072's
   analysis of the arms, at no cost unless asked), when `update` raised (today only logged), and
   when an event arrived for a node no longer on screen. These are notes on `Stream::Err` and in
   the scenario's `diagnostics`; nothing in a release build.

## Measured

On the release layout (`bench/perf/profile.toml` from ADR 0079: fat LTO, one codegen unit),
against main `a1b2e7c`, five alternating rounds, medians of callgrind's instructions:

| | base | D5.1 (the diff) | D5.3 (the page script) |
|---|---:|---:|---:|
| events, gallery tab switch (3) | 30.92–31.07 M | −0.063 to −0.077% | −0.006 to +0.001% |
| events, stopwatch (4) | 405–467 k | −0.035 to +0.057% | −0.019 to −0.013% |
| start-up, stopwatch / gallery / clock | 143.0 / 415.7 / 138.0 M | +0.0055 / +0.0006 / +0.0028% | +0.0014 / −0.0035 / +0.0040% |
| frames | | identical | identical but for the script's hash |

Base's own rounds range over 0.02% on start-up (stopwatch: 143,000,900 to 143,034,021) and
0.1% on a stopwatch event (lap: 460,627 to 461,157), so what is not below base is within
that; callgrind's dumps say where each number moved. It changes no start-up function (the
view's code at start-up: +0, +0, −98). D5.3 moves no view or start-up function: the script is
the same length, so hashing it costs the same.

D5.1 first put an element's half of `diff_node` in a function of its own, so the front run
compared tags and keys once. On arm64 (ADR 0079's gate) that call, with ten arguments, cost
the stopwatch's lap and reset 51 and 89 instructions over main, every round. The diff now
has one function for an element, as main does: the front run asks `same` and calls
`diff_node`, a second comparison of a tag and key that costs less than the call. And
`diff_node` compares an element's attributes as a whole first: a name is never there twice
(`unique`), so the same pairs in the same order are no change, found in one pass before the
two searches that build `set` and `remove`. The operations are the same for every pair.
Against main `b06118b`, perf.yml (CI run 47633802003):

| | arm64 | x86-64 |
|---|---:|---:|
| events, gallery tab switch (3) | −1.81 to −1.91% | −1.67 to −1.69% |
| events, stopwatch (4) | −0.38 to −0.57% | −0.36 to −0.57% |
| idle, clock round | −0.23% | −0.22% |
| start-up, stop | −0.010 to +0.001% | −0.006 to +0.007% |

The layouts measured on arm64, lap / reset (main 434,438 / 377,802): `diff_el` with ten
arguments 434,489 / 377,891; inlined everywhere 434,922 / 378,324; with the two nodes as
arguments 434,458 / 377,859; never inlined the same; the front run by `same` without the
attribute pass 434,534 / 377,931. With the attribute pass, the `diff_el` layout measured
432,458 / 375,859 and the one kept 432,330 / 375,648. Start-up and stop move only inside their
own rounds (arm64 start-up's noise is 0.011%): the first frame is one `replace`, which does not
reach the code that changed.

## Consequences

- Both repositories test the product a person uses: an interaction that breaks in either half
  breaks a scenario, and the scenario names the half (headless passes and Android fails: the
  renderer).
- The headless runner joins Helix's gate. It costs one embedded app per scenario, run one at a
  time (one app per process, ADR 0069), a few seconds in all.
- The two-ended match changes the frames of apps whose conditional children come and go: fewer
  operations (an `insert` instead of a `replace` of every later sibling). The stopwatch fixture
  and every frame test are unchanged. Neither runtime fix may make a program slower or its
  start-up longer: every number is below base or inside base's own rounds, and Measured says
  where each moved. Every event is now below main on both architectures (Measured).
- rust-mobile stays on its current Helix pin, `34c9929`, which has host requests and lacks this
  ADR's runtime fixes. Main has no `ui.request` and `ui.simulate` until ADR 0087 step D gives
  keyed requests, and rust-mobile's `examples/device`, its `spike/device-check.sh` and
  `crates/native/tests/requests.rs` are its on-device coverage of host requests (share,
  clipboard, haptics, notifications and their permission): they keep it until then, and the
  repin happens when step D lands. No cherry-pick onto the pin: that forks the runtime. Until
  then rust-mobile runs the runners, which need nothing new from Helix (the starter's
  scenarios pass on the pin).
- "Every button" with `results` holds an app's controls to what each must do, not only to doing
  something: in rust-mobile it reproduced a toast action that lost its value (Undo got
  `missing`) and a Retry that sent Undo's message, both fixed there with the scenario that
  failed. A check that depended on the files of an earlier run is caught by `mobile test`
  replaying a second time in the same folder, since no scenario sees a test's own disk.

## Rejected

- **Carrying focus and selection in frames.** The runtime would echo state the renderer already
  holds, a round trip behind the person, and fight the keyboard; identity is enough.
- **Slots** (each child remembers where it was written in its parent, so `{if c then <X/>}` is
  one place whether it holds a node or none, React's rule). It is exact, but every node carries
  its slot from the view to the diff: on the bench profile it cost 0.2–0.6% of instructions per
  event and 0.06% of the gallery's start-up, for every app on every frame, to help the frames
  where a child comes or goes. The two-ended match gets the same frames for this suite's cases
  and costs nothing where the number of children is unchanged. Where it guesses (two `<p>`
  siblings, one removed, can align on the wrong one) it rewrites a paragraph's text, never a
  field: a field is only the same as an element with its tag, `key`, `id`, `name` and event
  names.
- **Requiring a `key` on every field.** It would fix 1 only where people remember, and say
  nothing to the person whose keystrokes vanished.
- **Pixel screenshots as the assertion.** They catch layout changes but not focus, and they break
  on every font hinting change; `visible` and `focused` say what matters, and screenshots stay
  what a person looks at (`mobile shot`).
