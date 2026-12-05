# Web and network plan

**Status: proposed** (2026-12-03). The design for `std.web` (a server library), the HTTP client's
next steps, WebSockets, OpenAPI, TLS and per-request deadlines. Scheduled in
[road-to-1.0.md](road-to-1.0.md) ("The web and network track"). Each part gets its own ADR before
it is built.

**2026-12-05:** W2–W7 are scheduled in milestone 3b (road-to-1.0.md), on the connected design:
routes are typed values that carry their contracts and failures ([ADR 0084](adr/0084-contracts.md)
§6, [ADR 0085](adr/0085-checked-failures.md) §7), so the "with the proposed syntax" sketch below
is superseded by them where they differ. With [ADR 0087](adr/0087-breaking-now.md), a handler reaches the
network, files and databases only through the capabilities it is given (`net`, `fs`, a `Db`), W1's
host-scoped `net` is a narrowed capability (`net.only("api.example.com")`), and in an app W9's
`http_all` is several `net.get` requests answered as events (ADR 0087 D).

## What exists

- **Client** (`http_get`, `http_post`, `http_request`, `http_stream`; ureq 3 over rustls): pooled
  keep-alive connections; connect, per-read and total timeouts; at most 10 redirects with
  credentials stripped on an origin change and https→http refused; an RFC 6265 cookie jar; body
  and header caps; CR/LF refused in headers; `HTTPS_PROXY` deliberately not read (ADR 0031).
- **Server** (`listen(port, shards?)`, then `accept_poll`, `poll_request`, `request`, `respond`,
  `sse`, `stream`, `send`): keep-alive and chunked streams on an event loop, share-nothing shards,
  a 64 MiB body cap, header caps, slow clients shed; pure `std::net`, no TLS by design (behind a
  reverse proxy), no routing, WebSockets, compression or form parsing.
- **Authority:** one `net` grant covers every host.

## Principles

1. **A library, not keywords.** Routes, middleware and apps are functions over records
   (ADR 0062). The grammar does not grow for the web.
2. **Handlers are plain functions** of what they need, read from their signatures, so they test
   without a server and replay byte for byte.
3. **Secure by default, explicit to loosen.** Every unsafe choice (open CORS, a cookie without
   `Secure`, a private address from the client) needs a visible opt-in.
4. **Measured.** Requests per second and p99 latency against Go's `net/http` and Axum on the same
   machine before any claim; allocations per request tracked by the benchmark gate.

## The server API

### First version, in today's syntax

```helix
import std.web

fn list(page: Int = 1, q: String = "") = users_matching(q).page(page, 20)   # query string, by name
fn show(id: Int) = find_user(id) ?? web.not_found()                          # path {id}, typed by the signature
fn create(body: Record, user: Record) = web.created(insert_user(body, user)) # JSON body; `user` from auth

app = web.app([
  web.get("/users", list),
  web.get("/users/{id}", show),
  web.post("/users", create, {auth: web.bearer(verify_token)}),
], {cors: ["https://app.example.com"], rate: {limit: 120, per_ms: 60_000}, timeout_ms: 5_000})

fn main(port: Int = 8080) = web.serve(app, port)
```

What the router does from the signature alone:

