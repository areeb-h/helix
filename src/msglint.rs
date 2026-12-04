//! `helix check --lint`'s message lint (ADR 0072): what the view can send, held against what
//! `update` handles.
//!
//! An app's messages are strings: a button says `click: "save"`, `update` says
//! `match e.msg { "save" => … , _ => m }`. A misspelt one on either side fails in silence —
//! the view's `"sve"` falls into `_ => m`, and an arm nothing sends is dead code that looks
//! alive. This pass reports both, and only when it can prove them:
//!
//! - **sent, not handled**: a string literal that reaches a message prop (`click`, `input`,
//!   `change`, `submit`, … the renderer's hooks, `docs/frames.md`), a subscription
//!   (`ui.every`, `ui.after`, `ui.environment`, `ui.lifecycle`) or a host request (`ui.request`, ADR 0071)
//!   from the code the app's `view`, `subscriptions` and `requests` reach, when `update` is
//!   one `match e.msg` whose arms are literals and whose catch-all returns the model
//!   unchanged (or that has no catch-all at all, so the event fails with "no arm matched").
//!   Any arm this pass cannot read — a guard, a pattern other than a string — makes it
//!   silent for every message.
//! - **handled, not sent**: a literal arm whose string no live code can send: no message
//!   position anywhere in the program may be computed (a field read, a call it cannot follow,
//!   an interpolation that starts with a hole), no interpolation starts with a prefix of it,
//!   and the string is not written anywhere else in the program's own (non-std) source.
//!
//! HOW A MESSAGE IS FOLLOWED. Values are tracked as sets of atoms: a literal, a literal prefix
//! (`"open:{id}"`), "dynamic", or "parameter `i` of function `f`, then this path of fields
//! and elements". A message position projects its value; a parameter is resolved at every live
//! call site of its function (a function used as a value — passed, stored, called as a
//! method — has unknown callers, so its parameters are dynamic); a call projects the callee's
//! body with its parameters bound to the arguments. That is how `ui.button("Stop", "stop")`
//! is seen to send `"stop"`: std.ui's `button` puts its `msg` in `{click: msg}`, `el` puts
//! that record in a node's `props`, and a node's `props` is a message position. Records,
//! arrays, `if`, `match`, `??`, `let`, `.get("k")`, element-preserving methods and lambdas
//! over an array's elements are followed; anything else is dynamic. Recursion, and a budget
//! of steps, make the answer dynamic too, never smaller.
//!
//! Never an error and never a change to the exit code: a finding is a lint note.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{BinOp, Expr, InterpPart, Pattern, RecordPart, Stmt};
use crate::module::{Loaded, EMBED_ROOT};

/// The props a renderer reads as a message to send (`docs/frames.md`, "Runtime hooks").
const EVENT_PROPS: [&str; 13] = [
    "click", "dblclick", "contextmenu", "input", "change", "submit", "dismiss", "scroll", "keydown", "drag",
    "reorder", "resize", "drop",
];

/// The props that are NOT a message, whatever they hold. Any other key of a props record may
/// be one for some renderer, so the "handled, not sent" half counts what it holds as sent.
const NON_MESSAGE_PROPS: [&str; 25] = [
    "class", "id", "role", "key", "value", "style", "transition", "aria", "data", "attrs", "enter", "exit",
    "layout", "share", "shortcuts", "reveal", "copy", "drag_axis", "drag_commit", "handle", "reorder_group",
    "onscreen", "roving", "tree_select", "tree_toggle",
];

/// `data-` attributes the page reads that are not messages.
const NON_MESSAGE_DATA: [&str; 11] = [
    "data-modal", "data-open", "data-effects", "data-scroll-target", "data-scroll-index", "data-scroll-step",
    "data-value", "data-value-type", "data-key", "data-theme", "data-perf",
];

/// Methods whose result's elements are elements of their receiver.
const ELEM_KEEPING: [&str; 9] = ["filter", "take", "drop", "reverse", "sort", "unique", "slice", "take_while", "drop_while"];

/// Methods whose one-parameter lambda is called with each element of the receiver.
const ELEM_LAMBDA: [&str; 9] = ["map", "filter", "flat_map", "each", "any", "all", "find", "count_where", "position"];

/// Steps of work before the pass gives up and reports nothing.
const BUDGET: usize = 400_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Keys {
    /// The props that send a message.
    Event,
    /// Every prop that might.
    Possible,
    /// The `attrs` that send one (`data-carousel`, `data-click`, …).
    AttrEvent,
    /// Every `data-` attribute that might.
    AttrPossible,
}

impl Keys {
    fn holds(self, k: &str) -> bool {
        match self {
            Keys::Event => EVENT_PROPS.contains(&k),
            Keys::Possible => !NON_MESSAGE_PROPS.contains(&k),
            Keys::AttrEvent => {
                k == "data-carousel" || k.strip_prefix("data-").is_some_and(|e| EVENT_PROPS.contains(&e))
            }
            Keys::AttrPossible => k.starts_with("data-") && !NON_MESSAGE_DATA.contains(&k),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Step {
    Field(String),
    Elem,
    /// Every field whose key is in the set, except those named (a later literal field
    /// overrode them).
    Keys(Keys, Vec<String>),
}

/// Where code is written: a function (`0..funcs`) or a top-level statement (`funcs + k`).
type Region = usize;

#[derive(Clone, Debug)]
enum Atom {
    Lit { s: String, line: usize, region: Region },
    Prefix(String),
    Dyn,
    Param { f: usize, i: usize, path: Vec<Step> },
}

#[derive(Clone, Default)]
struct Scope<'a>(Option<Rc<Frame<'a>>>);

struct Frame<'a> {
    name: Cow<'a, str>,
    bind: Bind<'a>,
    up: Scope<'a>,
}

#[derive(Clone)]
enum Bind<'a> {
    Param(usize),
    Expr(&'a Expr, Scope<'a>),
    /// A lambda's parameter that takes each element of this receiver.
    Elem(&'a Expr, Scope<'a>),
    Opaque,
}

