//! `child-bench`: the same measurements as `embed-bench`, over the path `helix::embed` replaces —
//! a `helix run` child process serving the app on a localhost port, and this process reading its
//! frames over SSE, as rust-mobile's shell did. Times are taken here, at the client.

#![forbid(unsafe_code)]

#[path = "common.rs"]
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use common::*;

const USAGE: &str = "\
child-bench <app.helix> --helix PATH [options]   run an app as `helix run` and measure it over SSE

  --helix PATH            the helix executable (required)
  --port P                the port to ask for (default 18080)
  --repeat N              start the child N times (default 1)
  --events FILE           after the first frame, POST each event in FILE and wait for its frame
  --cycles K              send FILE's events K times over (default 1)
  --settle-ms MS          sleep MS before each event
  --frame-timeout-ms MS   how long an event may take to produce a frame (default 5000)
  --ticks SECS            after the events, take the frames the app's own timers send for SECS
  --idle SECS             then report the child's threads' wake-ups over SECS
  --frames-out FILE       write every frame, one per line
";

fn main() {
    let args = Args::parse(USAGE);
    let helix = args.get("helix").unwrap_or_else(|| die("--helix PATH is required")).to_string();
    let port = args.num("port", 18080);
    let events = read_events(args.get("events"));
    let repeat = args.num("repeat", 1);
    let cycles = args.num("cycles", 1);
    let settle = args.num("settle-ms", 0);
    let timeout = Duration::from_millis(args.num("frame-timeout-ms", 5000));
    let mut log = FrameLog::open(args.get("frames-out"));
    let me = std::process::id().to_string();

    for rep in 0..repeat {
        let t0 = Instant::now();
        let mut child = Command::new(&helix)
            .args(["run", &args.app, "--port", &port.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| die(&format!("cannot start {helix}: {e}")));
        let pid = child.id().to_string();
        // The app prints its link on stderr: `<title> on http://127.0.0.1:PORT/?token=T`.
        let stderr = child.stderr.take().unwrap_or_else(|| die("no stderr"));
        let (link_tx, link_rx) = channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if line.contains(" on http://127.0.0.1:") {
                    let _ = link_tx.send(line);
                } else {
                    eprintln!("child: {line}");
                }
            }
        });
        let line = link_rx.recv_timeout(Duration::from_secs(600)).unwrap_or_else(|_| die("the child printed no link"));
        let link_ms = ms(t0);
        let url = &line[line.find("http://").unwrap_or(0)..];
        let hostport = url.trim_start_matches("http://").split('/').next().unwrap_or("").to_string();
        let token = url.split("token=").nth(1).unwrap_or("").trim().to_string();

        // The session: the token for a cookie, as a browser follows the link.
        let mut s = TcpStream::connect(&hostport).unwrap_or_else(|e| die(&format!("connect {hostport}: {e}")));
        let _ = s.set_nodelay(true);
        write!(s, "GET /?token={token} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\n\r\n").unwrap_or_else(|e| die(&e.to_string()));
        let head = read_head(&mut BufReader::new(&mut s));
        let cookie = head
            .lines()
            .find_map(|l| l.strip_prefix("Set-Cookie: ").or_else(|| l.strip_prefix("set-cookie: ")))
            .and_then(|c| c.split(';').next())
            .unwrap_or_else(|| die(&format!("no session cookie in {head:?}")))
            .to_string();
        drop(s);

        // The subscription, read on a thread of its own as a shell's reader thread does.
        let mut sse = TcpStream::connect(&hostport).unwrap_or_else(|e| die(&e.to_string()));
        let _ = sse.set_nodelay(true);
        write!(sse, "GET /events HTTP/1.1\r\nHost: {hostport}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n").unwrap_or_else(|e| die(&e.to_string()));
        let (tx, rx) = channel::<(String, Instant)>();
        std::thread::spawn(move || {
            let mut r = BufReader::new(sse);
            let _ = read_head(&mut r);
            let mut line = String::new();
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if let Some(data) = line.strip_prefix("data: ") {
                    let at = Instant::now();
                    if tx.send((data.trim_end_matches(['\r', '\n']).to_string(), at)).is_err() {
                        break;
                    }
                }
            }
        });
        let (first, at) = rx.recv_timeout(Duration::from_secs(600)).unwrap_or_else(|_| die("no first frame"));
        let first_ms = at.duration_since(t0).as_secs_f64() * 1000.0;
        emit(&format!(
            "{{\"kind\":\"start\",\"rep\":{rep},\"link_ms\":{link_ms:.4},\"first_frame_ms\":{first_ms:.4},\"bytes\":{}}}",
            first.len()
        ));
        log.write(&first);
        if rep == 0 {
            std::thread::sleep(Duration::from_millis(50));
            thread_report(&pid, "child-after-first-frame");
            memory(&pid, "child-after-first-frame");
            memory(&me, "client-after-first-frame");
        }

        // Events on one keep-alive connection, as a page's `fetch` sends them.
        let mut post = TcpStream::connect(&hostport).unwrap_or_else(|e| die(&e.to_string()));
        let _ = post.set_nodelay(true);
        let mut sent = 0u64;
        for cycle in 0..cycles {
            for ev in &events {
                if settle > 0 {
                    std::thread::sleep(Duration::from_millis(settle));
                }
                let req = format!(
                    "POST /event HTTP/1.1\r\nHost: {hostport}\r\nCookie: {cookie}\r\nOrigin: http://{hostport}\r\nContent-Type: application/json\r\nConnection: keep-alive\r\nContent-Length: {}\r\n\r\n{ev}",
                    ev.len()
                );
                let t = Instant::now();
                if post.write_all(req.as_bytes()).is_err() {
                    // The server closed the connection: open another, as a browser would.
                    post = TcpStream::connect(&hostport).unwrap_or_else(|e| die(&e.to_string()));
                    let _ = post.set_nodelay(true);
                    post.write_all(req.as_bytes()).unwrap_or_else(|e| die(&e.to_string()));
                }
                let head = read_head(&mut BufReader::new(&mut post));
                if !head.starts_with("HTTP/1.1 204") {
                    die(&format!("the event was refused: {head:?}"));
                }
                if head.to_ascii_lowercase().contains("connection: close") {
                    post = TcpStream::connect(&hostport).unwrap_or_else(|e| die(&e.to_string()));
                    let _ = post.set_nodelay(true);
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
                    Err(RecvTimeoutError::Disconnected) => die("the child closed the stream"),
                }
            }
        }
        if rep == 0 && sent > 0 {
            memory(&pid, "child-after-events");
        }

        if let Some(secs) = args.get("ticks").map(|_| args.num("ticks", 0)) {
            let t = Instant::now();
            let (mut n, mut bytes) = (0u64, 0u64);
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
            watch_idle(&pid, secs, "child");
            memory(&pid, "child-after-idle");
            memory(&me, "client-after-idle");
        }

        let _ = child.kill();
        let _ = child.wait();
    }
}

/// An HTTP response's head, through the blank line; its body, if it says it has one, is read
/// and dropped.
fn read_head<R: Read>(r: &mut BufReader<R>) -> String {
    let mut head = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        head.push_str(&line);
    }
    let len = head
        .lines()
        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
        .unwrap_or(0);
    if len > 0 {
        let mut body = vec![0u8; len];
        let _ = r.read_exact(&mut body);
    }
    head
}
