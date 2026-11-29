//! Who started this runtime, and what of its process the library may read (ADR 0069 D3, D4, D5).
//!
//! A process runs Helix in one of two ways, and never both:
//!
//! - **The `helix` command line.** `src/main.rs` calls [`enter`] first, handing over how to read
//!   its own process — its environment, its executable's path, its arguments — as a
//!   [`Process`] of the standard library's own functions. Everything Helix reads of a process
//!   goes through here and answers from that, so the command line behaves exactly as it did
//!   when each module asked `std::env` itself.
//! - **An embedded runtime** (`helix::embed::App::start`, step 4), started through [`start`]: a
//!   host's own process, which Helix has no business reading. Here nothing was handed over, so
//!   every variable reads as unset, there is no executable to find a `helix build` overlay or a
//!   `std/` directory beside, and there are no arguments: the host's environment cannot become
//!   authority (`HELIX_CAP` and the grants beside it, `HELIX_ALLOW_FS` and the rest), code
//!   (`HELIX_PATH`, the executable's neighbourhood) or a place to write a session
//!   (`HELIX_RECORD`). That is also what any other
//!   process that links the library gets, whether it calls [`start`] or not: the safe answer is
//!   the default, and only the executable can choose the other one.
//!
//! The rest of the library reads none of the three except through [`var`], [`var_os`],
//! [`current_exe`] and [`args`]; `scripts/process-state.py` fails the gate on a
//! `std::env` reader anywhere outside `src/main.rs`, this file included.
//!
//! One app per process (D3): [`start`] refuses a second while one runs, refuses in a process
//! that is the command line, and refuses an authority other than the one already installed (D4).
//! Each refusal is an error the host reads, never a panic.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::capability::Authority;

/// How the `helix` executable reads its own process, handed to the library by [`enter`]. Only
/// `src/main.rs` makes one, from the standard library's functions (`std::env::var_os`,
/// `std::env::current_exe`, `std::env::args`); each is called when the library asks, exactly as
/// the library used to call it, so nothing about the command line's behaviour moves.
#[derive(Clone, Copy)]
pub struct Process {
    /// Reads one environment variable.
    pub var_os: fn(&str) -> Option<OsString>,
    /// The path of the running executable.
    pub current_exe: fn() -> std::io::Result<PathBuf>,
    /// The process's arguments, its own name first.
    pub args: fn() -> std::env::Args,
}

/// What this process is, decided once and for good by the first [`enter`] or [`start`].
enum Role {
    Cli(Process),
    Embedded,
}

/// The cells [`start`] and [`enter`] decide on — the process's own (`process()`), or a test's.
pub(crate) struct Cells<'a> {
    role: &'a OnceLock<Role>,
    running: &'a AtomicBool,
    authority: &'a OnceLock<Authority>,
    /// Whether an app has started in this process before.
    ran: &'a AtomicBool,
}

static ROLE: OnceLock<Role> = OnceLock::new();
/// Whether an embedded app is running now (D3: one at a time).
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Whether an embedded app has ever started in this process: a `python` build runs one app in a
/// process's life, since CPython's names are the process's (`python.rs` `GLOBALS`).
static RAN: AtomicBool = AtomicBool::new(false);

fn process() -> Cells<'static> {
    Cells { role: &ROLE, running: &RUNNING, authority: crate::capability::authority_cell(), ran: &RAN }
}

/// Why [`start`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refused {
    /// This process is the `helix` command line, whose environment the library reads.
    CommandLine,
    /// An app is already running in this process.
    AppRunning,
    /// A different authority is already installed in this process, and it is write-once.
    OtherAuthority,
    /// An app already ran in this process, and this build embeds CPython, whose names are the
    /// process's: a second app would see the first's (`--features python`).
    PythonOnce,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refused::CommandLine => {
                "this process is the `helix` command line, and an embedded app cannot start in it: \
                 the command line's environment is read as authority, and an embedded app's never is"
            }
            Refused::AppRunning => "an app is already running in this process, and a process runs one at a time",
            Refused::OtherAuthority => {
                "an app already ran in this process with a different authority, and a process's \
                 authority is installed once: start this app in a new process"
            }
            Refused::PythonOnce => {
                "an app already ran in this process, and this Helix embeds CPython (`--features python`), \
                 whose names belong to the process: a second app would see the first's, so start it in a new process"
            }
        })
    }
}

