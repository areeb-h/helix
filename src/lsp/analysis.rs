//! One document's analysis (ADR 0078 D3): the loader, the checker with its probe, the fold
//! and the lints, run over the document's text exactly as `helix check --lint` runs them over
//! a file — plus recovery, so a mistake in one place leaves the rest of the file answering.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use rustc_hash::FxHashMap;

use crate::error::HelixError;
use crate::token::{Tok, Token};
use crate::types::{self, Fact, Type};

/// How many failed top-level items one analysis blanks before it gives up.
const MAX_RECOVERIES: usize = 8;

/// A problem to publish, at a Helix position of the DOCUMENT (1-based line and column).
#[derive(Debug, Clone)]
pub struct Diag {
    pub line: usize,
    pub col: usize,
    /// LSP's severity: 1 error, 2 warning, 3 information.
    pub severity: u8,
    pub message: String,
    /// Underline the whole line rather than the token at `col` (a lint knows only a line).
    pub whole_line: bool,
}

/// A top-level definition of one module: a `fn` or a value.
#[derive(Debug, Clone)]
pub struct Def {
    /// The name as written (never mangled).
    pub name: String,
    /// Where its name is written, in its own file (1-based line and column).
    pub line: usize,
    pub col: usize,
    pub is_fn: bool,
    pub exported: bool,
    /// The parameter names, for a `fn`.
    pub params: Vec<String>,
    /// `fn button(caption, msg, variant = "default")`, or the value's first line.
    pub header: String,
    /// The comment block above it, joined into prose.
    pub doc: String,
}

/// What the server knows of one loaded module, which depends only on its text — so std's is
/// made once per server and shared by every analysis ([`ModuleCache`]).
pub struct ModuleInfo {
    /// The loader's name for it: a canonical path, or `<helix>/std/ui.helix` for std.
    pub filename: String,
    pub defs: Vec<Def>,
}

impl ModuleInfo {
    pub fn def(&self, name: &str) -> Option<&Def> {
        self.defs.iter().find(|d| d.name == name)
    }
}

/// What the server keeps between analyses: [`ModuleInfo`]s by file name and text, and for each
/// open file the modules under it, loaded, rewritten and checked once (ADR 0078 D3).
#[derive(Default)]
pub struct ModuleCache {
    map: FxHashMap<(String, u64), Rc<ModuleInfo>>,
    files: FxHashMap<PathBuf, Kept>,
}

/// The modules under one file, and the checker that has checked them.
#[derive(Default)]
struct Kept {
    modules: crate::module::EditorModules,
    base: Option<(u64, Rc<types::EditorBase>)>,
}

impl Kept {
    /// The checker after the modules, made again only when they changed.
    fn base(&mut self) -> Rc<types::EditorBase> {
        let g = self.modules.generation();
        match &self.base {
            Some((at, b)) if *at == g => b.clone(),
            _ => {
                let b = Rc::new(types::EditorBase::new(self.modules.stmts()));
                self.base = Some((g, b.clone()));
                b
            }
        }
    }
}

impl ModuleCache {
    /// Forget the modules kept for `path` (its document was closed).
    pub fn forget(&mut self, path: &Path) {
        self.files.remove(&entry_name(path));
    }
}

/// The program as the checker saw it.
pub struct Program {
    /// Every module loaded, in the loader's order (post-order: the entry last).
    pub modules: Vec<Rc<ModuleInfo>>,
    pub entry: usize,
    /// The entry's line 1 is global line `offset + 1`.
    pub offset: usize,
    /// Whether names were namespaced (`m<N>$name`), i.e. more than one file was loaded.
    pub multi: bool,
    /// The entry's whole-module imports: alias → module index.
    pub imports: Vec<(String, usize)>,
    /// The names the entry imports unqualified: name → module index.
    pub selected: Vec<(String, usize)>,
    /// What the checker recorded, by GLOBAL position.
    pub facts: FxHashMap<(usize, usize), Fact>,
    /// Every name bound at the end of the program, with its type (names as the checker has
    /// them: mangled in a multi-module program).
    pub globals: FxHashMap<String, Type>,
}

