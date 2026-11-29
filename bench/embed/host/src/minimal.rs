//! docs/embedding.md's minimal host: start an app, print its first frame's size, send one event,
//! stop. What the size experiments (`run.py size`) build: the least a phone shell links.

#![forbid(unsafe_code)]

use std::sync::mpsc;
use std::time::Duration;

use helix::embed::{App, Config, Event, Exit, Program};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: minimal-host <app.helix> [event-json]")?;
    let event = std::env::args().nth(2).unwrap_or_else(|| r#"{"msg":"start","value":null,"mods":""}"#.to_string());
    let text = std::fs::read_to_string(&path)?;
    let (frames, screen) = mpsc::channel::<String>();
    let app = App::start(Config::new(Program::source("app.helix", text), move |frame: &str| {
        let _ = frames.send(frame.to_string());
    }))?;
    let first = screen.recv_timeout(Duration::from_secs(60))?;
    println!("first frame: {} bytes", first.len());
    app.send(Event::from_json(&event)?)?;
    if let Ok(patch) = screen.recv_timeout(Duration::from_secs(10)) {
        println!("patch: {} bytes", patch.len());
    }
    assert_eq!(app.stop(), Exit::Stopped);
    Ok(())
}
