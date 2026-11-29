//! Who started this runtime, and what of its process the library may read (ADR 0069 D3, D4, D5).
//!
//! A process runs Helix in one of two ways, and never both:
//!
//! - **The `helix` command line.** `src/main.rs` calls [`enter`] first, handing over how to read
//!   its own process — its environment, its executable's path, its arguments — as a
//!   [`Process`] of the standard library's own functions. Everything Helix reads of a process
//!   goes through here and answers from that, so the command line behaves exactly as it did
//!   when each module asked `std::env` itself.
//! - **An embedded runtime** (step 4, `helix::embed::App::start`), started through [`start`]: a
//!   host's own process, which Helix has no business reading. Here nothing was handed over, so
//!   every variable reads as unset, there is no executable to find a `helix build` overlay or a
//!   `std/` directory beside, and there are no arguments: the host's environment cannot become
//!   authority (`HELIX_CAP`, `HELIX_ALLOW_*`), code (`HELIX_PATH`, the executable's
//!   neighbourhood) or a place to write a session (`HELIX_RECORD`). That is also what any other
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

/// The cells [`start`] and [`enter`] decide on — the process's own in [`PROCESS`], or a test's.
pub(crate) struct Cells<'a> {
    role: &'a OnceLock<Role>,
    running: &'a AtomicBool,
    authority: &'a OnceLock<Authority>,
}

static ROLE: OnceLock<Role> = OnceLock::new();
/// Whether an embedded app is running now (D3: one at a time).
static RUNNING: AtomicBool = AtomicBool::new(false);

fn process() -> Cells<'static> {
    Cells { role: &ROLE, running: &RUNNING, authority: crate::capability::authority_cell() }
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
/// another app runs, or when a different authority was installed first; the internal entry
/// that step 4's `helix::embed::App::start` calls.
#[cfg_attr(not(test), allow(dead_code))] // step 4 (`helix::embed`) starts an app; until then, the tests do
pub(crate) fn start(authority: Authority) -> Result<Running<'static>, Refused> {
    let hold = start_in(&process(), authority)?;
    // A new run starts with none of the last one's process-wide per-run state.
    crate::tape::new_run();
    crate::module::set_file_lines(Vec::new());
    Ok(hold)
}