impl<'a> Scope<'a> {
    fn with(&self, name: impl Into<Cow<'a, str>>, bind: Bind<'a>) -> Scope<'a> {
        Scope(Some(Rc::new(Frame { name: name.into(), bind, up: self.clone() })))
    }
    fn get(&self, name: &str) -> Option<&Bind<'a>> {
        let mut cur = &self.0;
        while let Some(f) = cur {
            if f.name == name {
                return Some(&f.bind);
            }
            cur = &f.up.0;
        }
        None
    }
}

#[derive(Clone)]
struct Here<'a> {
    region: Region,
    func: Option<usize>,
    scope: Scope<'a>,
    line: usize,
}

impl<'a> Here<'a> {
    fn at(&self, line: usize) -> Here<'a> {
        Here { line: if line > 0 { line } else { self.line }, ..self.clone() }
    }
    fn with(&self, name: impl Into<Cow<'a, str>>, bind: Bind<'a>) -> Here<'a> {
        Here { scope: self.scope.with(name, bind), ..self.clone() }
    }
}

struct Func<'a> {
    name: &'a str,
    params: Vec<&'a str>,
    defaults: Vec<Option<&'a Expr>>,
    body: &'a Expr,
    line: usize,
}

struct Site<'a> {
    args: Vec<&'a Expr>,
    here: Here<'a>,
}

#[derive(Clone, Copy, PartialEq)]
enum SinkKind {
    /// A node's `props` record.
    Props,
    /// A message itself (a timer's `msg`, an environment subscription).
    Msg,
}

struct Sink<'a> {
    kind: SinkKind,
    expr: &'a Expr,
    here: Here<'a>,
}

/// An app found in the program: the record that names its `update` and `view`.
struct App<'a> {
    update: (Vec<&'a str>, &'a Expr, usize),
    roots: Vec<Root>,
}

enum Root {
    Func(usize),
    Region(Region),
}

/// A parameter (function, position) and the path followed from it.
type UpKey = (usize, usize, Vec<Step>);
/// A function and the path followed from what it returns.
type CallKey = (usize, Vec<Step>);

struct An<'a> {
    funcs: Vec<Func<'a>>,
    /// Per region: written in the standard library.
    in_std: Vec<bool>,
    by_name: HashMap<&'a str, usize>,
    /// Top-level names: their value and region, or `None` when mutable or bound twice.
    globals: HashMap<&'a str, Option<(&'a Expr, Region)>>,
    sites: Vec<Vec<Site<'a>>>,
    sinks: Vec<Sink<'a>>,
    /// (function, the region that used it as a value).
    escapes: Vec<(usize, Region)>,
    edges: Vec<HashSet<usize>>,
    apps: Vec<(App<'a>, Region)>,
    live: Vec<bool>,
    budget: Cell<usize>,
    out_of_budget: Cell<bool>,
    memo_up: RefCell<HashMap<UpKey, Rc<Vec<Atom>>>>,
    active_up: RefCell<HashSet<UpKey>>,
    memo_call: RefCell<HashMap<CallKey, Rc<Vec<Atom>>>>,
    active_call: RefCell<HashSet<CallKey>>,
    active_global: RefCell<HashSet<String>>,
    /// Set when a result was cut short by recursion, so nothing computed under it is memoized.
    cycle: Cell<usize>,
}

/// One finding: the global line it is about, and its text (message, then a `help:` line).
pub struct Finding {
    pub file: String,
    pub line: usize,
    pub text: String,
}

/// The message lint for a loaded program. `shown` is the entry file's name as the user typed
/// it; other files are shown relative to the working directory.
pub fn lint(loaded: &Loaded, shown: &str) -> Vec<Finding> {
    let stmts = &loaded.stmts;
    let mut an = An::new(stmts, loaded);
    an.collect(stmts);
    if an.apps.is_empty() {
        return Vec::new();
    }
    an.liveness(stmts);
    let mut raw: Vec<(usize, String, bool)> = Vec::new();
    for (app, region) in &an.apps {
        an.check_app(app, *region, loaded, &mut raw);
        if an.out_of_budget.get() {
            return Vec::new();
        }
    }
    let entry = loaded.spans.len().saturating_sub(1);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (line, text, _) in raw {
        let (_, file, local) = crate::module::locate(&loaded.spans, line);
        if file.starts_with(EMBED_ROOT) {
            continue;
        }
        let is_entry = loaded.spans.get(entry).is_some_and(|s| s.filename == file);
        let name = if is_entry { shown.to_string() } else { crate::pathshow::shown_under_cwd(file) };
        if seen.insert((name.clone(), local, text.clone())) {
            out.push(Finding { file: name, line: local, text });
        }
    }
    out.sort_by(|a, b| (a.file.as_str(), a.line).cmp(&(b.file.as_str(), b.line)));
    out
}

fn is_ident(e: &Expr, name: &str) -> bool {
    matches!(e, Expr::Ident { name: n, .. } if n == name)
}

fn line_of(e: &Expr) -> usize {
    e.position().0
}

