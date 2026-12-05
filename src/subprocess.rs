//! `run(program, args?)` — subprocess execution, argv only (ADR 0037 D3).
//!
//! **There is no string form, and that is the design.** Every documented shell-injection
//! bug is a program that took the opt-in: Python's own `subprocess` docs put the escaping
//! burden on the caller when `shell=True`, and the one place a caller forgets is the one
//! that matters. Here the safe form is the ONLY form, so injection through this surface is
//! not discouraged — it is unrepresentable. `run("sh", ["-c", user_input])` is of course
//! still possible; what is gone is the version where a metacharacter in ordinary data
//! becomes a command by accident.
//!
//! **A non-zero exit is an error.** Python's `subprocess.run` defaults `check=False`, so
//! the easy spelling ignores a failed child — the counter-example ADR 0037 cites. Here a
//! failed child raises, and inspecting it instead of propagating uses the mechanism the
//! language already has: `try run(…)` yields `{ok, value, error}`, which is also what
//! `assert_error` reads.
//!
//! **The capability is honest about its ceiling.** `run` holds `Effect::Process`, and
//! ADR 0037 states plainly what that grant means: a subprocess is a **boundary exit, not
//! confinement**. Deno's documentation concedes the same — a child "runs as a separate
//! program with its own permissions" — so granting `run` on a shell, or on `helix`
//! itself, is granting everything. Saying so in the ADR and the docs beats implying a
//! guarantee the process model cannot keep.

use crate::error::HelixError;
use crate::value::Value;
use std::rc::Rc;

/// `run(program, args?)` — execute a program with an argv list and capture its output.
///
/// Returns `{status, stdout, stderr}` on success. Raises when the child exits non-zero,
/// when it is killed by a signal, or when the program cannot be started at all — three
/// different failures that a caller reading only an exit code would conflate.
pub fn run(args: &[Value], line: usize, col: usize) -> Result<Value, HelixError> {
    let err = |m: String| HelixError::new(m, line, col);

    let Some(Value::Str(program)) = args.first() else {
        return Err(err("`run` takes a program name and an optional array of arguments".to_string())
            .hint("e.g. `run(\"samtools\", [\"sort\", \"-o\", out, input])`.".to_string()));
    };
    if args.len() > 2 {
        return Err(err(format!("`run` takes 1 or 2 arguments, got {}", args.len()))
            .hint("the arguments go in ONE array: `run(\"git\", [\"status\", \"--short\"])`.".to_string()));
    }

    // Arguments are a LIST of values, never a line of text to be re-parsed. Each element
    // reaches the child as exactly one argv entry, whatever it contains.
    let argv: Vec<String> = match args.get(1) {
        None | Some(Value::Missing) => Vec::new(),
        Some(Value::Array(a)) => a
            .iter_values()
            .map(|v| match v {
                Value::Str(s) => Ok(s.to_string()),
                Value::Int(i) => Ok(i.to_string()),
                Value::Float(f) => Ok(crate::value::fmt_float(f)),
                Value::Bool(b) => Ok(b.to_string()),
                other => Err(err(format!(
                    "a `run` argument must be a string or number, not {}",
                    crate::value::with_article(other.type_name())
                ))
                .hint("convert it first — an argument reaches the program as text.".to_string())),
            })
            .collect::<Result<_, _>>()?,
        Some(other) => {
            return Err(err(format!(
                "`run`'s arguments must be an array, not {}",
                crate::value::with_article(other.type_name())
            ))
            .hint("pass them as a list: `run(\"git\", [\"status\"])`.".to_string()));
        }
    };

    let mut cmd = std::process::Command::new(program.as_str());
    cmd.args(&argv)
        // The child must never inherit this process's stdin: a program that decides to
        // prompt would otherwise silently consume the Helix program's own input, or hang
        // forever in a pipeline with nothing to read.
        .stdin(std::process::Stdio::null());
    let out = (if crate::limits::interruptible() { output_within_limits(cmd)? } else { cmd.output() })
    .map_err(|e| {
            err(format!("could not run `{program}`: {e}")).hint(
                "check the program is installed and on PATH; `run` takes a program name, not a shell line."
                    .to_string(),
            )
        })?;

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let record = |status: i64| {
        Value::record(vec![
            (crate::symbol::Symbol::intern("status"), Value::Int(status)),
            (crate::symbol::Symbol::intern("stdout"), Value::Str(Rc::new(stdout.clone()))),
            (crate::symbol::Symbol::intern("stderr"), Value::Str(Rc::new(stderr.clone()))),
        ])
    };

    match out.status.code() {
        Some(0) => Ok(record(0)),
        Some(code) => {
            // The child's OWN stderr is the useful part of this failure, so it goes in
            // the message rather than being left in a record the raise discards. Trimmed
            // to the first lines: a compiler that printed 400 lines of errors should not
            // bury the fact that it was `cc` that failed.
            let detail: String = stderr.lines().take(3).collect::<Vec<_>>().join("\n");
            let mut e = err(format!("`{program}` exited with status {code}"));
            if !detail.trim().is_empty() {
                e = e.hint(detail);
            }
            Err(e)
        }
        // Killed by a signal: `code()` is None on Unix. Reporting "status missing" would
        // be useless, and reporting 0 would be a lie.
        None => Err(err(format!("`{program}` was killed by a signal"))
            .hint("the child did not exit normally — it was terminated from outside.".to_string())),
    }
}

