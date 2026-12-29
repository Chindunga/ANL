//! The signed programs built into the kernel image: which they are, how one is checked and started, and what is
//! revoked.
use super::*;

/// Ed25519 public key of the build key that signed the programs below
/// (made by `tools/sign`, see scripts/run.sh).
pub(crate) static SIGNING_PUB: &[u8; 32] = include_bytes!("../../target/keys/signing.pub");

/// The installed revocation list (`/etc/aura/revocation`): read at boot, replaced by `trust revoke`.
pub(crate) static REVOKED: crate::klock::Mutex<Option<apppkg::Revocation>> = crate::klock::Mutex::new(None);

/// Checks a signed list and makes it the one in force; measured into PCR 9 so a verifier sees which list ran.
pub(crate) fn set_revocation(signed: &[u8]) -> Result<u64, String> {
    use aurora_crypto::sign::{verify_program, Check};
    let (Check::Valid, body) = verify_program(SIGNING_PUB, apppkg::REVOCATION_NAME, signed) else { return Err(String::from("revocation list signature invalid")); };
    let r = apppkg::Revocation::parse(body).map_err(String::from)?;
    let g = r.generation;
    if let Some(old) = REVOKED.lock().as_ref() { if old.generation >= g { return Err(format!("generation {} is not newer than {}", g, old.generation)); } }
    measure::measure(measure::PCR_BOOT, signed, &format!("revocation list generation {}", g));
    *REVOKED.lock() = Some(r);
    Ok(g)
}

/// Why an image may not run, if it is on the revocation list.
pub(crate) fn revoked(name: &str, image: &[u8]) -> Result<(), String> {
    let guard = REVOKED.lock();
    let Some(r) = guard.as_ref() else { return Ok(()) };
    if let Some(note) = r.image(&aurora_crypto::sha256(&[image])) {
        serial::write_line(&format!("[deny] exec {}: revoked ({})", name, note));
        return Err(format!("{}: this program is revoked ({}); refused", name, if note.is_empty() { "no reason given" } else { note }));
    }
    Ok(())
}

/// Starts a signed program image or a signed app package for a user (the shell's `run` and `spawn` by path); with
/// `held` the process waits for `proc::release` before its first instruction.
pub(crate) fn start_image_as(name: &str, image: &[u8], uid: u32, user: &str, held: bool) -> Result<u32, String> {
    measure::program(name, image);
    revoked(name, image)?;
    let start = |n: &str, elf: &[u8]| if held { proc::spawn_held(n, elf, uid, user) } else { proc::spawn(n, elf, uid, user) };
    if apppkg::is_package(image) {
        let pkg = apppkg::open(SIGNING_PUB, image).map_err(|e| {
            serial::write_line(&format!("[deny] exec {}: {}", name, e));
            format!("{}: {}; refused", name, e)
        })?;
        if let Some(why) = REVOKED.lock().as_ref().and_then(|r| r.refuses(&pkg)) {
            serial::write_line(&format!("[deny] exec {}: {}", name, why));
            return Err(format!("{}: {}; refused", name, why));
        }
        let sb = pkg.manifest.sandbox;
        // A sandboxed app is held until its limits are in place, so its first instruction already runs inside them.
        let limited = sb != apppkg::Sandbox::None || pkg.manifest.hosts.is_some();
        let pid = if limited && !held { proc::spawn_held(&pkg.manifest.name, pkg.elf, uid, user)? } else { start(&pkg.manifest.name, pkg.elf)? };
        proc::set_declared(pid, pkg.manifest.perms.0);
        if let Some(h) = &pkg.manifest.hosts { proc::set_reach(pid, h.clone()); }
        if sb != apppkg::Sandbox::None {
            use proc::sysabi as a;
            let allow = match sb {
                apppkg::Sandbox::Compute => a::PROFILE_COMPUTE,
                apppkg::Sandbox::Filter => a::PROFILE_FILTER,
                apppkg::Sandbox::Server => a::PROFILE_SERVER,
                _ => a::ALLOW_ALL & !(a::ALLOW_DRIVER | a::ALLOW_SERVICE | a::ALLOW_SIGNAL),
            };
            let home = if uid == 0 { String::from("/root") } else { format!("/home/{}", user) };
            proc::sandbox(pid, allow, sb.veil(&home, &pkg.manifest.name, pkg.manifest.perms));
        }
        if limited && !held { proc::release(pid); }
        serial::write_line(&format!("proc: spawned app {} {} pid {} uid {} declares {} sandbox {} signed by {}", pkg.manifest.name, pkg.manifest.version_text(), pid, uid, pkg.manifest.perms.list(), sb.name(), pkg.signer()));
        return Ok(pid);
    }
    if name == "initd" {
        let pid = proc::init_pid();
        return Err(if pid != 0 { format!("initd is started by the kernel at boot and is running as pid {}", pid) }
            else { String::from("initd is started by the kernel at boot; it is not running (see `services`)") });
    }
    // A port daemon is the sole authority for its domain: one copy, started by initd, never by hand.
    if proc::INIT_PORTS.contains(&name) {
        serial::write_line(&format!("[deny] run {}: only initd starts it", name));
        return Err(format!("{} is the sole authority for its domain: only initd starts it (its {} unit; see `services`)", name, name));
    }
    let pid = start(name, verified(name, image)?)?;
    serial::write_line(&format!("proc: spawned {} pid {} uid {}", name, pid, uid));
    Ok(pid)
}

