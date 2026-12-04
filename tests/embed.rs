//! `helix::embed` (ADR 0069 step 4), driven as a host drives it: only the public API, from a
//! process that never entered the `helix` command line.
//!
//! The ADR's exit criterion is three tests here:
//!
//! - `the_stopwatch_sends_through_embed_the_frames_the_sse_path_sends`: the same frames, byte for
//!   byte, as the SSE path sends for the same events (the published fixture, which
//!   `tests/cli.rs` holds to the SSE path on every engine), every one passing the frame checker;
//!   and while it runs, the process holds no socket and no child;
//! - `an_app_granted_nothing_is_refused_read_text_http_get_and_run_by_name`: the capability
//!   gate's refusals, in the command line's words;
//! - `a_session_recorded_through_config_record_replays_with_helix_replay`: on all three engines,
//!   every screen identical, the program recognised as the one recorded.
//!
//! Beside them, `App::resend` (the whole screen again, for a renderer that was recreated): it is
//! the first frame a new subscriber gets, in the loop's order, and the black box keeps nothing
//! of it.
//!
//! One app runs per process and the authority is installed once for it, so every test takes
//! [`LOCK`] and grants nothing (`Grants::none()`), except where a test is about another grant
//! being refused. It runs in the default build and in the phone build (`--no-default-features
//! --features mobile`, CI's `mobile` job).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use helix::embed::{App, Config, Environment, Event, Exit, Grants, Lifecycle, ModelError, OnOutput, Program, StartError, Stream};

#[path = "frames/check.rs"]
#[allow(dead_code)]
mod frames_check;

static LOCK: Mutex<()> = Mutex::new(());

/// One app at a time, as one process runs one: a failed test must not stop the rest, so a
/// poisoned lock is still the lock.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

const STOPWATCH: &str = include_str!("../examples/apps/stopwatch.helix");

fn stopwatch() -> Program {
    Program::source("stopwatch.helix", STOPWATCH)
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// A fresh scratch directory for one test.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("helix_embed_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The host's side of the frames: everything `on_frame` was handed, in order.
fn frames_into() -> (impl FnMut(&str) + Send + 'static, Receiver<String>) {
    let (tx, rx) = channel();
    (
        move |f: &str| {
            let _ = tx.send(f.to_string());
        },
        rx,
    )
}

fn next_frame(rx: &Receiver<String>, what: &str) -> String {
    match rx.recv_timeout(Duration::from_secs(120)) {
        Ok(f) => f,
        Err(RecvTimeoutError::Timeout) => panic!("no frame within two minutes: {what}"),
        Err(RecvTimeoutError::Disconnected) => panic!("the app ended before its frame: {what}"),
    }
}

/// The host's side of the output: each piece, with its stream.
type Said = Arc<Mutex<Vec<(Stream, String)>>>;

fn output_into() -> (OnOutput, Said) {
    let said: Said = Arc::default();
    let s = said.clone();
    (Box::new(move |to, text| s.lock().unwrap().push((to, text.to_string()))), said)
}

fn stream_of(said: &Said, which: Stream) -> String {
    said.lock().unwrap().iter().filter(|(to, _)| *to == which).map(|(_, t)| t.as_str()).collect()
}

/// Run a program that is not an app to its end, and return how it ended and what it said.
fn run_script(name: &str, text: &str) -> (Exit, Said) {
    let (on_output, said) = output_into();
    let app = App::start(Config { on_output, ..Config::new(Program::source(name, text), |_: &str| {}) }).expect("the script starts");
    while app.is_running() {
        std::thread::sleep(Duration::from_millis(5));
    }
    (app.stop(), said)
}

/// `helix run <file>` with these variables, from the command line: `(stdout, stderr, code)`.
fn helix(args: &[&str], env: &[(&str, &str)], dir: &Path) -> (String, String, Option<i32>) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_helix"));
    cmd.args(args).current_dir(dir).env_remove("HELIX_CAP").env_remove("HELIX_RECORD").env_remove("HELIX_REPLAY");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run helix");
    (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned(), out.status.code())
}

/// What this process holds that an embedded runtime must never make (D7): its open sockets,
/// and its child processes. Linux only (`/proc`); elsewhere, nothing to count.
fn footprint() -> (usize, usize) {
    if !cfg!(target_os = "linux") {
        return (0, 0);
    }
    let sockets = std::fs::read_dir("/proc/self/fd")
        .map(|d| d.flatten().filter(|e| std::fs::read_link(e.path()).is_ok_and(|l| l.to_string_lossy().starts_with("socket:"))).count())
        .unwrap_or(0);
    let children = std::fs::read_dir("/proc/self/task")
        .map(|d| d.flatten().map(|t| std::fs::read_to_string(t.path().join("children")).unwrap_or_default().split_whitespace().count()).sum())
        .unwrap_or(0);
    (sockets, children)
}

/// A host may hold its `App` anywhere and call it from any thread, and build its `Config` on
/// one thread to start it on another.
#[test]
fn an_app_is_send_and_sync() {
    fn shared<T: Send + Sync>() {}
    fn sent<T: Send>() {}
    shared::<App>();
    sent::<Config>();
}

// --- Exit criterion 1: the frames. ------------------------------------------------------------

/// The events `tests/cli.rs` sends the stopwatch over its real wire, and how many frames each
/// causes there (`stopwatch_frames_conform_on_every_engine_and_match_the_fixture`).
const EVENTS: [&str; 9] = [
    r#"{"mods":"","msg":"start","value":null}"#,
    r#"{"mods":"","msg":"stop","value":null}"#,
    r#"{"mods":"","msg":"reset","value":null}"#,
    r#"{"msg":"tick","value":1000.0}"#,
    r#"{"msg":"tick","value":1001.25}"#,
    r#"{"mods":"","msg":"lap","value":null}"#,
    r#"{"msg":"tick","value":1062.5}"#,
    r#"{"mods":"","msg":"lap","value":null}"#,
    r#"{"mods":"","msg":"reset","value":null}"#,
];
const PER_EVENT: [usize; 9] = [1, 1, 0, 0, 1, 1, 1, 1, 1];

/// Every `mm:ss.cc` the frames show.
fn clocks(frames: &[String]) -> Vec<String> {
    let all = frames.concat();
    let b = all.as_bytes();
    (0..b.len().saturating_sub(7))
        .filter(|&i| {
            let w = &b[i..i + 8];
            w[2] == b':' && w[5] == b'.' && [0, 1, 3, 4, 6, 7].iter().all(|&j| w[j].is_ascii_digit())
        })
        .map(|i| all[i..i + 8].to_string())
        .collect()
}

