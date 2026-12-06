//! Hover, completion and go-to-definition, answered from an [`Analysis`] — the checker's
//! facts, the registry and the doc tables (ADR 0078). The three questions this file asks of a
//! type are [`type_name`], [`fields_of`] and [`show_type`]; a declared type is a new arm of
//! each (D5).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::analysis::{Analysis, Def, ModuleCache, PLACEHOLDER, Program};
use super::text::{LineIndex, Pos};
use crate::token::Tok;
use crate::types::Type;

// ---------- the three questions asked of a type ----------

/// The registry's name for a type's methods and docs (`helix doc Array`), when it has one.
pub fn type_name(t: &Type) -> Option<&'static str> {
    Some(match t {
        Type::Array(_) => "Array",
        Type::String => "String",
        Type::Dna => "Dna",
        Type::Tensor => "Tensor",
        Type::DataFrame => "DataFrame",
        Type::GroupBy => "GroupBy",
        Type::Dict => "Dict",
        Type::Record(_) | Type::AnyRecord => "Record",
        Type::Tuple(_) | Type::AnyTuple => "Tuple",
        _ => return None,
    })
}

/// A type's fields, when it is a record whose shape is known.
pub fn fields_of(t: &Type) -> &[(String, Type)] {
    match t {
        Type::Record(f) => f,
        _ => &[],
    }
}

/// A type as a person reads it: `Array<Int>`, `Record{name: String}`, `Function(Int) -> Int`
/// — `helix describe`'s spelling, with functions spelled out.
pub fn show_type(t: &Type) -> String {
    match t {
        Type::Array(el) => format!("Array<{}>", show_type(el)),
        Type::Tuple(ts) => format!("Tuple<{}>", ts.iter().map(show_type).collect::<Vec<_>>().join(", ")),
        Type::Record(fields) => {
            let inner: Vec<String> = fields.iter().map(|(n, ft)| format!("{n}: {}", show_type(ft))).collect();
            format!("Record{{{}}}", inner.join(", "))
        }
        Type::Function { params, ret, .. } => {
            format!("Function({}) -> {}", params.iter().map(show_type).collect::<Vec<_>>().join(", "), show_type(ret))
        }
        Type::Num => "Int|Float".to_string(),
        other => other.to_string(),
    }
}

// ---------- reading the text around a position ----------

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier around byte `offset`: `[start, end)`.
fn word_at(text: &str, offset: usize) -> Option<(usize, usize)> {
    let mut s = offset.min(text.len());
    while s > 0 {
        let c = text[..s].chars().next_back()?;
        if !is_word(c) {
            break;
        }
        s -= c.len_utf8();
    }
    let mut e = offset.min(text.len());
    while let Some(c) = text[e..].chars().next() {
        if !is_word(c) {
            break;
        }
        e += c.len_utf8();
    }
    let w = &text[s..e];
    (s < e && !w.starts_with(|c: char| c.is_ascii_digit())).then_some((s, e))
}

/// The byte offset of the last non-blank character before `at`.
fn prev_char(text: &str, at: usize) -> Option<(usize, char)> {
    text[..at].char_indices().rev().find(|(_, c)| !c.is_whitespace())
}

/// The byte offset of the first non-blank character at or after `at`.
fn next_char(text: &str, at: usize) -> Option<(usize, char)> {
    text[at..].char_indices().find(|(_, c)| !c.is_whitespace()).map(|(i, c)| (at + i, c))
}

/// The `.` before the word at `start`, when it is a member access (`x.name`, not `0..n`).
fn member_dot(text: &str, start: usize) -> Option<usize> {
    let (d, c) = prev_char(text, start)?;
    (c == '.' && !text[..d].ends_with('.')).then_some(d)
}

