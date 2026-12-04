//! The capability gate (ADR 0021, phase 1: effect categories + audit mode; phase 1b: the
//! manifest ceiling).
//!
//! Every authority-bearing builtin passes through [`gate`] before it runs, and every
//! authority-bearing METHOD through [`gate_method`]: the write methods (`write_to`,
//! `write_csv`, …), the socket-touching `Conn` verbs and a connection's `execute`, as
//! classified by [`method_effect_of`]. The default mode is `Off` (no checks — byte-identical to
//! pre-capability Helix), and `Audit` only *logs* would-be denials to stderr while still
//! allowing the access, so the real capability footprint of a program / its dependencies /
//! its generated code can be harvested before `Enforce` is ever the default.
//!
//! What exists: coarse on/off grants per category for the whole process, from the
//! environment (`HELIX_CAP`, `HELIX_ALLOW_FS`, `HELIX_ALLOW_NET`, `HELIX_ALLOW_PROCESS`,
//! `HELIX_ALLOW_DB`); and phase 1b's `[capabilities]` table in `helix.toml`, a ceiling that
//! turns enforcement on by being present, that the environment can only narrow, and that
//! `helix build` bakes into the artifact ([`current`], [`declared_ceiling`]).
//! What does not exist yet (ADR 0068 Part 1): `--allow-*` flags, `cap-std`-backed path/host
//! scoping, and per-evaluation attenuation — generated code runs with the process's grant.

use crate::error::HelixError;
use crate::value::Value;
use std::sync::OnceLock;

/// The authority an effectful builtin exercises. The gated set is
/// `FsRead`/`FsWrite`/`Net`/`Process`/`Env`; everything else (math, `print`/`emit` output,
/// `sleep`/`clock_monotonic`, randomness, crypto key generation) is `Pure` and never gated —
/// those are effects but not *authority*.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Effect {
    Pure,
    FsRead,
    FsWrite,
    Net,
    /// Granted to `run` (ADR 0037 D3). Note what this grant CANNOT promise: the child
    /// runs as a separate program with its own permissions, so it is a boundary exit
    /// rather than confinement.
    Process,
    /// A database session that can WRITE — `postgres_execute`, `postgres_open(url, "write")`
    /// and `execute` on such a connection (ADR 0047). Finer than `Net`, which every
    /// PostgreSQL verb spends: this is the authority to change the far end, and it needs
    /// `net` as well, because the database is reached over the network.
    DbWrite,
    #[allow(dead_code)]
    Env,
}

impl Effect {
    /// Whether an access of this effect is subject to the capability gate.
    pub fn gated(self) -> bool {
        !matches!(self, Effect::Pure)
    }

    pub fn label(self) -> &'static str {
        match self {
            Effect::Pure => "pure",
            Effect::FsRead => "fs-read",
            Effect::FsWrite => "fs-write",
            Effect::Net => "net",
            Effect::Process => "process",
            Effect::DbWrite => "db-write",
            Effect::Env => "env",
        }
    }
}

/// The effect category of a builtin by name. Only the authority-bearing builtins are listed;
/// everything else is `Pure` (ungated). This is the finer axis the boolean `pure` flag in
/// the registry cannot express (`print`/`emit`/`sleep`/`aes_keygen` are `pure:false` yet
/// hold no authority).
pub fn effect_of(name: &str) -> Effect {
    match name {
        // `sqlite_query` opens the database READ-ONLY (src/db.rs), so `fs-read` is the
        // truth rather than a convenient label. A writing verb needs `fs-write` and its
        // own entry: the classification and the open mode have to agree, or the audit
        // log says one thing while the process does another.
        "sqlite_query"
        | "read_csv" | "read_parquet" | "read_text" | "read_json" | "read_dir" | "file_exists"
        | "read_fasta" | "read_fastq" | "read_vcf" | "read_bcf" | "read_sam" | "read_bam"
        | "read_gff" | "read_bed" => Effect::FsRead,
        // THE DURABLE-STORAGE SUBSTRATE (ADR 0041). `fsync` and `sync_dir` are classified
        // as WRITES even though they add no bytes: they exist only to complete a write that
        // already happened, and a program granted read-only authority has nothing to make
        // durable. `file_size` and `read_at` observe without changing and are reads.
        "remove_file" | "mkdir" | "rename" | "fsync" | "sync_dir" | "create_new"
        | "write_at" | "truncate" | "remove_dir"
        // A lock is taken to WRITE; a reader has nothing to exclude anyone from.
        | "lock_file" | "try_lock_file" => Effect::FsWrite,
        "file_size" | "file_info" | "read_at" | "read_bytes" | "read_bytes_at" => Effect::FsRead,
        "listen" | "http_get" | "http_post" | "http_request" | "http_stream"
        // A database query is a network verb. It only reads, but Helix has ONE
        // network authority, so `net` is what it costs and what it declares.
        | "postgres_query" | "postgres_open" => Effect::Net,
        // The first `Process` grant. ADR 0021 reserved the category and ADR 0037 D3
        // states its ceiling: a subprocess is a BOUNDARY EXIT, not confinement — it
        // runs with its own permissions, so granting `run` on a shell or on `helix`
        // itself is granting everything. The label is honest about that rather than
        // implying a guarantee the process model cannot keep.
        "run" => Effect::Process,
        "postgres_execute" => Effect::DbWrite,
        _ => Effect::Pure,
    }
}

