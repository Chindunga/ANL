//! Runtime power management of single devices (protocol 3): which device sleeps, and after how long.
//!
//! The kernel announces each PCI device it knows ([`wire::EV_DEVICE`]: its parent, `DS_*` flags and class) and
//! carries out decisions ([`wire::OUT_DEVICE`]), answering with what it read back ([`wire::EV_DEVICE_ACK`]).
//! Every decision is made here:
//! - a device no driver claimed, with PCI power management, goes to D3hot;
//! - a sound controller (class 0403) with PCI power management is suspended after a quiet spell, shorter on
//!   battery;
//! - bridges, displays, host and ISA parts and SMBus controllers stay on: the firmware, the screen and the
//!   chipset need them;
//! - with runtime device power management off (the policy), suspended devices come back and nothing idles.
//!
//! A decision the kernel did not answer is sent again after [`wire::PROVIDER_DEADLINE_MS`], up to
//! [`wire::PROVIDER_TRIES`] times; then the device is marked failed until the decision changes.
use crate::wire;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Quiet time before a sound controller sleeps.
pub const AUDIO_IDLE_AC_MS: u32 = 30_000;
pub const AUDIO_IDLE_BATTERY_MS: u32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevAction {
    /// To D3hot now.
    Suspend,
    /// Back to D0.
    Resume,
    /// Suspend after this many ms without use; 0: never.
    Idle(u32),
}

impl DevAction {
    pub fn wire(self) -> (u64, u64) {
        match self { DevAction::Suspend => (wire::DEV_SUSPEND, 0), DevAction::Resume => (wire::DEV_RESUME, 0), DevAction::Idle(ms) => (wire::DEV_IDLE, ms as u64) }
    }
    pub fn text(self) -> String {
        match self {
            DevAction::Suspend => String::from("suspend (D3hot)"),
            DevAction::Resume => String::from("keep on (D0)"),
            DevAction::Idle(0) => String::from("never idle-suspend"),
            DevAction::Idle(ms) => format!("suspend after {} s without use", ms / 1000),
        }
    }
}

