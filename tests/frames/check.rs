//! The frame protocol's conformance checker (`docs/frames.md`, ADR 0069 D1).
//!
//! What a version of the protocol ACCEPTS is stated once, as data: [`VERSIONS`]. The checker
//! reads nothing else — every field it allows, every operation and each operation's fields come
//! from there — and `tests/cli.rs` pins a digest of each version's set
//! (`the_frame_protocol_is_pinned_per_version`), so changing what is accepted without a new
//! version fails with a message that says which change needs which step.
//!
//! A stream is checked the way a renderer reads it: each frame in order, from the first, its
//! operations applied to a mirror of the tree. A path that names no node, an index past the
//! end, a text operation on an element — anything a renderer could not apply — is an error
//! naming the frame and the operation.

use serde_json::Value;

/// What a top-level field holds.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// The protocol's version: an integer, this version's number.
    Version,
    /// The patch operations, in order: each one an object of [`Version::ops`].
    Ops,
    /// A string.
    Str,
    /// One of these strings.
    OneOf(&'static [&'static str]),
    /// 64 lowercase hexadecimal digits (a SHA-256).
    Hash,
    /// A list of strings of at most [`ACK_MAX`] characters: the `seq`s of events this frame
    /// answers.
    Acks,
    /// Host requests (ADR 0071 D5): `{add: [{key, kind, args}], cancel: [key]}`, both lists
    /// there, not both empty; each key a string of 1 to [`REQUEST_KEY_MAX`] characters, each
    /// kind a string, each `args` an object; no other field anywhere.
    Requests,
}

/// The longest key of a host request (`REQUEST_KEY_MAX` in `std/ui.helix`).
pub const REQUEST_KEY_MAX: usize = 128;

/// When a top-level field is there.
#[derive(Clone, Copy, Debug)]
pub enum When {
    /// On every frame.
    Every,
    /// On the first frame of every subscription; any frame may carry it.
    First,
    /// Only when it has something to say.
    Sometimes,
}

/// What an operation's field holds.
#[derive(Clone, Copy, Debug)]
pub enum Arg {
    /// Child indices from the app's top node: a list of integers ≥ 0; `[]` is the top node.
    Path,
    /// A child index, an integer ≥ 0, into the children AS THEY STAND when the operation runs.
    Index,
    /// A string.
    Str,
    /// A node in the wire format ([`NODE`]).
    Node,
    /// `[[name, value], …]`: attributes to set, both strings.
    Pairs,
    /// `[name, …]`: attributes to remove.
    Names,
}

pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
    pub when: When,
}

pub struct Op {
    pub kind: &'static str,
    /// Its fields besides `op`, every one required, no others allowed.
    pub fields: &'static [(&'static str, Arg)],
}

pub struct Version {
    pub v: i64,
    pub fields: &'static [Field],
    pub ops: &'static [Op],
    /// How a node is written, and what a node may never contain.
    pub node: &'static str,
    /// The RUNTIME HOOKS: the attributes a renderer gives behaviour to, on any markup (the
    /// page script honours each; `docs/frames.md` says what each does). Within a version a hook
    /// may be added — a renderer that does not know one leaves it inert, as a browser does an
    /// unknown attribute — but what one does is never changed, nor one removed, without a new
    /// version.
    pub hooks: &'static [&'static str],
    /// A sheet and the field holding its SHA-256 (hex): both present or both absent, and the
    /// hash the sheet's.
    pub hashed: &'static [(&'static str, &'static str)],
}

/// What the page script sets on its own document for the stylesheet to read (never read from a
/// frame): `<html data-…>` and its `hx-` classes. Not hooks: nothing in a view carries them.
pub const PAGE_OWN: [&str; 9] = ["data-theme", "data-effects", "data-perf", "data-gesture", "data-version", "data-stopped", "data-client", "data-transport", "data-hash"];

/// The longest `seq` the runtime echoes in `acks` (`ack_of` in `std/ui.helix`).
pub const ACK_MAX: usize = 40;

/// Elements a view can never contain (`REFUSED_TAGS` in `src/view.rs`): a renderer may rely
/// on never being asked to build one.
pub const REFUSED_TAGS: [&str; 10] = ["script", "iframe", "frame", "frameset", "object", "embed", "applet", "base", "meta", "link"];

/// Attributes whose value is a URL the renderer may follow or load; none ever holds a
/// `javascript:` or `vbscript:` URL, nor a `data:` one where following it navigates.
pub const URL_ATTRS: [&str; 9] = ["href", "src", "action", "formaction", "xlink:href", "poster", "cite", "background", "ping"];