/// The effect category of a **method** by name. The write methods (`write_to`/`append_to` on
/// String; `write_csv`/`write_tsv`/`write_json`/`write_parquet`/`write_fasta`/`write_fastq` on
/// Array-of-records / DataFrame) are `FsWrite`; the socket-touching `Conn` verbs are `Net`.
/// These names are receiver-exclusive, so keying off the name alone is unambiguous. Pure
/// methods (`map`, `mean`, `request`, `to_html`, …) are ungated.
pub fn method_effect_of(name: &str) -> Effect {
    match name {
        "write_to" | "append_to" | "write_csv" | "write_tsv" | "write_json" | "write_parquet"
        | "write_fasta" | "write_fastq" => Effect::FsWrite,
        // `stream` opens a response on the socket exactly as `sse` does, so it carries
        // the same authority. Missing a name here is not a slow path, it is an UNGATED
        // one — the gate keys on the name alone.
        "accept" | "poll" | "respond" | "sse" | "stream" | "send" => Effect::Net,
        // A write through a connection value spends what `postgres_execute` spends.
        "execute" => Effect::DbWrite,
        _ => Effect::Pure,
    }
}

/// How the gate behaves. `Off` (the default when `HELIX_CAP` is unset) performs no checks.
/// `Audit` computes the deny-by-default decision and LOGS would-be denials to stderr but
/// allows them. `Enforce` denies an ungranted access with a `HelixError`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Off,
    Audit,
    Enforce,
}

/// The process authority: the mode plus the coarse per-category grants (phase 1 is on/off;
/// scoped paths/hosts arrive with cap-std). In `Audit`/`Enforce` an absent grant is denied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authority {
    pub mode: Mode,
    pub fs_read: bool,
    pub fs_write: bool,
    pub net: bool,
    pub process: bool,
    pub db_write: bool,
    pub env: bool,
    /// The device families an app may REQUEST of its host (ADR 0071 D4): one bit per
    /// [`FAMILIES`] entry, in its order. A request of a family not granted here is answered
    /// `refused` by the runtime and never reaches the host.
    pub devices: u16,
}

/// The device families an app may request of its host (ADR 0071 D4), one grant each: what
/// `[capabilities]` names (`camera = "on"`), what its variable (`HELIX_ALLOW_CAMERA=on`) grants on the
/// command line, and what `helix::embed::Grants` grants a host's app. `share` and `haptics`
/// need no platform permission; they are grants so that an app's reach is complete.
pub const FAMILIES: [&str; 10] = ["camera", "photos", "location", "notifications", "clipboard", "contacts", "biometric", "sign_in", "share", "haptics"];

/// The variable that grants each of [`FAMILIES`] on the command line, in its order.
const FAMILY_VARS: [&str; 10] = [
    "HELIX_ALLOW_CAMERA",
    "HELIX_ALLOW_PHOTOS",
    "HELIX_ALLOW_LOCATION",
    "HELIX_ALLOW_NOTIFICATIONS",
    "HELIX_ALLOW_CLIPBOARD",
    "HELIX_ALLOW_CONTACTS",
    "HELIX_ALLOW_BIOMETRIC",
    "HELIX_ALLOW_SIGN_IN",
    "HELIX_ALLOW_SHARE",
    "HELIX_ALLOW_HAPTICS",
];

/// Every family granted.
pub const ALL_DEVICES: u16 = (1 << FAMILIES.len()) - 1;

/// The bit of a family in [`Authority::devices`], or `None` for a name that is not one.
pub fn family_bit(name: &str) -> Option<u16> {
    FAMILIES.iter().position(|f| *f == name).map(|i| 1 << i)
}

impl Authority {
    /// `Off` with everything nominally allowed — the gate is a no-op. This is the default
    /// for an unconfigured process (and for library/test code that drives `call_builtin`
    /// directly without installing an authority).
    pub fn unconfined() -> Self {
        Authority {
            mode: Mode::Off,
            fs_read: true,
            fs_write: true,
            net: true,
            process: true,
            db_write: true,
            env: true,
            devices: ALL_DEVICES,
        }
    }

    /// `Enforce` with nothing granted: what an embedded app has unless its host grants more
    /// (`helix::embed::Grants::none()`, ADR 0069 D4).
    pub fn none() -> Self {
        Authority { mode: Mode::Enforce, fs_read: false, fs_write: false, net: false, process: false, db_write: false, env: false, devices: 0 }
    }

    /// Whether an app may request this device family of its host (ADR 0071 D4): always with
    /// the gate off, and otherwise only when granted. Not a gate of its own: the runtime asks
    /// it and answers a request `refused`; nothing raises.
    pub fn allows_family(&self, family: &str) -> bool {
        self.mode == Mode::Off || family_bit(family).is_some_and(|b| self.devices & b != 0)
    }

    /// The grant a refusal should NAME: the one that is missing. `db-write` needs `net`
    /// as well, so a program that set `HELIX_ALLOW_DB=write` and not the network was told
    /// it lacked `db-write` — the grant it had (field build). Name the absent one.
    fn missing_grant(&self, e: Effect) -> Effect {
        match e {
            Effect::DbWrite if self.db_write && !self.net => Effect::Net,
            other => other,
        }
    }