- **Parameters by name:** a path segment `{id}`, then the query string, then `body` (the decoded
  JSON body) and `user` (what the route's `auth` returned) fill the handler's parameters by name.
  `req` is passed only to a handler that names it. This is how `fn main`'s typed parameters
  already become command-line flags (ADR 0037 D1); it needs a builtin that hands a function's
  parameter names, types and defaults to std.web.
- **Types parse and refuse:** `id: Int` parses the segment, and `/users/abc` is a 400 that names
  the parameter, never a handler error. A missing required parameter is a 400 too.
- **Results become responses:** a record or array is `200` JSON, a string is `text/plain`,
  `missing` is `404`; `web.created`, `web.no_content`, `web.redirect`, `web.not_found` and
  `web.error(status, message)` say anything else. A raise inside a handler is a `500` carrying a
  request id, with the error logged and never sent to the client.
- **Automatic:** `HEAD` for every `GET`, `405` with an `Allow` header, `OPTIONS` and CORS
  preflight from the `cors` setting, trailing-slash redirects, request ids.

### With the proposed syntax (S3, S6, S13, S22)

```helix
type NewUser = {name: String, email: Email}           # record type: the body is checked against it
type User = {id: Int, name: String, email: Email}

fn show(id: Int) -> User = find_user(id) ?? web.not_found()
fn create(body: NewUser, user: Account) = web.created(insert_user(body, user))   # 400 names the bad field

app = web.app({cors: ["https://app.example.com"], rate: {limit: 120, per: 1min}, timeout: 5s}) {
  web.get("/users", list)
  web.get("/users/{id}", show)
  web.post("/users", create, auth: web.bearer(verify_token))
  web.group("/admin", auth: web.session(role: "admin")) {
    web.get("/stats", stats)
  }
}
```

The declared types are the request validation, the response schema and (later) the OpenAPI
document: written once.

## Server pieces

| Piece | Behaviour |
|---|---|
| Router | Literal and typed segments, a trailing `{rest...}`, groups with a prefix and shared settings; conflicting routes are an error when the app is built, not a surprise at request time. |
| Bodies | JSON with a per-route size limit (default 1 MiB, below the 64 MiB socket cap); forms; multipart with per-part and total limits, files streamed to a temporary file the app owns. |
| Responses | JSON, text, HTML (`html"…"`, S17, escapes), files and streams; `ETag` and `If-None-Match`; `Range` for files. |
| Static files | `web.files("/assets", "public/")`: resolved under the root (no `..`, no symlink out), `Content-Type` from the extension, `nosniff`, caching headers. |
| Compression | gzip (and brotli, measured for size first) negotiated from `Accept-Encoding`, skipped for small and already-compressed bodies. |
| Security headers | `Content-Security-Policy` (strict default), `X-Content-Type-Options: nosniff`, `Referrer-Policy`, `frame-ancestors 'none'`, `Strict-Transport-Security` when served over TLS. |
| CORS | Off unless listed; a list of exact origins; credentials only with exact origins, never `*`. |
| Cookies and sessions | `HttpOnly; Secure; SameSite=Lax` by default; signed sessions with key rotation (the key from a granted secret, never in source); CSRF tokens for form posts. |
| Auth | `web.bearer(verify)`, `web.session(...)`, `web.basic(verify)` (refused without TLS unless the app opts in for local use); the result reaches the handler as `user`. |
| Rate limits | Per client address (IPv6 by prefix), per route or group, `429` with `Retry-After`. |
| Observability | A request id on every response and log line; structured access logs; a timing per phase. |
| Lifecycle | `web.serve` runs the event loop; on SIGTERM it stops accepting, finishes in-flight requests up to a grace period, then exits; `/health` when asked. |
| Testing | `web.test(app, {method: "GET", path: "/users/7"})` runs a request through the whole app in-process, with no socket: fast, deterministic, and on all three engines. |

## The client

| Step | Behaviour |
|---|---|
| Host-scoped `net` | `net = ["api.stripe.com", "*.example.com"]` in `helix.toml`, checked at connect time against the resolved address. |
| SSRF guard | Private, loopback, link-local and metadata addresses (`169.254.169.254`) refused unless listed; checked after DNS, on every redirect, so DNS rebinding cannot route around it. |
| Redaction in recordings | `Authorization`, `Cookie`, `Set-Cookie` and configured headers and fields never reach a session tape; a test holds it. |
| Conveniences | `expect: 200` (a different status raises, with the body's start), `r.json()`, `retry: {times: 3}` for safe and idempotent methods only, honouring `Retry-After`, with jittered backoff. |
| Proxies | Opt-in, declared in `helix.toml`; still never read silently from the environment. |
| TLS options | Certificate pinning (`pin_sha256`) and client certificates (mTLS) from granted files. |
| Uploads | Multipart, and streaming a file as the body without reading it into memory. |
| Concurrency | `http_all([...])`: several requests at once, results in order, each recorded for replay. Needs an ADR: an embedded runtime starts no threads of its own (ADR 0069), so the choice is between worker threads for the command line only, a host-supplied executor, and one-thread non-blocking I/O. |

## Later, planned

### WebSockets

- RFC 6455 on the existing `std::net` server: the upgrade handshake, framing, masking checks,
  fragmentation, ping/pong, close codes.
- **The `Origin` check is mandatory** (cross-site WebSocket hijacking), with the same allow-list
  as CORS.
- Limits: message size, frame size, connections per address, idle timeout; backpressure (`send`
  answers false when the client falls behind, as SSE's does).
- **The API is the app loop again:** `web.socket("/chat", {init, update})`, where
  `update(state, msg)` returns the next state and the messages to send. That keeps handlers pure,
  testable with `web.test`, and replayable (frames in and out are recorded).
- Not in embedded runtimes (they have no listener); UI apps already have their frame channel.
- Per-message compression later, only if measured worth it.

### OpenAPI

- Once record types (S3) and literal unions (S2) land: the route table plus the handlers' declared
  parameter and result types are the API description.
- `helix web openapi app.helix` writes OpenAPI 3.1 (JSON Schema 2020-12); `web.openapi(app)` serves
  it at a path the app chooses, off by default.
- The same schema validates requests, so the document cannot drift from what the server accepts:
  a test feeds every documented example through `web.test`.
- Later: a typed client generated from the document, for Helix and TypeScript.

### Built-in TLS

- Optional; a reverse proxy stays the recommended deployment. rustls is already a dependency.
- TLS 1.2 and 1.3 only, rustls's default cipher suites; certificate and key from PEM files read
  under the `fs-read` grant; a key file readable by other users is refused.
- SNI for several certificates; certificates reloaded when their files change, without a restart.
- `Strict-Transport-Security` sent automatically; plain HTTP on another port redirects.
- ALPN `http/1.1` first; `h2` only with HTTP/2.
- ACME (Let's Encrypt) as a separate, explicit opt-in, since it needs network and write grants.
- Keys never logged, never in recordings, never in error messages.

### Per-request deadlines

- Built on the runtime budgets of road-to-1.0.md milestone 1 (an interruptible evaluation with a deadline and an
  instruction budget).
- Every request runs under the app's `timeout` (default 30 s), overridable per route; past it the
  handler is stopped, the client gets `503` with the request id, and the log says which route and
  how far it got.
- **Nothing half-done is kept:** handlers are functions, so a stopped one leaves the server's state
  as it was; effects already made (a database write) are the handler's to make idempotent, and
  the docs say so.
- Also an instruction budget per request, so a CPU-bound handler cannot starve its shard; reading
  the body has its own deadline (slow uploads).
- Shards give parallelism; deadlines bound how long any one request can hold a shard.

### HTTP/2

After the above and only with measurements: through ALPN on built-in TLS, or `h2c` behind a
proxy. The dependency's size counts against the binary budget.

## Phases

| Phase | Contents | Depends on |
|---|---|---|
| W1 | Host-scoped `net`, SSRF guard, redaction in recordings, the port-sharing fix | — |
| W2 | `std.web` core: router, signature-driven handlers, bodies, responses, CORS, security headers, request ids, `web.test`, graceful shutdown | a builtin exposing a function's parameters |
| W3 | Sessions, cookies, CSRF, auth helpers, rate limits, static files, compression, forms and multipart | W2 |
| W4 | Client conveniences: `expect`, `json()`, retries, opt-in proxy, pinning, mTLS, streaming uploads | W1 |
| W5 | Per-request deadlines and budgets | milestone 1 budgets |
| W6 | WebSockets | W2 |
| W7 | Typed routes and OpenAPI | S2, S3 |
| W8 | Built-in TLS | W2 |
| W9 | `http_all` (ADR on threads) | background tasks (milestone 1, next) |
| W10 | HTTP/2 | W8, measurements |

Each phase lands with its ADR, tests on all three engines, `web.test` coverage, and a benchmark
row (requests per second, p99, allocations per request) against Go's `net/http` and Axum.
