//! What a kernel that has to stop leaves in memory for the next start (`stop.rs`): a header with a checksum and the
//! report's text. The memory is found again at the same place after a restart, if the machine kept it, and may hold
//! anything at all: the reader takes only a record that is whole. Nothing here allocates or waits.
use core::fmt;

/// One copy of a record: four pages.
pub const SIZE: usize = 16 * 1024;
const MAGIC: &[u8; 16] = b"AuroraOS-stop-1\n";
/// Magic, checksum of all that follows it, length of the text, stops in a row, uptime in seconds.
const HEAD: usize = 32;
/// Room for text.
pub const TEXT: usize = SIZE - HEAD;

/// Stops in a row after which the computer does not start again by itself.
pub const STAY: u32 = 3;
/// A run shorter than this, after one that ended the same way, counts as the next in the row.
pub const SHORT_S: u32 = 600;

/// Which stop in a row this is, `up` seconds after the start: `before` is what the run before this one left.
pub fn in_a_row(before: Option<u32>, up: u32) -> u32 {
    match before { Some(n) if up < SHORT_S => n.saturating_add(1), _ => 1 }
}

/// CRC-32 (the one of zip and Ethernet), a bit at a time: a record is short.
fn crc(parts: [&[u8]; 2]) -> u32 {
    let mut c = !0u32;
    for &b in parts.iter().flat_map(|p| p.iter()) {
        c ^= b as u32;
        for _ in 0..8 { c = if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 }; }
    }
    !c
}

/// Text written into a buffer: printable characters and line ends, whole characters only; what does not fit is left out.
pub struct Text<'a> { pub b: &'a mut [u8], pub n: usize }
impl Text<'_> {
    pub fn room(&self) -> usize { self.b.len() - self.n }
}
impl fmt::Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            let c = if c.is_control() && c != '\n' { ' ' } else { c };
            if c.len_utf8() > self.room() { return Ok(()); }
            self.n += c.encode_utf8(&mut self.b[self.n..]).len();
        }
        Ok(())
    }
}

/// Of lines this long, the newest first, how many go into `room` bytes (each with its line end and `extra` bytes).
pub fn newest(lens: impl Iterator<Item = usize>, extra: usize, room: usize) -> usize {
    let mut left = room;
    let mut n = 0;
    for l in lens {
        match left.checked_sub(l + 1 + extra) { Some(r) => left = r, None => break }
        n += 1;
    }
    n
}

/// Completes a record whose text (`n` bytes) stands after the header; until then a reader does not take it.
pub fn seal(b: &mut [u8], n: usize, run: u32, up: u32) {
    let n = n.min(TEXT);
    b[..16].copy_from_slice(MAGIC);
    b[20..24].copy_from_slice(&(n as u32).to_le_bytes());
    b[24..28].copy_from_slice(&run.to_le_bytes());
    b[28..32].copy_from_slice(&up.to_le_bytes());
    let c = crc([&b[20..HEAD], &b[HEAD..HEAD + n]]);
    b[16..20].copy_from_slice(&c.to_le_bytes());
}
/// Where the text goes.
pub fn text(b: &mut [u8]) -> &mut [u8] { &mut b[HEAD..] }

#[derive(Debug, PartialEq, Eq)]
pub struct Record<'a> { pub text: &'a str, pub run: u32, pub up: u32 }

/// The record in `b`, if there is a whole one.
pub fn read(b: &[u8]) -> Option<Record<'_>> {
    let word = |i: usize| b.get(i..i + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    if b.get(..16)? != MAGIC { return None; }
    let n = word(20)? as usize;
    if n > TEXT { return None; }
    let t = b.get(HEAD..HEAD + n)?;
    if word(16)? != crc([&b[20..HEAD], t]) { return None; }
    let text = core::str::from_utf8(t).ok()?;
    if text.chars().any(|c| c.is_control() && c != '\n') { return None; }
    Some(Record { text, run: word(24)?.max(1), up: word(28)? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::fmt::Write;

    fn record(s: &str, run: u32, up: u32) -> Vec<u8> {
        let mut b = vec![0xAF; SIZE];
        let mut t = Text { b: text(&mut b), n: 0 };
        t.write_str(s).unwrap();
        let n = t.n;
        seal(&mut b, n, run, up);
        b
    }

    #[test]
    fn a_record_comes_back_whole() {
        let b = record("page fault\nat main.rs:1", 2, 77);
        assert_eq!(read(&b), Some(Record { text: "page fault\nat main.rs:1", run: 2, up: 77 }));
        // "123456789" has the well-known check value of this CRC.
        assert_eq!(crc([b"1234", b"56789"]), 0xCBF4_3926);
    }

    #[test]
    fn anything_else_is_no_record() {
        assert_eq!(read(&[]), None);
        assert_eq!(read(&vec![0; SIZE]), None);
        let good = record("stopped", 1, 5);
        for i in (0..HEAD + 7).chain([HEAD + 3]) {
            for bit in 0..8 {
                let mut b = good.clone();
                b[i] ^= 1 << bit;
                assert_eq!(read(&b), None, "byte {i} bit {bit}");
            }
        }
        assert_eq!(read(&good[..HEAD + 3]), None);
        // A length past the end, and text that is not text, with checksums that fit.
        let mut b = good.clone();
        b[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(read(&b), None);
        let mut b = good;
        text(&mut b)[..2].copy_from_slice(&[0xC3, 0x28]);
        seal(&mut b, 7, 1, 5);
        assert_eq!(read(&b), None);
        text(&mut b)[..2].copy_from_slice(b"\x1b[");
        seal(&mut b, 7, 1, 5);
        assert_eq!(read(&b), None);
    }

    #[test]
    fn text_is_cut_at_a_character() {
        let mut b = [0u8; 5];
        let mut t = Text { b: &mut b, n: 0 };
        t.write_str("a\u{7}\u{1b}\n\u{e9}\u{e9}").unwrap();
        assert_eq!((t.n, t.room()), (4, 1));
        assert_eq!(&b[..4], b"a  \n");
    }

    #[test]
    fn the_newest_lines_that_fit() {
        assert_eq!(newest([5, 5, 5].into_iter(), 2, 16), 2);
        assert_eq!(newest([5, 100, 5].into_iter(), 2, 50), 1);
        assert_eq!(newest([5].into_iter(), 2, 7), 0);
    }

    #[test]
    fn three_short_runs_in_a_row() {
        assert_eq!(in_a_row(None, 5), 1);
        assert_eq!(in_a_row(Some(1), 5), 2);
        assert_eq!(in_a_row(Some(2), SHORT_S - 1), STAY);
        // A long run ends the row.
        assert_eq!(in_a_row(Some(2), SHORT_S), 1);
    }
}