    fn allows(&self, e: Effect) -> bool {
        match e {
            Effect::Pure => true,
            Effect::FsRead => self.fs_read,
            Effect::FsWrite => self.fs_write,
            Effect::Net => self.net,
            Effect::Process => self.process,
            // A write is also a network access; both grants must hold.
            Effect::DbWrite => self.net && self.db_write,
            Effect::Env => self.env,
        }
    }
}

static AUTHORITY: OnceLock<Authority> = OnceLock::new();

/// The `[capabilities]` ceiling declared by the project's manifest, once the project is
/// known. Separate from [`AUTHORITY`] because the two are learned at different moments: the
/// environment is readable at startup, the manifest only after the entry file is resolved.
///
/// Combining at read time rather than rewriting `AUTHORITY` keeps the install path
/// single-write. An authority that could be replaced mid-run is a thing an attacker would
/// look for, and there is no reason to have one.
///
/// `None` inside is "no ceiling, decided": only an embedded runtime installs it
/// ([`install_ceiling_exactly`]), so a later app in the same process cannot bring one either.
static CEILING: OnceLock<Option<crate::pkg::Capabilities>> = OnceLock::new();

/// Install the declared ceiling (idempotent — first writer wins). Called once the entry
/// file's project is known.
pub fn install_ceiling(c: crate::pkg::Capabilities) {
    let _ = CEILING.set(Some(c));
}

/// Install the ceiling an embedded app's program declares (`None`: it declares none), or find
/// the same one already there (ADR 0069 D4, as [`install_exactly_in`] does for the authority):
/// an error when an earlier app in this process installed a DIFFERENT one, since the cell is
/// write-once and a ceiling only narrows — the second app would run under the first's. Called
/// by the run pipeline of an embedded runtime after its program loads and before any of it runs.
pub(crate) fn install_ceiling_exactly(c: Option<crate::pkg::Capabilities>) -> Result<(), String> {
    match CEILING.set(c) {
        Ok(()) => Ok(()),
        Err(c) if CEILING.get() == Some(&c) => Ok(()),
        Err(_) => Err(CEILING_DIFFERS.to_string()),
    }
}

/// [`install_ceiling_exactly`]'s refusal.
pub(crate) const CEILING_DIFFERS: &str = "error: this program declares another `[capabilities]` ceiling than the app that ran \
     before it in this process, and a process's ceiling is installed once\n\
     help: start this app in a new process (ADR 0069 D4)\n";

/// The ceiling the loaded project declared, if any — for `helix build`, which has to bake
/// it into the artifact. A bundle has no manifest to read at run time, so the declaration
/// travels inside it or it does not travel at all.
pub fn declared_ceiling() -> Option<crate::pkg::Capabilities> {
    CEILING.get().cloned().flatten()
}

/// Install the process authority (idempotent — first writer wins). Call once at startup.
pub fn install(a: Authority) {
    let _ = AUTHORITY.set(a);
}

/// The process's authority cell, for `launch::start`, which installs into it with
/// [`install_exactly_in`].
pub(crate) fn authority_cell() -> &'static OnceLock<Authority> {
    &AUTHORITY
}

/// Install `a` in `cell`, or find it already there: an error, carrying the authority in force,
/// when a DIFFERENT one was installed first (ADR 0069 D4). An embedded runtime starts through
/// this on [`AUTHORITY`], so its write-once property is kept, not worked around: a second
/// runtime asking for other grants than the first is refused, never given them.
pub(crate) fn install_exactly_in(cell: &OnceLock<Authority>, a: Authority) -> Result<(), Authority> {
    match cell.set(a) {
        Ok(()) => Ok(()),
        Err(a) => match cell.get() {
            Some(now) if *now == a => Ok(()),
            Some(now) => Err(now.clone()),
            // `set` fails only on a cell that holds a value, so this is not reached.
            None => Err(a),
        },
    }
}

/// The authority actually in force: the environment's, narrowed by the manifest's declared
/// ceiling.
///
/// THE THREE PROPERTIES LIVE HERE.
///
/// - **Present means enforced.** A manifest that declares `[capabilities]` turns the gate
///   on by itself. `HELIX_CAP` is not consulted for the mode in that case, and in
///   particular `audit` cannot be used to weaken a declared ceiling: audit ALLOWS the
///   access it logs, so honouring it here would let the environment widen authority by
///   spelling a mode.
/// - **The environment narrows, never widens.** A grant survives only if BOTH allow it.
///   `HELIX_ALLOW_FS=all` against `fs = "read"` gives read.
/// - **An UNSET variable is not a denial.** Without a manifest, an absent
///   `HELIX_ALLOW_FS` denies (that is `install_from_env`'s rule and it is unchanged). With
///   one, the declaration stands on its own — otherwise every deployment would have to
///   restate what the repository already says, which is the failure the table exists to
///   end.
///
/// With no manifest ceiling this is exactly the installed authority, so an existing program
/// sees no change at all.
///
/// **Nothing installed is unconfined only for the command line** (where `main.rs` installs
/// before anything runs, so it is not reached) and the library's own unit tests, which drive the
/// interpreter directly. In any other process — an embedded runtime (`launch::start` installs its
/// host's grants before its program runs, so this is not reached either), or a host that reached
/// a command it must not call — it is [`Authority::none`]: a library never defaults to
/// unconfined (ADR 0069 D4).
pub fn current() -> Authority {
    let env = AUTHORITY.get().cloned().unwrap_or_else(|| {
        if cfg!(test) || crate::launch::is_cli() { Authority::unconfined() } else { Authority::none() }
    });
    let Some(c) = CEILING.get().and_then(Option::as_ref) else { return env };
    // The environment only narrows where it was actually configured. `Mode::Off` means no
    // variable asked for anything, so the ceiling stands alone.
    let env_says = env.mode != Mode::Off;
    let narrow = |ceiling: bool, from_env: bool| ceiling && (!env_says || from_env);
    Authority {
        mode: Mode::Enforce,
        fs_read: narrow(c.fs_read(), env.fs_read),
        fs_write: narrow(c.fs_write(), env.fs_write),
        net: narrow(c.net_on(), env.net),
        process: narrow(c.process_on(), env.process),
        db_write: narrow(c.db_write(), env.db_write),
        env: false,
        devices: FAMILIES.iter().enumerate().fold(0, |acc, (i, f)| if narrow(c.family_on(f), env.devices & (1 << i) != 0) { acc | 1 << i } else { acc }),
    }
}

