//! IPMI platform-management driver (KCS system interface to the BMC), running in ring 3.
//!
//! The kernel starts it for a PCI IPMI interface (class 0C:07:01). It gets the interface's eight I/O ports and a
//! page of DMA memory for its sensor mailbox (`sysabi::sensor`). It asks the BMC who it is (Get Device ID), walks
//! the BMC's sensor data records (SDR) for the power-supply and fan sensors, and from then on reads each of them
//! once a second (Get Sensor Reading). Whatever changes, a power supply pulled out or put in, its input lost, a
//! fan stopped or replaced, goes into the mailbox table with the change counter raised; the kernel takes it from
//! there (and devd chooses the role of a part that arrived). No interrupts: KCS is polled.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd32, wr32, wr8};
use aurora_userland::sysabi::sensor::*;
use aurora_userland::*;
entry!(main);

// KCS status register bits and states, and its control codes.
const OBF: u32 = 1 << 0;
const IBF: u32 = 1 << 1;
const ST_IDLE: u32 = 0;
const ST_READ: u32 = 1;
const ST_WRITE: u32 = 2;
const WRITE_START: u32 = 0x61;
const WRITE_END: u32 = 0x62;
const READ_BYTE: u32 = 0x68;
const ABORT: u32 = 0x60;
// Network functions and commands.
const NETFN_SENSOR: u8 = 0x04;
const NETFN_APP: u8 = 0x06;
const NETFN_STORAGE: u8 = 0x0A;
const GET_DEVICE_ID: u8 = 0x01;
const GET_SENSOR_READING: u8 = 0x2D;
const RESERVE_SDR: u8 = 0x22;
const GET_SDR: u8 = 0x23;
// IPMI sensor types.
const SENSOR_FAN: u8 = 0x04;
const SENSOR_PSU: u8 = 0x08;

struct Kcs { data: u16, status: u16 }

impl Kcs {
    fn st(&self) -> u32 { drv::pio_read(self.status, 1).unwrap_or(0xFF) }
    fn state(&self) -> u32 { self.st() >> 6 & 3 }
    /// Waits for the BMC to take the last byte (IBF clear): a few spins, then 1 ms naps, 3 s at most.
    fn wait_ibf(&self) -> bool {
        let t0 = uptime_ms();
        let mut spins = 0;
        loop {
            if self.st() & IBF == 0 { return true; }
            if uptime_ms() - t0 > 3000 { return false; }
            spins += 1;
            if spins > 200 { sleep(1); }
        }
    }
    fn wait_obf(&self) -> bool {
        let t0 = uptime_ms();
        let mut spins = 0;
        loop {
            if self.st() & OBF != 0 { return true; }
            if uptime_ms() - t0 > 3000 { return false; }
            spins += 1;
            if spins > 200 { sleep(1); }
        }
    }
    fn clear_obf(&self) { if self.st() & OBF != 0 { let _ = drv::pio_read(self.data, 1); } }
    fn cmd(&self, v: u32) { drv::pio_write(self.status, 1, v); }
    fn put(&self, v: u8) { drv::pio_write(self.data, 1, v as u32); }

    /// Puts the interface back to idle after an error (the KCS abort sequence).
    fn abort(&self) {
        let _ = self.wait_ibf();
        self.clear_obf();
        self.cmd(ABORT);
        let _ = self.wait_ibf();
        self.clear_obf();
        self.put(0);
        let _ = self.wait_ibf();
        if self.state() == ST_READ && self.wait_obf() { let _ = drv::pio_read(self.data, 1); self.put(READ_BYTE as u8); let _ = self.wait_ibf(); }
        if self.wait_obf() { let _ = drv::pio_read(self.data, 1); }
    }

    /// One request (`req` = netfn<<2, cmd, data...) and its response (netfn<<2 | 4, cmd, completion code, data...).
    fn xfer(&self, req: &[u8], rsp: &mut [u8]) -> Option<usize> {
        let r = self.write(req).and_then(|_| self.read(rsp));
        if r.is_none() { self.abort(); }
        r
    }
    fn write(&self, req: &[u8]) -> Option<()> {
        if !self.wait_ibf() { return None; }
        self.clear_obf();
        self.cmd(WRITE_START);
        if !self.wait_ibf() || self.state() != ST_WRITE { return None; }
        self.clear_obf();
        let (last, body) = req.split_last()?;
        for &b in body {
            self.put(b);
            if !self.wait_ibf() || self.state() != ST_WRITE { return None; }
            self.clear_obf();
        }
        self.cmd(WRITE_END);
        if !self.wait_ibf() || self.state() != ST_WRITE { return None; }
        self.clear_obf();
        self.put(*last);
        Some(())
    }
    fn read(&self, rsp: &mut [u8]) -> Option<usize> {
        let mut n = 0;
        loop {
            if !self.wait_ibf() { return None; }
            match self.state() {
                ST_READ => {
                    if !self.wait_obf() { return None; }
                    let b = drv::pio_read(self.data, 1)? as u8;
                    if n < rsp.len() { rsp[n] = b; }
                    n += 1;
                    self.put(READ_BYTE as u8);
                }
                ST_IDLE => {
                    if !self.wait_obf() { return None; }
                    let _ = drv::pio_read(self.data, 1);
                    return Some(n.min(rsp.len()));
                }
                _ => return None,
            }
        }
    }

