//! Per-node type synthesis helpers for the `Checker`: `synth_unary`,
//! `synth_binary`, `synth_call`, `synth_method` (+ `synth_array_method`), and the
//! binder-scope helpers (`with_binder`/`with_pattern`/`with_two`). An
//! `impl super::Checker` block split from the main `synth` dispatcher.

use super::*;

impl super::Checker {
    pub(super) fn synth_unary(
        &mut self,
        op: &UnOp,
        expr: &Expr,
        line: usize,
        col: usize,
    ) -> Result<Type, HelixError> {
        let t = self.synth(expr)?;
        match op {
            UnOp::Neg => match &t {
                Type::Int | Type::Float | Type::Num | Type::Missing | Type::Unknown | Type::Never => Ok(t),
                Type::Tensor | Type::Array(_) => Ok(Type::Unknown),
                other => Err(HelixError::new(
                    format!("cannot negate a value of type {}", other),
                    line,
                    col,
                )),
            },
            UnOp::Not => match &t {
                Type::Bool | Type::Missing | Type::Unknown | Type::Never => Ok(t),
                Type::Array(_) | Type::Tensor => Ok(Type::Unknown),
                other => Err(HelixError::new(
                    format!("expected a boolean, found a value of type {}", other),
                    line,
                    col,
                )),
            },
        }
    }

    pub(super) fn synth_binary(
        &mut self,
        op: &BinOp,
        lt: &Type,
        rt: &Type,
        line: usize,
        col: usize,
    ) -> Result<Type, HelixError> {
        use BinOp::*;
        // An operand that never arrives (`raise(…)`, type `Never`): the operation never
        // runs, so it is read as an Unknown one would be — except under `??`, where the
        // raise IS the default and the other side is the answer (`join` drops it).
        if !matches!(op, Coalesce) && (matches!(lt, Type::Never) || matches!(rt, Type::Never)) {
            return Ok(Type::Unknown);
        }
        match op {
            // `a ?? b` — result is whichever side survives; never errors.
            Coalesce => Ok(join(lt, rt)),
            // Equality works on any two operands and never errors.
            Eq | Ne => Ok(Type::Bool),
            And | Or => {
                for t in [lt, rt] {
                    if !matches!(t, Type::Bool | Type::Missing | Type::Unknown) {
                        return Err(HelixError::new(
                            format!("expected a boolean, found a value of type {}", t),
                            line,
                            col,
                        )
                        .hint("Helix has no \"truthiness\" — use an explicit comparison like `x > 0`."));
                    }
                }
                Ok(Type::Bool)
            }
            Lt | Gt | Le | Ge => {
                if matches!(lt, Type::Unknown | Type::Missing)
                    || matches!(rt, Type::Unknown | Type::Missing)
                {
                    return Ok(Type::Bool);
                }
                let both_str = matches!(lt, Type::String) && matches!(rt, Type::String);
                let both_dna = matches!(lt, Type::Dna) && matches!(rt, Type::Dna);
                // Tuples order lexicographically (element pairs are checked at
                // runtime — an unorderable PAIR errors there like a scalar would).
                let both_tuple = matches!(lt, Type::Tuple(_)) && matches!(rt, Type::Tuple(_));
                if both_str || both_dna || both_tuple || (is_numeric(lt) && is_numeric(rt)) {
                    Ok(Type::Bool)
                } else if matches!(lt, Type::String | Type::Dna)
                    || matches!(rt, Type::String | Type::Dna)
                {
                    // Same wording as the runtime (`ops::compare`) for the
                    // mixed-orderable case, so static and dynamic rejections of
                    // one program read identically.
                    Err(HelixError::new(
                        format!(
                            "cannot order {} and {} — `{}` compares two numbers, two strings, two DNA sequences, or two tuples of those",
                            lt,
                            rt,
                            op.symbol()
                        ),
                        line,
                        col,
                    ))
                } else {
                    // The truthful list — a "needs numbers" wording here predated
                    // string/DNA/tuple ordering and misdescribed the operator.
                    let bad = if is_numeric(lt) { rt } else { lt };
                    Err(HelixError::new(
                        format!(
                            "`{}` cannot order {} — it compares two numbers, two strings, two DNA sequences, or two tuples of those",
                            op.symbol(),
                            crate::value::with_article(&bad.to_string()),
                        ),
                        line,
                        col,
                    ))
                }
            }
            // Integer bitwise — both operands must be integers; the result is `Int`.
            BitAnd | BitOr | BitXor | Shl | Shr => {
                if matches!(lt, Type::Unknown) || matches!(rt, Type::Unknown) {
                    return Ok(Type::Unknown);
                }
                if matches!(lt, Type::Missing) || matches!(rt, Type::Missing) {
                    return Ok(Type::Missing);
                }
                let ok = |t: &Type| matches!(t, Type::Int | Type::Num);
                if ok(lt) && ok(rt) {
                    Ok(Type::Int)
                } else {
                    Err(HelixError::new(
                        format!(
                            "bitwise operator `{}` needs integers, but got {}",
                            op.symbol(),
                            crate::value::with_article(&if ok(lt) { rt } else { lt }.to_string())
                        ),
                        line,
                        col,
                    )
                    .hint("`&` `|` `^` `<<` `>>` work on integers only."))
                }
            }
            // Arithmetic
            _ => {
                if matches!(lt, Type::Unknown) || matches!(rt, Type::Unknown) {
                    return Ok(Type::Unknown);
                }
                if matches!(lt, Type::Missing) || matches!(rt, Type::Missing) {
                    return Ok(Type::Missing);
                }
                match arith_broadcast(op, lt, rt) {
                    Some(t) => Ok(t),
                    None => {
                        let err = HelixError::new(
                            format!(
                                "operator `{}` needs numbers, but got {}",
                                op.symbol(),
                                crate::value::with_article(
                                    &if is_numeric(lt)
                                        || matches!(lt, Type::Array(_) | Type::Tensor)
                                    {
                                        rt
                                    } else {
                                        lt
                                    }
                                    .to_string()
                                )
                            ),
                            line,
                            col,
                        );
                        // The common reflex: reaching for `+` to join strings.
                        let strings = matches!(lt, Type::String) || matches!(rt, Type::String);
                        Err(if matches!(op, Add) && strings {
                            err.hint("strings don't join with `+` — use interpolation `\"{a}{b}\"`, or `xs.join(sep)` for a list of strings.")
                        } else {
                            err
                        })
                    }
                }
            }
        }
    }

