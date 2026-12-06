//! The client's sockets, waited on by the evaluation's own thread (ADR 0074).
//!
//! ureq blocks on a socket for as long as a request's timeouts allow. When a host's stop, a
//! deadline or a `within` time limit can end the evaluation meanwhile, these sockets cut that
//! wait into slices ([`crate::limits::next_slice`]) and look at the limits between them, so a
//! stop is noticed within a slice: no thread, and nothing copied for one. With nothing that can
//! interrupt, every wait is one blocking call, as ureq's own TCP transport makes it.
//!
//! The wait is sliced here, at the socket, and nowhere above it: TLS and HTTP above see one
//! read or write that took as long as it took, or the limit's error.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, RustlsConnector, ShutdownHandle, Transport,
};
use ureq::{Error, Timeout};

/// An agent with this module's sockets and resolver, and `config`.
pub(super) fn agent(config: ureq::config::Config) -> ureq::Agent {
    ureq::Agent::with_parts(config, ().chain(Tcp).chain(RustlsConnector::default()), Names(DefaultResolver::default()))
}

/// The limit that ended a wait, as the transport error it is to ureq. The caller raises the
/// limit's own error in its place (`limits::after_blocking`), never this one.
fn ended(e: crate::error::HelixError) -> io::Error {
    io::Error::other(e.message)
}

/// How long the next blocking call may take: what is left of `total` (exactly `total` on the
/// first try, so an unchanged timeout costs no system call), or a slice when a limit can end
/// the evaluation sooner. `true` with a slice: its running out is not the timeout.
fn bound(total: Option<Duration>, start: Option<Instant>, reason: Timeout) -> Result<(Option<Duration>, bool), Error> {
    let left = match (total, start) {
        (Some(t), Some(s)) => match t.checked_sub(s.elapsed()).filter(|l| !l.is_zero()) {
            Some(l) => Some(l),
            None => return Err(Error::Timeout(reason)),
        },
        (t, _) => t,
    };
    Ok(match crate::limits::next_slice().map_err(ended)? {
        Some(s) if left.is_none_or(|l| s < l) => (Some(s), true),
        _ => (left, false),
    })
}

/// Set a socket timeout through `set` unless it is already `want`.
fn retime(have: &mut Option<Duration>, want: Option<Duration>, set: impl FnOnce(Option<Duration>) -> io::Result<()>) -> io::Result<()> {
    if *have != want {
        set(want)?;
        *have = want;
    }
    Ok(())
}

/// Opens [`Socket`]s; ureq's `TcpConnector` with the connect sliced.
#[derive(Debug)]
struct Tcp;

impl<In: Transport> Connector<In> for Tcp {
    type Out = Either<In, Socket>;

    fn connect(&self, details: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, Error> {
        if chained.is_some() {
            return Ok(chained.map(Either::A));
        }
        let stream = connect(details)?;
        if details.config.no_delay() {
            stream.set_nodelay(true)?;
        }
        let socket = Socket {
            stream: Arc::new(stream),
            buffers: LazyBuffers::new(details.config.input_buffer_size(), details.config.output_buffer_size()),
            read_timeout: None,
            write_timeout: None,
        };
        (details.register_shutdown)(Arc::downgrade(&socket.stream) as Weak<dyn ShutdownHandle>)?;
        Ok(Some(Either::B(socket)))
    }
}

/// Connect to the first of the resolved addresses that answers, sharing the connect timeout
/// between them as ureq does (halving for each next address, at least 10 ms each), and moving
/// on at once from an address the network refuses.
fn connect(details: &ConnectionDetails) -> Result<TcpStream, Error> {
    let timeout = details.timeout;
    let start = Instant::now();
    let total_weight = 2.0 * (1.0 - 0.5_f64.powi(details.addrs.len() as i32));
    let mut weight = 1.0_f64;
    let mut last: Option<Error> = None;
    for addr in details.addrs.iter() {
        let per_addr = timeout
            .not_zero()
            .map(|t| Duration::from_millis((t.as_secs_f64() * weight / total_weight * 1000.0) as u64).max(Duration::from_millis(10)));
        match connect_one(*addr, per_addr) {
            Ok(s) => return Ok(s),
            Err(e) if refused_here(&e) => {
                last = Some(Error::Io(e));
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                if start.elapsed() > *timeout.after {
                    return Err(Error::Timeout(timeout.reason));
                }
                last = Some(Error::Timeout(Timeout::Connect));
            }
            Err(e) => return Err(e.into()),
        }
        weight /= 2.0;
    }
    Err(last.unwrap_or_else(|| Error::Io(io::Error::new(io::ErrorKind::ConnectionRefused, "Connection refused"))))
}

/// A failed connect that concerns only the address tried (ureq's `is_addr_specific_error`).
fn refused_here(e: &io::Error) -> bool {
    #[cfg(windows)]
    if e.raw_os_error() == Some(10013) {
        // WSAEACCES: a VPN or firewall blocking the address family.
        return true;
    }
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::NetworkDown
            | io::ErrorKind::AddrNotAvailable
    )
}