impl Program {
    /// The fact at a position of the entry file.
    pub fn fact(&self, line: usize, col: usize) -> Option<&Fact> {
        self.facts.get(&(line + self.offset, col))
    }

    /// The name the checker gives a top-level name of module `m`.
    pub fn mangled(&self, m: usize, name: &str) -> String {
        if self.multi { format!("m{m}${name}") } else { name.to_string() }
    }

    /// The module an alias of the entry names.
    pub fn import(&self, alias: &str) -> Option<usize> {
        self.imports.iter().find(|(a, _)| a == alias).map(|(_, i)| *i)
    }

    /// Where a bare name of the entry resolves at the top level: its own definition, or an
    /// unqualified import's.
    pub fn top_level(&self, name: &str) -> Option<(usize, &Def)> {
        if let Some(d) = self.modules[self.entry].def(name) {
            return Some((self.entry, d));
        }
        let (_, m) = self.selected.iter().find(|(n, _)| n == name)?;
        self.modules[*m].def(name).map(|d| (*m, d))
    }
}

/// A document, analysed.
pub struct Analysis {
    /// The text the checker saw: the document's, with the top-level items that failed to
    /// parse blanked (every other position unchanged).
    pub text: String,
    /// `lex_trivia` of `text`, or nothing when it does not lex.
    pub tokens: Vec<Token>,
    pub diags: Vec<Diag>,
    pub program: Option<Program>,
    /// The top-level items: each `[first, end)` in 1-based lines.
    pub items: Vec<(usize, usize)>,
}

impl Analysis {
    /// The top-level item holding 1-based `line`.
    pub fn item_at(&self, line: usize) -> Option<(usize, usize)> {
        self.items.iter().copied().find(|(a, b)| *a <= line && line < *b)
    }
}