    /// What a call checks against a function TYPE — the arity, in the runtime's words, then
    /// each argument against its parameter's annotation — the same for a call by name, a call
    /// through a function-valued field (`rec.f(x)`) and a call through a function value
    /// (`(rec.f)(x)`) (field build, 1.45e: a lambda's annotations stopped being enforced the
    /// moment it was stored in a record, and the field call is how a library is built here).
    pub(super) fn check_call(
        &self,
        name: &str,
        params: &[Type],
        required: usize,
        args: &[Type],
        line: usize,
        col: usize,
    ) -> Result<(), HelixError> {
        if args.len() < required || args.len() > params.len() {
            return Err(crate::interp::arity_err(name, required, params.len(), args.len(), line, col));
        }
        for (i, (p, a)) in params.iter().zip(args.iter()).enumerate() {
            if !annotation_admits(p, a) {
                return Err(HelixError::new(
                    format!(
                        "argument {} of `{}` should be {}, found a value of type {}",
                        i + 1,
                        name,
                        p,
                        a
                    ),
                    line,
                    col,
                ));
            }
        }
        Ok(())
    }

    pub(super) fn synth_call(
        &mut self,
        name: &str,
        args: &[Type],
        line: usize,
        col: usize,
    ) -> Result<Type, HelixError> {
        // An argument that never arrives (`raise(…)`, type `Never`) is checked as an unknown
        // one: the call never runs, so nothing about it is refused.
        let normalized: Vec<Type>;
        let args: &[Type] = if args.iter().any(|a| matches!(a, Type::Never)) {
            normalized = args
                .iter()
                .map(|a| if matches!(a, Type::Never) { Type::Unknown } else { a.clone() })
                .collect();
            &normalized
        } else {
            args
        };
        // A user binding of this name shadows a builtin of the same name — defining
        // `fn sign(..)` checks against *your* signature, not the math builtin's.
        if let Some(Type::Function { params, ret, required, origin }) = self.env.get(name).cloned() {
            // Outside `required..=params.len()` — and in the runtime's words, so the
            // refusal reads the same whether the checker or an engine gives it.
            self.check_call(name, &params, required, args, line, col)?;
            // An argument-dependent return shape reaches the call (field build, 1.44):
            // `mk({columns: {id: 1, name: 2}}).c.nmae` is refused because the body was
            // re-typed with the record it was given. Precision only — see `specialize`.
            if let Some(t) = self.specialize(name, &params, args, &origin) {
                return Ok(t);
            }
            return Ok(*ret);
        }
        if let Some(t) = self.env.get(name) {
            // A name bound to `Unknown` — e.g. a function-valued parameter, which the
            // gradual checker can't assign a concrete arity/signature — is callable.
            // Permit it and yield `Unknown` (higher-order functions: `fn apply(f, x)
            // = f(x)`). Only a *known* non-function type is a hard error.
            if matches!(t, Type::Unknown | Type::AnyFunction) {
                return Ok(Type::Unknown);
            }
            // THROUGH `with_article`, like the three runtime producers of this same
            // sentence. Built with a literal "a", it said "`f` is a Int, not a function"
            // where the runtime said "an Int" — and that spelling was pinned in
            // `tests/corpus/m1b_assign_over_fn.expected`, so it was an expected output
            // rather than a failing one. `Type`'s Display renders bare names, which is what
            // the helper takes.
            return Err(HelixError::new(
                format!("`{}` is {}, not a function", name, crate::value::with_article(&t.to_string())),
                line,
                col,
            )
            .hint("only functions and the built-ins can be called."));
        }
        // No user binding → the builtin.
        if crate::registry::lookup(name).is_some() {
            return builtin_type(name, args, line, col);
        }
        // Unknown. The builtins are always in the suggester's universe, so only the
        // user's own functions need collecting here.
        let cands: Vec<&str> = self
            .env
            .iter()
            .filter(|(_, t)| matches!(t, Type::Function { .. }))
            .map(|(k, _)| k.as_str())
            .collect();
        let err = HelixError::new(format!("`{}` is not a known function", name), line, col);
        // A function a `for` body bound, called after the loop (ADR 0066).
        if let Some(why) = crate::parser::loop_local_hint(name, line, col) {
            return Err(err.hint(why));
        }
        Err(match crate::suggest::hint(name, crate::suggest::Site::Function, &cands) {
            Some(h) => err.hint(h),
            None => err,
        })
    }