impl<'a> An<'a> {
    fn new(stmts: &'a [Stmt], loaded: &Loaded) -> An<'a> {
        let mut funcs = Vec::new();
        let mut by_name = HashMap::new();
        for s in stmts {
            if let Stmt::Func { name, params, defaults, body, line, .. } = s {
                let idx = funcs.len();
                funcs.push(Func {
                    name: name.as_str(),
                    params: params.iter().map(|(p, _)| p.as_str()).collect(),
                    defaults: defaults.iter().map(|d| d.as_ref()).collect(),
                    body,
                    line: *line,
                });
                // A second definition of a name is the checker's error; keep the first.
                by_name.entry(name.as_str()).or_insert(idx);
            }
        }
        let regions = funcs.len() + stmts.len();
        let mut globals: HashMap<&'a str, Option<(&'a Expr, Region)>> = HashMap::new();
        for (k, s) in stmts.iter().enumerate() {
            if let Stmt::Assign { name, mutable, value, .. } = s {
                let v = if *mutable { None } else { Some((value, funcs.len() + k)) };
                globals.entry(name.as_str()).and_modify(|e| *e = None).or_insert(v);
            }
        }
        let std_line = |line: usize| crate::module::locate(&loaded.spans, line.max(1)).1.starts_with(EMBED_ROOT);
        let mut in_std: Vec<bool> = funcs.iter().map(|f| std_line(f.line)).collect();
        for s in stmts {
            in_std.push(match s {
                Stmt::Func { line, .. } | Stmt::Assign { line, .. } | Stmt::Import { line, .. } => std_line(*line),
                Stmt::Expr(e) => std_line(crate::visit::expr_pos(e).map(|p| p.0).unwrap_or(0)),
            });
        }
        An {
            in_std,
            sites: (0..funcs.len()).map(|_| Vec::new()).collect(),
            funcs,
            by_name,
            globals,
            sinks: Vec::new(),
            escapes: Vec::new(),
            edges: vec![HashSet::new(); regions],
            apps: Vec::new(),
            live: vec![false; regions],
            budget: Cell::new(BUDGET),
            out_of_budget: Cell::new(false),
            memo_up: RefCell::default(),
            active_up: RefCell::default(),
            memo_call: RefCell::default(),
            active_call: RefCell::default(),
            active_global: RefCell::default(),
            cycle: Cell::new(0),
        }
    }

    fn tick(&self) -> bool {
        let b = self.budget.get();
        if b == 0 {
            self.out_of_budget.set(true);
            return false;
        }
        self.budget.set(b - 1);
        true
    }

    // ---- collection: call sites, sinks, uses as values, apps -----------------------------

    fn collect(&mut self, stmts: &'a [Stmt]) {
        let nf = self.funcs.len();
        let mut next_fn = 0;
        for (k, s) in stmts.iter().enumerate() {
            match s {
                Stmt::Func { .. } => {
                    // `funcs` holds the definitions in statement order.
                    let f = next_fn;
                    next_fn += 1;
                    let mut scope = Scope::default();
                    for (i, p) in self.funcs[f].params.iter().enumerate() {
                        scope = scope.with(*p, Bind::Param(i));
                    }
                    let here = Here { region: f, func: Some(f), scope, line: self.funcs[f].line };
                    for d in self.funcs[f].defaults.clone().into_iter().flatten() {
                        self.walk(d, &Here { scope: Scope::default(), ..here.clone() });
                    }
                    self.walk(self.funcs[f].body, &here);
                }
                Stmt::Assign { value, .. } | Stmt::Expr(value) => {
                    let here = Here { region: nf + k, func: None, scope: Scope::default(), line: line_of(value) };
                    self.walk(value, &here);
                }
                Stmt::Import { .. } => {}
            }
        }
    }

    fn user_fn(&self, name: &str, here: &Here<'a>) -> Option<usize> {
        if here.scope.get(name).is_some() {
            return None;
        }
        self.by_name.get(name).copied()
    }

