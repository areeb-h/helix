//! The app compatibility suite's headless runner (ADR 0077 D2): every `*.scenario.json` in
//! `tests/scenarios/`, run against the app it names through `helix::embed`, as a renderer runs it.
//!
//! The runner plays the page script's part over a mirror of the screen in which every node has
//! an identity, as a DOM node or an Android view has: a node keeps it through `attrs`, `text` and
//! `move`, and `replace` and `insert` make new ones. So "the field being typed into was rebuilt"
//! is visible here, while a frame checker that compares trees by value cannot see it. It resolves
//! targets by what a person sees (an accessible name, a label, a text), sends the events the page
//! would send (`seq`s on edits, honouring `acks`: a focused field owns its value until its last
//! edit is acknowledged, ADR 0055 D6), and checks what a scenario asserts. What it cannot check
//! without layout (`visible`) it reports as skipped.
//!
//! A scenario marked `"xfail": "why"` (or `"xfail": {"headless": "why"}`) must fail here: when it passes, the runner says so and the
//! test fails, so a fixed failure is unmarked in the commit that fixes it.
//!
//! One app runs per process (ADR 0069), so the scenarios run one after another, in one test.
//! `SCENARIO=<name part>` runs only the matching ones.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use helix::embed::{App, Config, Event, Grants, Program, Stream};
use serde_json::{Value, json};

#[path = "frames/check.rs"]
#[allow(dead_code)]
mod frames_check;

const WAIT: Duration = Duration::from_secs(60);

// --- The mirror: the screen as a renderer holds it, each node with its identity. --------------

#[derive(Clone, Debug)]
struct N {
    id: u64,
    /// Empty for a text node.
    tag: String,
    text: String,
    attrs: Vec<(String, String)>,
    kids: Vec<N>,
}

impl N {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    fn is_text(&self) -> bool {
        self.tag.is_empty()
    }
    /// The text a person reads in it, whitespace collapsed.
    fn text_content(&self) -> String {
        fn walk(n: &N, out: &mut String) {
            if n.is_text() {
                out.push_str(&n.text);
            } else if n.attr("aria-hidden") != Some("true") {
                for k in &n.kids {
                    walk(k, out);
                }
            }
        }
        let mut s = String::new();
        walk(self, &mut s);
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }
    fn find(&self, id: u64) -> Option<&N> {
        if self.id == id {
            return Some(self);
        }
        self.kids.iter().find_map(|k| k.find(id))
    }
    /// The tree as a value, attributes sorted: what "the same screen" compares.
    fn shape(&self) -> Value {
        if self.is_text() {
            return json!(self.text);
        }
        let mut a = self.attrs.clone();
        a.sort();
        json!([self.tag, a, self.kids.iter().map(N::shape).collect::<Vec<_>>()])
    }
}

struct Mirror {
    root: Option<N>,
    next: u64,
}

impl Mirror {
    fn build(&mut self, v: &Value) -> N {
        self.next += 1;
        let id = self.next;
        if let Some(t) = v.as_str() {
            return N { id, tag: String::new(), text: t.to_string(), attrs: vec![], kids: vec![] };
        }
        let p = v.as_array().expect("a node");
        let attrs = p[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|kv| (kv[0].as_str().unwrap().to_string(), kv[1].as_str().unwrap().to_string()))
            .collect();
        let kids = p[2].as_array().unwrap().iter().map(|k| self.build(k)).collect();
        N { id, tag: p[0].as_str().unwrap().to_string(), text: String::new(), attrs, kids }
    }

    fn at<'a>(root: &'a mut N, path: &[usize]) -> &'a mut N {
        let mut n = root;
        for &i in path {
            n = &mut n.kids[i];
        }
        n
    }

    /// Apply one operation; returns the identities it made new (built) and dropped.
    fn apply(&mut self, op: &Value) {
        let path: Vec<usize> = op["path"].as_array().unwrap().iter().map(|i| i.as_u64().unwrap() as usize).collect();
        let idx = |k: &str| op[k].as_u64().unwrap() as usize;
        match op["op"].as_str().unwrap() {
            "replace" if path.is_empty() => self.root = Some(self.build(&op["node"])),
            "replace" => {
                let new = self.build(&op["node"]);
                let (last, up) = path.split_last().unwrap();
                Self::at(self.root.as_mut().unwrap(), up).kids[*last] = new;
            }
            "text" => Self::at(self.root.as_mut().unwrap(), &path).text = op["text"].as_str().unwrap().to_string(),
            "attrs" => {
                let n = Self::at(self.root.as_mut().unwrap(), &path);
                for k in op["remove"].as_array().unwrap() {
                    n.attrs.retain(|(a, _)| !a.eq_ignore_ascii_case(k.as_str().unwrap()));
                }
                for kv in op["set"].as_array().unwrap() {
                    let (k, v) = (kv[0].as_str().unwrap(), kv[1].as_str().unwrap());
                    match n.attrs.iter_mut().find(|(a, _)| a.eq_ignore_ascii_case(k)) {
                        Some(slot) => slot.1 = v.to_string(),
                        None => n.attrs.push((k.to_string(), v.to_string())),
                    }
                }
            }
            "insert" => {
                let new = self.build(&op["node"]);
                Self::at(self.root.as_mut().unwrap(), &path).kids.insert(idx("at"), new);
            }
            "remove" => {
                Self::at(self.root.as_mut().unwrap(), &path).kids.remove(idx("at"));
            }
            "move" => {
                let p = Self::at(self.root.as_mut().unwrap(), &path);
                let n = p.kids.remove(idx("from"));
                p.kids.insert(idx("to"), n);
            }
            other => panic!("an operation the protocol does not have: {other}"),
        }
    }
}