    /// `map_values`, typed once per field (field build, 1.44a's second half): the body is
    /// typed with the binder bound to each field's type in turn — and a second binder to
    /// String, the field's name — and the answer is the record's shape with each field's type
    /// replaced by the body's. `{id: "int", name: "text"}.map_values((v, k) => k)` is
    /// `{id: String, name: String}`, so a typo after it is refused, and a body that fails for
    /// one field is the refusal, in the body's own words. Without a known shape (a Dict, an
    /// annotated `Record`) the body is typed once with an Unknown binder and the answer is
    /// Unknown. The shape rule is the runtime's own (`map_values_shape`).
    fn map_values_type(
        &mut self,
        fields: Option<&[(String, Type)]>,
        args: &[Expr],
        line: usize,
        col: usize,
    ) -> Result<Type, HelixError> {
        let (params, body) = crate::interp::map_values_shape(args, line, col)?;
        let Some(fields) = fields else {
            self.with_pattern(&params, Type::Unknown, body)?;
            return Ok(Type::Unknown);
        };
        let mut out = Vec::with_capacity(fields.len());
        for (name, held) in fields {
            let element = if params.len() == 2 {
                Type::Tuple(vec![held.clone(), Type::String])
            } else {
                held.clone()
            };
            out.push((name.clone(), self.with_pattern(&params, element, body)?));
        }
        Ok(Type::Record(out))
    }

    /// A LITERAL key on a known shape reads the field the way `rec.k` does (field build,
    /// 1.44a): `spec.get("columns")` has the field's type, and `missing` — or the default's
    /// type — when the shape lacks the name; `expect("k")` has the field's type on a hit and
    /// stays Unknown on a miss (it raises at run time, and the checker does not refuse). A
    /// key that is not a literal keeps the dynamic answer: `None` leaves the call to
    /// `record_method_type`. The default's own errors surface, as an argument's do.
    fn literal_key_read(
        &mut self,
        method: &str,
        fields: &[(String, Type)],
        args: &[Expr],
    ) -> Result<Option<Type>, HelixError> {
        let key = match (method, args.first()) {
            ("get", Some(Expr::Str(k))) if args.len() <= 2 => k,
            ("expect", Some(Expr::Str(k))) if args.len() == 1 => k,
            _ => return Ok(None),
        };
        let held = fields.iter().find(|(f, _)| f == key).map(|(_, t)| t.clone());
        let default = match args.get(1) {
            Some(d) => Some(self.synth(d)?),
            None => None,
        };
        Ok(Some(match (held, default) {
            (Some(t), _) => t,
            (None, Some(d)) => d,
            (None, None) if method == "get" => Type::Missing,
            (None, None) => Type::Unknown,
        }))
    }

