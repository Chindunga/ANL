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

/// The programs below are packed (`apppkg::packed`); this has the one called `name` as it was signed. None: there is none, or
/// no memory for it.
pub(crate) fn program(name: &str) -> Option<Vec<u8>> { PROGRAMS.iter().find(|p| p.0 == name).and_then(|p| apppkg::packed::unpack(p.1)) }
pub(crate) fn has_program(name: &str) -> bool { PROGRAMS.iter().any(|p| p.0 == name) }

/// Programs of their own that come sealed with the system, under `/System/Applications` (`aush::apps::SEALED`).
pub(crate) static SEALED_APPS: &[(&str, &[u8])] = &[
    ("Text Editor", include_bytes!("../../target/signed/edit.aap.z")), ("Pictures", include_bytes!("../../target/signed/pictures.aap.z")),
    ("PDF Viewer", include_bytes!("../../target/signed/pdfview.aap.z"))];

/// Sample packages (signed with the build key) in the system catalog,
/// `/System/Library/Packages`. They are offered, not installed: `pkg install appdemo`
/// or the Software app installs them as bundles.
pub(crate) static SAMPLE_APP: &[u8] = include_bytes!("../../target/signed/appdemo.aap.z");

pub(crate) static SAMPLE_TOOL: &[u8] = include_bytes!("../../target/signed/hello-tool.aap.z");

pub(crate) static SAMPLE_SANDBOX: &[u8] = include_bytes!("../../target/signed/sandboxapp.aap.z");

pub(crate) static SAMPLE_HWCHECK: &[u8] = include_bytes!("../../target/signed/hwcheck.aap.z");

pub(crate) static SAMPLE_NETTEST: &[u8] = include_bytes!("../../target/signed/nettest.aap.z");

pub(crate) static SAMPLE_TLSGET: &[u8] = include_bytes!("../../target/signed/tlsget.aap.z");

/// Apps built with the SDK alone (`apps/`), offered in the same catalog.
pub(crate) static APPS: [(&str, &[u8]); 5] = [("archive", include_bytes!("../../target/signed/archive.aap.z")),
    ("calculator", include_bytes!("../../target/signed/calculator.aap.z")), ("clocks", include_bytes!("../../target/signed/clocks.aap.z")),
    ("fractals", include_bytes!("../../target/signed/fractals.aap.z")), ("models", include_bytes!("../../target/signed/models.aap.z"))];

/// Test builds: nettest again, limited to a few hosts by its manifest.
#[cfg(feature = "test-serial")]
pub(crate) static SAMPLE_NETLIMIT: &[u8] = include_bytes!("../../target/signed/netlimit.aap.z");

/// Test builds: a package that declares files.write (the perfbase binary), for the hot-swap suite's writer.
#[cfg(feature = "test-serial")]
pub(crate) static SAMPLE_IOWRITER: &[u8] = include_bytes!("../../target/signed/iowriter.aap.z");

/// appdemo 1.1.0, outside the catalogs: the app-permissions suite installs it from the file to have an update
/// that Software can roll back.
#[cfg(feature = "test-serial")]
pub(crate) static SAMPLE_APPDEMO_NEXT: &[u8] = include_bytes!("../../target/signed/appdemo-next.aap.z");

/// Test builds trust the test certificate authorities (scripts/testdata/tls), whose keys are gone, for the TLS checks.
#[cfg(feature = "test-serial")]
pub(crate) static TEST_CAS: [(&str, &[u8]); 3] = [
    ("aurora-test-ca.der", include_bytes!("../../scripts/testdata/tls/test-ca.der")),
    ("aurora-test-web-ca.der", include_bytes!("../../scripts/testdata/tls/web-ca.der")),
    ("aurora-test-web-ca.crl", include_bytes!("../../scripts/testdata/tls/web-ca.crl")),
];