// --- Finding what a person names. -----------------------------------------------------------

/// Every node in document order, with its ancestors' "out of reach" state: under `hidden`,
/// `inert`, `aria-hidden="true"` or a closed `<dialog>`.
fn walk<'a>(n: &'a N, hidden: bool, out: &mut Vec<(&'a N, bool, Vec<&'a N>)>, up: &mut Vec<&'a N>) {
    let gone = hidden
        || (!n.is_text()
            && (n.attr("hidden").is_some()
                || n.attr("inert").is_some()
                || n.attr("aria-hidden") == Some("true")
                || (n.tag == "dialog" && n.attr("open").is_none() && n.attr("data-open") != Some("true"))));
    out.push((n, gone, up.clone()));
    up.push(n);
    for k in &n.kids {
        walk(k, gone, out, up);
    }
    up.pop();
}

fn role_of(n: &N) -> String {
    if let Some(r) = n.attr("role") {
        return r.to_string();
    }
    match n.tag.as_str() {
        "button" => "button".into(),
        "a" if n.attr("href").is_some() => "link".into(),
        "textarea" => "textbox".into(),
        "select" => "combobox".into(),
        "input" => match n.attr("type").unwrap_or("text") {
            "checkbox" => "checkbox".into(),
            "radio" => "radio".into(),
            "range" => "slider".into(),
            "button" | "submit" | "reset" => "button".into(),
            _ => "textbox".into(),
        },
        _ => String::new(),
    }
}

/// The same field, as a person sees it: the same kind of control with the same key, id, or
/// message and name.
fn same_field(a: &N, b: &N) -> bool {
    let same = |k: &str| a.attr(k).is_some() && a.attr(k) == b.attr(k);
    a.tag == b.tag && (same("data-key") || same("id") || ((same("data-input") || same("data-change")) && a.attr("aria-label") == b.attr("aria-label") && a.attr("name") == b.attr("name")))
}

fn is_field(n: &N) -> bool {
    matches!(n.tag.as_str(), "textarea" | "select") || (n.tag == "input" && !matches!(n.attr("type").unwrap_or("text"), "checkbox" | "radio" | "button" | "submit" | "reset" | "hidden" | "range"))
}

/// A node's accessible name, as a browser computes it for the cases std.ui and rm produce.
fn name_of(root: &N, n: &N, ups: &[&N]) -> String {
    if let Some(l) = n.attr("aria-label") {
        return l.trim().to_string();
    }
    if let Some(ids) = n.attr("aria-labelledby") {
        let all = nodes(root);
        let t: Vec<String> = ids.split_whitespace().filter_map(|id| all.iter().find(|(m, _, _)| m.attr("id") == Some(id)).map(|(m, _, _)| m.text_content())).collect();
        if !t.is_empty() {
            return t.join(" ");
        }
    }
    if matches!(n.tag.as_str(), "input" | "textarea" | "select") {
        if let Some(id) = n.attr("id")
            && let Some((l, _, _)) = nodes(root).into_iter().find(|(m, _, _)| m.tag == "label" && m.attr("for") == Some(id))
        {
            return l.text_content();
        }
        if let Some(l) = ups.iter().rev().find(|u| u.tag == "label") {
            return l.text_content();
        }
        return n.attr("placeholder").or(n.attr("title")).unwrap_or("").to_string();
    }
    let t = n.text_content();
    if t.is_empty() { n.attr("title").unwrap_or("").to_string() } else { t }
}

fn nodes(root: &N) -> Vec<(&N, bool, Vec<&N>)> {
    let mut out = Vec::new();
    walk(root, false, &mut out, &mut Vec::new());
    out
}

/// The nodes a target names, among those a person can reach.
fn resolve<'a>(root: &'a N, t: &Value) -> Vec<&'a N> {
    let s = |k: &str| t.get(k).and_then(Value::as_str);
    nodes(root)
        .into_iter()
        .filter(|(n, gone, ups)| {
            if *gone || n.is_text() {
                return false;
            }
            let role = role_of(n);
            if let Some(r) = s("role")
                && role != r
            {
                return false;
            }
            if let Some(k) = s("key")
                && n.attr("data-key") != Some(k)
            {
                return false;
            }
            if let Some(id) = s("id")
                && n.attr("id") != Some(id)
            {
                return false;
            }
            if let Some(l) = s("label")
                && (!(is_field(n) || matches!(role.as_str(), "checkbox" | "switch" | "slider" | "radio")) || name_of(root, n, ups) != l)
            {
                return false;
            }
            if let Some(nm) = s("name") {
                let actionable = !role.is_empty() || n.attr("data-click").is_some();
                if !actionable || name_of(root, n, ups) != nm {
                    return false;
                }
            }
            if let Some(tx) = s("text") {
                // The innermost element whose text is this.
                if n.text_content() != tx || n.kids.iter().any(|k| !k.is_text() && k.text_content() == tx) {
                    return false;
                }
            }
            true
        })
        .map(|(n, _, _)| n)
        .collect()
}

