# Worked example: a server's requests and responses

In the syntax of [ADR 0080](../adr/0080-declared-types.md), [0081](../adr/0081-exhaustive-match.md),
[0085](../adr/0085-checked-failures.md) and [0087](../adr/0087-breaking-now.md), not built yet, so not run. A notes API for the loop in `examples/api/event_server.helix`: the raw request is read
once into a `Request` (a body through `decode`), `answer` decides every `Request`, and `reply`
gives every `Response` its status. Below it, a client of the API and a webhook from another
service whose events are told apart by a `type` field, not `msg`: the same facility, with a
different discriminant.

```helix

## A small notes API (ADR 0080-0087, syntax not yet built). A raw HTTP request is read once into a
## Request; every Request gets an answer; every answer has a status. Run with event_server's loop.

type Note = {id: Int, text: String, pinned: Bool = false}
type Store = {notes: Array[Note], next: Int}

## What a client can ask, after the HTTP request has been read. A request that cannot be read is
## a Request too, so it is answered like the rest.
type Request = List | Get(Int) | Create(text: String, pinned: Bool) | Pin(id: Int, pinned: Bool)
             | Delete(Int) | Malformed(String) | NoRoute(method: String, path: String)

type Response = Notes(Array[Note]) | One(Note) | Created(Note) | Deleted | NotFound(Int)
              | Invalid(String) | NoSuchRoute(String)

## The bodies a client sends, checked once with `decode`.
type NewNote = {text: String, pinned: Bool = false}
type Change = {pinned: Bool}

## What the server's `listen` hands over: more fields than these, so the record is open.
type Http = {method: String, path: String, body: String, ..}
type Reply = {status: Int, text: String}

fn parse(req: Http) -> Request = do {
  parts = req.path.split("/").filter((p) => p != "")
  id = if parts.count() == 2 then (to_int(parts[1]) catch { Invalid(..) => missing }) else missing
  match (req.method, parts.first() ?? "", id) {
    ("GET", "notes", missing) => List,
    ("GET", "notes", n) => Get(n),
    ("POST", "notes", missing) => create(req.body),
    ("PATCH", "notes", n) => change(n, req.body),
    ("DELETE", "notes", n) => Delete(n),
    (method, _, _) => NoRoute(method: method, path: req.path),
  }
}

## A body that does not fit is a failure, Invalid, listing every problem; it becomes a Request too.
fn create(body: String) -> Request = do {
  v: NewNote = decode(body.parse_json())
  if v.text.trim() == "" then Malformed("text is empty") else Create(text: v.text.trim(), pinned: v.pinned)
} catch { Invalid(problems: ps) => Malformed(ps.map((p) => p.message).join("; ")) }

fn change(id: Int, body: String) -> Request = do {
  c: Change = decode(body.parse_json())
  Pin(id: id, pinned: c.pinned)
} catch { Invalid(problems: ps) => Malformed(ps.map((p) => p.message).join("; ")) }

fn find(s: Store, id: Int) -> Note? = s.notes.filter((n) => n.id == id).first()

fn answer(s: Store, r: Request) -> (Store, Response) = match r {
  List => (s, Notes(s.notes)),
  Get(id) => (s, match find(s, id) { missing => NotFound(id), n => One(n) }),
  Create(text: t, pinned: p) => do {
    note = Note(id: s.next, text: t, pinned: p)
    ({notes: s.notes.concat([note]), next: s.next + 1}, Created(note))
  },
  Pin(id: id, pinned: p) => match find(s, id) {
    missing => (s, NotFound(id)),
    n => do {
      pinned = {...n, pinned: p}
      ({...s, notes: s.notes.map((x) => if x.id == id then pinned else x)}, One(pinned))
    },
  },
  Delete(id) => match find(s, id) {
    missing => (s, NotFound(id)),
    _ => ({...s, notes: s.notes.filter((x) => x.id != id)}, Deleted),
  },
  Malformed(why) => (s, Invalid(why)),
  NoRoute(method: m, path: p) => (s, NoSuchRoute("{m} {p}")),
}

fn reply(r: Response) -> Reply = match r {
  Notes(ns) => {status: 200, text: ns.to_json()},
  One(n) => {status: 200, text: n.to_json()},
  Created(n) => {status: 201, text: n.to_json()},
  Deleted => {status: 204, text: ""},
  NotFound(id) => {status: 404, text: {error: "no note {id}"}.to_json()},
  Invalid(why) => {status: 422, text: {error: why}.to_json()},
  NoSuchRoute(what) => {status: 404, text: {error: "no route for {what}"}.to_json()},
}

fn handle(s: Store, req: Http) -> (Store, Reply) = do {
  (next, response) = answer(s, parse(req))
  (next, reply(response))
}

# --- The other side: a client, and someone else's webhook ---------------------------------------

## A client of this API reads the body into the declared type, once. It reaches the network only
## through the Net it is given (ADR 0087 E), and passes on what can fail (`?`, ADR 0085).
fn notes(net: Net, base: String) -> Array[Note] = decode(net.get("{base}/notes")?.body.parse_json()?)?

## Another service's events, with its own discriminant (`type`, not `msg`): a union of records.
type Hook = {type: "push", ref: String, commits: Int}
          | {type: "ping", zen: String}
          | {type: "release", tag: String, draft: Bool = false}

fn describe(h: Hook) -> String = match h.type {
  "push" => "{h.commits} commits to {h.ref}",               # h is narrowed: it has `commits`
  "ping" => "ping: {h.zen}",
  "release" => if h.draft then "draft release {h.tag}" else "release {h.tag}",
}

fn on_hook(body: String) -> String = do {
  h: Hook = decode(body.parse_json())
  describe(h)
} catch { Invalid(problems: ps) => "ignored: {ps[0].message}" }
```

