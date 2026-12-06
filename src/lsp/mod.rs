//! `helix lsp` — the language server (ADR 0078): LSP over stdio, answered by the checker.
//!
//! A reader thread turns `Content-Length` frames into messages on a channel; this thread owns
//! the documents and answers. A change is analysed after [`DEBOUNCE`] of quiet; a request
//! about a changed document analyses it first. Every answer comes from the lexer, parser,
//! loader, checker, registry and doc tables the rest of Helix uses (ADR 0063 D6).

pub mod analysis;
pub mod features;
pub mod rpc;
pub mod text;

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use analysis::{Analysis, ModuleCache};
use text::{LineIndex, Pos};

/// How long a document must be left alone before a change is analysed.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// One open document.
struct Doc {
    path: PathBuf,
    version: i64,
    text: String,
    index: LineIndex,
    /// The last analysis, of `text` unless `changed` is set.
    analysis: Option<Analysis>,
    /// When the text changed without its diagnostics being published since.
    changed: Option<Instant>,
    /// Whether `analysis` is of `text` as it is now.
    fresh: bool,
}

/// What the reader thread hands over.
enum Incoming {
    Message(Value),
    /// A frame whose body was not JSON.
    Garbled(String),
}

struct Server<W: Write> {
    out: W,
    docs: HashMap<String, Doc>,
    cache: ModuleCache,
    shutdown: bool,
}

/// Serve LSP on `input` and `output` until `exit` or the end of input. The exit code is 0 after
/// a `shutdown`, 1 otherwise (the protocol's rule).
pub fn serve(input: impl Read + Send + 'static, output: impl Write) -> i32 {
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new().name("helix-lsp-reader".into()).spawn(move || {
        let mut input = BufReader::new(input);
        // A header the reader cannot read, or the end of input, ends the channel.
        while let Ok(Some(msg)) = rpc::read(&mut input) {
            let m = match msg {
                Ok(v) => Incoming::Message(v),
                Err(e) => Incoming::Garbled(e),
            };
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    if reader.is_err() {
        return 1;
    }
    let mut server = Server { out: output, docs: HashMap::new(), cache: ModuleCache::default(), shutdown: false };
    loop {
        // Wait for the next message, or until the earliest pending change has been quiet for
        // the debounce period.
        let due = server.docs.values().filter_map(|d| d.changed).min().map(|t| (t + DEBOUNCE).saturating_duration_since(Instant::now()));
        let next = match due {
            None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            Some(wait) => rx.recv_timeout(wait),
        };
        match next {
            Ok(Incoming::Message(msg)) => {
                if let Some(code) = server.handle(msg) {
                    return code;
                }
            }
            Ok(Incoming::Garbled(e)) => server.send(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e}})),
            Err(mpsc::RecvTimeoutError::Timeout) => server.analyse_due(),
            Err(mpsc::RecvTimeoutError::Disconnected) => return if server.shutdown { 0 } else { 1 },
        }
    }
}

impl<W: Write> Server<W> {
    fn send(&mut self, msg: Value) {
        // The client has gone: the reader sees the end of input next, and the loop ends.
        let _ = rpc::write(&mut self.out, &msg);
    }