/// The running app's hold on the process. Dropping it ends the hold, so a next [`start`] may run.
pub(crate) struct Running<'a> {
    running: &'a AtomicBool,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

/// Declare this process the `helix` command line, and how to read it. Called by `src/main.rs`
/// before anything else, once; an error if the process already made either choice.
pub(crate) fn enter(p: Process) -> Result<(), String> {
    enter_in(&process(), p)
}

pub(crate) fn enter_in(cells: &Cells<'_>, p: Process) -> Result<(), String> {
    cells.role.set(Role::Cli(p)).map_err(|_| match cells.role.get() {
        Some(Role::Embedded) => "error: an embedded Helix app runs in this process; it cannot also be the `helix` command line\n".to_string(),
        _ => "error: this process already entered the `helix` command line\n".to_string(),
    })
}

/// Start an embedded app's hold on this process, with `authority` installed before any of its
/// program runs (D4). Refused, with the reason, in a process that is the command line, while
/// another app runs, when a different authority was installed first, or — in a `python` build —
/// when an app ran before; the internal entry `helix::embed::App::start` calls.
pub(crate) fn start(authority: Authority) -> Result<Running<'static>, Refused> {
    let hold = start_in(&process(), authority, cfg!(feature = "python"))?;
    // A new run starts with none of the last one's process-wide per-run state.
    crate::tape::new_run();
    crate::module::set_file_lines(Vec::new());
    Ok(hold)
}

/// `once`: this build runs one app in a process's life (a `python` build).
pub(crate) fn start_in<'a>(cells: &Cells<'a>, authority: Authority, once: bool) -> Result<Running<'a>, Refused> {
    if let Role::Cli(_) = cells.role.get_or_init(|| Role::Embedded) {
        return Err(Refused::CommandLine);
    }
    if cells.running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Err(Refused::AppRunning);
    }
    let hold = Running { running: cells.running };
    if once && cells.ran.load(Ordering::SeqCst) {
        return Err(Refused::PythonOnce);
    }
    crate::capability::install_exactly_in(cells.authority, authority).map_err(|_| Refused::OtherAuthority)?;
    cells.ran.store(true, Ordering::SeqCst);
    Ok(hold)
}

fn cli() -> Option<&'static Process> {
    match ROLE.get() {
        Some(Role::Cli(p)) => Some(p),
        _ => None,
    }
}

/// Whether this process is the `helix` command line.
pub(crate) fn is_cli() -> bool {
    cli().is_some()
}

/// Whether this process is an embedded runtime's (an app was started in it with [`start`]):
/// no listener, no standard input, output to the host, authority only from the host.
pub(crate) fn is_embedded() -> bool {
    matches!(ROLE.get(), Some(Role::Embedded))
}

/// An environment variable of the `helix` command line's process; `None` in any other process.
pub(crate) fn var_os(name: &str) -> Option<OsString> {
    cli().and_then(|p| (p.var_os)(name))
}

/// [`var_os`] as text: `None` when unset or not Unicode, as `std::env::var(name).ok()` was.
pub(crate) fn var(name: &str) -> Option<String> {
    var_os(name).and_then(|v| v.into_string().ok())
}

/// The `helix` executable's path; an error in any other process, whose executable is not Helix.
pub(crate) fn current_exe() -> std::io::Result<PathBuf> {
    match cli() {
        Some(p) => (p.current_exe)(),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "this process is not the `helix` command line, so it has no Helix executable",
        )),
    }
}

/// The `helix` command line's arguments, its own name first; `None` in any other process.
pub(crate) fn args() -> Option<std::env::Args> {
    cli().map(|p| (p.args)())
}

// The tests configure their child process with a variable, and harness variables live in a
// `tests.rs` (see `every_env_var_is_documented_or_declared_internal`).
#[cfg(test)]
mod tests;