const NODE_V1: &str = "a node is a string (text) or [tag, [[name, value], ...], [node, ...]]; \
    tag: a letter, then letters, digits and '-'; never script iframe frame frameset object embed applet base meta link; \
    attribute name: a letter or '_', then letters, digits, '-', '_', '.', ':'; never on*, srcdoc; \
    an element's attribute names are unique, compared without case, before and after every operation; \
    a URL attribute (href src action formaction xlink:href poster cite background ping) never runs script";

/// Every version this checker accepts, oldest first. The runtime sends the last.
pub const VERSIONS: &[Version] = &[Version {
    v: 1,
    fields: &[
        Field { name: "v", kind: Kind::Version, when: When::Every },
        Field { name: "ops", kind: Kind::Ops, when: When::Every },
        Field { name: "theme", kind: Kind::OneOf(&["light", "dark"]), when: When::Every },
        Field { name: "css", kind: Kind::Str, when: When::First },
        Field { name: "css_hash", kind: Kind::Hash, when: When::First },
        Field { name: "util", kind: Kind::Str, when: When::First },
        Field { name: "util_hash", kind: Kind::Hash, when: When::First },
        Field { name: "effects", kind: Kind::OneOf(&["auto", "full", "light"]), when: When::First },
        Field { name: "title", kind: Kind::Str, when: When::First },
        Field { name: "client", kind: Kind::Hash, when: When::First },
        Field { name: "acks", kind: Kind::Acks, when: When::Sometimes },
        Field { name: "requests", kind: Kind::Requests, when: When::Sometimes },
    ],
    ops: &[
        Op { kind: "replace", fields: &[("path", Arg::Path), ("node", Arg::Node)] },
        Op { kind: "text", fields: &[("path", Arg::Path), ("text", Arg::Str)] },
        Op { kind: "attrs", fields: &[("path", Arg::Path), ("set", Arg::Pairs), ("remove", Arg::Names)] },
        Op { kind: "insert", fields: &[("path", Arg::Path), ("at", Arg::Index), ("node", Arg::Node)] },
        Op { kind: "remove", fields: &[("path", Arg::Path), ("at", Arg::Index)] },
        Op { kind: "move", fields: &[("path", Arg::Path), ("from", Arg::Index), ("to", Arg::Index)] },
    ],
    node: NODE_V1,
    hooks: &[
        // Events: each names the message it sends.
        "data-click", "data-value", "data-value-type", "data-dblclick", "data-contextmenu", "data-input", "data-change",
        "data-submit", "data-dismiss", "data-scroll", "data-keydown", "data-shortcuts", "data-copy",
        // Gestures.
        "data-drag", "data-drag-axis", "data-drag-commit", "data-drag-handle", "data-reorder", "data-reorder-group", "data-drop",
        "data-resize",
        // Motion.
        "data-enter", "data-exit", "data-layout", "data-share",
        // Identity, focus and place.
        "data-key", "data-reveal", "autofocus", "data-onscreen", "data-roving", "data-tree-select", "data-tree-toggle",
        "data-modal", "data-open",
        // Scrolling.
        "data-carousel", "data-scroll-target", "data-scroll-index", "data-scroll-step",
    ],
    hashed: &[("css", "css_hash"), ("util", "util_hash")],
}];

/// The version the runtime sends: the newest.
pub fn current() -> &'static Version {
    VERSIONS.last().expect("at least one version")
}

/// A version's accepted set as text, one fact per line: what the digest is taken of, and what
/// a failure prints so the change can be read.
pub fn canonical(v: &Version) -> String {
    let mut out = format!("frame protocol v{}\n", v.v);
    for f in v.fields {
        out.push_str(&format!("field {} {:?} {:?}\n", f.name, f.kind, f.when));
    }
    for o in v.ops {
        let args: Vec<String> = o.fields.iter().map(|(n, a)| format!("{n}:{a:?}")).collect();
        out.push_str(&format!("op {} {}\n", o.kind, args.join(" ")));
    }
    out.push_str(&format!("node {}\nacks at most {ACK_MAX} characters\n", v.node));
    if v.fields.iter().any(|f| matches!(f.kind, Kind::Requests)) {
        out.push_str(&format!("requests {{add: [{{key, kind, args}}], cancel: [key]}}, not both empty, keys at most {REQUEST_KEY_MAX} characters\n"));
    }
    out.push_str(&format!("hooks {}\n", v.hooks.join(" ")));
    for (sheet, hash) in v.hashed {
        out.push_str(&format!("{hash} is the sha256 of {sheet}, with it\n"));
    }
    out
}