// --- Text in UTF-16 units, as both platforms count a selection. -------------------------------

fn u16_len(s: &str) -> usize {
    s.encode_utf16().count()
}
fn byte_at(s: &str, u: usize) -> usize {
    let mut n = 0;
    for (b, c) in s.char_indices() {
        if n >= u {
            return b;
        }
        n += c.len_utf16();
    }
    s.len()
}

// --- The runner. ---------------------------------------------------------------------------

/// The page's state for the focused field (ADR 0055 D6).
struct Field {
    id: u64,
    text: String,
    sel: (usize, usize),
    /// What it last sent, and the number of that edit.
    sent: Option<String>,
    seq: u64,
}

struct Run {
    dir: PathBuf,
    app_path: PathBuf,
    app: Option<App>,
    frames: Option<Receiver<String>>,
    said: Arc<Mutex<Vec<String>>>,
    mirror: Mirror,
    /// The frames, held to the protocol (tests/frames/check.rs) as they are applied.
    check: frames_check::Stream,
    theme: String,
    focus: Option<Field>,
    /// The `n` of the newest field edit any frame acknowledged.
    field_acked: u64,
    acked: Vec<String>,
    counter: u64,
    /// Notes since the last `expect`: focus lost, errors, events that changed nothing.
    notes: Vec<String>,
    frame_no: usize,
    before_recreate: Option<Value>,
    device: Value,
    skipped: Vec<String>,
    /// Whether the last press changed the model (`expect: {changed}`).
    changed: Option<bool>,
}

/// Runtime hooks whose behaviour is the renderer's alone (docs/frames.md, "Runtime hooks").
const PAGE_HOOKS: [&str; 4] = ["data-scroll-target", "data-copy", "data-drag-handle", "data-dismiss"];

fn txt(v: &Value) -> String {
    serde_json::to_string(v).unwrap()
}

impl Run {
    fn start(&mut self, restore: Option<String>) -> Result<(), String> {
        let (tx, rx) = channel::<String>();
        let said = self.said.clone();
        let text = std::fs::read_to_string(&self.app_path).map_err(|e| format!("{}: {e}", self.app_path.display()))?;
        let name = self.app_path.file_name().unwrap().to_string_lossy().into_owned();
        let app = App::start(Config {
            authority: Grants::none(),
            restore,
            on_output: Box::new(move |to, t| {
                if to == Stream::Err {
                    said.lock().unwrap().push(t.trim_end().to_string());
                }
            }),
            ..Config::new(Program::source(name, text), move |f: &str| {
                let _ = tx.send(f.to_string());
            })
        })
        .map_err(|e| format!("the app did not start: {e}"))?;
        self.app = Some(app);
        self.frames = Some(rx);
        self.mirror = Mirror { root: None, next: self.mirror.next };
        self.focus = None;
        self.next_frame(true)?;
        self.environment()?;
        // What the runtime says as it starts ("running in its host") is not the app's.
        self.said.lock().unwrap().retain(|l| !l.contains("is running in its host"));
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(a) = self.app.take() {
            a.stop();
        }
        self.frames = None;
    }

    fn root(&self) -> &N {
        self.mirror.root.as_ref().expect("a screen")
    }

    /// Apply one frame (waiting for it); with `first`, drop frames until a whole screen.
    fn next_frame(&mut self, first: bool) -> Result<Vec<String>, String> {
        loop {
            let f = match self.frames.as_ref().unwrap().recv_timeout(WAIT) {
                Ok(f) => f,
                Err(RecvTimeoutError::Timeout) => return Err("no frame within a minute".into()),
                Err(RecvTimeoutError::Disconnected) => return Err(format!("the app ended: {}", self.said.lock().unwrap().join("\n"))),
            };
            let v: Value = serde_json::from_str(&f).map_err(|e| format!("a frame that is not JSON: {e}"))?;
            if first && v.get("client").is_none() {
                continue;
            }
            if first {
                self.check = frames_check::Stream::new();
            }
            self.check.take(&f).map_err(|e| format!("a frame the protocol does not allow: {e}"))?;
            return Ok(self.take(&v));
        }
    }

