extern crate alloc;

use alloc::{vec, vec::Vec};
use aurora_crypto::update::{verify_manifest, Verified, MANIFEST_LEN};
use uefi::{boot, cstr16, entry, guid, runtime, system, CStr16, Status};
use uefi::proto::{
    console::text::Key,
    device_path::DevicePath,
    loaded_image::LoadedImage,
    media::file::{Directory, File, FileAttribute, FileInfo, FileMode},
};

const MAX_IMAGE: usize = 32 * 1024 * 1024;
const VENDOR: runtime::VariableVendor = runtime::VariableVendor(guid!("b8792d84-9621-4419-8034-d3655b067e9c"));
const NAME: &CStr16 = cstr16!("AuroraBootState1");
const MAGIC: &[u8; 8] = b"AURABST1";
type EfiResult<T> = Result<T, Status>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Slot { A, B }
impl Slot {
    fn other(self) -> Self { if self == Self::A { Self::B } else { Self::A } }
    fn paths(self) -> (&'static CStr16, &'static CStr16) {
        match self {
            Self::A => (cstr16!("\\aurora\\slots\\a.efi"), cstr16!("\\aurora\\slots\\a.man")),
            Self::B => (cstr16!("\\aurora\\slots\\b.efi"), cstr16!("\\aurora\\slots\\b.man")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Identity { generation: u64, digest: [u8; 32] }
impl From<Verified> for Identity {
    fn from(v: Verified) -> Self { Self { generation: v.generation(), digest: v.digest() } }
}
impl Identity {
    fn from_bytes(b: &[u8]) -> Self {
        Self { generation: u64::from_le_bytes(b[..8].try_into().unwrap()), digest: b[8..40].try_into().unwrap() }
    }
    fn write(self, b: &mut [u8]) {
        b[..8].copy_from_slice(&self.generation.to_le_bytes());
        b[8..40].copy_from_slice(&self.digest);
    }
}

#[derive(Clone, Copy)]
struct State { active: Slot, confirmed: Identity, attempted: Option<Identity> }
impl State {
    const LEN: usize = 96;

    fn load() -> EfiResult<Option<Self>> {
        let mut b = [0; Self::LEN];
        let (b, attributes) = match runtime::get_variable(NAME, &VENDOR, &mut b) {
            Ok(x) => x,
            Err(e) if e.status() == Status::NOT_FOUND => return Ok(None),
            Err(e) => return Err(e.status()),
        };
        if b.len() != Self::LEN || &b[..8] != MAGIC || b[9..16] != [0; 7]
            || attributes != Self::attributes() { return Err(Status::COMPROMISED_DATA); }
        let active = match b[8] { 0 => Slot::A, 1 => Slot::B, _ => return Err(Status::COMPROMISED_DATA) };
        let confirmed = Identity::from_bytes(&b[16..56]);
        let attempted = Identity::from_bytes(&b[56..96]);
        if confirmed.generation == 0 || (attempted.generation == 0 && attempted.digest != [0; 32])
            || (attempted.generation != 0 && attempted.generation <= confirmed.generation) {
            return Err(Status::COMPROMISED_DATA);
        }
        Ok(Some(Self { active, confirmed, attempted: (attempted.generation != 0).then_some(attempted) }))
    }

    fn attributes() -> runtime::VariableAttributes {
        runtime::VariableAttributes::NON_VOLATILE | runtime::VariableAttributes::BOOTSERVICE_ACCESS
    }

    fn save(self) -> EfiResult<()> {
        let mut b = [0; Self::LEN];
        b[..8].copy_from_slice(MAGIC);
        b[8] = (self.active == Slot::B) as u8;
        self.confirmed.write(&mut b[16..56]);
        if let Some(id) = self.attempted { id.write(&mut b[56..96]); }
        runtime::set_variable(NAME, &VENDOR, Self::attributes(), &b).map_err(|e| e.status())?;
        // Do not dispatch a trial unless its consumed state can be read back.
        if !Self::load()?.is_some_and(|s| s.active == self.active &&
            s.confirmed == self.confirmed && s.attempted == self.attempted) {
            return Err(Status::DEVICE_ERROR);
        }
        Ok(())
    }
}

fn say(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    system::with_stdout(|out| { let _ = writeln!(out, "{args}"); });
    // Mirror only status text (never keys or payloads) to the x86 debug port
    // for unattended QEMU checks, and do not access the port in release builds.
    if matches!(option_env!("AURORA_AB_QEMU_LOG"), Some("1")) {
        struct Debug;
        impl Write for Debug {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                for b in s.bytes() {
                    unsafe { core::arch::asm!("out dx, al", in("dx") 0x402u16, in("al") b, options(nomem, nostack)); }
                }
                Ok(())
            }
        }
        let _ = writeln!(Debug, "{args}");
    }
}

fn read(root: &mut Directory, name: &CStr16, limit: usize) -> EfiResult<Vec<u8>> {
    let mut file = root.open(name, FileMode::Read, FileAttribute::empty()).map_err(|e| e.status())?
        .into_regular_file().ok_or(Status::UNSUPPORTED)?;
    let info = file.get_boxed_info::<FileInfo>().map_err(|e| e.status())?;
    let len = usize::try_from(info.file_size()).map_err(|_| Status::BAD_BUFFER_SIZE)?;
    if len == 0 || len > limit { return Err(Status::BAD_BUFFER_SIZE); }
    let mut bytes = vec![0; len];
    if file.read(&mut bytes).map_err(|e| e.status())? != len ||
        file.read(&mut [0]).map_err(|e| e.status())? != 0 { return Err(Status::END_OF_FILE); }
    Ok(bytes)
}

fn verified(slot: Slot, key: &[u8; 32]) -> EfiResult<(Identity, Vec<u8>)> {
    let mut fs = boot::get_image_file_system(boot::image_handle()).map_err(|e| e.status())?;
    let mut root = fs.open_volume().map_err(|e| e.status())?;
    let (efi, manifest) = slot.paths();
    let manifest = read(&mut root, manifest, MANIFEST_LEN)?;
    let bytes = read(&mut root, efi, MAX_IMAGE)?;
    let identity = verify_manifest(key, &manifest, &bytes).map_err(|_| Status::SECURITY_VIOLATION)?;
    Ok((identity.into(), bytes))
}

fn dispatch(bytes: Vec<u8>) -> EfiResult<()> {
    let parent = boot::image_handle();
    let child = {
        let loaded = boot::open_protocol_exclusive::<LoadedImage>(parent).map_err(|e| e.status())?;
        let device = loaded.device().ok_or(Status::NOT_FOUND)?;
        let path = boot::open_protocol_exclusive::<DevicePath>(device).map_err(|e| e.status())?;
        boot::load_image(parent, boot::LoadImageSource::FromBuffer { buffer: &bytes, file_path: Some(&path) })
            .map_err(|e| e.status())?
    };
    drop(bytes);
    boot::start_image(child).map_err(|e| e.status())
}

fn confirmation_requested() -> bool {
    say(format_args!("Aurora A/B: press C to confirm the previously tried image"));
    for _ in 0..30 {
        if system::with_stdin(|input| input.read_key().ok().flatten()).is_some_and(
            |key| matches!(key, Key::Printable(c) if matches!(u16::from(c), 67 | 99))) { return true; }
        boot::stall(100_000);
    }
    false
}

fn select(key: &[u8; 32]) -> EfiResult<()> {
    let mut state = match State::load()? {
        Some(s) => s,
        None => {
            let (confirmed, _) = verified(Slot::A, key)?;
            let s = State { active: Slot::A, confirmed, attempted: None };
            s.save()?;
            say(format_args!("Aurora A/B: initialized confirmed A generation {}", confirmed.generation));
            // Give the factory image a boot before offering an upgrade.
            return boot_confirmed(s, key);
        }
    };
    let other = state.active.other();
    match verified(other, key) {
        Ok((id, bytes)) if id.generation > state.confirmed.generation => {
            if state.attempted == Some(id) && confirmation_requested() {
                state = State { active: other, confirmed: id, attempted: None };
                state.save()?;
                say(format_args!("Aurora A/B: confirmed {other:?} generation {}", id.generation));
                return dispatch(bytes);
            }
            if state.attempted.is_none_or(|old| id.generation > old.generation) {
                state.attempted = Some(id);
                state.save()?;
                say(format_args!("Aurora A/B: trial {other:?} generation {}", id.generation));
                let result = dispatch(bytes);
                say(format_args!("Aurora A/B: trial returned {result:?}, trying confirmed slot"));
            }
        }
        Err(e) if e != Status::NOT_FOUND => say(format_args!("Aurora A/B: inactive {other:?} rejected: {e:?}")),
        _ => {}
    }
    boot_confirmed(state, key)
}

fn boot_confirmed(state: State, key: &[u8; 32]) -> EfiResult<()> {
    let (id, bytes) = verified(state.active, key)?;
    if id != state.confirmed { return Err(Status::SECURITY_VIOLATION); }
    say(format_args!("Aurora A/B: booting confirmed {:?} generation {}", state.active, id.generation));
    dispatch(bytes)
}

fn trusted_key() -> Option<[u8; 32]> {
    let input = option_env!("AURORA_UPDATE_PUB_HEX")?.as_bytes();
    if input.len() != 64 { return None; }
    let nibble = |b| match b { b'0'..=b'9' => Some(b - b'0'), b'a'..=b'f' => Some(b - b'a' + 10), _ => None };
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = (nibble(input[i * 2])? << 4) | nibble(input[i * 2 + 1])?;
    }
    Some(key)
}

#[entry]
fn main() -> Status {
    let Some(key) = trusted_key() else {
        say(format_args!("Aurora A/B: no trusted update key built into selector"));
        return Status::SECURITY_VIOLATION;
    };
    match select(&key) {
        Ok(()) => Status::SUCCESS,
        Err(e) => { say(format_args!("Aurora A/B: boot refused: {e:?}")); e }
    }
}
