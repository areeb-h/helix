//! What both measuring hosts share: their arguments, `/proc` readings, and one JSON object per
//! line on stdout.

#![allow(dead_code)] // each binary uses its own share of these

use std::collections::BTreeMap;
use std::time::Instant;

/// The command line: `<app.helix>` and `--name value` pairs (a bare `--flag` is `"1"`).
pub struct Args {
    pub app: String,
    opts: BTreeMap<String, String>,
}

impl Args {
    pub fn parse(usage: &str) -> Args {
        let mut app = None;
        let mut opts = BTreeMap::new();
        let mut it = std::env::args().skip(1).peekable();
        while let Some(a) = it.next() {
            if a == "--help" || a == "-h" {
                print!("{usage}");
                std::process::exit(0);
            }
            if let Some(name) = a.strip_prefix("--") {
                let value = match it.peek() {
                    Some(v) if !v.starts_with("--") => it.next().unwrap_or_default(),
                    _ => "1".to_string(),
                };
                opts.insert(name.to_string(), value);
            } else if app.is_none() {
                app = Some(a);
            } else {
                eprint!("unexpected argument `{a}`\n{usage}");
                std::process::exit(2);
            }
        }
        let Some(app) = app else {
            eprint!("{usage}");
            std::process::exit(2);
        };
        Args { app, opts }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.opts.get(name).map(String::as_str)
    }

    pub fn num(&self, name: &str, default: u64) -> u64 {
        self.get(name).map_or(default, |v| v.parse().unwrap_or_else(|_| die(&format!("--{name} takes a number, not `{v}`"))))
    }

    pub fn flag(&self, name: &str) -> bool {
        self.opts.contains_key(name)
    }
}

pub fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(2)
}

/// The events to send: one JSON object per line (blank lines and `#` comments skipped).
pub fn read_events(path: Option<&str>) -> Vec<String> {
    let Some(path) = path else { return Vec::new() };
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| die(&format!("cannot read {path}: {e}")));
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
}

// --- /proc. ---------------------------------------------------------------------------------

/// A field of `/proc/<pid>/status` (or of a task's), in its own unit (kB for memory).
pub fn status_field(path: &str, field: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix(field).and_then(|r| r.strip_prefix(':')))
        .and_then(|v| v.split_whitespace().next())
        .and_then(|v| v.parse().ok())
}

/// Every thread of a process: (tid, name).
pub fn threads(pid: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    if let Ok(dir) = std::fs::read_dir(format!("/proc/{pid}/task")) {
        for e in dir.flatten() {
            let tid = e.file_name().to_string_lossy().into_owned();
            let name = std::fs::read_to_string(format!("/proc/{pid}/task/{tid}/comm")).unwrap_or_default();
            if let Ok(t) = tid.parse() {
                out.push((t, name.trim().to_string()));
            }
        }
    }
    out.sort();
    out
}

/// Context switches of every thread of `pid`: tid → (voluntary, involuntary).
pub fn switches(pid: &str) -> BTreeMap<u64, (u64, u64)> {
    threads(pid)
        .into_iter()
        .map(|(tid, _)| {
            let p = format!("/proc/{pid}/task/{tid}/status");
            (tid, (status_field(&p, "voluntary_ctxt_switches").unwrap_or(0), status_field(&p, "nonvoluntary_ctxt_switches").unwrap_or(0)))
        })
        .collect()
}

/// CPU time a thread used, in clock ticks: utime + stime from `/proc/<pid>/task/<tid>/stat`.
pub fn cpu_ticks(pid: &str, tid: u64) -> u64 {
    let text = std::fs::read_to_string(format!("/proc/{pid}/task/{tid}/stat")).unwrap_or_default();
    // The fields after the command's closing parenthesis; utime and stime are the 14th and 15th
    // of the whole line, so the 12th and 13th after it.
    let rest = text.rsplit_once(')').map(|(_, r)| r).unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    n(11) + n(12)
}

/// Watch `pid`'s threads for `secs` seconds: per thread, its name, context switches and CPU
/// ticks over the window, as a JSON line.
pub fn watch_idle(pid: &str, secs: u64, label: &str) {
    let names: BTreeMap<u64, String> = threads(pid).into_iter().collect();
    let before = switches(pid);
    let cpu0: BTreeMap<u64, u64> = names.keys().map(|&t| (t, cpu_ticks(pid, t))).collect();
    let t0 = Instant::now();
    std::thread::sleep(std::time::Duration::from_secs(secs));
    let dt = t0.elapsed().as_secs_f64();
    let after = switches(pid);
    let mut rows = Vec::new();
    for (tid, (v1, n1)) in &after {
        let (v0, n0) = before.get(tid).copied().unwrap_or((0, 0));
        let c0 = cpu0.get(tid).copied().unwrap_or(0);
        let name = names.get(tid).cloned().unwrap_or_else(|| "?".into());
        rows.push(format!(
            "{{\"tid\":{tid},\"name\":{},\"voluntary\":{},\"involuntary\":{},\"cpu_ticks\":{}}}",
            json_str(&name),
            v1 - v0,
            n1 - n0,
            cpu_ticks(pid, *tid).saturating_sub(c0)
        ));
    }
    emit(&format!("{{\"kind\":\"idle\",\"label\":{},\"pid\":{pid},\"seconds\":{dt:.3},\"threads\":[{}]}}", json_str(label), rows.join(",")));
}

/// Peak and current resident memory of a process, in kB.
pub fn memory(pid: &str, label: &str) {
    let p = format!("/proc/{pid}/status");
    emit(&format!(
        "{{\"kind\":\"memory\",\"label\":{},\"pid\":{pid},\"hwm_kb\":{},\"rss_kb\":{},\"threads\":{}}}",
        json_str(label),
        status_field(&p, "VmHWM").unwrap_or(0),
        status_field(&p, "VmRSS").unwrap_or(0),
        status_field(&p, "Threads").unwrap_or(0)
    ));
}

pub fn thread_report(pid: &str, label: &str) {
    let t = threads(pid);
    let names: Vec<String> = t.iter().map(|(_, n)| json_str(n)).collect();
    emit(&format!("{{\"kind\":\"threads\",\"label\":{},\"count\":{},\"names\":[{}]}}", json_str(label), t.len(), names.join(",")));
}

// --- Output. --------------------------------------------------------------------------------

pub fn emit(line: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// The `msg` of an event's JSON text, for labelling (a substring scan: the harness's own files).
pub fn msg_of(event: &str) -> String {
    event
        .split_once("\"msg\"")
        .and_then(|(_, r)| r.split_once('"'))
        .and_then(|(_, r)| r.split_once('"'))
        .map(|(m, _)| m.to_string())
        .unwrap_or_default()
}

/// Appends each frame, one per line, to `--frames-out` when given.
pub struct FrameLog(Option<std::fs::File>);

impl FrameLog {
    pub fn open(path: Option<&str>) -> FrameLog {
        FrameLog(path.map(|p| std::fs::File::create(p).unwrap_or_else(|e| die(&format!("cannot write {p}: {e}")))))
    }

    pub fn write(&mut self, frame: &str) {
        use std::io::Write;
        if let Some(f) = self.0.as_mut() {
            let _ = writeln!(f, "{frame}");
        }
    }
}
