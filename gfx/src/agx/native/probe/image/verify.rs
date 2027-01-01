//! Read-only verification of serialized host snapshots. No device pointers.
use super::{Descriptor, Image, Transport, PAGE_BYTES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mismatch { Descriptor, Commands, Directory(usize), Leaf }

fn sparse(bytes: &[u8], entries: &[(usize, u64)]) -> bool {
    bytes.len() == PAGE_BYTES &&
        entries.iter().all(|&(i, value)| i < 512 && bytes[i*8..i*8+8] == value.to_le_bytes()) &&
        bytes.chunks_exact(8).filter(|w| w.iter().any(|&b| b != 0)).count() == entries.len()
}

impl Image {
    /// Check the final host copies, including zero padding, reserved words
    /// and access bits. Tables must follow tables() order. No live mapping
    /// or hardware success can be inferred from matching snapshots.
    pub fn verify(&self, descriptor: Descriptor, commands: &[u8], tables: [&[u8]; 5])
        -> Result<(), Mismatch>
    {
        if descriptor != self.descriptor { return Err(Mismatch::Descriptor); }
        let push;
        let (at, frame): (usize, &[u8]) = match &self.commands {
            Transport::Direct(r) => (r.frame_offset(), r.frame_bytes()),
            Transport::Turing(s) => { push = s.pushbuffer_le(); (0, &push) }
        };
        let end = at + frame.len();
        if commands.len() != PAGE_BYTES || commands.get(at..end) != Some(frame) ||
            commands[..at].iter().chain(&commands[end..]).any(|&b| b != 0) {
            return Err(Mismatch::Commands);
        }
        let p = &self.prepared;
        let va = p.source.gpu_va;
        let dma = self.dma;
        let slot = |addr: u64| ((addr >> 12) & 511) as usize;
        let src = slot(p.source.gpu_va);
        let dst = slot(p.destination.gpu_va);
        let leaf_ok = match descriptor {
            Descriptor::Intel { .. } => {
                for (i, bytes) in tables[..4].iter().enumerate() {
                    let entry = [(((va >> 21) & 511) as usize, self.tables[4].dma | 0x1b)];
                    let used = usize::from(i == (va >> 30) as usize);
                    if !sparse(bytes, &entry[..used]) { return Err(Mismatch::Directory(i)); }
                }
                sparse(tables[4], &[(src, dma.source | 0x19), (dst, dma.destination | 0x1b)])
            }
            Descriptor::Turing { .. } => {
                let slots = [0, (va >> 38) & 511, (va >> 29) & 511, 2 * ((va >> 21) & 255) + 1];
                for (i, index) in slots.into_iter().enumerate() {
                    let pointer = (self.tables[i+1].dma >> 4) | 0xc;
                    if !sparse(tables[i], &[(index as usize, pointer)]) { return Err(Mismatch::Directory(i)); }
                }
                let read = |addr: u64| 0x0600_0000_0000_00cd | (addr >> 4);
                let write = |addr: u64| 0x0600_0000_0000_008d | (addr >> 4);
                sparse(tables[4], &[(src, read(dma.source)), (dst, write(dma.destination)),
                    (slot(p.fence.gpu_va), write(dma.fence)), (slot(p.commands.gpu_va), read(dma.commands))])
            }
        };
        if !leaf_ok { return Err(Mismatch::Leaf); }
        Ok(())
    }
}
