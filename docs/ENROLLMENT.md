# First-boot administrator enrollment

## New installations

1. On a trusted host, run `bash scripts/build-media.sh`. It creates the
   installer image and prints the path to its separate setup-code file.
   The file's permissions are `0600`. Transfer the code to the authorized
   owner privately. Do not copy it to the USB, an issue, or a repository.
2. Boot the installer with a dedicated blank target disk. The First-Boot
   Setup screen asks for the 32 lowercase hexadecimal characters from the
   private file, then a new password and confirmation. Use a unique
   password of 15 to 64 printable ASCII characters, with no leading or
   trailing spaces. All three entries are masked. Escape clears the form.
3. After the administrator is created, sign in separately as `admin`.
   The code cannot sign in or reset the account. Keep the password in a
   password manager. AuroraOS has no administrator password recovery yet.

Use a fresh image and code pair for each installation. A rebuild creates
a new pair; a disk already showing First-Boot Setup still expects its
original code. If that code is lost, there is no override. Start again
with a blank target only if you have confirmed it contains nothing to
keep. Diagnostic builds do not provide production enrollment.
To reuse a previously built installer in QEMU without generating a new
pair, run `RUN_BUILD=0 ./scripts/run.sh`.

## Existing installations

An administrator who already changed the password can still sign in with
it. The update does not reset accounts, decrypt files, or rotate the
existing encryption keys. A volume that still uses the retired public
password must not be upgraded in place without an export: sign in using
the previous build in a trusted, isolated environment, back up your files,
and verify the backup before installing on a separate blank disk. Restore
the backup after enrolling. Keep the old volume until the restore is verified.
If the public password may have been used by somebody else, changing it
does not undo any earlier exposure or rotate affected file keys.

An existing root with a missing or malformed account database stays
locked instead of falling back to setup. A RAM-only boot without
credentials does not offer enrollment.

## Trust boundary

The installer uses the build host's secure random generator for a
128-bit setup code. Only its SHA-256 verifier goes on the boot volume.
The kernel reads the verifier from the same UEFI volume that loaded it.
During initial provisioning that verifier is written to the pending
account record. Later boots use the persisted record, not a replacement
installer's verifier. After five bad code attempts, setup pauses for
30 seconds in that boot. Successful setup replaces the pending record
with a salted Argon2id verifier and wrapped keys in a single journaled
account-file update. If a write fails, the current session stays locked;
restart to recover whichever state the filesystem committed.

The design trusts the host generating the installer, the original boot
media, and the new system's local console. It does not prove ownership
against a person who can replace the installer or rewrite the disk
offline. Secure Boot, authenticated disk state, and recovery remain
separate release requirements.