    /// A request by netfn and command: the response data after the completion code, if the BMC completed it.
    fn ask(&self, netfn: u8, cmd: u8, data: &[u8], out: &mut [u8]) -> Result<usize, u8> {
        let mut req = [0u8; 40];
        req[0] = netfn << 2;
        req[1] = cmd;
        let len = data.len().min(38);
        req[2..2 + len].copy_from_slice(&data[..len]);
        let mut rsp = [0u8; 48];
        let n = self.xfer(&req[..2 + len], &mut rsp).ok_or(0xFFu8)?;
        if n < 3 || rsp[0] >> 2 != netfn + 1 || rsp[1] != cmd { return Err(0xFE); }
        if rsp[2] != 0 { return Err(rsp[2]); }
        let m = (n - 3).min(out.len());
        out[..m].copy_from_slice(&rsp[3..3 + m]);
        Ok(m)
    }
}

/// One power-supply or fan sensor from the SDR.
#[derive(Clone, Copy)]
struct Sensor {
    number: u8, kind: u8,
    /// Linear conversion of a threshold reading: value = (m * raw + b * 10^bexp) * 10^rexp.
    m: i32, b: i32, rexp: i8, bexp: i8,
    name: [u8; NAME_BYTES], name_len: usize,
    state: u8, value: u32,
}

fn sext4(v: u8) -> i8 { if v & 8 != 0 { (v | 0xF0) as i8 } else { v as i8 } }
fn sext10(lo: u8, hi2: u8) -> i32 { let v = lo as i32 | ((hi2 as i32 >> 6) & 3) << 8; if v & 0x200 != 0 { v - 0x400 } else { v } }
fn pow10(e: i8) -> i64 { let mut v = 1i64; for _ in 0..e.unsigned_abs() { v *= 10; } v }

impl Sensor {
    fn convert(&self, raw: u8) -> u32 {
        let mut v = self.m as i64 * raw as i64;
        let b = self.b as i64;
        v += if self.bexp >= 0 { b * pow10(self.bexp) } else { b / pow10(self.bexp) };
        v = if self.rexp >= 0 { v * pow10(self.rexp) } else { v / pow10(self.rexp) };
        v.clamp(0, 1_000_000) as u32
    }
}

/// Walks the SDR repository for power-supply and fan sensors (full and compact records).
fn walk_sdr(k: &Kcs, out: &mut [Option<Sensor>; MAX]) -> usize {
    let mut res = [0u8; 4];
    let reservation = match k.ask(NETFN_STORAGE, RESERVE_SDR, &[], &mut res) { Ok(2..) => [res[0], res[1]], _ => [0, 0] };
    let (mut id, mut n, mut guard) = (0u16, 0usize, 0);
    while id != 0xFFFF && guard < 256 {
        guard += 1;
        // The record in pieces of 16 bytes: many BMCs refuse to send a whole record at once.
        let mut rec = [0u8; 64];
        let mut got = 0usize;
        let mut total = 5usize;
        let mut next = 0xFFFFu16;
        while got < total && got < 64 {
            let want = (total - got).min(16) as u8;
            let mut d = [0u8; 24];
            let q = [reservation[0], reservation[1], id as u8, (id >> 8) as u8, got as u8, want];
            let Ok(m) = k.ask(NETFN_STORAGE, GET_SDR, &q, &mut d) else { return n };
            if m < 3 { return n; }
            next = d[0] as u16 | (d[1] as u16) << 8;
            let piece = (m - 2).min(64 - got);
            rec[got..got + piece].copy_from_slice(&d[2..2 + piece]);
            got += piece;
            if got >= 5 { total = (5 + rec[4] as usize).min(64); }
            if piece == 0 { break; }
        }
        id = next;
        let (ty, stype) = (rec[3], rec[12]);
        let (kind, name_at) = match (ty, stype) {
            (0x01, SENSOR_PSU) => (KIND_PSU, 47), (0x01, SENSOR_FAN) => (KIND_FAN, 47),
            (0x02, SENSOR_PSU) => (KIND_PSU, 31), (0x02, SENSOR_FAN) => (KIND_FAN, 31),
            _ => continue,
        };
        if n >= MAX || got < name_at + 1 { continue; }
        let mut s = Sensor { number: rec[7], kind, m: 1, b: 0, rexp: 0, bexp: 0, name: [0; NAME_BYTES], name_len: 0, state: ST_ABSENT, value: 0 };
        if ty == 0x01 {
            s.m = sext10(rec[24], rec[25]);
            s.b = sext10(rec[26], rec[27]);
            s.rexp = sext4(rec[29] >> 4);
            s.bexp = sext4(rec[29] & 0xF);
        }
        let len = (rec[name_at] & 0x1F) as usize;
        for i in 0..len.min(NAME_BYTES - 1).min(got.saturating_sub(name_at + 1)) {
            let c = rec[name_at + 1 + i];
            if c.is_ascii_graphic() { s.name[s.name_len] = c; s.name_len += 1; }
        }
        if s.name_len == 0 { continue; }
        out[n] = Some(s);
        n += 1;
    }
    n
}