/// The stopwatch through `embed`: its frames, and what the process held while it ran.
fn embedded_stopwatch_session() -> (Vec<String>, (usize, usize), (usize, usize)) {
    let before = footprint();
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(stopwatch(), on_frame)).expect("the stopwatch starts");
    let mut frames = vec![next_frame(&rx, "the first screen")];
    let during = footprint();
    // Each event's frames are waited for before the next is sent, as the SSE test waits; an
    // event that changes nothing on the screen sends nothing, and the next one follows it.
    for (e, n) in EVENTS.iter().zip(PER_EVENT) {
        app.send(Event::from_json(e).expect("an event")).expect("the app runs");
        for _ in 0..n {
            frames.push(next_frame(&rx, e));
        }
    }
    // Nothing else follows (the real timer runs only between `start` and `stop`).
    std::thread::sleep(Duration::from_millis(300));
    frames.extend(rx.try_iter());
    assert_eq!(app.stop(), Exit::Stopped);
    frames.extend(rx.try_iter());
    // The runtime's thread is gone, and with it the host's callback: no frame can follow.
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Err(RecvTimeoutError::Disconnected), "a frame after `stop`");
    (frames, before, during)
}

/// Exit criterion 1 (ADR 0069 step 4): the stopwatch driven through `embed` sends the frames,
/// byte for byte, that it sends a browser over SSE for the same events — the published fixture
/// `tests/frames/stopwatch.frames.jsonl`, which `tests/cli.rs` requires the SSE path to send on
/// all three engines — and every one passes the frame checker (`tests/frames/check.rs`).
///
/// And D7: while it runs, this process holds no socket it did not hold before and has no child
/// process — the app is served over the in-process link, and nothing is spawned. (Its real timer
/// runs between `start` and `stop`; a run in which it ticked twice shows a clock no event
/// explains, and is run again, as the SSE test does.)
#[test]
fn the_stopwatch_sends_through_embed_the_frames_the_sse_path_sends() {
    let _one = one_at_a_time();
    let fixture = std::fs::read_to_string(root().join("tests/frames/stopwatch.frames.jsonl")).expect("the published fixture");
    let published: Vec<&str> = fixture.lines().collect();
    let allowed = ["00:00.00", "00:01.25", "01:02.50"];
    let mut runs = 0;
    let (frames, before, during) = loop {
        runs += 1;
        let (frames, before, during) = embedded_stopwatch_session();
        if frames == published {
            break (frames, before, during);
        }
        let ticked = clocks(&frames).iter().any(|c| !allowed.contains(&c.as_str()));
        if !ticked || runs == 6 {
            let line = published.iter().zip(&frames).position(|(a, b)| a != b);
            panic!(
                "the embedded stopwatch's frames are not the SSE path's (first different frame: {line:?}; {} published, {} sent{})\n{}",
                published.len(),
                frames.len(),
                if ticked { ", and the real timer ticked in six runs" } else { "" },
                frames.join("\n")
            );
        }
    };
    let mut checked = frames_check::Stream::new();
    for (i, f) in frames.iter().enumerate() {
        checked.take(f).unwrap_or_else(|e| panic!("frame #{i}: {e}\n{f}"));
    }
    assert_eq!(during.0, before.0, "the embedded app opened a socket (before, during: {before:?} {during:?})");
    assert_eq!(during.1, 0, "the embedded app started a child process");
    // The count can fail: it sees a socket and a child when there is one.
    if cfg!(target_os = "linux") {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").expect("a socket");
        assert_eq!(footprint().0, before.0 + 1, "the probe does not see a socket");
        drop(socket);
        let mut child = Command::new("sleep").arg("30").spawn().expect("a child");
        assert_eq!(footprint().1, 1, "the probe does not see a child process");
        let _ = child.kill();
        let _ = child.wait();
    }
}

// --- Exit criterion 2: authority. -------------------------------------------------------------

const REFUSALS: &str = r#"r1 = try read_text("data.txt")
print(r1.error)
r2 = try http_get("http://127.0.0.1:9/")
print(r2.error)
r3 = try run("true", [])
print(r3.error)
"#;