    fn walk(&mut self, e: &'a Expr, here0: &Here<'a>) {
        let here = &here0.at(line_of(e));
        match e {
            Expr::Ident { name, .. } => {
                if let Some(f) = self.user_fn(name, here) {
                    self.escapes.push((f, here.region));
                    self.edges[here.region].insert(f);
                }
            }
            Expr::Call { name, args, .. } => {
                if let Some(f) = self.user_fn(name, here) {
                    self.sites[f].push(Site { args: args.iter().collect(), here: here.clone() });
                    self.edges[here.region].insert(f);
                }
                for a in args {
                    self.walk(a, here);
                }
            }
            Expr::Method { recv, name, args, named, ufcs, .. } => {
                let target = ufcs.as_deref().unwrap_or(name.as_str());
                if let Some(f) = self.user_fn(target, here) {
                    let mut all: Vec<&'a Expr> = vec![recv];
                    all.extend(args.iter());
                    self.sites[f].push(Site { args: all, here: here.clone() });
                    self.edges[here.region].insert(f);
                }
                self.walk(recv, here);
                for a in args {
                    match a {
                        Expr::Lambda { params, defaults, body, .. }
                            if params.len() == 1 && ELEM_LAMBDA.contains(&name.as_str()) =>
                        {
                            for d in defaults {
                                self.walk(d, here);
                            }
                            let inner = here.with(params[0].as_str(), Bind::Elem(recv, here.scope.clone()));
                            self.walk(body, &inner);
                        }
                        _ => self.walk(a, here),
                    }
                }
                for (_, v) in named {
                    self.walk(v, here);
                }
            }
            Expr::Lambda { params, defaults, body, .. } => {
                for d in defaults {
                    self.walk(d, here);
                }
                let mut inner = here.clone();
                for p in params {
                    inner = inner.with(p.as_str(), Bind::Opaque);
                }
                self.walk(body, &inner);
            }
            Expr::Let { bindings, body, .. } => {
                let mut cur = here.clone();
                for (name, v) in bindings {
                    self.walk(v, &cur);
                    let bind = Bind::Expr(v, cur.scope.clone());
                    cur = cur.with(name, bind);
                }
                self.walk(body, &cur);
            }
            Expr::Match { scrutinee, arms, .. } => {
                self.walk(scrutinee, here);
                for arm in arms {
                    let mut inner = here.clone();
                    for n in crate::interp::pattern_binding_names(&arm.pattern) {
                        inner = inner.with(n, Bind::Opaque);
                    }
                    if let Some(g) = &arm.guard {
                        self.walk(g, &inner);
                    }
                    self.walk(&arm.body, &inner);
                }
            }
            Expr::Record(fields) => {
                let has = |k: &str| fields.iter().any(|(n, _)| n == k);
                if has("tag")
                    && let Some((_, p)) = fields.iter().rev().find(|(n, _)| n == "props")
                {
                    self.sinks.push(Sink { kind: SinkKind::Props, expr: p, here: here.clone() });
                }
                // A timer, an environment or lifecycle subscription (ADR 0075), where they are
                // made: anywhere in the program's own code, and in std.ui only by `every`,
                // `environment` and `lifecycle` — its runtime copies the timers it was given
                // (`{every, msg: x.msg, …}`), and those copies send nothing new.
                let constructor = !self.in_std[here.region]
                    || here.func.is_some_and(|f| {
                        matches!(crate::module::bare_name(self.funcs[f].name), "every" | "environment" | "lifecycle" | "request")
                    });
                if constructor
                    && has("every")
                    && let Some((_, m)) = fields.iter().rev().find(|(n, _)| n == "msg")
                {
                    self.sinks.push(Sink { kind: SinkKind::Msg, expr: m, here: here.clone() });
                }
                if constructor && fields.len() == 1 && (fields[0].0 == "environment" || fields[0].0 == "lifecycle") {
                    self.sinks.push(Sink { kind: SinkKind::Msg, expr: &fields[0].1, here: here.clone() });
                }
                // A host request (ADR 0071): `ui.request(msg, kind, …)` makes `{request: kind,
                // msg, …}`, and its result comes back to `update` as an event named `msg`.
                if constructor
                    && has("request")
                    && let Some((_, m)) = fields.iter().rev().find(|(n, _)| n == "msg")
                {
                    self.sinks.push(Sink { kind: SinkKind::Msg, expr: m, here: here.clone() });
                }
                if has("update")
                    && has("view")
                    && let Some(app) = self.app_of(fields, here)
                {
                    self.apps.push((app, here.region));
                }
                for (_, v) in fields {
                    self.walk(v, here);
                }
            }
            Expr::RecordUpdate { parts, .. } => {
                let spread = parts.iter().any(|p| matches!(p, RecordPart::Spread(_)));
                if spread {
                    for p in parts {
                        if let RecordPart::Field(k, v) = p
                            && k == "props"
                        {
                            self.sinks.push(Sink { kind: SinkKind::Props, expr: v, here: here.clone() });
                        }
                    }
                }
                for p in parts {
                    self.walk(p.expr(), here);
                }
            }
            _ => crate::visit::for_each_child(e, &mut |c| self.walk(c, here)),
        }
    }