    pub(super) fn synth_method(
        &mut self,
        recv: &Expr,
        name: &str,
        // `ufcs`: the free function a failed dispatch falls back to, as it actually
        // resolves — see `ast::Expr::Method`. `None` means the method's own name.
        ufcs: Option<&str>,
        args: &[Expr],
        line: usize,
        col: usize,
    ) -> Result<Type, HelixError> {
        let free = ufcs.unwrap_or(name);
        // Pre-ADR-0017 namespaced call (`stats.t_test(a, b)`) parses as a method on a
        // bare identifier. If that identifier is an unbound *removed namespace* (not a
        // local that shadows it), point the user at the new spelling before the receiver
        // resolves to a bare "not defined".
        if let Expr::Ident { name: ns, .. } = recv
            && !self.env.contains_key(ns.as_str())
            && let Some(hint) = crate::namespace::migration_hint(ns, name)
        {
            return Err(
                HelixError::new(format!("`{ns}.{name}` is no longer available"), line, col)
                    .hint(hint),
            );
        }
        let rt = self.synth(recv)?;
        // Record the receiver's type so the bytecode compiler can route this method
        // by the receiver's true type (DataFrame vs Array vs Tensor), not its name — from
        // the definition's typing only, never from a call-site specialization.
        if self.recording {
            self.types.insert(recv as *const Expr, rt.clone());
        }
        // A `for` loop is a `reduce` the parser wrote (ADR 0066), and a loop over something
        // that is not a sequence is refused as a loop — in the sentence the fold itself
        // raises at run time, when the type is only known there.
        if name == "reduce"
            && crate::parser::is_loop_source(recv)
            && let Some(kind) = runtime_kind(&rt)
            && kind != "Array"
        {
            return Err(crate::parser::for_needs_iterable(kind, line, col));
        }
        // `within` runs its function under a scope of limits (ADR 0074) and is called only as
        // itself: as a method it would be the builtin reached by the fallback, which both
        // engines refuse at run time. Said here where the receiver is known not to hold a
        // function of that name.
        if free == "within"
            && !self.env.contains_key("within")
            && !matches!(&rt, Type::Unknown | Type::AnyRecord | Type::Never)
            && !matches!(&rt, Type::Record(fs) if fs.iter().any(|(k, _)| k == "within"))
        {
            return Err(crate::limits::within_not_method(line, col));
        }
        // `.is_missing()` is universal — and takes no arguments (matching the
        // runtime), so the checker agrees rather than waving the arity through.
        if name == "is_missing" {
            if !args.is_empty() {
                return Err(HelixError::new(
                    "`is_missing` takes no arguments",
                    line,
                    col,
                ));
            }
            return Ok(Type::Bool);
        }
        // `.to_json()` is universal too — serializes any receiver to a String.
        if name == "to_json" {
            if !args.is_empty() {
                return Err(HelixError::new("`to_json` takes no arguments", line, col));
            }
            return Ok(Type::String);
        }
        // `$arg_extreme` — the internal packed kernel `argmin`/`argmax` desugar to. It is
        // unwritable from source, so no user program can reach this arm; the checker sees it
        // only because it is the left operand of the desugar's `??`.
        //
        // IT MUST NOT INSPECT THE RECEIVER. `"abc".argmax()` and `tensor(…).argmax()` are
        // COMPILE errors today ("type String has no method `enumerate`", with the full
        // method-list hint), and they come from the right-hand side of that `??`. Typing this
        // side by receiver would either reject them here with a different message or, worse,
        // stop the checker before it reaches the arm that produces the real one.
        //
        // `Type::Int` for a value that can be `missing` follows `index_of`, which does the
        // same thing for the same reason.
        if name == "$arg_extreme" {
            return Ok(Type::Int);
        }
        let result = match &rt {
            // Permissive: any method on an Unknown/Missing/Never receiver is Unknown.
            Type::Unknown | Type::Missing | Type::Never => Ok(Type::Unknown),
            // DataFrame / GroupBy: args are the runtime schema boundary — UNCHECKED.
            Type::DataFrame => df_method_type(name, line, col),
            Type::GroupBy => groupby_method_type(name, line, col),
            Type::Array(el) => self.synth_array_method(el, name, args, line, col),
            // THE RECEIVER ANSWERS FIRST. Whether the type has the method is decided
            // before the arguments are read, so `"s".map(it)` says a String has no `map`
            // rather than that `it` is unbound: the argument is only wrong because the
            // method is not there, and the message must name the mistake that was made.
            // `(5).map(it)` already read that way — the scalar arm below never looked at
            // the arguments — and a field report noticed the two disagreeing.
            //
            // The refusal is a VALUE, not an early return: it flows on to the UFCS
            // fallbacks below exactly as it always did, which is how `tensor.to_array()`,
            // `"abc".sqrt()` and `"abc".f(1)` (a declared `fn f`) still type. A `?` here
            // hid all three from those fallbacks.
            Type::Tensor => match tensor_method_type(name, args.len(), line, col) {
                Ok(t) => {
                    self.synth_simple_args(args)?;
                    Ok(t)
                }
                Err(e) => Err(e),
            },
            Type::String => {
                mangled_quantifier(name, args, line, col)?;
                match string_method_type(name, line, col) {
                    Ok(t) => {
                        self.synth_simple_args(args)?;
                        Ok(t)
                    }
                    Err(e) => Err(e),
                }
            }
            Type::Dna => match dna_method_type(name, line, col) {
                Ok(t) => {
                    self.synth_simple_args(args)?;
                    Ok(t)
                }
                Err(e) => Err(e),
            },
            // A tuple answers the two STRUCTURAL questions about itself. Without this arm
            // the checker refused them before the runtime could answer, and the refusal
            // was invisible whenever the receiver's type was Unknown — so
            // `{a: 1}.items().map(it.count())` worked while `(1, 2).count()` did not.
            Type::Tuple(ts) => match tuple_method_type(name, ts, line, col) {
                Ok(t) => {
                    self.synth_simple_args(args)?;
                    Ok(t)
                }
                Err(e) => Err(e),
            },
            // Records get dynamic-access methods (`get`/`has`/`keys`/…) on top of static
            // `rec.field` access — the escape hatch for runtime-unknown shapes (parsed JSON).
            Type::Record(fields) => {
                let fields = fields.clone();
                // The receiver answers first here too (field build, 1.40): a name that is
                // neither a record method nor a field is refused before its arguments are
                // read, so `{a: 1}.nonexistent(it * 2)` names the method, not `it`.
                // The record's OWN methods answer first — a same-named field does not shadow
                // `map_values` or `get`, as it does not shadow `keys` (ADR 0045's order:
                // method, field, free fn; the walker's arm checks `type_owns_method` first).
                if name == "map_values" {
                    return self.map_values_type(Some(&fields), args, line, col);
                }
                // A LITERAL key reads the shape the way `.k` does (field build, 1.44a).
                if let Some(t) = self.literal_key_read(name, &fields, args)? {
                    return Ok(t);
                }
                // A FUNCTION-VALUED FIELD called as a method is checked as a call by name is
                // (field build, 1.45e): its lambda's annotations and arity, in the same
                // words. Only where the record does not own the name — its own methods win.
                if let Some((_, Type::Function { params, ret, required, .. })) =
                    fields.iter().find(|(f, _)| f == name)
                    && !crate::registry::type_owns_method("Record", name)
                {
                    let (params, ret, required) = (params.clone(), ret.clone(), *required);
                    let mut ats = Vec::with_capacity(args.len());
                    for a in args {
                        ats.push(self.synth(a.bound_origin())?);
                    }
                    self.check_call(name, &params, required, &ats, line, col)?;
                    return Ok(*ret);
                }
                match record_method_type(name, &fields, line, col) {
                    Ok(t) => {
                        // A field holding a function receives the ORIGIN of a synthesized
                        // bound-function lambda — `R.all(U)` gives it `U` — so that is what
                        // is typed.
                        let origins: Vec<Expr> =
                            args.iter().map(|a| a.bound_origin().clone()).collect();
                        self.synth_simple_args(&origins)?;
                        Ok(t)
                    }
                    Err(e) => Err(e),
                }
            }
            // An ANNOTATED open kind — `r: Record`, `d: Dict`, `t: Tuple`, `f: Function`
            // (field build, 1.45a): the value's shape is not known statically, so its
            // methods answer `Unknown` once their arguments are checked, exactly as an
            // `Unknown` receiver's do. What the annotation buys is the refusal of a wrong
            // KIND at the call site, not a method table.
            Type::AnyRecord | Type::Dict | Type::AnyTuple | Type::AnyFunction => {
                // `map_values` binds its binders even without a shape: the body is typed
                // once with an Unknown value, and the answer is as open as the receiver.
                if name == "map_values" && matches!(rt, Type::AnyRecord | Type::Dict) {
                    return self.map_values_type(None, args, line, col);
                }
                self.synth_simple_args(args)?;
                Ok(Type::Unknown)
            }
            // A scalar receiver (Int/Float/Bool/…) — no method table at all. This is
            // where `(-1).abs()` lands, so cross the namespace and say that `abs` is
            // a function rather than leaving the user with a bare rejection.
            other => {
                let err = HelixError::new(
                    format!(
                        "{} has no method `{}`",
                        crate::value::with_article(&other.to_string()),
                        name
                    ),
                    line,
                    col,
                );
                Err(match crate::suggest::hint(name, crate::suggest::Site::Method, &[]) {
                    Some(h) => err.hint(h),
                    None => err,
                })
            }
        };
        // UFCS, run-time half, mirrored so the checker cannot reject what the engines
        // now run: a method call no table claims, whose name is a declared top-level
        // `fn`, types as that function with the receiver prepended.
        //
        // The guards are `ufcs_fallback_applies`'s, read in checker terms: only on the
        // ERROR path, never for a receiver whose table owns the name, and never for the
        // permissive types (Unknown / Missing / DataFrame / GroupBy) where the checker
        // cannot see what the receiver will be. `env` carries the shadowing rule — a
        // `where = 5` above the call rebinds the name away from `Function`, and this
        // declines, exactly as the compiler declines a `NameRef::Global`.
        //
        // Ordered BEFORE the builtin mirror below because a user binding of a name
        // shadows a builtin of it, which is what `synth_call` and both engines already
        // do for an ordinary call.
        if result.is_err()
            && self.fn_globals.contains(free)
            && matches!(self.env.get(free), Some(Type::Function { .. }))
            && !matches!(rt, Type::Unknown | Type::Missing | Type::Never | Type::DataFrame | Type::GroupBy)
            && !crate::registry::type_owns_method(&Self::receiver_table_name(&rt), name)
        {
            let mut ats = Vec::with_capacity(args.len() + 1);
            ats.push(rt.clone());
            for a in args {
                ats.push(self.synth(a.bound_origin())?);
            }
            // The function's own answer, including its own arity and argument errors,
            // which name the real mismatch where the method error could only say that
            // the receiver has no such method.
            return self.synth_call(free, &ats, line, col);
        }
        // UFCS, builtin half, mirrored for the same reason: a builtin-named method that
        // no table claims types as the builtin with
        // the receiver prepended. Only on the ERROR path — a method that owns its
        // name keeps its type — and never for the permissive receivers (Unknown /
        // Missing / DataFrame / GroupBy), matching `ufcs_fallback_applies` at run
        // time: Unknown covers PyObject and Node, which are opaque to the checker.
        if result.is_err()
            && crate::registry::is_builtin_name(name)
            && !matches!(rt, Type::Unknown | Type::Missing | Type::Never | Type::DataFrame | Type::GroupBy)
            && !crate::registry::type_owns_method(&Self::receiver_table_name(&rt), name)
        {
            let mut bts = Vec::with_capacity(args.len() + 1);
            bts.push(rt.clone());
            for a in args {
                bts.push(self.synth(a)?);
            }
            // The builtin's own answer — including its own ERROR, which names the
            // real mismatch ("`sqrt` needs a number…") where the method error could
            // only say "no method".
            return builtin_type(name, &bts, line, col);
        }
        // Arity, from the docs table — the same sig strings `helix doc` prints
        // (`"ATG".upper(1, 2)` checked "ok" and died at run time). Only for
        // receivers whose sig IS the whole truth: DataFrame and GroupBy args are
        // a runtime schema boundary, and Tensor's table already takes the count.
        // A method the table doesn't document keeps its own table's answer.
        // `position` is exempt: the parser enforces its surface arity itself
        // (`desugar_position`), and `take_while`/`drop_while` SYNTHESIZE an
        // unwritable two-argument form the docs sig deliberately doesn't state.
        if result.is_ok()
            && name != "position"
            && matches!(rt, Type::String | Type::Dna | Type::Array(_) | Type::Record(_))
            && let Some(d) = crate::docs::method_doc(&Self::receiver_table_name(&rt), name)
            && let Some((min, max)) = crate::docs::sig_arity(d.sig)
        {
            let n = args.len();
            if n < min || max.is_some_and(|m| n > m) {
                let s = |k: usize| if k == 1 { "" } else { "s" };
                let msg = match (min, max) {
                    (0, Some(0)) => format!("`{name}` takes no arguments, got {n}"),
                    (a, Some(b)) if a == b => {
                        format!("`{name}` takes exactly {a} argument{}, got {n}", s(a))
                    }
                    (a, None) => {
                        format!("`{name}` takes at least {a} argument{}, got {n}", s(a))
                    }
                    (a, Some(b)) => format!("`{name}` takes {a} to {b} arguments, got {n}"),
                };
                return Err(
                    HelixError::new(msg, line, col).hint(format!("signature: `{}`.", d.sig))
                );
            }
        }
        result
    }

