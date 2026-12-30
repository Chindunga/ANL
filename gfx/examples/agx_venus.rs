//! AGX's Vulkan device (`agx::venus`) against the real other side: virglrenderer, as a virtual machine's host has it, and a
//! Vulkan driver behind it (Mesa's lavapipe will do). What the shaders of tools/agx-vulkan make there is compared with the
//! interpreter's. With `--record <file>` two jobs' messages are kept, for the host tests (gfx/tests/venus.rs). Needs libvirglrenderer.so.1 (1.0 or newer) and its render server; nothing is linked, it is loaded.
#[allow(dead_code)]
#[path = "../tests/shaders/jobs.rs"]
mod jobs;
#[path = "../tests/compute/run.rs"]
mod run;
#[path = "../tests/compute/rules.rs"]
mod rules;
use aurora_gfx::agx::compute::{self, Worker};
use aurora_gfx::agx::venus::{call::Memory, device::{marked, Device, Error, Host, Limits, Lost, Until, Use, MARK}, proof};
use std::{collections::HashMap, ffi::{c_char, c_int, c_void, CString}, process::ExitCode, sync::atomic::{AtomicU64, Ordering}, time::{Duration, Instant}};

extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
}
#[repr(C)]
struct Callbacks { version: c_int, write_fence: extern "C" fn(*mut c_void, u32), gl: [usize; 3], drm_fd: usize, write_context_fence: extern "C" fn(*mut c_void, u32, u32, u64), server_fd: usize, egl: usize }
#[repr(C)]
struct Blob { resource: u32, context: u32, memory: u32, flags: u32, id: u64, bytes: u64, iov: usize, iovs: u32 }
/// The last fence of each timeline that was passed.
static PASSED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
extern "C" fn fence(_: *mut c_void, _: u32) {}
extern "C" fn context_fence(_: *mut c_void, _: u32, ring: u32, id: u64) { PASSED[ring as usize].fetch_max(id, Ordering::SeqCst); }