/// The SHA-256 of [`canonical`], in hex.
pub fn digest(v: &Version) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(canonical(v).as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

// --- The mirror. ----------------------------------------------------------------------------

/// A renderer's tree, as the frames built it.
#[derive(Clone, Debug)]
pub enum Node {
    Text(String),
    El { tag: String, attrs: Vec<(String, String)>, kids: Vec<Node> },
}

impl Node {
    /// The same tree, attributes compared as a set: an `attrs` operation says what to set, not
    /// where among the others it goes.
    pub fn same(&self, other: &Node) -> bool {
        match (self, other) {
            (Node::Text(a), Node::Text(b)) => a == b,
            (Node::El { tag: ta, attrs: aa, kids: ka }, Node::El { tag: tb, attrs: ab, kids: kb }) => {
                let sorted = |a: &[(String, String)]| {
                    let mut a = a.to_vec();
                    a.sort();
                    a
                };
                ta == tb && sorted(aa) == sorted(ab) && ka.len() == kb.len() && ka.iter().zip(kb).all(|(x, y)| x.same(y))
            }
            _ => false,
        }
    }
}

fn valid_tag(t: &str) -> bool {
    let mut c = t.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic()) && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
}

fn valid_attr(a: &str) -> bool {
    let mut c = a.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':'))
}

fn scripting_url(attr: &str, v: &str) -> bool {
    let scheme: String = v.chars().filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control()).take(16).collect::<String>().to_ascii_lowercase();
    let navigates = matches!(attr, "href" | "xlink:href" | "action" | "formaction");
    scheme.starts_with("javascript:") || scheme.starts_with("vbscript:") || (navigates && scheme.starts_with("data:"))
}

/// A node read from the wire, its shape and its safety checked.
pub fn node_of(v: &Value) -> Result<Node, String> {
    if let Some(t) = v.as_str() {
        return Ok(Node::Text(t.to_string()));
    }
    let parts = v.as_array().filter(|p| p.len() == 3).ok_or_else(|| format!("not a node (a string or [tag, attrs, children]): {}", short(v)))?;
    let tag = parts[0].as_str().ok_or_else(|| format!("a tag is a string: {}", short(v)))?;
    if !valid_tag(tag) || REFUSED_TAGS.iter().any(|r| r.eq_ignore_ascii_case(tag)) {
        return Err(format!("`{tag}` is not a tag a view may hold"));
    }
    let attrs = parts[1].as_array().ok_or_else(|| format!("<{tag}>'s attributes are not a list"))?;
    let mut out = Vec::with_capacity(attrs.len());
    for kv in attrs {
        let (k, val) = pair(kv).ok_or_else(|| format!("<{tag}>: an attribute is [name, value], two strings: {}", short(kv)))?;
        attribute(tag, &k, &val)?;
        if out.iter().any(|(n, _): &(String, String)| n.eq_ignore_ascii_case(&k)) {
            return Err(format!("<{tag}> has the attribute `{k}` twice"));
        }
        out.push((k, val));
    }
    let kids = parts[2].as_array().ok_or_else(|| format!("<{tag}>'s children are not a list"))?;
    let kids = kids.iter().map(node_of).collect::<Result<Vec<_>, _>>()?;
    Ok(Node::El { tag: tag.to_string(), attrs: out, kids })
}

fn pair(kv: &Value) -> Option<(String, String)> {
    match kv.as_array().map(Vec::as_slice) {
        Some([Value::String(k), Value::String(v)]) => Some((k.clone(), v.clone())),
        _ => None,
    }
}

fn attribute(tag: &str, k: &str, v: &str) -> Result<(), String> {
    let lower = k.to_ascii_lowercase();
    if !valid_attr(k) || lower.starts_with("on") || lower == "srcdoc" {
        return Err(format!("<{tag}>: `{k}` is not an attribute a view may hold"));
    }
    if URL_ATTRS.contains(&lower.as_str()) && scripting_url(&lower, v) {
        return Err(format!("<{tag}>: `{k}` holds a URL that runs script"));
    }
    Ok(())
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 160 { format!("{}…", s.chars().take(160).collect::<String>()) } else { s }
}

/// One subscription's frames, checked and applied in order.
pub struct Stream {
    version: Option<&'static Version>,
    root: Option<Node>,
    frames: usize,
}

impl Default for Stream {
    fn default() -> Self {
        Self::new()
    }
}

impl Stream {
    pub fn new() -> Stream {
        Stream { version: None, root: None, frames: 0 }
    }

    /// The tree the frames so far have built.
    pub fn tree(&self) -> Option<&Node> {
        self.root.as_ref()
    }