    /// The registry-table name for a checker type, for `type_owns_method`. Types the
    /// registry does not table (scalars, tuples) return a name it maps to nothing, so
    /// the ownership test answers `false` and the fallback proceeds — which is right:
    /// a scalar has no methods a table could claim.
    fn receiver_table_name(rt: &Type) -> String {
        match rt {
            Type::Array(_) => "Array".to_string(),
            Type::String => "String".to_string(),
            Type::Dna => "Dna".to_string(),
            Type::Tensor => "Tensor".to_string(),
            Type::Record(_) => "Record".to_string(),
            other => other.to_string(),
        }
    }

    /// Evaluate argument types for type-checking side effects (so e.g.
    /// `xs.take(undefined)` reports the undefined name).
    fn synth_simple_args(&mut self, args: &[Expr]) -> Result<(), HelixError> {
        for a in args {
            self.synth(a)?;
        }
        Ok(())
    }

    fn synth_array_method(
        &mut self,
        el: &Type,
        name: &str,
        args: &[Expr],
        line: usize,
        col: usize,
    ) -> Result<Type, HelixError> {
        // Comprehension methods take UNEVALUATED bodies with `it` / lambda binders.
        match name {
            "map" | "filter" | "where" | "count_where" | "any" | "all" => {
                let (params, body) = comprehension_params(args);
                let body_t = self.with_pattern(&params, el.clone(), body)?;
                match name {
                    "map" => Ok(Type::Array(Box::new(body_t))),
                    // `count_where` is the filter half of the parser's `count_where(p).count()`,
                    // spelled by its own name so this refusal says `count_where`.
                    "filter" | "where" | "count_where" => {
                        require_boolish(&body_t, name, line, col)?;
                        Ok(Type::Array(Box::new(el.clone())))
                    }
                    _ => {
                        require_boolish(&body_t, name, line, col)?;
                        Ok(Type::Bool)
                    }
                }
            }
            // `position` binds `it` like the others, but deliberately does NOT
            // `require_boolish` its body: it answers "the first index whose result is
            // exactly `Bool(want)`", so a non-boolean body is not an error, it simply
            // never matches. `[5, 6, 7].position(it)` is `missing`, and was `missing`
            // back when this desugared to `map(p).index_of(true)`.
            "position" => {
                let (params, body) = comprehension_params(&args[0..1]);
                self.with_pattern(&params, el.clone(), body)?;
                Ok(Type::Int)
            }
            "reduce" | "scan" => {
                if args.len() != 2 {
                    return Ok(Type::Unknown); // malformed → runtime errors; don't false-positive
                }
                let init_t = self.synth(&args[0])?;
                if let Expr::Lambda { params, body, .. } = &args[1]
                    && params.len() == 2 {
                        let body_t = self.with_two(
                            &params[0],
                            init_t.clone(),
                            &params[1],
                            el.clone(),
                            body,
                        )?;
                        // `reduce` yields the final accumulator; `scan` an array of every
                        // intermediate accumulator.
                        let acc = join(&init_t, &body_t);
                        return Ok(if name == "scan" { Type::Array(Box::new(acc)) } else { acc });
                    }
                Ok(Type::Unknown)
            }
            // EVERY ARGUMENT CONTRIBUTES ELEMENTS, so the result's element type is the join of
            // all of them, not the receiver's. Typed as the receiver's, `a.concat([{inner:
            // a}])[3].inner` on an Array<String> was refused before it ran ("a value of type
            // String has no field `inner`") — on every engine, since `run` checks first.
            // `join` widens a real mix to `Unknown`; an argument that is not statically an
            // array leaves the element `Unknown` (the runtime owns that refusal).
            "concat" => {
                let mut acc = el.clone();
                for a in args {
                    acc = match self.synth(a)? {
                        Type::Array(e) => join(&acc, &e),
                        _ => Type::Unknown,
                    };
                }
                Ok(Type::Array(Box::new(acc)))
            }
            // THE RECEIVER ANSWERS FIRST, as it does for a String or a Tensor: whether an
            // Array has the method is decided before the arguments are read, so
            // `[1].nonexistent(it * 2)` says an Array has no `nonexistent` rather than that
            // `it` is unbound (field build, 1.40). The refusal flows on to the UFCS
            // fallbacks as a value, exactly as theirs does.
            _ => match array_method_type(name, el, line, col) {
                Ok(t) => {
                    self.synth_simple_args(args)?;
                    Ok(t)
                }
                Err(e) => Err(e),
            },
        }
    }

