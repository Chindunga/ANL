//! Kernel-facing layer (DRAFT ABI).
//!
//! `Kernel` is the small set of primitives init needs from the microkernel.
//! `KernelPlatform` adapts it to the supervisor's `Platform` trait, so the
//! supervisor core never changes when the kernel ABI does.
//!
//! Assumptions (confirm against the real kernel):
//! * The kernel identifies the sender of every message to init, so the pids in
//!   `Message` are unforgeable (a service cannot claim to be ready as someone else).
//! * IPC is channel/handle based: a connection is a channel pair, one end
//!   installed in the client's handle table and the other in the owner's,
//!   both under the endpoint's name.
//! * `ipc:*` capabilities are init's policy (see `registry`); only hardware
//!   and memory capabilities (`mem:`, `irq:`, `io:`) are passed to the kernel.

use alloc::string::String;
use alloc::vec::Vec;

use crate::platform::{DenyReason, Event, Pid, Platform, SpawnError};
use crate::supervisor::Supervisor;
use crate::unit::Unit;

pub type Handle = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelError {
    OutOfMemory,
    NotFound,
    Denied,
    Invalid,
}

/// A capability the kernel enforces on the new process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cap {
    /// e.g. `mem:dma:nic0` -> `Mem("dma:nic0")`
    Mem(String),
    Irq(String),
    Io(String),
    /// Unrecognized prefix; the kernel decides whether it is valid.
    Other(String),
}