    /// One frame applied as the page applies it; returns its `acks`.
    fn take(&mut self, v: &Value) -> Vec<String> {
        self.frame_no += 1;
        if let Some(t) = v.get("theme").and_then(Value::as_str) {
            self.theme = t.to_string();
        }
        let acks: Vec<String> = v.get("acks").and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
        for a in &acks {
            if let Some(n) = a.strip_prefix("f:").and_then(|n| n.parse::<u64>().ok()) {
                self.field_acked = self.field_acked.max(n);
            }
        }
        self.acked.extend(acks.iter().cloned());
        let was = self.focus.as_ref().and_then(|f| self.root().find(f.id).cloned());
        let mut cause = None;
        for op in v["ops"].as_array().unwrap() {
            self.mirror.apply(op);
            if cause.is_none()
                && let Some(old) = &was
                && self.root().find(old.id).is_none()
            {
                cause = Some(format!("{} {}", op["op"].as_str().unwrap(), op["path"]));
            }
        }
        if let (Some(old), Some(what)) = (&was, cause) {
            // Gone with its screen, the focus goes too. But a field that is still there, as a
            // person sees it, and was rebuilt has lost the caret, the selection, an IME's
            // composition and (on Android) its view and keyboard.
            if nodes(self.root()).iter().any(|(n, _, _)| same_field(old, n)) {
                self.notes.push(format!("focus lost: frame {} rebuilt the focused field (`{what}`), so its caret, selection and keyboard went with it", self.frame_no));
            }
            self.focus = None;
        }
        // The app's answer to a focused field: taken only once its last edit is acknowledged.
        if let Some(f) = &self.focus {
            let n = self.root().find(f.id).unwrap();
            let v = if n.tag == "textarea" { n.text_content_raw() } else { n.attr("value").unwrap_or("").to_string() };
            if v != f.text && Some(&v) != f.sent.as_ref() && self.field_acked >= f.seq {
                let len = u16_len(&v);
                let f = self.focus.as_mut().unwrap();
                f.text = v;
                f.sel = (len, len);
            }
        }
        acks
    }

    /// Wait until a frame acknowledges `seq`.
    fn settle(&mut self, seq: &str) -> Result<(), String> {
        let end = Instant::now() + WAIT;
        while !self.acked.iter().any(|a| a == seq) {
            if Instant::now() > end {
                return Err(format!("the event `{seq}` was never acknowledged"));
            }
            self.next_frame(false)?;
        }
        self.drain(Duration::from_millis(20))
    }

    /// Take whatever frames arrive within `quiet` of each other.
    fn drain(&mut self, quiet: Duration) -> Result<(), String> {
        loop {
            match self.frames.as_ref().unwrap().recv_timeout(quiet) {
                Ok(f) => {
                    self.check.take(&f).map_err(|e| format!("a frame the protocol does not allow: {e}"))?;
                    let v: Value = serde_json::from_str(&f).unwrap();
                    self.take(&v);
                }
                Err(RecvTimeoutError::Timeout) => return Ok(()),
                Err(RecvTimeoutError::Disconnected) => return Err("the app ended".into()),
            }
        }
    }

