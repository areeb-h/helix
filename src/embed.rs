//! Running a Helix app inside a native shell: the embedding API (ADR 0069 D3, D4, D6, D7).
//!
//! A host — rust-mobile's Android shell, an iOS app, any Rust program — links Helix as a library
//! and runs ONE app in its own process, with no child process, no port and no executable memory:
//!
//! ```no_run
//! use helix::embed::{App, Config, Event, Grants, Program};
//!
//! let text = std::fs::read_to_string("stopwatch.helix").unwrap();
//! let app = App::start(Config {
//!     authority: Grants::none(), // the default: nothing is allowed unless granted here
//!     record: None,              // or Some(path): the black box, replayable with `helix replay`
//!     ..Config::new(Program::source("stopwatch.helix", text), |frame: &str| {
//!         // A frame (docs/frames.md), on the runtime's thread: hand it to the renderer's.
//!         let _ = frame;
//!     })
//! })?;
//! app.send(Event::from_json(r#"{"msg":"start","value":null,"mods":""}"#)?)?;
//! let exit = app.stop(); // `Drop` stops it too
//! # let _ = exit;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What crosses, and on which thread
//!
//! The program runs on a thread the runtime starts for it, with the stack the command line
//! gives a program ([`Config::stack_size`]). Helix values never leave it: only strings cross.
//! **Frames** go out through [`Config::on_frame`] and **output** (`print`, `emit`, `write`,
//! `elog`) through [`Config::on_output`], both called on the runtime's thread — marshalling a
//! frame to the platform's UI thread is the host's job, and a callback must not wait for the
//! thread that calls [`App::stop`], which waits for the runtime. **Events** go in through
//! [`App::send`] from any thread. The frames and events are exactly those of the frame
//! protocol (`docs/frames.md`): the first frame is the whole screen, the rest are patches, the
//! same bytes the command line sends a browser over SSE for the same events.
//!
//! `ui.app` takes the host's link by itself (the `host_link()` builtin), as it takes a native
//! window's: it opens **no port**, and needs no network authority to show its own screen.
//!
//! # Authority (D4)
//!
//! An embedded app has exactly what [`Config::authority`] grants, installed before any of its
//! program runs; [`Grants::none()`] is the default, and nothing is ever unconfined. The
//! environment is never read for it: `HELIX_CAP`, `HELIX_ALLOW_FS` and the grants beside it,
//! `HELIX_PATH`, `HELIX_RECORD` and the rest mean nothing in a host's process, nor does its
//! executable or a `std/` directory beside it. A refused builtin fails with the command line's words
//! (`capability denied: `read_text` needs `fs-read` authority, which is not granted`), and the
//! hint names the grant here instead of a variable. The authority is installed once for the
//! process: a later app asking for another is refused ([`StartError::Refused`]), and so is a
//! program whose `[capabilities]` ceiling differs from the one an earlier app installed.
//!
//! In an embedded app `listen` is refused whatever is granted (there is no listener), `read_int`
//! is an error (there is no standard input), and a `url` dependency is not fetched (an app ships
//! with its dependencies: depend on them by `path`).
//!
//! # One app per process
//!
//! [`App::start`] refuses a second app while one runs, and refuses in a process that entered
//! the `helix` command line. **A host must never call `helix::cli::enter`** (or anything in
//! `helix::cli`): that makes the process the command line, whose environment is authority and
//! code, and no embedded app can start in it afterwards.
//!
//! # Errors, never crashes, and `panic = "unwind"`
//!
//! A program that fails to load (a syntax or type error, arguments its `fn main` refuses, a
//! dependency it cannot resolve) is [`App::start`]'s error. One that fails while running ends
//! with [`Exit::Failed`] and the error as the command line prints it. A Rust panic inside the
//! runtime — including in the host's own callbacks, which run on its thread — is caught at the
//! thread's boundary and ends it with [`Exit::Panicked`]; it never unwinds into the host. That
//! catch needs the host's build to unwind: **the host's profile must keep `panic = "unwind"`**
//! (the default). Cargo applies only the root package's profiles, so Helix's own cannot decide
//! it; in a host built with `panic = "abort"` a panic in the runtime ends the host's process.
//!
//! # Lifecycle
//!
//! [`App::stop`] ends the app's loop at its next wait — after the event it is handling, never
//! inside `update` — joins the runtime's thread, and returns its [`Exit`]; dropping the `App`
//! does the same. A program that never waits again (a script, or an `update` that loops
//! forever) is joined when it ends. For an OS that ends a background process (Android's
//! low-memory killer, iOS terminating a suspended app), [`App::model`] reads the app's model as
//! JSON while it runs, and [`Config::restore`] starts the next process's app from it. For a
//! renderer that is recreated while the process and the app go on (Android recreating an
//! activity), [`App::resend`] sends the whole screen again, so the host keeps no copy of it.
//! Pausing needs nothing from Helix: an idle app sleeps in its wait, and a frozen process
//! freezes the runtime's thread with it.
//!
//! # The device (ADR 0075)
//!
//! [`Config::environment`] is the device's environment as the host knows it at start — light or
//! dark, the safe area, reduced motion…: an app that listens (`ui.environment(msg)`) hears it
//! before its first view, so its first frame already follows it. Changes go in as events
//! ([`Event::environment`]). [`Event::lifecycle`] says whether the app is shown
//! ([`Lifecycle::Foreground`]) or not ([`Lifecycle::Background`]); an app that listens
//! (`ui.lifecycle(msg)`) hears it, and one that does not is not woken by it. The runtime pauses
//! nothing by itself: an app stops its own timers from its model.
//!
//! # The black box (D6)
//!
//! [`Config::record`] records the session to a file, in the same format as
//! `HELIX_RECORD=… helix run`, naming the program the same way (its sources' hash and its
//! arguments), so `helix replay app.helix session.jsonl` replays it on any machine, on every
//! engine.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::capability::{Authority, Mode};
use crate::localnet::{Host, Incoming, Reply};