const CONTEXT: u32 = 1;
const ANSWERS: u32 = 1;
const ROOM: u64 = 65536;
struct Api {
    submit: extern "C" fn(*const c_void, c_int, c_int) -> c_int,
    fence: extern "C" fn(u32, u32, u32, u64) -> c_int,
    poll: extern "C" fn(u32),
    blob: extern "C" fn(*const Blob) -> c_int,
    map: extern "C" fn(u32, *mut *mut c_void, *mut u64) -> c_int,
    unmap: extern "C" fn(u32) -> c_int,
    unref: extern "C" fn(u32),
}
struct Renderer { api: Api, windows: HashMap<u32, (*mut u8, u64)>, next: u32, fences: u64, answers: *mut u8, sent: (u64, u64), record: Option<Vec<u8>>, most: u64 }
impl Renderer {
    fn new() -> Result<Self, String> {
        // SAFETY: the functions are used as virglrenderer.h declares them.
        unsafe {
            let lib = dlopen(c"libvirglrenderer.so.1".as_ptr(), 2);
            if lib.is_null() { return Err("libvirglrenderer.so.1 is not here".into()); }
            macro_rules! f { ($n:literal, $t:ty) => { { let p = dlsym(lib, concat!("virgl_renderer_", $n, "\0").as_ptr().cast()); if p.is_null() { return Err(format!("virgl_renderer_{} is not in it", $n)); } std::mem::transmute::<*mut c_void, $t>(p) } } }
            let init = f!("init", extern "C" fn(*mut c_void, c_int, *const Callbacks) -> c_int);
            let context = f!("context_create_with_flags", extern "C" fn(u32, u32, u32, *const c_char) -> c_int);
            let callbacks: &'static Callbacks = Box::leak(Box::new(Callbacks { version: 3, write_fence: fence, gl: [0; 3], drm_fd: 0, write_context_fence: context_fence, server_fd: 0, egl: 0 }));
            const VENUS: c_int = 1 << 6;
            const NO_VIRGL: c_int = 1 << 7;
            const RENDER_SERVER: c_int = 1 << 9;
            let how = init(std::ptr::from_ref(callbacks).cast_mut().cast(), VENUS | NO_VIRGL | RENDER_SERVER, callbacks);
            if how != 0 { return Err(format!("virgl_renderer_init: {how}")); }
            let name = CString::new("agx").unwrap();
            let how = context(CONTEXT, 4, 3, name.as_ptr());
            if how != 0 { return Err(format!("no Venus context: {how}")); }
            let api = Api {
                submit: f!("submit_cmd", extern "C" fn(*const c_void, c_int, c_int) -> c_int),
                fence: f!("context_create_fence", extern "C" fn(u32, u32, u32, u64) -> c_int),
                poll: f!("context_poll", extern "C" fn(u32)),
                blob: f!("resource_create_blob", extern "C" fn(*const Blob) -> c_int),
                map: f!("resource_map", extern "C" fn(u32, *mut *mut c_void, *mut u64) -> c_int),
                unmap: f!("resource_unmap", extern "C" fn(u32) -> c_int),
                unref: f!("resource_unref", extern "C" fn(u32)),
            };
            let mut r = Self { api, windows: HashMap::new(), most: u64::MAX, next: ANSWERS + 1, fences: 0, answers: std::ptr::null_mut(), sent: (0, 0), record: None };
            r.answers = r.window(ANSWERS, 0, ROOM).map_err(|_| "no memory for answers")?;
            Ok(r)
        }
    }
    fn window(&mut self, resource: u32, id: u64, bytes: u64) -> Result<*mut u8, Lost> {
        let b = Blob { resource, context: CONTEXT, memory: 2, flags: 1, id, bytes, iov: 0, iovs: 0 };
        if (self.api.blob)(&b) != 0 { return Err(Lost); }
        let (mut at, mut size) = (std::ptr::null_mut(), 0);
        if (self.api.map)(resource, &mut at, &mut size) != 0 || size < bytes { return Err(Lost); }
        Ok(at.cast())
    }
    fn at(&self, window: u32, at: u64, n: usize) -> Result<*mut u8, Lost> {
        let (p, bytes) = self.windows.get(&window).ok_or(Lost)?;
        if at + n as u64 > *bytes { return Err(Lost); }
        // SAFETY: inside the mapping.
        Ok(unsafe { p.add(at as usize) })
    }
}
impl Host for Renderer {
    fn send(&mut self, stream: &[u8], until: Until, answer: &mut [u8]) -> Result<(), Lost> {
        // SAFETY: the mapping is `ROOM` bytes.
        unsafe { std::ptr::write_bytes(self.answers, 0, ROOM as usize) };
        self.sent = (self.sent.0 + 1, self.sent.1 + stream.len() as u64);
        if (self.api.submit)(stream.as_ptr().cast(), CONTEXT as c_int, stream.len() as c_int / 4) != 0 { eprintln!("message {} was refused", self.sent.0); return Err(Lost); }
        let t0 = Instant::now();
        let fence = match until { Until::Called => None, Until::Done(t) => { self.fences += 1; if (self.api.fence)(CONTEXT, 1, t, self.fences) != 0 { return Err(Lost); } Some(t as usize) } };
        // SAFETY: the mark is the end of the mapping.
        while !match fence { Some(ring) => PASSED[ring].load(Ordering::SeqCst) >= self.fences, None => marked(&unsafe { std::ptr::read_volatile(self.answers.add((ROOM - MARK) as usize).cast::<[u8; MARK as usize]>()) }) } {
            if t0.elapsed() > Duration::from_secs(5) { eprintln!("message {}: no sign of it", self.sent.0); return Err(Lost); }
            (self.api.poll)(CONTEXT);
            std::thread::sleep(Duration::from_micros(20));
        }
        // SAFETY: as above.
        unsafe { std::ptr::copy_nonoverlapping(self.answers, answer.as_mut_ptr(), answer.len().min(ROOM as usize)) };
        if let Some(r) = &mut self.record {
            for part in [stream, &answer[..answer.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1)]] { r.extend((part.len() as u32).to_le_bytes()); r.extend(part); }
        }
        if std::env::var_os("SHOW").is_some() { eprintln!("message {} ({} bytes): {:?}", self.sent.0, stream.len(), &answer[..32]); }
        Ok(())
    }
    fn answers(&self) -> (u32, u64) { (ANSWERS, ROOM) }
    fn share(&mut self, memory: Memory, bytes: u64) -> Result<Option<u32>, Lost> {
        if bytes > self.most { return Ok(None); }
        let id = self.next;
        self.next += 1;
        let p = self.window(id, memory.raw(), bytes)?;
        self.windows.insert(id, (p, bytes));
        Ok(Some(id))
    }
    fn unshare(&mut self, window: u32) { if self.windows.remove(&window).is_some() { (self.api.unmap)(window); (self.api.unref)(window); } }
    // SAFETY: `at` has checked the part of the mapping.
    fn write(&mut self, window: u32, at: u64, data: &[u8]) -> Result<(), Lost> { let p = self.at(window, at, data.len())?; unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) }; Ok(()) }
    fn read(&mut self, window: u32, at: u64, out: &mut [u8]) -> Result<(), Lost> { let p = self.at(window, at, out.len())?; unsafe { std::ptr::copy_nonoverlapping(p, out.as_mut_ptr(), out.len()) }; Ok(()) }
}

