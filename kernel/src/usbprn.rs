//! Printers on USB: the kernel tells the print service (`printd`) which are there, and introduces it to the driver of one.
//!
//! The driver of a USB controller lists the printers on its bus in its mailbox (`sysabi::usb::PRN_AT`). When `printd` wants to
//! speak with one, the kernel makes a channel between the two and gives the driver its end. What goes through it the kernel
//! does not see: documents go from the one process to the other. A driver can make no channel itself, and has none but these.
use crate::printport::{self, ipc};
use crate::proc::{self, sysabi::usb::*};
use crate::uusb::Host;
use crate::{chan, udrv};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};

pub type Entry = [u8; PRN_BYTES];
type Bdf = (u8, u8, u8);

/// A printer that is there: its number, which no other gets, its controller and the pid of the driver, and its entry.
struct There { no: u32, bdf: Bdf, pid: u32, slot: u32, entry: Entry }

#[derive(Default)]
pub struct Printers {
    there: Vec<There>,
    last: u32,
    /// The `printd` that was told of them.
    told: u32,
    /// Those people heard of: (`P_IDS`, `P_TAG`). After a sleep the same ones are found anew.
    known: Vec<(u32, u32)>,
}

/// A printer that was plugged in, for whoever is at the screen.
pub struct Plugged { pub ipp: bool, pub ids: u32, pub tag: u16, pub name: String }

fn word(e: &Entry, at: usize) -> u32 { u32::from_le_bytes([e[at], e[at + 1], e[at + 2], e[at + 3]]) }

impl Printers {
    /// One pass of the main loop. What is new is returned once.
    pub fn poll(&mut self, hosts: &mut [Host]) -> Vec<Plugged> {
        let mut new = Vec::new();
        let printd = printport::pid();
        let mut changed = printd != self.told;
        // (A controller that was taken out has its printers with it.)
        let had = self.there.len();
        self.there.retain(|p| hosts.iter().any(|h| h.bdf == p.bdf));
        changed |= self.there.len() != had;
        for h in hosts {
            let Some((pid, now)) = h.printers_changed() else { continue };
            changed = true;
            let is = |p: &There, (slot, e): &(u32, Entry)| p.bdf == h.bdf && (p.pid, p.slot, &p.entry) == (pid, *slot, e);
            self.there.retain(|p| p.bdf != h.bdf || now.iter().any(|n| is(p, n)));
            for n in now {
                if self.there.iter().any(|p| is(p, &n)) { continue; }
                self.last += 1;
                let (slot, entry) = n;
                let (ids, tag) = (word(&entry, P_IDS), word(&entry, P_TAG));
                if !self.known.contains(&(ids, tag)) {
                    if self.known.len() >= 64 { self.known.remove(0); }
                    self.known.push((ids, tag));
                    let name = entry[P_NAME..P_NAME + P_NAME_BYTES].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
                    new.push(Plugged { ipp: word(&entry, P_WAY) == WAY_IPP, ids, tag: tag as u16, name });
                }
                self.there.push(There { no: self.last, bdf: h.bdf, pid, slot, entry });
            }
        }
        if changed && printd != 0 {
            let mut table = [[0u8; PRN_BYTES]; ipc::USB_PRINTERS];
            for (t, p) in table.iter_mut().zip(&self.there) {
                *t = p.entry;
                t[P_NO..P_NO + 4].copy_from_slice(&p.no.to_le_bytes());
            }
            if printport::usb_printers(&table) { self.told = printd; }
        }
        if let Some((seq, no)) = printport::line_wanted() { printport::line_made(seq, self.introduce(printd, no)); }
        new
    }

    /// Makes a channel between `printd` and the driver of a printer: `printd`'s end.
    fn introduce(&self, printd: u32, no: u32) -> Option<u32> {
        let p = self.there.iter().find(|p| p.no == no)?;
        let (mine, other) = chan::create(printd, printport::PRINT_UID).ok()?;
        let theirs = chan::give(printd, other, p.pid);
        if theirs.is_err() { let _ = chan::close(printd, other); }
        // (One at a time, and only for the driver whose table this was.)
        let told = theirs.ok().and_then(|theirs| {
            let told = udrv::usb_with(p.bdf, |u, _, pid| {
                let seq = crate::drivers::mmio::rd32(u, O_PRN_SEQ);
                if pid != p.pid || crate::drivers::mmio::rd32(u, O_PRN_TAKEN) != seq { return false; }
                crate::drivers::mmio::wr32(u, O_PRN_SLOT, p.slot);
                crate::drivers::mmio::wr32(u, O_PRN_LINE, theirs);
                fence(Ordering::SeqCst);
                crate::drivers::mmio::wr32(u, O_PRN_SEQ, seq.wrapping_add(1));
                true
            });
            if told != Some(true) { let _ = chan::close(p.pid, theirs); return None; }
            Some(())
        });
        if told.is_none() { let _ = chan::close(printd, mine); return None; }
        proc::nudge(p.pid);
        Some(mine)
    }
}
