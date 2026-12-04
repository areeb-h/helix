//! In-process app connections (ADR 0063): a listener fed by a channel instead of a socket.
//!
//! An app's runtime (`std/ui.helix`) is a loop over a LISTENER and the CONNECTIONS it yields:
//! a page load, a subscription to frames, an event. Over TCP those are HTTP requests. In a
//! native window they arrive from the web view itself — the page through a private URL scheme,
//! events and the subscription as `window.ipc.postMessage` — and this module turns each into
//! the same request record a socket would have produced, so the loop runs unchanged.
//!
//! WHAT THIS REMOVES. A windowed app opens no port. Nothing on the machine — another user's
//! process, a web page rebinding DNS, a port scanner — has anything to connect to, so the
//! session token, the cookie, the Host and Origin checks have nothing left to defend. And the
//! program needs no network authority to show its own window: these handles skip the `net`
//! gate, because they reach nothing but the app's own page.
//!
//! Two producers make a link: the app's own window (`src/desktop.rs`, ADR 0063) and the host
//! that embeds the runtime (`src/embed.rs`, ADR 0069 D3), whose renderer is native and whose
//! requests are the subscription, the events it posts, and its own questions (`/__host/…`).
//! This side is plain std, in every build, so the loop and its tests do not depend on a window
//! toolkit or a host.
//!
//! A host's link differs from a window's in two ways only. Its requests carry
//! `transport: "host"`, so the loop answers the host's own routes on it and on nothing else.
//! And when the host lets go of it (`App::stop`, or the `App` dropped), the loop's next wait
//! ends the program with [`HOST_STOPPED`] rather than idling forever: a window that closes ends
//! its process instead (`desktop::run_main`), and an embedded runtime is a thread the host joins.

// Without `desktop` the window's constructor is unused; the loop's side still compiles and is tested.
#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use crate::error::HelixError;
use crate::symbol::Symbol;
use crate::value::Value;

/// The error a host's link ends its app's loop with once the host has stopped it (ADR 0069 D3):
/// the loop's next wait raises it, so the program ends at a wait, as `App::stop` promises. The
/// embedding layer reads it as `Exit::Stopped`, not as a failure.
pub const HOST_STOPPED: &str = "the host stopped this app";

/// What a page load is answered with.
pub struct Reply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Answers one page load; called once, from whichever thread the loop runs on.
pub type ReplyFn = Box<dyn FnOnce(Reply) + Send>;

/// One thing the window sent.
pub enum Incoming {
    /// A request: `GET /` for the page (with a reply), or `GET /events` / `POST /event` from
    /// the page's script (no reply — the script does not wait for one).
    Request { method: String, path: String, query: String, body: String, reply: Option<ReplyFn> },
}

/// The longest a host's link waits in one call: std.ui's `HOST_IDLE_MS`, about 24.8 days.
pub const HOST_WAIT_MAX_MS: i64 = i32::MAX as i64;

/// The listener's half: requests in, frames out.
pub struct Link {
    rx: Receiver<Incoming>,
    held: RefCell<VecDeque<Incoming>>,
    /// Deliver one frame to the page; `false` once the window is gone.
    push: Box<dyn Fn(&str) -> bool>,
    open: Cell<bool>,
    /// What its requests carry as `transport`: `"window"` or `"host"`.
    transport: &'static str,
}

impl Link {
    /// A window's link (ADR 0063).
    pub fn new(rx: Receiver<Incoming>, push: Box<dyn Fn(&str) -> bool>) -> Link {
        Link { rx, held: RefCell::new(VecDeque::new()), push, open: Cell::new(true), transport: "window" }
    }

    /// An embedding host's link (ADR 0069 D3).
    pub fn host(rx: Receiver<Incoming>, push: Box<dyn Fn(&str) -> bool>) -> Link {
        Link { transport: "host", ..Link::new(rx, push) }
    }

    /// `"window"` or `"host"`: the `transport` of every request from this link.
    pub fn transport(&self) -> &'static str {
        self.transport
    }

    /// The host let go of this link: nothing more will arrive, and the app's loop is to end.
    /// Never true of a window's, whose closing ends the process.
    pub fn stopped_by_host(&self) -> bool {
        self.transport == "host" && !self.open.get() && self.held.borrow().is_empty()
    }

    /// The next request, without waiting.
    pub fn next(&self) -> Option<Incoming> {
        if let Some(i) = self.held.borrow_mut().pop_front() {
            return Some(i);
        }
        match self.rx.try_recv() {
            Ok(i) => Some(i),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.open.set(false);
                None
            }
        }
    }

    /// Block until a request is waiting or `ms` pass — the loop's `wait`, so an idle window
    /// app sleeps instead of spinning. A window's wait is at most a minute. A host's is as long
    /// as asked, up to [`HOST_WAIT_MAX_MS`]: the host's link wakes it the moment the host sends
    /// something or lets go (the sender dropped), so std.ui's loop asks for that long when no
    /// timer runs, and an idle embedded app does not wake at all (ADR 0069 D3).
    pub fn wait(&self, ms: i64) {
        if !self.held.borrow().is_empty() || !self.open.get() {
            return;
        }
        let longest = if self.transport == "host" { HOST_WAIT_MAX_MS } else { 60_000 };
        match self.rx.recv_timeout(Duration::from_millis(ms.clamp(0, longest) as u64)) {
            Ok(i) => self.held.borrow_mut().push_back(i),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => self.open.set(false),
        }
    }

    pub fn push(&self, frame: &str) -> bool {
        self.open.get() && (self.push)(frame)
    }
}

