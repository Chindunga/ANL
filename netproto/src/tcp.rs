//! What a TCP segment may not ask of this computer, looked at before the stack reads it (`fit`).
use crate::filter::{be16, ipv4, ipv6, Proto};

/// The smallest segments a peer may ask for, as Linux has it (`tcp_min_snd_mss`): a peer that takes one byte at a time
/// makes a server send forty times what it says, a packet for each byte (CVE-2019-11479).
pub const MSS_MIN: u16 = 48;
/// The longest TCP header.
const HEADER_MAX: usize = 60;
const SYN: u8 = 2;

/// An IP packet on its way to the stack. The segment size a SYN asks for is raised to `MSS_MIN`, and the checksum follows
/// the change (RFC 1624), so that one that was wrong stays wrong. False for a packet that is to be dropped: a TCP header
/// that is split over fragments, or written over by a later one (RFC 1858, RFC 3128), and a SYN in fragments. No stack
/// sends those, and nothing here or in the firewall could judge them.
pub fn fit(ip: &mut [u8]) -> bool {
    let v6 = ip.first().is_some_and(|b| b >> 4 == 6);
    let Some((Proto::Tcp, _, _, at, first)) = (if v6 { ipv6(ip) } else { ipv4(ip) }) else { return true };
    // Fragments of IPv6 packets never reach the stack's TCP: it does not put them together.
    let (offset, more) = if v6 { (0, false) } else { let f = be16(ip, 6).unwrap_or(0); (usize::from(f & 0x1FFF) * 8, f & 0x2000 != 0) };
    if !first { return v6 || offset >= HEADER_MAX; }
    let end = if v6 { ip.len() } else { ip.len().min(usize::from(be16(ip, 2).unwrap_or(0))) };
    let Some(t) = ip.get_mut(at..end) else { return true };
    let whole = t.len() >= 20 && t.len() >= usize::from(t[12] >> 4) * 4;
    if more && (!whole || t[13] & SYN != 0) { return false; }
    // What is cut short the stack refuses itself.
    if !whole || t[13] & SYN == 0 { return true; }
    let (end, mut i) = (usize::from(t[12] >> 4) * 4, 20);
    while i < end {
        match t[i] {
            0 => break,
            1 => i += 1,
            kind => {
                let len = if i + 1 < end { usize::from(t[i + 1]) } else { 0 };
                if len < 2 || i + len > end { break; }
                if kind == 2 && len == 4 {
                    let asked = u16::from_be_bytes([t[i + 2], t[i + 3]]);
                    // 0 is refused by the stack.
                    if (1..MSS_MIN).contains(&asked) { put(t, i + 2, MSS_MIN); }
                }
                i += len;
            }
        }
    }
    true
}