    /// Check the next frame against the spec and apply it. The error names the frame (from 0)
    /// and, for an operation, which one.
    pub fn take(&mut self, text: &str) -> Result<(), String> {
        let n = self.frames;
        self.frames += 1;
        self.apply(text).map_err(|e| format!("frame #{n}: {e}"))
    }

    fn apply(&mut self, text: &str) -> Result<(), String> {
        if text.contains('\n') {
            return Err("a frame is one line of JSON".into());
        }
        let frame: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        let obj = frame.as_object().ok_or("a frame is a JSON object")?;
        let v = obj.get("v").and_then(Value::as_i64).ok_or("no `v`: every frame says which version of the protocol it is")?;
        let spec = VERSIONS.iter().find(|s| s.v == v).ok_or_else(|| format!("version {v} is not one this checker knows"))?;
        if let Some(before) = self.version
            && before.v != v
        {
            return Err(format!("version {v} in a stream that began as version {}", before.v));
        }
        self.version = Some(spec);
        let first = self.frames == 1;
        for k in obj.keys() {
            if !spec.fields.iter().any(|f| f.name == k) {
                return Err(format!(
                    "`{k}` is not a field of version {v}. A new top-level field is compatible within a version, but it is \
                     specified first: add it to docs/frames.md and to `VERSIONS` in tests/frames/check.rs (and re-pin the digest)"
                ));
            }
        }
        for f in spec.fields {
            let needed = matches!(f.when, When::Every) || (first && matches!(f.when, When::First));
            match obj.get(f.name) {
                None if needed => return Err(format!("no `{}`, which {} frame carries", f.name, if first { "a first" } else { "every" })),
                None => {}
                Some(x) => kind(f, x)?,
            }
        }
        for (sheet, hash) in spec.hashed {
            match (obj.get(*sheet).and_then(Value::as_str), obj.get(*hash).and_then(Value::as_str)) {
                (None, None) => {}
                (Some(text), Some(h)) => {
                    use sha2::Digest;
                    let want: String = sha2::Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
                    if h != want {
                        return Err(format!("`{hash}` is not the SHA-256 of `{sheet}`"));
                    }
                }
                _ => return Err(format!("`{sheet}` and `{hash}` come together")),
            }
        }
        let ops = obj["ops"].as_array().expect("checked above");
        for (i, op) in ops.iter().enumerate() {
            self.op(spec, op).map_err(|e| format!("operation #{i} {}: {e}", short(op)))?;
        }
        if self.root.is_none() {
            return Err("the tree is still empty: a subscription's first frame replaces `[]`".into());
        }
        Ok(())
    }