/// `Command::output` where a deadline or a host's stop can end the wait (ADR 0074): the child's
/// output is read, and the child waited for, in slices between looks at the limits, and the
/// child is killed when one trips, so it never outlives the evaluation that ran it. Both pipes
/// are read as they fill, as `output` reads them, so a child that writes more than a pipe holds
/// is never stuck: on Unix by this thread, between readiness waits; elsewhere on two threads.
#[cfg(unix)]
fn output_within_limits(mut cmd: std::process::Command) -> Result<std::io::Result<std::process::Output>, HelixError> {
    let mut child = match cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return Ok(Err(e)),
    };
    let read = drain(&mut child);
    let (stdout, stderr) = match read {
        Ok(Ok(both)) => both,
        Ok(Err(e)) => {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Err(e));
        }
        Err(limit) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(limit);
        }
    };
    let waited = crate::limits::wait_for(|d| match child.try_wait() {
        Ok(Some(status)) => Some(Ok(status)),
        Ok(None) => {
            std::thread::sleep(d.unwrap_or_default().min(std::time::Duration::from_millis(2)));
            None
        }
        Err(e) => Some(Err(e)),
    });
    let status = match waited {
        Ok(s) => s,
        Err(limit) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(limit);
        }
    };
    Ok(status.map(|status| std::process::Output { status, stdout, stderr }))
}

/// As on Unix, with the pipes read on two threads meanwhile.
#[cfg(not(unix))]
fn output_within_limits(mut cmd: std::process::Command) -> Result<std::io::Result<std::process::Output>, HelixError> {
    use std::io::Read;
    let mut child = match cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return Ok(Err(e)),
    };
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let waited = crate::limits::wait_for(|d| match child.try_wait() {
        Ok(Some(status)) => Some(Ok(status)),
        Ok(None) => {
            std::thread::sleep(d.unwrap_or_default().min(std::time::Duration::from_millis(2)));
            None
        }
        Err(e) => Some(Err(e)),
    });
    let status = match waited {
        Ok(s) => s,
        Err(limit) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(limit);
        }
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    Ok(status.map(|status| std::process::Output { status, stdout, stderr }))
}

/// A child's standard output and error, each read to its end.
#[cfg(unix)]
type Both = (Vec<u8>, Vec<u8>);

/// The child's standard output and error, each to its end, read here as they fill.
#[cfg(unix)]
fn drain(child: &mut std::process::Child) -> Result<std::io::Result<Both>, HelixError> {
    use rustix::event::{PollFd, PollFlags};
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let (mut out_buf, mut err_buf) = (Vec::new(), Vec::new());
    let mut chunk = [0u8; 8192];
    while out.is_some() || err.is_some() {
        let (out_ready, err_ready) = crate::limits::wait_for(|d| {
            // No slice: nothing can interrupt, and the wait is as long as the child takes.
            let t = d.map(|d| rustix::event::Timespec { tv_sec: d.as_secs() as i64, tv_nsec: d.subsec_nanos() as rustix::event::Nsecs });
            let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(2);
            if let Some(p) = &out {
                fds.push(PollFd::new(p, PollFlags::IN));
            }
            if let Some(p) = &err {
                fds.push(PollFd::new(p, PollFlags::IN));
            }
            match rustix::event::poll(&mut fds, t.as_ref()) {
                // An error of the wait itself: read both, and let the read say what it is.
                Err(e) if e != rustix::io::Errno::INTR => Some((out.is_some(), err.is_some())),
                Ok(n) if n > 0 => {
                    let mut ready = fds.iter().map(|f| !f.revents().is_empty());
                    let o = out.is_some() && ready.next().unwrap_or(false);
                    let e = err.is_some() && ready.next().unwrap_or(false);
                    Some((o, e))
                }
                _ => None,
            }
        })?;
        if out_ready && let Some(p) = out.as_mut() {
            match read_some(p, &mut out_buf, &mut chunk) {
                Ok(true) => {}
                Ok(false) => out = None,
                Err(e) => return Ok(Err(e)),
            }
        }
        if err_ready && let Some(p) = err.as_mut() {
            match read_some(p, &mut err_buf, &mut chunk) {
                Ok(true) => {}
                Ok(false) => err = None,
                Err(e) => return Ok(Err(e)),
            }
        }
    }
    Ok(Ok((out_buf, err_buf)))
}

/// Read what `pipe` holds now into `buf`: `false` at its end.
#[cfg(unix)]
fn read_some(pipe: &mut impl std::io::Read, buf: &mut Vec<u8>, chunk: &mut [u8]) -> std::io::Result<bool> {
    match pipe.read(chunk) {
        Ok(0) => Ok(false),
        Ok(n) => {
            buf.extend_from_slice(&chunk[..n]);
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(true),
        Err(e) => Err(e),
    }
}