    /// Handle one message; `Some(code)` to exit.
    fn handle(&mut self, msg: Value) -> Option<i32> {
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let id = msg.get("id").cloned();
        let params = &msg["params"];
        let result = match method.as_str() {
            "initialize" => Some(json!({
                "capabilities": {
                    "positionEncoding": "utf-16",
                    "textDocumentSync": {"openClose": true, "change": 1, "save": true},
                    "hoverProvider": true,
                    "definitionProvider": true,
                    "completionProvider": {"triggerCharacters": ["."], "resolveProvider": false},
                },
                "serverInfo": {"name": "helix", "version": env!("CARGO_PKG_VERSION")},
            })),
            "shutdown" => {
                self.shutdown = true;
                Some(Value::Null)
            }
            "exit" => return Some(if self.shutdown { 0 } else { 1 }),
            "textDocument/didOpen" => {
                let td = &params["textDocument"];
                if let (Some(uri), Some(text)) = (td["uri"].as_str(), td["text"].as_str())
                    && let Some(path) = features::uri_path(uri)
                {
                    let doc = Doc {
                        path,
                        version: td["version"].as_i64().unwrap_or(0),
                        index: LineIndex::new(text),
                        text: text.to_string(),
                        analysis: None,
                        changed: None,
                        fresh: false,
                    };
                    self.docs.insert(uri.to_string(), doc);
                    self.analyse(uri);
                }
                None
            }
            "textDocument/didChange" => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                if let Some(doc) = self.docs.get_mut(uri) {
                    for change in params["contentChanges"].as_array().into_iter().flatten() {
                        apply_change(doc, change);
                    }
                    doc.version = params["textDocument"]["version"].as_i64().unwrap_or(doc.version);
                    doc.changed = Some(Instant::now());
                    doc.fresh = false;
                }
                None
            }
            "textDocument/didSave" => {
                // Other documents may import the one saved, and read it from disk.
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                for (u, d) in self.docs.iter_mut() {
                    if u != uri {
                        d.changed.get_or_insert_with(Instant::now);
                        d.fresh = false;
                    }
                }
                None
            }
            "textDocument/didClose" => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                if let Some(doc) = self.docs.remove(&uri) {
                    if !self.docs.values().any(|d| d.path == doc.path) {
                        self.cache.forget(&doc.path);
                    }
                    self.send(json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
                        "params": {"uri": uri, "diagnostics": []}}));
                }
                None
            }
            "textDocument/hover" => Some(self.at(params, |doc, _, pos, _| {
                doc.analysis.as_ref().and_then(|a| features::hover(a, &doc.index, pos)).unwrap_or(Value::Null)
            })),
            "textDocument/definition" => Some(self.at(params, |doc, uri, pos, _| {
                doc.analysis.as_ref().and_then(|a| features::definition(a, &doc.index, uri, pos)).unwrap_or(Value::Null)
            })),
            "textDocument/completion" => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                let pos = position(params);
                // Completion checks the text as it is now, with its own placeholder; it needs an
                // analysis only for what the program imports.
                if self.docs.get(&uri).is_some_and(|d| d.analysis.is_none()) {
                    self.analyse_now(&uri);
                }
                let Server { docs, cache, .. } = self;
                Some(match (docs.get(&uri), pos) {
                    (Some(doc), Some(pos)) => {
                        features::completion(&doc.path, &doc.text, &doc.index, pos, doc.analysis.as_ref(), cache)
                    }
                    _ => Value::Null,
                })
            }
            _ => {
                if id.is_some() {
                    self.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("`{method}` is not supported")}}));
                }
                None
            }
        };
        if let (Some(id), Some(result)) = (id, result) {
            self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
        None
    }

    /// Answer a request about a position, on the document analysed as it is now.
    fn at(&mut self, params: &Value, f: impl FnOnce(&Doc, &str, Pos, &mut ModuleCache) -> Value) -> Value {
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
        let Some(pos) = position(params) else { return Value::Null };
        self.analyse_now(&uri);
        let Server { docs, cache, .. } = self;
        match docs.get(&uri) {
            Some(doc) => f(doc, &uri, pos, cache),
            None => Value::Null,
        }
    }

    /// Analyse every document whose change has been quiet for the debounce period.
    fn analyse_due(&mut self) {
        let now = Instant::now();
        let due: Vec<String> =
            self.docs.iter().filter(|(_, d)| d.changed.is_some_and(|t| now >= t + DEBOUNCE)).map(|(u, _)| u.clone()).collect();
        for uri in due {
            self.analyse(&uri);
        }
    }

    /// Make sure a document's analysis is of its text as it is now, for a request: without
    /// the fold and the lints, which only its diagnostics need. They follow when the change has
    /// been quiet for the debounce period.
    fn analyse_now(&mut self, uri: &str) {
        let Some(doc) = self.docs.get_mut(uri) else { return };
        if doc.fresh {
            return;
        }
        doc.analysis = Some(analysis::analyze(&doc.path, &doc.text, &mut self.cache, false));
        doc.fresh = true;
    }

    /// Analyse one document and publish its diagnostics.
    fn analyse(&mut self, uri: &str) {
        let Some(doc) = self.docs.get_mut(uri) else { return };
        let a = analysis::analyze(&doc.path, &doc.text, &mut self.cache, true);
        let diagnostics: Vec<Value> = a.diags.iter().map(|d| diagnostic(&doc.text, &doc.index, d)).collect();
        doc.analysis = Some(a);
        doc.fresh = true;
        doc.changed = None;
        let version = doc.version;
        self.send(json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "version": version, "diagnostics": diagnostics}}));
    }
}

fn position(params: &Value) -> Option<Pos> {
    let p = &params["position"];
    Some(Pos { line: p["line"].as_u64()? as u32, character: p["character"].as_u64()? as u32 })
}

/// Apply one `contentChanges` entry: the whole text, or a range replaced.
fn apply_change(doc: &mut Doc, change: &Value) {
    let Some(new) = change["text"].as_str() else { return };
    match change.get("range") {
        Some(r) if !r.is_null() => {
            let at = |p: &Value| Pos { line: p["line"].as_u64().unwrap_or(0) as u32, character: p["character"].as_u64().unwrap_or(0) as u32 };
            let s = doc.index.offset(&doc.text, at(&r["start"]));
            let e = doc.index.offset(&doc.text, at(&r["end"])).max(s);
            doc.text.replace_range(s..e, new);
        }
        _ => doc.text = new.to_string(),
    }
    doc.index = LineIndex::new(&doc.text);
}

/// A diagnostic's LSP form. The range runs from the reported position over the name or token
/// that starts there (Helix positions are starts; ADR 0078 D2), or over the whole line.
fn diagnostic(text: &str, ix: &LineIndex, d: &analysis::Diag) -> Value {
    let start = ix.offset_of_helix(text, d.line, d.col);
    let line_end = ix.offset_of_helix(text, d.line, usize::MAX / 2);
    let (s, e) = if d.whole_line {
        let first = ix.offset_of_helix(text, d.line, 1);
        let lead = text[first..line_end].len() - text[first..line_end].trim_start().len();
        (first + lead, line_end)
    } else {
        let mut e = start;
        for c in text[start..line_end].chars() {
            if !(c.is_alphanumeric() || c == '_') {
                break;
            }
            e += c.len_utf8();
        }
        if e == start {
            e = text[start..line_end].chars().next().map(|c| start + c.len_utf8()).unwrap_or(start);
        }
        (start, e)
    };
    json!({
        "range": {"start": ix.pos(text, s), "end": ix.pos(text, e)},
        "severity": d.severity,
        "source": "helix",
        "message": d.message,
    })
}