What the declarations buy:

- `Request` and `Response` are separate unions, so a handler cannot answer with a request or
  parse into a response, and `reply` is the one place statuses are decided, checked for every
  response.
- A body is checked once, where it arrives (`decode` into `NewNote`), with the default for
  `pinned` filled. Past `parse`, nothing re-checks a field: `answer` reads `t` as a `String`.
- A body that does not fit is a failure (`Invalid`, ADR 0085), not an error: `create` and
  `change` must `catch` it, and the checker would refuse them if they did not, because neither
  declares a failure. Past the `decode`, `v` is a `NewNote`. (`try` is only for containing bugs,
  ADR 0087 F.)
- The webhook's `Hook` is a union of records with the discriminant `type`: matching on `h.type`
  narrows `h` (ADR 0081 §4), so `h.commits` is readable only in the `"push"` arm.

## The mistakes it catches

### A response with no status: the `Deleted` arm of `reply` deleted (line 75)

```text
error: this `match` does not handle every Response: `Deleted` has no arm
  --> server.helix:71:34
   |
71 | fn reply(r: Response) -> Reply = match r {
   |                                  ^^^^^^^
help: add `Deleted => …`, or `_ => …` if ignoring the rest is what you mean
```

### An id left as text: `Get(parts[1])` (line 28)

```text
error: `Get` carries an Int, but this is a String
  --> server.helix:28:32
   |
28 |     ("GET", "notes", n) => Get(parts[1]),
   |                                ^^^^^^^^
help: `Get(Int)` is declared at line 9 — pass an Int here (`n` is the id already read as one)
```

### Answering while parsing: `NotFound(n)` in `parse` (line 28)

```text
error: `parse` returns a Request, but `NotFound` is a Response
  --> server.helix:28:28
   |
28 |     ("GET", "notes", n) => NotFound(n),
   |                            ^^^^^^^^^^^
help: `parse` only reads the request; whether note `n` exists is `answer`'s to decide
```

### A note without its default: `note: Note = {id: s.next, text: t}` (line 53)

```text
error: this Note has no `pinned`
  --> server.helix:53:18
   |
53 |     note: Note = {id: s.next, text: t}
   |                  ^^^^^^^^^^^^^^^^^^^^^
help: add `pinned: false`, or build it with `Note(id: s.next, text: t)`, which fills the default
```

### A misspelt event type in someone else's webhook: `"psuh"` (line 98)

```text
error: `"psuh"` is not a `type` of Hook
  --> server.helix:98:3
   |
98 |   "psuh" => "{h.commits} commits to {h.ref}",               # h is narrowed: it has `commits`
   |   ^^^^^^
help: did you mean `"push"`? Hook's types: "push", "ping", "release"
```

### A body that does not fit: at run time, as a response

`decode` fails `Invalid` where the data enters, with every problem, and `create` catches it and
turns it into a 422; each message names its place, so the client is told everything to fix at once:

```text
$ curl -X POST localhost:8080/notes -d '{"txt": "milk"}'
{"error": "`txt` is not a field of NewNote (did you mean `text`?); `text` is required"}
```

Today the same server, untyped, stores a note whose `text` is `missing` and fails later, when a
client renders it.

## What types do not catch

- Two requests that race on `next`: the store is a value threaded through `handle`, which is
  what makes it safe in event_server's one-threaded loop, not a type.
- A 404 that should be a 410. The status table is checked for completeness, not for taste.
