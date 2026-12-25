//! The only seam between the supervisor and the OS.

use alloc::string::String;

use crate::unit::Unit;

pub type Pid = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnError {
    pub reason: &'static str,
}

/// Why an endpoint connection was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    NoSuchEndpoint,
    /// The requesting process is not a supervised service.
    UnknownClient,
    /// The client lacks the `ipc:` capability for this endpoint.
    NotPermitted,
    /// The owning service has failed, is blocked, or was stopped.
    Unavailable,
    /// Too many connections already queued for this endpoint.
    Busy,
}

/// Implemented by the kernel-facing layer (or a host shim for development).
pub trait Platform {
    /// Start the unit's process with its granted capabilities.
    fn spawn(&mut self, unit: &Unit) -> Result<Pid, SpawnError>;
    /// Request termination of a process.
    fn kill(&mut self, pid: Pid);
    /// Monotonic milliseconds.
    fn now_ms(&self) -> u64;
    /// Wall-clock time in seconds since 1970 (UTC), if the system knows it; calendar timers need it.
    fn wall_s(&self) -> Option<u64> { None }
    /// How many seconds the clock on the wall is ahead of UTC; `None` until the system knows it.
    fn zone_s(&self) -> Option<i64> { Some(0) }
    /// Hand `client` a connection to the endpoint served by `owner`.
    fn connect(&mut self, client: Pid, endpoint: &str, owner: Pid);
    /// Tell `client` its connection request will not be served.
    fn refuse(&mut self, client: Pid, endpoint: &str, reason: DenyReason);
    /// Ask a service with a `[health]` check whether it is alive (it answers with [`Event::Pong`]).
    fn ping(&mut self, _pid: Pid) {}
    /// Ask a service with a `[stop]` grace to finish and exit; it is killed when the grace is over.
    fn ask_stop(&mut self, _pid: Pid) {}
}

/// Inputs to the supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A supervised process ended (`code` is -1 for death by signal/fault).
    Exited { pid: Pid, code: i32 },
    /// A `ready = notify` service reports that it is up.
    Ready { pid: Pid },
    /// A supervised process asks init for a connection to an endpoint.
    Connect { client: Pid, endpoint: String },
    /// A client touched an endpoint owned by init.
    Activate { endpoint: String },
    /// Admin request.
    Start { name: String },
    /// Admin request.
    Stop { name: String },
    /// A service answers a health check.
    Pong { pid: Pid },
}
