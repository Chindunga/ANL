# Intel AVC hardware decode bring-up

Aurora has a Rust AVC input feed and a Linux-only Intel hardware verification
test. The feed reads bounded flat MP4, retains access-unit boundaries in
decode order, and exposes NAL units without creating a software decoder.
It accepts a limited initial profile: progressive 8-bit 4:2:0, one fixed
SPS/PPS pair, a leading IDR, and one primary picture per sample. The host
adapter exports Annex B for the test. These structural checks are not a
full validator for submitting arbitrary content to a device.

The Linux test exercises H.264 only. It does not enable HEVC hardware
decode, change Player, or grant Aurora software access to Intel media
registers, DMA, or PCI bus mastering. Aurora still plays AVC and
HEVC with its existing CPU decoders.

## Run on Linux

From the `aurora/` directory:

```sh
# Validate the feed and CPU-fallback rejection without a GPU.
bash scripts/intel-avc-reference.sh --prepare

# Select the Intel PCI GPU's actual render node, not necessarily renderD128.
bash scripts/intel-avc-reference.sh /dev/dri/renderD128
```

Use a Linux host with Rust/Cargo, FFmpeg with libx264 and VA-API support
(FFmpeg 8 is the test baseline), libva with tracing, and access to the
Intel render node. The script binds FFmpeg to that exact DRM node and checks
its PCI vendor, graphics class, and `i915` or `xe` kernel binding. A
missing or unsupported node exits with status 77, which is not a pass.
The native Aurora target is Haswell `8086:0412`; the script selects the
legacy [`i965` VA driver](https://github.com/intel/intel-vaapi-driver)
for this device. For other Intel PCI IDs, the script tries
[`iHD`](https://github.com/intel/media-driver), which requires a GPU
listed by that driver. A pass on a newer GPU does not verify Haswell.

## What constitutes a pass

- **Input integrity:** The CPU decodes the original MP4 and Aurora's
  extracted elementary stream to identical NV12 bytes. The fixture has
  16 display frames, two GOPs, B-frames, and bottom cropping.
- **Hardware-only path:** FFmpeg requires VA-API output surfaces and the
  [`hwdownload` filter](https://raw.githubusercontent.com/FFmpeg/FFmpeg/n8.0/libavfilter/vf_hwdownload.c)
  rejects CPU frames. A CPU-only negative control checks that behavior.
- **Submission and output:** The
  [libva trace](https://raw.githubusercontent.com/intel/libva/2.22.0/va/va_trace.c)
  must contain at least 16 each of picture begin, render, end, and surface
  synchronization calls. Downloaded NV12 must match the CPU reference
  byte for byte, including frame count and display order.

The test keeps the PCI identity, FFmpeg version, raw traces, call counts,
and frame hashes in `target/intel-avc.*`. The `--prepare` check and
missing-device rejection were exercised in development. Physical Intel
decoding was not tested: the development sandbox exposes no GPU.

## Native Aurora work still required

The signed Haswell driver remains a read-only display probe; see
[Native GPU bring-up](NATIVE-GPU.md). The
[VCS submission broker](INTEL-VCS.md) adds a fixed completion request,
the DMA table layout, and a teardown policy. The live backend remains
disabled until Aurora can install and verify a real VT-d domain and take
ownership of the media engine. After the fixed completion request passes
on physical Haswell, add the bounded AVC decode commands and require this
fixture's exact frame output and ordering before enabling hardware playback.