/// The program an app runs.
#[derive(Clone, Debug)]
pub enum Program {
    /// A program handed over as text — what a mobile shell ships. `name` is what its errors call
    /// it (`--> stopwatch.helix:3:5`). It imports the standard library (`import std.ui`) and
    /// nothing else: no file is read as code.
    Source {
        /// The file name its errors and its recorded session show.
        name: String,
        /// Its source.
        text: String,
    },
    /// A program on disk, loaded as `helix run` loads it: its imports, its project's
    /// `helix.toml` (dependencies by `path`, and its `[capabilities]` ceiling) and `helix.lock`.
    File(PathBuf),
}

impl Program {
    /// [`Program::Source`].
    pub fn source(name: impl Into<String>, text: impl Into<String>) -> Program {
        Program::Source { name: name.into(), text: text.into() }
    }
}

/// What an embedded app may do: nothing, unless granted here (ADR 0069 D4). Each grant is one
/// of the command line's categories (`HELIX_ALLOW_FS` and the rest), enforced by the same gate.
///
/// ```
/// # use helix::embed::Grants;
/// let reads_its_files = Grants::none().read_files();
/// let shares = Grants::none().share().clipboard(); // host requests (ADR 0071 D4)
/// # let _ = (reads_its_files, shares);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    read_files: bool,
    write_files: bool,
    network: bool,
    processes: bool,
    write_databases: bool,
    /// The device families its host requests may reach (ADR 0071 D4), one bit per
    /// `capability::FAMILIES` entry.
    devices: u16,
}

impl Grants {
    /// Nothing: no file, no network, no process, no database write. The default.
    pub fn none() -> Grants {
        Grants::default()
    }

    /// Read files (`read_text`, `read_csv`, `file_exists`, …): `HELIX_ALLOW_FS=read`.
    pub fn read_files(self) -> Grants {
        Grants { read_files: true, ..self }
    }

    /// Write files (`write_to`, `mkdir`, `remove_file`, …): `HELIX_ALLOW_FS=write`.
    pub fn write_files(self) -> Grants {
        Grants { write_files: true, ..self }
    }

