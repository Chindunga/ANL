//! What a program can ask for where its work is done: a Vulkan device or the processor. A shader or an image beyond it is refused, so
//! a program looks here first and chooses what fits. What is in [`Abilities::BASE`] every place can do.
use super::{pipeline::{MAX_GROUPS, MAX_SETS, MAX_SIDE, MAX_TARGETS}, shader::{MAX_BINDINGS, MAX_GROUP, MAX_LOCATIONS, MAX_PUSH, MAX_SHARED}};

/// Numbers are the most there can be. (Later versions may know more.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Abilities {
    /// What shaders may use: the subset of SPIR-V of this number (docs/AGX.md, "Profile 1").
    pub profile: u32,
    /// The newest version of SPIR-V: `(1, 3)`, say.
    pub spirv: (u8, u8),
    /// Depth images with a mark for each pixel, and pipelines that use the marks.
    pub marks: bool,
    /// Shaders for corners, and those for pixels, may have storage buffers and images to write to.
    pub vertex_writes: bool,
    pub fragment_writes: bool,
    /// A shader may read, and write, pixels of an image without saying of which format it is.
    pub unnamed_reads: bool,
    pub unnamed_writes: bool,
    /// A shader for pixels may give colours for some images of a pass and none for the others.
    pub some_images: bool,
    /// A shader for corners may ask for the first corner and the first copy of its draw. (`SV_InstanceID` and `SV_VertexID` in Slang do.)
    pub draw_places: bool,
    /// Pixels along a side of an image, and in how many sizes a texture can be.
    pub side: u32,
    pub sizes: u32,
    /// Images of colours that one pass draws on.
    pub targets: u32,
    /// Bytes of one buffer (all have to fit the limit of the program, too), and of push constants.
    pub uniform_bytes: u32,
    pub storage_bytes: u32,
    pub push_bytes: u32,
    /// Workgroups of a run, invocations of a group in each direction and in all, and bytes they share.
    pub groups: [u32; 3],
    pub group: [u32; 3],
    pub group_invocations: u32,
    pub group_bytes: u32,
    /// Sets of bindings, and how many of each kind a pipeline may have.
    pub sets: u32,
    pub uniforms: u32,
    pub storages: u32,
    pub images: u32,
    pub textures: u32,
    pub samplers: u32,
    /// Locations of what a corner has, buffers it comes from, and locations between the shader for corners and the one for pixels.
    pub attributes: u32,
    pub vertex_buffers: u32,
    pub between: u32,
    /// Colours, storage buffers and storage images of a shader for pixels, together.
    pub fragment_gives: u32,
}

const MARKS: u32 = 1;
const VERTEX_WRITES: u32 = 2;
const FRAGMENT_WRITES: u32 = 4;
const UNNAMED_READS: u32 = 8;
const UNNAMED_WRITES: u32 = 16;
const SOME_IMAGES: u32 = 32;
const DRAW_PLACES: u32 = 64;

impl Abilities {
    /// What every place can do: a program that asks for no more than this runs everywhere. (A Vulkan device that can do less is not used; most
    /// of it is what Vulkan itself demands.)
    pub const BASE: Abilities = Abilities {
        profile: 1, spirv: (1, 3), marks: false, vertex_writes: false, fragment_writes: false, unnamed_reads: false, unnamed_writes: false, some_images: false, draw_places: false,
        side: 4096, sizes: 1, targets: 4, uniform_bytes: 16 << 10, storage_bytes: 1 << 20, push_bytes: 128,
        groups: [MAX_GROUPS; 3], group: [128, 128, 64], group_invocations: 128, group_bytes: 16 << 10,
        sets: 4, uniforms: 12, storages: 4, images: 4, textures: 16, samplers: 16,
        attributes: 16, vertex_buffers: 16, between: 16, fragment_gives: 4,
    };
    /// All that AGX itself lets through, where all buffers together may have so many bytes: what the processor can do.
    pub const fn all(bytes: u64) -> Abilities {
        let bytes = if bytes > (u32::MAX & !3) as u64 { u32::MAX & !3 } else { bytes as u32 & !3 };
        const MOST: u32 = MAX_BINDINGS as u32;
        Abilities {
            profile: 1, spirv: (1, 6), marks: true, vertex_writes: true, fragment_writes: true, unnamed_reads: true, unnamed_writes: true, some_images: true, draw_places: true,
            side: MAX_SIDE, sizes: MAX_SIDE.ilog2() + 1, targets: MAX_TARGETS as u32, uniform_bytes: bytes, storage_bytes: bytes, push_bytes: MAX_PUSH,
            groups: [MAX_GROUPS; 3], group: [MAX_GROUP; 3], group_invocations: MAX_GROUP, group_bytes: MAX_SHARED,
            sets: MAX_SETS, uniforms: MOST, storages: MOST, images: MOST, textures: MOST, samplers: MOST,
            attributes: MAX_LOCATIONS, vertex_buffers: MAX_LOCATIONS, between: MAX_LOCATIONS, fragment_gives: MAX_TARGETS as u32 + MOST,
        }
    }
    /// What both can do.
    pub fn both(self, o: Abilities) -> Abilities {
        let (a, b) = (self.words(), o.words());
        let mut w: [u32; WORDS] = core::array::from_fn(|i| a[i].min(b[i]));
        w[AT_YES] = a[AT_YES] & b[AT_YES];
        Self::from_words(&w).unwrap_or(Self::BASE)
    }
    /// Whether all of `needs` can be done here.
    pub fn covers(&self, needs: &Abilities) -> bool { self.both(*needs) == *needs }

