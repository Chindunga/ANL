# First-boot administrator enrollment

## New installations

1. On a trusted host, run `bash scripts/build-media.sh`. It creates the
   installer image and prints paths to the setup-code and recovery-code
   files. Both are created with `0600` permissions. Give the codes only to
   the authorized owner and store the recovery code separately. Do not
   copy either secret to the USB, an issue, or a repository.
2. Boot the installer with a dedicated blank target disk. The First-Boot
   Setup screen asks for the 32 lowercase hexadecimal characters from the
   private file, then a new password and confirmation. Use a unique
   password of 15 to 64 printable ASCII characters, with no leading or
   trailing spaces. All three entries are masked. Escape clears the form.
3. After the administrator is created, sign in separately as `admin`.
   The code cannot sign in or reset the account. Keep the password in a
   password manager. AuroraOS has no administrator password recovery yet.

Use a fresh image and set of codes for each installation. Rebuilding the
installer does not replace codes already bound to a pending disk.
Diagnostic builds do not provide production enrollment. To reuse a
previously built installer in QEMU, run `RUN_BUILD=0 ./scripts/run.sh`.

## Reset a lost setup code

1. On First-Boot Setup, before entering a setup code, select **Reset Setup
   Code** or press **Tab**. Enter the 32 lowercase hexadecimal characters
   from the original `*.recovery-code.*` file and press **Enter**.
2. Save the new setup code privately before pressing **Enter** to hide it.
   It is shown for up to 60 seconds. The previous setup code has already
   stopped working. If you miss the display, you can reset again using the
   same recovery code while enrollment is still pending.
3. Enter the new setup code in the normal first-boot flow. Once the
   administrator is created, neither code can be used again on that disk.

If the recovery code is also lost, or the disk was first provisioned by an
older installer that did not issue one, there is no in-place reset. Check
whether you still have the original setup code; otherwise use newly
generated media with a separate blank disk. Do not erase an existing disk
unless you have independently confirmed it contains nothing you need.
The recovery code is not an administrator password recovery mechanism.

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

The installer uses the build host's secure random generator for two
independent 128-bit codes. Only their SHA-256 verifiers go on the boot
volume. The kernel reads them from the same UEFI volume that loaded it.
They are written to the pending account record during initial
provisioning. Later boots use this record, not a replacement installer's
verifiers. Five bad setup or recovery attempts in total pause both
operations for 30 seconds in that boot. A reset commits a replacement
setup verifier before showing the new code. Successful setup replaces
the pending record
with a salted Argon2id verifier and wrapped keys in a single journaled
account-file update. If a write fails, the current session stays locked;
restart to recover whichever state the filesystem committed.

The design trusts the host generating the installer, the original boot
media, and the new system's local console. It does not prove ownership
against a person who can replace the installer or rewrite the disk
offline. Secure Boot, authenticated disk state, and enrolled-account
recovery remain separate release requirements.