    fn app_of(&self, fields: &'a [(String, Expr)], here: &Here<'a>) -> Option<App<'a>> {
        let get = |k: &str| fields.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v);
        let update = match get("update")? {
            Expr::Ident { name, .. } => {
                let f = self.user_fn(name, here)?;
                let func = &self.funcs[f];
                (func.params.clone(), func.body, func.line)
            }
            Expr::Lambda { params, body, .. } => {
                (params.iter().map(|p| p.as_str()).collect(), &**body, here.line)
            }
            _ => return None,
        };
        let mut roots = Vec::new();
        for key in ["view", "subscriptions", "requests"] {
            match get(key) {
                None => {}
                Some(Expr::Ident { name, .. }) => roots.push(Root::Func(self.user_fn(name, here)?)),
                Some(Expr::Lambda { .. }) => roots.push(Root::Region(here.region)),
                Some(_) => return None,
            }
        }
        Some(App { update, roots })
    }

    fn liveness(&mut self, stmts: &'a [Stmt]) {
        let nf = self.funcs.len();
        let mut stack: Vec<Region> = Vec::new();
        for (k, s) in stmts.iter().enumerate() {
            if !matches!(s, Stmt::Func { .. }) {
                stack.push(nf + k);
            }
        }
        for (f, func) in self.funcs.iter().enumerate() {
            let bare = crate::module::bare_name(func.name);
            if bare == "main" || bare.starts_with("test_") {
                stack.push(f);
            }
        }
        while let Some(r) = stack.pop() {
            if std::mem::replace(&mut self.live[r], true) {
                continue;
            }
            stack.extend(self.edges[r].iter().copied().filter(|f| !self.live[*f]));
        }
    }

    // ---- projection ------------------------------------------------------------------------

    /// What `e` can be after following `path` from it: atoms in terms of literals and of the
    /// parameters of `here.func`.
    fn project(&self, e: &'a Expr, path: &[Step], here0: &Here<'a>, depth: usize) -> Vec<Atom> {
        if depth > 64 || !self.tick() {
            return vec![Atom::Dyn];
        }
        let here = &here0.at(line_of(e));
        let d = depth + 1;
        let first = path.first();
        let rest = if path.is_empty() { path } else { &path[1..] };
        match e {
            Expr::Str(s) => match first {
                None if s.is_empty() => vec![],
                None => vec![Atom::Lit { s: s.clone(), line: here.line, region: here.region }],
                Some(_) => vec![],
            },
            Expr::Interp(parts) => {
                if first.is_some() {
                    return vec![];
                }
                if parts.iter().all(|p| matches!(p, InterpPart::Lit(_))) {
                    let s: String = parts
                        .iter()
                        .map(|p| match p {
                            InterpPart::Lit(s) => s.as_str(),
                            InterpPart::Expr(..) => "",
                        })
                        .collect();
                    return if s.is_empty() { vec![] } else { vec![Atom::Lit { s, line: here.line, region: here.region }] };
                }
                match parts.first() {
                    Some(InterpPart::Lit(p)) if !p.is_empty() => vec![Atom::Prefix(p.clone())],
                    _ => vec![Atom::Dyn],
                }
            }
            Expr::Missing => vec![],
            Expr::Ident { name, .. } => match here.scope.get(name) {
                Some(Bind::Param(i)) => match here.func {
                    Some(f) => vec![Atom::Param { f, i: *i, path: path.to_vec() }],
                    None => vec![Atom::Dyn],
                },
                Some(Bind::Expr(v, sc)) => self.project(v, path, &Here { scope: sc.clone(), ..here.clone() }, d),
                Some(Bind::Elem(r, sc)) => {
                    let mut p = vec![Step::Elem];
                    p.extend_from_slice(path);
                    self.project(r, &p, &Here { scope: sc.clone(), ..here.clone() }, d)
                }
                Some(Bind::Opaque) => vec![Atom::Dyn],
                None => self.global(name, path, d),
            },
            Expr::If { then_branch, else_branch, .. } => {
                let mut out = self.project(then_branch, path, here, d);
                out.extend(self.project(else_branch, path, here, d));
                out
            }
            Expr::Match { arms, .. } => {
                let mut out = Vec::new();
                for arm in arms {
                    let mut inner = here.clone();
                    for n in crate::interp::pattern_binding_names(&arm.pattern) {
                        inner = inner.with(n, Bind::Opaque);
                    }
                    out.extend(self.project(&arm.body, path, &inner, d));
                }
                out
            }
            Expr::Binary { op: BinOp::Coalesce, left, right, .. } => {
                let mut out = self.project(left, path, here, d);
                out.extend(self.project(right, path, here, d));
                out
            }
            Expr::Let { bindings, body, .. } => {
                let mut cur = here.clone();
                for (name, v) in bindings {
                    let bind = Bind::Expr(v, cur.scope.clone());
                    cur = cur.with(name, bind);
                }
                self.project(body, path, &cur, d)
            }
            Expr::Field { recv, name, .. } | Expr::FieldOrMissing { recv, name, .. } => {
                let mut p = vec![Step::Field(name.clone())];
                p.extend_from_slice(path);
                self.project(recv, &p, here, d)
            }
            Expr::Index { recv, index, .. } => {
                let step = match &**index {
                    Expr::Str(k) => Step::Field(k.clone()),
                    _ => Step::Elem,
                };
                let mut p = vec![step];
                p.extend_from_slice(path);
                self.project(recv, &p, here, d)
            }
            Expr::Part { recv, .. } => {
                let mut p = vec![Step::Elem];
                p.extend_from_slice(path);
                self.project(recv, &p, here, d)
            }
            Expr::Method { recv, name, args, .. } if name == "get" && matches!(args.as_slice(), [Expr::Str(_)] | [Expr::Str(_), _]) => {
                let Expr::Str(k) = &args[0] else { unreachable!() };
                let mut p = vec![Step::Field(k.clone())];
                p.extend_from_slice(path);
                let mut out = self.project(recv, &p, here, d);
                if let Some(dflt) = args.get(1) {
                    out.extend(self.project(dflt, path, here, d));
                }
                out
            }
            Expr::Method { recv, name, .. } if matches!(first, Some(Step::Elem)) && ELEM_KEEPING.contains(&name.as_str()) => {
                self.project(recv, path, here, d)
            }
            Expr::Method { recv, name, args, .. } if matches!(first, Some(Step::Elem)) && name == "concat" => {
                let mut out = self.project(recv, path, here, d);
                for a in args {
                    out.extend(self.project(a, path, here, d));
                }
                out
            }
            Expr::Method { recv, name, args, .. } if args.is_empty() && (name == "first" || name == "last") => {
                let mut p = vec![Step::Elem];
                p.extend_from_slice(path);
                self.project(recv, &p, here, d)
            }
            // Markup's `attrs` with names that are not identifiers: `[("data-x", v)].to_dict()`.
            Expr::Method { recv, name, args, .. } if name == "to_dict" && args.is_empty() => match (&**recv, first) {
                (Expr::Array(items), Some(Step::Field(_) | Step::Keys(..)))
                    if items.iter().all(|t| matches!(t, Expr::Tuple(p) if p.len() == 2 && matches!(p[0], Expr::Str(_)))) =>
                {
                    let mut out = Vec::new();
                    for t in items {
                        let Expr::Tuple(p) = t else { continue };
                        let Expr::Str(k) = &p[0] else { continue };
                        let hit = match first {
                            Some(Step::Field(f)) => f == k,
                            Some(Step::Keys(ks, except)) => ks.holds(k) && !except.contains(k),
                            _ => false,
                        };
                        if hit {
                            out.extend(self.project(&p[1], rest, here, d));
                        }
                    }
                    out
                }
                _ => vec![Atom::Dyn],
            },
            Expr::Call { name, args, .. } => match self.user_fn(name, here) {
                Some(g) => self.through_call(g, args.iter().collect(), path, here, d),
                None => vec![Atom::Dyn],
            },
            Expr::Array(xs) | Expr::Tuple(xs) => match first {
                Some(Step::Elem) => xs.iter().flat_map(|x| self.project(x, rest, here, d)).collect(),
                Some(_) => vec![],
                None => vec![Atom::Dyn],
            },
            Expr::Record(fields) => match first {
                Some(Step::Field(k)) => match fields.iter().rev().find(|(n, _)| n == k) {
                    Some((_, v)) => self.project(v, rest, here, d),
                    None => vec![],
                },
                Some(Step::Keys(ks, except)) => {
                    let mut out = Vec::new();
                    let mut done: HashSet<&str> = HashSet::new();
                    for (k, v) in fields.iter().rev() {
                        if ks.holds(k) && !except.contains(k) && done.insert(k) {
                            out.extend(self.project(v, rest, here, d));
                        }
                    }
                    out
                }
                Some(Step::Elem) => vec![],
                None => vec![Atom::Dyn],
            },
            Expr::RecordUpdate { parts, .. } => match first {
                Some(Step::Field(k)) => {
                    let mut out = Vec::new();
                    for p in parts.iter().rev() {
                        match p {
                            RecordPart::Field(n, v) if n == k => {
                                out.extend(self.project(v, rest, here, d));
                                break;
                            }
                            RecordPart::Field(..) => {}
                            RecordPart::Spread(s) => out.extend(self.project(s, path, here, d)),
                        }
                    }
                    out
                }
                Some(Step::Keys(ks, except)) => {
                    let mut out = Vec::new();
                    let mut later: Vec<String> = except.clone();
                    for p in parts.iter().rev() {
                        match p {
                            RecordPart::Field(n, v) => {
                                if ks.holds(n) && !later.contains(n) {
                                    out.extend(self.project(v, rest, here, d));
                                }
                                later.push(n.clone());
                            }
                            RecordPart::Spread(s) => {
                                let mut p2 = vec![Step::Keys(*ks, later.clone())];
                                p2.extend_from_slice(rest);
                                out.extend(self.project(s, &p2, here, d));
                            }
                        }
                    }
                    out
                }
                Some(Step::Elem) => vec![],
                None => vec![Atom::Dyn],
            },
            _ => vec![Atom::Dyn],
        }
    }

    /// A top-level name's value, followed along `path`.
    fn global(&self, name: &str, path: &[Step], depth: usize) -> Vec<Atom> {
        let Some(Some((v, region))) = self.globals.get(name) else { return vec![Atom::Dyn] };
        if !self.active_global.borrow_mut().insert(name.to_string()) {
            self.cycle.set(self.cycle.get() + 1);
            return vec![];
        }
        let here = Here { region: *region, func: None, scope: Scope::default(), line: line_of(v) };
        let out = self.project(v, path, &here, depth);
        self.active_global.borrow_mut().remove(name);
        out
    }

    /// What a call of `g` returns, followed along `path`, with `g`'s parameters replaced by
    /// what this call passes.
    fn through_call(&self, g: usize, args: Vec<&'a Expr>, path: &[Step], here: &Here<'a>, depth: usize) -> Vec<Atom> {
        let summary = self.summary(g, path, depth);
        let mut out = Vec::new();
        for a in summary.iter() {
            match a {
                Atom::Param { f, i, path: p } if *f == g => {
                    if let Some((arg, at)) = self.arg(g, &args, *i) {
                        out.extend(self.project(arg, p, &at.unwrap_or_else(|| here.clone()), depth + 1));
                    }
                }
                other => out.push(other.clone()),
            }
        }
        out
    }

    /// Argument `i` of a call of `g`: what was passed, or the parameter's default (read in
    /// an empty scope), or nothing.
    fn arg(&self, g: usize, args: &[&'a Expr], i: usize) -> Option<(&'a Expr, Option<Here<'a>>)> {
        if let Some(a) = args.get(i) {
            return Some((a, None));
        }
        let d = self.funcs[g].defaults.get(i).copied().flatten()?;
        Some((d, Some(Here { region: g, func: None, scope: Scope::default(), line: self.funcs[g].line })))
    }

    fn summary(&self, g: usize, path: &[Step], depth: usize) -> Rc<Vec<Atom>> {
        let key = (g, path.to_vec());
        if let Some(r) = self.memo_call.borrow().get(&key) {
            return Rc::clone(r);
        }
        if !self.active_call.borrow_mut().insert(key.clone()) {
            self.cycle.set(self.cycle.get() + 1);
            return Rc::new(Vec::new());
        }
        let before = self.cycle.get();
        let func = &self.funcs[g];
        let mut scope = Scope::default();
        for (i, p) in func.params.iter().enumerate() {
            scope = scope.with(*p, Bind::Param(i));
        }
        let here = Here { region: g, func: Some(g), scope, line: func.line };
        let r = Rc::new(self.project(func.body, path, &here, depth + 1));
        self.active_call.borrow_mut().remove(&key);
        if self.cycle.get() == before {
            self.memo_call.borrow_mut().insert(key, Rc::clone(&r));
        }
        r
    }

    // ---- resolution of parameters at their call sites -------------------------------------

    /// `atoms` with every parameter replaced by what live call sites pass: literals, prefixes
    /// and "dynamic" only.
    fn resolve(&self, atoms: Vec<Atom>) -> Vec<Atom> {
        let mut out = Vec::new();
        for a in atoms {
            match a {
                Atom::Param { f, i, path } => out.extend(self.up(f, i, path).iter().cloned()),
                other => out.push(other),
            }
        }
        out
    }

    fn up(&self, f: usize, i: usize, path: Vec<Step>) -> Rc<Vec<Atom>> {
        let key = (f, i, path);
        if let Some(r) = self.memo_up.borrow().get(&key) {
            return Rc::clone(r);
        }
        if !self.active_up.borrow_mut().insert(key.clone()) {
            self.cycle.set(self.cycle.get() + 1);
            return Rc::new(Vec::new());
        }
        let before = self.cycle.get();
        let mut out = Vec::new();
        if self.escapes.iter().any(|(g, r)| *g == f && self.live[*r]) {
            out.push(Atom::Dyn);
        }
        for site in &self.sites[f] {
            if !self.live[site.here.region] || self.out_of_budget.get() {
                continue;
            }
            if let Some((arg, at)) = self.arg(f, &site.args, i) {
                let here = at.unwrap_or_else(|| site.here.clone());
                let atoms = self.project(arg, &key.2, &here, 0);
                out.extend(self.resolve(atoms));
            }
        }
        self.active_up.borrow_mut().remove(&key);
        let r = Rc::new(out);
        if self.cycle.get() == before {
            self.memo_up.borrow_mut().insert(key, Rc::clone(&r));
        }
        r
    }

    /// Everything the live sinks can send: with `definite`, only the props that do send one.
    fn sends(&self, definite: bool) -> Vec<Atom> {
        let (props, attrs) = if definite { (Keys::Event, Keys::AttrEvent) } else { (Keys::Possible, Keys::AttrPossible) };
        let mut out = Vec::new();
        for s in &self.sinks {
            if !self.live[s.here.region] {
                continue;
            }
            let atoms = match s.kind {
                SinkKind::Msg => self.project(s.expr, &[], &s.here, 0),
                SinkKind::Props => {
                    let mut a = self.project(s.expr, &[Step::Keys(props, vec![])], &s.here, 0);
                    a.extend(self.project(s.expr, &[Step::Field("attrs".into()), Step::Keys(attrs, vec![])], &s.here, 0));
                    a
                }
            };
            out.extend(self.resolve(atoms));
            if self.out_of_budget.get() {
                return vec![Atom::Dyn];
            }
        }
        out
    }

    // ---- the two findings ------------------------------------------------------------------

    fn check_app(&self, app: &App<'a>, region: Region, loaded: &Loaded, raw: &mut Vec<(usize, String, bool)>) {
        let (params, body, uline) = &app.update;
        let [m, ev, ..] = params.as_slice() else { return };
        // `update`'s body: `match e.msg { … }`, perhaps after `let`/`do` bindings that leave
        // `m` and `e` alone.
        let mut cur = *body;
        while let Expr::Let { bindings, body, .. } = cur {
            if bindings.iter().any(|(n, _)| n == m || n == ev) {
                return;
            }
            cur = body;
        }
        let Expr::Match { scrutinee, arms, line: mline, .. } = cur else { return };
        let Expr::Field { recv, name, .. } = &**scrutinee else { return };
        if name != "msg" || !is_ident(recv, ev) {
            return;
        }

        enum Arm {
            Lits(Vec<String>),
            Prefix(String),
            Swallow,
            Handles,
            Unknown,
        }
        let mut kinds = Vec::new();
        for arm in arms {
            let lits = |p: &Pattern| -> Option<Vec<String>> {
                match p {
                    Pattern::Str(s) => Some(vec![s.clone()]),
                    Pattern::Or(alts) => alts
                        .iter()
                        .map(|a| match a {
                            Pattern::Str(s) => Some(s.clone()),
                            _ => None,
                        })
                        .collect(),
                    _ => None,
                }
            };
            let kind = match (&arm.pattern, &arm.guard) {
                (p, None) if lits(p).is_some() => Arm::Lits(lits(p).unwrap_or_default()),
                (Pattern::Wildcard, None) => {
                    if is_ident(&arm.body, m) { Arm::Swallow } else { Arm::Handles }
                }
                (Pattern::Bind(x), None) => {
                    if x != m && is_ident(&arm.body, m) { Arm::Swallow } else { Arm::Handles }
                }
                (Pattern::Bind(x), Some(Expr::Method { recv, name, args, .. }))
                    if name == "starts_with" && is_ident(recv, x) && matches!(args.as_slice(), [Expr::Str(_)]) =>
                {
                    match &args[0] {
                        Expr::Str(p) => Arm::Prefix(p.clone()),
                        _ => Arm::Unknown,
                    }
                }
                _ => Arm::Unknown,
            };
            let stop = matches!(kind, Arm::Swallow | Arm::Handles);
            kinds.push(kind);
            if stop {
                break;
            }
        }
        let readable = !kinds.iter().any(|k| matches!(k, Arm::Unknown));
        let handled: Vec<&str> = kinds
            .iter()
            .filter_map(|k| match k {
                Arm::Lits(l) => Some(l.iter().map(|s| s.as_str())),
                _ => None,
            })
            .flatten()
            .collect();
        let ends = kinds.last();

        // (a) sent by this app's view, subscriptions or requests, and not handled.
        if readable && !matches!(ends, Some(Arm::Handles)) {
            let reach = self.reach(app, region);
            let swallow = matches!(ends, Some(Arm::Swallow));
            for a in self.sends(true) {
                let Atom::Lit { s, line, region } = a else { continue };
                if !reach.contains(&region) || handled.contains(&s.as_str()) {
                    continue;
                }
                if kinds.iter().any(|k| matches!(k, Arm::Prefix(p) if s.starts_with(p.as_str()))) {
                    continue;
                }
                let at = find_line(loaded, line, &format!("\"{s}\""));
                let close = crate::error::suggest(&s, &handled)
                    .map(|c| format!("did you mean `{c}`? "))
                    .unwrap_or_default();
                let why = if swallow {
                    format!("`update`'s `_ => {m}` drops it without a word")
                } else {
                    "`update` has no arm for it, so the event fails with \"no arm matched\"".to_string()
                };
                raw.push((
                    at,
                    format!(
                        "the view sends `{s}`, but `update` has no arm for it — {why}.\n  \
                         help: {close}fix the spelling where it is sent, or add an arm for it — `\"{s}\" => {m}` \
                         if dropping it is what you mean."
                    ),
                    true,
                ));
            }
        }
        if self.out_of_budget.get() {
            return;
        }

        // (b) handled, and nothing can send it.
        let possible = self.sends(false);
        if possible.iter().any(|a| matches!(a, Atom::Dyn)) || self.out_of_budget.get() {
            return;
        }
        let strings = written(loaded);
        for k in &kinds {
            let Arm::Lits(lits) = k else { continue };
            for s in lits {
                let sent = possible.iter().any(|a| match a {
                    Atom::Lit { s: x, .. } => x == s,
                    Atom::Prefix(p) => s.starts_with(p.as_str()),
                    _ => true,
                });
                if sent || strings.could_be(s) {
                    continue;
                }
                let at = find_line(loaded, (*mline).max(*uline), &format!("\"{s}\""));
                let sent_names: Vec<String> = possible
                    .iter()
                    .filter_map(|a| match a {
                        Atom::Lit { s, .. } if !handled.contains(&s.as_str()) => Some(s.clone()),
                        _ => None,
                    })
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let refs: Vec<&str> = sent_names.iter().map(|s| s.as_str()).collect();
                let help = match crate::error::suggest(s, &refs) {
                    Some(c) => format!("the view sends `{c}`, which no arm handles: is it this one misspelt? Otherwise, send it from the view or remove the arm."),
                    None => "send it from the view, or remove the arm.".to_string(),
                };
                raw.push((
                    at,
                    format!(
                        "`update` handles `{s}`, but nothing sends it — no view, timer or other string in \
                         the program says `{s}`.\n  help: {help}"
                    ),
                    false,
                ));
            }
        }
    }

    /// The regions an app's `view`, `subscriptions` and `requests` can reach.
    fn reach(&self, app: &App<'a>, _region: Region) -> HashSet<Region> {
        let mut seen = HashSet::new();
        let mut stack: Vec<Region> = Vec::new();
        for r in &app.roots {
            match r {
                Root::Func(f) => stack.push(*f),
                Root::Region(r) => stack.push(*r),
            }
        }
        while let Some(r) = stack.pop() {
            if !seen.insert(r) {
                continue;
            }
            stack.extend(self.edges[r].iter().copied());
        }
        seen
    }
}