    /// The network (`http_get` and the rest, and database reads): `HELIX_ALLOW_NET=on`. Not a
    /// listener: an embedded app has none.
    pub fn network(self) -> Grants {
        Grants { network: true, ..self }
    }

    /// Starting processes (`run`): `HELIX_ALLOW_PROCESS=on`. A subprocess has its own
    /// permissions, so this is a boundary exit, not confinement (ADR 0037 D3); iOS starts none.
    pub fn processes(self) -> Grants {
        Grants { processes: true, ..self }
    }

    /// Database sessions that write (`postgres_execute`, …): `HELIX_ALLOW_DB=write`. Needs
    /// [`Grants::network`] as well.
    pub fn write_databases(self) -> Grants {
        Grants { write_databases: true, ..self }
    }

    /// Every device family at once (ADR 0071 D4): what a host whose shell implements the kinds
    /// it wants, and asks the platform itself, may grant an app it trusts.
    pub fn devices(self) -> Grants {
        Grants { devices: crate::capability::ALL_DEVICES, ..self }
    }

    /// Requests of the `camera` family (`camera.take`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn camera(self) -> Grants {
        self.device("camera")
    }

    /// Requests of the `photos` family (`photos.pick`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn photos(self) -> Grants {
        self.device("photos")
    }

    /// Requests of the `location` family (`location.current`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn location(self) -> Grants {
        self.device("location")
    }

    /// Requests of the `notifications` family (`notify.local`, `notify.cancel`, `push.token`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn notifications(self) -> Grants {
        self.device("notifications")
    }

    /// Requests of the `clipboard` family (`clipboard.read`, `clipboard.write`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn clipboard(self) -> Grants {
        self.device("clipboard")
    }

    /// Requests of the `contacts` family (no kind yet), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn contacts(self) -> Grants {
        self.device("contacts")
    }

    /// Requests of the `biometric` family (`biometric.verify`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn biometric(self) -> Grants {
        self.device("biometric")
    }

    /// Requests of the `sign_in` family (`sign_in.browser`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn sign_in(self) -> Grants {
        self.device("sign_in")
    }

    /// Requests of the `share` family (`share`, `open_url`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn share(self) -> Grants {
        self.device("share")
    }

    /// Requests of the `haptics` family (`haptic`), ADR 0071 D4. Without it such a request is answered
    /// `{status: "refused"}` and never reaches [`Config::on_frame`]. The platform's own
    /// permission is still the host's to ask.
    pub fn haptics(self) -> Grants {
        self.device("haptics")
    }

    fn device(self, family: &str) -> Grants {
        Grants { devices: self.devices | crate::capability::family_bit(family).unwrap_or(0), ..self }
    }

    fn authority(&self) -> Authority {
        Authority {
            mode: Mode::Enforce,
            fs_read: self.read_files,
            fs_write: self.write_files,
            net: self.network,
            process: self.processes,
            db_write: self.write_databases,
            env: false,
            devices: self.devices,
        }
    }
}

/// Which of the program's streams a piece of output is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// `print`, `emit`, `write`, and a `--help` the program answers: what the command line
    /// writes to stdout.
    Out,
    /// `elog`, and what the app's loop logs (an `update` that failed, a view that raised): what
    /// the command line writes to stderr.
    Err,
}

/// [`Config::on_frame`]: called with each frame, on the runtime's thread.
pub type OnFrame = Box<dyn FnMut(&str) + Send>;

/// [`Config::on_output`]: called with each piece of the program's output, on the runtime's thread.
pub type OnOutput = Box<dyn FnMut(Stream, &str) + Send>;

