# The frame protocol

What crosses between a Helix app's runtime and the thing that draws it: **frames down, events
up** ([ADR 0055](adr/0055-apps.md) D5/D6, [ADR 0069](adr/0069-an-embeddable-runtime.md) D1).
The runtime (`std/ui.helix`'s app loop, with `src/view.rs` computing the patches) decides what
the screen is; a renderer — the page script the runtime serves, or a native one — builds it,
patches it, and reports what the person did. This document is enough to write a renderer from;
`tests/frames/check.rs` is the same contract as a program, and every frame the stopwatch, the
component gallery and the file manager send in CI is checked against it on all three engines.

Version 1 is current, at revision 1.1: [host requests](#requests-11) (ADR 0071 D5) added the
`requests` field. A top-level field is a compatible addition (below), so its frames still carry
`"v": 1`, and a frame with no requests is the same bytes as before 1.1. The device's
environment at subscription and the lifecycle report (ADR 0075) changed no frame: they are what
a renderer sends up (the subscription's `env`, the report `{"environment": {"lifecycle": …}}`),
and a renderer that sends neither is served exactly as before, byte for byte.

## Compatibility

- **Within a version** a new **top-level field** may be added to frames. A consumer ignores
  top-level fields it does not know. So may a new [runtime hook](#runtime-hooks): a renderer
  that does not know it leaves it inert.
- **A new version** is any of: a new **kind of operation**; a new, changed or removed field of
  an operation; a change to the node wire; a top-level field or a runtime hook removed, or its
  type or meaning changed. The runtime then sends the new number in `v`.
- **A consumer that receives a version it does not support, or an operation kind it does not
  know, stops with an error naming it.** It never applies part of such a frame, and never shows
  a screen it only partly understood. (The page script: see [The page script](#the-page-script).)
- The accepted set of each version — field names, their types and when they appear, the
  operation kinds and their fields — is `VERSIONS` in `tests/frames/check.rs`, and a test pins
  its digest per version, so it cannot change without one of the two steps above.

## Transport

A Helix app is a loop over a listener and the connections it yields. Three requests make the
whole protocol; they arrive over TCP or over an in-process link, and the loop treats them alike.

| Request | Over TCP (`src/serve.rs`) | Over the in-process link (`src/localnet.rs`) |
|---|---|---|
| Load the page | `GET /` → `200`, `text/html` | `GET /` on the private `helix:` scheme (the window's page load), answered through the link's reply |
| Subscribe to frames | `GET /events` (optionally `?env=<an environment report's record, URL-encoded JSON>`, ADR 0075) → `200`, `text/event-stream`; each frame is one SSE event | the page posts `{"path": "/events"}`; each frame is a call to the page's `window.__hx_frame(text)` |
| Send an event | `POST /event` with the event as its body → `204` | the page posts `{"path": "/event", "body": "<the event, as JSON text>"}`; no reply |

**Over TCP** the app listens on `127.0.0.1` only, behind a session (ADR 0055, `std/ui.helix`
"The session"); a renderer must hold it like a browser does:

- The app prints `http://127.0.0.1:PORT/?token=T` once. `GET /?token=T` answers `303` with
  `Set-Cookie: helix_app_PORT=T; HttpOnly; SameSite=Strict; Path=/` and `Location: /`.
- Every request then carries that cookie, and a `Host` of `127.0.0.1:PORT`, `localhost:PORT` or
  `[::1]:PORT`. Otherwise: no or wrong cookie `403`, a foreign `Host` `421`.
- A `POST` that names another origin (`Origin` other than `http://<Host>`, or `Sec-Fetch-Site`
  other than `same-origin`) is `403`. A client that sends neither header is not refused for it.
- An unknown path is `404`. A `POST /event` body that is not a JSON object is `400`, and the app
  keeps running. `204` means the event was taken: it is applied, and the frame it causes is
  sent, in the same round of the loop.
- SSE framing: the response head is `HTTP/1.1 200 OK`, `Content-Type: text/event-stream`,
  `Cache-Control: no-cache`, `Connection: keep-alive`; then each frame is `data: <frame>\n\n`.
  A frame is JSON with no raw newline, so it is always one `data:` line. There are no `event:`,
  `id:` or `retry:` fields. A subscription that drops is simply opened again; its first frame
  is the whole screen.
- A slow reader gets every frame whole: what its socket cannot take yet waits in the runtime
  and is written as soon as the reader makes room, whether or not another frame follows. A
  subscriber still more than **4 MiB behind** on earlier frames when the next one is sent is
  dropped — its connection is closed — so a reader that stops reading costs the app at most
  that, plus the frame being written; it reconnects like any dropped subscription and is sent
  the whole screen. (One large frame to a reader that keeps up is never a reason.)

**Over the in-process link** (an app's own window, ADR 0063; an embedded runtime, ADR 0069 D3)
there is no port, no token and no cookie: nothing else can reach the link. Only `/events` and
`/event` are accepted from the page; any other message is dropped before the loop sees it. A
request record from the link carries `transport: "window"`, which no socket can set.

**In an embedded runtime** (`helix::embed`, [docs/embedding.md](embedding.md)) the host is the
link's only producer: its subscription is opened when the app starts, so the first frame the
host's `on_frame` receives is the whole screen and every later one a patch, exactly as on a
subscription over TCP; `App::send` posts an event's body as `/event` does. Its requests carry
`transport: "host"`, and it alone may ask `GET /__host/model` (the app's model as JSON, for
the host to keep) and `GET /__host/screen` (`App::resend`: the whole screen again, for a
renderer that lost its tree while the app ran — Android recreating the activity). The latter is
a new subscription that replaces the host's: in the round of the loop that takes it, the host is
sent one frame, the first frame a new subscriber gets for the screen as it then is, with that
round's `acks`, and no patch; the patches after it are against it. It is the first frame's
shape exactly, so nothing on the wire is new. Over TCP and in a window both paths are the `404`
of any unknown path. The frames are the same bytes as over SSE: `tests/embed.rs` holds the
embedded stopwatch to the published fixture below.

`/__dev/model` and `/__dev/adopt` exist only under `helix run --watch` (hot reload's handover
between two runs of the app). They are not part of the protocol.

## Version 1

### Frames (down)

A frame is a JSON object. Its fields, in the order a renderer should apply them:

| Field | Type | When | Meaning |
|---|---|---|---|
| `v` | integer | every frame | The protocol version: `1`. |
| `client` | string, 64 hex digits | first frame | The SHA-256 of the page script this runtime serves. A page script compares it with its own (`data-client` on the page) and reloads when they differ: it is a page from another runtime (a hot reload, a new binary). A native renderer may ignore it. |
| `css` | string | first frame; and whenever the design changes | The stylesheet, whole: it replaces the previous one (the page's `<style id="hx-style">`). |
| `util` | string | first frame; and whenever the view uses a utility class not seen before | The utility classes' stylesheet, whole: it replaces the previous one (`<style id="hx-util">`). Classes are only ever added, so a node that is leaving keeps its rules. |
| `css_hash`, `util_hash` | string, 64 hex digits | with `css` / with `util` | The SHA-256 of that sheet's text. A renderer that already holds a sheet with this hash (the page's `<style>` carries its `data-hash` from the page load) need not read it again: see [Stylesheets](#stylesheets). |
| `effects` | `"auto"`, `"full"` or `"light"` | with `css` | Whether glass materials blur: `full` and `light` are set on the document (`data-effects`); `auto` removes it and lets the renderer decide from the machine. |
| `title` | string | first frame | The document's title. |
| `acks` | list of strings, each ≤ 40 characters | when an event this round carried a `seq` | The `seq` of every event `update` took in the round that made this frame, in order — on every subscriber's frame of that round, a first frame included (see [Acknowledgements](#acknowledgements)). |
| `ops` | list of operations | every frame | The patch, applied in order (below). It may be empty: a frame can carry only `acks`, or only styles. |
| `requests` | `{add: [{key, kind, args}], cancel: [key]}` | when the app asks the host for something, or stops asking (1.1) | [Host requests](#requests-11): what to start and what to stop. Absent when there is nothing in either list. |
| `theme` | `"light"` or `"dark"` | every frame | The app's theme, set on the document as `data-theme` (`"light"` when the app has no `theme`). Never anything else: a `theme` function that returns another value, or raises, is refused by the runtime like a failing view (the round's events are undone, the error is logged, no frame is sent; at startup the app does not start). |

The **first frame** of a subscription is the whole screen: its `ops` is one `replace` of `[]`,
and it carries every field above; `acks` too when the round that made it took events with a
`seq`. A renderer starts its tree over from it. Only a first frame carries `client` (and
`title`), so a renderer that is starting over on a stream that goes on — an embedded host's
after `App::resend`, whose stream still holds patches of the screen it lost — drops every frame
until one that carries `client`.

After that, a frame is sent when a round of the loop changed the screen (the view's diff is not
empty), changed the design or the utility classes, or acknowledged an event. A round in which
nothing visible changed sends nothing, so a stopped app sends no frames at all. Several events
taken in one round produce one frame. Frames arrive in the order they were made.

### Stylesheets

A stylesheet is sent whole, with its hash: on every first frame, and on any frame after which it
has changed (`css` when the design changes, `util` when the view uses a new utility class). The
hash is for the renderer's work, not the wire's: re-reading a 70 KB sheet costs a browser a
style recalculation and a native renderer a parse (Stylo), and comparing 64 characters costs
nothing, so a renderer keeps the hash of the sheet it applied and skips any sheet with the same
one. The page script does (`data-hash` on its `<style>` elements).

The black box names the stylesheet a screen was drawn with the same way: a recorded screen's
`style` is the `css_hash` of the frame that showed it — one function (`sheet_hash` in
`std/ui.helix`) over the same text. The utilities' sheet has no counterpart in a recording: it
is a function of the classes in the tree, which the screen's `tree` hash already holds.

**A sheet is not skipped on the wire**, even on a reconnect to a renderer that has it. The
first frame is the one place a renderer is promised everything it needs; leaving its sheet out
because the subscriber said it already had one would make the page's styles depend on that
claim being true — a renderer that kept a hash but lost its sheet (restarted, its document
replaced, an extension that rewrote a `<style>`) would be left unstyled, and the runtime could
not tell. What it costs is one sheet per subscription — per page load or reconnect, never per
frame — over a local socket or an in-process call.

### Nodes

The tree a frame builds is the app's view. A node is written:

- **text**: a JSON string;
- **element**: `[tag, [[name, value], …], [child, …]]` — a tag, its attributes as name–value
  pairs of strings, and its children, each a node.

**An element's attribute names are unique**, compared without regard to case (as an HTML
document compares them), in every node and after every `attrs` operation. A renderer keeps one
value per name. (Where a view gives `class` or `style` both as a prop and in `attrs`, the
runtime joins them into one attribute, the prop's first; any other name given twice is an error
in the view.)

The renderer builds its tree **from this data**, never by parsing markup, so a path names
exactly one node (an HTML parser would put a `<tbody>` into a `<table>` the paths do not know).
Children of `svg` are in the SVG namespace, except below a `foreignObject`, whose children are
HTML again.

What a node never contains, so a renderer need not defend against it (`src/view.rs` refuses
or neutralises it before any frame is made):

- a tag that is not a letter followed by letters, digits and `-`, or one of `script`, `iframe`,
  `frame`, `frameset`, `object`, `embed`, `applet`, `base`, `meta`, `link`;
- an attribute name that is not a letter or `_` followed by letters, digits, `-`, `_`, `.`, `:`;
  one starting `on` (an inline handler); `srcdoc`;
- in `href`, `src`, `action`, `formaction`, `xlink:href`, `poster`, `cite`, `background` or
  `ping`, a `javascript:` or `vbscript:` URL, or a `data:` URL where following it navigates
  (such a URL arrives as `about:blank#blocked`).

Every attribute is data. A renderer never runs an attribute's value or a text as code.

### Operations

Each operation is an object whose `op` names its kind; it has exactly the fields listed, all
required.

A **path** is a list of child indices from the app's top node: `[]` is the top node itself,
`[2]` its third child, `[2, 0]` that child's first child. Indices count the children **as they
stand when the operation runs**: operations apply strictly in order, each to the tree the ones
before it left. A path always names an existing node.

| `op` | Fields | Effect |
|---|---|---|
| `replace` | `path`, `node` | The node at `path` becomes `node`. With `path: []` the whole tree is replaced (a subscription's first frame). |
| `text` | `path`, `text` | The text node at `path` now reads `text`. |
| `attrs` | `path`, `set`, `remove` | On the element at `path`: remove each attribute named in `remove` (a list of names), then set each `[name, value]` in `set`, replacing a value it had. Attributes are a set: their order carries no meaning. |
| `insert` | `path`, `at`, `node` | Insert `node` among the children of the element at `path`, before the child now at `at`; `at` equal to the number of children appends it. |
| `remove` | `path`, `at` | Remove the child at `at` of the element at `path`. |
| `move` | `path`, `from`, `to` | Among the children of the element at `path`, take out the child at `from`; then put it back before the child now at `to` in what remains (`to` equal to the number remaining appends it). The node is moved, not rebuilt: focus, scroll and running animations stay with it. |

How the runtime orders them (a renderer must not depend on it; it explains the indices): a
`replace` is sent where a node's tag or key changed, or a text became an element. Children that
all have unique keys (`data-key`) on both sides are matched by key — removals first, from the
last to the first, then moves and inserts from the first position to the last, then the kept
children diffed where they now stand. Other children are compared by position: the common ones
first, then inserts of the new ones at the end, then removals of the old ones from the last.

### Runtime hooks

Most attributes are the platform's own (`class`, `style`, `id`, `role`, `aria-*`, `type`,
`disabled`, …). The **runtime hooks** below carry the app's behaviour. They are public API: any
markup gets their behaviour, not only std.ui's components (which set them), and a renderer finds
nodes by them, never by a class name — classes are styling. Each is DATA the renderer reads,
never a handler. A hook is written as its prop — in markup `click="save"`, `drag="close"`,
`onscreen`, `roving`, `tree-select`, `tree-toggle`; in `ui.el` `{click: "save", onscreen: true}` —
and the dialog and carousel ones are set by `ui.dialog` and `ui.carousel` (or by `ui.el`'s raw
`attrs`). Every hook, and every attribute the page sets on itself (below), is RESERVED: a view's
`data:` prop (and markup's `data-…`, which is that prop) cannot set one, so a design system's
variant can never become behaviour.

They are versioned with the frames: the list is part of version 1's accepted set
(`hooks` in `tests/frames/check.rs`, pinned with it). Within a version a hook may be ADDED — a
renderer that does not know one leaves it inert, as a browser leaves an unknown attribute — and
what one does is never changed, nor one removed, without a new version.

| Attribute | On | The renderer… |
|---|---|---|
| `data-click` | any element | on a click (not on a `disabled` element), sends `{msg: <it>, value, mods}` |
| `data-value`, `data-value-type` | the same element | gives `value`: the attribute's text, or a number when `data-value-type="number"`, a Bool when `"bool"` (`"true"`); `null` without `data-value` |
| `data-dblclick`, `data-contextmenu` | any element | on a double click / a right click or the menu key, sends `{msg, value, mods}`; for a context menu `value` is `{value, x, y}` (the pointer, in CSS pixels) |
| `data-input`, `data-change` | a form control | on each input / on a committed change, sends `{msg, value, seq}`: `value` is the text, `true`/`false` for a checkbox, a number (or `null` when empty) for a range or number field |
| `data-submit` | a `form` | on submit, sends `{msg, value}` with `value` the form's fields as an object of name → text |
| `data-dismiss` | a dialog, menu, popover or sheet | when it is dismissed — Escape inside it, a press outside it, a `<dialog>`'s cancel — sends `{msg, value: null}` |
| `data-scroll` | a scroller | on scroll, sends `{msg, value}` with `value` the scroll top in whole pixels |
| `data-keydown`, `data-shortcuts` | a container | a key whose chord (`Ctrl+K`, `Alt+ArrowLeft`, `/`, `Enter`) is one of the space-separated `data-shortcuts`, pressed inside it (the nearest such container; with nothing focused, the first in the page), sends `{msg, value: <chord>}`. Not from outside an open modal into it, and inside a `role` tree, menu, tablist or radiogroup the arrows, Home, End and Enter are the widget's |
| `data-copy` | any element | on a click, puts the attribute's text on the clipboard |
| `data-drag`, `data-drag-axis`, `data-drag-commit`, `data-drag-handle` | a draggable node | follows the pointer (along `x`, `y`, `both`, or a direction such as `right`; only from its `data-drag-handle` part when it has one); let go far enough (`data-drag-commit`, px), sends `{msg, value, drag: {dx, dy, vx, vy}, seq}` |
| `data-reorder`, `data-reorder-group` | a list of keyed children | a child dragged (or moved with Alt+arrows) to a new place sends `{msg, value: {key, from, to}, seq}`; dragged into another list of the same group, `value` also has `from_list`, `to_list` (each list's `data-value`) |
| `data-drop` | a drop target | a reordered child let go over it sends `{msg, value, dropped: <its key>, seq}` |
| `data-resize` | a divider (`role="separator"`) | while dragged sends `{msg, value: <size in px>, done: false}`; let go, `done: true`; its arrow keys move it by 16 px (64 with Shift) |
| `data-enter`, `data-exit` | any element | a motion preset (`fade`, `rise`, `pop`, `grow`, `sheet`, `push`, `bounce`, `wiggle`, `pulse`, `symbol`) played as the node arrives / leaves; a node leaving stays in the document until it has gone, and paths skip it |
| `data-layout` | any element | animates the node from where it was to where a frame puts it |
| `data-share` | any element | two nodes with the same name, before and after a frame, are one thing moving: the new one morphs from the old one's place and size |
| `data-key` | any element | is the node's identity: what keeps focus, caret and scroll position when a frame replaces the node, and what a reorder names |
| `data-reveal` | any element | `"true"`: scrolled into view when it becomes the revealed node, and left alone while it stays so |
| `autofocus` | any element | a node that arrives with it (or holding it) takes the focus, and the focus goes back to where it was when the node is closed (to its opener, or the control whose `aria-controls` names it) |
| `data-onscreen` | a positioned node | `"true"`: moved left or up by what would fall off the window's edge (a menu placed where the pointer was) |
| `data-roving` | siblings | one tab stop among the siblings that carry it (a chart's bands): ← → Home End move the focus and the stop |
| `data-tree-select`, `data-tree-toggle` | in a `role="treeitem"` | the item's own row (its child with `data-tree-select`, clicked by Enter or Space), and what opens or closes it (the node with `data-tree-toggle` in that row, clicked by → on a closed item and ← on an open one; a leaf has none). ↑ ↓ Home End move between the items showing |
| `data-modal`, `data-open` | a `dialog` | shown modally (`showModal`) while `data-open` is `"true"`, closed (after a short fade) when not |
| `data-carousel` | a horizontal scroller | sends `{msg, value: <index of the page now showing>}` when it settles on another page |
| `data-scroll-target`, `data-scroll-index`, `data-scroll-step` | a button | scrolls the element with that id to its child at `data-scroll-index`, or by `data-scroll-step` widths; such buttons mark the current index (`aria-current`) and are disabled at the ends |

Two platform things are given behaviour too: a `role="dialog"` with `aria-modal="true"` that is
not a `<dialog>` keeps Tab inside it; and `role="menu"`, `"tablist"`, `"radiogroup"` get their
arrow keys. Form controls' `value`, `checked` and `selected` set the control's state, except
while the person is editing that control (see [Acknowledgements](#acknowledgements)).

**What the page sets on itself** for the stylesheet to read (never in a frame, never a hook):
on `<html>`, `data-theme`, `data-effects`, `data-perf` (`light` without GPU compositing),
`data-gesture` (while dragging), `data-version` (frames applied), `data-stopped`, and the
served `data-client` and `data-transport`; on nodes, the classes `hx-lifted`, `hx-dragged`,
`hx-reordering`, `hx-drop-over`, `hx-scrolling` and the layer `hx-ghosts`, and the custom
properties `--drag-x`, `--drag-y`, `--drag-p` on a dragged node's host.

### Events (up)

An event is a JSON object, `POST`ed as the body of `/event` (or sent over the link):

| Field | Type | Meaning |
|---|---|---|
| `msg` | string | The message: the value of the attribute that sent it (`data-click="save"` sends `"save"`). |
| `value` | any JSON | What the event carries (see [Runtime hooks](#runtime-hooks)); `null` when nothing. |
| `mods` | string | On clicks, double clicks and context menus: the modifier keys held, from `ctrl`, `alt`, `shift`, in that order, joined by `+` (`"ctrl+shift"`; Command counts as `ctrl`), or `""`. |
| `seq` | string, ≤ 40 characters | On field edits and gestures that let go: a name for this event, echoed in `acks`. |
| `done`, `drag`, `dropped` | as above | On resizes, drags and drops. |

**A request's answer** (1.1) is `{"request": <key>, "result": {"status": …, …}}`: the answer to
a request a frame's `requests.add` carried (see [Requests](#requests-11)). The runtime turns it
into `update`'s event `{msg, value: <result>, key}`.

**An environment report** is another body a renderer posts: `{"environment": {safe_area:
{top, right, bottom, left}, corner_radius, theme, reduced_motion, reduced_transparency, contrast,
pointer, width, height}}` — sizes in CSS pixels (`corner_radius` `null` where the renderer cannot
know it, as a browser cannot), `theme` `"light"`/`"dark"`, `contrast` `"more"`, `"less"`,
`"no-preference"` or `"custom"`, `pointer` `"coarse"`, `"fine"` or `"none"`. The page sends one
when it loads and again whenever it changes (continuous: only the latest waits). The
runtime keeps exactly these fields, each of its kind or `missing`, and when the model listens
(`ui.environment(msg)` among its subscriptions) gives `update` `{msg, value: <that record>}`
once per change. It carries no `seq` and is never `update`'s event as posted.

**The environment at subscription** (ADR 0075). A renderer that knows the environment when it
subscribes over TCP may send it there, so the subscription's first frame already follows it:
the query `env=` with the report's record as URL-encoded JSON (`GET
/events?env=%7B%22theme%22%3A%22dark%22…`). It is taken as a report is, in the round of the
loop that takes the subscription, before that round's frames are made; one that is not JSON is
ignored and the subscription stands. An embedded host gives it instead with
`Config::environment`, which `update` hears before the app's first view. Either way, the first
frame of an app whose `theme` follows the device is already in the device's theme. The page
script does not send it yet (ADR 0075, "The page"): a change to the page script changes the
`client` of every first frame.

**A lifecycle report** (ADR 0075) is an environment report whose record has `lifecycle`:
`{"environment": {"lifecycle": "foreground"}}` or the same with `"background"`: whether the app
is on the screen. It leaves the environment as it was. An embedded host sends it with
`Event::lifecycle`; the page script does not send it yet (ADR 0075, "The page"). The runtime
keeps the state, and when the model listens (`ui.lifecycle(msg)`) gives `update` `{msg, value:
"foreground" | "background"}` once per change. Any other value is refused (`400` over TCP) and
never reaches `update`. With several renderers, the latest report is the state.

`update` receives the whole object as its event: `{msg, value}` and whatever else it carried.
The runtime checks only that the body is a JSON object; `msg`, `value` and the rest are the
app's to read.

The page sends events **one request at a time, in order**. A continuous event (typing,
scrolling, dragging a divider) replaces the same message when it is the last one waiting, so
the app sees where the person is, not every step on the way; a discrete one is never dropped
or reordered.

### Acknowledgements

The renderer answers a person at once and the app confirms (ADR 0055 D6): a slider holds its own
value while dragged, a field shows what was typed, a dragged node follows the pointer. To know
when the app has decided, such an event carries a `seq`, and **the first frame computed after
`update` took the event lists that `seq` in `acks`** — even when nothing changed, as a frame with
no operations — for every subscriber: one whose subscription was served in that same round (a
page that reconnected, a second tab) has the `acks` on its first frame. A `seq` that is not a
string, or is longer than 40 characters, is not echoed.

The page script names its `seq`s `f<tab>:<n>` for field edits and `<tab>:<n>` for gestures,
where `<tab>` is random per page load and `n` counts up; one page's acknowledgements are then
never mistaken for another's. Until the newest edit of a focused field has been acknowledged, a
`value` the app sends for it answers an older keystroke, and the field keeps what the person
typed; after that, a value that differs from what the field sent is the app's answer (a search
cleared by Escape) and the field shows it. A released gesture's node springs from where it was
let go to where the frame that acknowledges it puts it.

## Requests (1.1)

An app reaches the device — the share sheet, the clipboard, a notification, the camera — through
REQUESTS ([ADR 0071](adr/0071-host-requests.md)). The app lists them as a function of its model
(`requests: (m) => [ui.request(msg, kind, args, key)]`); after each round that changed the model
the runtime compares the list with the last one, by key, and a frame says what changed:

```json
{"ops": [], "requests": {"add": [{"args": {"text": "hello"}, "key": "shared", "kind": "share"}], "cancel": []}, "theme": "light", "v": 1}
```

- **`add`**: requests to carry out, each once. `key` names it (1 to 128 characters), `kind` says
  what it is (below), `args` is an object of what it needs. A key is never sent again while it is
  in flight, nor while the app still lists it after it was answered.
- **`cancel`**: keys of requests the app no longer asks for. Stop what can be stopped (close the
  camera); do not answer it — an answer that arrives for it anyway is dropped by the runtime.
- A renderer applies `cancel` before `add`: a key can be cancelled and asked again in one frame.
- `requests` rides on every frame of the round that made it (each subscriber's patch, and a
  first frame sent in that round), and is absent when both lists are empty. Requests made while
  no renderer is subscribed wait for the first frame one is sent. A renderer that is sent a
  request answers it once; with several renderers subscribed (two browser tabs) each is sent it,
  the first answer counts and the others are dropped. A native host has one renderer.
- A frame that a renderer drops while it starts over (after `App::resend`, until a frame with
  `client`) may carry requests: a host keeps the requests it reads from every frame, applied or
  not.
- **A request is in flight until a renderer that took it answers.** The renderers that took one
  are the subscribers whose frame carried its `add`. When every one of them has gone (a page
  reloaded or closed) the runtime answers the app itself, `{status: "error", error: "the page
  that took this request closed before answering"}`, and never sends it again by itself (a
  notification must not fire twice): asking again is the app's decision. An embedding host's
  link is never counted gone: the host keeps its requests across its renderer's recreation and
  the process (D3).
- An answer that reaches `update` in a round whose view fails is undone with the round's other
  events, and given again at the start of the next round: `update` gets it exactly once.

**The answer** is an event the renderer posts (or the host sends, `Event::result`):
`{"request": <key>, "result": {"status": …}}`, at most **65,536 characters** of JSON; a larger
one, or one whose `status` is not one of these, reaches the app as `{status: "error", error}`:

| `status` | Meaning |
|---|---|
| `ok` | Done; `value` holds the result (each kind's, below). |
| `cancelled` | The person backed out (closed the share sheet, the camera). |
| `denied` | The platform refused permission this time; `rationale: true` when it advises explaining before asking again. |
| `blocked` | Permission is refused until the person changes it in the settings. |
| `refused` | The app is not granted the kind's family. The runtime answers this itself and never sends such a request; a renderer does not. |
| `unsupported` | This renderer cannot do this kind. **A renderer answers `unsupported` to a kind it does not know.** |
| `error` | It failed; `error` says why. |

The app's `update` gets `{msg, value: <result>, key}`, `msg` being the request's message. A
result whose key is not in flight (never asked, cancelled, answered already) is dropped and said
on the app's error stream.

**What the runtime answers itself, and never sends.** A request whose kind's device family the
app is not granted (ADR 0071 D4: `[capabilities]`, `HELIX_ALLOW_<FAMILY>`, `Grants` in a host) is
answered `refused`; one whose `args` are over **16,384 characters** of JSON is answered `error`.
Those answers are events like the renderer's, in the same round. The runtime holds every frame
to the same rules where it leaves for a host or a window, whatever wrote it: a frame whose
`requests` name a kind the app is not granted, an unknown kind, a key of more than 128
characters, arguments over the cap, or a field a request does not have is never delivered. A
renderer may therefore trust that every request it is sent is one the app is granted; it still
asks the platform's own permission.

**Secret results.** The result of a secret kind (`sign_in.browser`) is recorded in a session as
`{status, redacted: <key>}`, without its value; `helix replay … --fixtures answers.json` replays
it from a JSON object of key (or message) to result.

### The kinds

A photo, a recording or a file comes back as a path in the app's own storage, never as bytes.
Every field of `args` is optional unless said; a renderer ignores one it does not know.

| Kind | Family | `args` | `value` when `ok` |
|---|---|---|---|
| `share` | share | `title`, `text`, `url` (strings) | none |
| `clipboard.read` | clipboard | none | `{text}` |
| `clipboard.write` | clipboard | `text` (required) | none |
| `haptic` | haptics | `style`: `"light"`, `"medium"`, `"heavy"`; or `ms` | none |
| `open_url` | share | `url` (required): an `http`, `https`, `mailto` or `tel` link | none |
| `notify.local` | notifications | `title` (required), `body`, `tag` (a later one with the same tag replaces it) | none |
| `notify.cancel` | notifications | `tag` (required) | none |
| `settings.open_app` | none | none | none: the app's page in the system settings was opened |
| `permission.status` | none | `kind` (required): a family, `"camera"` | `"granted"`, `"denied"`, `"blocked"` or `"undetermined"`, without prompting |
| `camera.take` | camera | `quality` (0 to 1) | `{path}` |
| `photos.pick` | photos | `multiple` (Bool) | `{paths}` |
| `location.current` | location | `high_accuracy` (Bool), `timeout_ms` (default 30,000) | `{latitude, longitude, accuracy}` (degrees, degrees, metres); a timeout is `error` |
| `biometric.verify` | biometric | `reason` (required): what the person is asked to confirm | none |
| `sign_in.browser` | sign_in | `url` (required): the authorization URL; `redirect`: the URL to come back on | `{url}`: the URL it came back on (code and state in its query). **Secret.** |
| `push.token` | notifications | none | `{token}` |

The first nine are ADR 0071's first kinds; `location.current` is settled too, and the other
five are reserved with their families, their arguments and results settled when a shell
implements them. The page script (below) does `share`, `clipboard.read`, `clipboard.write`,
`haptic` (where `navigator.vibrate` exists), `open_url` (not in an app's own window),
`notify.local`, `notify.cancel`, `location.current` (`navigator.geolocation`: refused is
`blocked` when the browser now refuses without asking, else `denied`; a timeout or no position
is `error`) and `permission.status` (`notifications`, `camera`, `location`, `clipboard`; `share`
and `haptics` are `granted`), and answers every other kind `unsupported`.

## The page script

`CLIENT` in `std/ui.helix` is the renderer every browser and window runs. It reads version 1
(`FRAME_V`) and the six operations above (`OPS`). Frames are applied on the next animation
frame, all that arrived since the last one in order. Before applying a frame it checks it:

- a frame whose `client` is not the page's own is from another runtime — the page is stale —
  and the page reloads (checked first, so a page older than its runtime reloads whatever
  version the runtime now speaks);
- a frame's `requests` are carried out as the frame ARRIVES, before it waits for an animation
  frame, so a request that a click caused keeps that click's user activation (which a browser
  asks of the share sheet, the clipboard and a notification's permission prompt);
- a frame whose `v` the page does not read, whose operations include a kind it does not know,
  or whose `theme` is not `"light"` or `"dark"`, is a bug: nothing of it is applied, the error is logged to the console naming the version or
  the operation, `data-stopped` on the document says it, the page becomes inert, its
  subscription is closed and it sends no more events. It does not reload: the runtime that
  served it sent the frame, so a reload would only fetch the same page again.

## Conformance

`tests/frames/check.rs` holds the accepted set and a checker: it applies a stream's frames to a
mirror tree in order, from the first, so a path that names no node, an index past the end, an
unknown field or operation, a node of the wrong shape or one a view may never hold fails with
the frame and the operation named. `tests/cli.rs` drives the stopwatch, the component gallery
and the file manager over their real wire, with the events their page sends, on all three
engines; checks every frame; requires the tree the frames built to be the app's screen after
every event (a new subscriber's whole tree); and requires the three engines' streams to be
byte-identical.

**The published fixture.** `tests/frames/stopwatch.frames.jsonl` is the stopwatch session's
frames, one per line — what a native renderer's tests read, so both sides test against the same
bytes. The test fails when the stopwatch's frames change; after an intended change rewrite it
with `UPDATE_FRAMES=1 cargo test stopwatch_frames`, and the diff shows what changed.