    /// Written down between a program and its worker. (More words come at the end, if there are to be more.)
    pub fn words(&self) -> [u32; WORDS] {
        let yes = [(self.marks, MARKS), (self.vertex_writes, VERTEX_WRITES), (self.fragment_writes, FRAGMENT_WRITES), (self.unnamed_reads, UNNAMED_READS), (self.unnamed_writes, UNNAMED_WRITES), (self.some_images, SOME_IMAGES), (self.draw_places, DRAW_PLACES)];
        [self.profile, u32::from(self.spirv.0) << 8 | u32::from(self.spirv.1), yes.iter().map(|y| u32::from(y.0) * y.1).sum(),
            self.side, self.sizes, self.targets, self.uniform_bytes, self.storage_bytes, self.push_bytes,
            self.groups[0], self.groups[1], self.groups[2], self.group[0], self.group[1], self.group[2], self.group_invocations, self.group_bytes,
            self.sets, self.uniforms, self.storages, self.images, self.textures, self.samplers, self.attributes, self.vertex_buffers, self.between, self.fragment_gives]
    }
    /// None: these are too few.
    pub fn from_words(w: &[u32]) -> Option<Abilities> {
        let w: &[u32; WORDS] = w.first_chunk()?;
        let is = |y: u32| w[AT_YES] & y != 0;
        Some(Abilities {
            profile: w[0], spirv: ((w[1] >> 8) as u8, w[1] as u8), marks: is(MARKS), vertex_writes: is(VERTEX_WRITES), fragment_writes: is(FRAGMENT_WRITES),
            unnamed_reads: is(UNNAMED_READS), unnamed_writes: is(UNNAMED_WRITES), some_images: is(SOME_IMAGES), draw_places: is(DRAW_PLACES),
            side: w[3], sizes: w[4], targets: w[5], uniform_bytes: w[6], storage_bytes: w[7], push_bytes: w[8],
            groups: [w[9], w[10], w[11]], group: [w[12], w[13], w[14]], group_invocations: w[15], group_bytes: w[16],
            sets: w[17], uniforms: w[18], storages: w[19], images: w[20], textures: w[21], samplers: w[22], attributes: w[23], vertex_buffers: w[24], between: w[25], fragment_gives: w[26],
        })
    }
}
pub const WORDS: usize = 27;
const AT_YES: usize = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_down_is_read_again() {
        let all = Abilities::all(48 << 20);
        for a in [Abilities::BASE, all] { assert_eq!(Abilities::from_words(&a.words()), Some(a)); }
        // Each word is another number, and what comes after them does no harm.
        let odd: [u32; WORDS + 2] = core::array::from_fn(|i| match i { 1 => 0x106, AT_YES => 0b10_1010, i => 1000 + i as u32 });
        assert_eq!(Abilities::from_words(&odd).unwrap().words(), odd[..WORDS]);
        assert_eq!(Abilities::from_words(&odd[..WORDS - 1]), None);
    }
    #[test]
    fn what_both_can_do() {
        let all = Abilities::all(u64::MAX);
        assert!(all.covers(&Abilities::BASE) && !Abilities::BASE.covers(&all) && all.covers(&all));
        assert_eq!(all.both(Abilities::BASE), Abilities::BASE);
        let (a, b) = (Abilities { marks: true, side: 5000, ..Abilities::BASE }, Abilities { some_images: true, push_bytes: 200, ..Abilities::BASE });
        assert_eq!(a.both(b), Abilities::BASE);
        assert!(!a.covers(&b) && !b.covers(&a));
    }
}