/// Checks a program's signature and returns the ELF inside it. Unsigned or
/// altered programs never reach the loader.
pub(crate) fn verified<'a>(name: &str, image: &'a [u8]) -> Result<&'a [u8], String> {
    use aurora_crypto::sign::{verify_program, Check};
    match verify_program(SIGNING_PUB, name, image) {
        (Check::Valid, body) => { revoked(name, image)?; Ok(body) }
        (Check::Invalid, _) => { serial::write_line(&format!("[deny] exec {}: signature invalid (altered or renamed)", name)); Err(format!("{}: signature invalid (program altered or renamed); refused", name)) }
        (Check::Unsigned, _) => { serial::write_line(&format!("[deny] exec {}: unsigned", name)); Err(format!("{}: not signed by the AuroraOS build key; refused", name)) }
    }
}

/// Programs of their own that come sealed with the system, under `/System/Applications` (`aush::apps::SEALED`).
pub(crate) static SEALED_APPS: &[(&str, &[u8])] = &[
    ("Text Editor", include_bytes!("../../target/signed/edit.aap")), ("Pictures", include_bytes!("../../target/signed/pictures.aap")),
    ("PDF Viewer", include_bytes!("../../target/signed/pdfview.aap"))];

/// Sample packages (signed with the build key) in the system catalog,
/// `/System/Library/Packages`. They are offered, not installed: `pkg install appdemo`
/// or the Software app installs them as bundles.
pub(crate) static SAMPLE_APP: &[u8] = include_bytes!("../../target/signed/appdemo.aap");

pub(crate) static SAMPLE_TOOL: &[u8] = include_bytes!("../../target/signed/hello-tool.aap");

pub(crate) static SAMPLE_SANDBOX: &[u8] = include_bytes!("../../target/signed/sandboxapp.aap");

pub(crate) static SAMPLE_HWCHECK: &[u8] = include_bytes!("../../target/signed/hwcheck.aap");

pub(crate) static SAMPLE_NETTEST: &[u8] = include_bytes!("../../target/signed/nettest.aap");

pub(crate) static SAMPLE_TLSGET: &[u8] = include_bytes!("../../target/signed/tlsget.aap");

/// Apps built with the SDK alone (`apps/`), offered in the same catalog.
pub(crate) static APPS: [(&str, &[u8]); 3] = [("archive", include_bytes!("../../target/signed/archive.aap")),
    ("calculator", include_bytes!("../../target/signed/calculator.aap")), ("clocks", include_bytes!("../../target/signed/clocks.aap"))];

/// Test builds: nettest again, limited to a few hosts by its manifest.
#[cfg(feature = "test-serial")]
pub(crate) static SAMPLE_NETLIMIT: &[u8] = include_bytes!("../../target/signed/netlimit.aap");

/// Test builds: a package that declares files.write (the perfbase binary), for the hot-swap suite's writer.
#[cfg(feature = "test-serial")]
pub(crate) static SAMPLE_IOWRITER: &[u8] = include_bytes!("../../target/signed/iowriter.aap");

/// appdemo 1.1.0, outside the catalogs: the app-permissions suite installs it from the file to have an update
/// that Software can roll back.
#[cfg(feature = "test-serial")]
pub(crate) static SAMPLE_APPDEMO_NEXT: &[u8] = include_bytes!("../../target/signed/appdemo-next.aap");

