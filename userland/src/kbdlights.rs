//! The lights of a PS/2 keyboard. It is told 0xED, answers, is told which lights are on, and answers again; its answers come
//! between the keys. A keyboard that does not answer is left alone until other lights are wanted: it has none, or is not there.
use aurora_userland::sysabi::usb::LIGHT_CAPS;

const TELL: u8 = 0xED;
/// Go on with the keys: a keyboard that waits for its lights sends none.
const GO_ON: u8 = 0xF4;
const DONE: u8 = 0xFA;
const AGAIN: u8 = 0xFE;
/// How long an answer may take, and how often a byte is sent before it is given up.
const ANSWER_MS: u64 = 500;
const TRIES: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step { Rest, Asked, Told, GoneOn }

pub struct Lights { step: Step, now: u8, set: Option<u32>, since: u64, tries: u8 }

/// What a byte from the keyboard is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    Key,
    /// An answer, and what is to be sent next.
    Answer(Option<u8>),
}

impl Lights {
    pub fn new() -> Lights { Lights { step: Step::Rest, now: 0, set: None, since: 0, tries: 0 } }

    /// An answer is awaited, which nobody announces if it does not come.
    pub fn busy(&self) -> bool { self.step != Step::Rest }

    /// Which lights are wanted (`LIGHT_*`); the byte to send for that now.
    pub fn want(&mut self, lights: u32, ms: u64) -> Option<u8> {
        if self.busy() { return if ms.saturating_sub(self.since) > ANSWER_MS { self.give_up(ms) } else { None }; }
        if self.set == Some(lights) { return None; }
        self.set = Some(lights);
        self.now = if lights & LIGHT_CAPS != 0 { 1 << 2 } else { 0 };
        self.send(Step::Asked, TELL, ms, 1)
    }

    fn send(&mut self, step: Step, byte: u8, ms: u64, tries: u8) -> Option<u8> {
        (self.step, self.since, self.tries) = (step, ms, tries);
        Some(byte)
    }

    fn give_up(&mut self, ms: u64) -> Option<u8> {
        if self.step == Step::GoneOn { self.step = Step::Rest; return None; }
        self.send(Step::GoneOn, GO_ON, ms, 1)
    }

    /// A byte from the keyboard. (0xFE is also a key's, let go: of the number pad in Brazil.)
    pub fn heard(&mut self, byte: u8, ms: u64) -> Heard {
        Heard::Answer(match (self.step, byte) {
            (Step::Asked, DONE) => { let now = self.now; self.send(Step::Told, now, ms, 1) }
            (Step::Told | Step::GoneOn, DONE) => { self.step = Step::Rest; None }
            (Step::Asked | Step::Told, AGAIN) if self.tries < TRIES => {
                let byte = if self.step == Step::Asked { TELL } else { self.now };
                self.send(self.step, byte, ms, self.tries + 1)
            }
            (Step::Asked | Step::Told | Step::GoneOn, AGAIN) => self.give_up(ms),
            _ => return Heard::Key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keyboard_is_told_once_for_each_change() {
        let mut l = Lights::new();
        // What the firmware left on goes out.
        for (lights, byte) in [(0, 0), (LIGHT_CAPS, 4), (0, 0)] {
            assert_eq!(l.want(lights, 10), Some(0xED));
            assert_eq!((l.want(lights, 20), l.heard(0x1E, 20), l.busy()), (None, Heard::Key, true), "a key between is a key");
            assert_eq!(l.heard(0xFA, 30), Heard::Answer(Some(byte)));
            assert_eq!(l.heard(0xFA, 40), Heard::Answer(None));
            assert_eq!((l.want(lights, 9_000), l.busy()), (None, false));
        }
        assert_eq!((l.heard(0xFE, 50), l.heard(0xFA, 50)), (Heard::Key, Heard::Key), "nothing was asked");
    }

    #[test]
    fn one_that_was_changed_meanwhile_is_told_again() {
        let mut l = Lights::new();
        assert_eq!((l.want(0, 0), l.want(LIGHT_CAPS, 1)), (Some(0xED), None));
        assert_eq!((l.heard(0xFA, 2), l.heard(0xFA, 3)), (Heard::Answer(Some(0)), Heard::Answer(None)));
        assert_eq!((l.want(LIGHT_CAPS, 4), l.heard(0xFA, 5)), (Some(0xED), Heard::Answer(Some(4))));
    }

    #[test]
    fn one_that_does_not_understand_is_left_alone() {
        let mut l = Lights::new();
        assert_eq!(l.want(LIGHT_CAPS, 0), Some(0xED));
        assert_eq!([l.heard(0xFE, 1), l.heard(0xFE, 2)], [Heard::Answer(Some(0xED)); 2]);
        assert_eq!((l.heard(0xFE, 3), l.heard(0xFA, 4)), (Heard::Answer(Some(0xF4)), Heard::Answer(None)));
        assert_eq!((l.want(LIGHT_CAPS, 10_000), l.want(0, 10_000)), (None, Some(0xED)));
        // It says nothing at all, neither to this nor to being sent on.
        assert_eq!([l.want(0, 10_400), l.want(0, 10_501), l.want(0, 10_900), l.want(0, 11_002), l.want(0, 11_003)], [None, Some(0xF4), None, None, None]);
        assert!(!l.busy());
        // The second byte is said again too.
        assert_eq!((l.want(LIGHT_CAPS, 0), l.heard(0xFA, 0), l.heard(0xFE, 0), l.heard(0xFA, 0)), (Some(0xED), Heard::Answer(Some(4)), Heard::Answer(Some(4)), Heard::Answer(None)));
    }
}