/// User-mode programs built from `userland/` (static PIE ELF64, signed, packed), installed into /bin at boot.
pub(crate) static PROGRAMS: [(&str, &[u8]); 111] = [
    ("aush", include_bytes!("../../target/signed/aush.z")),
    ("hello", include_bytes!("../../target/signed/hello.z")),
    ("primes", include_bytes!("../../target/signed/primes.z")),
    ("ticker", include_bytes!("../../target/signed/ticker.z")),
    ("trace", include_bytes!("../../target/signed/trace.z")),
    ("spin", include_bytes!("../../target/signed/spin.z")),
    ("crash", include_bytes!("../../target/signed/crash.z")),
    ("sysprobe", include_bytes!("../../target/signed/sysprobe.z")),
    ("msgwait", include_bytes!("../../target/signed/msgwait.z")),
    ("msgsend", include_bytes!("../../target/signed/msgsend.z")),
    ("threads", include_bytes!("../../target/signed/threads.z")),
    ("memtest", include_bytes!("../../target/signed/memtest.z")),
    ("shmtest", include_bytes!("../../target/signed/shmtest.z")),
    ("shmkid", include_bytes!("../../target/signed/shmkid.z")),
    ("guard", include_bytes!("../../target/signed/guard.z")),
    ("hog", include_bytes!("../../target/signed/hog.z")),
    ("filemap", include_bytes!("../../target/signed/filemap.z")),
    ("stackbomb", include_bytes!("../../target/signed/stackbomb.z")),
    ("oomtest", include_bytes!("../../target/signed/oomtest.z")),
    ("hugetest", include_bytes!("../../target/signed/hugetest.z")),
    ("swaptest", include_bytes!("../../target/signed/swaptest.z")),
    ("hogrand", include_bytes!("../../target/signed/hogrand.z")),
    ("swapdisk", include_bytes!("../../target/signed/swapdisk.z")),
    ("spinhog", include_bytes!("../../target/signed/spinhog.z")),
    ("spintest", include_bytes!("../../target/signed/spintest.z")),
    ("synchog", include_bytes!("../../target/signed/synchog.z")),
    ("synctest", include_bytes!("../../target/signed/synctest.z")),
    ("chantest", include_bytes!("../../target/signed/chantest.z")),
    ("chankid", include_bytes!("../../target/signed/chankid.z")),
    ("socktest", include_bytes!("../../target/signed/socktest.z")),
    ("sockkid", include_bytes!("../../target/signed/sockkid.z")),
    ("ipctest", include_bytes!("../../target/signed/ipctest.z")),
    ("ipckid", include_bytes!("../../target/signed/ipckid.z")),
    ("svctest", include_bytes!("../../target/signed/svctest.z")),
    ("agentd", include_bytes!("../../target/signed/agentd.z")),
    ("agents", include_bytes!("../../target/signed/agents.z")),
    ("filtertest", include_bytes!("../../target/signed/filtertest.z")),
    ("filterkid", include_bytes!("../../target/signed/filterkid.z")),
    ("veiltest", include_bytes!("../../target/signed/veiltest.z")),
    ("veilkid", include_bytes!("../../target/signed/veilkid.z")),
    ("sysfuzz", include_bytes!("../../target/signed/sysfuzz.z")),
    ("sysfuzzkid", include_bytes!("../../target/signed/sysfuzzkid.z")),
    ("gputest", include_bytes!("../../target/signed/gputest.z")),
    ("hardentest", include_bytes!("../../target/signed/hardentest.z")),
    ("smashkid", include_bytes!("../../target/signed/smashkid.z")),
    ("cfikid", include_bytes!("../../target/signed/cfikid.z")),
    ("relrokid", include_bytes!("../../target/signed/relrokid.z")),
    ("aslrkid", include_bytes!("../../target/signed/aslrkid.z")),
    ("elevtest", include_bytes!("../../target/signed/elevtest.z")),
    ("elevkid", include_bytes!("../../target/signed/elevkid.z")),
    ("elevfiltkid", include_bytes!("../../target/signed/elevfiltkid.z")),
    ("mediad", include_bytes!("../../target/signed/mediad.z")),
    ("pdfd", include_bytes!("../../target/signed/pdfd.z")),
    ("gpud", include_bytes!("../../target/signed/gpud.z")),
    ("desktopd", include_bytes!("../../target/signed/desktopd.z")),
    ("netd", include_bytes!("../../target/signed/netd.z")),
    ("fsd", include_bytes!("../../target/signed/fsd.z")),
    ("powerd", include_bytes!("../../target/signed/powerd.z")),
    ("acpid", include_bytes!("../../target/signed/acpid.z")),
    ("soundd", include_bytes!("../../target/signed/soundd.z")),
    ("speechd", include_bytes!("../../target/signed/speechd.z")),
    ("printd", include_bytes!("../../target/signed/printd.z")),
    ("timed", include_bytes!("../../target/signed/timed.z")),
    ("updaterd", include_bytes!("../../target/signed/updaterd.z")),
    ("pwrtest", include_bytes!("../../target/signed/pwrtest.z")),
    ("pwrlate", include_bytes!("../../target/signed/pwrlate.z")),
    ("abiconf", include_bytes!("../../target/signed/abiconf.z")),
    ("abiold", include_bytes!("../../target/signed/abiold.z")),
    ("surfdemo", include_bytes!("../../target/signed/surfdemo.z")),
    ("sdkdemo", include_bytes!("../../target/signed/sdkdemo.z")),
    ("sdkpad", include_bytes!("../../target/signed/sdkpad.z")),
    ("schedbench", include_bytes!("../../target/signed/schedbench.z")),
    ("perfbase", include_bytes!("../../target/signed/perfbase.z")),
    ("exitstorm", include_bytes!("../../target/signed/exitstorm.z")),
    ("escapekid", include_bytes!("../../target/signed/escapekid.z")),
    ("timetest", include_bytes!("../../target/signed/timetest.z")),
    ("timekid", include_bytes!("../../target/signed/timekid.z")),
    ("randtest", include_bytes!("../../target/signed/randtest.z")),
    ("iotest", include_bytes!("../../target/signed/iotest.z")),
    ("fsrace", include_bytes!("../../target/signed/fsrace.z")),
    ("aiotest", include_bytes!("../../target/signed/aiotest.z")),
    ("locktest", include_bytes!("../../target/signed/locktest.z")),
    ("threadmem", include_bytes!("../../target/signed/threadmem.z")),
    ("blockhog", include_bytes!("../../target/signed/blockhog.z")),
    ("blocktest", include_bytes!("../../target/signed/blocktest.z")),
    ("readtest", include_bytes!("../../target/signed/readtest.z")),
    ("spawner", include_bytes!("../../target/signed/spawner.z")),
    ("burn", include_bytes!("../../target/signed/burn.z")),
    ("initd", include_bytes!("../../target/signed/initd.z")),
    ("echod", include_bytes!("../../target/signed/echod.z")),
    ("notifyd", include_bytes!("../../target/signed/notifyd.z")),
    ("logd", include_bytes!("../../target/signed/logd.z")),
    ("configd", include_bytes!("../../target/signed/configd.z")),
    ("devd", include_bytes!("../../target/signed/devd.z")),
    ("daemonc", include_bytes!("../../target/signed/daemonc.z")),
    ("echoc", include_bytes!("../../target/signed/echoc.z")),
    ("sigtest", include_bytes!("../../target/signed/sigtest.z")),
    ("sigkid", include_bytes!("../../target/signed/sigkid.z")),
    ("stopkid", include_bytes!("../../target/signed/stopkid.z")),
    ("argv", include_bytes!("../../target/signed/argv.z")),
    ("pitest", include_bytes!("../../target/signed/pitest.z")),
    ("uaccess", include_bytes!("../../target/signed/uaccess.z")),
    ("sharetest", include_bytes!("../../target/signed/sharetest.z")),
    ("vmpolicy", include_bytes!("../../target/signed/vmpolicy.z")),
    ("rttest", include_bytes!("../../target/signed/rttest.z")),
    ("rtspin", include_bytes!("../../target/signed/rtspin.z")),
    ("execer", include_bytes!("../../target/signed/execer.z")),
    ("jittest", include_bytes!("../../target/signed/jittest.z")),
    ("jitkid", include_bytes!("../../target/signed/jitkid.z")),
    ("lazymap", include_bytes!("../../target/signed/lazymap.z")),
    ("memlarge", include_bytes!("../../target/signed/memlarge.z")),
];

pub(crate) fn verify_owned(name: &str, image: &[u8]) -> Result<Vec<u8>, String> { verified(name, image).map(|b| b.to_vec()) }