    fn send(&mut self, mut ev: Value, field: bool) -> Result<String, String> {
        self.counter += 1;
        let seq = if field { format!("f:{}", self.counter) } else { format!("s:{}", self.counter) };
        ev["seq"] = json!(seq);
        self.app.as_ref().unwrap().send(Event::from_json(&txt(&ev)).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        Ok(seq)
    }

    fn model(&self) -> Result<Value, String> {
        let m = self.app.as_ref().unwrap().model(WAIT).map_err(|e| e.to_string())?;
        serde_json::from_str(&m).map_err(|e| e.to_string())
    }

    /// The environment a renderer reports: the device's theme and size.
    fn environment(&mut self) -> Result<(), String> {
        let d = &self.device;
        let env = json!({"environment": {
            "theme": d.get("theme").cloned().unwrap_or(json!("light")),
            "width": d.get("width").cloned().unwrap_or(json!(360)),
            "height": d.get("height").cloned().unwrap_or(json!(780)),
            "safe_area": {"top": 0, "right": 0, "bottom": 0, "left": 0},
            "reduced_motion": true, "pointer": "coarse", "contrast": "no-preference",
        }});
        self.app.as_ref().unwrap().send(Event::from_json(&txt(&env)).unwrap()).map_err(|e| e.to_string())?;
        // The report has no `seq`: the model request after it is answered once it is taken.
        self.model()?;
        self.drain(Duration::from_millis(50))
    }

    fn one(&self, t: &Value) -> Result<u64, String> {
        let found = resolve(self.root(), t);
        match found.len() {
            1 => Ok(found[0].id),
            0 => Err(format!("nothing on screen is {t}; the screen reads: {:?}", self.root().text_content())),
            n => {
                let nth = t.get("nth").and_then(Value::as_u64).map(|i| i as usize);
                match nth {
                    Some(i) if i < n => Ok(found[i].id),
                    _ => Err(format!("{n} things on screen are {t} (say which with \"nth\")")),
                }
            }
        }
    }

    /// The node with this identity, and its ancestors.
    fn with_ups(&self, id: u64) -> (N, Vec<N>) {
        let all = nodes(self.root());
        let (n, _, ups) = all.into_iter().find(|(n, _, _)| n.id == id).unwrap();
        (n.clone(), ups.into_iter().cloned().collect())
    }

    fn value_of(n: &N) -> String {
        if n.tag == "textarea" { n.text_content_raw() } else { n.attr("value").unwrap_or("").to_string() }
    }

    fn tap(&mut self, t: &Value) -> Result<(), String> {
        let id = self.one(t)?;
        let (n, ups) = self.with_ups(id);
        let before = self.model()?;
        // A label is a press on its control.
        let n = if n.tag == "label" {
            let target = n.attr("for").and_then(|f| nodes(self.root()).into_iter().find(|(m, _, _)| m.attr("id") == Some(f)).map(|(m, _, _)| m.id));
            match target {
                Some(i) => self.with_ups(i).0,
                None => n,
            }
        } else {
            n
        };
        self.blur_unless(n.id)?;
        let typ = n.attr("type").unwrap_or("text").to_string();
        let seq = if is_field(&n) && n.tag != "select" {
            if self.focus.as_ref().map(|f| f.id) != Some(n.id) {
                let v = Self::value_of(&n);
                let len = u16_len(&v);
                self.focus = Some(Field { id: n.id, text: v, sel: (len, len), sent: None, seq: 0 });
            }
            return Ok(());
        } else if n.tag == "input" && (typ == "checkbox" || typ == "radio") {
            let on = if typ == "radio" { true } else { n.attr("checked").is_none() };
            let msg = n.attr("data-change").or(n.attr("data-input")).ok_or("a checkbox that sends nothing")?.to_string();
            self.send(json!({"msg": msg, "value": on}), true)?
        } else if let Some(c) = std::iter::once(&n).chain(ups.iter().rev()).find(|u| u.attr("data-click").is_some()) {
            if c.attr("disabled").is_some() {
                return Err(format!("{t} is disabled"));
            }
            let value = match (c.attr("data-value"), c.attr("data-value-type")) {
                (None, _) => Value::Null,
                (Some(v), Some("number")) => serde_json::from_str(v).unwrap_or(Value::Null),
                (Some(v), Some("bool")) => json!(v == "true"),
                (Some(v), _) => json!(v),
            };
            self.send(json!({"msg": c.attr("data-click").unwrap(), "value": value, "mods": ""}), false)?
        } else if let Some(form) = (n.tag == "button" && matches!(n.attr("type"), None | Some("submit"))).then(|| ups.iter().rev().find(|u| u.tag == "form")).flatten() {
            let msg = form.attr("data-submit").ok_or("a submit button in a form that sends nothing")?.to_string();
            let mut fields = serde_json::Map::new();
            let mut all = Vec::new();
            walk(form, false, &mut all, &mut Vec::new());
            for (f, _, _) in all {
                if let Some(name) = f.attr("name")
                    && matches!(f.tag.as_str(), "input" | "textarea" | "select")
                {
                    let v = if self.focus.as_ref().map(|x| x.id) == Some(f.id) { self.focus.as_ref().unwrap().text.clone() } else { Self::value_of(f) };
                    fields.insert(name.to_string(), json!(v));
                }
            }
            self.send(json!({"msg": msg, "value": fields}), false)?
        } else if PAGE_HOOKS.iter().any(|h| n.attr(h).is_some()) || ups.iter().any(|u| u.attr("data-reorder").is_some() || u.attr("data-drag").is_some()) {
            // What it does is the renderer's own (scroll a carousel, copy, start a drag): nothing
            // reaches the app, and the web and Android runners see what it does.
            self.skipped.push(format!("{} (the renderer's own behaviour)", t));
            return Ok(());
        } else {
            return Err(format!("{t} does nothing when pressed: it sends no message, submits no form, is not a field, and has no behaviour of the renderer's"));
        };
        self.settle(&seq)?;
        self.changed = Some(self.model()? != before);
        Ok(())
    }

    /// A press elsewhere takes the focus from a field: its pending `change` is committed.
    fn blur_unless(&mut self, id: u64) -> Result<(), String> {
        if let Some(f) = &self.focus
            && f.id != id
        {
            let (n, _) = self.with_ups(f.id);
            let text = f.text.clone();
            self.focus = None;
            if let Some(msg) = n.attr("data-change")
                && Some(&text) != Some(&Self::value_of(&n))
            {
                let seq = self.send(json!({"msg": msg, "value": text}), true)?;
                self.settle(&seq)?;
            }
        }
        Ok(())
    }

    fn edit(&mut self, f: impl FnOnce(&mut String, &mut (usize, usize))) -> Result<Option<String>, String> {
        let Some(field) = self.focus.as_mut() else { return Err("nothing is focused to type into".into()) };
        f(&mut field.text, &mut field.sel);
        let id = field.id;
        let text = field.text.clone();
        let (n, _) = self.with_ups(id);
        let Some(msg) = n.attr("data-input").map(str::to_string) else { return Ok(None) };
        let value = if n.attr("type") == Some("number") { serde_json::from_str::<Value>(&text).unwrap_or(Value::Null) } else { json!(text) };
        let seq = self.send(json!({"msg": msg, "value": value}), true)?;
        let f = self.focus.as_mut().unwrap();
        f.sent = Some(text);
        f.seq = seq[2..].parse().unwrap();
        Ok(Some(seq))
    }

    fn type_text(&mut self, s: &str, delay: u64) -> Result<(), String> {
        let mut last = None;
        for c in s.chars() {
            let seq = self.edit(|t, sel| {
                let (a, b) = (byte_at(t, sel.0.min(sel.1)), byte_at(t, sel.0.max(sel.1)));
                t.replace_range(a..b, &c.to_string());
                let at = sel.0.min(sel.1) + c.len_utf16();
                *sel = (at, at);
            })?;
            if let Some(q) = seq {
                if delay > 0 {
                    self.settle(&q)?;
                } else {
                    // Take frames as they come, as a page does while the person types.
                    self.drain(Duration::from_millis(0))?;
                }
                last = Some(q);
            }
            if self.focus.is_none() {
                // Keys after the focus was lost go nowhere, as on a page.
                break;
            }
        }
        if let Some(q) = last {
            self.settle(&q)?;
        }
        Ok(())
    }

    fn key(&mut self, k: &str) -> Result<(), String> {
        match k {
            "Backspace" => {
                if let Some(q) = self.edit(|t, sel| {
                    let (lo, hi) = (sel.0.min(sel.1), sel.0.max(sel.1));
                    let lo = if lo == hi && lo > 0 { lo - t[..byte_at(t, lo)].chars().next_back().map_or(0, char::len_utf16) } else { lo };
                    let (a, b) = (byte_at(t, lo), byte_at(t, hi));
                    t.replace_range(a..b, "");
                    *sel = (lo, lo);
                })? {
                    self.settle(&q)?;
                }
                Ok(())
            }
            "Enter" => {
                let Some(f) = &self.focus else { return Err("Enter with nothing focused".into()) };
                let (n, ups) = self.with_ups(f.id);
                if n.tag == "textarea" {
                    return self.type_text("\n", 1);
                }
                if let Some(form) = ups.iter().rev().find(|u| u.tag == "form" && u.attr("data-submit").is_some()) {
                    let msg = form.attr("data-submit").unwrap().to_string();
                    let mut fields = serde_json::Map::new();
                    let mut all = Vec::new();
                    walk(form, false, &mut all, &mut Vec::new());
                    for (x, _, _) in all {
                        if let Some(name) = x.attr("name") {
                            let v = if x.id == f.id { f.text.clone() } else { Self::value_of(x) };
                            fields.insert(name.to_string(), json!(v));
                        }
                    }
                    let seq = self.send(json!({"msg": msg, "value": fields}), false)?;
                    self.settle(&seq)?;
                }
                Ok(())
            }
            other => Err(format!("the headless runner presses Backspace and Enter, not `{other}`")),
        }
    }

    fn expect(&mut self, e: &Value) -> Result<(), String> {
        let mut bad = Vec::new();
        for (k, want) in e.as_object().ok_or("`expect` is a record")? {
            match k.as_str() {
                "model" => {
                    let m = self.model()?;
                    within(&m, want, "model", &mut bad);
                }
                "focused" => {
                    let now = self.focus.as_ref().map(|f| f.id);
                    let wanted = if want.is_null() { None } else { Some(self.one(want)?) };
                    if now != wanted {
                        let said = now.map(|i| {
                            let (n, ups) = self.with_ups(i);
                            format!("`{}`", name_of(self.root(), &n, &ups.iter().collect::<Vec<_>>()))
                        });
                        bad.push(format!("focused: wanted {want}, but {} has the focus", said.unwrap_or("nothing".into())));
                    }
                }
                "value" => {
                    let now = self.focus.as_ref().map(|f| f.text.clone());
                    if now.as_deref() != want.as_str() {
                        bad.push(format!("value: wanted {want}, the focused field holds {now:?}"));
                    }
                }
                "selection" => {
                    let now = self.focus.as_ref().map(|f| json!([f.sel.0, f.sel.1]));
                    if now.as_ref() != Some(want) {
                        bad.push(format!("selection: wanted {want}, it is {now:?}"));
                    }
                }
                "shows" | "hides" => {
                    let text = self.visible_text();
                    let has = text.contains(want.as_str().unwrap_or(""));
                    if has != (k == "shows") {
                        bad.push(format!("{k}: {want}; the screen reads {text:?}"));
                    }
                }
                "theme" => {
                    if Some(self.theme.as_str()) != want.as_str() {
                        bad.push(format!("theme: wanted {want}, the frames say {:?}", self.theme));
                    }
                }
                "screen" => {
                    let now = self.root().shape();
                    if self.before_recreate.as_ref() != Some(&now) {
                        bad.push("screen: not the screen it was before".to_string());
                    }
                }
                "diagnostics" => {
                    let mut notes = std::mem::take(&mut self.notes);
                    notes.extend(self.said.lock().unwrap().drain(..));
                    let wanted: Vec<String> = serde_json::from_value(want.clone()).unwrap_or_default();
                    let unexpected: Vec<&String> = notes.iter().filter(|n| !wanted.iter().any(|w| n.contains(w.as_str()))).collect();
                    if !unexpected.is_empty() {
                        bad.push(format!("diagnostics: {unexpected:?}"));
                    }
                }
                "visible" => self.skipped.push("visible (the headless runner has no layout)".into()),
                "changed" => {
                    if self.changed != want.as_bool() {
                        bad.push(format!("changed: wanted {want}, the last press {}", match self.changed {
                            Some(true) => "changed the model",
                            Some(false) => "changed nothing: no arm of `update` handled its message, or it returned the model it was given",
                            None => "was not a press of anything that sends",
                        }));
                    }
                }
                other => return Err(format!("an assertion the suite does not have: `{other}`")),
            }
        }
        // Whatever an expectation does not ask about, a lost focus is always a failure.
        let lost: Vec<String> = self.notes.iter().filter(|n| n.starts_with("focus lost")).cloned().collect();
        bad.extend(lost);
        self.notes.retain(|n| !n.starts_with("focus lost"));
        if bad.is_empty() { Ok(()) } else { Err(bad.join("\n      ")) }
    }

    fn visible_text(&self) -> String {
        let mut out = Vec::new();
        for (n, gone, _) in nodes(self.root()) {
            if !gone && n.is_text() && !n.text.trim().is_empty() {
                out.push(n.text.trim().to_string());
            }
        }
        out.join(" ")
    }

    fn step(&mut self, s: &Value) -> Result<(), String> {
        let o = s.as_object().ok_or("a step is a record")?;
        let (kind, arg) = o.iter().find(|(k, _)| !matches!(k.as_str(), "delay_ms" | "then" | "reset" | "note" | "results")).ok_or("an empty step")?;
        match kind.as_str() {
            "tap" => self.tap(arg),
            "type" => self.type_text(arg.as_str().ok_or("`type` is a text")?, s.get("delay_ms").and_then(Value::as_u64).unwrap_or(0)),
            "key" => self.key(arg.as_str().ok_or("`key` is a name")?),
            "select" => {
                let r: Vec<usize> = serde_json::from_value(arg.clone()).map_err(|e| e.to_string())?;
                let f = self.focus.as_mut().ok_or("nothing is focused")?;
                f.sel = (r[0], r[1]);
                Ok(())
            }
            "expect" => self.expect(arg),
            "wait" => self.drain(Duration::from_millis(arg.as_u64().unwrap_or(0))),
            "device" | "rotate" | "keyboard" => {
                let mut d = self.device.as_object().cloned().unwrap_or_default();
                if kind == "device" {
                    for (k, v) in arg.as_object().ok_or("`device` is a record")? {
                        d.insert(k.clone(), v.clone());
                    }
                } else if kind == "rotate" {
                    let (w, h) = (d.get("width").cloned().unwrap_or(json!(360)), d.get("height").cloned().unwrap_or(json!(780)));
                    d.insert("width".into(), h);
                    d.insert("height".into(), w);
                } else {
                    d.insert("keyboard".into(), arg.clone());
                }
                self.device = Value::Object(d);
                self.environment()
            }
            "back" => Err("the headless runner has no system Back yet (ADR 0077 D5.4)".into()).or_else(|e: String| {
                self.skipped.push(e);
                Ok(())
            }),
            "recreate" => {
                self.before_recreate = Some(self.root().shape());
                self.app.as_ref().unwrap().resend().map_err(|e| e.to_string())?;
                self.mirror.root = None;
                self.focus = None;
                self.next_frame(true)?;
                self.drain(Duration::from_millis(20))
            }
            "restart" => {
                self.before_recreate = Some(self.root().shape());
                let kept = self.app.as_ref().unwrap().model(WAIT).map_err(|e| e.to_string())?;
                self.stop();
                self.start(Some(kept))
            }
            "each" => self.each(arg, s),
            other => Err(format!("a step the suite does not have: `{other}`")),
        }
    }

    /// Every control matching `which` on this screen, pressed in turn (from this same state,
    /// with `reset`), each followed by `then`.
    fn each(&mut self, which: &Value, s: &Value) -> Result<(), String> {
        let names: Vec<(String, usize)> = {
            let root = self.root();
            let found: Vec<&N> = resolve(root, which).into_iter().filter(|n| n.attr("disabled").is_none() && n.attr("aria-disabled") != Some("true")).collect();
            let mut seen: Vec<(String, usize)> = Vec::new();
            for n in found {
                let (m, ups) = self.with_ups(n.id);
                let name = name_of(root, &m, &ups.iter().collect::<Vec<_>>());
                let nth = seen.iter().filter(|(x, _)| *x == name).count();
                seen.push((name, nth));
            }
            seen
        };
        let reset = s.get("reset").and_then(Value::as_bool).unwrap_or(false);
        let kept = if reset { Some(self.app.as_ref().unwrap().model(WAIT).map_err(|e| e.to_string())?) } else { None };
        let then = s.get("then").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut failed = Vec::new();
        for (i, (name, nth)) in names.iter().enumerate() {
            if i > 0
                && let Some(k) = &kept
            {
                self.stop();
                self.start(Some(k.clone()))?;
            }
            let mut t = which.as_object().cloned().unwrap();
            t.insert("name".into(), json!(name));
            t.insert("nth".into(), json!(nth));
            // `results`: what this control in particular must leave.
            let own = s.get("results").and_then(|r| r.get(name.as_str())).cloned();
            let r = self.tap(&Value::Object(t)).and_then(|_| then.iter().try_for_each(|st| self.step(st))).and_then(|_| match &own {
                Some(e) => self.expect(e),
                None => Ok(()),
            });
            if let Err(e) = r {
                failed.push(format!("`{name}`: {e}"));
            }
        }
        if let Some(k) = kept {
            self.stop();
            self.start(Some(k))?;
        }
        for n in s.get("results").and_then(Value::as_object).map(|r| r.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
            if !names.iter().any(|(x, _)| *x == n) {
                failed.push(format!("`results` names `{n}`, which is not on this screen"));
            }
        }
        if failed.is_empty() { Ok(()) } else { Err(failed.join("\n      ")) }
    }
}

impl N {
    /// A textarea's text exactly (its children's text, unjoined).
    fn text_content_raw(&self) -> String {
        self.kids.iter().filter(|k| k.is_text()).map(|k| k.text.as_str()).collect()
    }
}

/// Every field of `want` equals `have`'s, at any depth.
fn within(have: &Value, want: &Value, at: &str, bad: &mut Vec<String>) {
    match (have, want) {
        (Value::Object(h), Value::Object(w)) => {
            for (k, v) in w {
                within(h.get(k).unwrap_or(&Value::Null), v, &format!("{at}.{k}"), bad);
            }
        }
        _ if have == want => {}
        _ => bad.push(format!("{at}: wanted {want}, it is {have}")),
    }
}

fn run_one(path: &Path, next: &mut u64) -> Result<Vec<String>, String> {
    let s: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).map_err(|e| format!("not a scenario: {e}"))?;
    if s.get("scenario") != Some(&json!(1)) {
        return Err("not a version 1 scenario (`\"scenario\": 1`)".into());
    }
    let dir = path.parent().unwrap().to_path_buf();
    let app_path = dir.join(s["app"].as_str().ok_or("no `app`")?);
    let mut run = Run {
        dir,
        app_path,
        app: None,
        frames: None,
        said: Arc::default(),
        mirror: Mirror { root: None, next: *next },
        check: frames_check::Stream::new(),
        theme: String::new(),
        focus: None,
        field_acked: 0,
        acked: vec![],
        counter: 0,
        notes: vec![],
        frame_no: 0,
        before_recreate: None,
        device: s.get("device").cloned().unwrap_or(json!({})),
        skipped: vec![],
        changed: None,
    };
    let _ = &run.dir;
    run.start(None)?;
    let mut result = Ok(());
    for (i, st) in s["steps"].as_array().ok_or("no `steps`")?.iter().enumerate() {
        if let Err(e) = run.step(st) {
            result = Err(format!("step {} {}: {e}", i + 1, txt(st).chars().take(120).collect::<String>()));
            break;
        }
    }
    // Errors the app logged are failures wherever they happened.
    let errors: Vec<String> = run.said.lock().unwrap().iter().filter(|l| l.contains("failed") || l.contains("error")).cloned().collect();
    *next = run.mirror.next;
    run.stop();
    result?;
    if !errors.is_empty() {
        return Err(format!("the app logged: {errors:?}"));
    }
    Ok(run.skipped)
}