/// One connection from a [`Link`]: a request, and — for the subscription — the stream of
/// frames after it.
pub struct Conn {
    pub link: Rc<Link>,
    pub request: RefCell<Value>,
    pub reply: RefCell<Option<ReplyFn>>,
    pub streaming: Cell<bool>,
    pub open: Cell<bool>,
}

/// The request record a socket would have produced, plus `transport` (`"window"`, or `"host"`
/// for an embedding host's link). That field is set ONLY here — a request parsed from a socket
/// has exactly the seven HTTP fields — so the runtime can tell its own window or host from the
/// network without trusting anything a peer sent.
pub fn request_record(method: &str, path: &str, query: &str, body: &str, transport: &str) -> Value {
    let s = |x: &str| Value::Str(Rc::new(x.to_string()));
    Value::record(vec![
        (Symbol::intern("method"), s(method)),
        (Symbol::intern("path"), s(path)),
        (Symbol::intern("query"), s(query)),
        (Symbol::intern("headers"), Value::Headers(Rc::new(Vec::new()))),
        (Symbol::intern("body"), s(body)),
        (Symbol::intern("peer"), Value::Missing),
        (Symbol::intern("version"), s("1.1")),
        (Symbol::intern("transport"), s(transport)),
    ])
}

/// What an embedding host hands its runtime's thread before the program runs (`src/embed.rs`):
/// the requests its renderer and the host send, where frames go, and a model to restore.
pub struct Host {
    pub rx: Receiver<Incoming>,
    pub push: Box<dyn Fn(&str) -> bool>,
    /// A model the host kept (`App::model`) from an earlier run, as JSON text.
    pub restore: Option<String>,
}

thread_local! {
    /// The host's link, waiting for `ui.app` to take it (`host_link()`). Per thread: it is set
    /// only on an embedded runtime's own thread, which the runtime started and nothing else
    /// runs on, and it is taken once.
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    /// Whether this thread's loop has been ended by its host's stop ([`host_stop`]). Per thread
    /// and per run, like `HOST`: set only on an embedded runtime's own thread, cleared by
    /// [`offer`].
    static STOP_RAISED: Cell<bool> = const { Cell::new(false) };
}

/// Offer the host's link to the program about to run on this thread; `None` withdraws an offer
/// the program did not take, so the host learns at once that nothing will read it.
pub fn offer(host: Option<Host>) {
    HOST.with(|h| *h.borrow_mut() = host);
    STOP_RAISED.with(|s| s.set(false));
}

/// The error a stopped host's link ends the loop with, at the wait that saw the stop.
pub fn host_stop(line: usize, col: usize) -> HelixError {
    STOP_RAISED.with(|s| s.set(true));
    HelixError::new(HOST_STOPPED, line, col)
}

/// Whether `e` is this thread's host stop. Its rendering is read only as far as its first line
/// (`embed`'s `Runtime::finish` takes it for `Exit::Stopped`, as the host asked), so
/// `run::render_err` does not locate it: that would inflate std's text (ADR 0070) for nothing.
pub fn is_host_stop(e: &HelixError) -> bool {
    e.message == HOST_STOPPED && STOP_RAISED.with(Cell::get)
}

/// `host_link()` — in an app a native shell embeds (`helix::embed`, ADR 0069 D3), its host's
/// link, once: `{link, model}`, the listener its renderer feeds (no port) and the model the
/// host asked to restore (JSON text, or `missing`). `missing` everywhere else, and after the
/// first call.
pub fn host_link(args: &[Value], line: usize, col: usize) -> Result<Value, HelixError> {
    if !args.is_empty() {
        return Err(HelixError::new(format!("`host_link` takes no arguments, got {}", args.len()), line, col));
    }
    let Some(h) = HOST.with(|h| h.borrow_mut().take()) else { return Ok(Value::Missing) };
    let link = Link::host(h.rx, h.push);
    Ok(Value::record(vec![
        (Symbol::intern("link"), Value::Net(Rc::new(crate::serve::NetHandle::Local(Rc::new(link))))),
        (Symbol::intern("model"), h.restore.map(|m| Value::Str(Rc::new(m))).unwrap_or(Value::Missing)),
    ]))
}

