//! `helix lsp` end to end (ADR 0078): the real binary as an editor runs it, driven over pipes
//! with recorded requests, and every answer checked — lifecycle, diagnostics, hover,
//! completion, definition, a file that imports another, and a request the server does not know.
#![cfg(feature = "lsp")]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

/// A directory of its own for one test, removed when it ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("helix-lsp-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p.canonicalize().unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    id: i64,
    /// Notifications that arrived while waiting for a response.
    pending: Vec<Value>,
    _cache: TempDir,
}

impl Client {
    fn start(name: &str) -> Client {
        let cache = TempDir::new(&format!("{name}-cache"));
        let mut child = Command::new(env!("CARGO_BIN_EXE_helix"))
            .arg("lsp")
            .env("HELIX_CACHE", &cache.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("helix lsp starts");
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            loop {
                let mut n = None;
                loop {
                    let mut line = String::new();
                    if out.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let l = line.trim();
                    if l.is_empty() {
                        break;
                    }
                    if let Some(v) = l.strip_prefix("Content-Length:") {
                        n = v.trim().parse::<usize>().ok();
                    }
                }
                let mut body = vec![0u8; n.expect("a Content-Length header")];
                out.read_exact(&mut body).unwrap();
                if tx.send(serde_json::from_slice(&body).expect("a JSON body")).is_err() {
                    return;
                }
            }
        });
        let mut c = Client { child, stdin, rx, id: 0, pending: Vec::new(), _cache: cache };
        let init = c.request("initialize", json!({"capabilities": {}}));
        assert_eq!(init["capabilities"]["positionEncoding"], "utf-16");
        assert_eq!(init["capabilities"]["completionProvider"]["triggerCharacters"], json!(["."]));
        c.notify("initialized", json!({}));
        c
    }

    fn raw(&mut self, body: &[u8]) {
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        self.stdin.write_all(body).unwrap();
        self.stdin.flush().unwrap();
    }

    fn send(&mut self, msg: Value) {
        self.raw(&serde_json::to_vec(&msg).unwrap());
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn next(&mut self) -> Value {
        self.rx.recv_timeout(Duration::from_secs(60)).expect("the server answers within a minute")
    }

    /// The whole response to a request (`result` or `error`).
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let m = self.next();
            if m["id"] == id {
                return m;
            }
            self.pending.push(m);
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let r = self.call(method, params);
        assert!(r.get("error").is_none(), "{method}: {r}");
        r["result"].clone()
    }

    /// The next diagnostics published for `uri`.
    fn diagnostics(&mut self, uri: &str) -> Vec<Value> {
        if let Some(i) = self.pending.iter().position(|m| is_diags_for(m, uri)) {
            return self.pending.remove(i)["params"]["diagnostics"].as_array().unwrap().clone();
        }
        loop {
            let m = self.next();
            if is_diags_for(&m, uri) {
                return m["params"]["diagnostics"].as_array().unwrap().clone();
            }
            self.pending.push(m);
        }
    }

    fn open(&mut self, uri: &str, text: &str) -> Vec<Value> {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "helix", "version": 1, "text": text}}),
        );
        self.diagnostics(uri)
    }

    fn at(&mut self, method: &str, uri: &str, (line, character): (usize, usize)) -> Value {
        self.request(method, json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": character}}))
    }

    /// Shut down and exit; the exit code.
    fn finish(mut self) -> i32 {
        assert_eq!(self.request("shutdown", Value::Null), Value::Null);
        self.notify("exit", Value::Null);
        self.child.wait().unwrap().code().unwrap()
    }
}

fn is_diags_for(m: &Value, uri: &str) -> bool {
    m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri
}

fn uri_of(p: &Path) -> String {
    format!("file://{}", p.display())
}

/// The 0-based line and UTF-16 column of the `nth` occurrence of `needle` in `text`, plus `off`.
fn find(text: &str, needle: &str, nth: usize, off: usize) -> (usize, usize) {
    let mut k = 0;
    for (i, l) in text.lines().enumerate() {
        let mut from = 0;
        while let Some(j) = l[from..].find(needle) {
            if k == nth {
                return (i, l[..from + j].encode_utf16().count() + off);
            }
            k += 1;
            from += j + 1;
        }
    }
    panic!("`{needle}` not found");
}

fn hover_text(v: &Value) -> String {
    v["contents"]["value"].as_str().unwrap_or_default().to_string()
}

fn labels(v: &Value) -> Vec<String> {
    let items = if v.is_array() { v } else { &v["items"] };
    items.as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap().to_string()).collect()
}

