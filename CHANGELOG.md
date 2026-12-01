# Release notes

## 0.11.0 "Prism" (tagged release, 2026-12-01)

Kernel
- Kernel ABI 1.1: getid, clock, mem_grow, mem_info, msg_send and msg_recv (0x70 to 0x75) with negative errno results. See docs/KERNEL.md.
- `syscalls [class]` lists the call table from the terminal; `sysprobe` exercises the new calls.
- Messages are non-blocking, 4 deep, 120 bytes, same user or admin sender. Memory only grows, quota 1024 pages.

Desktop
- Terminal is text-only on production images; open, shut, theme and away are desktop actions. Diagnostic test builds keep them for scripted tests.
- Prism colour system: Settings > Appearance with light and dark modes, three wallpapers (Borealis, Bloom, Dusk), eight accents plus Auto, and a distinct hue for each app.

Verification
- Workspace host tests pass. The `prism` QEMU test passes: sysprobe results, the syscalls listing, and the Appearance page with Bloom and Dusk. Emulation only, not physical hardware.
- Strict terminal refusal is covered by host tests, not by a QEMU run on a production image.
- No screen reader support. Syscalls other than `call` are not filtered per process.

Binaries (UEFI x86-64 disk images, gzip): aurora-install, aurora-native-probe, aurora-performance-live, with SHA256SUMS. Setup and recovery codes are generated per build and are not included.

## 0.10.0 "Permissions"

App bundles, signed package manager under /opt/aura, Software app, graphical permission prompts, Settings Permissions page, keyboard accessibility, native console ABI 1.0, AuraFS snapshot restore.
