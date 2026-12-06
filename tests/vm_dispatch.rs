//! What may live in the VM's dispatch loop (ADR 0088), checked on the source.
//!
//! The loop in `src/vm.rs` is one function that every VM program runs through, and LLVM
//! allocates its registers as a whole: a line added to any arm can move another op's state from
//! a register to the stack. `bench/perf/run.py ab` measures the result; these checks keep out
//! the shapes that were measured to cost, and make growth a decision a reviewer sees.

const VM: &str = include_str!("../src/vm.rs");

/// The dispatch closure: from its opening line to the `})();` that calls it.
fn dispatch() -> &'static str {
    let open = "let step: Result<(), HelixError> = (|| {";
    let start = VM.find(open).expect("the dispatch closure's opening line");
    let len = VM[start..].find("\n        })();").expect("the dispatch closure's end");
    &VM[start..start + len]
}

/// Lines that are code: not blank, not a comment.
fn code_lines(s: &str) -> impl Iterator<Item = &str> {
    s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("//"))
}

/// The loop's code lines, at most (2,042 before ADR 0088, 1,170 with it; ADR 0074's fuel,
/// `within` and native code's step accounting added 50). Raise it only in the commit whose
/// arm needs it, with the `run.py ab` table showing no number went up; lower it with the
/// commit that moves something out.
const CODE_LINES: usize = 1220;

/// Lines in the loop that build an error's text, at most (31 before ADR 0088). A new raising
/// path calls a `#[cold] #[inline(never)]` helper that returns the `HelixError`.
const ERROR_BUILDERS: usize = 25;

#[test]
fn the_loop_stays_within_its_code_budget() {
    let n = code_lines(dispatch()).count();
    assert!(
        n <= CODE_LINES,
        "the dispatch loop has {n} code lines, over its budget of {CODE_LINES} (ADR 0088). A \
         rare op's body goes in an #[inline(never)] fn that takes `ip` by value; a raising \
         path in a #[cold] one. Then measure with `bench/perf/run.py ab`."
    );
}

#[test]
fn the_loop_builds_no_new_errors() {
    let n = code_lines(dispatch())
        .filter(|l| l.contains("HelixError::new(") || l.contains("format!("))
        .count();
    assert!(
        n <= ERROR_BUILDERS,
        "the dispatch loop builds an error's text on {n} lines, over {ERROR_BUILDERS} (ADR 0088): \
         build it in a #[cold] #[inline(never)] helper that returns the HelixError"
    );
}

#[test]
fn the_instruction_pointer_never_leaves_a_register() {
    // `&mut ip` handed to a function that is not inlined puts `ip` in memory for the whole loop,
    // and every op then loads and stores it: +1.6% to +5.1% on every VM program (ADR 0088). An
    // outlined op takes `ip` by value and returns the next one.
    for l in code_lines(VM) {
        assert!(!l.contains("&mut ip"), "src/vm.rs takes ip's address (ADR 0088): `{l}`");
    }
}

#[test]
fn positions_are_read_where_they_are_needed() {
    // An op's line and column are read through `ln!()` and `cl!()`, where something may raise,
    // never once per op into variables that stay live across every arm (ADR 0088).
    let reads = dispatch().matches("chunk.pos[").count();
    assert_eq!(reads, 2, "the dispatch loop reads `chunk.pos` outside `ln!()` and `cl!()` (ADR 0088)");
}