/// Reads one sensor: (state, value).
fn read_sensor(k: &Kcs, s: &Sensor) -> Option<(u8, u32)> {
    let mut d = [0u8; 8];
    let m = match k.ask(NETFN_SENSOR, GET_SENSOR_READING, &[s.number], &mut d) {
        Ok(m) => m,
        // "Sensor not present" from the BMC: the part is not there.
        Err(0xCB) | Err(0xD5) => return Some((ST_ABSENT, 0)),
        Err(_) => return None,
    };
    if m < 2 { return None; }
    let unavailable = d[1] & 0x20 != 0;
    if s.kind == KIND_PSU {
        if unavailable || m < 3 { return Some((ST_ABSENT, 0)); }
        let bits = d[2];
        let state = if bits & 1 == 0 { ST_ABSENT } else if bits & 2 != 0 { ST_FAILED } else if bits & 8 != 0 { ST_NO_INPUT } else { ST_OK };
        Some((state, 0))
    } else {
        if unavailable { return Some((ST_ABSENT, 0)); }
        let rpm = s.convert(d[0]);
        Some((if rpm == 0 { ST_FAILED } else { ST_OK }, rpm))
    }
}

/// Writes the whole table and raises the change counter.
fn publish(mb: u64, sensors: &[Option<Sensor>; MAX], n: usize) {
    for (i, s) in sensors.iter().take(n).enumerate() {
        let Some(s) = s else { continue };
        let e = mb + (TABLE_AT + i * ENTRY_BYTES) as u64;
        wr8(e + E_KIND as u64, s.kind);
        wr8(e + E_STATE as u64, s.state);
        wr8(e + E_NUMBER as u64, s.number);
        wr32(e + E_VALUE as u64, s.value);
        for j in 0..NAME_BYTES { wr8(e + (E_NAME + j) as u64, if j < s.name_len { s.name[j] } else { 0 }); }
    }
    wr32(mb + O_COUNT as u64, n as u32);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    wr32(mb + O_CHANGES as u64, rd32(mb + O_CHANGES as u64).wrapping_add(1));
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return 1 };
    let Some(bar) = dev.bars.iter().find(|b| !b.mem && b.len >= 2) else { Line::new().s("[fail] ipmi: no I/O ports in the grant").say(); return 2 };
    let k = Kcs { data: bar.base as u16, status: bar.base as u16 + 1 };
    let Some((mb, _)) = drv::dma(PAGES) else { return 3 };
    if !drv::sensor_register(mb) || rd32(mb + O_MAGIC as u64) != MAGIC { Line::new().s("[fail] ipmi: the kernel refused the sensor mailbox").say(); return 4; }
    // Who the BMC is.
    let mut id = [0u8; 16];
    match k.ask(NETFN_APP, GET_DEVICE_ID, &[], &mut id) {
        Ok(n) if n >= 5 => Line::new().s("ipmi: BMC device ").u(id[0] as u64).s(", firmware ").u((id[2] & 0x7F) as u64).s(".").u((id[3] >> 4) as u64).u((id[3] & 0xF) as u64)
            .s(", IPMI ").u((id[4] & 0xF) as u64).s(".").u((id[4] >> 4) as u64).s(", KCS at port ").hex(bar.base).say(),
        _ => { Line::new().s("[fail] ipmi: the BMC did not answer Get Device ID").say(); return 5; }
    }
    let mut sensors: [Option<Sensor>; MAX] = [None; MAX];
    let n = walk_sdr(&k, &mut sensors);
    for s in sensors.iter_mut().take(n).flatten() {
        if let Some((st, v)) = read_sensor(&k, s) { s.state = st; s.value = v; }
    }
    let psus = sensors.iter().take(n).flatten().filter(|s| s.kind == KIND_PSU).count();
    Line::new().s("ipmi: ").u(n as u64).s(" sensor(s) in the SDR: ").u(psus as u64).s(" power supply, ").u((n - psus) as u64).s(" fan").say();
    publish(mb, &sensors, n);
    wr32(mb + O_READY as u64, 1);
    let mut failures = 0u32;
    loop {
        sleep(1000);
        let mut changed = false;
        for s in sensors.iter_mut().take(n).flatten() {
            match read_sensor(&k, s) {
                Some((st, v)) => {
                    failures = 0;
                    // A fan's speed alone wanders: only a change of state, or of more than a tenth, is news.
                    let drift = s.value.abs_diff(v) > s.value / 10 + 1;
                    if st != s.state || (s.kind == KIND_FAN && drift) { s.state = st; s.value = v; changed = true; }
                }
                None => failures += 1,
            }
        }
        if failures > 0 && failures % 30 == 0 { Line::new().s("[warn] ipmi: the BMC stopped answering sensor reads").say(); }
        if changed { publish(mb, &sensors, n); }
    }
}
