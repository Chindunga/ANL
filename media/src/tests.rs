//! Host tests: ffmpeg makes the files, and also decodes them for reference.
extern crate std;
use super::*;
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
        let (pcm, c) = wav::decode(&fs::read(&p).unwrap()).unwrap();
        assert_eq!((pcm.rate, pcm.channels, c), (44100, 2, codec));
        assert_eq!(pcm.frames(), 44100);
        let want = s16(&p, 44100, 2);
        let snr = snr_db(&want, &pcm.samples);
        assert!(snr > match fmt { "pcm_u8" => 35.0, "pcm_f32le" => 60.0, _ => 80.0 }, "{} snr {}", fmt, snr);
    }
}

#[test]
fn resample_matches_ffmpeg() {
    let d = dir();
    let p = format!("{}/tone-44k.wav", d);
    ffmpeg(&format!("-f lavfi -i sine=frequency=1000:duration=2:sample_rate=44100 -ac 1 {}", p));
    let m = Media::open(&fs::read(&p).unwrap(), "tone.wav").unwrap();
    assert_eq!(m.audio.len(), 96000 * 2);
    // ffmpeg's mono->stereo upmix scales by 1/sqrt(2); compare the left channel to its mono output.
    let want = s16(&p, 48000, 1);
    let left: Vec<i16> = m.audio.iter().step_by(2).copied().collect();
    assert!(m.audio.chunks(2).all(|c| c[0] == c[1]));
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
        let pcm = mp3::decode(&b).unwrap();
        assert_eq!((pcm.rate, pcm.channels as u32), (rate, ch));
        let want = s16(&p, rate, ch);
        let snr = best_snr(&want, &pcm.samples, ch as usize);
        assert!(snr > 40.0, "mp3 {} {} snr {}", rate, ch, snr);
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
        assert_eq!(m.source.2, name);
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
    assert!(matches!(Media::open(&ogg, "demo.ogg"), Err(Error::Unsupported(s)) if s.contains("Ogg Opus")));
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
    let img = Media::open(&bmp, "picture.bmp").unwrap().still.unwrap();
    assert_eq!((img.w, img.h), (1, 2));
    assert_eq!(img.px, [0xff0000, 0x0000ff]);
    assert!(matches!(Media::open(&bmp[..61], "picture.bmp"), Err(Error::Truncated)));
}
