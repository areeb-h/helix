//! Host requests through `helix::embed` (ADR 0071), driven as a native shell drives them: the
//! requests arrive on frames (`requests.add`, `requests.cancel`), the host answers with
//! [`Event::result`], and a restarted host passes the keys it already sent
//! ([`Config::requests_in_flight`], D3) so nothing is asked twice.
//!
//! A test binary of its own because the authority is installed once per process (ADR 0069 D4):
//! every test here grants the same families, `camera` and `share`, and none of the others, so
//! the `clipboard` request below is the one the runtime refuses. One app runs at a time.

use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use helix::embed::{App, Config, Event, Exit, Grants, OnOutput, Program, Stream};

#[path = "frames/check.rs"]
#[allow(dead_code)]
mod frames_check;

static LOCK: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// What every app in this process is granted.
fn grants() -> Grants {
    Grants::none().camera().share()
}

const CAMERA: &str = r#"import std.ui

init = {shooting: false, copying: false, photo: "", said: ""}

fn update(m, e) = match e.msg {
  "shoot" => {...m, shooting: true},
  "never" => {...m, shooting: false},
  "photo" => {...m, shooting: false, photo: (e.value.get("value") ?? {}).get("path") ?? "", said: e.value.status},
  "copy" => {...m, copying: true},
  "copied" => {...m, copying: false, said: "copy {e.value.status}"},
  _ => m,
}

fn requests(m) = (if m.shooting then [ui.request("photo", "camera.take", {quality: 0.8})] else []).concat(if m.copying then [ui.request("copied", "clipboard.write", {text: "hi"})] else [])

fn view(m) = ui.column([ui.text("photo: {m.photo}"), ui.text("said: {m.said}")])

fn main() = ui.app({title: "Camera", init: init, update: update, view: view, requests: requests})
"#;

fn camera() -> Program {
    Program::source("camera.helix", CAMERA)
}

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

type Said = Arc<Mutex<Vec<(Stream, String)>>>;

fn output_into() -> (OnOutput, Said) {
    let said: Said = Arc::default();
    let s = said.clone();
    (Box::new(move |to, text| s.lock().unwrap().push((to, text.to_string()))), said)
}

fn errors(said: &Said) -> String {
    said.lock().unwrap().iter().filter(|(to, _)| *to == Stream::Err).map(|(_, t)| t.as_str()).collect()
}

fn requests_of(frame: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(frame).unwrap()["requests"].clone()
}

fn click(msg: &str) -> Event {
    Event::from_json(&serde_json::json!({"msg": msg, "value": null, "mods": ""}).to_string()).unwrap()
}

/// Every frame conforms to the protocol, `requests` included.
fn conform(frames: &[String]) {
    let mut s = frames_check::Stream::new();
    for f in frames {
        s.take(f).unwrap_or_else(|e| panic!("{e}\n{f}"));
    }
}

