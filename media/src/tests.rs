//! Host tests: ffmpeg makes the files, and also decodes them for reference.
extern crate std;
use super::*;
use playback::{Playback, Sink};
use source::Pieces;
use std::process::Command;
use std::{format, fs, string::String, vec, vec::Vec};

fn dir() -> String {
    let d = format!("{}/target/media-tests", env!("CARGO_MANIFEST_DIR").trim_end_matches("/media"));
    fs::create_dir_all(&d).unwrap();
    d
}
fn ffmpeg(args: &str) {
    let ok = Command::new("sh").arg("-c").arg(format!("ffmpeg -y -loglevel error {}", args)).status().unwrap();
    assert!(ok.success(), "ffmpeg {}", args);
}
fn s16(path: &str, rate: u32, ch: u32) -> Vec<i16> {
    let out = format!("{}.ref.raw", path);
    ffmpeg(&format!("-i {} -f s16le -ac {} -ar {} {}", path, ch, rate, out));
    fs::read(&out).unwrap().chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}
fn snr_db(want: &[i16], got: &[i16]) -> f64 {
    let n = want.len().min(got.len());
    assert!(n > 1000);
    let (mut s, mut e) = (0f64, 0f64);
    for i in 0..n { let a = want[i] as f64; let d = a - got[i] as f64; s += a * a; e += d * d; }
    10.0 * (s / e.max(1.0)).log10()
}
/// All that a sound track has at its own rate, one sample after the other for each channel (one that is alone is there twice).
fn track(file: &dyn Source, m: &mut Media) -> Vec<i16> { whole(file, m.sound.as_mut().unwrap()) }
fn whole(file: &dyn Source, s: &mut sound::Sound) -> Vec<i16> {
    let (mut out, mut buf) = (Vec::new(), [0; 1186]);
    loop {
        let n = s.read(file, &mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
        if n < buf.len() { assert!(s.done()); return out; }
    }
}
/// What a codec gives, before it is made 48 kHz.
fn raw(file: &dyn Source, more: &mut dyn FnMut(&dyn Source, &mut Vec<[i16; 2]>) -> Result<bool>) -> Vec<i16> {
    let mut out = Vec::new();
    while more(file, &mut out).unwrap() {}
    out.into_iter().flatten().collect()
}
/// The rule for other rates, on a whole track at once.
pub(crate) fn to_48k(rate: u32, stereo: &[i16]) -> Vec<i16> {
    let at = |i: usize, c: usize| stereo[i.min(stereo.len() / 2 - 1) * 2 + c] as i64;
    let step = ((rate as u64) << 32) / RATE as u64;
    (0..stereo.len() as u64 / 2 * RATE as u64 / rate as u64).flat_map(|k| {
        let pos = k * step;
        [0, 1].map(|c| { let (a, b) = (at((pos >> 32) as usize, c), at((pos >> 32) as usize + 1, c)); (a + ((b - a) * (pos & 0xFFFF_FFFF) as i64 >> 32)) as i16 })
    }).collect()
}
/// Best SNR over small alignment offsets (decoder delay differs by a few samples).
fn best_snr(want: &[i16], got: &[i16], ch: usize) -> f64 {
    let mut best = f64::MIN;
    for off in 0..=2400usize {
        let o = off * ch;
        if o < got.len() { best = best.max(snr_db(want, &got[o..])); }
        if o < want.len() { best = best.max(snr_db(&want[o..], got)); }
    }
    best
}

#[test]
fn wav_formats() {
    let d = dir();
    for (fmt, codec) in [("pcm_s16le", "PCM 16-bit"), ("pcm_u8", "PCM 8-bit"), ("pcm_s24le", "PCM 24-bit"), ("pcm_s32le", "PCM 32-bit"), ("pcm_f32le", "PCM float 32")] {
        let p = format!("{}/tone-{}.wav", d, fmt);
        ffmpeg(&format!("-f lavfi -i sine=frequency=440:duration=1:sample_rate=44100 -ac 2 -c:a {} {}", fmt, p));
        let b = fs::read(&p).unwrap();
        let mut w = wav::open(&b).unwrap();
        assert_eq!((w.rate, w.channels, w.codec(), w.total()), (44100, 2, codec, 44100));
        let got = raw(&b, &mut |f, o| w.more(f, o));
        assert_eq!(got.len(), 44100 * 2);
        let want = s16(&p, 44100, 2);
        let snr = snr_db(&want, &got);
        assert!(snr > match fmt { "pcm_u8" => 35.0, "pcm_f32le" => 60.0, _ => 80.0 }, "{} snr {}", fmt, snr);
    }
}

#[test]
fn resample_matches_ffmpeg() {
    let d = dir();
    let p = format!("{}/tone-44k.wav", d);
    ffmpeg(&format!("-f lavfi -i sine=frequency=1000:duration=2:sample_rate=44100 -ac 1 {}", p));
    let b = fs::read(&p).unwrap();
    let mut m = Media::open(&b, "tone.wav").unwrap();
    assert_eq!(m.duration_ms(), 2000);
    let audio = track(&b, &mut m);
    assert_eq!(audio.len(), 96000 * 2);
    let mut w = wav::open(&b).unwrap();
    assert_eq!(audio, to_48k(44_100, &raw(&b, &mut |f, o| w.more(f, o))), "in parts as in one go");
    // ffmpeg's mono->stereo upmix scales by 1/sqrt(2); compare the left channel to its mono output.
    let want = s16(&p, 48000, 1);
    let left: Vec<i16> = audio.iter().step_by(2).copied().collect();
    assert!(audio.chunks(2).all(|c| c[0] == c[1]));
    let snr = best_snr(&want, &left, 1);
    assert!(snr > 30.0, "resample snr {}", snr);
}

#[test]
fn mp3_decodes_like_ffmpeg() {
    let d = dir();
    for (rate, ch) in [(44100u32, 2u32), (48000, 1), (22050, 2)] {
        let p = format!("{}/music-{}-{}.mp3", d, rate, ch);
        ffmpeg(&format!("-f lavfi -i \"sine=frequency=330:duration=2:sample_rate={r},volume=0.5\" -f lavfi -i \"sine=frequency=554:duration=2:sample_rate={r}\" -filter_complex amix=inputs=2 -ac {c} -c:a libmp3lame -b:a 192k {p}", r = rate, c = ch, p = p));
        let b = fs::read(&p).unwrap();
        assert_eq!(probe(&b, "x"), Some(Kind::Mp3));
        let mut m = mp3::Mpeg::open(&b, source::Pieces::one(0, b.len() as u64)).unwrap();
        assert_eq!((m.rate, m.channels as u32, m.codec()), (rate, ch, "MP3"));
        // What the encoder added is left out, at the beginning and at the end: as long as it was, and in the same place.
        assert_eq!(m.total(), rate as u64 * 2, "{rate}");
        let got: Vec<i16> = raw(&b, &mut |f, o| m.more(f, o)).chunks(2).flat_map(|c| c[..ch as usize].to_vec()).collect();
        assert_eq!(got.len() as u32, rate * 2 * ch);
        let want = s16(&p, rate, ch);
        assert!(snr_db(&want, &got) > 40.0, "mp3 {} {} snr {}, best {}", rate, ch, snr_db(&want, &got), best_snr(&want, &got, ch as usize));
    }
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mut e = 0f64;
    for i in 0..a.len() { let d = a[i] as f64 - b[i] as f64; e += d * d; }
    let mse = e / a.len() as f64;
    10.0 * (255.0 * 255.0 / mse.max(1e-9)).log10()
}

#[test]
fn avi_mjpeg_with_pcm_and_mp3() {
    let d = dir();
    for (acodec, name) in [("pcm_s16le", "PCM 16-bit"), ("libmp3lame", "MP3")] {
        let p = format!("{}/clip-{}.avi", d, acodec);
        ffmpeg(&format!("-f lavfi -i testsrc2=size=320x240:rate=25:duration=2 -f lavfi -i sine=frequency=440:duration=2:sample_rate=44100 -c:v mjpeg -q:v 3 -pix_fmt yuvj420p -c:a {} -ac 2 {}", acodec, p));
        let b = fs::read(&p).unwrap();
        let m = Media::open(&b, "clip.avi").unwrap();
        assert_eq!(m.kind, Kind::Avi);
        assert_eq!(m.sound.as_ref().unwrap().source().2, name);
        let v = m.video.as_ref().unwrap();
        let n = Command::new("sh").arg("-c").arg(format!("ffprobe -v error -count_frames -select_streams v -show_entries stream=nb_read_frames -of csv=p=0 {}", p)).output().unwrap();
        let n: usize = String::from_utf8_lossy(&n.stdout).trim().parse().unwrap();
        // ffprobe does not count empty (repeat) frames; AuroraOS keeps them so timing stays exact.
        let real = v.frames.iter().filter(|f| f.1 > 0).count();
        assert_eq!((v.width, v.height, v.frame_us, real), (320, 240, 40_000, n));
        assert_eq!(v.codec_name(), "Motion JPEG");
        assert!((m.duration_ms() as i64 - 2000).abs() < 100, "{}", m.duration_ms());
        // Frames 0, 17 and 49 against ffmpeg's own decode.
        let real_idx: Vec<usize> = (0..v.frames.len()).filter(|&k| v.frames[k].1 > 0).collect();
        for i in [0usize, 17, n - 1] {
            let img = v.frame(&b, real_idx[i]).unwrap();
            let r = format!("{}.f{}.rgb", p, i);
            ffmpeg(&format!("-i {} -vf 'select=eq(n\\,{})' -frames:v 1 -sws_flags bilinear+accurate_rnd+full_chroma_int -f rawvideo -pix_fmt rgb24 {}", p, i, r));
            let want = fs::read(&r).unwrap();
            let got: Vec<u8> = img.px.iter().flat_map(|&x| [(x >> 16) as u8, (x >> 8) as u8, x as u8]).collect();
            assert_eq!(got.len(), want.len());
            let q = psnr(&want, &got);
            std::println!("{} frame {} psnr {:.1} dB", acodec, i, q);
            assert!(q > 30.0, "{} frame {} psnr {}", acodec, i, q);
        }
    }
}

#[test]
fn mjpeg_without_huffman_tables() {
    // ffmpeg's "-huffman 0"-style frames are rare; strip DHT ourselves.
    let d = dir();
    let p = format!("{}/still.jpg", d);
    ffmpeg(&format!("-f lavfi -i testsrc2=size=64x48 -frames:v 1 -pix_fmt yuvj420p -huffman default {}", p));
    let b = fs::read(&p).unwrap();
    let full = jpeg::decode(&b).unwrap();
    let mut s = vec![b[0], b[1]];
    let mut o = 2;
    loop {
        let m = b[o + 1];
        let len = u16::from_be_bytes([b[o + 2], b[o + 3]]) as usize;
        if m == 0xDA { s.extend_from_slice(&b[o..]); break; }
        if m != 0xC4 { s.extend_from_slice(&b[o..o + 2 + len]); }
        o += 2 + len;
    }
    // ffmpeg writes the standard tables, so the result must be identical.
    let stripped = jpeg::decode(&s).unwrap();
    assert_eq!(full.px, stripped.px);
}

#[test]
fn sync_follows_the_audio_clock() {
    let mut s = sync::AvSync::new(40_000, 100);
    assert_eq!(s.due(0), Some(0));
    assert_eq!(s.due(39_999), None);
    assert_eq!(s.due(40_000), Some(1));
    // A stall: the clock jumps 5 frames ahead; 4 frames are dropped.
    assert_eq!(s.due(240_000), Some(6));
    assert_eq!(s.dropped, 4);
    // Never early, never repeated.
    assert_eq!(s.due(250_000), None);
    assert_eq!(s.due(10_000_000), Some(99));
    assert!(s.finished(4_000_000));
    assert_eq!(s.presented, 4);
    // Elsewhere: that frame is next, wherever it was before.
    assert_eq!((s.seek(83_000), s.due(83_000), s.dropped), (80_000, Some(2), 96));
    assert_eq!((s.seek(0), s.due(0), s.seek(u64::MAX), s.due(3_960_000)), (0, Some(0), 3_960_000, Some(99)));
    // A steady 60 Hz display tick against a 25 fps clip: no drops, skew < 1 tick.
    let mut s = sync::AvSync::new(40_000, 50);
    let mut t = 0u64;
    while !s.finished(t) { s.due(t); t += 16_667; }
    assert_eq!((s.presented, s.dropped), (50, 0));
    assert!(s.max_skew_us < 16_667);
}
#[test]
fn distinguishes_container_and_codec_without_trusting_the_suffix() {
    use super::{probe, Error, Kind, Media};
    assert_eq!(probe(b"not media", "fake.mp3"), None);
    assert_eq!(probe(b"\0\0\0\x18ftypisom\0\0\0\0isomavc1", "demo.mp4"), Some(Kind::IsoBmff));
    assert_eq!(probe(b"\0\0\0\x18ftypmif1\0\0\0\0mif1avif", "no-extension"), Some(Kind::Avif));
    assert_eq!(probe(b"\0\0\0\x01\x67\x42", "raw.h264"), Some(Kind::H264));
    assert_eq!(probe(b"\0\0\0\x01\x40\x01", "raw.h265"), Some(Kind::Hevc));
    assert_eq!(probe(b"DKIF\0\0\x20\0AV01", "raw.ivf"), Some(Kind::Av1));
    let mut ogg = [0; 47];
    ogg[..4].copy_from_slice(b"OggS");
    ogg[5] = 2;
    ogg[26] = 1;
    ogg[27] = 19;
    ogg[28..36].copy_from_slice(b"OpusHead");
    assert_eq!(probe(&ogg, "demo.ogg"), Some(Kind::Opus));
    assert!(matches!(Media::open(&&ogg[..], "demo.ogg"), Err(Error::Unsupported(s)) if s.contains("Ogg Opus")));
    assert_eq!(probe(b"\x89PNG\r\n\x1a\n", "picture.png"), Some(Kind::Png));
}

#[test]
fn bmp_is_decoded_with_little_endian_pixels_and_padded_bottom_up_rows() {
    use super::{Error, Media};
    let mut bmp = [0u8; 62];
    bmp[..2].copy_from_slice(b"BM");
    for (offset, value) in [(10, 54u32), (14, 40), (18, 1), (22, 2), (26, 0x0018_0001)] {
        bmp[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bmp[54..62].copy_from_slice(&[255, 0, 0, 222, 0, 0, 255, 222]);
    let img = Media::open(&&bmp[..], "picture.bmp").unwrap().still.unwrap();
    assert_eq!((img.w, img.h), (1, 2));
    assert_eq!(img.px, [0xff0000, 0x0000ff]);
    assert!(matches!(Media::open(&&bmp[..61], "picture.bmp"), Err(Error::Truncated)));
}

/// A file that is made up as it is read: a header, and then sound that says where it is.
struct Endless { head: Vec<u8>, len: u64 }
impl Source for Endless {
    fn len(&self) -> u64 { self.len }
    fn read(&self, at: u64, buf: &mut [u8]) -> Result<()> {
        if at + buf.len() as u64 > self.len { return Err(Error::Truncated); }
        for (i, b) in buf.iter_mut().enumerate() {
            let at = at + i as u64;
            // Four bytes a sample: the number of the sample, its low half left and its high half right.
            *b = match self.head.get(at as usize) { Some(&b) => b, None => { let k = at - self.head.len() as u64; ((k / 4) as u32).to_le_bytes()[k as usize % 4] } };
        }
        Ok(())
    }
}
#[test]
fn a_recording_of_nine_hours_and_six_gigabytes() {
    let data = 9 * 3600 * 48_000 * 4u64;
    let mut h = b"RF64\xff\xff\xff\xffWAVEds64\x1c\0\0\0".to_vec();
    h.extend((data + 72).to_le_bytes()); h.extend(data.to_le_bytes()); h.extend([0; 12]);
    h.extend(b"fmt \x10\0\0\0\x01\0\x02\0"); h.extend(48_000u32.to_le_bytes()); h.extend(192_000u32.to_le_bytes()); h.extend([4, 0, 16, 0]);
    h.extend(b"data\xff\xff\xff\xff");
    let f = Endless { len: h.len() as u64 + data, head: h };
    let mut m = Media::open(&f, "long.wav").unwrap();
    assert_eq!(m.duration_ms(), 9 * 3600 * 1000);
    let s = m.sound.as_mut().unwrap();
    for at in [0u64, 1, 123_456_789, 9 * 3600 * 48_000 - 5] {
        s.seek(at);
        let mut buf = [0i16; 10];
        assert_eq!(s.read(&f, &mut buf).unwrap(), 10);
        for k in 0..5 { assert_eq!((buf[k * 2] as u16 as u32 | (buf[k * 2 + 1] as u16 as u32) << 16) as u64, at + k as u64); }
        assert_eq!(s.done(), at == 9 * 3600 * 48_000 - 5);
    }
    assert_eq!(s.read(&f, &mut [0; 2]).unwrap(), 0);
}

/// From anywhere in a track the same is heard as when it is played from the beginning.
#[test]
fn jumps_in_sound_land_where_they_should() {
    let d = dir();
    let tone = "-f lavfi -i \"aevalsrc='0.4*sin(2*PI*t*(200+90*t))+0.1*sin(2*PI*1500*t)':d=20:s=44100\"";
    for (name, how, exact) in [
        ("sweep.wav", "-c:a pcm_s16le", true), ("sweep-cbr.mp3", "-c:a libmp3lame -b:a 128k", true), ("sweep-low.mp3", "-ar 22050 -ac 1 -c:a libmp3lame -b:a 32k", true),
        ("sweep-320.mp3", "-c:a libmp3lame -b:a 320k", true), ("sweep-bare.mp3", "-c:a libmp3lame -b:a 128k -write_xing 0 -id3v2_version 0", true), ("sweep.mp2", "-ar 48000 -c:a mp2 -b:a 192k", true),
        ("sweep-vbr.mp3", "-c:a libmp3lame -q:a 4", false), ("sweep-vbr-bare.mp3", "-c:a libmp3lame -q:a 4 -write_xing 0", false), ("sweep.m4a", "-c:a aac -b:a 128k", true),
        ("sweep.avi", "-f lavfi -i testsrc=size=32x32:rate=10:duration=20 -c:v mjpeg -c:a libmp3lame -b:a 128k", true),
    ] {
        let p = format!("{d}/{name}");
        ffmpeg(&format!("{tone} -ac 2 {how} {p}"));
        let b = fs::read(&p).unwrap();
        let mut m = Media::open(&b, name).unwrap();
        let s = m.sound.as_mut().unwrap();
        let said = s.frames();
        let all = whole(&b, s);
        assert_eq!(s.frames(), all.len() as u64 / 2, "{name}");
        // (Without a note of the encoder's the track has what it added.)
        assert!((all.len() as i64 / 2 - 20 * 48_000).abs() < 6000, "{name}: {} samples", all.len() / 2);
        if !name.contains("vbr") { assert!(said.abs_diff(all.len() as u64 / 2) < 3000, "{name}: {said} said, {} there", all.len() / 2); }
        for at in [0u64, 7, 5_000, 100_000, 400_001, 47 * 9_999, 900_000] {
            s.seek(at);
            let mut buf = vec![0; 9600];
            assert_eq!((s.position(), s.read(&b, &mut buf).unwrap()), (at, 9600), "{name}");
            // How far from there it really is: the sweep sounds like this nowhere else.
            let from = at as usize * 2;
            let error = |shift: i64| { let a = (from as i64 + shift * 2) as usize; if from as i64 + shift * 2 < 0 || a + 9600 > all.len() { return u64::MAX; } buf.iter().zip(&all[a..]).step_by(7).map(|(&x, &y)| (x as i64 - y as i64).pow(2) as u64).sum() };
            let here = (error(0) as f64 / (9600.0 / 7.0)).sqrt();
            if exact { assert!(here < 6.0, "{name}: at {at} the sound is off by {here:.1}"); continue; }
            // With the encoder's table it is near; without any note it is only as good as the guess that all frames are alike.
            let most = if name.contains("bare") { 48_000 } else { 4800 };
            let best = (-most..most).min_by_key(|&k| error(k)).unwrap();
            std::println!("{name}: at {at} {} ms beside it", best / 48);
            assert!(best.abs() < most / 2, "{name}: at {at} it is {} ms beside it", best / 48);
        }
        // Back to the beginning, and it is all there again.
        s.seek(0);
        assert_eq!(whole(&b, s), all, "{name}");
        assert!(s.resume_at(s.frames() - 1000) && !s.resume_at(s.frames() + 1) && !s.resume_at(5));
    }
}

/// A sound card that plays when it is told the time, and keeps what it was given.
struct Card { ready: bool, queue: Vec<i16>, heard: Vec<i16>, played: u64, running: bool, since: u64 }
impl Card {
    fn new(ready: bool) -> Card { Card { ready, queue: Vec::new(), heard: Vec::new(), played: 0, running: false, since: 0 } }
    fn time(&mut self, now: u64) {
        if self.running {
            let n = (((now - self.since) * 48) as usize * 2).min(self.queue.len());
            self.heard.extend(self.queue.drain(..n));
            self.played += n as u64 / 2;
        }
        self.since = now;
    }
}
impl Sink for Card {
    fn ready(&self) -> bool { self.ready }
    fn start(&mut self) { self.running = true; }
    fn pause(&mut self) { self.running = false; }
    fn stop(&mut self) { (self.running, self.played) = (false, 0); self.queue.clear(); }
    fn played(&mut self) -> u64 { self.played }
    fn underruns(&self) -> u32 { 0 }
    fn feed_pages(&mut self, pages: usize, src: &mut dyn FnMut(&mut [i16]) -> usize) {
        while self.queue.len() / 2048 < pages.min(127) {
            let mut page = [0; 2048];
            let n = src(&mut page);
            page[n..].fill(0);
            self.queue.extend(page);
        }
    }
}
/// The player and the card, a step every 5 ms. Pictures come with when they were shown.
struct Room { pb: Playback, card: Card, now: u64, shown: Vec<(u64, Vec<u32>)>, last: u64 }
impl Room {
    fn new(b: Vec<u8>, name: &str, card: bool) -> Room {
        let file: &'static Vec<u8> = std::boxed::Box::leak(std::boxed::Box::new(b));
        let mut pb = Playback::open(name, file).unwrap();
        pb.armed = true;
        Room { pb, card: Card::new(card), now: 1000, shown: Vec::new(), last: 0 }
    }
    fn go(&mut self, ms: u64) -> &mut Room {
        for _ in 0..ms / 5 {
            self.now += 5;
            self.card.time(self.now);
            let st = self.pb.step(Some(&mut self.card), self.now);
            if let Some((px, ..)) = st.frame { self.shown.push((st.pos_ms, px)); }
            self.last = st.pos_ms;
        }
        self
    }
    fn seek(&mut self, ms: u64) -> &mut Room { self.card.time(self.now); self.pb.seek(Some(&mut self.card), ms, self.now); self }
    fn toggle(&mut self) -> &mut Room { self.card.time(self.now); self.pb.toggle(Some(&mut self.card), self.now); self }
}

#[test]
fn the_player_plays_pauses_and_jumps() {
    let d = dir();
    let p = format!("{d}/room.wav");
    ffmpeg(&format!("-f lavfi -i \"aevalsrc='0.4*sin(2*PI*t*(200+90*t))':d=6:s=48000\" -ac 2 {p}"));
    let b = fs::read(&p).unwrap();
    let all = track(&b, &mut Media::open(&b, "room.wav").unwrap());
    let mut r = Room::new(b.clone(), "room.wav", true);
    // What is heard is the file, whatever pauses and jumps there are, and the time is where the sound is.
    r.go(1000);
    assert!(r.pb.playing && (950..=1050).contains(&r.last), "{}", r.last);
    let n = r.card.heard.len();
    assert!(n > 40_000 * 2 && r.card.heard == all[..n]);
    r.toggle().go(500);
    assert!(!r.pb.playing && r.card.heard.len() == n && r.last == n as u64 / 96, "{} {}", r.last, n / 96);
    r.toggle().go(200);
    assert!(r.card.heard.len() > n && r.card.heard == all[..r.card.heard.len()], "no sample twice, none lost");
    r.card.heard.clear();
    r.seek(4000).go(1000);
    assert!(r.card.heard.len() > 40_000 * 2 && r.card.heard == all[4000 * 96..][..r.card.heard.len()]);
    assert!((4950..=5050).contains(&r.last), "{}", r.last);
    // Paused, a jump only moves the place.
    r.toggle().seek(2000).go(100);
    assert!(!r.pb.playing && r.last == 2000);
    r.card.heard.clear();
    r.toggle().go(100);
    assert_eq!(r.card.heard, all[2000 * 96..][..r.card.heard.len()]);
    r.seek(5500).go(1000);
    assert!(r.pb.ended && !r.pb.playing && r.last == 6000);
    assert!(r.pb.log.iter().any(|l| l.starts_with("player: finished room.wav: clock 60")), "{:?}", r.pb.log);
    // After the end: a jump plays on from there, a click from the beginning.
    r.seek(5000).go(200);
    assert!(r.pb.playing && !r.pb.ended && (5150..=5250).contains(&r.last), "{}", r.last);
    r.go(1000);
    assert!(r.pb.ended);
    r.card.heard.clear();
    r.toggle().go(300);
    assert!(r.pb.playing && r.last < 400 && r.card.heard == all[..r.card.heard.len()]);
    // Beyond the end is the end.
    r.seek(99_000).go(50);
    assert!(r.pb.ended && r.last == 6000);
    // Without a card the time is the machine's, and the level meter still knows the sound.
    let mut r = Room::new(b, "room.wav", false);
    r.go(1000);
    assert_eq!(r.last, 995);
    let l = r.pb.step(None, r.now + 50).levels.unwrap();
    assert!(l[playback::BARS - 1] > 0.5 && l[8] > 0.5, "{l:?}");
    r.seek(5900).go(300);
    assert!(r.pb.ended);
}

#[test]
fn jumps_in_a_film_show_its_pictures_and_keep_the_sound() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let out = root.join("target/media-tests/jumps");
    assert!(Command::new("bash").arg(root.join("scripts/native-video-fixtures.sh")).arg(&out).env("REFERENCES", "1").status().unwrap().success());
    let d = dir();
    let clip = format!("{d}/jumps.avi");
    ffmpeg(&format!("-f lavfi -i testsrc2=size=160x120:rate=20:duration=2 -f lavfi -i sine=frequency=440:duration=2:sample_rate=44100 -c:v mjpeg -q:v 3 -pix_fmt yuvj420p -c:a libmp3lame -ac 2 {clip}"));
    for (path, keys, step) in [(format!("{}/avc.mp4", out.display()), &[0u64][..], 50), (format!("{}/hevc-aac.mp4", out.display()), &[0, 9], 50), (format!("{}/hevc.hevc", out.display()), &[0, 9], 50),
        (format!("{}/open-gop.mp4", out.display()), &[0, 9], 50), (format!("{}/main10.mp4", out.display()), &[0], 50), (clip, &[], 50)] {
        let b = fs::read(&path).unwrap();
        let mut r = Room::new(b.clone(), &path, true);
        r.go(3000);
        assert!(r.pb.ended && r.pb.error.is_none(), "{path} {:?}", r.pb.log);
        let film = core::mem::take(&mut r.shown);
        std::println!("{path}: {} pictures", film.len());
        let at = |ms: u64| film.iter().rev().find(|f| f.0 / step <= ms / step).unwrap();
        for (to, from) in [(0u64, 700u64), (300, 0), (500, 0), (460, 800), (840, 100), (10, 20)] {
            // Paused: the picture there is seen, and it is the only one.
            let mut r = Room::new(b.clone(), &path, true);
            r.go(from + 30);
            r.toggle();
            let was = r.last;
            r.shown.clear();
            r.seek(to).go(200);
            assert!(r.pb.error.is_none(), "{path} {:?}", r.pb.log);
            if r.shown.is_empty() { assert!(to > was && r.last.abs_diff(was) < 60 && keys.iter().all(|k| k * step <= was), "{path}: {from} to {to}: at {}", r.last); continue; }
            assert_eq!(r.shown.len(), 1, "{path}");
            assert!(to <= was || r.last > was, "{path}: {was} to {to}: at {}", r.last);
            if keys.is_empty() { assert_eq!(r.last, to / step * step); }
            assert!(r.shown[0].1 == at(r.last).1, "{path}: {from} to {to}: another picture than the one at {}", r.last);
            // And from there it plays to the end, all pictures of it.
            let start = r.last;
            r.shown.clear();
            r.card.heard.clear();
            r.toggle().go(3000);
            assert!(r.pb.ended && r.pb.error.is_none(), "{path} {:?}", r.pb.log);
            let rest: Vec<_> = film.iter().filter(|f| f.0 / step > start / step).collect();
            assert!(r.shown.len() == rest.len() && r.shown.iter().zip(&rest).all(|(a, b)| a.1 == b.1), "{path}: {from} to {to}: {} pictures of {}", r.shown.len(), rest.len());
            if let Some(mut s) = Media::open(&b, &path).unwrap().sound {
                s.seek(start * 48);
                let want = whole(&b, &mut s);
                let n = want.len().min(r.card.heard.len());
                assert!(n > 2000 && snr_db(&want[..n], &r.card.heard[..n]) > 30.0, "{path}: the sound after {start} ms: {} dB", snr_db(&want[..n], &r.card.heard[..n]));
            }
        }
    }
}

/// The same places by either index and without one; an index that lies is not believed.
#[test]
fn an_avi_is_read_by_its_index_or_without() {
    let d = dir();
    let p = format!("{d}/index.avi");
    ffmpeg(&format!("-f lavfi -i testsrc=size=64x48:rate=25:duration=2 -f lavfi -i sine=duration=2:sample_rate=44100 -c:v mjpeg -c:a pcm_s16le -ac 2 {p}"));
    let b = fs::read(&p).unwrap();
    let places = |b: &Vec<u8>| { let a = avi::parse(b).unwrap(); let mut m = Media::open(b, "x.avi").unwrap(); (a.frames.clone(), track(b, &mut m)) };
    let good = places(&b);
    assert_eq!(good.0.len(), 50);
    let find = |b: &[u8], w: &[u8]| b.windows(4).position(|x| x == w);
    let mut none = b.clone();
    if let Some(i) = find(&b, b"indx") { none[i..i + 4].copy_from_slice(b"JUNK"); }
    while let Some(i) = find(&none, b"indx") { none[i..i + 4].copy_from_slice(b"JUNK"); }
    assert!(places(&none) == good, "by idx1");
    let i = none.windows(4).rposition(|x| x == b"idx1").unwrap();
    let mut lying = none.clone();
    lying[i + 16] ^= 4;
    assert!(places(&lying) == good, "idx1 that does not fit");
    none[i..i + 4].copy_from_slice(b"JUNK");
    assert!(places(&none) == good, "by walking");
    // Pieces of sound in the file are one track.
    let mut p = Pieces::default();
    p.push(0, 3);
    assert_eq!(p.count(), 1);
}
