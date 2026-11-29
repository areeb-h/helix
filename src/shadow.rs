//! A local name that shadows a module-level function, and is then CALLED.
//!
//! ```helix
//! fn icon(n) = …
//! fn menu(label, icon = missing) = … icon(label) …   # calls the parameter, not the function
//! ```
//!
//! A library author meets this as "`icon` is a Missing, not a function" at run time, with
//! nothing saying that `icon` there is the parameter. Two consumers read this analysis, so
//! they cannot disagree about what a shadow is: `helix check --lint` (a note on the
//! definition) and the error renderer, which names the shadow in the hint of a "… is not a
//! function" error raised AT one of these calls ([`refine_not_callable`]). The renderer is
//! shared by all three engines and the checker, so their output stays byte-identical.
//!
//! The analysis reads one file's own AST, before the module loader renames anything, with
//! the scoping the loader's rewrite uses (`module::rw`): parameters, `let`/`do` bindings in
//! order, lambda parameters, `match` arm bindings. A name a glob import brings in is not
//! known from the file alone, so it is never claimed.

use std::collections::HashMap;

use crate::ast::{Expr, ImportNames, Stmt};
use crate::error::HelixError;

/// What a local name hides.
#[derive(Debug, Clone, PartialEq)]
pub enum Hidden {
    /// A function this file defines, on this line.
    Defined(usize),
    /// A name this file imports by name, from this module (`lib.rm`).
    Imported(String),
}

/// What binds the local name the call reaches.
#[derive(Debug, Clone, PartialEq)]
pub enum Binder {
    /// A parameter of the named function.
    Param(String),
    /// A `let`/`do` binding or a lambda or `match` name, inside the named function (or at
    /// the top level, when `None`).
    Local(Option<String>),
}

/// One call of a local name that hides a module-level function of the same name.
#[derive(Debug, Clone)]
pub struct Shadow {
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub binder: Binder,
    pub hidden: Hidden,
}

/// Every call in `stmts` (one file, as parsed) whose name is a local binding that hides a
/// function the file defines or imports by name.
pub fn shadowed_calls(stmts: &[Stmt]) -> Vec<Shadow> {
    let mut module: HashMap<String, Hidden> = HashMap::new();
    for s in stmts {
        if let Stmt::Import { segments, names: ImportNames::Selected(ns), .. } = s {
            for n in ns {
                module.insert(n.clone(), Hidden::Imported(segments.join(".")));
            }
        }
    }
    for s in stmts {
        if let Stmt::Func { name, line, .. } = s {
            module.insert(name.clone(), Hidden::Defined(*line));
        }
    }
    let mut out = Vec::new();
    if module.is_empty() {
        return out;
    }
    for s in stmts {
        match s {
            Stmt::Func { name, params, body, .. } => {
                let scope: Vec<(String, Binder)> =
                    params.iter().map(|(p, _)| (p.clone(), Binder::Param(name.clone()))).collect();
                walk(body, &scope, Some(name), &module, &mut out);
            }
            Stmt::Assign { value, .. } | Stmt::Expr(value) => walk(value, &[], None, &module, &mut out),
            Stmt::Import { .. } => {}
        }
    }
    out
}

fn walk(
    e: &Expr,
    scope: &[(String, Binder)],
    func: Option<&String>,
    module: &HashMap<String, Hidden>,
    out: &mut Vec<Shadow>,
) {
    match e {
        Expr::Call { name, args, line, col } => {
            for a in args {
                walk(a, scope, func, module, out);
            }
            if let Some((_, binder)) = scope.iter().rev().find(|(n, _)| n == name)
                && let Some(hidden) = module.get(name)
            {
                out.push(Shadow { name: name.clone(), line: *line, col: *col, binder: binder.clone(), hidden: hidden.clone() });
            }
        }
        Expr::Lambda { params, defaults, bound, body, .. } => {
            for d in defaults {
                walk(d, scope, func, module, out);
            }
            if let Some(o) = bound {
                walk(o, scope, func, module, out);
            }
            let mut inner = scope.to_vec();
            inner.extend(params.iter().map(|p| (p.clone(), Binder::Local(func.cloned()))));
            walk(body, &inner, func, module, out);
        }
        Expr::Let { bindings, body, .. } => {
            let mut inner = scope.to_vec();
            for (n, v) in bindings {
                walk(v, &inner, func, module, out);
                inner.push((n.clone(), Binder::Local(func.cloned())));
            }
            walk(body, &inner, func, module, out);
        }
        Expr::Match { scrutinee, arms, .. } => {
            walk(scrutinee, scope, func, module, out);
            for arm in arms {
                let mut inner = scope.to_vec();
                for n in crate::interp::pattern_binding_names(&arm.pattern) {
                    inner.push((n, Binder::Local(func.cloned())));
                }
                if let Some(g) = &arm.guard {
                    walk(g, &inner, func, module, out);
                }
                walk(&arm.body, &inner, func, module, out);
            }
        }
        _ => crate::visit::for_each_child(e, &mut |c| walk(c, scope, func, module, out)),
    }
}

impl Shadow {
    /// "the parameter `icon` of `menu`" / "a local `icon` in `menu`".
    fn binder_phrase(&self) -> String {
        match &self.binder {
            Binder::Param(f) => format!("the parameter `{}` of `{f}`", self.name),
            Binder::Local(Some(f)) => format!("a local `{}` bound in `{f}`", self.name),
            Binder::Local(None) => format!("a local `{}`", self.name),
        }
    }

    /// "the function `icon` (line 1)" / "the `icon` imported from `lib.rm`".
    fn hidden_phrase(&self) -> String {
        match &self.hidden {
            Hidden::Defined(l) => format!("the function `{}` (line {l})", self.name),
            Hidden::Imported(m) => format!("the `{}` imported from `{m}`", self.name),
        }
    }

    fn rename(&self) -> &'static str {
        match self.binder {
            Binder::Param(_) => "the parameter",
            Binder::Local(_) => "the local",
        }
    }

    /// `helix check --lint`'s note, without the `file:line: ` prefix.
    pub fn note(&self) -> String {
        format!(
            "`{n}(…)` calls {b}, which hides {h} — the call never reaches the function. Rename {r} \
             (`{n}_name`) to call it; if {r} is meant to hold a function, rename one of the two so they \
             cannot be confused.",
            n = self.name,
            b = self.binder_phrase(),
            h = self.hidden_phrase(),
            r = self.rename(),
        )
    }
}

/// Name the shadow in a "`x` is a …, not a function" error raised at a call that
/// [`shadowed_calls`] finds in `src` — the source of the file the error is in, with the
/// error's line already local to it. Any other error is left exactly as it was.
pub fn refine_not_callable(e: &mut HelixError, src: &str) {
    if !e.message.ends_with(", not a function") || !e.message.starts_with('`') {
        return;
    }
    let Ok(toks) = crate::lexer::lex(src) else { return };
    let Ok(stmts) = crate::parser::parse(toks) else { return };
    let Some(s) = shadowed_calls(&stmts).into_iter().find(|s| {
        s.line == e.line && s.col == e.col && e.message.starts_with(&format!("`{}` is ", s.name))
    }) else {
        return;
    };
    e.hint = Some(format!(
        "`{n}` here is {b}, which hides {h}: in this scope the name means the {what}. Rename {r} \
         (`{n}_name`) to call the function.",
        n = s.name,
        b = s.binder_phrase(),
        h = s.hidden_phrase(),
        what = if matches!(s.binder, Binder::Param(_)) { "parameter" } else { "local binding" },
        r = s.rename(),
    ));
}
