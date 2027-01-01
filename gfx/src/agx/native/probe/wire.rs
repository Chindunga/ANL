//! Independent wire checks for the one-page, first-ticket probe only.
//! Keep the fixed wire values separate from the packet builders so a
//! change to an encoder cannot silently broaden the diagnostic.
use super::{DiagnosticProfile, Prepared, Transport, TransportInfo, PAGE_BYTES};

fn words(bytes: &[u8], expected: &[u32]) -> bool {
    bytes.len() == expected.len() * 4 &&
        bytes.chunks_exact(4).zip(expected).all(|(b, w)| b == w.to_le_bytes())
}

fn direct(p: &Prepared, start: usize, end: usize, frame: &[u8], expected: &[u32]) -> bool {
    let TransportInfo::Direct { head, tail } = p.transport else { return false };
    if head != tail || tail >= PAGE_BYTES || !words(frame, expected) { return false; }
    let at = if tail + frame.len() > PAGE_BYTES { 0 } else { tail };
    start == at && end == (at + frame.len()) % PAGE_BYTES
}

pub(super) fn check(profile: DiagnosticProfile, p: &Prepared, t: &Transport) -> bool {
    use DiagnosticProfile::*;
    if t.ticket().serial() != 1 || p.initial_word != 0 { return false; }
    let halves = |v: u64| (v as u32, (v >> 32) as u32);
    let (sl, sh) = halves(p.source.gpu_va);
    let (dl, dh) = halves(p.destination.gpu_va);
    let (fl, fh) = halves(p.fence.gpu_va);
    match (profile, t) {
        (AmdSdma52, Transport::Direct(r)) =>
            direct(p, r.frame_offset(), r.new_tail(), r.frame_bytes(), &[
                1, 4095, 0, sl, sh, dl, dh, 17, 0, 0xc3a1_0000, 0, 0, 0x0003_0005, fl, fh, 1]),
        (IntelGen8Blt, Transport::Direct(r)) => fh == 0 &&
            direct(p, r.frame_offset(), r.new_tail(), r.frame_bytes(), &[
                0x54f0_0008, 0x03cc_1000, 0, 0x0001_0400, dl, dh, 0, 4096, sl, sh,
                0x1300_4002, fl | 4, 0, 1]),
        (NvidiaTuringCopy, Transport::Turing(s)) => {
            let TransportInfo::Turing { subchannel } = p.transport else { return false };
            let (lo, hi) = halves(p.commands.gpu_va);
            let ch = u32::from(subchannel) << 13;
            subchannel < 8 && hi < 256 && words(&s.entry_le(), &[lo, 0x8000_4400 | hi]) &&
                words(&s.pushbuffer_le(), &[
                    0x2008_0100 | ch, sh, sl, dh, dl, 4096, 4096, 4096, 1,
                    0x2001_00c0 | ch, 0x386, 0x2003_0090 | ch, fh, fl, 1, 0x2001_00c0 | ch, 12])
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{stage, Access, Binding};
    use DiagnosticProfile::*;

    #[test]
    fn reject_replayed_addresses_and_changed_channels() {
        let binding = |id: u64, access| Binding {
            backing_id: id, gpu_va: id * 4096, bytes: 4096, access,
        };
        for profile in [AmdSdma52, IntelGen8Blt, NvidiaTuringCopy] {
            let mut p = Prepared {
                source: binding(1, Access::Read), destination: binding(2, Access::Write),
                fence: binding(3, Access::Write), commands: binding(4, Access::Read),
                initial_word: 0, transport: match profile {
                    AmdSdma52 => TransportInfo::Direct { head: 4032, tail: 4032 },
                    IntelGen8Blt => TransportInfo::Direct { head: 4088, tail: 4088 },
                    NvidiaTuringCopy => TransportInfo::Turing { subchannel: 7 },
                },
            };
            let (_, t) = stage(profile, p).unwrap();
            assert!(check(profile, &p, &t));
            for field in 0..3 {
                let mut wrong = p;
                let b = match field { 0 => &mut wrong.source, 1 => &mut wrong.destination, _ => &mut wrong.fence };
                b.gpu_va += 1 << 32;
                assert!(!check(profile, &wrong, &t));
            }
            if profile == NvidiaTuringCopy {
                p.transport = TransportInfo::Turing { subchannel: 0 };
                assert!(!check(profile, &p, &t));
            }
        }
    }
}