/// One kind of host request (ADR 0071): its name, the device family that must be granted for
/// it (`None`: none — it reaches nothing beyond the app's own settings or a yes/no about
/// itself), and whether its result is SECRET (D6: redacted from a recorded session).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestKind {
    pub name: &'static str,
    pub family: Option<&'static str>,
    pub secret: bool,
}

const fn kind(name: &'static str, family: Option<&'static str>, secret: bool) -> RequestKind {
    RequestKind { name, family, secret }
}

/// Every kind of host request Helix knows (ADR 0071 "First kinds", then the next batch), in the
/// order docs/frames.md lists them. `ui.request` refuses any other name. `open_url` is in the
/// `share` family: it hands something to another app, as the share sheet does.
/// `sign_in.browser`'s result carries the sign-in's code and state, so it is secret.
pub const KINDS: &[RequestKind] = &[
    kind("share", Some("share"), false),
    kind("clipboard.read", Some("clipboard"), false),
    kind("clipboard.write", Some("clipboard"), false),
    kind("haptic", Some("haptics"), false),
    kind("open_url", Some("share"), false),
    kind("notify.local", Some("notifications"), false),
    kind("notify.cancel", Some("notifications"), false),
    kind("settings.open_app", None, false),
    kind("permission.status", None, false),
    kind("camera.take", Some("camera"), false),
    kind("photos.pick", Some("photos"), false),
    kind("location.current", Some("location"), false),
    kind("biometric.verify", Some("biometric"), false),
    kind("sign_in.browser", Some("sign_in"), true),
    kind("push.token", Some("notifications"), false),
];

/// The most a request's arguments may carry, in characters of JSON (ADR 0071 D6): std.ui's
/// `REQUEST_ARGS_MAX`, held again where frames leave (`localnet::screen_requests`).
pub const REQUEST_ARGS_MAX: usize = 16384;

/// The longest key of a request, in characters: std.ui's `REQUEST_KEY_MAX`.
pub const REQUEST_KEY_MAX: usize = 128;

/// The kind of host request called `name`, if Helix knows one.
pub fn request_kind_of(name: &str) -> Option<&'static RequestKind> {
    KINDS.iter().find(|k| k.name == name)
}

/// `request_kind(name)` — `{family, secret}` for a kind of host request (ADR 0071), `family`
/// `missing` where none is needed; `missing` for a name that is no kind. A table, registered as
/// impure only so that constant folding keeps `ui.request` calls where they can be read.
pub fn request_kind(args: &[Value], line: usize, col: usize) -> Result<Value, HelixError> {
    use crate::symbol::Symbol;
    use std::rc::Rc;
    match args {
        [Value::Str(n)] => Ok(match request_kind_of(n) {
            Some(k) => Value::record(vec![
                (Symbol::intern("family"), k.family.map(|f| Value::Str(Rc::new(f.to_string()))).unwrap_or(Value::Missing)),
                (Symbol::intern("secret"), Value::Bool(k.secret)),
            ]),
            None => Value::Missing,
        }),
        [_] => Ok(Value::Missing),
        _ => Err(HelixError::new(format!("`request_kind` takes one kind name, got {} arguments", args.len()), line, col)),
    }
}

/// `request_granted(family)` — whether this app may request that device family of its host
/// (ADR 0071 D4): the authority in force, as for every other grant. `std.ui` asks it before a
/// request leaves, and answers one that is not granted `refused`. A name that is not a family
/// is an error.
pub fn request_granted(args: &[Value], line: usize, col: usize) -> Result<Value, HelixError> {
    match args {
        [Value::Str(f)] if family_bit(f).is_some() => Ok(Value::Bool(current().allows_family(f))),
        [Value::Str(f)] => Err(HelixError::new(format!("`{f}` is not a device family; the families are {}", FAMILIES.join(", ")), line, col)),
        _ => Err(HelixError::new(format!("`request_granted` takes one family name, got {} arguments", args.len()), line, col)),
    }
}