/// How to start an app. [`Config::new`] fills in everything but the program and the frame
/// callback; set the rest with struct update syntax (`Config { record, ..Config::new(…) }`).
pub struct Config {
    /// The program.
    pub program: Program,
    /// Its command line, bound to its `fn main` as `helix run app.helix <args>` binds it.
    pub args: Vec<String>,
    /// What it may do (D4). [`Grants::none()`] unless given.
    pub authority: Grants,
    /// Where to record the session (D6), or `None`. The file is created, or truncated.
    pub record: Option<PathBuf>,
    /// A model [`App::model`] returned in an earlier process, to start from instead of the
    /// app's `init`: its fields are taken over `init`'s, and `init` stands if the view cannot
    /// draw it (the reason goes to [`Stream::Err`]).
    pub restore: Option<String>,
    /// The keys of the host requests (`requests.add` in docs/frames.md) the host sent
    /// to an earlier process of this app and has not answered yet (ADR 0071 D3): Android ended
    /// the process while the camera was open, and the photo is delivered to the next one. Each
    /// is in flight from the start and is NOT sent again; its result, sent with
    /// [`Event::result`], reaches the app as the ordinary event. A key the restored model no
    /// longer asks for is cancelled on the first frame (`requests.cancel`), and logged.
    pub requests_in_flight: Vec<String>,
    /// The device's environment as the host knows it at start (ADR 0075), or `None`: the app's
    /// `update` hears it (`ui.environment(msg)`) before the first view, so the first frame is
    /// already in the device's theme, inside its safe area. Later changes are events
    /// ([`Event::environment`]); one that repeats this changes nothing.
    pub environment: Option<Environment>,
    /// Called with each frame (one JSON object, docs/frames.md), in order, on the runtime's
    /// thread.
    pub on_frame: OnFrame,
    /// Called with the program's output on the runtime's thread, in pieces exactly as the
    /// command line would write them (`print("a")` is `"a\n"`, `write("a")` is `"a"`), so
    /// concatenating one stream's pieces gives what the command line prints. Discarded unless
    /// given: an embedded app never writes to the host process's own stdout or stderr.
    pub on_output: OnOutput,
    /// The runtime thread's stack, in bytes: by default what the command line gives a program
    /// (128 MiB in an optimised build, 1 GiB in a debug one), which its `HELIX_STACK_MB` sets
    /// there. Reserved, not committed, on the platforms Helix runs on.
    pub stack_size: usize,
}

impl Config {
    /// A configuration for `program` that sends frames to `on_frame`, grants nothing, records
    /// nothing, restores nothing, discards output, and has the command line's default stack.
    pub fn new(program: Program, on_frame: impl FnMut(&str) + Send + 'static) -> Config {
        Config {
            program,
            args: Vec::new(),
            authority: Grants::none(),
            record: None,
            restore: None,
            requests_in_flight: Vec::new(),
            environment: None,
            on_frame: Box::new(on_frame),
            on_output: Box::new(|_, _| {}),
            stack_size: crate::serve::eval_stack_size(),
        }
    }
}

/// The device's environment (docs/frames.md, "Events (up)"; ADR 0075): what `ui.environment(msg)`
/// gives an app, as the JSON object a renderer reports — `{"theme": "dark", "safe_area": {"top":
/// 47, "right": 0, "bottom": 34, "left": 0}, "corner_radius": 55, "reduced_motion": false,
/// "reduced_transparency": false, "contrast": "no-preference", "pointer": "coarse", "width": 393,
/// "height": 852}`, whole or in part, lengths in density-independent pixels (CSS px). The app
/// keeps exactly these fields, each of its kind: a field it does not know is dropped and one of
/// the wrong kind is `missing`, never an error. For [`Config::environment`] and
/// [`Event::environment`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Environment {
    json: String,
}

impl Environment {
    /// The environment as this JSON object. An error unless it is one.
    pub fn from_json(text: &str) -> Result<Environment, EventError> {
        match serde_json::from_str::<serde_json::Value>(text) {
            Ok(serde_json::Value::Object(_)) => Ok(Environment { json: text.to_string() }),
            Ok(_) => Err(EventError("an environment is a JSON object, `{\"theme\": \"dark\", …}`".to_string())),
            Err(e) => Err(EventError(format!("an environment is a JSON object, and this is not JSON: {e}"))),
        }
    }

    /// Its JSON text, as it was given.
    pub fn as_json(&self) -> &str {
        &self.json
    }
}