/// Exit criterion 2 (ADR 0069 step 4, D4): an app granted nothing is refused `read_text`,
/// `http_get` and `run`, each by name and in exactly the words the command line's capability gate
/// uses under `HELIX_CAP=enforce` with nothing granted. The environment is not read: this test
/// process's own `HELIX_CAP`/`HELIX_ALLOW_*` (none is needed to show it) could not widen it.
///
/// Uncaught, a refusal ends the app with the command line's error, line for line, except where
/// it names the file and the hint: an embedded app's grant is its host's (`Grants`), not a
/// variable, so the hint says so.
#[test]
fn an_app_granted_nothing_is_refused_read_text_http_get_and_run_by_name() {
    let _one = one_at_a_time();
    let dir = scratch("refusals");
    std::fs::write(dir.join("refusals.helix"), REFUSALS).unwrap();
    std::fs::write(dir.join("data.txt"), "secret").unwrap();
    let (cli, cli_err, code) = helix(&["run", "refusals.helix"], &[("HELIX_CAP", "enforce")], &dir);
    assert_eq!(code, Some(0), "{cli_err}");
    let (exit, said) = run_script("refusals.helix", REFUSALS);
    assert_eq!(exit, Exit::Finished);
    let embedded = stream_of(&said, Stream::Out);
    assert_eq!(embedded, cli, "the embedded refusals are the command line's");
    for (name, grant) in [("read_text", "fs-read"), ("http_get", "net"), ("run", "process")] {
        assert!(embedded.contains(&format!("capability denied: `{name}` needs `{grant}` authority, which is not granted\n")), "{embedded}");
    }

    let uncaught = "x = read_text(\"data.txt\")\nprint(x)\n";
    std::fs::write(dir.join("uncaught.helix"), uncaught).unwrap();
    let (_, cli_err, code) = helix(&["run", "uncaught.helix"], &[("HELIX_CAP", "enforce")], &dir);
    assert_eq!(code, Some(1));
    let (exit, said) = run_script("uncaught.helix", uncaught);
    let Exit::Failed(text) = exit else { panic!("{exit:?}") };
    assert!(stream_of(&said, Stream::Out).is_empty(), "the refused read printed something");
    let lines = |t: &str| t.lines().filter(|l| !l.trim_start().starts_with("-->") && !l.starts_with("help:")).map(str::to_string).collect::<Vec<_>>();
    assert_eq!(lines(&text), lines(&cli_err), "the uncaught refusal is the command line's error\nembedded:\n{text}\ncli:\n{cli_err}");
    assert!(text.starts_with("error: capability denied: `read_text` needs `fs-read` authority, which is not granted\n"), "{text}");
    assert!(text.contains("help: an embedded app has only what its host grants: `Grants::none().read_files()`"), "{text}");
    assert!(!text.contains("HELIX_ALLOW") && cli_err.contains("HELIX_ALLOW_FS=read"), "{text}\n{cli_err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// D4: the authority is installed once for the process, before any program runs, and one app
/// runs at a time (D3). A second start while one runs is refused, and so is a later one that
/// asks for another grant; each is an error, not a panic, and holds nothing.
#[test]
fn one_app_runs_at_a_time_with_the_authority_installed_once() {
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let first = App::start(Config::new(stopwatch(), on_frame)).expect("the first app starts");
    next_frame(&rx, "the first app's screen");
    let second = App::start(Config::new(stopwatch(), |_: &str| {}));
    let Err(StartError::Refused(why)) = second else { panic!("a second app started: {:?}", second.err()) };
    assert!(why.contains("already running"), "{why}");
    assert_eq!(first.stop(), Exit::Stopped);
    let wider = App::start(Config { authority: Grants::none().network(), ..Config::new(stopwatch(), |_: &str| {}) });
    let Err(StartError::Refused(why)) = wider else { panic!("an app with another grant started: {:?}", wider.err()) };
    assert!(why.contains("different authority"), "{why}");
    // …and the process is still free for an app with the authority it has.
    let (on_frame, rx) = frames_into();
    let again = App::start(Config::new(stopwatch(), on_frame)).expect("a start after the first stopped runs");
    next_frame(&rx, "a later app's screen");
    assert_eq!(again.stop(), Exit::Stopped);
}

// --- Exit criterion 3: the black box. ---------------------------------------------------------

/// Exit criterion 3 (ADR 0069 step 4, D6): a session recorded through `Config::record` is the
/// command line's format, names its program the same way (its sources' hash, its module count and
/// its command line), and replays with `helix replay` — the CLI binary, run from here — on all
/// three engines, every screen identical, as the program that was recorded.
#[test]
fn a_session_recorded_through_config_record_replays_with_helix_replay() {
    let _one = one_at_a_time();
    let dir = scratch("record");
    let session = dir.join("session.jsonl");
    let (on_frame, rx) = frames_into();
    let app = App::start(Config { record: Some(session.clone()), ..Config::new(stopwatch(), on_frame) }).expect("the stopwatch starts");
    next_frame(&rx, "the first screen");
    for (e, n) in EVENTS.iter().zip(PER_EVENT) {
        app.send(Event::from_json(e).unwrap()).unwrap();
        for _ in 0..n {
            next_frame(&rx, e);
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(app.stop(), Exit::Stopped);

    let text = std::fs::read_to_string(&session).expect("the session was written");
    let entries: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).expect("a line of JSON")).collect();
    let start = &entries[0];
    assert_eq!(start["kind"], "start");
    let mut keys: Vec<&str> = start.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["app", "effects", "helix", "init", "kind", "program"], "{start}");
    assert_eq!(start["app"], "Stopwatch");
    assert_eq!(start["program"]["args"], serde_json::json!([]));
    assert_eq!(start["program"]["modules"], 2, "the stopwatch and std.ui");
    let events = entries.iter().filter(|e| e["kind"] == "event").count();
    let views = entries.iter().filter(|e| e["kind"] == "view").count();
    assert!(events >= EVENTS.len() && views >= 7, "{events} events, {views} screens:\n{text}");

    let (out, err, code) = helix(&["replay", "examples/apps/stopwatch.helix", session.to_str().unwrap(), "--engines"], &[], root());
    assert_eq!(code, Some(0), "out:\n{out}\nerr:\n{err}");
    assert!(out.contains("note: this is the program that was recorded"), "{out}");
    assert!(out.contains(&format!("replayed {events} events: {views} of {views} screens identical")), "{out}");
    assert!(out.contains("(3 engines agree)"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

// --- The whole screen again (`App::resend`). ----------------------------------------------------

/// Whether a frame is a whole screen: only a first frame carries `client` (docs/frames.md).
fn whole(frame: &str) -> bool {
    let f: serde_json::Value = serde_json::from_str(frame).expect("a frame is JSON");
    f.get("client").is_some()
}

fn acks(frame: &str) -> serde_json::Value {
    let f: serde_json::Value = serde_json::from_str(frame).expect("a frame is JSON");
    f.get("acks").cloned().unwrap_or(serde_json::Value::Null)
}

/// `App::resend` (ADR 0069 step 4, "Lifecycle"): a renderer recreated while the app runs (Android
/// recreating the activity) asks for the whole screen and gets, through `on_frame`, exactly the
/// first frame a new subscriber gets for the model at that point — the stylesheet with its hash,
/// the title and the client included — byte for byte:
///
/// - at once, the first frame the SSE path sends for `init` (the published fixture's first line);
/// - after events, the first frame of an app started from that model (`Config::restore`): what a
///   new subscriber to that screen is sent.
///
/// It is applied in the loop's order: an event sent just before it is in the screen it sends, and
/// that event's frame, with its `acks`, comes first and is not repeated. Every frame passes the
/// checker as one stream, a resend's frame starts a stream of its own that passes too, and the
/// patches after it build the screen the next resend shows. No frame but the first and the
/// resends' carries `client`, which is how a renderer starting over knows its frame.
#[test]
fn resend_sends_the_first_frame_a_new_subscriber_gets_and_patches_follow_from_it() {
    let _one = one_at_a_time();
    let fixture = std::fs::read_to_string(root().join("tests/frames/stopwatch.frames.jsonl")).expect("the published fixture");
    let sse_first = fixture.lines().next().expect("the fixture's first frame");
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(stopwatch(), on_frame)).expect("the stopwatch starts");
    let send = |e: &str| app.send(Event::from_json(e).expect("an event")).expect("the app runs");
    let mut all = vec![next_frame(&rx, "the first screen")];
    app.resend().expect("the app runs");
    let r0 = next_frame(&rx, "the whole screen, at once");
    assert_eq!(r0, sse_first, "a resend of init is the SSE path's first frame");
    all.push(r0);

    // Time is an event here (no `start`, so no real timer): every frame is deterministic.
    send(r#"{"msg":"tick","value":1000.0}"#);
    send(r#"{"msg":"tick","value":1001.25}"#);
    all.push(next_frame(&rx, "the clock"));
    send(r#"{"mods":"","msg":"lap","value":null}"#);
    all.push(next_frame(&rx, "the lap"));
    // An event with a `seq`, and the resend straight after it, without waiting.
    send(r#"{"msg":"tick","value":1062.5,"seq":"f1:1"}"#);
    app.resend().expect("the app runs");
    let acked = next_frame(&rx, "the acknowledged tick");
    let r1 = next_frame(&rx, "the whole screen, after the tick");
    assert!(!whole(&acked) && acks(&acked) == serde_json::json!(["f1:1"]), "the event's own frame comes first, with its ack: {acked}");
    assert!(whole(&r1) && acks(&r1).is_null(), "the resend is a whole screen, and the ack is not sent twice: {r1}");
    assert!(r1.contains("01:02.50") && r1.contains("Lap 1"), "the resend shows the events sent before it: {r1}");
    all.extend([acked, r1.clone()]);

    // The patches after a resend apply to the screen it sent.
    let mut fresh = frames_check::Stream::new();
    fresh.take(&r1).unwrap_or_else(|e| panic!("a resend's frame is a first frame: {e}\n{r1}"));
    send(r#"{"mods":"","msg":"lap","value":null}"#);
    let patch = next_frame(&rx, "the second lap");
    fresh.take(&patch).unwrap_or_else(|e| panic!("a patch after a resend: {e}\n{patch}"));
    app.resend().expect("the app runs");
    let r2 = next_frame(&rx, "the whole screen, after the second lap");
    let mut again = frames_check::Stream::new();
    again.take(&r2).unwrap_or_else(|e| panic!("{e}\n{r2}"));
    assert!(fresh.tree().unwrap().same(again.tree().unwrap()), "the patches after a resend built another screen than the app's");
    all.extend([patch, r2.clone()]);

    let kept = app.model(Duration::from_secs(60)).expect("the model");
    assert_eq!(serde_json::from_str::<serde_json::Value>(&kept).unwrap()["laps"], serde_json::json!([62.5, 1.25]), "resend changed the model: {kept}");
    std::thread::sleep(Duration::from_millis(300));
    all.extend(rx.try_iter());
    assert_eq!(app.stop(), Exit::Stopped);
    assert_eq!(all.len(), 8, "one frame per resend, and nothing else:\n{}", all.join("\n"));
    let wholes: Vec<usize> = all.iter().enumerate().filter(|(_, f)| whole(f)).map(|(i, _)| i).collect();
    assert_eq!(wholes, [0, 1, 5, 7], "only the first frame and the resends carry `client`");
    let mut checked = frames_check::Stream::new();
    for (i, f) in all.iter().enumerate() {
        checked.take(f).unwrap_or_else(|e| panic!("frame #{i}: {e}\n{f}"));
    }

    // A new subscriber to that model: an app started from it.
    let (on_frame, rx) = frames_into();
    let restored = App::start(Config { restore: Some(kept), ..Config::new(stopwatch(), on_frame) }).expect("a restored start");
    let first = next_frame(&rx, "the restored screen");
    assert_eq!(r2, first, "a resend is the first frame a new subscriber gets for that model");
    assert_eq!(restored.stop(), Exit::Stopped);
}

/// A resend is not an event and changes nothing the black box keeps (ADR 0069 step 4, "The black
/// box"): a session with resends among its events is recorded byte for byte as the same session
/// without them, and it replays with `helix replay` on all three engines, every screen identical.
#[test]
fn a_resend_is_not_recorded_and_the_session_replays_identically() {
    let _one = one_at_a_time();
    let dir = scratch("resend_record");
    // No `start`: no real timer, so the two recordings can be compared byte for byte.
    let events: [(&str, bool); 6] = [
        (r#"{"msg":"tick","value":1000.0}"#, false),
        (r#"{"msg":"tick","value":1001.25}"#, true),
        (r#"{"mods":"","msg":"lap","value":null}"#, true),
        (r#"{"msg":"tick","value":1062.5,"seq":"f1:1"}"#, true),
        (r#"{"mods":"","msg":"lap","value":null}"#, true),
        (r#"{"mods":"","msg":"reset","value":null}"#, true),
    ];
    let record = |name: &str, resends: bool| -> String {
        let session = dir.join(name);
        let (on_frame, rx) = frames_into();
        let app = App::start(Config { record: Some(session.clone()), ..Config::new(stopwatch(), on_frame) }).expect("the stopwatch starts");
        next_frame(&rx, "the first screen");
        for (e, draws) in events {
            app.send(Event::from_json(e).unwrap()).unwrap();
            if draws {
                next_frame(&rx, e);
            }
            if resends {
                app.resend().unwrap();
                assert!(whole(&next_frame(&rx, "a resend")));
            }
        }
        assert_eq!(app.stop(), Exit::Stopped);
        std::fs::read_to_string(&session).expect("the session was written")
    };
    let plain = record("plain.jsonl", false);
    let resent = record("resent.jsonl", true);
    assert_eq!(resent, plain, "a resend left something in the recording");
    let views = resent.lines().filter(|l| l.contains(r#""kind":"view""#)).count();
    assert_eq!(views, events.len(), "{resent}");
    let session = dir.join("resent.jsonl");
    let (out, err, code) = helix(&["replay", "examples/apps/stopwatch.helix", session.to_str().unwrap(), "--engines"], &[], root());
    assert_eq!(code, Some(0), "out:\n{out}\nerr:\n{err}");
    assert!(out.contains("note: this is the program that was recorded"), "{out}");
    assert!(out.contains(&format!("replayed {views} events: {views} of {views} screens identical")), "{out}");
    assert!(out.contains("(3 engines agree)"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `resend` once the app has ended is `Err(Stopped)`, as `send` is: after the program ended by
/// itself, and after a panic ended it. (After `stop` there is no `App` to call it on: `stop` takes
/// it, and `App::resend`'s docs hold a `compile_fail` example that says so.)
#[test]
fn resend_after_the_app_ended_is_stopped() {
    let _one = one_at_a_time();
    let app = App::start(Config::new(Program::source("done.helix", "x = 1\n"), |_: &str| {})).unwrap();
    while app.is_running() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.resend(), Err(helix::embed::Stopped));
    assert_eq!(app.stop(), Exit::Finished);

    let app = App::start(Config::new(stopwatch(), |_: &str| panic!("the renderer fell over"))).expect("the app starts");
    while app.is_running() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.resend(), Err(helix::embed::Stopped));
    assert_eq!(app.stop(), Exit::Panicked("the renderer fell over".to_string()));
}

// --- Panics, errors and the lifecycle. --------------------------------------------------------

/// A panic in the runtime's thread — here in the host's own frame callback, which the runtime
/// calls from inside its loop, with the interpreter's frames below it — is caught at the
/// thread's boundary and reported as `Exit::Panicked` with its message; the host goes on, and
/// the process is free for the next app. The same for the output callback. (This test binary,
/// like any host that wants the catch, is built with `panic = "unwind"`.)
#[test]
fn a_panic_in_the_runtime_is_an_exit_not_a_crash() {
    let _one = one_at_a_time();
    const { assert!(!cfg!(panic = "abort"), "this host must unwind for the runtime to catch a panic") };
    let app = App::start(Config::new(stopwatch(), |_: &str| panic!("the renderer fell over"))).expect("the app starts");
    while app.is_running() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.stop(), Exit::Panicked("the renderer fell over".to_string()));

    let printing = Config {
        on_output: Box::new(|_, text| panic!("the log sink fell over on {text:?}")),
        ..Config::new(Program::source("loud.helix", "print(\"hello\")\n"), |_: &str| {})
    };
    let app = App::start(printing).expect("the script starts");
    while app.is_running() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.stop(), Exit::Panicked("the log sink fell over on \"hello\\n\"".to_string()));

    let (on_frame, rx) = frames_into();
    let after = App::start(Config::new(stopwatch(), on_frame)).expect("an app starts after one that panicked");
    next_frame(&rx, "the screen after a panic");
    assert_eq!(after.stop(), Exit::Stopped);
}

/// D3: a program that does not load is `start`'s error, as the command line prints it, and
/// nothing runs; one that fails while running ends with `Exit::Failed`; one that is not an app
/// runs to its end, after which sending to it is an error.
#[test]
fn a_program_that_fails_to_load_is_starts_error_and_one_that_fails_is_its_exit() {
    let _one = one_at_a_time();
    let start = |name: &str, text: &str| App::start(Config::new(Program::source(name, text), |_: &str| {}));
    let Err(StartError::Program(why)) = start("broken.helix", "x = (1 +\n") else { panic!("a syntax error started") };
    assert!(why.starts_with("error: ") && why.contains("broken.helix:"), "{why}");
    let Err(StartError::Program(why)) = start("typed.helix", "fn f(x: Int) = x\ny = f(\"a\")\n") else { panic!("a type error started") };
    assert!(why.contains("typed.helix:2:"), "{why}");
    let Err(StartError::Program(why)) = App::start(Config { args: vec!["--nope".into()], ..Config::new(stopwatch(), |_: &str| {}) }) else {
        panic!("an argument `fn main` does not take started")
    };
    assert!(why.contains("`main` has no parameter `nope`"), "{why}");
    let Err(StartError::Program(why)) = start("imports.helix", "import lib.helpers\nprint(1)\n") else { panic!("a file was imported") };
    assert!(why.contains("lib.helpers"), "a program handed over as text imports no file: {why}");

    let (exit, _) = run_script("fails.helix", "t = clock_monotonic()\nx = if t >= 0.0 then raise(\"it failed\") else 0\nprint(x)\n");
    let Exit::Failed(text) = exit else { panic!("{exit:?}") };
    assert!(text.starts_with("error: ") && text.contains("fails.helix:"), "{text}");

    let app = App::start(Config::new(Program::source("done.helix", "x = 1\n"), |_: &str| {})).unwrap();
    while app.is_running() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.send(Event::from_json(r#"{"msg":"late"}"#).unwrap()).is_err(), "an event to an app that ended");
    assert_eq!(app.model(Duration::from_millis(100)), Err(ModelError::Stopped));
    assert_eq!(app.stop(), Exit::Finished);
    assert!(Event::from_json("[1]").is_err() && Event::from_json("{").is_err(), "an event is a JSON object");
}

/// The program's output goes to the host, in the pieces the command line writes: concatenated,
/// one stream is the command line's stdout, the other its stderr. None of it reaches this
/// process's own streams.
#[test]
fn output_goes_to_the_host_as_the_command_line_writes_it() {
    let _one = one_at_a_time();
    let program = "print(\"a\", 1)\nwrite(\"b\")\nemit(2)\nelog(\"c\")\nprint([1, 2])\nprint({x: 1.5})\n";
    let dir = scratch("output");
    std::fs::write(dir.join("out.helix"), program).unwrap();
    let (cli_out, cli_err, code) = helix(&["run", "out.helix"], &[], &dir);
    assert_eq!(code, Some(0));
    let (exit, said) = run_script("out.helix", program);
    assert_eq!(exit, Exit::Finished);
    assert_eq!(stream_of(&said, Stream::Out), cli_out);
    assert_eq!(stream_of(&said, Stream::Err), cli_err);
    let pieces: Vec<(Stream, String)> = said.lock().unwrap().clone();
    assert_eq!(pieces[0], (Stream::Out, "a 1\n".to_string()));
    assert_eq!(pieces[1], (Stream::Out, "b".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// What an embedded runtime does not have, whatever it is granted: a listener (`listen` is
/// refused before any grant is read), a standard input (`read_int` is an error, not a read of the
/// host's), and a dependency fetched at run time (a `url` dependency is refused while loading).
#[test]
fn an_embedded_app_has_no_listener_no_stdin_and_fetches_nothing() {
    let _one = one_at_a_time();
    let (exit, said) = run_script("plain.helix", "l = try listen(18975)\nprint(l.error)\nn = try read_int()\nprint(n.error)\n");
    assert_eq!(exit, Exit::Finished);
    assert_eq!(
        stream_of(&said, Stream::Out),
        "an embedded app opens no port, so `listen` is not available in it\nan embedded app has no standard input, so `read_int` cannot read one\n"
    );

    let dir = scratch("urldep");
    std::fs::write(
        dir.join("helix.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nfar = {{ url = \"https://example.invalid/far.tar.gz\", sha256 = \"{}\" }}\n", "a".repeat(64)),
    )
    .unwrap();
    std::fs::write(dir.join("app.helix"), "print(1)\n").unwrap();
    let r = App::start(Config::new(Program::File(dir.join("app.helix")), |_: &str| {}));
    let Err(StartError::Program(why)) = r else { panic!("a `url` dependency loaded: {:?}", r.err()) };
    assert!(why.contains("dependency `far` is a `url` source, and an embedded app fetches no dependency"), "{why}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// D4: the `[capabilities]` ceiling is write-once like the authority. Once an app without one
/// has run in this process, a program that declares one is refused, not run under the first's.
#[test]
fn a_program_whose_ceiling_differs_from_the_first_apps_is_refused() {
    let _one = one_at_a_time();
    // Whatever ran before, an app with no ceiling runs now (it installs "none" if nothing has).
    let (exit, said) = run_script("first.helix", "print(1)\n");
    assert_eq!((exit, stream_of(&said, Stream::Out)), (Exit::Finished, "1\n".to_string()));
    let dir = scratch("ceiling");
    std::fs::write(dir.join("helix.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[capabilities]\nfs = \"read\"\n").unwrap();
    std::fs::write(dir.join("app.helix"), "print(2)\n").unwrap();
    let r = App::start(Config::new(Program::File(dir.join("app.helix")), |_: &str| {}));
    let Err(StartError::Refused(why)) = r else { panic!("a program with another ceiling started: {:?}", r.err()) };
    assert!(why.contains("ceiling"), "{why}");
    // A file with no manifest has no ceiling either, and runs.
    std::fs::remove_file(dir.join("helix.toml")).unwrap();
    let (on_output, said) = output_into();
    let app = App::start(Config { on_output, ..Config::new(Program::File(dir.join("app.helix")), |_: &str| {}) }).expect("a file without a manifest starts");
    while app.is_running() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.stop(), Exit::Finished);
    assert_eq!(stream_of(&said, Stream::Out), "2\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The lifecycle's minimum (ADR 0069 D3, "Lifecycle"): the host reads the model while the app
/// runs (`App::model`), and a later process's app starts from it (`Config::restore`): its first
/// frame is the kept screen. A kept model that is not JSON, or that the view cannot draw, leaves
/// `init`, and the app says why.
#[test]
fn a_kept_model_restores_the_app_in_a_new_start() {
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(stopwatch(), on_frame)).expect("the stopwatch starts");
    let first = next_frame(&rx, "the first screen");
    for e in [r#"{"msg":"tick","value":1000.0}"#, r#"{"msg":"tick","value":1001.25}"#] {
        app.send(Event::from_json(e).unwrap()).unwrap();
    }
    next_frame(&rx, "the clock");
    app.send(Event::from_json(r#"{"mods":"","msg":"lap","value":null}"#).unwrap()).unwrap();
    next_frame(&rx, "the lap");
    let kept = app.model(Duration::from_secs(60)).expect("the model");
    let model: serde_json::Value = serde_json::from_str(&kept).expect("JSON");
    assert_eq!(model["laps"], serde_json::json!([1.25]), "{kept}");
    assert_eq!(app.stop(), Exit::Stopped);

    // The restored start is recorded: the session begins from the restored model, so it replays.
    let dir = scratch("restore");
    let session = dir.join("restored.jsonl");
    let (on_frame, rx) = frames_into();
    let restored = App::start(Config { restore: Some(kept), record: Some(session.clone()), ..Config::new(stopwatch(), on_frame) }).expect("a restored start");
    let screen = next_frame(&rx, "the restored screen");
    assert!(screen.contains("Lap 1") && screen.contains("00:01.25"), "{screen}");
    restored.send(Event::from_json(r#"{"mods":"","msg":"lap","value":null}"#).unwrap()).unwrap();
    assert!(next_frame(&rx, "a second lap").contains("Lap 2"));
    assert_eq!(restored.stop(), Exit::Stopped);
    let (out, err, code) = helix(&["replay", "examples/apps/stopwatch.helix", session.to_str().unwrap()], &[], root());
    assert_eq!(code, Some(0), "out:\n{out}\nerr:\n{err}");
    assert!(out.contains("replayed 1 event: 1 of 1 screens identical"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);

    let (on_output, said) = output_into();
    let (on_frame, rx) = frames_into();
    let bad = App::start(Config { restore: Some("{laps".into()), on_output, ..Config::new(stopwatch(), on_frame) }).expect("a start with a broken model");
    assert_eq!(next_frame(&rx, "the screen of init"), first, "a broken kept model leaves init");
    assert_eq!(bad.stop(), Exit::Stopped);
    assert!(stream_of(&said, Stream::Err).contains("restore: the host's kept model is not JSON"), "{:?}", said.lock().unwrap());
}

// --- Idle: the loop sleeps until something is due. --------------------------------------------

/// The runtime thread's voluntary context switches so far (Linux; `None` elsewhere): each is a
/// time it went to sleep, so their difference over a window counts its wake-ups.
fn runtime_wakeups() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let tasks = std::fs::read_dir("/proc/self/task").ok()?;
    tasks.flatten().find_map(|t| {
        let comm = std::fs::read_to_string(t.path().join("comm")).ok()?;
        if comm.trim() != "helix-app" {
            return None;
        }
        let status = std::fs::read_to_string(t.path().join("status")).ok()?;
        status.lines().find_map(|l| l.strip_prefix("voluntary_ctxt_switches:")).and_then(|v| v.trim().parse().ok())
    })
}

/// An app with no timer running sleeps until its host does something: no wake-up a second, as
/// the loop's wait over a socket has (to notice a closed client), because the host's link wakes
/// the wait itself (ADR 0069 D3). And it still wakes, at once, for each thing that is its
/// business: an event, the host's question, its own timer, and `stop`.
#[test]
fn an_idle_app_sleeps_until_an_event_a_question_a_timer_or_stop_wakes_it() {
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(stopwatch(), on_frame)).expect("the stopwatch starts");
    next_frame(&rx, "the first screen");
    // Idle: a stopped stopwatch asks for no timer.
    std::thread::sleep(Duration::from_millis(300));
    if let Some(before) = runtime_wakeups() {
        std::thread::sleep(Duration::from_millis(3500));
        let after = runtime_wakeups().expect("the runtime thread");
        assert!(after - before <= 1, "an idle app woke {} times in 3.5 s", after - before);
    }
    // An event wakes it: `start` is drawn, and starts the stopwatch's own timer (every 50 ms),
    // which wakes it again and again.
    let t = std::time::Instant::now();
    app.send(Event::from_json(r#"{"mods":"","msg":"start","value":null}"#).unwrap()).unwrap();
    assert!(next_frame(&rx, "start").contains("Stop"));
    assert!(t.elapsed() < Duration::from_secs(5), "an event took {:?}", t.elapsed());
    for i in 0..3 {
        next_frame(&rx, &format!("tick {i}"));
    }
    app.send(Event::from_json(r#"{"mods":"","msg":"stop","value":null}"#).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let _ = rx.try_iter().count();
    // The host's question wakes it while it sleeps.
    std::thread::sleep(Duration::from_millis(1500));
    let t = std::time::Instant::now();
    let model = app.model(Duration::from_secs(10)).expect("the model");
    assert!(model.contains("\"running\":false"), "{model}");
    assert!(t.elapsed() < Duration::from_secs(1), "a question took {:?}", t.elapsed());
    // And `stop` wakes it.
    std::thread::sleep(Duration::from_millis(1500));
    let t = std::time::Instant::now();
    assert_eq!(app.stop(), Exit::Stopped);
    assert!(t.elapsed() < Duration::from_secs(1), "stop took {:?}", t.elapsed());
}

/// A timer longer than a second fires when it is due, not before, now that nothing else wakes
/// the loop in between; and a host that lets go of its app without `stop` (dropping it, which
/// closes the link) is not left waiting on a sleeping loop.
#[test]
fn a_long_timer_fires_when_due_and_a_dropped_app_ends_at_once() {
    let _one = one_at_a_time();
    let src = r#"
import std.ui
spec = {
  title: "Slow clock",
  init: {ticks: 0},
  update: (m, e) => if e.msg == "tick" then {...m, ticks: m.ticks + 1} else m,
  view: (m) => ui.el("p", {}, [ui.text("{m.ticks}")]),
  subscriptions: (m) => [ui.every(1300, "tick")],
}
fn main() = ui.app(spec)
"#;
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(Program::source("slow.helix", src), on_frame)).expect("the app starts");
    next_frame(&rx, "the first screen");
    let t = std::time::Instant::now();
    assert!(next_frame(&rx, "tick 1").contains("\"1\""));
    let first = t.elapsed();
    assert!(next_frame(&rx, "tick 2").contains("\"2\""));
    let second = t.elapsed() - first;
    // Due 1.3 s apart (a tick that fell behind fires once and is rescheduled from then).
    assert!(first <= Duration::from_millis(2000), "the first tick came after {first:?}");
    assert!(second >= Duration::from_millis(1200) && second <= Duration::from_millis(2600), "the second tick came {second:?} after the first");
    // Dropping the app is `stop`: the thread is joined, and the frames' sender with it.
    let t = std::time::Instant::now();
    drop(app);
    assert!(t.elapsed() < Duration::from_secs(1), "dropping the app took {:?}", t.elapsed());
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Err(RecvTimeoutError::Disconnected));
}

/// A second start in one process — a host that stops its app in the background and restores it
/// in the foreground — reads the standard library the first start parsed and kept, and its
/// screens are the same bytes: the first frame, and the patch an event sends.
#[test]
fn a_second_start_in_a_process_sends_the_same_frames() {
    let _one = one_at_a_time();
    let mut runs = Vec::new();
    for _ in 0..2 {
        let (on_frame, rx) = frames_into();
        let app = App::start(Config::new(stopwatch(), on_frame)).expect("the stopwatch starts");
        let first = next_frame(&rx, "the first screen");
        app.send(Event::from_json(r#"{"mods":"","msg":"lap","value":null}"#).unwrap()).unwrap();
        let lap = next_frame(&rx, "a lap");
        assert_eq!(app.stop(), Exit::Stopped);
        runs.push((first, lap));
    }
    assert_eq!(runs[0], runs[1], "a second start drew something else");
}

/// An app whose screen does not depend on the theme, following the device's appearance.
const FOLLOWS_THE_DEVICE: &str = r#"import std.ui

fn update(m, e) = match e.msg {
  "env" => {...m, theme: e.value.get("theme") ?? m.theme},
  "same" => m,
  _ => m,
}

fn main() = ui.app({title: "Follows", init: {theme: "dark"}, update: update,
  view: (m) => ui.el("p", {}, [ui.text("The same words in either theme")]),
  theme: (m) => m.theme, subscriptions: (m) => [ui.environment("env")]})
"#;

fn theme_of(frame: &str) -> String {
    let f: serde_json::Value = serde_json::from_str(frame).expect("a frame is JSON");
    f["theme"].as_str().expect("every frame names its theme").to_string()
}

#[test]
fn a_change_of_theme_alone_reaches_the_host() {
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(Program::source("follows.helix", FOLLOWS_THE_DEVICE), on_frame)).expect("it starts");
    let send = |e: &str| app.send(Event::from_json(e).expect("an event")).expect("the app runs");
    let env = |theme: &str| format!(r#"{{"environment":{{"theme":"{theme}","reduced_motion":false,"pointer":"coarse"}}}}"#);
    assert_eq!(theme_of(&next_frame(&rx, "the first screen")), "dark");

    // The device turns light: no element changes, but the page must, so a frame carries it.
    send(&env("light"));
    let light = next_frame(&rx, "the light theme");
    assert_eq!(theme_of(&light), "light", "{light}");
    assert!(serde_json::from_str::<serde_json::Value>(&light).unwrap()["ops"].as_array().unwrap().is_empty(), "nothing but the theme changed: {light}");

    // Dark again; then an event that changes nothing sends nothing, and the next change arrives
    // next (no frame was owed for the round that changed nothing).
    send(&env("dark"));
    assert_eq!(theme_of(&next_frame(&rx, "the dark theme")), "dark");
    send(r#"{"msg":"same","value":null,"mods":""}"#);
    send(&env("light"));
    assert_eq!(theme_of(&next_frame(&rx, "light again")), "light");
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "no frame for the round that changed nothing");
    assert_eq!(app.stop(), Exit::Stopped);
}

// --- The device: the environment at start, and the lifecycle (ADR 0075). ----------------------

/// The device's environment as a host reports it.
fn device(theme: &str) -> Environment {
    Environment::from_json(&format!(r#"{{"theme":"{theme}","reduced_motion":false,"pointer":"coarse","safe_area":{{"top":47,"right":0,"bottom":34,"left":0}}}}"#)).expect("an environment")
}

/// `Config::environment` (ADR 0075): an app whose theme follows the device draws its FIRST frame
/// in the device's theme — the frame an app whose `init` was already light draws, byte for byte —
/// and no second frame follows to correct it. A report of the same environment afterwards
/// changes nothing; a change is a frame, as before. An app that does not listen draws what it
/// draws without one. The session replays, on the three engines.
#[test]
fn the_first_frame_follows_the_environment_the_host_gave_at_start() {
    let _one = one_at_a_time();
    let dir = scratch("environment");
    let session = dir.join("follows.jsonl");
    let (on_frame, rx) = frames_into();
    let app = App::start(Config {
        environment: Some(device("light")),
        record: Some(session.clone()),
        ..Config::new(Program::source("follows.helix", FOLLOWS_THE_DEVICE), on_frame)
    })
    .expect("it starts");
    let first = next_frame(&rx, "the first screen");
    assert_eq!(theme_of(&first), "light", "{first}");
    assert!(whole(&first), "the first frame is the whole screen: {first}");
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err(), "no second frame: the first was already right");
    // The same report again: heard already, so nothing.
    app.send(Event::environment(&device("light"))).unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "the environment it started with, again: no frame");
    // A change is a frame, as before.
    app.send(Event::environment(&device("dark"))).unwrap();
    assert_eq!(theme_of(&next_frame(&rx, "the dark theme")), "dark");
    assert_eq!(app.stop(), Exit::Stopped);

    // The frame of an app whose model was light from the start: the same bytes.
    let (on_frame, rx) = frames_into();
    let light = FOLLOWS_THE_DEVICE.replace(r#"init: {theme: "dark"}"#, r#"init: {theme: "light"}"#);
    let app = App::start(Config::new(Program::source("follows.helix", light), on_frame)).expect("it starts");
    assert_eq!(next_frame(&rx, "a light start"), first, "the first frame is the one a light init draws");
    assert_eq!(app.stop(), Exit::Stopped);

    // Without it, the theme the app chose: dark.
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(Program::source("follows.helix", FOLLOWS_THE_DEVICE), on_frame)).expect("it starts");
    assert_eq!(theme_of(&next_frame(&rx, "no environment")), "dark");
    assert_eq!(app.stop(), Exit::Stopped);

    // An app that does not listen: the same first frame with or without it.
    let mut firsts = Vec::new();
    for environment in [None, Some(device("dark"))] {
        let (on_frame, rx) = frames_into();
        let app = App::start(Config { environment, ..Config::new(stopwatch(), on_frame) }).expect("the stopwatch starts");
        firsts.push(next_frame(&rx, "the stopwatch"));
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "nothing follows");
        assert_eq!(app.stop(), Exit::Stopped);
    }
    assert_eq!(firsts[0], firsts[1], "an app that does not listen is not touched by it");

    // The environment it started with is an event in the session, before the first screen.
    let tape = std::fs::read_to_string(&session).expect("the session");
    let events: Vec<serde_json::Value> =
        tape.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|e: &serde_json::Value| e["kind"] == "event").collect();
    assert_eq!(events.len(), 2, "the environment at start, and its change:\n{tape}");
    let first_event = events[0]["event"].to_string();
    assert!(first_event.contains(r#"["msg","env"]"#) && first_event.contains(r#"["theme","light"]"#), "{tape}");
    let file = dir.join("follows.helix");
    std::fs::write(&file, FOLLOWS_THE_DEVICE).unwrap();
    let (out, err, code) = helix(&["replay", file.to_str().unwrap(), session.to_str().unwrap(), "--engines"], &[], root());
    assert_eq!(code, Some(0), "out:\n{out}\nerr:\n{err}");
    assert!(out.contains("replayed 2 events: 1 of 1 screens identical") && out.contains("(3 engines agree)"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stopwatch that stops ticking while it is not shown: it lists its timer only while its model
/// says it is shown (ADR 0075: the runtime pauses nothing by itself).
const SHOWN_ONLY: &str = r#"import std.ui

fn update(m, e) = match e.msg {
  "life" => {...m, shown: e.value == "foreground", heard: m.heard.concat([e.value])},
  "tick" => {...m, ticks: m.ticks + 1},
  _ => m,
}

fn main() = ui.app({title: "Shown", init: {shown: true, ticks: 0, heard: []}, update: update,
  view: (m) => ui.el("p", {}, [ui.text("{m.heard.join(",")}")]),
  subscriptions: (m) => (if m.shown then [ui.every(40, "tick")] else []).concat([ui.lifecycle("life")])})
"#;

/// `Event::lifecycle` (ADR 0075): it reaches `update` as `{msg, value: "background"}` in order
/// with the events around it, once per change; an app that derives its timers from it stops
/// ticking in the background and starts again in the foreground; the model the host keeps after
/// it has heard it. An app that does not listen runs nothing for it and sends no frame. A state
/// that is not one of the two is refused, and said.
#[test]
fn a_lifecycle_report_reaches_update_and_an_app_that_does_not_listen_sends_no_frame() {
    let _one = one_at_a_time();
    assert_eq!(Event::lifecycle(Lifecycle::Background).as_json(), r#"{"environment":{"lifecycle":"background"}}"#);
    assert_eq!(Event::lifecycle(Lifecycle::Foreground).as_json(), r#"{"environment":{"lifecycle":"foreground"}}"#);
    assert_eq!(Event::environment(&device("dark")).as_json(), format!(r#"{{"environment":{}}}"#, device("dark").as_json()));
    assert!(Environment::from_json("[1]").is_err() && Environment::from_json("{theme").is_err());

    let (on_output, said) = output_into();
    let (on_frame, rx) = frames_into();
    let app = App::start(Config { on_output, ..Config::new(Program::source("shown.helix", SHOWN_ONLY), on_frame) }).expect("it starts");
    next_frame(&rx, "the first screen");
    // Shown: it ticks (its view does not show the ticks, so only the model says).
    std::thread::sleep(Duration::from_millis(300));
    let ticks = |app: &App| -> i64 {
        let m: serde_json::Value = serde_json::from_str(&app.model(Duration::from_secs(30)).unwrap()).unwrap();
        m["ticks"].as_i64().unwrap()
    };
    assert!(ticks(&app) >= 2, "it ticks while shown");
    // To the background: heard, drawn, and kept in the model read after it.
    app.send(Event::lifecycle(Lifecycle::Background)).unwrap();
    let kept = app.model(Duration::from_secs(30)).unwrap();
    assert!(kept.contains(r#""shown":false"#) && kept.contains(r#""heard":["background"]"#), "{kept}");
    let f = next_frame(&rx, "background");
    assert!(f.contains("background"), "{f}");
    // Its timer is gone: the ticks stand still.
    let before = ticks(&app);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(ticks(&app), before, "no tick in the background");
    // The same state again: nothing.
    app.send(Event::lifecycle(Lifecycle::Background)).unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "the same state again is no event");
    // A state it does not know: refused, said, never heard.
    app.send(Event::from_json(r#"{"environment":{"lifecycle":"paused"}}"#).unwrap()).unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    // Back: heard, and the ticks run again.
    app.send(Event::lifecycle(Lifecycle::Foreground)).unwrap();
    assert!(next_frame(&rx, "foreground").contains("background,foreground"));
    std::thread::sleep(Duration::from_millis(300));
    assert!(ticks(&app) > before, "it ticks again in the foreground");
    assert_eq!(app.stop(), Exit::Stopped);
    let err = stream_of(&said, Stream::Err);
    assert!(err.contains(r#"a lifecycle report is "foreground" or "background", not "paused""#), "{err}");

    // The stopwatch does not listen: no frame, and the next event's frame is the next one.
    let (on_frame, rx) = frames_into();
    let app = App::start(Config::new(stopwatch(), on_frame)).expect("the stopwatch starts");
    let first = next_frame(&rx, "the first screen");
    app.send(Event::lifecycle(Lifecycle::Background)).unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "an app that does not listen sends no frame");
    app.send(Event::from_json(r#"{"mods":"","msg":"lap","value":null}"#).unwrap()).unwrap();
    assert!(next_frame(&rx, "a lap").contains("Lap 1"));
    assert_eq!(app.resend(), Ok(()));
    let again = next_frame(&rx, "the whole screen");
    assert!(again.contains("Lap 1") && first != again);
    assert_eq!(app.stop(), Exit::Stopped);
}

/// A session with the lifecycle in it replays: the reports `update` heard are events like any
/// other, on the three engines.
#[test]
fn a_session_with_lifecycle_events_replays() {
    let _one = one_at_a_time();
    let dir = scratch("lifecycle_replay");
    let session = dir.join("shown.jsonl");
    // Without the timer, so the session holds only what the host did.
    let src = SHOWN_ONLY.replace("[ui.every(40, \"tick\")]", "[]");
    let (on_frame, rx) = frames_into();
    let app = App::start(Config { record: Some(session.clone()), ..Config::new(Program::source("shown.helix", src.clone()), on_frame) }).expect("it starts");
    next_frame(&rx, "the first screen");
    for (state, n) in [(Lifecycle::Foreground, 1), (Lifecycle::Background, 1), (Lifecycle::Background, 0), (Lifecycle::Foreground, 1)] {
        app.send(Event::lifecycle(state)).unwrap();
        for _ in 0..n {
            next_frame(&rx, "a state");
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(app.stop(), Exit::Stopped);
    let tape = std::fs::read_to_string(&session).unwrap();
    assert_eq!(tape.lines().filter(|l| l.contains(r#""kind":"event""#)).count(), 3, "{tape}");
    let file = dir.join("shown.helix");
    std::fs::write(&file, &src).unwrap();
    let (out, err, code) = helix(&["replay", file.to_str().unwrap(), session.to_str().unwrap(), "--engines"], &[], root());
    assert_eq!(code, Some(0), "out:\n{out}\nerr:\n{err}");
    assert!(out.contains("replayed 3 events: 3 of 3 screens identical") && out.contains("(3 engines agree)"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}