#[test]
fn the_compatibility_scenarios_pass_headless() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/scenarios");
    let only = std::env::var("SCENARIO").ok();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".scenario.json")).collect();
    files.sort();
    assert!(!files.is_empty(), "no scenarios in {}", dir.display());
    let mut next = 0;
    let mut failed = Vec::new();
    for f in &files {
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            continue;
        }
        // `xfail`: a reason (every runner), or one per runner (`{"headless": "…", "web": "…"}`).
        let xfail = serde_json::from_str::<Value>(&std::fs::read_to_string(f).unwrap()).ok().and_then(|v| {
            let x = v.get("xfail")?;
            x.as_str().or_else(|| x.get("headless").and_then(Value::as_str)).map(str::to_string)
        });
        match (run_one(f, &mut next), &xfail) {
            (Ok(mut skipped), None) => {
                skipped.dedup();
                println!("ok    {name}{}", if skipped.is_empty() { String::new() } else { format!(" (skipped: {})", skipped.join("; ")) })
            }
            (Err(e), Some(why)) => println!("xfail {name} ({why}):\n      {e}"),
            (Ok(_), Some(why)) => {
                println!("XPASS {name}: marked as failing ({why}), and it passed: remove `xfail`");
                failed.push(name);
            }
            (Err(e), None) => {
                println!("FAIL  {name}:\n      {e}");
                failed.push(name);
            }
        }
    }
    assert!(failed.is_empty(), "scenarios failed: {failed:?}");
}