/// The gallery: a real app of 300 lines that imports std.ui.
#[test]
fn the_gallery_answers_every_kind_of_request() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/apps/gallery.helix").canonicalize().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let uri = uri_of(&path);
    let mut c = Client::start("gallery");
    let diags = c.open(&uri, &text);
    assert!(diags.iter().all(|d| d["severity"] != 1), "the gallery has no errors: {diags:?}");

    // Hover: a std function, a builtin, a method, a local, a top-level fn and a module alias.
    let h = hover_text(&c.at("textDocument/hover", &uri, find(&text, "ui.design(", 0, 4)));
    assert!(h.contains("fn ui.design("), "{h}");
    let h = hover_text(&c.at("textDocument/hover", &uri, find(&text, "linspace(", 0, 1)));
    assert!(h.contains("linspace(") && h.contains("Example"), "{h}");
    let h = hover_text(&c.at("textDocument/hover", &uri, find(&text, "ys: x.map", 0, 7)));
    assert!(h.contains("Array.map"), "{h}");
    let h = hover_text(&c.at("textDocument/hover", &uri, find(&text, "ys: x.map", 0, 4)));
    assert!(h.contains("x: Array<Float>"), "{h}");
    let h = hover_text(&c.at("textDocument/hover", &uri, find(&text, "TABLE = table_data", 0, 9)));
    assert!(h.contains("fn table_data()") && h.contains("DataFrame"), "{h}");
    let h = hover_text(&c.at("textDocument/hover", &uri, find(&text, "ui.design(", 0, 0)));
    assert!(h.contains("module ui"), "{h}");
    assert_eq!(c.at("textDocument/hover", &uri, find(&text, "# ", 0, 3)), Value::Null, "nothing in a comment");

    // Definition: a top-level fn of the file, a std function (in std's source), a local.
    let d = c.at("textDocument/definition", &uri, find(&text, "TABLE = table_data", 0, 9));
    assert_eq!(d["uri"], uri);
    assert_eq!(d["range"]["start"]["line"], find(&text, "fn table_data", 0, 0).0);
    let d = c.at("textDocument/definition", &uri, find(&text, "ui.button(", 0, 4));
    let std_ui = d["uri"].as_str().unwrap().to_string();
    assert!(std_ui.ends_with("/std/ui.helix"), "{d}");
    let std_text = std::fs::read_to_string(std_ui.trim_start_matches("file://")).unwrap();
    let line = d["range"]["start"]["line"].as_u64().unwrap() as usize;
    assert!(std_text.lines().nth(line).unwrap().contains("fn button("), "{d}");
    let d = c.at("textDocument/definition", &uri, find(&text, "ys: x.map", 0, 4));
    assert_eq!(d["range"]["start"]["line"], find(&text, "x = linspace", 0, 0).0);
    assert_eq!(c.at("textDocument/definition", &uri, find(&text, "linspace(", 0, 1)), Value::Null, "a builtin has no source");

    // Completion: a module's members, a typed receiver's methods, names in scope, parameters.
    let l = labels(&c.at("textDocument/completion", &uri, find(&text, "ui.design(", 0, 3)));
    assert!(l.contains(&"button".to_string()) && l.contains(&"design".to_string()), "{l:?}");
    let l = labels(&c.at("textDocument/completion", &uri, find(&text, "ys: x.map", 0, 6)));
    assert!(l.contains(&"map".to_string()) && l.contains(&"sum".to_string()), "{l:?}");
    assert!(!l.contains(&"upper".to_string()), "an Array has no `upper`: {l:?}");
    let l = labels(&c.at("textDocument/completion", &uri, find(&text, "TABLE = table_data", 0, 8)));
    assert!(l.contains(&"table_data".to_string()) && l.contains(&"ui".to_string()) && l.contains(&"linspace".to_string()), "{l:?}");

    // An edit: the server answers on the new text, before any debounce.
    let edited = text.replace("TABLE = table_data()", "TABLE = table_data()\nprobe = {alpha: 1, beta: \"b\"}\nshow = probe.alpha");
    c.notify("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": edited}]}));
    let h = hover_text(&c.at("textDocument/hover", &uri, find(&edited, "show = probe", 0, 7)));
    assert!(h.contains("probe: Record{alpha: Int, beta: String}"), "{h}");
    // An edit by range: the field name deleted, leaving `probe.` to complete.
    let (line, ch) = find(&edited, "show = probe.alpha", 0, 13);
    c.notify(
        "textDocument/didChange",
        json!({"textDocument": {"uri": uri, "version": 3}, "contentChanges": [{
            "range": {"start": {"line": line, "character": ch}, "end": {"line": line, "character": ch + 5}}, "text": ""}]}),
    );
    let l = labels(&c.at("textDocument/completion", &uri, (line, ch)));
    assert!(l.contains(&"alpha".to_string()) && l.contains(&"beta".to_string()), "record fields: {l:?}");
    // ... and publishes its diagnostics once the change has been quiet.
    let diags = c.diagnostics(&uri);
    // `probe.` reads on into the next line's `fn`, where the parser stops: one error, there, and
    // the rest of the file still checked (no error after it).
    let errors: Vec<&Value> = diags.iter().filter(|d| d["severity"] == 1).collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["range"]["start"]["line"], find(&edited, "fn series", 0, 0).0);

    assert_eq!(c.finish(), 0);
}

