//! What may be on the control queue at one time, and which of the device's answers make sense. Nothing here touches the device.
//! Protocol: OASIS VIRTIO 1.3, section 5.7.6 (control queue and fencing).
//!
//! Descriptors 0 and 1 are the display's: one command at a time, waited for. The rest are [`CHAINS`] of three for Vulkan
//! messages, whose answers may take as long as the GPU works, and never come if the host's side of them has died. So the
//! display's commands go on beside them, and answers may come in any order.
pub const FENCE: u32 = 1;
/// The fence is on the timeline named in the header (`ring_idx`).
pub const RING: u32 = 2;
pub const HEADER: u32 = 24;
pub const PAGE: u32 = 4096;

pub const CHAINS: usize = 12;
/// Descriptors: the display's two, and a request, a message and an answer for each chain.
pub const DESCRIPTORS: u16 = 2 + 3 * CHAINS as u16;
/// The first descriptor of a chain.
pub const fn head(chain: usize) -> u16 { 2 + 3 * chain as u16 }

pub fn valid_lengths(request: u32, response: u32) -> bool {
    (HEADER..=PAGE).contains(&request) && (HEADER..=PAGE).contains(&response)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose { Display, Chain(usize) }

/// What the device has now, and how far its answers were read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Out { pub seen: u16, display: Option<u32>, chains: [bool; CHAINS] }
impl Out {
    /// The display's command has gone out, with room for an answer of so many bytes.
    pub fn display(&mut self, room: u32) { self.display = Some(room); }
    /// A chain that is free, which it is not from now on.
    pub fn chain(&mut self) -> Option<usize> { let c = self.chains.iter().position(|c| !c)?; self.chains[c] = true; Some(c) }
    pub fn count(&self) -> u16 { self.display.is_some() as u16 + self.chains.iter().filter(|c| **c).count() as u16 }
    /// How many answers there are that were not read yet; `None` if there are more than anybody waits for.
    pub fn news(&self, device: u16) -> Option<u16> { Some(device.wrapping_sub(self.seen)).filter(|n| *n <= self.count()) }
    /// The next answer: `id` and `written` are what the used ring says. `None`: nothing like it is out, or it is too short or too long.
    pub fn back(&mut self, id: u32, written: u32) -> Option<Whose> {
        let whose = if id == 0 { Whose::Display } else { Whose::Chain((0..CHAINS).find(|c| u32::from(head(*c)) == id)?) };
        let room = match whose { Whose::Display => self.display.take()?, Whose::Chain(c) => { if !core::mem::take(&mut self.chains[c]) { return None; } HEADER } };
        if !(HEADER..=room).contains(&written) { return None; }
        self.seen = self.seen.wrapping_add(1);
        Some(whose)
    }
}

/// Errors only carry a header. Success with a payload must cover all bytes
/// the caller will read. An expected fence must be echoed by the device.
pub fn valid_response(ty: u32, written: u32, capacity: u32, flags: u32, fence: u64, expected: Option<u64>) -> bool {
    if expected.is_some_and(|id| flags & FENCE == 0 || fence != id) { return false; }
    match ty {
        0x1100 => written == HEADER,
        0x1101..=0x1106 => written == capacity,
        0x1200..=0x1205 => written == HEADER,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests_fit_their_page() {
        assert!(valid_lengths(24, 4096));
        for len in [0, 23, 4097, u32::MAX] { assert!(!valid_lengths(len, 24)); assert!(!valid_lengths(24, len)); }
        assert!(DESCRIPTORS <= 64);
    }
    #[test]
    fn only_what_went_out_comes_back_and_only_once() {
        let mut o = Out { seen: u16::MAX, ..Out::default() };
        assert_eq!(o.news(u16::MAX), Some(0));
        assert_eq!(o.news(0), None, "nothing is out");
        o.display(24);
        assert_eq!(o.news(0), Some(1));
        assert_eq!(o.news(1), None);
        assert_eq!(o.back(0, 24), Some(Whose::Display));
        assert_eq!((o.seen, o.count()), (0, 0));
        assert_eq!(o.back(0, 24), None);
        for (id, written) in [(1, 24), (0, 23), (0, 25), (3, 24), (u32::MAX, 24)] {
            let mut o = o;
            o.display(24);
            assert_eq!(o.back(id, written), None, "{id} {written}");
        }
    }
    #[test]
    fn answers_come_in_any_order_and_one_that_never_comes_holds_up_nobody() {
        let mut o = Out::default();
        let (a, b) = (o.chain().unwrap(), o.chain().unwrap());
        assert_ne!(a, b);
        for _ in 0..100 {
            o.display(408);
            assert_eq!(o.back(0, 408), Some(Whose::Display));
        }
        assert_eq!(o.back(head(b).into(), 24), Some(Whose::Chain(b)));
        assert_eq!(o.back(head(b).into(), 24), None, "it came back already");
        // The first never comes back: the others go round without it.
        let mut n = 0;
        while o.chain().is_some() { n += 1; }
        assert_eq!(n, CHAINS - 1);
        assert_eq!(o.count(), CHAINS as u16);
        assert_eq!(o.news(o.seen.wrapping_add(CHAINS as u16 + 1)), None);
    }
    #[test]
    fn payloads_and_fences_are_not_assumed_complete() {
        assert!(valid_response(0x1100, 24, 24, FENCE, 42, Some(42)));
        assert!(!valid_response(0x1100, 24, 24, 0, 42, Some(42)));
        assert!(!valid_response(0x1100, 24, 24, FENCE, 41, Some(42)));
        assert!(!valid_response(0x1101, 24, 408, 0, 0, None));
        assert!(valid_response(0x1101, 408, 408, 0, 0, None));
        assert!(valid_response(0x1106, 32, 32, 0, 0, None));
        assert!(!valid_response(0x1106, 24, 32, 0, 0, None));
        assert!(valid_response(0x1200, 24, 408, 0, 0, None));
        assert!(!valid_response(0, 24, 24, 0, 0, None));
        assert!(!valid_response(0x1107, 24, 24, 0, 0, None));
    }
}
