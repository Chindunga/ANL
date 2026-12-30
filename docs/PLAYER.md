# Tutorial: playing media files in the Player

The Player is AuroraOS's built-in app for sound, video and still pictures. Files are
parsed and decoded outside the kernel, in the `mediad` program (ring 3, the
`aurora-media` crate); the kernel (`kernel/src/player.rs`) only moves its sound to
the Intel HD Audio driver and its pictures to the screen. See
[the decoder process](#the-decoder-process) below. This page shows
how to make a file the Player can open, get it onto the machine, play it and
read what the Player tells you.

Screenshots from a real QEMU run:
[a video playing](screenshots/qemu-34-player-video.png),
[an MP3 playing](screenshots/qemu-35-player-audio.png).

## 1. What the Player opens

| File | Inside | Notes |
|---|---|---|
| `.wav` | PCM 8, 16, 24 or 32-bit, 32-bit float, WAVE_FORMAT_EXTENSIBLE | any sample rate and channel count; also over 4 GiB (RF64) |
| `.mp3` | MPEG-1 or MPEG-2 layer III | decoded by `nanomp3` (a Rust port of minimp3) |
| `.avi` | Motion JPEG video, with PCM or MP3 sound (or no sound) | RIFF and OpenDML (large) AVI; sound of another kind is left out |
| `.mp4` | H.264/AVC or H.265/HEVC video, optionally with AAC-LC | Flat MP4; mono/stereo AAC-LC at 44.1 or 48 kHz |
| `.m4a` | AAC-LC sound in an MP4 file without video | The same |
| `.h264` | H.264/AVC elementary stream | Annex B, video only |
| `.h265`, `.hevc` | H.265/HEVC elementary stream | Annex B, video only; 8-bit and Main 10 |
| `.jpg`, `.jpeg` | Baseline or progressive JPEG (grey, or colour at 4:4:4, 4:2:2, 4:4:0 or 4:2:0) | Still picture, for programs that ask the Player; from Files and with `open`, [Pictures](PICTURES.md) shows it |
| `.bmp` | Uncompressed 24-bit BGR or 32-bit BGRX | The same |

Audio is converted to 48 kHz 16-bit stereo. Files uses the extension to
route a file to Player; Player then checks its contents. Like [VLC's core
design](https://wiki.videolan.org/Hacker_Guide/Core/), format probing,
decoding and presentation are distinct. A recognized container is not a
promise that its tracks can be decoded.

Player decodes AVC and HEVC in Rust on the CPU without FFmpeg in the guest.
Native playback accepts progressive 4:2:0 input up to 1280 × 736 coded pixels.
Files are read in parts as they play, so their size does not matter: a film may
last 24 hours and have a million pictures. Only elementary streams (`.h264`,
`.h265`, `.hevc`), which have no table of their pictures, are read whole and have
at most 24 MiB. MP4 video follows its composition timestamps. Raw AVC
and HEVC use the timing in the stream header when available, otherwise 25 fps.
`x265` encodes HEVC; it is not a separate playback format. Matroska/WebM,
AV1, VP9, Opus, and FLAC are not supported for native playback here.
AAC outside an MP4 file (`.aac`) and other MP4 audio profiles (including HE-AAC
and ALAC) are not supported.

## 2. Make a file the Player can play

Open an existing compatible MP4 or elementary stream directly. On a computer
with FFmpeg, use these commands for other formats:

    bash scripts/media-import.sh video source.mp4 clip.avi
    bash scripts/media-import.sh audio source.opus song.wav
    bash scripts/media-import.sh image source.png picture.jpg

This is host-side conversion, not an AuroraOS codec plugin. Video and image
imports use the first matching track; video uses the first audio track if
present. Keep the original if you need its quality, metadata, subtitles,
animation, or additional tracks. You can also use FFmpeg directly:

    # Keep compatible AVC/HEVC video and convert its soundtrack to AAC-LC
    ffmpeg -i input.mp4 -map 0:v:0 -map 0:a:0 -c:v copy -c:a aac -profile:a aac_low -ac 2 -ar 48000 output.mp4

    # Video: Motion JPEG in AVI, with MP3 sound
    ffmpeg -i input.mp4 -c:v mjpeg -q:v 4 -vf scale=640:-2 -c:a libmp3lame -b:a 192k clip.avi

    # Video with PCM sound (larger file, simplest to decode)
    ffmpeg -i input.mp4 -c:v mjpeg -q:v 4 -vf scale=640:-2 -c:a pcm_s16le clip.avi

    # Sound only
    ffmpeg -i song.flac -c:a libmp3lame -b:a 192k song.mp3
    ffmpeg -i song.flac -c:a pcm_s16le song.wav

Tips:
- Keep video at 640 pixels wide or less. Pictures are decoded and scaled on
  the CPU; large frames mean more skipped pictures (sound is never skipped).
- `-q:v` runs from 2 (best, largest) to 31 (smallest). 3 to 5 is a good range.
- Long files are fine: a song of ten minutes takes under 2 MiB of the decoder's
  memory, besides 6 MiB for the parts of the file that are kept.
- Give films a key picture every few seconds (`-g 100` at 25 pictures a second).
  A jump goes to one of them.

Test files, the same kind the automated test uses:

    ffmpeg -f lavfi -i testsrc=size=320x240:rate=25:duration=4 \
           -f lavfi -i sine=frequency=880:duration=4 \
           -c:v mjpeg -q:v 5 -c:a pcm_s16le test.avi
    ffmpeg -f lavfi -i sine=frequency=440:duration=5 -c:a libmp3lame test.mp3

## 3. Put the file on the machine

The simplest way is a USB stick or a second disk:

1. Format the stick as FAT32, exFAT or ext4 on any computer and copy the files
   onto it. (NTFS, ISO 9660 and APFS work too, but read-only.)
2. Plug it in. AuroraOS mounts it at `/media/<label>` (for example a stick
   named `MEDIA` appears as `/media/media`), including when it is plugged in
   while the system runs. It also appears under Devices in the Files sidebar.
3. Ordinary users can use a disk under `/media` once the admin has allowed it
   (`grant <volume> everyone`); the admin can always use it.

You can also copy a file into your home folder in Terminal (`dup` is the
Aura Shell's copy call; `cp` works too):

    dup /media/media/clip.mp4 ~/clip.mp4

In QEMU, attach a FAT32 image as a USB stick, or use the test's own disk:

    mkfs.fat -C -n MEDIA media.img 65536 && mcopy -i media.img clip.avi ::

## 4. Open it

Either:
- In Files, open the disk under Devices, click the file to select it, then
   click it again (or double-click) to open it; or
- In Terminal, type `open /media/media/clip.mp4` (use your file's actual name).

The Player window opens and starts playing straight away.

## 5. Controls

| Action | How |
|---|---|
| Pause / play | the round button under the picture, or Space or Enter while the Player is focused |
| Play again after it finished | the same button, or Space; it starts from the beginning |
| Go to another place | click the bar under the picture, or hold its handle and move it: the time shows while the button is down, and playback goes there when it is up |
| Ten seconds back or on | the two buttons beside the round one, or Left and Right; pressed several times, they add up |
| Back to the beginning | Home |
| Close (stops playback) | Esc, or the window's close button |
| Move, resize, minimise | like any window: drag the header, drag an edge or corner, the header buttons |

The bar under the picture shows the position and the length. Sound goes on
from exactly the place that was chosen (an MP3 of varying bit rate without
Xing or VBRI header: within half a second). A film goes on from the last
picture before it that needs no others, or from the next one if that would not
be a step forward. While paused, the picture of the new place shows.

## 6. What the Player shows

- Left, under the picture: the video format (size, frame rate, codec) and the
  sound format; also how many pictures were skipped, if any. For a sound-only
  file, the format and the output device (for example "HD Audio, speaker").
- Right: a status badge, "Playing", "Paused" or "Finished", and for a film the
  output device.
  - With playable AVI or MP4 sound, the sound card is the master clock.
    With silent video the system timer takes over. Native AVC and HEVC
    still decode reference pictures when a picture is skipped for display.
  - Sound only: the sign for music and a level meter in the stage.
- With no sound card, the 100 Hz system timer is the clock, and video still
  plays in time, without sound.

The diagnostic serial log records playback actions and a summary at the end
of a video: the number of pictures shown and skipped, and either the largest
picture-to-sound gap (AVI with audio) or presentation delay (native video).

## 7. Troubleshooting

| You see | Why / what to do |
|---|---|
| "not supported: ..." in the Player window | The codec or container is not one of those in step 1. Convert it with ffmpeg. |
| MP4 video plays, no sound | Check that the MP4 contains supported AAC-LC and the machine has HD Audio. For other audio encodings, use the AAC conversion command above. |
| AVI video plays, no sound | No HD Audio controller was found (check `devices`), or the file has no audio track. |
| Many dropped pictures | The picture is too large for the CPU (common under QEMU without KVM). Scale it down to 640 or 320 pixels wide. |
| File not visible under /media | The disk's file system is not recognised, or the admin has not granted access; run `drives` to list every disk and `volumes` to see what is mounted. |

## 8. Limits

- One stream at a time, output only, 48 kHz 16-bit. No mixing, no volume
  control yet, no USB audio.
- No GPU video decoding, fragmented MP4, general edit-list support, subtitles,
  DRM, or HDR tone mapping. MP4 AAC supports simple priming/start-delay edits;
  arbitrary video edits are not applied. On x86-64 SSE2 accelerates conversion
  to 8-bit RGB. Pictures of the largest size do not play smoothly on every computer.
- A file that ends too early (an interrupted download) is refused.
- A disk that is pulled out while a file plays from it stops the Player.
- `cargo test -p aurora-media` compares the native output in display order
  against FFmpeg reference frames. `ONLY=player BOOT=media ./scripts/qemu-test.sh`
  exercises the desktop Player in QEMU. Native video is not verified on a
  physical PC.

## The decoder process

Every file the Player opens gets its own `mediad` process:

- It runs as the media account (uid 902), which owns no files, with a system-call
  filter that leaves it the console, memory and messages only. It cannot open files,
  start programs, use the network or reach devices.
- `mediad` asks for the parts of the file it needs, 256 KiB each: the headers first, then what is played, and up to
  2 MiB ahead of that. The kernel reads them and copies them into its memory, for one tick at most on every pass of the
  desktop loop, so the desktop goes on. It checks that a part is one of this file and no longer than that, and a part
  that cannot be read is answered as such. `mediad` keeps the last 24 parts (6 MiB). The file is held open as long as
  the Player has it and stays what it was, also if it is replaced meanwhile. `mediad` parses it and reports the
  tracks, or the reason it cannot play them.
- While playing, `mediad` writes 48 kHz stereo sound into a stream it shares with `soundd`, which mixes it with
  what other programs play ([DRIVERS.md](DRIVERS.md#hd-audio-sound-ring-3)), and pictures
  into two slots. On every pass of the desktop loop the kernel copies
  the newest picture after checking its size. The shared layout is in
  `abi/mediaipc.rs`.
- The screen reader speaks while something plays; the film or song is quieter meanwhile and goes on.
- When the computer sleeps, the Player pauses, and is where it was after waking. (Until 2026-12-26 it went to the end.)
- Closing the Player, opening another file or a decoder fault ends the process. If a
  crafted file breaks a decoder, `mediad` ends and the Player shows "the decoder
  stopped"; the kernel keeps running.

Timing: `mediad` is built for `userland/x86_64-aurora-user-sse.json`, a variant of the
user target with SSE2 (the kernel saves each task's SSE state), so AAC, the H.264 SIMD
kernels and colour conversion use hardware floating point; the other user programs stay
soft-float. Once the card plays, `mediad` decodes sound one page (21 ms) per step while more
than 8 pages are queued and up to 4 when fewer are, so a picture that falls due does not
wait behind a long refill. A picture still reaches the screen only on the kernel's next
desktop pass. In QEMU the AAC clips stay just under the test's 50 ms presentation-delay
limit (43 to 46 ms in the last run); passes of 200 ms and more while another window has
focus make pictures late, and `mediad` and the kernel log such stalls (`one step took`,
`between two passes`, `the sound position stood still`).

Opening does not wait for `mediad` (since 2026-12-23). The kernel starts it and returns; the Player
window shows "Opening..." while `mediad` reads the headers. (An MP3 without a header that says how
long it is is gone through once, frame by frame, without decoding it. Until 2026-12-26 every MP3 was
decoded whole at this point, which took 820 ms for 5 s in QEMU, and one of more than about a minute
and a half did not fit into the decoder's memory.) The kernel's event loop checks each pass; once
that is done, the details reach the desktop (`Cmd::MediaInfo`), and a file `mediad` cannot read
shows its error in the window. The kernel holds `mediad`'s "start the sound" until the desktop is calm again: the first pass
that comes within 150 ms of the one before, after the frames that draw the details, the window and
whatever else changed (two to four slow frames under emulation), and at most 1.5 s after the file
was read. The clock does not start while the desktop cannot take pictures. Holding for one pass
only was not enough: with a 210 ms and a 280 ms pass after it, the first AAC pictures were 146 ms
late (seen in the main suite). A hold longer than 300 ms is logged (`player: sound started N ms
after opening`). The kernel logs
`[ ok ] player: open ...` with the details then.

A jump (`CMD_SEEK`) stops the card, drops what it still had, and starts it again with the sound of the new place,
once there is a picture to show with it. Of several jumps that `mediad` has not heard of the last one counts.
`mediad` logs where it went (`player: at 216000 ms of 270027`).

Limits: the kernel still copies every picture (one copy more than before).