    /// Synth `body` with `name` bound to `t`, restoring afterward (nested
    /// comprehensions restore correctly).
    fn with_binder(&mut self, name: &str, t: Type, body: &Expr) -> Result<Type, HelixError> {
        let saved = self.env.insert(name.to_string(), t);
        let result = self.synth(body);
        match saved {
            Some(old) => {
                self.env.insert(name.to_string(), old);
            }
            None => {
                self.env.remove(name);
            }
        }
        result
    }

    /// Bind one element type to one name, or destructure it across several
    /// names (`(a, b) => ...`), then synthesize the body type.
    fn with_pattern(&mut self, names: &[String], el: Type, body: &Expr) -> Result<Type, HelixError> {
        if names.len() == 1 {
            return self.with_binder(&names[0], el, body);
        }
        // element types for each destructured name
        let types: Vec<Type> = match &el {
            Type::Tuple(ts) if ts.len() == names.len() => ts.clone(),
            Type::Array(inner) => vec![(**inner).clone(); names.len()],
            _ => vec![Type::Unknown; names.len()], // mismatch/Unknown -> permissive
        };
        let saved: Vec<(String, Option<Type>)> = names
            .iter()
            .map(|n| (n.clone(), self.env.get(n).cloned()))
            .collect();
        for (n, t) in names.iter().zip(types) {
            self.env.insert(n.clone(), t);
        }
        let result = self.synth(body);
        for (n, old) in saved {
            match old {
                Some(t) => {
                    self.env.insert(n, t);
                }
                None => {
                    self.env.remove(&n);
                }
            }
        }
        result
    }