/// What the program's own files (not the standard library's) write as strings: each plain
/// literal, and each interpolation's literal pieces.
struct Written {
    plain: HashSet<String>,
    interps: Vec<Vec<String>>,
}

impl Written {
    /// Whether some string the program writes could be `s`: a literal equal to it, or an
    /// interpolation whose every literal piece is in it.
    fn could_be(&self, s: &str) -> bool {
        self.plain.contains(s) || self.interps.iter().any(|parts| parts.iter().all(|p| s.contains(p.as_str())))
    }
}

fn written(loaded: &Loaded) -> Written {
    let mut out = Written { plain: HashSet::new(), interps: Vec::new() };
    for s in &loaded.stmts {
        let line = match s {
            Stmt::Func { line, .. } | Stmt::Assign { line, .. } | Stmt::Import { line, .. } => *line,
            Stmt::Expr(e) => crate::visit::expr_pos(e).map(|p| p.0).unwrap_or(0),
        };
        if crate::module::locate(&loaded.spans, line.max(1)).1.starts_with(EMBED_ROOT) {
            continue;
        }
        crate::visit::walk_stmt(s, &mut |e| match e {
            Expr::Str(t) => {
                out.plain.insert(t.clone());
            }
            Expr::Interp(parts) => out.interps.push(
                parts
                    .iter()
                    .filter_map(|p| match p {
                        InterpPart::Lit(t) if !t.is_empty() => Some(t.clone()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => {}
        });
    }
    out
}

/// The line a finding about `needle` belongs on: the first line at or after `line` (in the
/// same file, within the next 40) that contains it, else `line`.
fn find_line(loaded: &Loaded, line: usize, needle: &str) -> usize {
    let (src, _, local) = crate::module::locate(&loaded.spans, line.max(1));
    for (k, text) in src.lines().enumerate().skip(local.saturating_sub(1)).take(40) {
        if !text.trim_start().starts_with('#') && text.contains(needle) {
            return line + (k + 1 - local);
        }
    }
    line
}