/// Connect to `addr` within `limit`: a connect that does not block, then a wait for the
/// socket to be writable, in slices when a limit can end the evaluation meanwhile.
#[cfg(unix)]
fn connect_one(addr: SocketAddr, limit: Option<Duration>) -> io::Result<TcpStream> {
    use rustix::event::{PollFd, PollFlags, Timespec};
    use rustix::io::Errno;
    use rustix::net::{AddressFamily, SocketType};
    let family = if addr.is_ipv4() { AddressFamily::INET } else { AddressFamily::INET6 };
    #[cfg(not(target_vendor = "apple"))]
    let fd = rustix::net::socket_with(
        family,
        SocketType::STREAM,
        rustix::net::SocketFlags::CLOEXEC | rustix::net::SocketFlags::NONBLOCK,
        None,
    )?;
    #[cfg(target_vendor = "apple")]
    let fd = {
        let fd = rustix::net::socket(family, SocketType::STREAM, None)?;
        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
        // As std's sockets: a write to a closed peer is an error, not SIGPIPE.
        rustix::net::sockopt::set_socket_nosigpipe(&fd, true)?;
        rustix::io::ioctl_fionbio(&fd, true)?;
        fd
    };
    match rustix::net::connect(&fd, &addr) {
        Ok(()) => {}
        Err(Errno::INPROGRESS | Errno::INTR) => {
            let start = limit.map(|_| Instant::now());
            let mut first = true;
            loop {
                let (wait, _) = bound(limit, (!first).then_some(start).flatten(), Timeout::Connect)
                    .map_err(|e| match e {
                        Error::Timeout(_) => io::ErrorKind::TimedOut.into(),
                        Error::Io(e) => e,
                        e => io::Error::other(e.to_string()),
                    })?;
                first = false;
                let ts = wait.map(|d| Timespec { tv_sec: d.as_secs() as i64, tv_nsec: d.subsec_nanos() as rustix::event::Nsecs });
                let mut fds = [PollFd::new(&fd, PollFlags::OUT)];
                match rustix::event::poll(&mut fds, ts.as_ref()) {
                    Ok(0) | Err(Errno::INTR) => {}
                    Ok(_) => break,
                    Err(e) => return Err(e.into()),
                }
            }
            rustix::net::sockopt::socket_error(&fd)??;
        }
        Err(e) => return Err(e.into()),
    }
    rustix::io::ioctl_fionbio(&fd, false)?;
    Ok(TcpStream::from(fd))
}

/// Connect to `addr` within `limit`. Without a readiness wait here, a connect is one blocking
/// call: a stop is noticed when it ends, at most `limit` (the connect timeout) later.
#[cfg(not(unix))]
fn connect_one(addr: SocketAddr, limit: Option<Duration>) -> io::Result<TcpStream> {
    match limit {
        Some(l) => TcpStream::connect_timeout(&addr, l),
        None => TcpStream::connect(addr),
    }
}

/// A TCP connection whose reads and writes are sliced; ureq's `TcpTransport` otherwise.
struct Socket {
    /// Shared (weakly) with the agent's shutdown handle, as ureq's own transport does.
    stream: Arc<TcpStream>,
    buffers: LazyBuffers,
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
}

impl std::fmt::Debug for Socket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Socket").field("addr", &self.stream.peer_addr().ok()).finish()
    }
}

impl Transport for Socket {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let timeout = timeout.for_write();
        if timeout.after.is_zero() {
            return Err(Error::Timeout(timeout.reason));
        }
        let total = timeout.not_zero().map(|t| *t);
        let start = total.map(|_| Instant::now());
        let mut first = true;
        let mut sent = 0;
        while sent < amount {
            let (wait, sliced) = bound(total, (!first).then_some(start).flatten(), timeout.reason)?;
            first = false;
            let stream = &self.stream;
            retime(&mut self.write_timeout, wait, |d| stream.set_write_timeout(d))?;
            match (&**stream).write(&self.buffers.output()[sent..amount]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => sent += n,
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                    if !sliced {
                        return Err(Error::Timeout(timeout.reason));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let timeout = timeout.for_read();
        if timeout.after.is_zero() {
            return Err(Error::Timeout(timeout.reason));
        }
        let total = timeout.not_zero().map(|t| *t);
        let start = total.map(|_| Instant::now());
        let mut first = true;
        loop {
            let (wait, sliced) = bound(total, (!first).then_some(start).flatten(), timeout.reason)?;
            first = false;
            let stream = &self.stream;
            retime(&mut self.read_timeout, wait, |d| stream.set_read_timeout(d))?;
            match (&**stream).read(self.buffers.input_append_buf()) {
                Ok(n) => {
                    self.buffers.input_appended(n);
                    return Ok(n > 0);
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                    if !sliced {
                        return Err(Error::Timeout(timeout.reason));
                    }
                }
                // A signal: try again with what is left, when something bounds the wait;
                // otherwise it is the caller's to see, as ureq has it.
                Err(e) if e.kind() == io::ErrorKind::Interrupted && (total.is_some() || sliced) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Whether a pooled connection can be used again: nothing waiting to be read, and not
    /// closed (ureq's probe).
    fn is_open(&mut self) -> bool {
        let mut stream = &*self.stream;
        if stream.set_nonblocking(true).is_err() {
            return false;
        }
        let open = matches!(stream.read(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        open && stream.set_nonblocking(false).is_ok()
    }
}

/// ureq's resolver, except that an address written as one is not looked up: no lookup, and no
/// thread to time one.
#[derive(Debug)]
struct Names(DefaultResolver);

impl Resolver for Names {
    fn resolve(&self, uri: &ureq::http::Uri, config: &ureq::config::Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        if let (Some(scheme), Some(authority)) = (uri.scheme(), uri.authority())
            && matches!(scheme.as_str(), "http" | "https")
            && let Some(Ok(addr)) = DefaultResolver::host_and_port(scheme, authority).map(|a| a.parse::<SocketAddr>())
        {
            let mut out = self.empty();
            for a in config.ip_family().keep_wanted(std::iter::once(addr)) {
                out.push(a);
            }
            return if out.is_empty() { Err(Error::HostNotFound) } else { Ok(out) };
        }
        self.0.resolve(uri, config, timeout)
    }
}
