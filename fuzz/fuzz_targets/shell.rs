//! Lines typed at the shell (it runs inside the kernel, so a panic there stops the machine): each input is
//! a few lines run as alice, the first byte choosing whether the admin runs them instead.
#![no_main]
use aurafs::{AuraFs, RamDisk};
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

struct Host;
impl aush::Host for Host {
    fn uptime_ms(&self) -> u64 { 61_000 }
    fn clock_text(&self) -> String { "Sunday 29 November 2026, 14:05".into() }
    fn mem(&self) -> aush::MemInfo { aush::MemInfo { heap_used: 1 << 20, heap_total: 64 << 20, phys: 900 << 20 } }
    fn sys(&self) -> Vec<(String, String)> { vec![] }
    fn boot_log(&self) -> Vec<String> { vec![] }
}

fn template() -> &'static Vec<u8> {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    T.get_or_init(|| {
        aush::users::set_cost(aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 });
        let mut fs = AuraFs::format(RamDisk::new(2048), "Fuzz", 1, 1).unwrap();
        aush::seed::populate_fixture(&mut fs).unwrap();
        fs.into_device().into_bytes()
    })
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 2048 { return; }
    let disk = RamDisk::from_bytes(template().clone());
    let Ok(fs) = AuraFs::mount(disk, 2) else { return };
    let user = if data[0] & 1 == 1 { "admin" } else { "alice" };
    let mut s = aush::Session::new(fs, Host, user);
    for line in String::from_utf8_lossy(&data[1..]).lines().take(8) {
        let first = line.split_whitespace().next().unwrap_or("");
        // Commands that only wait, or that change the account the rest of the input runs as.
        if matches!(first, "sleep" | "wait" | "power" | "off" | "restart" | "lock" | "become" | "su") { continue; }
        let _ = s.exec(line);
    }
});
