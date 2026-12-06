//! Format specifiers for string interpolation — the optional `:spec` after an
//! interpolation hole, e.g. `"{x:.2f}"`, `"{n:08b}"`, `"{p:.1%}"`. A pragmatic
//! subset of Python's format mini-language:
//!
//! ```text
//! spec := [align][zero][width][.precision][type]
//! align := '<' (left) | '>' (right) | '^' (center)
//! zero  := '0'                      zero-pad numbers (after the sign)
//! width := digits                   minimum field width
//! .precision := '.' digits          decimals (float types) or significant cap
//! type := 'f' | 'e' | 'g' | '%' | 'd' | 'x' | 'X' | 'b' | 'o' | 's'
//! ```
//!
//! The spec is parsed once at parse time (so a malformed spec is a *parse* error,
//! not a runtime surprise) into a [`FormatSpec`], then applied per render by both
//! engines via [`FormatSpec::apply`].

use crate::value::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Align {
    Left,
    Right,
    Center,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormatSpec {
    align: Option<Align>,
    zero: bool,
    width: Option<usize>,
    precision: Option<usize>,
    ty: Option<char>,
}

/// Parse a format spec (the text after the `:` in `{expr:spec}`). Returns a
/// human-readable message on a malformed spec.
/// Caps on the numeric spec fields. A field bounds the size of a *single*
/// formatted value, so these keep an absurd spec (`{x:99999999}`) from allocating
/// gigabytes / aborting the allocator — while staying far above any real layout
/// (no field is wider than 64 KiB, no float carries more than ~17 real digits).
const MAX_WIDTH: usize = 1 << 16;
const MAX_PRECISION: usize = 512;

/// Drop the trailing zeros (and a bare trailing `.`) from a fixed-decimal
/// rendering — what `%g` does after choosing its digit count.
fn trim_g(s: &str) -> String {
    if !s.contains('.') {
        return s.to_string();
    }
    let t = s.trim_end_matches('0');
    t.strip_suffix('.').unwrap_or(t).to_string()
}

pub fn parse_spec(s: &str) -> Result<FormatSpec, String> {
    // Tolerate surrounding whitespace (`"{x:.2f }"`, `"{ x :.2f}"`) — the expression
    // side already does, and a space is never meaningful in a spec (no fill char).
    let s = s.trim();
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0;

    let align = if i < n && matches!(chars[i], '<' | '>' | '^') {
        let a = match chars[i] {
            '<' => Align::Left,
            '>' => Align::Right,
            _ => Align::Center,
        };
        i += 1;
        Some(a)
    } else {
        None
    };

    let zero = if i < n && chars[i] == '0' {
        i += 1;
        true
    } else {
        false
    };

    let mut width = None;
    let ws = i;
    while i < n && chars[i].is_ascii_digit() {
        i += 1;
    }
    if i > ws {
        let w: usize = chars[ws..i]
            .iter()
            .collect::<String>()
            .parse()
            .map_err(|_| "format width is too large".to_string())?;
        if w > MAX_WIDTH {
            return Err(format!("format width {w} is too large (max {MAX_WIDTH})"));
        }
        width = Some(w);
    }

    let mut precision = None;
    if i < n && chars[i] == '.' {
        i += 1;
        let ps = i;
        while i < n && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i == ps {
            return Err("expected digits after `.` in a format spec".to_string());
        }
        let p: usize = chars[ps..i]
            .iter()
            .collect::<String>()
            .parse()
            .map_err(|_| "format precision is too large".to_string())?;
        if p > MAX_PRECISION {
            return Err(format!("format precision {p} is too large (max {MAX_PRECISION})"));
        }
        precision = Some(p);
    }

    let mut ty = None;
    if i < n {
        let c = chars[i];
        if matches!(c, 'f' | 'e' | 'g' | '%' | 'd' | 'x' | 'X' | 'b' | 'o' | 's') {
            ty = Some(c);
            i += 1;
        } else {
            return Err(format!("unknown format type `{c}` (use one of f e g % d x X b o s)"));
        }
    }

    if i != n {
        return Err(format!("invalid format spec `{s}`"));
    }
    Ok(FormatSpec { align, zero, width, precision, ty })
}

/// A spec's fields, as [`FormatSpec::parts`] gives them and [`FormatSpec::from_parts`] takes
/// them: align, zero, width, precision, type.
pub(crate) type SpecParts = (Option<Align>, bool, Option<usize>, Option<usize>, Option<char>);

impl FormatSpec {
    /// The fields, for the standard library's image (`src/stdimage.rs`), which writes a parse
    /// down and reads it back.
    #[cfg(test)]
    pub(crate) fn parts(&self) -> SpecParts {
        let FormatSpec { align, zero, width, precision, ty } = self;
        (align.clone(), *zero, *width, *precision, *ty)
    }

    /// The spec with these fields: [`FormatSpec::parts`] read back.
    pub(crate) fn from_parts((align, zero, width, precision, ty): SpecParts) -> FormatSpec {
        FormatSpec { align, zero, width, precision, ty }
    }

    /// Render `v` according to this spec. Returns a message if the value's type is
    /// incompatible with the requested format type (e.g. `:.2f` on a string).
    pub fn apply(&self, v: &Value) -> Result<String, String> {
        let body = self.render_core(v)?;
        Ok(self.pad(v, body))
    }

    fn render_core(&self, v: &Value) -> Result<String, String> {
        let as_f = |v: &Value| -> Result<f64, String> {
            match v {
                Value::Int(i) => Ok(*i as f64),
                Value::Float(f) => Ok(*f),
                _ => Err(format!("cannot format {} with a numeric format spec", crate::value::with_article(v.type_name()))),
            }
        };
        let as_i = |v: &Value| -> Result<i64, String> {
            match v {
                Value::Int(i) => Ok(*i),
                _ => Err(format!("cannot format {} with an integer format spec", crate::value::with_article(v.type_name()))),
            }
        };
        // Render a radix (x/X/b/o) sign-magnitude, like Python's format mini-language:
        // a negative prints `-` then the magnitude, NOT Rust's raw 64-bit two's-
        // complement (`format(-255,'x')` is `-ff`, not `ffffffffffffff01`).
        // `unsigned_abs` yields the magnitude correctly even for `i64::MIN`.
        let radix = |n: i64, f: &dyn Fn(u64) -> String| -> String {
            if n < 0 {
                format!("-{}", f(n.unsigned_abs()))
            } else {
                f(n as u64)
            }
        };
        match self.ty {
            Some('f') => Ok(format!("{:.*}", self.precision.unwrap_or(6), as_f(v)?)),
            Some('e') => Ok(format!("{:.*e}", self.precision.unwrap_or(6), as_f(v)?)),
            // `g` — SIGNIFICANT digits (C's `%g`, Python's `g`), not decimals.
            // `{:.*}` would have given `p` DECIMAL places: `{x:.15g}` on
            // 1.5497677311665408 printed 1.549767731166541 (15 decimals) where
            // C's `%.15g` prints 1.54976773116654 (15 significant digits).
            // Rust has no `%g`, so pick fixed-vs-exponential the way C does —
            // exponential when the decimal exponent is < -4 or >= p — then trim
            // the trailing zeros (and any bare `.`) that `%g` drops.
            Some('g') => {
                let x = as_f(v)?;
                let p = self.precision.unwrap_or(6).max(1);
                if x == 0.0 || !x.is_finite() {
                    return Ok(format!("{x}"));
                }
                // The exponent is the one the value has once ROUNDED to `p` significant digits,
                // read off `core`'s exact `{:e}` rendering: next to a power of ten the rounding
                // carries (999999.5 at six digits is 1.00000e6), which `log10(|x|).floor()` of
                // the unrounded value missed, and `log10` is the platform's libm (ADR 0090 §8).
                let mant = format!("{:.*e}", p - 1, x);
                let (m, exp) = match mant.split_once('e') {
                    Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
                    None => (mant.as_str(), 0),
                };
                let s = if exp < -4 || exp >= p as i32 {
                    // Rust renders `1.5e2`; C renders `1.5e+02`.
                    format!("{}e{}{:02}", trim_g(m), if exp < 0 { '-' } else { '+' }, exp.abs())
                } else {
                    let decimals = (p as i32 - 1 - exp).max(0) as usize;
                    trim_g(&format!("{:.*}", decimals, x))
                };
                Ok(s)
            }
            Some('%') => Ok(format!("{:.*}%", self.precision.unwrap_or(2), as_f(v)? * 100.0)),
            Some('d') => Ok(format!("{}", as_i(v)?)),
            Some('x') => Ok(radix(as_i(v)?, &|m| format!("{m:x}"))),
            Some('X') => Ok(radix(as_i(v)?, &|m| format!("{m:X}"))),
            Some('b') => Ok(radix(as_i(v)?, &|m| format!("{m:b}"))),
            Some('o') => Ok(radix(as_i(v)?, &|m| format!("{m:o}"))),
            Some('s') | None => match (self.precision, v) {
                // A bare precision on a number means fixed decimals, like `:.2f`.
                (Some(p), Value::Int(_)) | (Some(p), Value::Float(_)) if self.ty.is_none() => {
                    Ok(format!("{:.*}", p, as_f(v)?))
                }
                // A precision on a string truncates it to that many characters
                // (Python: `format("hello", ".3s")` is `"hel"`).
                (Some(p), Value::Str(s)) => Ok(s.chars().take(p).collect()),
                _ => crate::value::display_value(v, 0, 0).map_err(|e| e.message),
            },
            Some(other) => Err(format!("unknown format type `{other}`")),
        }
    }

    fn pad(&self, v: &Value, body: String) -> String {
        let width = self.width.unwrap_or(0);
        let len = body.chars().count();
        if len >= width {
            return body;
        }
        let fill = width - len;
        let is_num = matches!(v, Value::Int(_) | Value::Float(_));
        // Zero-pad applies to numbers and goes *after* any leading sign, so
        // `{-3.1:07.2f}` is `-003.10`, not `00-3.10`.
        if self.zero && is_num && self.align.is_none() {
            let (sign, rest) = if let Some(r) = body.strip_prefix('-') {
                ("-", r)
            } else if let Some(r) = body.strip_prefix('+') {
                ("+", r)
            } else {
                ("", body.as_str())
            };
            return format!("{sign}{}{rest}", "0".repeat(fill));
        }
        // Default alignment: numbers right, everything else left.
        let align = self
            .align
            .clone()
            .unwrap_or(if is_num { Align::Right } else { Align::Left });
        match align {
            Align::Left => format!("{body}{}", " ".repeat(fill)),
            Align::Right => format!("{}{body}", " ".repeat(fill)),
            Align::Center => {
                let l = fill / 2;
                format!("{}{body}{}", " ".repeat(l), " ".repeat(fill - l))
            }
        }
    }
}