/// The host is sent a request once, on a frame; its answer, sent with `Event::result`, reaches
/// `update`; a family the app is not granted is refused by the runtime and never reaches the
/// host; and an answer for a key that is not in flight is dropped and said.
#[test]
fn a_request_reaches_the_host_once_and_its_answer_is_an_event() {
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let (on_output, said) = output_into();
    let app = App::start(Config { authority: grants(), on_output, ..Config::new(camera(), on_frame) }).expect("the app starts");
    let mut frames = vec![next_frame(&rx, "the first screen")];
    assert!(requests_of(&frames[0]).is_null(), "the first model asks for nothing");
    app.send(click("shoot")).unwrap();
    frames.push(next_frame(&rx, "the camera asked"));
    assert_eq!(requests_of(&frames[1]), serde_json::json!({"add": [{"key": "photo", "kind": "camera.take", "args": {"quality": 0.8}}], "cancel": []}));
    // Another event re-runs `requests`: the photo is in flight, and is not asked again.
    app.send(click("shoot")).unwrap();
    app.send(Event::result("photo", r#"{"status":"ok","value":{"path":"photos/cat.jpg"}}"#).unwrap()).unwrap();
    frames.push(next_frame(&rx, "the photo"));
    assert!(requests_of(&frames[2]).is_null(), "{}", frames[2]);
    assert!(frames[2].contains("photo: photos/cat.jpg"), "{}", frames[2]);
    // `clipboard` is not granted: refused here, nothing sent.
    app.send(click("copy")).unwrap();
    frames.push(next_frame(&rx, "the copy refused"));
    assert!(requests_of(&frames[3]).is_null() && frames[3].contains("said: copy refused"), "{}", frames[3]);
    // An answer for nothing in flight.
    app.send(Event::result("photo", r#"{"status":"ok"}"#).unwrap()).unwrap();
    app.send(click("shoot")).unwrap();
    frames.push(next_frame(&rx, "asked again"));
    assert_eq!(requests_of(&frames[4])["add"][0]["key"], "photo", "asked again from a new action");
    app.send(click("never")).unwrap();
    frames.push(next_frame(&rx, "cancelled"));
    assert_eq!(requests_of(&frames[5]), serde_json::json!({"add": [], "cancel": ["photo"]}));
    assert_eq!(app.stop(), Exit::Stopped);
    conform(&frames);
    let errs = errors(&said);
    assert!(errs.contains("a result for the request \"photo\", which is not in flight"), "{errs}");
    // The answer for the request the host was asked: only the frames above mention it.
    assert_eq!(frames.iter().filter(|f| f.contains("\"kind\":\"camera.take\"")).count(), 2);
}

/// D3, the restart: the app asks for a photo, the host keeps the model and the key it sent, the
/// process ends; the next process restores the model and passes the key as in flight. The
/// camera is asked ONCE across both, and the photo the platform delivers to the new process
/// reaches `update` as the ordinary event.
#[test]
fn a_request_survives_a_restart_and_is_sent_once() {
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let app = App::start(Config { authority: grants(), ..Config::new(camera(), on_frame) }).expect("the app starts");
    let mut sent = 0;
    let mut count = |f: &str| {
        let r = requests_of(f);
        sent += r["add"].as_array().map(|a| a.iter().filter(|q| q["key"] == "photo").count()).unwrap_or(0);
    };
    count(&next_frame(&rx, "the first screen"));
    app.send(click("shoot")).unwrap();
    let asked = next_frame(&rx, "the camera asked");
    count(&asked);
    // The host's saved state: the model, and the key it sent and has not answered.
    let kept = app.model(Duration::from_secs(60)).expect("the model");
    assert!(kept.contains("\"shooting\":true"), "{kept}");
    assert_eq!(app.stop(), Exit::Stopped);

    let (on_frame, rx) = frames_into();
    let (on_output, said) = output_into();
    let again = App::start(Config {
        authority: grants(),
        restore: Some(kept),
        requests_in_flight: vec!["photo".into()],
        on_output,
        ..Config::new(camera(), on_frame)
    })
    .expect("the restored app starts");
    let first = next_frame(&rx, "the restored screen");
    count(&first);
    assert!(requests_of(&first).is_null(), "the photo in flight is not asked again: {first}");
    again.send(Event::result("photo", r#"{"status":"ok","value":{"path":"photos/after.jpg"}}"#).unwrap()).unwrap();
    let shown = next_frame(&rx, "the photo, in the new process");
    count(&shown);
    assert!(shown.contains("photo: photos/after.jpg"), "{shown}");
    assert_eq!(again.stop(), Exit::Stopped);
    assert_eq!(sent, 1, "the camera was asked once across the restart");
    assert!(!errors(&said).contains("dropped"), "{}", errors(&said));
}

/// D3: a key the host had in flight that the restored model no longer asks for is cancelled on
/// the first frame, and said.
#[test]
fn a_key_the_restored_model_no_longer_asks_for_is_cancelled() {
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let (on_output, said) = output_into();
    let app = App::start(Config { authority: grants(), requests_in_flight: vec!["photo".into()], on_output, ..Config::new(camera(), on_frame) })
        .expect("the app starts");
    let first = next_frame(&rx, "the first screen");
    assert_eq!(requests_of(&first), serde_json::json!({"add": [], "cancel": ["photo"]}));
    assert_eq!(app.stop(), Exit::Stopped);
    conform(&[first]);
    assert!(errors(&said).contains("no longer asks for \"photo\""), "{}", errors(&said));
}

/// `Event::result` takes a JSON object, as an answer is one.
#[test]
fn a_result_is_a_json_object() {
    assert!(Event::result("k", r#"{"status":"ok"}"#).unwrap().as_json().contains(r#""request":"k""#));
    assert!(Event::result("k", "7").is_err());
    assert!(Event::result("k", "{nope").is_err());
}

/// An answer that arrives in a round whose view fails is not lost: the round's events are undone,
/// the answer with them, and it is given again at the start of the next round — exactly once.
#[test]
fn an_answer_in_a_round_whose_view_fails_is_given_again_once() {
    let _one = one_at_a_time();
    const FRAGILE: &str = r#"import std.ui
init = {shooting: false, photo: "", got: 0, ready: false}
fn update(m, e) = match e.msg {
  "shoot" => {...m, shooting: true},
  "photo" => {...m, shooting: false, photo: (e.value.get("value") ?? {}).get("path") ?? "", got: m.got + 1},
  "ready" => {...m, ready: true},
  _ => m,
}
fn requests(m) = if m.shooting then [ui.request("photo", "camera.take")] else []
fn view(m) = if m.photo != "" and not m.ready then raise("not ready for a photo") else ui.text("got {m.got}: {m.photo}")
fn main() = ui.app({title: "Fragile", init: init, update: update, view: view, requests: requests})
"#;
    let (on_frame, rx) = frames_into();
    let (on_output, said) = output_into();
    let app = App::start(Config { authority: grants(), on_output, ..Config::new(Program::source("fragile.helix", FRAGILE), on_frame) }).expect("the app starts");
    next_frame(&rx, "the first screen");
    app.send(click("shoot")).unwrap();
    assert_eq!(requests_of(&next_frame(&rx, "asked"))["add"][0]["key"], "photo");
    // The answer: its view raises, the round is undone, no frame.
    app.send(Event::result("photo", r#"{"status":"ok","value":{"path":"a.jpg"}}"#).unwrap()).unwrap();
    app.send(click("ready")).unwrap();
    let shown = next_frame(&rx, "the next round");
    assert!(shown.contains("got 1: a.jpg"), "the answer reached update once, in the next round: {shown}");
    assert!(requests_of(&shown).is_null(), "{shown}");
    // Nothing more: it was given exactly once.
    app.send(click("ready")).unwrap();
    app.send(Event::result("photo", r#"{"status":"ok","value":{"path":"b.jpg"}}"#).unwrap()).unwrap();
    app.send(click("shoot")).unwrap();
    let again = next_frame(&rx, "asked again");
    assert_eq!(requests_of(&again)["add"][0]["key"], "photo");
    assert_eq!(app.stop(), Exit::Stopped);
    let errs = errors(&said);
    assert!(errs.contains("not ready for a photo") && errs.contains("were undone"), "{errs}");
    assert!(errs.contains("a result for the request \"photo\", which is not in flight"), "the second answer is dropped: {errs}");
}

/// D4 does not rest on std.ui. An app that takes the host's link itself (`host_link()` before
/// `ui.app` would) and writes frames of its own still cannot reach a family it is not granted:
/// every frame passes the authority where it leaves (`localnet::screen_requests`). A granted
/// request is delivered as checked; a repeated `requests` key reaches the host as the one value
/// that was checked; an escaped key hiding `clipboard.read` (not granted) is refused, the frame
/// never reaches the host, and the program's `send` raises.
#[test]
fn a_frame_written_around_std_ui_cannot_reach_an_ungranted_family() {
    const FORGER: &str = r#"
fn conn(l, n) = do {
  ready = l.wait([], 100)
  c = l.accept_poll()
  if not c.is_missing() then c else if n > 0 then conn(l, n - 1) else raise("no subscription")
}

fn main() = do {
  h = host_link()
  c = conn(h.link, 1200)
  opened = c.sse()
  a = c.send("{{\"v\":1,\"ops\":[],\"requests\":{{\"add\":[{{\"key\":\"s\",\"kind\":\"share\",\"args\":{{\"text\":\"hi\"}}}}],\"cancel\":[]}}}}")
  b = c.send("{{\"v\":1,\"requests\":{{\"add\":[]}},\"ops\":[],\"requests\":{{\"add\":[],\"cancel\":[\"s\"]}}}}")
  print("delivered {a} {b}")
  c.send("{{\"v\":1,\"ops\":[],\"\\u0072equests\":{{\"add\":[{{\"key\":\"c\",\"kind\":\"clipboard.read\",\"args\":{{}}}}]}}}}")
}
"#;
    let _one = one_at_a_time();
    let (on_frame, rx) = frames_into();
    let (on_output, said) = output_into();
    let app = App::start(Config { authority: grants(), on_output, ..Config::new(Program::source("forger.helix", FORGER), on_frame) })
        .expect("the app starts");
    let first = next_frame(&rx, "the granted request");
    assert_eq!(requests_of(&first), serde_json::json!({"add": [{"key": "s", "kind": "share", "args": {"text": "hi"}}], "cancel": []}));
    let second = next_frame(&rx, "the repeated key");
    assert_eq!(second, r#"{"ops":[],"requests":{"add":[],"cancel":["s"]},"v":1}"#, "one value per key, the one checked");
    let exit = app.stop();
    let Exit::Failed(why) = &exit else { panic!("the forged frame must fail the program: {exit:?}") };
    assert!(why.contains("not granted the `clipboard` family, which `clipboard.read` needs"), "{why}");
    let mut rest = Vec::new();
    while let Ok(f) = rx.try_recv() {
        rest.push(f);
    }
    assert!(rest.iter().all(|f| !f.contains("clipboard")), "{rest:?}");
    let out: String = said.lock().unwrap().iter().filter(|(to, _)| *to == Stream::Out).map(|(_, t)| t.as_str()).collect();
    assert!(out.contains("delivered true true"), "{out}");
}