/// The byte offset of the bracket that opens the one closing at `close`.
fn matching_open(text: &str, close: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in text[..=close].char_indices().rev() {
        match c {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// What the receiver of the `.` at `dot` is: the offset of the position the checker recorded
/// its type at — a name's own start, the `.` before a field or method, the `[` of an index —
/// and, when it is a bare name, that name.
fn receiver(text: &str, dot: usize) -> Option<(usize, Option<String>)> {
    let (end, c) = prev_char(text, dot)?;
    if is_word(c) {
        let (s, _) = word_at(text, end)?;
        return Some(match member_dot(text, s) {
            Some(d) => (d, None),
            None => (s, Some(text[s..end + c.len_utf8()].to_string())),
        });
    }
    match c {
        ')' => {
            let open = matching_open(text, end)?;
            let (fe, fc) = prev_char(text, open)?;
            if !is_word(fc) {
                return None;
            }
            let (fs, _) = word_at(text, fe)?;
            Some((member_dot(text, fs).unwrap_or(fs), None))
        }
        ']' => {
            let open = matching_open(text, end)?;
            // `xs[0].` is an index, at its `[`; `[1, 2].` is a literal with no position.
            let (_, pc) = prev_char(text, open)?;
            (is_word(pc) || pc == ')' || pc == ']').then_some((open, None))
        }
        _ => None,
    }
}

/// Whether byte `offset` is inside a comment or a plain string of `a` (where no name is).
fn in_text(a: &Analysis, offset: usize) -> bool {
    let i = a.tokens.partition_point(|t| t.start <= offset);
    i > 0 && {
        let t = &a.tokens[i - 1];
        offset < t.end && matches!(t.tok, Tok::Comment(_) | Tok::Str(_))
    }
}

// ---------- docs ----------

fn code(s: &str) -> String {
    format!("```helix\n{s}\n```")
}

fn builtin_markdown(name: &str) -> Option<String> {
    let d = crate::docs::builtin_doc(name)?;
    Some(entry_markdown(d.sig, d.doc, d.example, d.example_out, d.notes))
}

fn entry_markdown(sig: &str, doc: &str, example: &str, out: &str, notes: &str) -> String {
    let mut s = format!("{}\n\n{doc}", code(sig));
    if !example.is_empty() {
        s.push_str(&format!("\n\nExample: `{example}`"));
        if !out.is_empty() {
            s.push_str(&format!(" → `{out}`"));
        }
    }
    if !notes.is_empty() {
        s.push_str(&format!("\n\n{notes}"));
    }
    s
}

/// The types that own a method, in the registry's order.
fn owners(method: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = crate::registry::type_method_tables()
        .iter()
        .filter(|(_, ms)| ms.contains(&method))
        .map(|(t, _)| *t)
        .collect();
    if crate::registry::UNIVERSAL_METHODS.contains(&method) {
        out.push("Any");
    }
    out
}

fn method_markdown(ty: Option<&str>, method: &str) -> Option<String> {
    let all = owners(method);
    let ty = ty.filter(|t| all.contains(t)).or_else(|| all.first().copied())?;
    let d = crate::docs::method_doc(ty, method)?;
    let mut s = entry_markdown(&format!("{ty}.{}", d.sig), d.doc, d.example, d.example_out, d.notes);
    if all.len() > 1 {
        s.push_str(&format!("\n\nAlso a method of: {}", all.iter().filter(|t| **t != ty).copied().collect::<Vec<_>>().join(", ")));
    }
    Some(s)
}

fn def_markdown(p: &Program, m: usize, d: &Def, alias: Option<&str>) -> String {
    let mut head = d.header.clone();
    if let Some(a) = alias {
        head = head.replacen("fn ", &format!("fn {a}."), 1);
    }
    let mut s = code(&head);
    if let Some(Type::Function { params, ret, .. }) = p.globals.get(&p.mangled(m, &d.name))
        && (params.iter().any(|t| *t != Type::Unknown) || **ret != Type::Unknown)
    {
        s.push_str(&format!("\n\n`{}`", show_type(&Type::Function { params: params.clone(), ret: ret.clone(), required: 0, origin: None })));
    } else if !d.is_fn
        && let Some(t) = p.globals.get(&p.mangled(m, &d.name))
    {
        s.push_str(&format!("\n\n`{}: {}`", d.name, show_type(t)));
    }
    if !d.doc.is_empty() {
        s.push_str(&format!("\n\n{}", d.doc));
    }
    if m != p.entry {
        s.push_str(&format!("\n\n*{}*", crate::pathshow::shown_str(&p.modules[m].filename)));
    }
    s
}

fn syntax_markdown(word: &str) -> Option<String> {
    let d = crate::syntaxdocs::syntax_doc(word)?;
    Some(format!("{}\n\n{}", code(d.form), d.doc))
}

const KEYWORDS: &[&str] = &[
    "if", "then", "else", "match", "do", "fn", "let", "in", "import", "export", "mut", "try", "missing", "true",
    "false", "and", "or", "not", "for", "as",
];

// ---------- hover ----------

/// The hover at `pos`: markdown and the range of the name it is about.
pub fn hover(a: &Analysis, ix: &LineIndex, pos: Pos) -> Option<Value> {
    let text = &a.text;
    let offset = ix.offset(text, pos);
    if in_text(a, offset) {
        return None;
    }
    let (s, e) = word_at(text, offset)?;
    let name = &text[s..e];
    let (line, col) = ix.helix_of_offset(text, s);
    let p = a.program.as_ref();
    let call = next_char(text, e).is_some_and(|(_, c)| c == '(');
    let md = match member_dot(text, s) {
        Some(dot) => {
            let p = p?;
            let (dl, dc) = ix.helix_of_offset(text, dot);
            let recv = receiver(text, dot);
            if let Some((_, Some(w))) = &recv
                && let Some(m) = p.import(w)
            {
                let d = p.modules[m].def(name)?;
                def_markdown(p, m, d, Some(w))
            } else if call {
                let rt = recv.and_then(|(o, _)| {
                    let (l, c) = ix.helix_of_offset(text, o);
                    p.fact(l, c).map(|f| f.ty.clone())
                });
                let result = p.fact(dl, dc).map(|f| format!("\n\n→ `{}`", show_type(&f.ty))).unwrap_or_default();
                match method_markdown(rt.as_ref().and_then(type_name), name) {
                    Some(doc) => format!("{doc}{result}"),
                    // Not a method of any type: the free function the call falls back to (ADR 0045).
                    None => {
                        let (m, d) = p.top_level(name)?;
                        format!("{}{result}", def_markdown(p, m, d, None))
                    }
                }
            } else {
                let f = p.fact(dl, dc)?;
                code(&format!("{name}: {}", show_type(&f.ty)))
            }
        }
        None => {
            let fact = p.and_then(|p| p.fact(line, col));
            let top = p.and_then(|p| p.top_level(name).map(|(m, d)| (p, m, d)));
            if call {
                match (top, fact.and_then(|f| f.callee.as_ref())) {
                    (Some((p, m, d)), _) => def_markdown(p, m, d, None),
                    (None, Some(t)) if !matches!(t, Type::Unknown) && crate::registry::lookup(name).is_none() => {
                        code(&format!("{name}: {}", show_type(t)))
                    }
                    _ => builtin_markdown(name).or_else(|| fact.map(|f| code(&format!("{name}(…): {}", show_type(&f.ty)))))?,
                }
            } else if let Some(f) = fact {
                let mut s = code(&format!("{name}: {}", show_type(&f.ty)));
                if let Some((p, m, d)) = top
                    && !d.doc.is_empty()
                    && binder_before(a, name, (line, col)).is_none()
                {
                    s = def_markdown(p, m, d, None);
                }
                s
            } else if let Some(m) = p.and_then(|p| p.import(name)) {
                // An import's alias: the module it names.
                let p = p?;
                let shown = crate::pathshow::shown_str(&p.modules[m].filename);
                let n = p.modules[m].defs.iter().filter(|d| d.exported).count();
                format!("{}\n\n*{shown}*: {n} exported names; type `{name}.` for them.", code(&format!("module {name}")))
            } else if KEYWORDS.contains(&name) {
                syntax_markdown(name)?
            } else if let Some((p, m, d)) = top
                && d.line == line
            {
                def_markdown(p, m, d, None)
            } else {
                // A binding's own name has no fact; its first use does.
                let p = p?;
                let t = first_use_type(a, p, name, line, col)?;
                code(&format!("{name}: {}", show_type(&t)))
            }
        }
    };
    let range = json!({"start": ix.pos(text, s), "end": ix.pos(text, e)});
    Some(json!({"contents": {"kind": "markdown", "value": md}, "range": range}))
}

/// The type of the first use of `name` after `(line, col)` in the same top-level item.
fn first_use_type(a: &Analysis, p: &Program, name: &str, line: usize, col: usize) -> Option<Type> {
    let (_, end) = a.item_at(line)?;
    let mut prev_dot = false;
    for t in &a.tokens {
        let after = (t.line, t.col) > (line, col);
        if after && t.line >= end {
            break;
        }
        if after
            && !prev_dot
            && matches!(&t.tok, Tok::Ident(n) if n == name)
            && let Some(f) = p.fact(t.line, t.col)
        {
            return Some(f.ty.clone());
        }
        if !matches!(t.tok, Tok::Comment(_) | Tok::Newline) {
            prev_dot = matches!(t.tok, Tok::Dot);
        }
    }
    None
}

// ---------- go to definition ----------

/// The binding of `name` nearest before `at` in its top-level item, by its tokens (ADR 0078
/// D4: the AST positions no binder inside a body): `name =`, `name =>`, `(…name…) =>`, a
/// `fn`'s parameter, `for name in`, `[…name…] =`, `{…name…} =`.
fn binder_before(a: &Analysis, name: &str, at: (usize, usize)) -> Option<(usize, usize)> {
    let (start, _) = a.item_at(at.0)?;
    let toks: Vec<&crate::token::Token> = a
        .tokens
        .iter()
        .filter(|t| t.line >= start && (t.line, t.col) <= at && !matches!(t.tok, Tok::Comment(_) | Tok::Newline))
        .collect();
    let is = |i: usize| matches!(&toks[i].tok, Tok::Ident(n) if n == name);
    let mut best: Option<(usize, usize)> = None;
    let mut take = |i: usize| {
        let p = (toks[i].line, toks[i].col);
        if best.is_none_or(|b| p > b) {
            best = Some(p);
        }
    };
    for i in 0..toks.len() {
        let next = toks.get(i + 1).map(|t| &t.tok);
        let prev = i.checked_sub(1).map(|k| &toks[k].tok);
        if is(i) && !matches!(prev, Some(Tok::Dot)) {
            match next {
                Some(Tok::Eq | Tok::FatArrow | Tok::PlusEq | Tok::MinusEq | Tok::StarEq | Tok::SlashEq) => take(i),
                Some(Tok::In) if matches!(prev, Some(Tok::Ident(f)) if f == "for") => take(i),
                _ => {}
            }
        }
        // A bracketed list of binders: `(a, b) =>`, `fn f(a, b = 1)`, `[a, b] =`, `{a, b} =`.
        let closes = matches!(toks[i].tok, Tok::RParen | Tok::RBracket | Tok::RBrace);
        if closes {
            let binds = match next {
                Some(Tok::FatArrow) => true,
                Some(Tok::Eq) => !matches!(toks[i].tok, Tok::RParen),
                _ => false,
            };
            let mut depth = 0i32;
            let mut k = i;
            let mut members = Vec::new();
            loop {
                match toks[k].tok {
                    Tok::RParen | Tok::RBracket | Tok::RBrace => depth += 1,
                    Tok::LParen | Tok::LBracket | Tok::LBrace => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                if depth == 1 && is(k) {
                    let after = toks.get(k + 1).map(|t| &t.tok);
                    if matches!(after, Some(Tok::Comma | Tok::RParen | Tok::RBracket | Tok::RBrace | Tok::Eq | Tok::Colon)) {
                        members.push(k);
                    }
                }
                if k == 0 {
                    break;
                }
                k -= 1;
            }
            let fn_params = matches!(toks[i].tok, Tok::RParen)
                && k >= 2
                && matches!(toks[k - 1].tok, Tok::Ident(_))
                && matches!(toks[k - 2].tok, Tok::Fn);
            if binds || fn_params {
                for m in members {
                    take(m);
                }
            }
        }
    }
    best
}

/// A file location as LSP has it.
fn location(uri: &str, ix: &LineIndex, text: &str, line: usize, col: usize, len: usize) -> Value {
    let s = ix.pos_of_helix(text, line, col);
    let e = ix.pos_of_helix(text, line, col + len);
    json!({"uri": uri, "range": {"start": s, "end": e}})
}

/// Where module `m`'s definition `d` is, as a location — std's in its materialized source.
fn def_location(p: &Program, m: usize, d: &Def, here: (&str, &LineIndex, &str)) -> Option<Value> {
    if m == p.entry {
        return Some(location(here.0, here.1, here.2, d.line, d.col, d.name.chars().count()));
    }
    let file = &p.modules[m].filename;
    let path = if file.starts_with(crate::module::EMBED_ROOT) { std_file(file)? } else { PathBuf::from(file) };
    let text = std::fs::read_to_string(&path).ok()?;
    let ix = LineIndex::new(&text);
    Some(location(&path_uri(&path)?, &ix, &text, d.line, d.col, d.name.chars().count()))
}

/// The definition of the name at `pos`.
pub fn definition(a: &Analysis, ix: &LineIndex, uri: &str, pos: Pos) -> Option<Value> {
    let text = &a.text;
    let offset = ix.offset(text, pos);
    if in_text(a, offset) {
        return None;
    }
    let (s, e) = word_at(text, offset)?;
    let name = &text[s..e];
    let p = a.program.as_ref()?;
    let here = (uri, ix, text.as_str());
    if let Some(dot) = member_dot(text, s) {
        if let Some((_, Some(w))) = receiver(text, dot)
            && let Some(m) = p.import(&w)
        {
            return def_location(p, m, p.modules[m].def(name)?, here);
        }
        // A method no type owns is the free function the call falls back to (ADR 0045).
        let call = next_char(text, e).is_some_and(|(_, c)| c == '(');
        if call && owners(name).is_empty() {
            let (m, d) = p.top_level(name)?;
            return def_location(p, m, d, here);
        }
        return None;
    }
    let (line, col) = ix.helix_of_offset(text, s);
    if let Some((l, c)) = binder_before(a, name, (line, col)) {
        return Some(location(uri, ix, text, l, c, name.chars().count()));
    }
    let (m, d) = p.top_level(name)?;
    def_location(p, m, d, here)
}

// ---------- std's source, on disk ----------

/// The file holding std's text as compiled into this binary (ADR 0078 D3), written the first
/// time it is asked for: `<cache>/std-<sha>/std/ui.helix` (`helix_cache_dir`), named by the text's hash so
/// a different binary never answers with another's library.
pub fn std_file(name: &str) -> Option<PathBuf> {
    use sha2::Digest;
    let key = name.strip_prefix(crate::module::EMBED_ROOT)?.trim_start_matches(['/', '\\']);
    let text = crate::module::embedded_index(key).and_then(|i| crate::module::embedded_text(i).ok())?;
    let sha = crate::value::bytes_to_hex(&sha2::Sha256::digest(text.as_bytes()))[..16].to_string();
    let dir = crate::pkg::helix_cache_dir()?.join(format!("std-{sha}"));
    let path = dir.join(key);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text) {
        std::fs::create_dir_all(path.parent()?).ok()?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text.as_bytes()).ok()?;
        std::fs::rename(&tmp, &path).ok()?;
    }
    Some(path)
}

/// A `file:` URI for a path.
pub fn path_uri(path: &Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
}

/// The path a `file:` URI names.
pub fn uri_path(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

// ---------- completion ----------

fn item(label: &str, kind: u8, detail: String, doc: String) -> Value {
    let mut v = json!({"label": label, "kind": kind});
    if !detail.is_empty() {
        v["detail"] = json!(detail);
    }
    if !doc.is_empty() {
        v["documentation"] = json!({"kind": "markdown", "value": doc});
    }
    v
}

const FUNCTION: u8 = 3;
const METHOD: u8 = 2;
const FIELD: u8 = 5;
const VARIABLE: u8 = 6;
const MODULE: u8 = 9;
const PROPERTY: u8 = 10;
const KEYWORD: u8 = 14;
const TEXT: u8 = 1;

/// The completions at `pos` of `text` (the document as it is now), with `last` its most
/// recent analysis.
pub fn completion(
    path: &Path,
    text: &str,
    ix: &LineIndex,
    pos: Pos,
    last: Option<&Analysis>,
    cache: &mut ModuleCache,
) -> Value {
    let offset = ix.offset(text, pos);
    let mut start = offset;
    while let Some(c) = text[..start].chars().next_back()
        && is_word(c)
    {
        start -= c.len_utf8();
    }
    let mut items = Vec::new();
    let patched = format!("{}{PLACEHOLDER}{}", &text[..start], &text[offset..]);
    let cursor = ix.helix_of_offset(text, start);
    let last_p = last.and_then(|a| a.program.as_ref());
    if let Some(dot) = member_dot(text, start) {
        let recv = receiver(text, dot);
        // `alias.` — the module's exports.
        if let Some((_, Some(w))) = &recv
            && let Some(p) = last_p
            && let Some(m) = p.import(w)
        {
            for d in p.modules[m].defs.iter().filter(|d| d.exported) {
                let kind = if d.is_fn { FUNCTION } else { VARIABLE };
                items.push(item(&d.name, kind, d.header.replacen("fn ", &format!("fn {w}."), 1), d.doc.clone()));
            }
            return json!({"isIncomplete": false, "items": items});
        }
        let probed = super::analysis::probe_check(path, &patched, cursor, cache);
        let t = match (&probed, recv) {
            (Some(pr), Some((o, _))) => {
                let (l, c) = ix.helix_of_offset(text, o);
                pr.program.fact(l, c).map(|f| f.ty.clone())
            }
            _ => None,
        };
        let t = t.unwrap_or(Type::Unknown);
        for (f, ft) in fields_of(&t) {
            items.push(item(f, FIELD, show_type(ft), String::new()));
        }
        let methods: Vec<(&str, &str)> = match type_name(&t) {
            Some(ty) => crate::registry::type_method_tables()
                .iter()
                .find(|(n, _)| *n == ty)
                .map(|(_, ms)| ms.iter().map(|m| (ty, *m)).collect())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let universal = crate::registry::UNIVERSAL_METHODS.iter().map(|m| ("Any", *m));
        for (ty, m) in methods.into_iter().chain(universal) {
            let (sig, doc) = match crate::docs::method_doc(ty, m) {
                Some(d) => (d.sig.to_string(), d.doc.to_string()),
                None => (format!("{m}(…)"), String::new()),
            };
            items.push(item(m, METHOD, sig, doc));
        }
        // A receiver whose type is not known (a parameter, most often): the fields this
        // document reads from the same name, marked as words rather than facts.
        if fields_of(&t).is_empty()
            && let Some((_, Some(w))) = receiver(text, dot)
        {
            let mut seen = std::collections::BTreeSet::new();
            let pat = format!("{w}.");
            let mut from = 0;
            while let Some(i) = text[from..].find(&pat).map(|i| i + from) {
                from = i + pat.len();
                if i > 0 && text[..i].chars().next_back().is_some_and(is_word) {
                    continue;
                }
                if let Some((s, e)) = word_at(text, from)
                    && s == from
                    && s != start
                    && !text[e..].starts_with('(')
                {
                    seen.insert(text[s..e].to_string());
                }
            }
            for f in seen {
                items.push(item(&f, TEXT, format!("read from `{w}` in this file"), String::new()));
            }
        }
        return json!({"isIncomplete": false, "items": items});
    }

    // A name: what is in scope at the cursor, as the checker had it there.
    let probed = super::analysis::probe_check(path, &patched, cursor, cache);
    let p = probed.as_ref().map(|pr| &pr.program).or(last_p);
    let mut seen = std::collections::HashSet::new();
    if let Some(pr) = &probed
        && let Some(scope) = &pr.scope
    {
        let entry_prefix = format!("m{}$", pr.program.entry);
        for (name, t) in scope {
            let shown = if pr.program.multi { name.strip_prefix(&entry_prefix).unwrap_or(name) } else { name };
            if shown.contains('$') || shown == PLACEHOLDER || !seen.insert(shown.to_string()) {
                continue;
            }
            let kind = if matches!(t, Type::Function { .. }) { FUNCTION } else { VARIABLE };
            let doc = pr.program.top_level(shown).map(|(_, d)| d.doc.clone()).unwrap_or_default();
            items.push(item(shown, kind, show_type(t), doc));
        }
    } else if let Some(p) = p {
        for d in &p.modules[p.entry].defs {
            if seen.insert(d.name.clone()) {
                items.push(item(&d.name, if d.is_fn { FUNCTION } else { VARIABLE }, d.header.clone(), d.doc.clone()));
            }
        }
    }
    if let Some(p) = p {
        for (alias, m) in &p.imports {
            if seen.insert(alias.clone()) {
                items.push(item(alias, MODULE, crate::pathshow::shown_str(&p.modules[*m].filename).into_owned(), String::new()));
            }
        }
        for (name, m) in &p.selected {
            if let Some(d) = p.modules[*m].def(name)
                && seen.insert(name.clone())
            {
                items.push(item(name, if d.is_fn { FUNCTION } else { VARIABLE }, d.header.clone(), d.doc.clone()));
            }
        }
        // Inside a call's parentheses: its parameters, as named arguments.
        if let Some((d, alias)) = enclosing_call(text, start, p) {
            let callee = match alias {
                Some(a) => format!("{a}.{}", d.name),
                None => d.name.clone(),
            };
            for param in &d.params {
                let mut v = item(&format!("{param}:"), PROPERTY, format!("parameter of {callee}"), String::new());
                v["insertText"] = json!(format!("{param}: "));
                v["sortText"] = json!(format!("0{param}"));
                items.push(v);
            }
        }
    }
    for b in crate::registry::BUILTINS {
        if seen.insert(b.path.to_string()) {
            let (sig, doc) = crate::docs::builtin_doc(b.path).map(|d| (d.sig.to_string(), d.doc.to_string())).unwrap_or_default();
            items.push(item(b.path, FUNCTION, sig, doc));
        }
    }
    for k in KEYWORDS {
        if seen.insert(k.to_string()) {
            items.push(item(k, KEYWORD, String::new(), String::new()));
        }
    }
    json!({"isIncomplete": false, "items": items})
}

/// The function whose argument list holds byte `at`, when it is one the program defines:
/// `f(…|` or `alias.f(…|`.
fn enclosing_call<'a>(text: &str, at: usize, p: &'a Program) -> Option<(&'a Def, Option<String>)> {
    // Only straight after `(` or `,`: a named argument begins an argument.
    let (_, c) = prev_char(text, at)?;
    if c != '(' && c != ',' {
        return None;
    }
    let mut depth = 0i32;
    let mut open = None;
    for (i, c) in text[..at].char_indices().rev() {
        match c {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' if depth > 0 => depth -= 1,
            '(' => {
                open = Some(i);
                break;
            }
            '[' | '{' => return None,
            _ => {}
        }
    }
    let (fe, fc) = prev_char(text, open?)?;
    if !is_word(fc) {
        return None;
    }
    let (fs, _) = word_at(text, fe)?;
    let fname = &text[fs..fe + fc.len_utf8()];
    match member_dot(text, fs) {
        Some(dot) => {
            let (_, w) = receiver(text, dot)?;
            let w = w?;
            let m = p.import(&w)?;
            Some((p.modules[m].def(fname)?, Some(w)))
        }
        None => p.top_level(fname).map(|(_, d)| (d, None)),
    }
}
