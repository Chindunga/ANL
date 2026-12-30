# Making and distributing an AuroraOS app

This is the path from an empty folder to an app that someone else installs. It uses only the tools in this
repository. [SDK](SDK.md) covers the programming interface, and [App packages](APP-PACKAGES.md) covers the
package format and the checks the system makes.

## 1. Set up

- **Rust:** a nightly toolchain with `rust-src` (`rust-toolchain.toml`). CI pins the nightly it is checked
  with: the `RUSTUP_TOOLCHAIN` line in `.github/workflows/host-tests.yml`. Use the same one for a build that
  matches CI exactly:

  ```sh
  rustup toolchain install nightly-2026-12-20 --component rust-src
  export RUSTUP_TOOLCHAIN=nightly-2026-12-20
  ```

- **QEMU:** to run the system, QEMU with OVMF (`scripts/run.sh`).
- **Dependencies:** they are locked (`Cargo.lock`, `userland/Cargo.lock`), and the image build uses
  `--locked`. A build from the same commit with the same toolchain uses the same sources.

## 2. Write the app

`aurora-dev` begins an app in a folder of its own, anywhere on the disk. Nothing in this repository changes.

```sh
cargo build -p aurora-sign                              # once; target/debug/aurora-dev
aurora-dev new ~/draw zed-draw Draw                     # folder, package name, title
cd ~/draw && cargo build --release                      # target/x86_64-unknown-none/release/zed-draw
```

The new project has a small working program (`src/main.rs`), its manifest (`app.manifest`), the compiler flags every AuroraOS program
is built with (`.cargo/config.toml`), and the libraries' versions the SDK is tested with (`Cargo.lock`). `Cargo.toml` names the SDK
in this checkout by its path. The name must start with your developer id (next section) if others are to install the app.
[SDK](SDK.md#a-first-app) goes on from there. `scripts/new-app.sh` does all of this page's steps up to section 5 in an empty folder,
and CI runs it.

Five apps show the way. They are in [`apps/`](../apps), a workspace of its own that uses the SDK and nothing else of this
repository, and the image offers them in Software:

| App | Shows |
|---|---|
| `apps/calculator` | A field and buttons that work together, the clipboard, a menu on the bar. Asks for no permission |
| `apps/archive` | Files that Files opens in the app (`opens=zip`), a list, long work in pieces with progress and Stop, files dropped on the window, limiting itself to the folders it needs (`keep_to`) |
| `apps/clocks` | The time in other places, notifications, settings kept in the app's own folder, drawing an image |
| `apps/fractals` | Computing with a shader of the app's own, on the graphics card where there is one; a picture that follows the hand while it is computed in pieces |
| `apps/models` | Drawing with shaders of the app's own: depth, smooth edges (four samples for each pixel); coarse while something moves and fine when it stands still; reading long files from strangers in pieces (`opens=stl,obj`), without a permission to change any |

What such an app works out is in a crate beside it (`logic/`) that needs no AuroraOS, so `cargo test` in `apps/` tests it
on any computer. `userland/sdk/src/bin/sdkdemo.rs` uses every other part of the SDK.

## 3. Get a developer certificate

```sh
aurora-dev keygen ~/my-key                  # developer.key (keep it secret) and developer.pub
```

Send `developer.pub` to whoever holds the AuroraOS build key. They choose your developer id (2 to 8 of `a-z`,
`0-9`), the most permissions your packages may ask for, and an end date:

```sh
aurora-dev certify <build-key-dir> zed developer.pub files.read,network zed.cert --expires 2027-12-31 Zed Labs
```

Your packages are named `zed-...`, declare a sandbox, and ask for no more than the certificate allows.

## 4. Package and sign

Write a manifest, using the schema in [App packages](APP-PACKAGES.md#package-format):

```
name=zed-draw
version=1.0.0
abi=1
title=Draw
summary=A small drawing app
permissions=files.read
sandbox=app
```

```sh
aurora-dev sign ~/my-key zed.cert app.manifest target/x86_64-unknown-none/release/<name> zed-draw.aap --root signing.pub
```

With `--root` (the build key's public half), the package is checked exactly as AuroraOS checks it.

## 5. Check before you send it

```sh
aurora-dev inspect zed-draw.aap --root signing.pub --on 2027-06-01
```

This shows the digest, signer, certificate, permissions and sandbox. It says whether a system that trusts
this build key would take the package on that day, and exits 1 if not. On AuroraOS itself,
`pkg inspect <file.aap>` shows the same, plus what installing would do there (install, update, or why not).

## 6. Test installation

For development, build an image with your own lab build key (`scripts/build-media.sh` makes one in
`target/keys`), certify your developer key with it, and install in a VM:

- `install /media/<stick>/zed-draw.aap` from the Terminal, or open the file in Files;
- `pkg history` shows what happened, and why an install was refused;
- what the app prints (`say`, `Line::say`) goes to the serial log as `proc:` lines, live in QEMU;
- `pkg rollback zed-draw` goes back to the previous version after an update.

Never use a lab build key outside disposable VMs.

## 7. Distribute

A catalog is a folder of `.aap` files. The system reads `/System/Library/Packages`, `/Library/Packages` and
`/media/*/Packages` (a USB stick). Put new versions there, with a delta for a smaller update if you want one:

```sh
aurora-delta zed-draw-1.0.0.aap zed-draw-1.1.0.aap
```

`pkg update` (or Update in Software) prefers a delta that applies to the installed version, and checks the
result like any package.

## Repository and distribution rules

- **Names:** one developer id per organisation. Package names start with the id. The system refuses names
  that would pass for its own (`aurora-`, `system-`, ...).
- **Signing:** every release is signed with the developer key under a current certificate. Only the same
  signer can replace an installed app.
- **Versions:** they only go up. A version with a security problem is revoked (`package <name> <version>` in
  the revocation list), and users must move to a later one.
- **Permissions:** ask only for what the app uses. The certificate caps them, and the person is asked again
  the first time the app needs each one.
- **Keys:** if a key is lost, get a new certificate for a new key and have the old key revoked
  (`developer-key <hex>`). A developer who breaks these rules loses their certificate (`developer <id>`).
- **Certificate end dates:** after the end date no new installs or updates are accepted, but installed apps
  keep working. Renew before the date.

## What is not there yet

- An enrollment service, a store, or review. Certificates are issued by hand by the build-key holder.
- A catalog on the network for everybody's apps. A server that an administrator names renews the programs that are installed
  ([Updates](SERVICES.md)); new ones come from local folders and USB sticks.
- Debugging beyond logs: there is no debugger attach. A program that crashes leaves a report in
  `/var/log/crash/` ([Kernel](KERNEL.md)).
- Language bindings other than Rust.