    fn op(&mut self, spec: &Version, op: &Value) -> Result<(), String> {
        let obj = op.as_object().ok_or("an operation is an object")?;
        let kind = obj.get("op").and_then(Value::as_str).ok_or("no `op` naming its kind")?;
        let def = spec.ops.iter().find(|o| o.kind == kind).ok_or_else(|| {
            format!("`{kind}` is not an operation of version {}: a new kind of operation is a new version", spec.v)
        })?;
        for k in obj.keys() {
            if k != "op" && !def.fields.iter().any(|(n, _)| n == k) {
                return Err(format!("`{k}` is not a field of `{kind}`"));
            }
        }
        for (name, arg) in def.fields {
            let x = obj.get(*name).ok_or_else(|| format!("`{kind}` without `{name}`"))?;
            check_arg(name, *arg, x)?;
        }
        let path: Vec<usize> = obj["path"].as_array().unwrap().iter().map(|i| i.as_u64().unwrap() as usize).collect();
        let index = |name: &str| obj[name].as_u64().unwrap() as usize;
        match kind {
            "replace" => {
                let new = node_of(&obj["node"])?;
                match path.split_last() {
                    None => self.root = Some(new),
                    Some((&last, up)) => {
                        let kids = self.kids(up)?;
                        *kids.get_mut(last).ok_or_else(|| format!("no child {last} to replace"))? = new;
                    }
                }
            }
            "text" => match self.at(&path)? {
                Node::Text(t) => *t = obj["text"].as_str().unwrap().to_string(),
                Node::El { tag, .. } => return Err(format!("`text` on <{tag}>, an element")),
            },
            "attrs" => {
                let Node::El { tag, attrs, .. } = self.at(&path)? else { return Err("`attrs` on a text node".into()) };
                for k in obj["remove"].as_array().unwrap() {
                    let k = k.as_str().unwrap();
                    let i = attrs.iter().position(|(n, _)| n == k).ok_or_else(|| format!("<{tag}> has no `{k}` to remove"))?;
                    attrs.remove(i);
                }
                let tag = tag.clone();
                for kv in obj["set"].as_array().unwrap() {
                    let (k, v) = pair(kv).unwrap();
                    attribute(&tag, &k, &v)?;
                    match attrs.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&k)) {
                        Some(slot) if slot.0 == k => slot.1 = v,
                        Some(slot) => return Err(format!("<{tag}>: setting `{k}` would give it a second `{}`", slot.0)),
                        None => attrs.push((k, v)),
                    }
                }
            }
            "insert" => {
                let new = node_of(&obj["node"])?;
                let at = index("at");
                let kids = self.kids(&path)?;
                if at > kids.len() {
                    return Err(format!("insert at {at}, past the end of {} children", kids.len()));
                }
                kids.insert(at, new);
            }
            "remove" => {
                let at = index("at");
                let kids = self.kids(&path)?;
                if at >= kids.len() {
                    return Err(format!("no child {at} to remove (of {})", kids.len()));
                }
                kids.remove(at);
            }
            "move" => {
                let (from, to) = (index("from"), index("to"));
                let kids = self.kids(&path)?;
                if from >= kids.len() {
                    return Err(format!("no child {from} to move (of {})", kids.len()));
                }
                let n = kids.remove(from);
                if to > kids.len() {
                    return Err(format!("move to {to}, past the end of the {} other children", kids.len()));
                }
                kids.insert(to, n);
            }
            other => unreachable!("`{other}` is in the spec but the checker cannot apply it"),
        }
        Ok(())
    }

    /// The node a path names.
    fn at(&mut self, path: &[usize]) -> Result<&mut Node, String> {
        let mut n = self.root.as_mut().ok_or("no tree yet: a subscription starts with a `replace` of `[]`")?;
        for (depth, &i) in path.iter().enumerate() {
            n = match n {
                Node::El { kids, .. } => {
                    let len = kids.len();
                    kids.get_mut(i).ok_or_else(|| format!("{:?} names no node: there are {len} children at {:?}", path, &path[..depth]))?
                }
                Node::Text(_) => return Err(format!("{:?} goes through a text node at {:?}", path, &path[..depth])),
            };
        }
        Ok(n)
    }

    /// The children of the element a path names.
    fn kids(&mut self, path: &[usize]) -> Result<&mut Vec<Node>, String> {
        match self.at(path)? {
            Node::El { kids, .. } => Ok(kids),
            Node::Text(_) => Err(format!("{path:?} is a text node, which has no children")),
        }
    }
}

fn kind(f: &Field, x: &Value) -> Result<(), String> {
    let ok = match f.kind {
        Kind::Version => x.as_i64().is_some(),
        Kind::Ops => x.is_array(),
        Kind::Str => x.is_string(),
        Kind::OneOf(set) => x.as_str().is_some_and(|s| set.contains(&s)),
        Kind::Hash => x.as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        Kind::Acks => x.as_array().is_some_and(|a| a.iter().all(|s| s.as_str().is_some_and(|s| s.chars().count() <= ACK_MAX))),
        Kind::Requests => requests_ok(x),
    };
    if ok { Ok(()) } else { Err(format!("`{}` is not {:?}: {}", f.name, f.kind, short(x))) }
}

/// A frame's `requests`: exactly `add` and `cancel`, not both empty.
fn requests_ok(x: &Value) -> bool {
    let key = |k: &Value| k.as_str().is_some_and(|s| !s.is_empty() && s.chars().count() <= REQUEST_KEY_MAX);
    let Some(o) = x.as_object() else { return false };
    let (Some(add), Some(cancel)) = (o.get("add").and_then(Value::as_array), o.get("cancel").and_then(Value::as_array)) else { return false };
    o.len() == 2
        && !(add.is_empty() && cancel.is_empty())
        && cancel.iter().all(key)
        && add.iter().all(|a| {
            a.as_object().is_some_and(|a| {
                a.len() == 3 && a.get("key").is_some_and(key) && a.get("kind").is_some_and(Value::is_string) && a.get("args").is_some_and(Value::is_object)
            })
        })
}

fn check_arg(name: &str, arg: Arg, x: &Value) -> Result<(), String> {
    let ok = match arg {
        Arg::Path => x.as_array().is_some_and(|a| a.iter().all(|i| i.as_u64().is_some())),
        Arg::Index => x.as_u64().is_some(),
        Arg::Str => x.is_string(),
        Arg::Node => return node_of(x).map(|_| ()),
        Arg::Pairs => x.as_array().is_some_and(|a| a.iter().all(|kv| pair(kv).is_some())),
        Arg::Names => x.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
    };
    if ok { Ok(()) } else { Err(format!("`{name}` is not {arg:?}: {}", short(x))) }
}