    fn with_two(
        &mut self,
        n1: &str,
        t1: Type,
        n2: &str,
        t2: Type,
        body: &Expr,
    ) -> Result<Type, HelixError> {
        let s1 = self.env.insert(n1.to_string(), t1);
        let s2 = self.env.insert(n2.to_string(), t2);
        let result = self.synth(body);
        match s2 {
            Some(old) => {
                self.env.insert(n2.to_string(), old);
            }
            None => {
                self.env.remove(n2);
            }
        }
        match s1 {
            Some(old) => {
                self.env.insert(n1.to_string(), old);
            }
            None => {
                self.env.remove(n1);
            }
        }
        result
    }
}

/// Catch a regex quantifier that Helix's string interpolation silently ate.
///
/// `"([0-9]{4})"` is not the pattern it looks like: `{4}` is an interpolation hole holding
/// the integer 4, so the string becomes `([0-9]4)` and the match quietly fails. The
/// `{2,}` form at least raises a parse error; `{4}` and `{4,6}` do not — and a silent
/// wrong answer is the failure this project treats as worst.
///
/// The signal is precise: an interpolation whose expression is a bare INTEGER LITERAL, in
/// the pattern position of a regex method. Nobody writes `{4}` meaning "the number four"
/// — they would write `4` — so this shape is a mangled quantifier essentially every time.
/// A pattern genuinely built from a variable (`"^{prefix}-"`) interpolates a NAME, not a
/// literal, and is deliberately left alone.
fn mangled_quantifier(
    name: &str,
    args: &[crate::ast::Expr],
    line: usize,
    col: usize,
) -> Result<(), HelixError> {
    use crate::ast::{Expr, InterpPart};
    if !crate::regexes::is_regex_method(name) {
        return Ok(());
    }
    let Some(Expr::Interp(parts)) = args.first() else {
        return Ok(());
    };
    let digits: Vec<String> = parts
        .iter()
        .filter_map(|p| match p {
            InterpPart::Expr(e, _) => match &**e {
                Expr::Int(n) => Some(n.to_string()),
                _ => None,
            },
            InterpPart::Lit(_) => None,
        })
        .collect();
    if digits.is_empty() {
        return Ok(());
    }
    let shown = digits.iter().map(|d| format!("{{{d}}}")).collect::<Vec<_>>().join(", ");
    Err(HelixError::new(
        format!("`{shown}` here is string interpolation, not a regex quantifier"),
        line,
        col,
    )
    .hint(
        "an ordinary string reads `{4}` as the number 4, so the pattern silently loses the \
         quantifier. Use a RAW string, which interpolates nothing: `\"\"\"[0-9]{4}\"\"\"`."
            .to_string(),
    ))
}

/// The name `type_of` gives a value of this type, when the type settles it: what a refusal
/// written for run time says of a value the checker already knows (ADR 0066). `None` for a
/// type that is still open — `Unknown`, a number that may be either kind, `missing`.
fn runtime_kind(t: &Type) -> Option<&'static str> {
    Some(match t {
        Type::Int => "Int",
        Type::Float => "Float",
        Type::String => "String",
        Type::Bool => "Bool",
        Type::Array(_) => "Array",
        Type::Tuple(_) | Type::AnyTuple => "Tuple",
        Type::Record(_) | Type::AnyRecord => "Record",
        Type::Dict => "Dict",
        Type::Tensor => "Tensor",
        Type::DataFrame => "DataFrame",
        Type::GroupBy => "GroupBy",
        Type::Dna => "Dna",
        Type::Function { .. } | Type::AnyFunction => "Function",
        Type::Unit => "Unit",
        _ => return None,
    })
}
