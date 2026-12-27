//! The output amplifiers of an HD Audio codec: what one can do, and which of its steps a volume in percent is. Plain `core`, so
//! the fuzz crate includes it with `#[path]` and runs its tests.

/// An amplifier, as its capabilities parameter describes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amp {
    /// The step that changes nothing (0 dB); lower ones make it quieter.
    zero: u32,
    /// What a step is, in quarters of a dB.
    size: u32,
    pub mutes: bool,
}

/// What 1 to 100 percent cover where the amplifier goes so far: 50 dB, half a dB for one percent.
const SPAN: u32 = 50 * 4;

impl Amp {
    pub fn parse(caps: u32) -> Amp { Amp { zero: (caps & 0x7F).min(caps >> 8 & 0x7F), size: (caps >> 16 & 0x7F) + 1, mutes: caps >> 31 != 0 } }
    /// How much quieter it can make the sound, in quarters of a dB.
    pub fn range(&self) -> u32 { self.zero * self.size }
    /// How many steps it has below 0 dB.
    pub fn steps(&self) -> u32 { self.zero }
    /// The step for a volume: 0 dB for 100 percent, and never more than that.
    pub fn step(&self, percent: u32) -> u32 {
        let less = (100 - percent.min(100)) * self.range().min(SPAN);
        self.zero - ((less + 50 * self.size) / (100 * self.size)).min(self.zero)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_percent_is_half_a_decibel_where_the_amplifier_goes_so_far() {
        // QEMU's codec: 74 steps of 1 dB, the last of them 0 dB.
        let q = Amp::parse(0x8003_4A4A);
        assert_eq!((q.steps(), q.range(), q.mutes), (74, 296, true));
        assert_eq!([100, 99, 98, 50, 20, 1, 0].map(|p| q.step(p)), [74, 73, 73, 49, 34, 24, 24]);
        // A laptop's: 87 steps of 0.75 dB.
        let r = Amp::parse(0x0002_5757);
        assert_eq!((r.range(), r.mutes), (261, false));
        assert_eq!([100, 50, 0].map(|p| r.step(p)), [87, 54, 20]);
        // 31 steps of 1 dB do not reach 50 dB: the percent share what there is.
        let s = Amp::parse(0x8003_1F1F);
        assert_eq!([100, 50, 0].map(|p| s.step(p)), [31, 15, 0]);
    }

    #[test]
    fn it_never_amplifies_and_never_leaves_its_steps() {
        for caps in (0..=0xFFFF_FFFFu64).step_by(65_521 * 3).map(|c| c as u32) {
            let a = Amp::parse(caps);
            let steps: [u32; 101] = core::array::from_fn(|p| a.step(p as u32));
            assert_eq!((steps[100], a.step(1000)), (a.steps(), a.steps()));
            assert!(a.steps() <= caps & 0x7F && a.steps() <= caps >> 8 & 0x7F);
            assert!(steps.windows(2).all(|w| w[0] <= w[1]), "{caps:#x}");
        }
        // Only a mute, and one that can only amplify: no volume.
        assert_eq!((Amp::parse(0x8000_0000).range(), Amp::parse(0x0003_0300).range()), (0, 0));
    }
}