/// The paths a window's script may send, and how. Anything else from the page is dropped —
/// the script is the runtime's own, so another message is a bug or an injection, and the
/// loop never sees it.
pub fn from_page(message: &str) -> Option<Incoming> {
    let v: serde_json::Value = serde_json::from_str(message).ok()?;
    let path = v.get("path")?.as_str()?;
    let (method, body) = match path {
        "/events" => ("GET", String::new()),
        "/event" => ("POST", v.get("body")?.as_str()?.to_string()),
        _ => return None,
    };
    Some(Incoming::Request { method: method.into(), path: path.into(), query: String::new(), body, reply: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_may_send_only_events_and_its_subscription() {
        let ok = |m: &str| matches!(from_page(m), Some(Incoming::Request { .. }));
        assert!(ok(r#"{"path":"/events"}"#));
        assert!(ok(r#"{"path":"/event","body":"{\"msg\":\"go\"}"}"#));
        for bad in [
            r#"{"path":"/"}"#,
            r#"{"path":"/__dev/model"}"#,
            r#"{"path":"/event"}"#,
            r#"{"path":"/event","body":7}"#,
            "not json",
            r#"["/events"]"#,
        ] {
            assert!(from_page(bad).is_none(), "{bad}");
        }
        let Some(Incoming::Request { method, body, .. }) = from_page(r#"{"path":"/event","body":"x"}"#) else { panic!() };
        assert_eq!((method.as_str(), body.as_str()), ("POST", "x"));
    }

    #[test]
    fn a_link_hands_over_requests_in_order_and_reports_frames() {
        let (tx, rx) = std::sync::mpsc::channel();
        let sent = Rc::new(RefCell::new(Vec::<String>::new()));
        let s2 = sent.clone();
        // `push` is `Fn`, not `Send`: the link lives on the loop's thread.
        let link = Link::new(rx, Box::new(move |f| {
            s2.borrow_mut().push(f.to_string());
            true
        }));
        for p in ["/events", "/event"] {
            tx.send(from_page(&format!(r#"{{"path":"{p}","body":"b"}}"#)).unwrap()).unwrap();
        }
        link.wait(10);
        let paths: Vec<String> = std::iter::from_fn(|| link.next())
            .map(|Incoming::Request { path, .. }| path)
            .collect();
        assert_eq!(paths, ["/events", "/event"]);
        assert!(link.push("frame"));
        assert_eq!(sent.borrow().as_slice(), ["frame"]);
        drop(tx);
        link.wait(10);
        assert!(!link.push("after"), "a closed window takes no frames");
        assert!(!link.stopped_by_host(), "a window's closing ends its process, not its loop");
    }

    fn field(v: &Value, name: &str) -> Option<Value> {
        match v {
            Value::Record(r) => r.iter().find(|(k, _)| k.as_str() == name).map(|(_, v)| v.clone()),
            _ => None,
        }
    }

    /// An embedding host's link (ADR 0069 D3): its requests say `transport: "host"`, what it sent
    /// before letting go is still handed over, and only then has the host stopped the app.
    #[test]
    fn a_hosts_link_hands_over_what_was_sent_and_then_says_it_stopped() {
        let (tx, rx) = std::sync::mpsc::channel();
        let link = Link::host(rx, Box::new(|_| true));
        assert_eq!(link.transport(), "host");
        tx.send(Incoming::Request { method: "POST".into(), path: "/event".into(), query: String::new(), body: "{}".into(), reply: None }).unwrap();
        drop(tx);
        link.wait(10);
        assert!(!link.stopped_by_host(), "an event sent before the stop is still waiting");
        assert!(link.next().is_some());
        link.wait(10);
        assert!(link.stopped_by_host());
        let r = request_record("GET", "/events", "", "", link.transport());
        assert!(matches!(field(&r, "transport"), Some(Value::Str(t)) if t.as_str() == "host"), "{r:?}");
    }

    /// `host_link()` is the host's link once, on the thread it was offered to, and `missing`
    /// everywhere else: a program the command line runs never has one.
    #[test]
    fn host_link_is_given_once_and_only_where_offered() {
        assert!(matches!(host_link(&[], 1, 1), Ok(Value::Missing)));
        let (_tx, rx) = std::sync::mpsc::channel();
        offer(Some(Host { rx, push: Box::new(|_| true), restore: Some("{\"n\":1}".into()) }));
        let got = host_link(&[], 1, 1).unwrap();
        assert!(matches!(field(&got, "link"), Some(Value::Net(_))), "{got:?}");
        assert!(matches!(field(&got, "model"), Some(Value::Str(m)) if m.as_str() == "{\"n\":1}"));
        assert!(matches!(host_link(&[], 1, 1), Ok(Value::Missing)), "a second call");
        assert!(host_link(&[Value::Int(1)], 1, 1).is_err());
    }
}