/// Test builds trust the test certificate authorities (scripts/testdata/tls), whose keys are gone, for the TLS checks.
#[cfg(feature = "test-serial")]
pub(crate) static TEST_CAS: [(&str, &[u8]); 3] = [
    ("aurora-test-ca.der", include_bytes!("../../scripts/testdata/tls/test-ca.der")),
    ("aurora-test-web-ca.der", include_bytes!("../../scripts/testdata/tls/web-ca.der")),
    ("aurora-test-web-ca.crl", include_bytes!("../../scripts/testdata/tls/web-ca.crl")),
];

/// User-mode programs built from `userland/` (static PIE ELF64, signed), installed into /bin at boot.
pub(crate) static PROGRAMS: [(&str, &[u8]); 109] = [
    ("aush", include_bytes!("../../target/signed/aush")),
    ("hello", include_bytes!("../../target/signed/hello")),
    ("primes", include_bytes!("../../target/signed/primes")),
    ("ticker", include_bytes!("../../target/signed/ticker")),
    ("trace", include_bytes!("../../target/signed/trace")),
    ("spin", include_bytes!("../../target/signed/spin")),
    ("crash", include_bytes!("../../target/signed/crash")),
    ("sysprobe", include_bytes!("../../target/signed/sysprobe")),
    ("msgwait", include_bytes!("../../target/signed/msgwait")),
    ("msgsend", include_bytes!("../../target/signed/msgsend")),
    ("threads", include_bytes!("../../target/signed/threads")),
    ("memtest", include_bytes!("../../target/signed/memtest")),
    ("shmtest", include_bytes!("../../target/signed/shmtest")),
    ("shmkid", include_bytes!("../../target/signed/shmkid")),
    ("guard", include_bytes!("../../target/signed/guard")),
    ("hog", include_bytes!("../../target/signed/hog")),
    ("filemap", include_bytes!("../../target/signed/filemap")),
    ("stackbomb", include_bytes!("../../target/signed/stackbomb")),
    ("oomtest", include_bytes!("../../target/signed/oomtest")),
    ("hugetest", include_bytes!("../../target/signed/hugetest")),
    ("swaptest", include_bytes!("../../target/signed/swaptest")),
    ("hogrand", include_bytes!("../../target/signed/hogrand")),
    ("swapdisk", include_bytes!("../../target/signed/swapdisk")),
    ("spinhog", include_bytes!("../../target/signed/spinhog")),
    ("spintest", include_bytes!("../../target/signed/spintest")),
    ("synchog", include_bytes!("../../target/signed/synchog")),
    ("synctest", include_bytes!("../../target/signed/synctest")),
    ("chantest", include_bytes!("../../target/signed/chantest")),
    ("chankid", include_bytes!("../../target/signed/chankid")),
    ("socktest", include_bytes!("../../target/signed/socktest")),
    ("sockkid", include_bytes!("../../target/signed/sockkid")),
    ("ipctest", include_bytes!("../../target/signed/ipctest")),
    ("ipckid", include_bytes!("../../target/signed/ipckid")),
    ("svctest", include_bytes!("../../target/signed/svctest")),
    ("agentd", include_bytes!("../../target/signed/agentd")),
    ("agents", include_bytes!("../../target/signed/agents")),
    ("filtertest", include_bytes!("../../target/signed/filtertest")),
    ("filterkid", include_bytes!("../../target/signed/filterkid")),
    ("veiltest", include_bytes!("../../target/signed/veiltest")),
    ("veilkid", include_bytes!("../../target/signed/veilkid")),
    ("sysfuzz", include_bytes!("../../target/signed/sysfuzz")),
    ("sysfuzzkid", include_bytes!("../../target/signed/sysfuzzkid")),
    ("hardentest", include_bytes!("../../target/signed/hardentest")),
    ("smashkid", include_bytes!("../../target/signed/smashkid")),
    ("cfikid", include_bytes!("../../target/signed/cfikid")),
    ("relrokid", include_bytes!("../../target/signed/relrokid")),
    ("aslrkid", include_bytes!("../../target/signed/aslrkid")),
    ("elevtest", include_bytes!("../../target/signed/elevtest")),
    ("elevkid", include_bytes!("../../target/signed/elevkid")),
    ("elevfiltkid", include_bytes!("../../target/signed/elevfiltkid")),
    ("mediad", include_bytes!("../../target/signed/mediad")),
    ("pdfd", include_bytes!("../../target/signed/pdfd")),
    ("desktopd", include_bytes!("../../target/signed/desktopd")),
    ("netd", include_bytes!("../../target/signed/netd")),
    ("fsd", include_bytes!("../../target/signed/fsd")),
    ("powerd", include_bytes!("../../target/signed/powerd")),
    ("acpid", include_bytes!("../../target/signed/acpid")),
    ("soundd", include_bytes!("../../target/signed/soundd")),
    ("speechd", include_bytes!("../../target/signed/speechd")),
    ("printd", include_bytes!("../../target/signed/printd")),
    ("timed", include_bytes!("../../target/signed/timed")),
    ("updaterd", include_bytes!("../../target/signed/updaterd")),
    ("pwrtest", include_bytes!("../../target/signed/pwrtest")),
    ("pwrlate", include_bytes!("../../target/signed/pwrlate")),
    ("abiconf", include_bytes!("../../target/signed/abiconf")),
    ("abiold", include_bytes!("../../target/signed/abiold")),
    ("surfdemo", include_bytes!("../../target/signed/surfdemo")),
    ("sdkdemo", include_bytes!("../../target/signed/sdkdemo")),
    ("sdkpad", include_bytes!("../../target/signed/sdkpad")),
    ("schedbench", include_bytes!("../../target/signed/schedbench")),
    ("perfbase", include_bytes!("../../target/signed/perfbase")),
    ("exitstorm", include_bytes!("../../target/signed/exitstorm")),
    ("escapekid", include_bytes!("../../target/signed/escapekid")),
    ("timetest", include_bytes!("../../target/signed/timetest")),
    ("timekid", include_bytes!("../../target/signed/timekid")),
    ("randtest", include_bytes!("../../target/signed/randtest")),
    ("iotest", include_bytes!("../../target/signed/iotest")),
    ("fsrace", include_bytes!("../../target/signed/fsrace")),
    ("aiotest", include_bytes!("../../target/signed/aiotest")),
    ("locktest", include_bytes!("../../target/signed/locktest")),
    ("threadmem", include_bytes!("../../target/signed/threadmem")),
    ("blockhog", include_bytes!("../../target/signed/blockhog")),
    ("blocktest", include_bytes!("../../target/signed/blocktest")),
    ("readtest", include_bytes!("../../target/signed/readtest")),
    ("spawner", include_bytes!("../../target/signed/spawner")),
    ("burn", include_bytes!("../../target/signed/burn")),
    ("initd", include_bytes!("../../target/signed/initd")),
    ("echod", include_bytes!("../../target/signed/echod")),
    ("notifyd", include_bytes!("../../target/signed/notifyd")),
    ("logd", include_bytes!("../../target/signed/logd")),
    ("configd", include_bytes!("../../target/signed/configd")),
    ("devd", include_bytes!("../../target/signed/devd")),
    ("daemonc", include_bytes!("../../target/signed/daemonc")),
    ("echoc", include_bytes!("../../target/signed/echoc")),
    ("sigtest", include_bytes!("../../target/signed/sigtest")),
    ("sigkid", include_bytes!("../../target/signed/sigkid")),
    ("stopkid", include_bytes!("../../target/signed/stopkid")),
    ("argv", include_bytes!("../../target/signed/argv")),
    ("pitest", include_bytes!("../../target/signed/pitest")),
    ("uaccess", include_bytes!("../../target/signed/uaccess")),
    ("sharetest", include_bytes!("../../target/signed/sharetest")),
    ("vmpolicy", include_bytes!("../../target/signed/vmpolicy")),
    ("rttest", include_bytes!("../../target/signed/rttest")),
    ("rtspin", include_bytes!("../../target/signed/rtspin")),
    ("execer", include_bytes!("../../target/signed/execer")),
    ("jittest", include_bytes!("../../target/signed/jittest")),
    ("jitkid", include_bytes!("../../target/signed/jitkid")),
    ("lazymap", include_bytes!("../../target/signed/lazymap")),
    ("memlarge", include_bytes!("../../target/signed/memlarge")),
];

pub(crate) fn verify_owned(name: &str, image: &[u8]) -> Result<Vec<u8>, String> { verified(name, image).map(|b| b.to_vec()) }