/// What powerd decides for one device, from its flags, the policy's runtime-PM switch and the power source.
/// None: nothing to ask (the device stays as it is).
pub fn decide(flags: u64, runtime_pm: bool, on_battery: bool) -> Option<DevAction> {
    let (class, sub) = wire::ds_class(flags);
    let pm = flags & wire::DS_PM != 0;
    let keep_on = flags & wire::DS_BRIDGE != 0 || matches!(class, 0x03 | 0x06) || (class, sub) == (0x0C, 0x05);
    if keep_on || !pm { return None; }
    let unclaimed = flags & wire::DS_UNCLAIMED != 0;
    let audio = (class, sub) == (0x04, 0x03);
    if !runtime_pm {
        if unclaimed && flags & wire::DS_SUSPENDED != 0 { return Some(DevAction::Resume); }
        if audio && !unclaimed { return Some(DevAction::Idle(0)); }
        return None;
    }
    if unclaimed { return Some(DevAction::Suspend); }
    if audio { return Some(DevAction::Idle(if on_battery { AUDIO_IDLE_BATTERY_MS } else { AUDIO_IDLE_AC_MS })); }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevResult { Pending, Applied, Refused(u64), Failed }

#[derive(Clone, Debug)]
pub struct Dev {
    pub id: u32,
    pub flags: u64,
    pub name: String,
    pub want: Option<DevAction>,
    pub token: u64,
    /// When it is sent again, if no answer came.
    pub due_at: u64,
    pub tries: u32,
    pub result: DevResult,
    /// `DS_*` flags the kernel read back with its last answer.
    pub observed: u64,
}

/// A decision to send: (device id, request id, action).
pub type Send = (u32, u64, DevAction);

#[derive(Default)]
pub struct DevicePm {
    devs: Vec<Dev>,
    next_token: u64,
    pub refused_acks: u64,
}

impl DevicePm {
    pub fn new(seed: u64) -> Self { DevicePm { devs: Vec::new(), next_token: seed.max(1) << 20, refused_acks: 0 } }

    pub fn devices(&self) -> &[Dev] { &self.devs }

    fn token(&mut self) -> u64 { self.next_token += 1; self.next_token }

    /// A device announced (or announced again with new flags, when a driver went away). Returns what to send.
    pub fn device(&mut self, now: u64, id: u32, flags: u64, name: &str, runtime_pm: bool, on_battery: bool) -> Option<Send> {
        match self.devs.iter().position(|d| d.id == id) {
            Some(i) => {
                let d = &mut self.devs[i];
                d.flags = flags;
                d.observed = flags;
                // Carried out once, and no longer so (a driver had it in between): to be decided afresh.
                let undone = if flags & wire::DS_SUSPENDED == 0 { DevAction::Suspend } else { DevAction::Resume };
                if d.want == Some(undone) && d.result != DevResult::Pending { d.want = None; }
            }
            None => {
                if self.devs.len() >= wire::DEVICES_MAX { return None; }
                self.devs.push(Dev { id, flags, name: String::from(name), want: None, token: 0, due_at: 0, tries: 0, result: DevResult::Applied, observed: flags });
            }
        }
        let i = self.devs.iter().position(|d| d.id == id)?;
        self.plan_one(now, i, runtime_pm, on_battery)
    }

    fn plan_one(&mut self, now: u64, i: usize, runtime_pm: bool, on_battery: bool) -> Option<Send> {
        let d = &self.devs[i];
        // Asleep: as the kernel last read it back, or on its way there. (The flags are from when it was announced.)
        let asleep = d.observed & wire::DS_SUSPENDED != 0 || d.want == Some(DevAction::Suspend);
        let want = decide(d.flags & !wire::DS_SUSPENDED | if asleep { wire::DS_SUSPENDED } else { 0 }, runtime_pm, on_battery);
        if want == d.want { return None; }
        let Some(a) = want else {
            let d = &mut self.devs[i];
            // A device can leave our policy while an older request is in flight.
            // Retire it so a late ACK cannot override the new observation.
            d.want = None;
            d.token = 0;
            d.due_at = 0;
            d.tries = 0;
            d.result = DevResult::Applied;
            return None;
        };
        let token = self.token();
        let d = &mut self.devs[i];
        d.want = Some(a);
        d.token = token; d.due_at = now + wire::PROVIDER_DEADLINE_MS; d.tries = 1; d.result = DevResult::Pending;
        Some((d.id, token, a))
    }

    /// The policy changed (runtime PM switch or power source): decisions that differ now.
    pub fn replan(&mut self, now: u64, runtime_pm: bool, on_battery: bool) -> Vec<Send> {
        (0..self.devs.len()).filter_map(|i| self.plan_one(now, i, runtime_pm, on_battery)).collect()
    }

    /// The kernel's answer. False: an answer to nothing pending (refused and counted).
    pub fn ack(&mut self, now: u64, id: u32, token: u64, result: u64, observed: u64) -> bool {
        let Some(d) = self.devs.iter_mut().find(|d| d.id == id && d.token == token && d.result == DevResult::Pending) else {
            self.refused_acks += 1;
            return false;
        };
        if result == wire::PROV_BUSY {
            // Too much was asked of the kernel at once: nothing was done, so the decision stays, and goes out again.
            d.due_at = now + wire::BUSY_RETRY_MS;
            d.tries = 0;
            return true;
        }
        d.observed = observed;
        d.result = if result == wire::PROV_OK { DevResult::Applied } else { DevResult::Refused(result) };
        true
    }

    /// Decisions whose answer is overdue: sent again, or marked failed after the last try.
    pub fn due(&mut self, now: u64) -> Vec<Send> {
        let mut out = Vec::new();
        for d in self.devs.iter_mut().filter(|d| d.result == DevResult::Pending) {
            if now < d.due_at { continue; }
            if d.tries >= wire::PROVIDER_TRIES { d.result = DevResult::Failed; continue; }
            d.tries += 1; d.due_at = now + wire::PROVIDER_DEADLINE_MS;
            if let Some(a) = d.want { out.push((d.id, d.token, a)); }
        }
        out
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.devs.iter().filter(|d| d.result == DevResult::Pending).map(|d| d.due_at).min()
    }

    /// Status lines: one per device with a decision.
    pub fn lines(&self) -> Vec<String> {
        self.devs.iter().filter_map(|d| {
            let a = d.want?;
            let r = match &d.result {
                DevResult::Pending => String::from("waiting for the kernel"),
                DevResult::Applied => String::from(if d.observed & wire::DS_SUSPENDED != 0 { "applied, in D3hot" } else { "applied" }),
                DevResult::Refused(c) => format!("refused ({})", result_name(*c)),
                DevResult::Failed => String::from("no answer after 3 tries"),
            };
            Some(format!("devpm      {}: {}: {}", d.name, a.text(), r))
        }).collect()
    }
}

pub fn result_name(r: u64) -> &'static str {
    match r {
        wire::PROV_OK => "ok", wire::PROV_UNSUPPORTED => "unsupported", wire::PROV_INVALID => "invalid", wire::PROV_HARDWARE => "hardware",
        wire::PROV_VERIFY => "state did not change", wire::PROV_BUSY => "busy, asked again soon", _ => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(class: u8, sub: u8, f: u64) -> u64 { f | wire::ds_class_bits(class, sub) }

    #[test]
    fn unclaimed_devices_sleep_and_core_parts_stay_on() {
        let nic = flags(0x02, 0x00, wire::DS_PM | wire::DS_UNCLAIMED);
        assert_eq!(decide(nic, true, false), Some(DevAction::Suspend));
        // Without PCI PM nothing can be done.
        assert_eq!(decide(flags(0x02, 0x00, wire::DS_UNCLAIMED), true, false), None);
        // Display, bridge, host, SMBus: never.
        for (c, s) in [(0x03, 0x00), (0x06, 0x00), (0x06, 0x04), (0x0C, 0x05)] {
            assert_eq!(decide(flags(c, s, wire::DS_PM | wire::DS_UNCLAIMED), true, false), None, "{:02x}{:02x}", c, s);
        }
        assert_eq!(decide(flags(0x02, 0x00, wire::DS_PM | wire::DS_UNCLAIMED | wire::DS_BRIDGE), true, false), None);
        // A claimed NIC is its driver's business.
        assert_eq!(decide(flags(0x02, 0x00, wire::DS_PM), true, false), None);
    }

    #[test]
    fn audio_idles_shorter_on_battery_and_policy_off_wakes() {
        let hda = flags(0x04, 0x03, wire::DS_PM | wire::DS_CONTRACT);
        assert_eq!(decide(hda, true, false), Some(DevAction::Idle(AUDIO_IDLE_AC_MS)));
        assert_eq!(decide(hda, true, true), Some(DevAction::Idle(AUDIO_IDLE_BATTERY_MS)));
        assert_eq!(decide(hda, false, true), Some(DevAction::Idle(0)));
        let asleep = flags(0x02, 0x00, wire::DS_PM | wire::DS_UNCLAIMED | wire::DS_SUSPENDED);
        assert_eq!(decide(asleep, false, false), Some(DevAction::Resume));
    }

    #[test]
    fn decisions_are_sent_once_answered_retried_and_replanned() {
        let mut m = DevicePm::new(7);
        let nic = flags(0x02, 0x00, wire::DS_PM | wire::DS_UNCLAIMED);
        let hda = flags(0x04, 0x03, wire::DS_PM);
        let (id, t1, a) = m.device(0, 0x20, nic, "00:04.0", true, false).unwrap();
        assert_eq!((id, a), (0x20, DevAction::Suspend));
        let (_, t2, _) = m.device(0, 0x28, hda, "00:05.0 hda", true, false).unwrap();
        // The same device again with the same flags, while the kernel is at it: nothing new.
        assert!(m.device(10, 0x20, nic, "00:04.0", true, false).is_none());
        assert!(m.ack(1, 0x20, t1, wire::PROV_OK, nic | wire::DS_SUSPENDED));
        // Awake again, since a driver had it: back to sleep.
        let (_, t1, a) = m.device(11, 0x20, nic, "00:04.0", true, false).unwrap();
        assert_eq!(a, DevAction::Suspend);
        assert!(m.ack(12, 0x20, t1, wire::PROV_OK, nic | wire::DS_SUSPENDED));
        assert!(m.device(13, 0x20, nic | wire::DS_SUSPENDED, "00:04.0", true, false).is_none());
        // A second answer, or one with a wrong token, is refused.
        assert!(!m.ack(1, 0x20, t1, wire::PROV_OK, 0));
        assert!(!m.ack(1, 0x28, t1, wire::PROV_OK, 0));
        assert_eq!(m.refused_acks, 2);
        // The sound card's decision goes unanswered: sent again, then failed.
        assert!(m.due(1000).is_empty());
        assert_eq!(m.due(wire::PROVIDER_DEADLINE_MS).len(), 1);
        assert_eq!(m.due(2 * wire::PROVIDER_DEADLINE_MS).len(), 1);
        assert!(m.due(3 * wire::PROVIDER_DEADLINE_MS).is_empty());
        assert!(m.lines().iter().any(|l| l.contains("00:05.0 hda") && l.contains("no answer")));
        let _ = t2;
        // Policy off: what was put to sleep here comes back, without the kernel announcing it again; on: it sleeps again.
        let r = m.replan(19_000, false, false);
        assert_eq!(r.iter().map(|s| (s.0, s.2)).collect::<Vec<_>>(), [(0x20, DevAction::Resume), (0x28, DevAction::Idle(0))]);
        assert!(m.ack(19_001, 0x20, r[0].1, wire::PROV_OK, nic) && m.ack(19_001, 0x28, r[1].1, wire::PROV_OK, hda));
        assert!(m.replan(19_002, false, false).is_empty());
        // Off again before the kernel has done it: the way back follows.
        assert_eq!(m.replan(19_500, true, false).len(), 2);
        assert_eq!(m.replan(19_501, false, false).iter().map(|s| s.2).collect::<Vec<_>>(), [DevAction::Resume, DevAction::Idle(0)]);
        assert_eq!(m.replan(19_502, true, false).len(), 2);
        // On battery the sound card idles sooner; the NIC's decision does not change.
        let r = m.replan(20_000, true, true);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].2, DevAction::Idle(AUDIO_IDLE_BATTERY_MS));
        // Policy off: the suspended NIC comes back, the sound card never idles.
        let flags_now = nic | wire::DS_SUSPENDED;
        assert_eq!(m.device(21_000, 0x20, flags_now, "00:04.0", false, true).map(|s| s.2), Some(DevAction::Resume));
        assert!(m.lines().iter().any(|l| l.contains("00:04.0") && l.contains("keep on")));
    }

    #[test]
    fn claiming_a_device_retires_a_pending_suspend() {
        let mut m = DevicePm::new(1);
        let claimed = flags(0x02, 0x00, wire::DS_PM);
        let unclaimed = claimed | wire::DS_UNCLAIMED;
        let (_, old, action) = m.device(0, 0x20, unclaimed, "nic", true, false).unwrap();
        assert_eq!(action, DevAction::Suspend);
        assert!(m.device(1, 0x20, claimed, "nic", true, false).is_none());
        assert_eq!(m.next_deadline(), None);
        assert!(!m.ack(2, 0x20, old, wire::PROV_OK, unclaimed | wire::DS_SUSPENDED));
        assert_eq!(m.devices()[0].observed, claimed);
        let (_, fresh, action) = m.device(3, 0x20, unclaimed, "nic", true, false).unwrap();
        assert_ne!(fresh, old);
        assert_eq!(action, DevAction::Suspend);
    }

    #[test]
    fn device_table_is_bounded() {
        let mut m = DevicePm::new(1);
        let nic = flags(0x02, 0x00, wire::DS_PM | wire::DS_UNCLAIMED);
        for i in 0..(wire::DEVICES_MAX as u32 + 10) { let _ = m.device(0, i, nic, "x", true, false); }
        assert_eq!(m.devices().len(), wire::DEVICES_MAX);
    }

    /// More devices than the kernel takes on in a second: the ones it was too busy for are asked about again.
    #[test]
    fn a_busy_kernel_is_asked_again() {
        let mut m = DevicePm::new(1);
        let nic = flags(0x02, 0x00, wire::DS_PM | wire::DS_UNCLAIMED);
        let (_, t, _) = m.device(1000, 0x20, nic, "nic", true, false).unwrap();
        for i in 0..10 {
            let now = 1000 + i * wire::BUSY_RETRY_MS;
            assert!(m.ack(now, 0x20, t, wire::PROV_BUSY, 0));
            assert!(m.due(now + wire::BUSY_RETRY_MS - 1).is_empty());
            assert_eq!(m.due(now + wire::BUSY_RETRY_MS), [(0x20, t, DevAction::Suspend)]);
        }
        assert!(m.ack(20_000, 0x20, t, wire::PROV_OK, nic | wire::DS_SUSPENDED));
        assert_eq!(m.devices()[0].result, DevResult::Applied);
    }
}
