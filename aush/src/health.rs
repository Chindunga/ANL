//! Settings > Status (roadmap 11.3): one line each for the network, storage, updates and backups, with what to
//! do when something needs attention. Read-only: it changes nothing and needs no rights.

use crate::{calls, human, Host, Session};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::BlockDevice;
use aurora_gfx::{intl::zones::Zone, provider::{Health, UpdateNote}};

/// Less free space than this share of the disk (percent) needs a look, less than `FULL_PCT` is a problem.
const LOW_PCT: u64 = 15;
const FULL_PCT: u64 = 5;

fn row(area: &str, level: u8, state: impl Into<String>, fix: &str) -> Health {
    Health { area: area.to_string(), level, state: state.into(), fix: fix.to_string() }
}

/// What `net` says, as one status line: the link and the address, or why there is none.
pub fn network(lines: &[String]) -> Health {
    let plain = |l: &String| l.chars().filter(|c| *c as u32 >= 0x20).collect::<String>();
    let lines: Vec<String> = lines.iter().map(plain).collect();
    let Some(head) = lines.first() else { return row("Network", 1, "no answer from the network service", "Run `services` in Terminal to see whether netd is running") };
    if head.contains("no supported network adapter") { return row("Network", 1, "no network adapter", "Connect a supported Ethernet adapter (see `drivers`)"); }
    if head.contains("link down") { return row("Network", 2, "cable unplugged or link down", "Check the cable and the switch port; the address comes back by itself"); }
    match lines.iter().find(|l| l.trim_start().starts_with("inet ")) {
        Some(l) if l.contains("none") => row("Network", 2, "connected, but no address (DHCP failed)", "Check the router's DHCP service, then run `net` again"),
        Some(l) => {
            let addr = l.split_whitespace().nth(1).unwrap_or("?");
            row("Network", 0, format!("connected, address {}", addr), "")
        }
        None => row("Network", 1, head.trim().to_string(), "Run `net` in Terminal for details"),
    }
}

/// Free space on the system disk, and how many damaged files were on it when all were last read.
pub fn storage(free: u64, total: u64, damaged: u32) -> Health {
    let pct = if total == 0 { 0 } else { free * 100 / total };
    let state = format!("{} free of {} ({}%)", human(free), human(total), pct);
    if damaged > 0 { return row("Storage", 2, format!("{damaged} damaged file(s); {state}"), "`check files` (admin) names them; a backup may have them as they were"); }
    if pct < FULL_PCT { row("Storage", 2, state, "Almost full: delete or move large files (`tree` shows sizes), then empty Trash") }
    else if pct < LOW_PCT { row("Storage", 1, state, "Getting full: remove files you no longer need") }
    else { row("Storage", 0, state, "") }
}

/// Installed apps with a newer version in the catalogue.
pub fn updates(pending: &[String], installed: usize, server: Option<UpdateNote>) -> Health {
    match pending.len() {
        0 if server.as_ref().is_some_and(|s| s.trouble) => { let s = server.unwrap_or_default(); row("Updates", 1, format!("{}: {}", s.server, s.state), "Run `pkg check` to have the server asked again") }
        0 => row("Updates", 0, format!("{} installed app(s) up to date", installed), ""),
        n => row("Updates", 1, format!("{} update(s) ready: {}", n, pending.join(", ")), "Open Software and choose Update, or run `pkg update`"),
    }
}

/// The backup service: set up or not, when it last ran, whether it can run.
pub fn backups(configured: bool, unlocked: bool, connected: bool, every_min: u64, last: u64, now: u64, zone: Zone) -> Health {
    if !configured { return row("Backup", 1, "not set up", "Connect a disk and turn them on in Backups (admin)"); }
    let ago = if last == 0 { String::from("never ran") } else { format!("last ran {}", crate::backup::when(last, zone)) };
    if !connected { return row("Backup", 2, format!("backup disk not connected; {}", ago), "Connect the backup disk; the next backup runs by itself"); }
    if !unlocked { return row("Backup", 1, format!("waiting for the admin to sign in; {}", ago), "Sign in as the admin once to open the backup key"); }
    let overdue = every_min > 0 && now > last + 2 * every_min * 60;
    if overdue && last != 0 { return row("Backup", 2, format!("overdue; {}", ago), "Back up now in Backups: it says what is in the way"); }
    row("Backup", 0, format!("every {} min; {}", every_min, ago), "")
}