/// Every error of a file, not only the first, each at its token in UTF-16 columns, with its help.
#[test]
fn diagnostics_cover_parse_and_check_errors_in_utf16_columns() {
    let dir = TempDir::new("diags");
    let path = dir.0.join("main.helix");
    let text = "label = \"🧬🧬\" + missing_name\n\nfn ok(x) = x + 1\n\nfn broken(y) = (y +\n\nz = ok(\"a\") * 2\n\nfn ok(x) = 2\n";
    std::fs::write(&path, text).unwrap();
    let uri = uri_of(&path);
    let mut c = Client::start("diags");
    let diags = c.open(&uri, text);
    let errors: Vec<&Value> = diags.iter().filter(|d| d["severity"] == 1).collect();
    assert!(errors.len() >= 2, "a parse error and a check error: {diags:?}");
    // The unknown name: after two emoji, each two UTF-16 units and one Helix column.
    let unknown = errors.iter().find(|d| d["message"].as_str().unwrap().contains("missing_name")).expect("the unknown name");
    assert_eq!(unknown["range"]["start"], json!({"line": 0, "character": 17}));
    assert_eq!(unknown["range"]["end"], json!({"line": 0, "character": 29}));
    // The unclosed bracket is reported where the parser found it, and the file after it is
    // still checked: the second `fn ok`, with the line of the first and the help.
    assert!(errors.iter().any(|d| d["message"].as_str().unwrap().contains("close the group")), "{errors:?}");
    let twice = errors.iter().find(|d| d["range"]["start"]["line"] == 8).expect("the second `fn ok`");
    let m = twice["message"].as_str().unwrap();
    assert!(m.contains("first at line 3") && m.contains("\nhelp: "), "{m}");
    // Fixed, the errors go.
    c.notify(
        "textDocument/didChange",
        json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": "label = \"🧬🧬\"\n"}]}),
    );
    assert_eq!(c.diagnostics(&uri), Vec::<Value>::new());
    c.notify("textDocument/didClose", json!({"textDocument": {"uri": uri}}));
    assert_eq!(c.diagnostics(&uri), Vec::<Value>::new());
    assert_eq!(c.finish(), 0);
}

/// Imports resolve as `helix run` resolves them: beside the file.
#[test]
fn a_file_that_imports_another() {
    let dir = TempDir::new("multi");
    std::fs::write(
        dir.0.join("util.helix"),
        "# Twice a number.\nexport fn double(n) = n * 2\n\nfn hidden() = 1\n\nexport LIMIT = 10\n",
    )
    .unwrap();
    let main = dir.0.join("main.helix");
    let text = "import util\n\nprint(util.double(util.LIMIT))\n";
    std::fs::write(&main, text).unwrap();
    let uri = uri_of(&main);
    let mut c = Client::start("multi");
    assert_eq!(c.open(&uri, text), Vec::<Value>::new());
    let l = labels(&c.at("textDocument/completion", &uri, find(text, "util.double", 0, 5)));
    assert!(l.contains(&"double".to_string()) && l.contains(&"LIMIT".to_string()), "{l:?}");
    assert!(!l.contains(&"hidden".to_string()), "only what util exports: {l:?}");
    let d = c.at("textDocument/definition", &uri, find(text, "util.double", 0, 6));
    assert_eq!(d["uri"], uri_of(&dir.0.join("util.helix")));
    assert_eq!(d["range"]["start"], json!({"line": 1, "character": 10}));
    let h = hover_text(&c.at("textDocument/hover", &uri, find(text, "util.double", 0, 6)));
    assert!(h.contains("fn util.double(n)") && h.contains("Twice a number."), "{h}");
    // A mistake in the imported file is shown where it is imported.
    std::fs::write(dir.0.join("util.helix"), "export fn double(n) = n * nowhere\n\nexport LIMIT = 10\n").unwrap();
    c.notify("textDocument/didSave", json!({"textDocument": {"uri": uri_of(&dir.0.join("util.helix"))}}));
    let diags = c.diagnostics(&uri);
    assert!(
        diags.iter().any(|d| d["range"]["start"]["line"] == 0 && d["message"].as_str().unwrap().contains("util.helix:1:")),
        "{diags:?}"
    );
    assert_eq!(c.finish(), 0);
}

/// What the protocol says about the unknown, the garbled and an exit without a shutdown.
#[test]
fn the_protocol_edges() {
    let mut c = Client::start("edges");
    let r = c.call("textDocument/formatting", json!({}));
    assert_eq!(r["error"]["code"], -32601);
    c.raw(b"{not json");
    assert_eq!(c.next()["error"]["code"], -32700);
    // The server is still there.
    assert_eq!(c.request("textDocument/hover", json!({"textDocument": {"uri": "file:///nowhere.helix"}, "position": {"line": 0, "character": 0}})), Value::Null);
    c.notify("exit", Value::Null);
    assert_eq!(c.child.wait().unwrap().code(), Some(1));
}