fn main() -> ExitCode {
    let record = { let mut a = std::env::args().skip(1); match (a.next().as_deref(), a.next()) { (None, _) => None, (Some("--record"), Some(f)) => Some(f), _ => { eprintln!("usage: agx_venus [--record <file>]"); return ExitCode::from(2); } } };
    let mut host = match Renderer::new() { Ok(h) => h, Err(e) => { eprintln!("{e}"); return ExitCode::from(2); } };
    if let Some(f) = record {
        host.record = Some(Vec::new());
        let mut w = Worker::on_device(Device::open(host, Limits::default()).expect("a device"), compute::Limits::default());
        for job in run::kept() { run::run(&mut w, &job, true).expect("the job"); }
        let d = w.into_device().unwrap();
        std::fs::write(f, d.close().record.unwrap()).expect("the file");
        return ExitCode::SUCCESS;
    }
    let d = Device::open(host, Limits::default()).expect("a device");
    let p = &d.adapter.properties;
    let v = |n: u32| format!("{}.{}.{}", n >> 22 & 127, n >> 12 & 1023, n & 4095);
    println!("{} (Vulkan {}, used as {}): {} kinds of memory, {:?} workgroups", p.name, v(p.version), v(d.adapter.version), d.adapter.memories.kinds.len(), p.groups);
    let (mut same, mut wrong) = (0, 0);
    // As `gpud` does it for a program.
    let mut w = Worker::on_device(d, compute::Limits::default());
    for job in jobs::all() {
        for optimized in [false, true] {
            let t0 = Instant::now();
            let got = match run::run(&mut w, &job, optimized) { Ok(g) => g, Err(e) => { println!("{}: {e:?}", job.name); wrong += 1; break; } };
            let ms = t0.elapsed().as_secs_f32() * 1000.0;
            // (Marks do not leave the device. rules.rs looks at them by drawing.)
            let want: HashMap<_, _> = job.run(optimized).unwrap().into_iter().filter(|r| !r.0.ends_with(".stencil")).collect();
            if got.len() != want.len() { println!("{}: {} results, not {}", job.name, got.len(), want.len()); wrong += 1; }
            for (name, g) in &got {
                match job.near.check(name, g, &want[name]) { Ok(()) => { println!("{name}{}: the same as the interpreter's ({} bytes, {ms:.1} ms)", if optimized { " (optimized)" } else { "" }, g.len()); same += 1; } Err(e) => { println!("{e}"); wrong += 1; } }
            }
        }
    }
    // And as the rules say, whoever does the work.
    let broken = rules::broken(&mut w);
    for b in &broken { println!("not as it should be: {b}"); }
    wrong += broken.len();
    // All buffers together, not each of them.
    let most = w.limits().bytes;
    let half = w.buffer(most / 2, Use::Storage).expect("half of what it may have");
    if w.buffer(most / 2 + 4, Use::Storage) != Err(compute::Error::Limit) { println!("buffers beyond the limit were made"); wrong += 1; }
    w.drop(half).expect("the buffer");
    if w.used() + w.used_images() != 0 { println!("{} bytes of the jobs' buffers and {} of images were not given back", w.used(), w.used_images()); wrong += 1; }
    let mut d = w.into_device().expect("a device");
    match proof::compute(&mut d, 5) { Ok(()) => println!("the proof holds"), Err(e) => { println!("the proof fails: {e:?}"); wrong += 1; } }
    d.sweep();
    d.rest();
    if d.used() != 0 { println!("{} bytes of device memory were not given back", d.used()); wrong += 1; }
    // More than it may have, and something that does not fit.
    if d.buffer(1 << 40, Use::Storage).err() != Some(Error::Limit) { println!("a buffer beyond every limit was made"); wrong += 1; }
    // As much as a program may have at once, more than once.
    for bytes in [24 << 20, 36 << 20, 48 << 20, 36 << 20] {
        let t0 = Instant::now();
        let mut back = [0xFF; 8];
        let r = d.buffer(bytes, Use::Storage).and_then(|b| { d.write(&b, bytes - 4, &[7; 4])?; d.read(&b, bytes - 8, &mut back) });
        if r.is_err() || back != [0, 0, 0, 0, 7, 7, 7, 7] { println!("a buffer of {bytes} bytes: {r:?}, {back:?}"); wrong += 1; } else { println!("a buffer of {} MiB in {:.1} ms", bytes >> 20, t0.elapsed().as_secs_f32() * 1000.0); }
    }
    // Where there is no room for its memory it is refused, and nothing else happens.
    d.host().most = 4096;
    if d.buffer(8192, Use::Storage).err() != Some(Error::Limit) { println!("a buffer was made that there was no room for"); wrong += 1; }
    d.host().most = u64::MAX;
    if d.used() != 0 || d.buffer(8192, Use::Storage).is_err() { println!("after a buffer that there was no room for nothing goes on"); wrong += 1; }
    if d.is_lost() { println!("the device was lost"); wrong += 1; }
    // Nonsense in the stream: the other side ends the context, and the device says it is lost instead of waiting for ever.
    let mut answer = [0; 16];
    let _ = d.host().send(&[0xFF; 16], Until::Called, &mut answer);
    let after = d.buffer(64, Use::Storage).err();
    if after != Some(Error::Lost) || !d.is_lost() { println!("after nonsense in the stream: {after:?}"); wrong += 1; } else { println!("after nonsense in the stream the device is lost, and says so"); }
    let (n, bytes) = d.close().sent;
    println!("{same} results the same, {wrong} wrong; {n} messages, {bytes} bytes");
    if wrong == 0 && same > 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