/// Writes a number into a segment and corrects the segment's checksum for it.
fn put(t: &mut [u8], at: usize, v: u16) {
    // The checksum adds up pairs of bytes: a number at an odd place is in two of them.
    let from = at & !1;
    let to = at + 2 + (at & 1);
    let sum = |t: &[u8]| (from..to).step_by(2).map(|k| u32::from(be16(t, k).unwrap_or(0))).sum::<u32>();
    let old = sum(t);
    t[at..at + 2].copy_from_slice(&v.to_be_bytes());
    let new = sum(t);
    // Each old pair is taken away by adding its complement.
    let pairs = (to - from) as u32 / 2;
    let mut s = u32::from(!u16::from_be_bytes([t[16], t[17]])) + pairs * 0xFFFF - old + new;
    while s >> 16 != 0 { s = (s & 0xFFFF) + (s >> 16); }
    t[16..18].copy_from_slice(&(!(s as u16)).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    const A: [u8; 4] = [10, 0, 2, 2];
    const B: [u8; 4] = [10, 0, 2, 15];

    fn sum(b: &[u8]) -> u32 { b.chunks(2).map(|c| u32::from(c[0]) << 8 | u32::from(c.get(1).copied().unwrap_or(0))).sum() }
    fn fold(mut s: u32) -> u16 { while s >> 16 != 0 { s = (s & 0xFFFF) + (s >> 16); } s as u16 }
    /// Whether a packet's TCP checksum is right.
    fn right(p: &[u8]) -> bool {
        let t = &p[if p[0] >> 4 == 6 { 40 } else { 20 }..];
        let a = if p[0] >> 4 == 6 { &p[8..40] } else { &p[12..20] };
        fold(sum(a) + 6 + t.len() as u32 + sum(t)) == 0xFFFF
    }
    fn segment(flags: u8, options: &[u8], data: &[u8]) -> Vec<u8> {
        assert_eq!(options.len() % 4, 0);
        let mut t = vec![0x15, 0xB3, 0, 80, 0, 0, 3, 232, 0, 0, 0, 0, ((20 + options.len()) / 4 << 4) as u8, flags, 2, 0, 0, 0, 0, 0];
        t.extend(options); t.extend(data);
        t
    }
    fn packet(v6: bool, frag: u16, mut t: Vec<u8>) -> Vec<u8> {
        let mut p = if v6 {
            let mut p = vec![0x60, 0, 0, 0]; p.extend((t.len() as u16).to_be_bytes()); p.extend([6, 64]); p.extend([0xFE; 32]); p
        } else {
            let mut p = vec![0x45, 0]; p.extend((20 + t.len() as u16).to_be_bytes()); p.extend([0, 1]); p.extend(frag.to_be_bytes()); p.extend([64, 6, 0, 0]); p.extend(A); p.extend(B); p
        };
        if t.len() >= 18 {
            t[16..18].fill(0);
            let c = !fold(sum(if v6 { &p[8..40] } else { &p[12..20] }) + 6 + t.len() as u32 + sum(&t));
            t[16..18].copy_from_slice(&c.to_be_bytes());
        }
        p.extend(t);
        p
    }

    #[test]
    fn small_segments_are_raised_and_the_checksum_follows() {
        for v6 in [false, true] {
            for asked in 1..200u16 {
                let [h, l] = asked.to_be_bytes();
                // At an even and at an odd place, alone and beside others.
                for (options, at) in [(vec![2, 4, h, l], 2), (vec![1, 2, 4, h, l, 1, 1, 0], 3), (vec![4, 2, 1, 3, 3, 7, 2, 4, h, l, 0, 0], 8)] {
                    for flags in [SYN, SYN | 16] {
                        let was = packet(v6, 0, segment(flags, &options, b"x"));
                        assert!(right(&was));
                        let mut p = was.clone();
                        assert!(fit(&mut p));
                        assert!(right(&p), "{asked} at {at}");
                        let i = if v6 { 60 } else { 40 } + at;
                        assert_eq!(be16(&p, i), Some(asked.max(MSS_MIN)));
                        if asked >= MSS_MIN { assert_eq!(p, was); }
                        // A wrong checksum is not made right by it.
                        let mut p = was.clone();
                        *p.last_mut().unwrap() ^= 1;
                        assert!(fit(&mut p) && !right(&p));
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_no_syn_stays_as_it_is() {
        let mss = [2, 4, 0, 1];
        for p in [packet(false, 0, segment(16, &mss, b"abc")), packet(true, 0, segment(16, &mss, b"")),
                  // Not a size: the length of the option is wrong, or it is after the end of the options.
                  packet(false, 0, segment(SYN, &[2, 3, 0, 1], b"")), packet(false, 0, segment(SYN, &[0, 2, 4, 0], &[1, 0])),
                  packet(false, 0, segment(SYN, &[2, 4, 0, 0], b"")), packet(false, 0, segment(SYN, &[9, 0, 2, 4], b"")), packet(false, 0, segment(SYN, &[1, 1, 1, 2], b""))] {
            let mut q = p.clone();
            assert!(fit(&mut q));
            assert_eq!(p, q);
        }
        for mut p in [vec![], vec![0x45], vec![0x60; 12], packet(false, 0, vec![1, 2, 3])] { let was = p.clone(); assert!(fit(&mut p)); assert_eq!(p, was); }
    }

    #[test]
    fn headers_in_pieces_are_dropped() {
        const MORE: u16 = 0x2000;
        let whole = segment(16, &[1, 1, 1, 1], &[7; 512]);
        // What a router splits is taken: the first part with the whole header, the others behind it.
        assert!(fit(&mut packet(false, MORE, whole.clone())));
        assert!(fit(&mut packet(false, 65, vec![7; 100])));
        assert!(fit(&mut packet(false, MORE | 65, vec![7; 96])));
        // A header in two parts, a part that lies on the header, a SYN in parts.
        assert!(!fit(&mut packet(false, MORE, whole[..16].to_vec())));
        assert!(!fit(&mut packet(false, MORE, whole[..20].to_vec())));
        for offset in 1..8 { assert!(!fit(&mut packet(false, offset, vec![0; 64])), "{offset}"); assert!(!fit(&mut packet(false, MORE | offset, vec![0; 64]))); }
        assert!(!fit(&mut packet(false, MORE, segment(SYN, &[2, 4, 0, 1], &[0; 64]))));
        // The same parts of other protocols are none of this one's business.
        let mut p = packet(false, 1, vec![0; 64]); p[9] = 17;
        assert!(fit(&mut p));
    }
}
