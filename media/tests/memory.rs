//! How much memory the Player's reader needs for long files: it takes them in parts, so a song of ten minutes and a film
//! with more pictures than fit into any list of whole ones cost about as much as short ones.
use media::{source::Source, Error, Media, Result};
use std::alloc::{GlobalAlloc, Layout, System};
use std::os::unix::fs::FileExt;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counted;
static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
fn more(n: usize) { let now = NOW.fetch_add(n, Relaxed) + n; MOST.fetch_max(now, Relaxed); }
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { more(l.size()); unsafe { System.alloc(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { NOW.fetch_sub(l.size(), Relaxed); unsafe { System.dealloc(p, l) } }
}
#[global_allocator]
static MEMORY: Counted = Counted;

struct Disk { f: std::fs::File, len: u64 }
impl Source for Disk {
    fn len(&self) -> u64 { self.len }
    fn read(&self, at: u64, buf: &mut [u8]) -> Result<()> { self.f.read_exact_at(buf, at).map_err(|_| Error::Truncated) }
}

fn made(name: &str, how: &str) -> Disk {
    let d = format!("{}/target/media-tests", env!("CARGO_MANIFEST_DIR").trim_end_matches("/media"));
    std::fs::create_dir_all(&d).unwrap();
    let p = format!("{d}/{name}");
    let ok = Command::new("sh").arg("-c").arg(format!("ffmpeg -y -loglevel error {how} {p}")).status().unwrap();
    assert!(ok.success(), "ffmpeg {how}");
    let f = std::fs::File::open(p).unwrap();
    let len = f.metadata().unwrap().len();
    Disk { f, len }
}

/// The most memory (bytes) that `run` had at a time.
fn most(run: impl FnOnce()) -> usize {
    let before = NOW.load(Relaxed);
    MOST.store(before, Relaxed);
    run();
    MOST.load(Relaxed) - before
}

/// One test, so that nothing else is counted.
#[test]
fn long_files_take_little_memory() {
    let song = made("long-song.mp3", "-f lavfi -i sine=frequency=330:sample_rate=44100 -t 600 -ac 2 -c:a libmp3lame -b:a 128k");
    let m = most(|| {
        let mut m = Media::open(&song, "song.mp3").unwrap();
        assert!((599_000..601_000).contains(&m.duration_ms()), "{} ms", m.duration_ms());
        let s = m.sound.as_mut().unwrap();
        let (mut pcm, mut n) = (vec![0i16; 8192], 0u64);
        loop {
            let got = s.read(&song, &mut pcm).unwrap();
            if got == 0 { break; }
            n += got as u64 / 2;
        }
        assert!((599 * 48000..601 * 48000).contains(&n), "{n} samples");
    });
    println!("ten minutes of MP3: {} KiB", m >> 10);
    assert!(m < 4 << 20, "{m} bytes for a song of ten minutes (its sound is 115 MB)");

    // More pictures than were allowed at all before (36,000), with sound.
    let film = made("long-film.mp4", "-f lavfi -i color=gray:size=32x32:rate=60:duration=1200 -f lavfi -i sine=frequency=330:sample_rate=48000:duration=1200 \
        -c:v libx264 -preset ultrafast -pix_fmt yuv420p -g 300 -bf 0 -c:a aac -b:a 32k");
    let m = most(|| {
        let mut m = Media::open(&film, "film.mp4").unwrap();
        assert!((1_199_000..1_201_000).contains(&m.duration_ms()), "{} ms", m.duration_ms());
        let v = m.native_video.as_mut().unwrap();
        for part in [1u64, 5, 9, 3] {
            let to = part * 120_000_000;
            let at = v.seek(&film, to, 0).unwrap().unwrap();
            assert!(at <= to && to - at <= 5_000_000, "{at} us for {to}");
            while !v.ready() { v.pump(&film).unwrap(); }
            assert!(v.present(at, Vec::new()).unwrap().is_some());
        }
        let (s, mut pcm) = (m.sound.as_mut().unwrap(), vec![0i16; 8192]);
        s.seek(1000 * 48000);
        assert!(s.read(&film, &mut pcm).unwrap() > 0 && s.position() > 1000 * 48000);
    });
    println!("a film of 72,000 pictures: {} KiB", m >> 10);
    assert!(m < 12 << 20, "{m} bytes for a film of 72,000 pictures");
}
