//! The measuring host's body, shared by `embed-bench` (mimalloc, as the `helix` executable
//! allocates) and `embed-bench-sysalloc` (the system allocator, which DHAT can see).

use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::common::*;
use helix::embed::{App, Config, Event, Exit, Program};

const USAGE: &str = "\
embed-bench <app.helix> [options]   run an app through helix::embed and measure it

  --repeat N              start (and stop) the app N times in this process (default 1)
  --events FILE           after the first frame, send each event in FILE (one JSON object a
                          line) and wait for its frame
  --cycles K              send FILE's events K times over (default 1)
  --settle-ms MS          sleep MS before each event, so the loop is back in its wait
  --frame-timeout-ms MS   how long an event may take to produce a frame (default 5000)
  --ticks SECS            after the events, take the frames the app's own timers send for SECS
  --idle SECS             then sit idle for SECS and report each thread's wake-ups
  --frames-out FILE       write every frame, one per line
  --exit-at-first-frame   exit the process inside the first on_frame of the last start (for
                          callgrind and DHAT; with --repeat 2, the second start in a process)
";

// Where the performance gate's callgrind cuts its dumps (bench/perf/run.py): a start, a frame
// handed to the host, an event sent. The host's own functions, never inlined, so they exist in a
// build laid out as the release profile lays it out (fat LTO, one codegen unit), where the
// library's own `App::start` or `on_frame` closure may be inlined into their callers. Each
// counts into a static of its own, so no two can be folded into one address (`run.py` checks).
static MARKS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
#[inline(never)]
pub fn mark_start() {
    MARKS[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
#[inline(never)]
pub fn mark_frame() {
    MARKS[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
#[inline(never)]
pub fn mark_send() {
    MARKS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

// Each marker is reached through a function with a stack frame of its own. callgrind cuts only
// when a function is entered with no call of it still open (`--dump-before` fires at depth 1).
// On arm64 it sometimes leaves a leaf marker open when the marker returns to a caller at the
// same stack pointer, and in a loop that never returns every later cut is then lost: measured,
// 1 of 16 sends, and reproduced in a small program, where it came and went with how the loop
// was laid out. When `at_*` returns, the stack pointer rises above the marker's, and callgrind
// closes every call below it, so the marker is closed whatever it made of the marker's return.
#[inline(never)]
fn at_start() {
    mark_start();
    std::hint::black_box(1u8);
}
#[inline(never)]
fn at_frame() {
    mark_frame();
    std::hint::black_box(2u8);
}
#[inline(never)]
fn at_send() {
    mark_send();
    std::hint::black_box(3u8);
}

pub fn run() {
    let args = Args::parse(USAGE);
    let t_read = Instant::now();
    let text = std::fs::read_to_string(&args.app).unwrap_or_else(|e| die(&format!("cannot read {}: {e}", args.app)));
    let read_ms = ms(t_read);
    let name = std::path::Path::new(&args.app).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "app.helix".into());
    let events = read_events(args.get("events"));
    let repeat = args.num("repeat", 1);
    let cycles = args.num("cycles", 1);
    let settle = args.num("settle-ms", 0);
    let timeout = Duration::from_millis(args.num("frame-timeout-ms", 5000));
    let exit_at_first = args.flag("exit-at-first-frame");
    let pid = std::process::id().to_string();
    let mut log = FrameLog::open(args.get("frames-out"));
    emit(&format!("{{\"kind\":\"read\",\"bytes\":{},\"ms\":{read_ms:.4}}}", text.len()));

    for rep in 0..repeat {
        let (tx, rx) = channel::<(String, Instant)>();
        let mut seen = 0u64;
        let exit_at_first = exit_at_first && rep + 1 == repeat;
        let on_frame = move |frame: &str| {
            at_frame();
            // On the runtime's thread, at the moment the frame is handed over.
            let at = Instant::now();
            if seen == 0 && exit_at_first {
                emit(&format!("{{\"kind\":\"exit-at-first-frame\",\"bytes\":{}}}", frame.len()));
                std::process::exit(0);
            }
            seen += 1;
            let _ = tx.send((frame.to_string(), at));
        };
        let t0 = Instant::now();
        at_start();
        let app = match App::start(Config { ..Config::new(Program::source(name.clone(), text.clone()), on_frame) }) {
            Ok(app) => app,
            Err(e) => die(&format!("the app did not start: {e}")),
        };
        let start_ms = ms(t0);
        let (first, at) = match rx.recv_timeout(Duration::from_secs(600)) {
            Ok(f) => f,
            Err(e) => die(&format!("no first frame: {e:?}")),
        };
        let first_ms = at.duration_since(t0).as_secs_f64() * 1000.0;
        emit(&format!("{{\"kind\":\"start\",\"rep\":{rep},\"start_ms\":{start_ms:.4},\"first_frame_ms\":{first_ms:.4},\"bytes\":{}}}", first.len()));
        log.write(&first);
        if rep == 0 {
            // Give a pool that something started a moment to show its threads.
            std::thread::sleep(Duration::from_millis(50));
            thread_report(&pid, "after-first-frame");
            memory(&pid, "after-first-frame");
        }

        let mut sent = 0u64;
        for cycle in 0..cycles {
            for ev in &events {
                if settle > 0 {
                    std::thread::sleep(Duration::from_millis(settle));
                }
                let event = Event::from_json(ev).unwrap_or_else(|e| die(&format!("bad event {ev}: {e}")));
                let t = Instant::now();
                at_send();
                if app.send(event).is_err() {
                    die("the app ended while events were being sent");
                }
                sent += 1;
                match rx.recv_timeout(timeout) {
                    Ok((f, at)) => {
                        let lat = at.duration_since(t).as_secs_f64() * 1000.0;
                        emit(&format!("{{\"kind\":\"event\",\"rep\":{rep},\"cycle\":{cycle},\"msg\":{},\"latency_ms\":{lat:.4},\"bytes\":{}}}", json_str(&msg_of(ev)), f.len()));
                        log.write(&f);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        emit(&format!("{{\"kind\":\"event\",\"rep\":{rep},\"cycle\":{cycle},\"msg\":{},\"latency_ms\":null,\"bytes\":0}}", json_str(&msg_of(ev))));
                    }
                    Err(RecvTimeoutError::Disconnected) => die("the app ended while events were being sent"),
                }
            }
        }
        if rep == 0 && sent > 0 {
            memory(&pid, "after-events");
        }

        if let Some(secs) = args.get("ticks").map(|_| args.num("ticks", 0)) {
            let t = Instant::now();
            let mut n = 0u64;
            let mut bytes = 0u64;
            let mut last = t;
            let mut gaps = Vec::new();
            while t.elapsed() < Duration::from_secs(secs) {
                if let Ok((f, at)) = rx.recv_timeout(Duration::from_millis(100)) {
                    n += 1;
                    bytes += f.len() as u64;
                    if n > 1 {
                        gaps.push(format!("{:.3}", at.duration_since(last).as_secs_f64() * 1000.0));
                    }
                    last = at;
                    log.write(&f);
                }
            }
            emit(&format!("{{\"kind\":\"ticks\",\"rep\":{rep},\"seconds\":{secs},\"frames\":{n},\"bytes\":{bytes},\"gaps_ms\":[{}]}}", gaps.join(",")));
        }

        if let Some(secs) = args.get("idle").map(|_| args.num("idle", 0)) {
            watch_idle(&pid, secs, "embedded");
            memory(&pid, "after-idle");
        }

        let t = Instant::now();
        let exit = app.stop();
        let what = match exit {
            Exit::Stopped => "stopped".to_string(),
            Exit::Finished => "finished".to_string(),
            Exit::Failed(e) => format!("failed: {e}"),
            Exit::Panicked(e) => format!("panicked: {e}"),
        };
        emit(&format!("{{\"kind\":\"stop\",\"rep\":{rep},\"stop_ms\":{:.4},\"exit\":{}}}", ms(t), json_str(&what)));
    }
    memory(&pid, "end");
}