/// Whether the app is shown (ADR 0075), for [`Event::lifecycle`]: what `ui.lifecycle(msg)` gives
/// an app as `"foreground"` or `"background"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    /// On the screen, focused or not: Android between `onStart` and `onStop`, iOS's scene
    /// active or inactive.
    Foreground,
    /// Not on the screen at all: Android after `onStop`, iOS's scene in the background. Keep the
    /// model then ([`App::model`]): the OS may end the process without a word.
    Background,
}

/// One event for the app, as a renderer posts it (docs/frames.md, "Events (up)"): a JSON
/// object, `{"msg": …, "value": …, "mods": …}` and whatever else the renderer sends with it
/// (`seq`, `drag`, …), an environment report, `{"environment": {…}}`, or a lifecycle report,
/// `{"environment": {"lifecycle": "background"}}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    json: String,
}

impl Event {
    /// The event a renderer would post as this JSON text. An error unless it is a JSON object,
    /// which is all the app's loop requires of a body (`update` reads the rest).
    pub fn from_json(text: &str) -> Result<Event, EventError> {
        match serde_json::from_str::<serde_json::Value>(text) {
            Ok(serde_json::Value::Object(_)) => Ok(Event { json: text.to_string() }),
            Ok(_) => Err(EventError("an event is a JSON object, `{\"msg\": …, \"value\": …}`".to_string())),
            Err(e) => Err(EventError(format!("an event is a JSON object, and this is not JSON: {e}"))),
        }
    }

    /// The host's answer to one of its app's requests (ADR 0071 D2, docs/frames.md
    /// "Requests"): `key` is the request's (`requests.add[].key`), and `result` the answer as
    /// JSON, a record whose `status` is `ok`, `cancelled`, `denied`, `blocked`, `unsupported`
    /// or `error` — `{"status":"ok","value":{"path":"…"}}`. The app's `update` gets it as
    /// `{msg, value: <result>, key}`. An error unless `result` is a JSON object.
    pub fn result(key: &str, result: &str) -> Result<Event, EventError> {
        match serde_json::from_str::<serde_json::Value>(result) {
            Ok(r @ serde_json::Value::Object(_)) => Ok(Event { json: serde_json::json!({"request": key, "result": r}).to_string() }),
            Ok(_) => Err(EventError("a request's result is a JSON object, `{\"status\": …}`".to_string())),
            Err(e) => Err(EventError(format!("a request's result is a JSON object, and this is not JSON: {e}"))),
        }
    }

    /// A change of the device's environment (ADR 0075): the event body `{"environment": …}`.
    /// An app that listens (`ui.environment(msg)`) hears it when it differs from the last it
    /// heard; one that does not keeps it for when it starts to.
    pub fn environment(environment: &Environment) -> Event {
        Event { json: format!(r#"{{"environment":{}}}"#, environment.json) }
    }

    /// The app went to the foreground or the background (ADR 0075): the event body
    /// `{"environment": {"lifecycle": "foreground"}}` (or `"background"`), a report like the
    /// environment's, which leaves the environment as it was. An app that listens
    /// (`ui.lifecycle(msg)`) hears it when it changes; for one that does not, nothing runs and no
    /// frame is sent. Send `Foreground` when the app's screen shows (Android's `onStart`, also
    /// after a restored start) and `Background` when it does not (`onStop`), before
    /// [`App::model`]: events are handled in order, so the model kept is the one that heard it.
    pub fn lifecycle(state: Lifecycle) -> Event {
        let word = match state {
            Lifecycle::Foreground => "foreground",
            Lifecycle::Background => "background",
        };
        Event { json: format!(r#"{{"environment":{{"lifecycle":"{word}"}}}}"#) }
    }

    /// The event's JSON text, as it was given.
    pub fn as_json(&self) -> &str {
        &self.json
    }
}

/// Why [`Event::from_json`] refused a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventError(String);

impl std::fmt::Display for EventError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EventError {}

/// Why [`App::start`] did not start an app. Each carries the text to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// Refused before anything ran: an app already runs in this process, this process is the
    /// `helix` command line, the authority or the program's ceiling differs from the one an
    /// earlier app installed, or this build embeds CPython and an app already ran.
    Refused(String),
    /// The program did not load: the error as the command line prints it (a syntax or type
    /// error with its caret, arguments its `fn main` refuses, a dependency it cannot resolve).
    Program(String),
    /// The runtime panicked while loading the program (a bug in Helix): the panic's message.
    Panicked(String),
    /// The runtime's thread could not be started (its stack could not be reserved).
    Thread(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Refused(m) | StartError::Program(m) => f.write_str(m.trim_end()),
            StartError::Panicked(m) => write!(f, "the Helix runtime panicked while loading the program: {m}"),
            StartError::Thread(m) => write!(f, "could not start the Helix runtime's thread: {m}"),
        }
    }
}

impl std::error::Error for StartError {}

/// How an app ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    /// [`App::stop`] (or dropping the `App`) ended its loop.
    Stopped,
    /// The program ran to its end by itself (a program that is not an app, or one that
    /// answered `--help`).
    Finished,
    /// The program failed: the error as the command line prints it, caret and help included.
    Failed(String),
    /// A Rust panic in the runtime's thread — a bug in Helix, or in one of the host's own
    /// callbacks — caught at the thread's boundary: its message.
    Panicked(String),
}

/// [`App::send`] or [`App::resend`] after the app ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the app has ended")
    }
}

