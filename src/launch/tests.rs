//! `launch`'s tests: the second-start guard and what a process that is not the command line reads.

use super::*;
use crate::capability::Mode;

fn none() -> Authority {
    Authority { mode: Mode::Enforce, fs_read: false, fs_write: false, net: false, process: false, db_write: false, env: false, devices: 0 }
}

fn fake() -> Process {
    Process { var_os: |_| Some("set".into()), current_exe: || Ok(PathBuf::from("/fake/helix")), args: std::env::args }
}

/// D3: a second start while one runs is refused with an error; after the first stops, a start
/// with the same authority runs; one with another authority is refused (D4); none panics.
#[test]
fn a_second_start_is_refused_while_one_runs() {
    let (role, running, authority, ran) = (OnceLock::new(), AtomicBool::new(false), OnceLock::new(), AtomicBool::new(false));
    let cells = Cells { role: &role, running: &running, authority: &authority, ran: &ran };
    let first = start_in(&cells, none(), false).expect("the first start runs");
    assert_eq!(start_in(&cells, none(), false).err(), Some(Refused::AppRunning));
    assert_eq!(start_in(&cells, Authority::unconfined(), false).err(), Some(Refused::AppRunning));
    drop(first);
    let again = start_in(&cells, none(), false).expect("a start after the first stopped runs");
    drop(again);
    assert_eq!(start_in(&cells, Authority::unconfined(), false).err(), Some(Refused::OtherAuthority));
    // A refused start holds nothing.
    assert!(!running.load(Ordering::SeqCst));
    assert_eq!(authority.get(), Some(&none()));
    // An embedded process cannot become the command line.
    assert!(enter_in(&cells, fake()).is_err());
}

#[test]
fn the_command_line_cannot_start_an_embedded_app() {
    let (role, running, authority, ran) = (OnceLock::new(), AtomicBool::new(false), OnceLock::new(), AtomicBool::new(false));
    let cells = Cells { role: &role, running: &running, authority: &authority, ran: &ran };
    enter_in(&cells, fake()).expect("the first enter");
    assert!(enter_in(&cells, fake()).is_err(), "a second enter is refused");
    assert_eq!(start_in(&cells, none(), false).err(), Some(Refused::CommandLine));
    assert!(authority.get().is_none(), "a refused start installs nothing");
    assert!(!running.load(Ordering::SeqCst));
}

/// A build that embeds CPython (`--features python`, whose `GLOBALS` are the process's) runs one
/// app in a process's life: the first starts, and after it stops a second is refused, with the
/// reason, and holds nothing.
#[test]
fn a_build_with_python_runs_one_app_per_process() {
    let (role, running, authority, ran) = (OnceLock::new(), AtomicBool::new(false), OnceLock::new(), AtomicBool::new(false));
    let cells = Cells { role: &role, running: &running, authority: &authority, ran: &ran };
    drop(start_in(&cells, none(), true).expect("the first app starts"));
    let refused = start_in(&cells, none(), true).err();
    assert_eq!(refused, Some(Refused::PythonOnce));
    assert!(refused.unwrap().to_string().contains("CPython"));
    assert!(!running.load(Ordering::SeqCst), "a refused start holds nothing");
    // Without CPython, the same second start runs.
    drop(start_in(&cells, none(), false).expect("a build without python starts a second app"));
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
    if cfg!(feature = "python") {
        assert_eq!(start(none()).err(), Some(Refused::PythonOnce), "a python build runs one app in a process's life");
    } else {
        drop(start(none()).expect("a start after the first stopped runs"));
        assert_eq!(start(Authority::unconfined()).err(), Some(Refused::OtherAuthority));
    }
    assert!(enter(fake()).is_err(), "an embedded process cannot enter the command line");
    assert_eq!(var_os("PATH"), None);
    println!("STARTS-OK");
}