/// Build the authority from the environment and install it (a manifest's `[capabilities]`
/// ceiling, when there is one, then narrows it: see [`current`]).
/// `HELIX_CAP=off|audit|enforce` (default `off`); when a mode is set,
/// `HELIX_ALLOW_FS=read|write|all`, `HELIX_ALLOW_NET=on|all`,
/// `HELIX_ALLOW_PROCESS=on|all` and `HELIX_ALLOW_DB=write|all` grant coarse categories
/// (default deny).
///
/// **An unrecognised `HELIX_CAP` is REFUSED, not treated as `off`.** It used to fall into
/// a `_ => Mode::Off` arm, so `HELIX_CAP=enfroce` — a typo in a deployment script, a
/// Dockerfile, a systemd unit — silently disabled the sandbox and ran the program fully
/// authorised. That is a security control that FAILS OPEN on a misspelling, and it fails
/// open silently: the program works, so nothing ever prompts a second look. An empty value
/// is still `off`, because `HELIX_CAP=` is how a shell unsets a variable it inherited.
///
/// Returns the message to print when the environment is malformed; the caller exits. This
/// is configuration read once at startup, not user program input, so refusing is the
/// fail-closed answer rather than an ADR 0024 abort.
///
/// `var` is how the variables are read: the `helix` executable's environment
/// (`launch::var`, ADR 0069 D4), and nothing else in the library ever reads it, so a host
/// embedding Helix cannot have its environment read as authority.
pub fn install_from_env(var: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    let raw = var("HELIX_CAP");
    let mode = match raw.as_deref() {
        Some("audit") => Mode::Audit,
        Some("enforce") => Mode::Enforce,
        None | Some("off") | Some("") => Mode::Off,
        Some(other) => {
            return Err(format!(
                "error: HELIX_CAP is `{other}`, which is not a mode
                 help: the modes are `off`, `audit` and `enforce`. Refusing rather than                  defaulting to `off`, because a typo here would silently run unsandboxed.
"
            ))
        }
    };
    if mode == Mode::Off {
        install(Authority::unconfined());
        return Ok(());
    }
    // A GRANT THAT DOES NOT PARSE IS REFUSED, not silently denied. Denying is the safe
    // half — it fails closed — but it fails closed WITHOUT SAYING SO, and the shape that
    // makes that dangerous is already in the tree: ADR 0021 describes net authority as "a
    // host:port allowlist checked before the socket", which is the eventual design and not
    // what phase 1 parses. A reader who follows it and writes
    // `HELIX_ALLOW_NET=example.com:443` believes they granted network access, gets
    // "capability denied" from a program they authorised, and has nothing pointing at the
    // variable. Refusing at startup turns a confusing runtime denial into one sentence.
    let grant = |name: &str, allowed: &[&str]| -> Result<Option<String>, String> {
        match var(name).as_deref() {
            // Absent, or emptied — `VAR=` is how a shell unsets one it inherited.
            None | Some("") => Ok(None),
            Some(v) if allowed.contains(&v) => Ok(Some(v.to_string())),
            Some(other) => Err(format!(
                "error: {name} is `{other}`, which is not a grant\n\
                 help: the values are {}. Phase 1 grants are coarse on/off; scoped paths \
                 and host:port arrive with cap-std (ADR 0021), so a path or a hostname \
                 here is refused rather than silently granting nothing.\n",
                allowed.iter().map(|a| format!("`{a}`")).collect::<Vec<_>>().join(" or ")
            )),
        }
    };
    let fs = grant("HELIX_ALLOW_FS", &["read", "write", "all"])?.unwrap_or_default();
    let on = |v: Option<String>| v.is_some();
    install(Authority {
        mode,
        fs_read: fs == "read" || fs == "all",
        fs_write: fs == "write" || fs == "all",
        net: on(grant("HELIX_ALLOW_NET", &["on", "all"])?),
        // PROCESS AUTHORITY IS GRANTABLE. It was hardcoded `false` here while
        // `unconfined()` set it `true`, so `run` (ADR 0037 D3, the only `Process`
        // builtin) was unconditionally denied under `audit` and `enforce` with no way to
        // allow it — turning the sandbox on broke every program that shells out, and the
        // only remedy was to turn it back off. A category you cannot grant is not a
        // sandbox, it is a wall.
        process: on(grant("HELIX_ALLOW_PROCESS", &["on", "all"])?),
        // A DATABASE WRITE IS ITS OWN GRANT (ADR 0047). `postgres_query` spends `net`; a
        // session that can write spends this as well, so `HELIX_ALLOW_NET=on` alone keeps a
        // program read-only against every database it can reach.
        db_write: on(grant("HELIX_ALLOW_DB", &["write", "all"])?),
        // `Effect::Env` is classified but no builtin carries it yet (ADR 0037 D2 leaves
        // `env` with zero builtins), so there is nothing to grant and no variable for it.
        // It gains one in the same change that gives `env` a builtin.
        env: false,
        // THE DEVICE FAMILIES (ADR 0071 D4), one variable each, as every other category:
        // `HELIX_ALLOW_CAMERA=on`, `HELIX_ALLOW_SIGN_IN=on`. A request of a family not granted
        // is answered `refused` and never reaches the page.
        devices: {
            let mut d = 0;
            for (i, var) in FAMILY_VARS.iter().enumerate() {
                if on(grant(var, &["on", "all"])?) {
                    d |= 1 << i;
                }
            }
            d
        },
    });
    Ok(())
}

/// A human-readable target (first string argument) for the audit log, if any — e.g. the path
/// for `read_text`, the URL for `http_get`. `listen`'s port is an `Int`, so it has none.
fn first_str_target(args: &[Value]) -> String {
    for a in args {
        if let Value::Str(s) = a {
            return format!(" {s}");
        }
    }
    String::new()
}

