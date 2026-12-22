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

Copy `userland/sdk/template/app.rs` to `userland/sdk/src/bin/<name>.rs` (and `app.manifest` beside your work) and follow [SDK](SDK.md#a-first-app).
`userland/sdk/src/bin/sdkdemo.rs` uses every part of the SDK.

```sh
cd userland && cargo build --release -p aurora-sdk --bin <name>
```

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
- A network catalog: packages come from local folders and USB sticks.
- Debugging beyond logs: there is no debugger attach. A program that crashes leaves a report in
  `/var/log/crash/` ([Kernel](KERNEL.md)).
- Language bindings other than Rust.