impl<D: BlockDevice, H: Host> Session<D, H> {
    pub fn health_rows(&mut self) -> Vec<Health> {
        let net = self.host.hardware(calls::NET, &[]);
        let u = self.fs.usage();
        let bs = aurafs::BLOCK as u64;
        let rows = self.software_rows();
        let pending: Vec<String> = rows.iter().filter(|r| r.update && r.installed.is_some()).map(|r| r.name.clone()).collect();
        let installed = rows.iter().filter(|r| r.installed.is_some()).count();
        let damaged = self.rounds.damaged();
        let b = &self.backup;
        let (configured, unlocked, every, last) = (b.configured(), b.unlocked(), b.every, b.last);
        let connected = configured && self.backup_mount().is_some();
        alloc::vec![
            network(&net),
            storage(u.free_blocks * bs, u.blocks * bs, damaged),
            updates(&pending, installed, self.update_note()),
            backups(configured, unlocked, connected, every, last, self.host.epoch(), self.host.zone()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn network_lines_become_one_status_with_a_fix() {
        let up = vec![String::from("\u{5}eth0  e1000  link up 1000 Mb/s"), String::from("  inet     10.0.2.15/24  DHCP from 10.0.2.2")];
        let h = network(&up);
        assert_eq!((h.level, h.state.as_str()), (0, "connected, address 10.0.2.15/24"));
        assert!(h.fix.is_empty());
        let down = vec![String::from("eth0  e1000  link down 0 Mb/s")];
        assert_eq!(network(&down).level, 2);
        assert!(!network(&down).fix.is_empty());
        let no_lease = vec![String::from("eth0 link up"), String::from("  inet     none (DHCP failed)")];
        assert!(network(&no_lease).state.contains("DHCP failed"));
        assert_eq!(network(&[String::from("no supported network adapter")]).level, 1);
        assert_eq!(network(&[]).level, 1);
    }

    #[test]
    fn storage_levels_follow_free_share() {
        assert_eq!(storage(50, 100, 0).level, 0);
        assert_eq!(storage(10, 100, 0).level, 1);
        assert_eq!(storage(2, 100, 0).level, 2);
        assert!(storage(2, 100, 0).fix.contains("delete"));
        assert_eq!(storage(0, 0, 0).level, 2);
        let d = storage(50, 100, 3);
        assert!(d.level == 2 && d.state.starts_with("3 damaged file(s); ") && d.fix.contains("check files"));
    }

    #[test]
    fn updates_and_backups_explain_what_to_do() {
        assert_eq!(updates(&[], 3, None).level, 0);
        let gone = |trouble| Some(UpdateNote { server: "here".into(), state: "no answer".into(), trouble, auto: "off".into() });
        assert_eq!((updates(&[], 3, gone(false)).level, updates(&[], 3, gone(true)).state.as_str()), (0, "here: no answer"));
        let u = updates(&[String::from("notes")], 3, gone(true));
        assert!(u.state.contains("notes") && u.fix.contains("pkg update"));
        assert!(backups(false, false, false, 0, 0, 0, Zone::fixed(0)).fix.contains("in Backups"));
        assert_eq!(backups(true, true, false, 60, 100, 200, Zone::fixed(0)).level, 2);
        assert_eq!(backups(true, false, true, 60, 100, 200, Zone::fixed(0)).level, 1);
        assert_eq!(backups(true, true, true, 60, 1000, 1000 + 3 * 3600, Zone::fixed(0)).level, 2);
        assert_eq!(backups(true, true, true, 60, 1000, 1000 + 600, Zone::fixed(0)).level, 0);
    }
}