pub(crate) fn start_in<'a>(cells: &Cells<'a>, authority: Authority) -> Result<Running<'a>, Refused> {
    if let Role::Cli(_) = cells.role.get_or_init(|| Role::Embedded) {
        return Err(Refused::CommandLine);
    }
    if cells.running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Err(Refused::AppRunning);
    }
    let hold = Running { running: cells.running };
    crate::capability::install_exactly_in(cells.authority, authority).map_err(|_| Refused::OtherAuthority)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::Mode;

    fn none() -> Authority {
        Authority { mode: Mode::Enforce, fs_read: false, fs_write: false, net: false, process: false, db_write: false, env: false }
    }

    fn fake() -> Process {
        Process { var_os: |_| Some("set".into()), current_exe: || Ok(PathBuf::from("/fake/helix")), args: std::env::args }
    }

    /// D3: a second start while one runs is refused with an error; after the first stops, a start
    /// with the same authority runs; one with another authority is refused (D4); none panics.
    #[test]
    fn a_second_start_is_refused_while_one_runs() {
        let (role, running, authority) = (OnceLock::new(), AtomicBool::new(false), OnceLock::new());
        let cells = Cells { role: &role, running: &running, authority: &authority };
        let first = start_in(&cells, none()).expect("the first start runs");
        assert_eq!(start_in(&cells, none()).err(), Some(Refused::AppRunning));
        assert_eq!(start_in(&cells, Authority::unconfined()).err(), Some(Refused::AppRunning));
        drop(first);
        let again = start_in(&cells, none()).expect("a start after the first stopped runs");
        drop(again);
        assert_eq!(start_in(&cells, Authority::unconfined()).err(), Some(Refused::OtherAuthority));
        // A refused start holds nothing.
        assert!(!running.load(Ordering::SeqCst));
        assert_eq!(authority.get(), Some(&none()));
        // An embedded process cannot become the command line.
        assert!(enter_in(&cells, fake()).is_err());
    }

    #[test]
    fn the_command_line_cannot_start_an_embedded_app() {
        let (role, running, authority) = (OnceLock::new(), AtomicBool::new(false), OnceLock::new());
        let cells = Cells { role: &role, running: &running, authority: &authority };
        enter_in(&cells, fake()).expect("the first enter");
        assert!(enter_in(&cells, fake()).is_err(), "a second enter is refused");
        assert_eq!(start_in(&cells, none()).err(), Some(Refused::CommandLine));
        assert!(authority.get().is_none(), "a refused start installs nothing");
        assert!(!running.load(Ordering::SeqCst));
    }

    /// Outside the command line the library reads nothing of its process: no variable (the
    /// environment of this very test process has `PATH` and `HOME`), no executable, no arguments.
    /// The library's own unit tests run in such a process, which is the proof that a host gets it.
    #[test]
    fn a_process_that_is_not_the_command_line_reads_nothing_of_itself() {
        assert!(!is_cli());
        assert!(std::env::var_os("PATH").is_some(), "the test needs a variable that is set");
        assert_eq!(var_os("PATH"), None);
        assert_eq!(var("PATH"), None);
        assert!(current_exe().is_err());
        assert!(args().is_none());
    }

    /// What a host could reach of the command line's process-reading entries finds nothing:
    /// `install_authority_from_env` refuses rather than install (an unconfined default, or the
    /// host's `HELIX_CAP`), there are no import roots from `HELIX_PATH` or beside the executable,
    /// and no executable is read for a `helix build` program or its ceiling.
    #[test]
    fn the_command_lines_entries_read_nothing_outside_it() {
        let refused = crate::cli::install_authority_from_env();
        assert!(refused.as_ref().is_err_and(|e| e.contains("only the `helix` command line")), "{refused:?}");
        assert!(crate::module::search_roots().is_empty(), "{:?}", crate::module::search_roots());
        assert!(crate::cli::run_built_program().is_none());
    }

    /// The real cells: the process's own `start`, run in a child process of this test binary so
    /// the authority it installs and the role it claims are not this test process's.
    #[test]
    fn a_second_start_in_one_process_is_refused() {
        let me = std::env::current_exe().expect("the test binary");
        let out = std::process::Command::new(me)
            .args(["--exact", "launch::tests::starts_in_this_process", "--ignored", "--nocapture", "--test-threads=1"])
            .env("HELIX_LAUNCH_TEST_CHILD", "1")
            .output()
            .expect("run the child");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("STARTS-OK"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    #[ignore = "run by `a_second_start_in_one_process_is_refused` in a process of its own"]
    fn starts_in_this_process() {
        if std::env::var_os("HELIX_LAUNCH_TEST_CHILD").is_none() {
            return;
        }
        crate::module::set_file_lines(vec![(1, "/stale.helix".into())]);
        let first = start(none()).expect("the first start runs");
        assert_eq!(crate::module::file_of_line(1), None, "a start clears the last run's file map");
        assert_eq!(crate::capability::current(), none(), "the host's authority is installed");
        assert_eq!(start(none()).err(), Some(Refused::AppRunning));
        assert_eq!(start(none()).err().map(|r| r.to_string()).as_deref(), Some("an app is already running in this process, and a process runs one at a time"));
        drop(first);
        drop(start(none()).expect("a start after the first stopped runs"));
        assert_eq!(start(Authority::unconfined()).err(), Some(Refused::OtherAuthority));
        assert!(enter(fake()).is_err(), "an embedded process cannot enter the command line");
        assert_eq!(var_os("PATH"), None);
        println!("STARTS-OK");
    }
}