impl std::error::Error for Stopped {}

/// Why [`App::model`] has no model to give.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelError {
    /// The app has ended, or ended before it answered.
    Stopped,
    /// No answer within the time given: the app is still starting (its `main` has not reached
    /// `ui.app`), busy in an `update`, or not an app at all.
    Timeout,
    /// The model holds something JSON cannot carry (a function, a connection): why.
    NotJson(String),
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelError::Stopped => f.write_str("the app has ended"),
            ModelError::Timeout => f.write_str("the app did not answer in time"),
            ModelError::NotJson(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ModelError {}

/// A running app: one per process. Dropping it stops it, as [`App::stop`] does.
pub struct App {
    tx: Option<Sender<Incoming>>,
    thread: Option<JoinHandle<Exit>>,
    stopping: Arc<AtomicBool>,
    hold: Option<crate::launch::Running<'static>>,
}

impl App {
    /// Start `config`'s program on a thread of its own, with its authority installed first.
    /// Returns once the program is loaded and about to run; its first frame follows when it
    /// reaches `ui.app`. Refused, with the reason, while another app runs in this process.
    pub fn start(config: Config) -> Result<App, StartError> {
        let Config { program, args, authority, record, restore, requests_in_flight, environment, on_frame, on_output, stack_size } = config;
        let hold = crate::launch::start(authority.authority()).map_err(|r| StartError::Refused(r.to_string()))?;
        let (tx, rx) = channel::<Incoming>();
        // The renderer's subscription is the first request: its first frame is the whole screen.
        let subscribe = Incoming::Request { method: "GET".into(), path: "/events".into(), query: String::new(), body: String::new(), reply: None };
        // The receiver is alive (it is here), so this cannot fail.
        let _ = tx.send(subscribe);
        let (ready_tx, ready_rx) = sync_channel::<Result<(), StartError>>(1);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_flag = stopping.clone();
        let environment = environment.map(|e| e.json);
        let runtime = Runtime { program, args, record, restore, requests_in_flight, environment, on_frame, on_output, rx, ready: ready_tx, stopping: stop_flag };
        let thread = std::thread::Builder::new()
            .name("helix-app".into())
            .stack_size(stack_size)
            .spawn(move || runtime.run())
            .map_err(|e| StartError::Thread(e.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(App { tx: Some(tx), thread: Some(thread), stopping, hold: Some(hold) }),
            Ok(Err(why)) => {
                let _ = thread.join();
                drop(hold);
                Err(why)
            }
            // The thread ended without saying: it panicked before the program ran.
            Err(_) => {
                let exit = thread.join().unwrap_or_else(|p| Exit::Panicked(panic_text(&*p)));
                drop(hold);
                Err(match exit {
                    Exit::Panicked(m) => StartError::Panicked(m),
                    Exit::Failed(m) => StartError::Program(m),
                    Exit::Stopped | Exit::Finished => StartError::Program("the program ended before it ran".into()),
                })
            }
        }
    }

    /// Send one event. It is handled in order, after those sent before it; the frame it causes,
    /// if the screen changes, goes to [`Config::on_frame`]. An error once the app has ended.
    pub fn send(&self, event: Event) -> Result<(), Stopped> {
        let tx = self.tx.as_ref().ok_or(Stopped)?;
        tx.send(Incoming::Request { method: "POST".into(), path: "/event".into(), query: String::new(), body: event.json, reply: None })
            .map_err(|_| Stopped)
    }

    /// Ask for the whole screen again: the app's loop sends, through [`Config::on_frame`], the
    /// frame a new subscriber's first frame is — one `replace` of `[]` with the current view,
    /// the stylesheets with their hashes, the title and the client — so a renderer that has
    /// lost its tree (Android recreated the activity: a rotation, a theme change, a return after
    /// the system reclaimed the views) builds the screen from it with nothing kept.
    ///
    /// It is handled in order, after every event sent before it, so the screen it sends shows
    /// them; the frames those events caused come before it, and in the round that takes it the
    /// loop sends this frame instead of a patch, so no frame and no acknowledgement is lost or
    /// sent twice. It changes nothing in the app: not the model, not a recorded session. A
    /// renderer that is starting over drops the frames that arrive before it — the patches of
    /// the screen it lost — and starts from the first frame that carries `client`, which only a
    /// whole screen carries. An error once the app has ended; [`App::stop`] takes the `App`, so
    /// there is no resend after it:
    ///
    /// ```compile_fail
    /// # use helix::embed::{App, Config, Program};
    /// let app = App::start(Config::new(Program::source("a.helix", "x = 1\n"), |_: &str| {})).unwrap();
    /// let _ = app.stop();
    /// let _ = app.resend();
    /// ```
    pub fn resend(&self) -> Result<(), Stopped> {
        let tx = self.tx.as_ref().ok_or(Stopped)?;
        tx.send(Incoming::Request { method: "GET".into(), path: "/__host/screen".into(), query: String::new(), body: String::new(), reply: None })
            .map_err(|_| Stopped)
    }

    /// The app's model now, as JSON — what [`Config::restore`] takes in the next process, when
    /// the OS ends this one (call it where Android calls `onSaveInstanceState` or iOS
    /// `applicationDidEnterBackground`). It is answered on the app's loop, between events, so
    /// this waits up to `timeout` for the event in hand to finish.
    pub fn model(&self, timeout: Duration) -> Result<String, ModelError> {
        let tx = self.tx.as_ref().ok_or(ModelError::Stopped)?;
        let (back, answer) = channel::<Reply>();
        let ask = Incoming::Request {
            method: "GET".into(),
            path: "/__host/model".into(),
            query: String::new(),
            body: String::new(),
            reply: Some(Box::new(move |r| {
                let _ = back.send(r);
            })),
        };
        tx.send(ask).map_err(|_| ModelError::Stopped)?;
        match answer.recv_timeout(timeout) {
            Ok(r) if r.status == 200 => String::from_utf8(r.body).map_err(|e| ModelError::NotJson(e.to_string())),
            Ok(r) => Err(ModelError::NotJson(String::from_utf8_lossy(&r.body).into_owned())),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(ModelError::Timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(ModelError::Stopped),
        }
    }

    /// Whether the program is still running (it may have ended by itself: [`App::stop`] then
    /// returns how).
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Stop the app: its loop ends at its next wait, the runtime's thread is joined, and this is
    /// how it ended — [`Exit::Stopped`], or how it had already ended by itself. No frame and no
    /// output arrive after this returns.
    pub fn stop(mut self) -> Exit {
        self.end()
    }

    fn end(&mut self) -> Exit {
        self.stopping.store(true, Ordering::SeqCst);
        // Letting go of the link is the stop: the loop's next wait sees it (`localnet`).
        drop(self.tx.take());
        let exit = match self.thread.take() {
            Some(t) => t.join().unwrap_or_else(|p| Exit::Panicked(panic_text(&*p))),
            None => Exit::Stopped,
        };
        // The process is free for another app only once this one's thread is gone.
        drop(self.hold.take());
        exit
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _ = self.end();
        }
    }
}

/// Everything the runtime's thread owns.
struct Runtime {
    program: Program,
    args: Vec<String>,
    record: Option<PathBuf>,
    restore: Option<String>,
    requests_in_flight: Vec<String>,
    environment: Option<String>,
    on_frame: OnFrame,
    on_output: OnOutput,
    rx: Receiver<Incoming>,
    ready: SyncSender<Result<(), StartError>>,
    stopping: Arc<AtomicBool>,
}

impl Runtime {
    /// The thread's body: the program, with any panic caught here, at the boundary, so none
    /// unwinds into the host (ADR 0024).
    fn run(self) -> Exit {
        // Unwinding drops the closure's `ready`, so a `start` still waiting learns of it.
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || self.run_program())) {
            Ok(exit) => exit,
            Err(payload) => Exit::Panicked(panic_text(&*payload)),
        }
    }

    fn run_program(self) -> Exit {
        let Runtime { program, args, record, restore, requests_in_flight, environment, mut on_frame, mut on_output, rx, ready, stopping } = self;
        // This thread's own state, set before any of the program runs: where its output goes,
        // its link to the host, and its session.
        crate::interp::set_sink(Some(Box::new(move |to, text| {
            on_output(
                match to {
                    crate::interp::To::Out => Stream::Out,
                    crate::interp::To::Err => Stream::Err,
                },
                text,
            )
        })));
        let frames = std::cell::RefCell::new(move |f: &str| on_frame(f));
        crate::localnet::offer(Some(Host {
            rx,
            push: Box::new(move |f| {
                (frames.borrow_mut())(f);
                true
            }),
            restore,
            in_flight: requests_in_flight,
            environment,
        }));
        crate::tape::record_to(record.map(PathBuf::into_os_string));
        let ran = match program {
            Program::Source { name, text } => crate::run::run_entry(crate::run::Entry::Source(name, text), &args, "app", &mut said(&ready)),
            Program::File(path) => crate::run::run_entry(crate::run::Entry::File(&path), &args, "app", &mut said(&ready)),
        };
        // The run is over: what is left of the host's on this thread goes now, so a link the
        // program never took is closed (a later `send` is an error) and the callbacks are dropped
        // before `stop` returns, not whenever the thread's locals are.
        crate::localnet::offer(None);
        crate::interp::set_sink(None);
        crate::tape::record_to(None);
        Self::finish(ran, &ready, &stopping)
    }

    /// How the run ended, and — when it ended before running — `start`'s answer.
    fn finish(ran: Result<(), String>, ready: &SyncSender<Result<(), StartError>>, stopping: &AtomicBool) -> Exit {
        // The pipeline did not reach the engine: a load error, a ceiling refused, or `--help`
        // answered. `start` is still waiting for this (once it has its answer, nothing reads the
        // channel again, and a send to it fails quietly).
        let _ = ready.try_send(match &ran {
            Ok(()) => Ok(()),
            Err(e) if e == crate::capability::CEILING_DIFFERS => Err(StartError::Refused(e.clone())),
            Err(e) => Err(StartError::Program(e.clone())),
        });
        match ran {
            Ok(()) => Exit::Finished,
            Err(e) if stopping.load(Ordering::SeqCst) && e.starts_with(&format!("error: {}\n", crate::localnet::HOST_STOPPED)) => Exit::Stopped,
            Err(e) => Exit::Failed(e),
        }
    }
}

/// The pipeline's `ready`: tell `start` the program is about to run.
fn said(ready: &SyncSender<Result<(), StartError>>) -> impl FnMut() + '_ {
    move || {
        let _ = ready.try_send(Ok(()));
    }
}

/// A panic's message, as `std`'s hook prints it.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no message".to_string())
}