/// The gate for **builtins**: consulted by `call_builtin` before dispatch.
///
/// An embedded runtime has no listener, whatever its host granted (ADR 0069 D3, "Not doing"):
/// its renderer reaches the app through the host's link, so `listen` is refused there before
/// any grant is looked at. (Not inside a constant-folding sandbox, whose own refusal comes first.)
pub fn gate(name: &str, args: &[Value], line: usize, col: usize) -> Result<(), HelixError> {
    if name == "listen" && !crate::fold::sandbox_active() && crate::launch::is_embedded() {
        return Err(HelixError::new("an embedded app opens no port, so `listen` is not available in it", line, col).hint(
            "a host's renderer reaches its app through the host's own link, which `ui.app` takes by itself (ADR 0069 D3); \
             a server is a program for `helix run`, not an app a host embeds.",
        ));
    }
    gate_effect(effect_of(name), name, args, line, col)
}

/// The gate for **methods**: consulted by the shared method sinks (`export_method`,
/// `net_method`, and the String `write_to`/`append_to` arm) before the effect runs. Covers
/// the fs-write and net-egress surface the builtin gate does not see.
pub fn gate_method(name: &str, args: &[Value], line: usize, col: usize) -> Result<(), HelixError> {
    gate_effect(method_effect_of(name), name, args, line, col)
}