/// The top-level items of a text: each starts on a line whose first token is at column 1 and
/// can begin a statement, and runs to the next. From the TOKENS, so a line inside a
/// multi-line string is never mistaken for one.
pub fn items(tokens: &[Token], text: &str) -> Vec<(usize, usize)> {
    let lines = super::text::LineIndex::new(text).lines();
    let mut starts = Vec::new();
    let mut last_line = 0;
    for t in tokens {
        if t.line == last_line {
            continue;
        }
        last_line = t.line;
        let opens = !matches!(
            t.tok,
            Tok::Comment(_)
                | Tok::Newline
                | Tok::RParen
                | Tok::RBracket
                | Tok::RBrace
                | Tok::Dot
                | Tok::Comma
                | Tok::Eof
                | Tok::Then
                | Tok::Else
                | Tok::In
                | Tok::FatArrow
                | Tok::Pipe
                | Tok::And
                | Tok::Or
        );
        if t.col == 1 && opens {
            starts.push(t.line);
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (i, s) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(lines + 1);
        out.push((*s, end));
    }
    out
}

/// The items to blank for a parse error at `(line, col)`: the item it is in — or, when the
/// item before that one is left unfinished (a bracket open, or a last token that asks for more:
/// `.`, `,`, `=`, an operator), that one alone, since the error is where it ran into the next. An error at an item's first token, or past the last item
/// (the end of the file), is the previous item's too.
fn culprits(items: &[(usize, usize)], tokens: &[Token], line: usize, col: usize) -> Vec<usize> {
    let Some(i) = items.iter().position(|(a, b)| *a <= line && line < *b).or(items.len().checked_sub(1)) else {
        return Vec::new();
    };
    let open = |k: usize| {
        let (a, b) = items[k];
        let mut depth = 0i64;
        let mut last = None;
        for t in tokens.iter().filter(|t| a <= t.line && t.line < b) {
            match t.tok {
                Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
                Tok::Comment(_) | Tok::Newline | Tok::Eof => continue,
                _ => {}
            }
            last = Some(&t.tok);
        }
        depth > 0
            || matches!(
                last,
                Some(
                    Tok::Dot
                        | Tok::Comma
                        | Tok::Eq
                        | Tok::Plus
                        | Tok::Minus
                        | Tok::Star
                        | Tok::StarStar
                        | Tok::Slash
                        | Tok::SlashSlash
                        | Tok::Percent
                        | Tok::Coalesce
                        | Tok::And
                        | Tok::Or
                        | Tok::Not
                        | Tok::EqEq
                        | Tok::Ne
                        | Tok::Lt
                        | Tok::Gt
                        | Tok::Le
                        | Tok::Ge
                        | Tok::FatArrow
                        | Tok::Arrow
                        | Tok::Pipe
                        | Tok::Colon
                        | Tok::Then
                        | Tok::Else
                        | Tok::If
                        | Tok::In
                )
            )
    };
    if i > 0 && open(i - 1) {
        return vec![i - 1];
    }
    let mut out = vec![i];
    if i > 0 && (items[i].0 == line && col <= 1 || line >= items[i].1) {
        out.push(i - 1);
    }
    out
}

/// Blank 1-based lines `[a, b)` of `text`, keeping every line ending.
fn blank_lines(text: &str, a: usize, b: usize) -> String {
    let ix = super::text::LineIndex::new(text);
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for line in a..b {
        let l = line - 1;
        if l >= ix.lines() {
            break;
        }
        let start = ix.offset(text, super::text::Pos { line: l as u32, character: 0 });
        let end = start + ix.line_text(text, l).len();
        out.push_str(&text[last..start]);
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

/// An error as a diagnostic: the message, then its `help:`.
fn error_diag(e: &HelixError, line: usize, col: usize) -> Diag {
    let mut message = e.message.clone();
    if let Some(h) = e.hint.as_deref().filter(|h| !h.is_empty()) {
        message.push_str("\nhelp: ");
        message.push_str(h);
    }
    Diag { line: line.max(1), col: col.max(1), severity: 1, message, whole_line: col == 0 }
}

/// The path the loader calls the entry: canonical when the file exists.
fn entry_name(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Analyse `text` as the file at `path`. `full` adds what only diagnostics need — the fold a
/// run makes before it starts, and the lints; without it, the analysis answers hover and
/// definition.
pub fn analyze(path: &Path, text: &str, cache: &mut ModuleCache, full: bool) -> Analysis {
    let mut work = text.to_string();
    let mut diags = Vec::new();
    let tokens0 = crate::lexer::lex_trivia(text).unwrap_or_default();
    let items0 = items(&tokens0, text);
    let mut blanked: Vec<(usize, usize)> = Vec::new();
    let entry = entry_name(path);
    let mut loaded = None;
    // Blank the item holding `line` (and the one before it when the error is at an item's first
    // token: an unclosed bracket is reported where the next item begins). False when there is
    // nothing left to blank, and recovery stops.
    let mut blank = |work: &mut String, line: usize, col: usize| -> bool {
        let mut any = false;
        for k in culprits(&items0, &tokens0, line, col) {
            let it = items0[k];
            if !blanked.contains(&it) {
                *work = blank_lines(work, it.0, it.1);
                blanked.push(it);
                any = true;
            }
        }
        any
    };
    for _ in 0..MAX_RECOVERIES {
        let kept = cache.files.entry(entry.clone()).or_default();
        let load = crate::module::load_editor(path, &work, &mut kept.modules);
        crate::parser::forget_loop_locals();
        match load {
            Ok(l) => {
                loaded = Some(l);
                break;
            }
            Err(d) => {
                let in_entry = d.filename.as_deref().map(|f| Path::new(f) == entry).unwrap_or(false);
                match (&d.err, in_entry) {
                    (Some(e), true) if e.line > 0 => {
                        diags.push(error_diag(e, e.line, e.col));
                        // An import that cannot be loaded leaves every use of it undefined:
                        // say the one thing, and check nothing.
                        let on_import = tokens0.iter().any(|t| t.line == e.line && matches!(t.tok, Tok::Import));
                        if !on_import && blank(&mut work, e.line, e.col) {
                            continue;
                        }
                    }
                    (Some(e), false) => {
                        let file = d.filename.as_deref().map(crate::pathshow::shown_str).unwrap_or_default();
                        let (line, col) = import_line(&tokens0, d.filename.as_deref());
                        let mut msg = format!("in {file}:{}:{}: {}", e.line, e.col, e.message);
                        if let Some(h) = &e.hint {
                            msg.push_str(&format!("\nhelp: {h}"));
                        }
                        diags.push(Diag { line, col, severity: 1, message: msg, whole_line: false });
                    }
                    _ => {
                        let (line, col) = import_line(&tokens0, None);
                        let msg = d.rendered.trim_end().trim_start_matches("error: ").to_string();
                        diags.push(Diag { line, col, severity: 1, message: msg, whole_line: true });
                    }
                }
                break;
            }
        }
    }
    let tokens = if blanked.is_empty() { tokens0 } else { crate::lexer::lex_trivia(&work).unwrap_or_default() };
    let mut analysis = Analysis { text: work, tokens, diags, program: None, items: items0 };
    if let Some(loaded) = loaded {
        check(&mut analysis, loaded, path, cache, full);
    }
    analysis
}

/// The line of the `import` that brings in `file` (or the first import, or line 1): where a
/// problem inside an imported module is shown in the file that imports it.
fn import_line(tokens: &[Token], file: Option<&str>) -> (usize, usize) {
    let stem = file.and_then(|f| Path::new(f).file_stem()).map(|s| s.to_string_lossy().into_owned());
    let mut first = None;
    for (i, t) in tokens.iter().enumerate() {
        if !matches!(t.tok, Tok::Import) {
            continue;
        }
        first.get_or_insert((t.line, t.col));
        let names_it = tokens[i + 1..]
            .iter()
            .take_while(|k| k.line == t.line)
            .any(|k| matches!(&k.tok, Tok::Ident(n) if Some(n) == stem.as_ref()));
        if names_it {
            return (t.line, t.col);
        }
    }
    first.unwrap_or((1, 1))
}

/// The global lines of the entry (the last span): where facts are wanted.
fn entry_lines(spans: &[crate::module::Span]) -> std::ops::Range<usize> {
    let sp = &spans[spans.len() - 1];
    sp.start_line..sp.start_line + sp.source.lines().count() + 1
}

/// Check a loaded program, and record what was found in `analysis`.
fn check(analysis: &mut Analysis, load: crate::module::EditorLoad, path: &Path, cache: &mut ModuleCache, full: bool) {
    let entry = load.spans.len() - 1;
    let offset = load.spans[entry].start_line - 1;
    // Which file a global line is in, for the messages that name another line (`defined
    // twice: first at …`), as a run publishes it.
    crate::module::set_file_lines(load.spans.iter().map(|s| (s.start_line, s.filename.clone())).collect());
    let lines = entry_lines(&load.spans);
    let probe = types::Probe { lines: Some(lines), ..types::Probe::default() };
    let kept = cache.files.entry(entry_name(path)).or_default();
    let (imports, selected, multi) = (load.entry_imports.clone(), load.entry_selected.clone(), load.multi_module);
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    let (checked, spans, modules) = if full {
        // The whole program, checked once, as `helix check` checks it: the fold reads the
        // receiver map of all of it.
        let shown = path.display().to_string();
        let mut whole = kept.modules.whole(load);
        // The message lint reads the program as loaded, before the fold rewrites it.
        notes = crate::msglint::lint(&whole, &shown).into_iter().filter(|f| f.file == shown).collect();
        errors.extend(crate::cli::climain_violation(&whole.stmts, whole.entry_prefix.as_deref()));
        let mut checked = types::check_for_editor(&whole.stmts, probe);
        errors.append(&mut checked.errors);
        // What a run evaluates before it starts, `check` evaluates too (ADR 0050) — once the
        // checker is satisfied, as there.
        if errors.is_empty()
            && let Err(e) = crate::fold::fold_program(&mut whole.stmts, &mut checked.types)
        {
            errors.push(e);
        }
        let modules = module_infos(&whole.spans, whole.stmts.iter(), &mut cache.map);
        (checked, whole.spans, modules)
    } else {
        // The file alone, against the modules as checked before.
        let base = kept.base();
        errors.extend(base.errors.iter().cloned());
        errors.extend(crate::cli::climain_violation(&load.stmts, load.entry_prefix.as_deref()));
        let mut checked = base.check(&load.stmts, probe);
        errors.append(&mut checked.errors);
        let modules = module_infos(&load.spans, kept.modules.stmts().iter().chain(&load.stmts), &mut cache.map);
        (checked, load.spans, modules)
    };
    let program = Program {
        modules,
        entry,
        offset,
        multi,
        imports,
        selected,
        facts: checked.probe.facts,
        globals: checked.globals.into_iter().collect(),
    };
    for mut e in errors {
        let (src, file, local) = crate::module::locate(&spans, e.line);
        let in_entry = spans[entry].filename == file;
        crate::shadow::refine_not_callable(&mut e, src);
        if program.multi {
            e.message = crate::run::strip_mangling(&e.message);
            e.hint = e.hint.as_deref().map(crate::run::strip_mangling);
        }
        if in_entry {
            analysis.diags.push(error_diag(&e, local, e.col));
        } else {
            let (line, col) = import_line(&analysis.tokens, Some(file));
            let mut d = error_diag(&e, line, col);
            d.message = format!("in {}:{local}:{}: {}", crate::pathshow::shown_str(file), e.col, d.message);
            analysis.diags.push(d);
        }
    }
    for f in notes {
        analysis.diags.push(Diag { line: f.line.max(1), col: 1, severity: 2, message: f.text, whole_line: true });
    }
    if full {
        for (line, note) in crate::cli::lint_notes(&analysis.text) {
            analysis.diags.push(Diag { line: line.max(1), col: 1, severity: 2, message: note, whole_line: true });
        }
    }
    analysis.program = Some(program);
}

/// Every loaded module's definitions, from the cache when its text was seen before.
fn module_infos<'a>(
    spans: &[crate::module::Span],
    stmts: impl Iterator<Item = &'a crate::ast::Stmt>,
    cache: &mut FxHashMap<(String, u64), Rc<ModuleInfo>>,
) -> Vec<Rc<ModuleInfo>> {
    use std::hash::{Hash, Hasher};
    // The top-level statements of each module, by the span their global line falls in.
    let mut per: Vec<Vec<&crate::ast::Stmt>> = vec![Vec::new(); spans.len()];
    for s in stmts {
        let line = match s {
            crate::ast::Stmt::Func { line, .. } | crate::ast::Stmt::Assign { line, .. } => *line,
            _ => continue,
        };
        let i = spans.iter().rposition(|sp| sp.start_line <= line).unwrap_or(0);
        per[i].push(s);
    }
    let entry = spans.len() - 1;
    let mut out = Vec::with_capacity(spans.len());
    for (i, sp) in spans.iter().enumerate() {
        let mut h = rustc_hash::FxHasher::default();
        sp.source.hash(&mut h);
        let key = (sp.filename.clone(), h.finish());
        // The entry changes with every keystroke: never cached, never evicting std.
        if i != entry
            && let Some(m) = cache.get(&key)
        {
            out.push(m.clone());
            continue;
        }
        let info = Rc::new(ModuleInfo { filename: sp.filename.clone(), defs: defs_of(&per[i], sp) });
        if i != entry {
            cache.insert(key, info.clone());
        }
        out.push(info);
    }
    out
}

/// The definitions among one module's top-level statements.
fn defs_of(stmts: &[&crate::ast::Stmt], span: &crate::module::Span) -> Vec<Def> {
    let lines: Vec<&str> = span.source.lines().collect();
    let mut out = Vec::new();
    for s in stmts {
        let (name, line, is_fn, exported, params) = match s {
            crate::ast::Stmt::Func { name, line, exported, params, .. } => {
                (name, *line, true, *exported, params.iter().map(|(p, _)| p.clone()).collect())
            }
            crate::ast::Stmt::Assign { name, line, exported, .. } => (name, *line, false, *exported, Vec::new()),
            _ => continue,
        };
        let bare = crate::module::bare_name(name);
        // Destructure temporaries and the like are the parser's, not the person's.
        if bare.contains('$') {
            continue;
        }
        let local = line + 1 - span.start_line;
        let Some(text) = lines.get(local - 1) else { continue };
        // The name's own column: after `fn`, `export`, `mut` on its line.
        let col = name_col(text, bare).unwrap_or(1);
        let header = if is_fn { fn_header(&lines, local - 1, bare) } else { value_header(text) };
        out.push(Def {
            name: bare.to_string(),
            line: local,
            col,
            is_fn,
            exported,
            params,
            header,
            doc: doc_above(&lines, local - 1),
        });
    }
    out
}

/// The 1-based character column of `name` as a whole word on `line`.
pub fn name_col(line: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = line[from..].find(name).map(|i| i + from) {
        let before = line[..i].chars().next_back();
        let after = line[i + name.len()..].chars().next();
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        if !word(before) && !word(after) {
            return Some(line[..i].chars().count() + 1);
        }
        from = i + name.len();
    }
    None
}

/// `fn name(params) -> T`, as written (its parameter list may run over several lines).
fn fn_header(lines: &[&str], at: usize, name: &str) -> String {
    let mut text = String::new();
    for l in lines.iter().skip(at).take(12) {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(l.trim());
        if balanced_close(&text).is_some() {
            break;
        }
    }
    let Some(start) = text.find(&format!("fn {name}")) else { return format!("fn {name}(…)") };
    let rest = &text[start..];
    let Some(close) = balanced_close(rest) else { return rest.to_string() };
    let mut out = rest[..=close].to_string();
    let after = rest[close + 1..].trim_start();
    if let Some(ret) = after.strip_prefix("->") {
        let ty: String = ret.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        out.push_str(&format!(" -> {ty}"));
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The byte index of the `)` that closes the first `(` of `s`, skipping strings.
fn balanced_close(s: &str) -> Option<usize> {
    let (mut depth, mut quote, mut seen) = (0i32, None::<char>, false);
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => {
                depth += 1;
                seen = true;
            }
            ')' | ']' | '}' => {
                depth -= 1;
                if seen && depth == 0 && c == ')' {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn value_header(line: &str) -> String {
    let t = line.trim();
    if t.chars().count() > 100 { format!("{}…", t.chars().take(100).collect::<String>()) } else { t.to_string() }
}

/// The comment block directly above line `at` (0-based) — or above one blank line, where a
/// block describes a section — joined into prose. The rule `helix doc ui.button` reads std.ui
/// by (`uidocs`), for every module.
pub fn doc_above(lines: &[&str], at: usize) -> String {
    let mut k = at;
    if k > 1 && lines[k - 1].trim().is_empty() && lines[k - 2].trim_start().starts_with('#') {
        k -= 1;
    }
    let mut doc = Vec::new();
    while k > 0 {
        let l = lines[k - 1].trim();
        match l.strip_prefix('#') {
            Some(c) if !l.starts_with("#[") => {
                let c = c.trim_start_matches('#').trim();
                if !c.starts_with("---") {
                    doc.push(c.to_string());
                }
            }
            _ => break,
        }
        k -= 1;
    }
    doc.reverse();
    // Paragraphs survive (an empty comment line); lines within one are joined.
    let mut out = String::new();
    for l in doc {
        if l.is_empty() {
            out.push_str("\n\n");
        } else {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            out.push_str(&l);
        }
    }
    out.trim().to_string()
}

/// What one completion check found (ADR 0078 D3, "completion on text that does not parse").
pub struct Probed {
    pub program: Program,
    /// Every name in scope at the cursor, with its type, as the checker had it there.
    pub scope: Option<Vec<(String, Type)>>,
}

/// The identifier a completion check puts at the cursor. Never a name a person writes.
pub const PLACEHOLDER: &str = "__helix_complete__";

/// Check `text` — the document with [`PLACEHOLDER`] at 1-based `cursor` — recording the scope
/// there. A top-level item other than the cursor's that does not parse is blanked; the
/// cursor's own item is cut after the placeholder and its open brackets closed. No fold and
/// no lint: only what completion reads.
pub fn probe_check(path: &Path, text: &str, cursor: (usize, usize), cache: &mut ModuleCache) -> Option<Probed> {
    let tokens0 = crate::lexer::lex_trivia(text).ok();
    let mut work = text.to_string();
    let items0 = tokens0.as_ref().map(|t| items(t, text)).unwrap_or_default();
    let mine = items0.iter().copied().find(|(a, b)| *a <= cursor.0 && cursor.0 < *b);
    let mut cut = false;
    let mut blanked: Vec<(usize, usize)> = Vec::new();
    let mut loaded = None;
    let entry = entry_name(path);
    for _ in 0..MAX_RECOVERIES {
        let kept = cache.files.entry(entry.clone()).or_default();
        let load = crate::module::load_editor(path, &work, &mut kept.modules);
        crate::parser::forget_loop_locals();
        let err = match load {
            Ok(l) => {
                loaded = Some(l);
                break;
            }
            // Only a mistake in this file can be cut away.
            Err(d) if d.filename.as_deref().is_some_and(|f| Path::new(f) == entry) => d.err?,
            Err(_) => return None,
        };
        let tokens = tokens0.as_deref().unwrap_or_default();
        let at = culprits(&items0, tokens, err.line, err.col).first().map(|k| items0[*k]);
        if at == mine || at.is_none() {
            if cut {
                return None;
            }
            work = cut_at_cursor(&work, mine?, cursor)?;
            cut = true;
        } else if let Some(it) = at {
            if blanked.contains(&it) {
                return None;
            }
            work = blank_lines(&work, it.0, it.1);
            blanked.push(it);
        }
    }
    let load = loaded?;
    let entry_ix = load.spans.len() - 1;
    let offset = load.spans[entry_ix].start_line - 1;
    let kept = cache.files.get_mut(&entry)?;
    let probe = types::Probe { cursor: Some((cursor.0 + offset, cursor.1)), lines: Some(entry_lines(&load.spans)), ..types::Probe::default() };
    let checked = kept.base().check(&load.stmts, probe);
    let modules = module_infos(&load.spans, kept.modules.stmts().iter().chain(&load.stmts), &mut cache.map);
    Some(Probed {
        scope: checked.probe.scope,
        program: Program {
            modules,
            entry: entry_ix,
            offset,
            multi: load.multi_module,
            imports: load.entry_imports,
            selected: load.entry_selected,
            facts: checked.probe.facts,
            globals: checked.globals.into_iter().collect(),
        },
    })
}

/// `text` with the item `[a, b)` ending just after the placeholder at `cursor`, its open
/// brackets closed there, and the rest of the item blanked.
fn cut_at_cursor(text: &str, (a, b): (usize, usize), cursor: (usize, usize)) -> Option<String> {
    let ix = super::text::LineIndex::new(text);
    let start = ix.offset_of_helix(text, a, 1);
    let at = ix.offset_of_helix(text, cursor.0, cursor.1) + PLACEHOLDER.len();
    let end = if b - 1 < ix.lines() { ix.offset_of_helix(text, b, 1) } else { text.len() };
    if at > end || start > at {
        return None;
    }
    let head = &text[start..at];
    let mut open = Vec::new();
    for t in crate::lexer::lex_trivia(head).ok()? {
        match t.tok {
            Tok::LParen => open.push(')'),
            Tok::LBracket => open.push(']'),
            Tok::LBrace => open.push('}'),
            Tok::RParen | Tok::RBracket | Tok::RBrace => {
                open.pop();
            }
            _ => {}
        }
    }
    let mut out = String::with_capacity(text.len() + open.len());
    out.push_str(&text[..at]);
    out.extend(open.iter().rev());
    // Keep the line structure of what is dropped, so every later position is unchanged.
    out.extend(text[at..end].chars().filter(|c| matches!(c, '\n' | '\r')));
    out.push_str(&text[end..]);
    Some(out)
}
