//! ATA PIO driver (polling, LBA28) for the secondary-master IDE disk.
//! Exposes the disk to AuraFS as a 4 KiB `BlockDevice` (8 sectors per block).
use alloc::string::String;
use aurafs::{BlockDevice, FsError, BLOCK};
use x86_64::instructions::port::Port;

const SECT: usize = 512;
const PER: u64 = (BLOCK / SECT) as u64;

pub struct Ata { base: u16, ctrl: u16, sectors: u64, pub model: String }

fn inb(p: u16) -> u8 { unsafe { Port::<u8>::new(p).read() } }
fn outb(p: u16, v: u8) { unsafe { Port::<u8>::new(p).write(v) } }

impl Ata {
    fn status(&self) -> u8 { inb(self.base + 7) }
    fn delay(&self) { for _ in 0..4 { inb(self.ctrl); } }
    fn wait_bsy(&self) -> Result<u8, FsError> {
        for _ in 0..5_000_000 { let s = self.status(); if s & 0x80 == 0 { return Ok(s); } }
        Err(FsError::Io)
    }
    fn wait_drq(&self) -> Result<(), FsError> {
        for _ in 0..5_000_000 {
            let s = self.status();
            if s & 0x01 != 0 || s & 0x20 != 0 { return Err(FsError::Io); }
            if s & 0x80 == 0 && s & 0x08 != 0 { return Ok(()); }
        }
        Err(FsError::Io)
    }

    /// Probes the drive with IDENTIFY. `None` if nothing is attached.
    pub fn probe(base: u16, ctrl: u16) -> Option<Ata> {
        let mut a = Ata { base, ctrl, sectors: 0, model: String::new() };
        outb(ctrl, 0x02); // nIEN: we poll, no IRQ14/15
        outb(base + 6, 0xA0);
        a.delay();
        if a.status() == 0xFF { return None; }
        for r in 2..6 { outb(base + r, 0); }
        outb(base + 7, 0xEC);
        if a.status() == 0 { return None; }
        a.wait_bsy().ok()?;
        if inb(base + 4) != 0 || inb(base + 5) != 0 { return None; } // ATAPI / SATA
        a.wait_drq().ok()?;
        let mut id = [0u16; 256];
        let mut data = Port::<u16>::new(base);
        for w in id.iter_mut() { *w = unsafe { data.read() }; }
        a.sectors = id[60] as u64 | (id[61] as u64) << 16;
        for w in &id[27..47] {
            for b in [(w >> 8) as u8, *w as u8] { a.model.push(b as char); }
        }
        a.model = String::from(a.model.trim());
        Some(a)
    }

    pub fn mib(&self) -> u64 { self.sectors * SECT as u64 / (1024 * 1024) }

    fn setup(&self, lba: u64, count: u8, cmd: u8) -> Result<(), FsError> {
        if lba + count as u64 > self.sectors || lba >= 1 << 28 { return Err(FsError::Io); }
        self.wait_bsy()?;
        outb(self.base + 6, 0xE0 | ((lba >> 24) & 0x0F) as u8);
        outb(self.base + 2, count);
        outb(self.base + 3, lba as u8);
        outb(self.base + 4, (lba >> 8) as u8);
        outb(self.base + 5, (lba >> 16) as u8);
        outb(self.base + 7, cmd);
        Ok(())
    }
}

impl BlockDevice for Ata {
    fn block_count(&self) -> u64 { self.sectors / PER }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> { self.read_blocks(n, &mut buf[..BLOCK]) }
    fn max_run(&self) -> usize { 16 }
    /// One READ SECTORS command for up to 16 blocks (128 sectors).
    fn read_blocks(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> {
        let blocks = (buf.len() / BLOCK) as u64;
        if blocks == 0 || blocks > 16 { return Err(FsError::Io); }
        self.setup(n * PER, (blocks * PER) as u8, 0x20)?;
        let mut data = Port::<u16>::new(self.base);
        for s in 0..(blocks * PER) as usize {
            self.delay();
            self.wait_drq()?;
            for i in 0..SECT / 2 {
                let w = unsafe { data.read() };
                let o = s * SECT + i * 2;
                buf[o] = w as u8; buf[o + 1] = (w >> 8) as u8;
            }
        }
        Ok(())
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<(), FsError> {
        self.setup(n * PER, PER as u8, 0x30)?;
        let mut data = Port::<u16>::new(self.base);
        for s in 0..PER as usize {
            self.delay();
            self.wait_drq()?;
            for i in 0..SECT / 2 {
                let o = s * SECT + i * 2;
                unsafe { data.write(buf[o] as u16 | (buf[o + 1] as u16) << 8) };
            }
        }
        self.wait_bsy()?;
        Ok(())
    }
    fn flush(&mut self) -> Result<(), FsError> {
        self.wait_bsy()?;
        outb(self.base + 7, 0xE7);
        self.delay();
        self.wait_bsy().map(|_| ())
    }
}