/// Kernel capabilities for a unit; `ipc:` entries are init policy and are skipped.
pub fn kernel_caps(unit: &Unit) -> Vec<Cap> {
    unit.caps
        .iter()
        .filter(|c| !c.starts_with("ipc:"))
        .map(|c| match c.split_once(':') {
            Some(("mem", rest)) => Cap::Mem(String::from(rest)),
            Some(("irq", rest)) => Cap::Irq(String::from(rest)),
            Some(("io", rest)) => Cap::Io(String::from(rest)),
            _ => Cap::Other(c.clone()),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSpec {
    pub name: String,
    pub path: String,
    pub args: Vec<String>,
    pub caps: Vec<Cap>,
    /// Give the process a way to send `Message::Ready` to init.
    pub notify_ready: bool,
}

/// Messages delivered to init's mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Sent by the kernel when a child dies (`code` -1 for fault/signal).
    Exited { pid: Pid, code: i32 },
    /// Sent by a service; `pid` is stamped by the kernel.
    Ready { pid: Pid },
    /// Sent by a process asking for an endpoint; `client` is stamped by the kernel.
    Connect { client: Pid, endpoint: String },
}

pub trait Kernel {
    fn now_ms(&self) -> u64;
    fn process_create(&mut self, spec: &ProcessSpec) -> Result<Pid, KernelError>;
    /// Request termination; the kernel later delivers `Message::Exited`.
    fn process_kill(&mut self, pid: Pid);
    /// Create a connected pair of channel ends.
    fn channel_pair(&mut self) -> Result<(Handle, Handle), KernelError>;
    /// Put `h` into `pid`'s handle table under `name`.
    fn handle_install(&mut self, pid: Pid, name: &str, h: Handle) -> Result<(), KernelError>;
    /// Close a handle wherever it is held (used to undo a half-finished connect).
    fn handle_close(&mut self, h: Handle);
    /// Complete a pending connect request with an error.
    fn reply_error(&mut self, pid: Pid, endpoint: &str, reason: DenyReason);
    /// Next message for init, if any.
    fn recv(&mut self) -> Option<Message>;
    /// Block until a message arrives or `timeout_ms` elapses (`None` = no
    /// timeout). Must return immediately if a message is already pending.
    fn wait(&mut self, timeout_ms: Option<u64>);
}

pub struct KernelPlatform<K: Kernel> {
    kernel: K,
}

impl<K: Kernel> KernelPlatform<K> {
    pub fn new(kernel: K) -> Self {
        KernelPlatform { kernel }
    }
    pub fn kernel(&self) -> &K {
        &self.kernel
    }
    pub fn kernel_mut(&mut self) -> &mut K {
        &mut self.kernel
    }
    /// Translate the next kernel message into a supervisor event.
    pub fn poll(&mut self) -> Option<Event> {
        self.kernel.recv().map(|m| match m {
            Message::Exited { pid, code } => Event::Exited { pid, code },
            Message::Ready { pid } => Event::Ready { pid },
            Message::Connect { client, endpoint } => Event::Connect { client, endpoint },
        })
    }
}

impl<K: Kernel> Platform for KernelPlatform<K> {
    fn spawn(&mut self, unit: &Unit) -> Result<Pid, SpawnError> {
        let spec = ProcessSpec {
            name: unit.name.clone(),
            path: unit.exec.clone(),
            args: unit.args.clone(),
            caps: kernel_caps(unit),
            notify_ready: unit.ready == crate::unit::Ready::Notify,
        };
        self.kernel.process_create(&spec).map_err(|e| SpawnError {
            reason: match e {
                KernelError::OutOfMemory => "out of memory",
                KernelError::NotFound => "executable not found",
                KernelError::Denied => "denied by kernel",
                KernelError::Invalid => "invalid process spec",
            },
        })
    }

    fn kill(&mut self, pid: Pid) {
        self.kernel.process_kill(pid);
    }

    fn now_ms(&self) -> u64 {
        self.kernel.now_ms()
    }

    fn connect(&mut self, client: Pid, endpoint: &str, owner: Pid) {
        match self.kernel.channel_pair() {
            Ok((a, b)) => {
                let ok = self.kernel.handle_install(client, endpoint, a).is_ok()
                    && self.kernel.handle_install(owner, endpoint, b).is_ok();
                if !ok {
                    self.kernel.handle_close(a);
                    self.kernel.handle_close(b);
                    self.kernel.reply_error(client, endpoint, DenyReason::Unavailable);
                }
            }
            Err(_) => self.kernel.reply_error(client, endpoint, DenyReason::Unavailable),
        }
    }

    fn refuse(&mut self, client: Pid, endpoint: &str, reason: DenyReason) {
        self.kernel.reply_error(client, endpoint, reason);
    }
}

/// One iteration of init's main loop: drain messages, fire due timers, then
/// sleep until the next message or the next restart/readiness deadline.
pub fn step<K: Kernel>(sup: &mut Supervisor, plat: &mut KernelPlatform<K>) {
    while let Some(ev) = plat.poll() {
        sup.handle(ev, plat);
    }
    sup.tick(plat);
    let now = plat.now_ms();
    let timeout = sup.next_wakeup().map(|t| t.saturating_sub(now));
    plat.kernel_mut().wait(timeout);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::State;
    use crate::unit::Ready;
    use alloc::collections::VecDeque;

    #[derive(Default)]
    struct Fake {
        now: u64,
        next_pid: u64,
        next_handle: u64,
        created: Vec<ProcessSpec>,
        killed: Vec<Pid>,
        installs: Vec<(Pid, String, Handle)>,
        closed: Vec<Handle>,
        errors: Vec<(Pid, String, DenyReason)>,
        inbox: VecDeque<Message>,
        waits: Vec<Option<u64>>,
        fail_create: Option<KernelError>,
        fail_install_for: Option<Pid>,
    }
    impl Kernel for Fake {
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn process_create(&mut self, spec: &ProcessSpec) -> Result<Pid, KernelError> {
            if let Some(e) = self.fail_create {
                return Err(e);
            }
            self.created.push(spec.clone());
            self.next_pid += 1;
            Ok(self.next_pid)
        }
        fn process_kill(&mut self, pid: Pid) {
            self.killed.push(pid);
        }
        fn channel_pair(&mut self) -> Result<(Handle, Handle), KernelError> {
            self.next_handle += 2;
            Ok((self.next_handle - 1, self.next_handle))
        }
        fn handle_install(&mut self, pid: Pid, name: &str, h: Handle) -> Result<(), KernelError> {
            if self.fail_install_for == Some(pid) {
                return Err(KernelError::NotFound);
            }
            self.installs.push((pid, name.to_string(), h));
            Ok(())
        }
        fn handle_close(&mut self, h: Handle) {
            self.closed.push(h);
        }
        fn reply_error(&mut self, pid: Pid, endpoint: &str, reason: DenyReason) {
            self.errors.push((pid, endpoint.to_string(), reason));
        }
        fn recv(&mut self) -> Option<Message> {
            self.inbox.pop_front()
        }
        fn wait(&mut self, timeout_ms: Option<u64>) {
            self.waits.push(timeout_ms);
        }
    }

    #[test]
    fn spec_carries_kernel_caps_only_and_readiness_flag() {
        let mut u = Unit::new("netd", "/sys/netd");
        u.args = vec!["-q".to_string()];
        u.caps = vec![
            "ipc:devmgr".to_string(),
            "mem:dma:nic0".to_string(),
            "irq:11".to_string(),
            "io:0x3f8".to_string(),
            "weird".to_string(),
        ];
        u.ready = Ready::Notify;
        let mut p = KernelPlatform::new(Fake::default());
        let pid = p.spawn(&u).unwrap();
        let spec = &p.kernel().created[0];
        assert_eq!(pid, 1);
        assert_eq!(spec.path, "/sys/netd");
        assert!(spec.notify_ready);
        assert_eq!(
            spec.caps,
            [
                Cap::Mem("dma:nic0".into()),
                Cap::Irq("11".into()),
                Cap::Io("0x3f8".into()),
                Cap::Other("weird".into())
            ]
        );
    }

    #[test]
    fn kernel_errors_map_to_spawn_errors() {
        let mut k = Fake::default();
        k.fail_create = Some(KernelError::NotFound);
        let mut p = KernelPlatform::new(k);
        let e = p.spawn(&Unit::new("x", "/nope")).unwrap_err();
        assert_eq!(e.reason, "executable not found");
    }

    #[test]
    fn connect_installs_both_channel_ends() {
        let mut p = KernelPlatform::new(Fake::default());
        p.connect(7, "print.socket", 9);
        let k = p.kernel();
        assert_eq!(k.installs.len(), 2);
        assert_eq!((k.installs[0].0, k.installs[1].0), (7, 9));
        assert_ne!(k.installs[0].2, k.installs[1].2);
        assert!(k.errors.is_empty());
    }

    #[test]
    fn failed_connect_closes_handles_and_errors_the_client() {
        let mut k = Fake::default();
        k.fail_install_for = Some(9);
        let mut p = KernelPlatform::new(k);
        p.connect(7, "e", 9);
        let k = p.kernel();
        assert_eq!(k.closed.len(), 2);
        assert_eq!(k.errors, [(7, "e".to_string(), DenyReason::Unavailable)]);
    }

    #[test]
    fn step_translates_messages_and_sleeps_until_next_deadline() {
        let mut u = Unit::new("db", "/sys/db");
        u.ready = Ready::Notify;
        u.ready_timeout_ms = 300;
        let mut sup = Supervisor::new(vec![u]).unwrap();
        let mut plat = KernelPlatform::new(Fake::default());
        sup.boot(&mut plat);
        let pid = sup.pid_of("db").unwrap();

        step(&mut sup, &mut plat);
        assert_eq!(plat.kernel().waits, [Some(300)]);

        plat.kernel_mut().now = 100;
        plat.kernel_mut().inbox.push_back(Message::Ready { pid });
        step(&mut sup, &mut plat);
        assert!(matches!(sup.state_of("db"), Some(State::Running { .. })));
        assert_eq!(plat.kernel().waits.last(), Some(&None));
    }

    #[test]
    fn step_routes_connect_requests() {
        let mut owner = Unit::new("printd", "/sys/printd");
        owner.endpoints = vec!["print.socket".to_string()];
        let mut client = Unit::new("client", "/bin/client");
        client.caps = vec!["ipc:print.socket".to_string()];
        let mut sup = Supervisor::new(vec![owner, client]).unwrap();
        let mut plat = KernelPlatform::new(Fake::default());
        sup.boot(&mut plat);
        let c = sup.pid_of("client").unwrap();
        let o = sup.pid_of("printd").unwrap();
        plat.kernel_mut()
            .inbox
            .push_back(Message::Connect { client: c, endpoint: "print.socket".into() });
        step(&mut sup, &mut plat);
        let installed: Vec<Pid> = plat.kernel().installs.iter().map(|i| i.0).collect();
        assert_eq!(installed, [c, o]);
    }
}