/// Shared decision for the builtin and method gates. `Pure` effects and `Off` mode are
/// no-ops; a granted access is silent. In `Audit` an ungranted access is logged (stderr) and
/// allowed; in `Enforce` it is a `HelixError`.
pub fn gate_effect(eff: Effect, name: &str, args: &[Value], line: usize, col: usize) -> Result<(), HelixError> {
    if !eff.gated() {
        return Ok(());
    }
    // A constant-folding sandbox (ADR 0050) holds no authority at all, whatever the
    // process was granted: a load-time evaluation never touches the world.
    if crate::fold::sandbox_active() {
        return Err(crate::fold::abort_err(line, col));
    }
    let auth = current();
    if auth.mode == Mode::Off || auth.allows(eff) {
        return Ok(());
    }
    let eff = auth.missing_grant(eff);
    match auth.mode {
        Mode::Audit => {
            eprintln!(
                "helix: capability [audit] would deny {}: {}{}",
                eff.label(),
                name,
                first_str_target(args)
            );
            Ok(())
        }
        Mode::Enforce => {
            // A DECLARED CEILING MAKES THE ENVIRONMENT HINT WRONG.
            //
            // This hint once offered two ways to grant authority and neither was real:
            // `[capabilities]` was refused by the manifest parser (deliberately — see
            // `pkg::Manifest` — so writing it could not *look* like it restricted a program
            // while doing nothing), and no `--allow-*` flag has ever existed. The one
            // mechanism that worked went unmentioned, so a reader who turned the sandbox on
            // had no way forward: both roads were walls, and the reachable exit was to turn
            // the sandbox off — the one outcome this subsystem exists to avoid.
            //
            // Now `[capabilities]` works, and under a ceiling the environment cannot widen
            // anything. Pointing at `HELIX_ALLOW_FS=write` there sends the reader to a
            // variable that provably will not help: the identical dead end, reintroduced by
            // the fix for it. So when a ceiling is in force, the ceiling is the answer — and
            // it names rebuilding too, because a built artifact has no manifest beside it to
            // edit.
            if declared_ceiling().is_some() {
                return Err(HelixError::new(
                    format!(
                        "capability denied: `{name}` needs `{}` authority, which this \
                         program does not declare",
                        eff.label()
                    ),
                    line,
                    col,
                )
                .hint(
                    "this is a `[capabilities]` ceiling, so no environment variable can \
                     grant it. Add the authority to `[capabilities]` in `helix.toml` — and \
                     if this is a built artifact, rebuild it, because the ceiling is baked \
                     in at `helix build` time.",
                ));
            }
            let denied = HelixError::new(
                format!(
                    "capability denied: `{name}` needs `{}` authority, which is not granted",
                    eff.label()
                ),
                line,
                col,
            );
            // An embedded app's authority is its host's to give, never the environment's
            // (ADR 0069 D4), so the way forward is the host's grant, not a variable that is
            // never read there: the same refusal, a hint that points somewhere real.
            if crate::launch::is_embedded() {
                return Err(denied.hint(match eff {
                    Effect::FsRead => "an embedded app has only what its host grants: `Grants::none().read_files()` in `helix::embed::Config::authority`.",
                    Effect::FsWrite => "an embedded app has only what its host grants: `Grants::none().write_files()` in `helix::embed::Config::authority`.",
                    Effect::Net => "an embedded app has only what its host grants: `Grants::none().network()` in `helix::embed::Config::authority`.",
                    Effect::Process => {
                        "an embedded app has only what its host grants: `Grants::none().processes()` in `helix::embed::Config::authority` — \
                         but a subprocess reaches whatever ITS permissions allow (ADR 0037 D3), and iOS starts none."
                    }
                    Effect::DbWrite => {
                        "an embedded app has only what its host grants: `Grants::none().network().write_databases()` in \
                         `helix::embed::Config::authority`."
                    }
                    Effect::Env | Effect::Pure => "this effect has no grant yet; it is classified but ungranted.",
                }));
            }
            Err(denied
            .hint(match eff {
                Effect::FsRead => "grant it for this run with `HELIX_ALLOW_FS=read` (or `all`).",
                Effect::FsWrite => "grant it for this run with `HELIX_ALLOW_FS=write` (or `all`).",
                Effect::Net => "grant it for this run with `HELIX_ALLOW_NET=on`.",
                Effect::Process => {
                    "grant it for this run with `HELIX_ALLOW_PROCESS=on` — but note a subprocess \
                     reaches whatever ITS permissions allow, including the filesystem and network \
                     you declined here (ADR 0037 D3)."
                }
                // No builtin carries `Env` yet, and `Pure` never reaches a denial.
                Effect::DbWrite => {
                    "grant it for this run with `HELIX_ALLOW_DB=write` (or `all`), together with \
                     `HELIX_ALLOW_NET=on` — the database is reached over the network, and a \
                     write is more than a network access."
                }
                Effect::Env | Effect::Pure => {
                    "this effect has no grant variable yet; it is classified but ungranted."
                }
            }))
        }
        Mode::Off => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_builtins_are_ungated() {
        assert!(!effect_of("sqrt").gated());
        assert!(!effect_of("print").gated());
        assert!(!effect_of("emit").gated());
        assert!(!effect_of("sleep").gated());
        assert!(!effect_of("aes_keygen").gated());
    }

    #[test]
    fn a_database_write_is_its_own_effect() {
        assert!(matches!(effect_of("postgres_execute"), Effect::DbWrite));
        assert!(matches!(effect_of("postgres_query"), Effect::Net));
        assert!(matches!(method_effect_of("execute"), Effect::DbWrite));
        assert_eq!(Effect::DbWrite.label(), "db-write");
        let mut a = Authority::unconfined();
        a.net = false;
        assert!(!a.allows(Effect::DbWrite), "a write is also a network access");
        let mut a = Authority::unconfined();
        a.db_write = false;
        assert!(!a.allows(Effect::DbWrite));
        assert!(a.allows(Effect::Net), "net alone still reads");
    }

    #[test]
    fn every_effectful_builtin_is_categorised() {
        // Drift guard: every `pure: false` builtin is either capability-gated (fs/net
        // authority) or in this known-harmless allowlist (console I/O / time / randomness /
        // assertions — effects, but not fs/net authority). A NEW effectful builtin that is
        // neither fails here, forcing the capability decision at review time instead of
        // silently shipping an ungated authority (ADR 0021). (`read_int` reads the process's
        // own stdin — a console effect, not an fs/net authority — so it sits here alongside
        // the output builtins; ctype's finer capability model additionally gates it on
        // `CAP_GETKEY`, see ctype ADR 0011.)
        let harmless: &[&str] = &[
            "print", "emit", "write", "elog", "read_int", "sleep", "clock_monotonic",
            // Reading a clock is an effect, not an fs/net authority — the same call
            // `clock_monotonic` already made. `now()` reads the wall clock instead of
            // process-elapsed time; neither touches a file or a socket.
            "now",
            "aes_keygen", "aes_encrypt", "ed25519_keygen", "assert", "assert_eq", "assert_close",
            // Inspects a `try` record and raises on a mismatch: control flow, no authority.
            "assert_error",
            // Raising an error is a control-flow effect, not an fs/net authority.
            "raise",
            // A fresh cookie jar is an empty in-memory value; it touches no network or
            // filesystem until it is threaded into a request, which IS gated (`Net`).
            "cookie_jar",
            // Hot reload (`helix run --watch`): reads ONE fixed variable, a small integer that
            // is not a secret, and answers it. No file, no socket, no process — it is the
            // `now()` of reloading. The model and session cross reloads on the app's own
            // authenticated HTTP (`src/devwatch.rs`), under the `net` it already holds.
            "dev_generation",
            // A native window that shows ONLY the app's own `http://127.0.0.1:<port>` page:
            // any other URL is refused before anything opens, navigation away from that origin
            // is refused inside the window, and pages cannot open more windows. It reaches
            // nothing the app's `listen` (net) does not already serve — a frame, not a browser.
            "open_window",
            // The app's own window as a listener (ADR 0063). It opens no port and connects to
            // nothing: its requests come only from the page the app itself serves into it,
            // through a private URL scheme and the web view's message channel. Showing your
            // own window needs no `net`.
            "app_window",
            // The black box (ADR 0063). It writes only files the person running the program
            // named, never one the program can: the recording (`HELIX_RECORD`); on a replay,
            // the viewer (`helix replay --view`) and the session itself (`--accept`). Replaying
            // reads the file `helix replay` was given. Nothing else.
            "session_tape",
            // Reads one flag the executable's own bundle set at start-up.
            "built_app",
            // An embedded app's own link to its host (ADR 0069 D3), taken once, `missing`
            // anywhere else. Like `app_window` it opens no port and connects to nothing: its
            // requests come only from the host that embeds the runtime.
            "host_link",
            // Whether a device family is granted (ADR 0071 D4): a read of the authority in
            // force, which reaches nothing. The request it answers for is the host's to carry out,
            // and std.ui refuses one that is not granted before it leaves.
            "request_granted",
            // A table of the kinds of host request (ADR 0071). Marked impure only so the constant
            // folder leaves a `ui.request` call in place, where its kind is read statically.
            "request_kind",
        ];
        for b in crate::registry::BUILTINS {
            if b.pure || effect_of(b.path).gated() {
                continue;
            }
            assert!(
                harmless.contains(&b.path),
                "effectful builtin `{}` is ungated and not known-harmless — categorise it in \
                 `capability::effect_of` (is it fs/net?) or justify it in the harmless allowlist",
                b.path
            );
        }
    }

    #[test]
    fn known_fs_net_builtins_stay_gated() {
        // A refactor must never silently un-gate a real authority builtin.
        for n in [
            "read_text", "read_csv", "read_json", "read_dir", "read_vcf", "read_bam",
            "file_exists", "remove_file", "mkdir", "listen", "http_get",
            "rename", "fsync", "sync_dir", "create_new", "file_size", "file_info", "read_at",
            "write_at", "truncate", "remove_dir", "lock_file", "try_lock_file",
            "read_bytes", "read_bytes_at",
        ] {
            assert!(effect_of(n).gated(), "`{n}` must remain capability-gated (ADR 0021)");
        }
    }

    #[test]
    fn authority_bearing_methods_are_categorised() {
        assert_eq!(method_effect_of("write_to"), Effect::FsWrite);
        assert_eq!(method_effect_of("append_to"), Effect::FsWrite);
        assert_eq!(method_effect_of("write_csv"), Effect::FsWrite);
        assert_eq!(method_effect_of("write_parquet"), Effect::FsWrite);
        assert_eq!(method_effect_of("write_fasta"), Effect::FsWrite);
        assert_eq!(method_effect_of("respond"), Effect::Net);
        assert_eq!(method_effect_of("send"), Effect::Net);
        assert_eq!(method_effect_of("accept"), Effect::Net);
        // Pure methods (data verbs, request-record read, string export) stay ungated.
        assert!(!method_effect_of("map").gated());
        assert!(!method_effect_of("mean").gated());
        assert!(!method_effect_of("request").gated());
        assert!(!method_effect_of("to_html").gated());
    }

    #[test]
    fn authority_bearing_builtins_are_categorised() {
        assert_eq!(effect_of("read_text"), Effect::FsRead);
        assert_eq!(effect_of("read_vcf"), Effect::FsRead);
        assert_eq!(effect_of("file_exists"), Effect::FsRead);
        assert_eq!(effect_of("mkdir"), Effect::FsWrite);
        assert_eq!(effect_of("remove_file"), Effect::FsWrite);
        assert_eq!(effect_of("http_get"), Effect::Net);
        assert_eq!(effect_of("listen"), Effect::Net);
    }

    #[test]
    fn every_request_kind_names_a_family_or_none() {
        for k in KINDS {
            assert!(k.family.is_none_or(|f| family_bit(f).is_some()), "`{}` names `{:?}`, which is not a family", k.name, k.family);
            assert_eq!(request_kind_of(k.name), Some(k));
        }
        assert!(request_kind_of("teleport").is_none());
        assert!(KINDS.iter().filter(|k| k.secret).all(|k| k.name == "sign_in.browser"), "the secret kinds are named in docs/frames.md");
    }

    #[test]
    fn the_request_limits_are_std_uis() {
        let ui = include_str!("../std/ui.helix");
        for (name, value) in [("REQUEST_ARGS_MAX", REQUEST_ARGS_MAX), ("REQUEST_KEY_MAX", REQUEST_KEY_MAX)] {
            assert!(ui.lines().any(|l| l == format!("{name} = {value}")), "std/ui.helix's `{name}` is not {value}");
        }
    }

    #[test]
    fn device_families_are_granted_one_by_one() {
        assert_eq!(FAMILIES.len(), 10);
        // The prefix is spelt in pieces: tests/cli.rs scans src/ for every variable read, and a
        // bare prefix would read as one.
        let prefix = ["HELIX", "ALLOW", ""].join("_");
        for (f, var) in FAMILIES.iter().zip(FAMILY_VARS) {
            assert_eq!(var, format!("{prefix}{}", f.to_ascii_uppercase()), "each family's variable is its name");
        }
        assert_eq!(family_bit("camera"), Some(1));
        assert_eq!(family_bit("haptics"), Some(1 << 9));
        assert_eq!(family_bit("microphone"), None);
        assert!(Authority::unconfined().allows_family("contacts"), "the gate off allows every family");
        let none = Authority::none();
        assert!(FAMILIES.iter().all(|f| !none.allows_family(f)), "an enforced authority grants none unless asked");
        let some = Authority { devices: family_bit("share").unwrap() | family_bit("clipboard").unwrap(), ..none };
        assert!(some.allows_family("share") && some.allows_family("clipboard"));
        assert!(!some.allows_family("camera") && !some.allows_family("not-a-family"));
    }

    #[test]
    fn off_mode_allows_everything_silently() {
        let a = Authority::unconfined();
        assert_eq!(a.mode, Mode::Off);
        assert!(a.allows(Effect::FsRead) && a.allows(Effect::Net));
    }

    #[test]
    fn enforce_denies_ungranted_and_allows_granted() {
        let denied =
            Authority { mode: Mode::Enforce, fs_read: false, fs_write: false, net: false, process: false, db_write: false, env: false, devices: 0 };
        assert!(!denied.allows(Effect::FsRead));
        let granted = Authority { fs_read: true, ..denied.clone() };
        assert!(granted.allows(Effect::FsRead));
        assert!(!granted.allows(Effect::Net));
    }
}
