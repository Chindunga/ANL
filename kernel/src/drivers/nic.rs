//! The kernel's side of the user-mode Ethernet driver. The driver (a signed
//! ring-3 program) owns the hardware; frames cross to the TCP/IP stack in a
//! mailbox in the driver's DMA memory (layout: `abi/syscall.rs`, module `nic`).
//! Everything the driver writes into the mailbox is untrusted: indices are
//! clamped, lengths are checked, and the mailbox is only touched while the
//! driver's grant exists, so a dead driver can never leave a dangling pointer.
use crate::udrv::nic_with;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::proc::sysabi::nic::*;

pub fn ip_str(a: &[u8; 4]) -> String { format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3]) }
pub fn mac_str(m: &[u8; 6]) -> String { format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5]) }

use super::mmio::{self, rd32 as r32, wr32 as w32};

pub struct UserNic {
    pub mac: [u8; 6],
    pub rx_packets: u64,
    pub tx_packets: u64,
}

impl UserNic {
    pub fn new(mac: [u8; 6]) -> UserNic { UserNic { mac, rx_packets: 0, tx_packets: 0 } }

    pub fn link_up(&self) -> bool { nic_with(|b| r32(b, O_READY) == 1 && r32(b, O_LINK) & 1 != 0).unwrap_or(false) }
    pub fn speed(&self) -> u32 { nic_with(|b| match r32(b, O_SPEED) { 10 => 10, 100 => 100, _ => 1000 }).unwrap_or(0) }
    /// Seconds-scale liveness counter written by the driver.
    pub fn heartbeat(&self) -> u32 { nic_with(|b| r32(b, O_HEARTBEAT)).unwrap_or(0) }

    pub fn send(&mut self, pkt: &[u8]) {
        let sent = nic_with(|b| {
            let (prod, cons) = (r32(b, O_TX_PROD), r32(b, O_TX_CONS));
            if prod.wrapping_sub(cons) >= SLOTS { return false; } // full, or a bogus index: drop
            let slot = b + (TX_AT + (prod % SLOTS) as usize * SLOT_BYTES) as u64;
            let len = pkt.len().min(1514);
            mmio::put(slot, 8, &pkt[..len]);
            w32(slot, 0, len as u32);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            w32(b, O_TX_PROD, prod.wrapping_add(1));
            true
        }).unwrap_or(false);
        if sent {
            self.tx_packets += 1;
            // The driver may be asleep (it sleeps long once its interrupt works): wake it for the frame.
            if let Some(pid) = crate::udrv::nic_pid() { crate::proc::nudge(pid); }
        }
    }

    pub fn recv(&mut self) -> Option<Vec<u8>> {
        let p = nic_with(|b| {
            let (prod, cons) = (r32(b, O_RX_PROD), r32(b, O_RX_CONS));
            if prod == cons { return None; }
            if prod.wrapping_sub(cons) > SLOTS { w32(b, O_RX_CONS, prod); return None; } // bogus: resynchronise
            let slot = b + (RX_AT + (cons % SLOTS) as usize * SLOT_BYTES) as u64;
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            let len = r32(slot, 0) as usize;
            let pkt = (14..=MAX_FRAME).contains(&len).then(|| mmio::bytes(slot, 8, len));
            w32(b, O_RX_CONS, cons.wrapping_add(1));
            Some((pkt, prod.wrapping_sub(cons) == SLOTS))
        }).flatten();
        let (p, was_full) = p?;
        // The driver left frames in the adapter for want of room, and sleeps: nothing else tells it to go on.
        if was_full { if let Some(pid) = crate::udrv::nic_pid() { crate::proc::nudge(pid); } }
        if p.is_some() { self.rx_packets += 1; }
        p
    }
}
