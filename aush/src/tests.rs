use super::*;
extern crate std;
use aurafs::RamDisk;
use std::string::String;
use std::vec::Vec;

pub struct MockHost;
impl Host for MockHost {
    fn uptime_ms(&self) -> u64 { 61_000 }
    fn clock_text(&self) -> String { "Sunday 29 November 2026, 14:05".into() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 1 << 20, heap_total: 64 << 20, phys: 900 << 20 } }
    fn sys(&self) -> Vec<(String, String)> { std::vec![("kernel".into(), "test".into())] }
    fn boot_log(&self) -> Vec<String> { std::vec!["[ ok ] boot".into()] }
    fn keyboard(&mut self, which: Option<&str>) -> Result<String, String> {
        KEYS.with_borrow_mut(|k| {
            match which { Some("next") => k.turn(), Some(t) => *k = Chosen::parse(t).ok_or("no layouts")?, None => {} }
            Ok(k.text())
        })
    }
}
use aurora_gfx::intl::layout::Chosen;
std::thread_local!(static KEYS: std::cell::RefCell<Chosen> = const { std::cell::RefCell::new(Chosen::new()) });

pub(crate) fn session(user: &str) -> Session<RamDisk, MockHost> { session_with(user, 4096) }
fn session_with(user: &str, blocks: usize) -> Session<RamDisk, MockHost> {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(blocks), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let mut s = Session::new(fs, MockHost, user);
    s.strict_surface = false;
    s
}

/// A machine with a print service that takes everything but empty jobs.
struct PrintHost { jobs: std::vec::Vec<(String, String, String, String)>, pins: std::vec::Vec<String>, how: std::vec::Vec<String>, checks: std::vec::Vec<(String, String)>, status: std::vec::Vec<String>, long: std::vec::Vec<Document>, no_long: bool }
impl Host for PrintHost {
    fn uptime_ms(&self) -> u64 { 0 }
    fn clock_text(&self) -> String { String::new() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 0, heap_total: 0, phys: 0 } }
    fn sys(&self) -> Vec<(String, String)> { Vec::new() }
    fn boot_log(&self) -> Vec<String> { Vec::new() }
    fn print_net(&mut self, uri: &str, job: &str, user: &str, format: &str, pin: &str, how: &str, doc: Document) -> Result<u32, String> {
        if self.no_long && matches!(doc, Document::Held(_)) { self.long.push(doc); return Err("too many long documents".into()); }
        self.jobs.push((uri.into(), job.into(), user.into(), format.into()));
        if matches!(doc, Document::Held(_)) { self.long.push(doc); }
        self.pins.push(pin.into());
        self.how.push(how.into());
        Ok(self.jobs.len() as u32)
    }
    fn print_check(&mut self, uri: &str, pin: &str) -> Result<(), String> { self.checks.push((uri.into(), pin.into())); Ok(()) }
    fn print_queue(&mut self) -> Vec<String> { self.status.clone() }
}

#[test]
fn the_print_sheet_lists_printers_and_prints_with_the_persons_rights() {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let mut s = Session::new(fs, PrintHost { jobs: Vec::new(), pins: Vec::new(), how: Vec::new(), checks: Vec::new(), status: Vec::new(), long: Vec::new(), no_long: false }, "alice");
    s.strict_surface = false;
    assert!(Provider::printers(&mut s).is_empty(), "no printers, and no parallel port on this host");
    s.fs.write_file(&Cred::KERNEL, printers::FILE, b"office\tipp://10.0.0.5/ipp/print\n", false).unwrap();
    let office = PrinterRow { name: "office".into(), uri: "ipp://10.0.0.5/ipp/print".into(), ..Default::default() };
    assert_eq!(Provider::printers(&mut s), [office.clone()]);
    // A name with spaces and a word `print` uses are only a file here.
    let c = s.cred();
    s.fs.write_file(&c, "/public/my status on lpt.txt", b"page", false).unwrap();
    let r = s.print_file("/public/my status on lpt.txt", "office", "copies=2 sides=two-sided-long-edge pages=1-3,5").unwrap();
    assert!(r.contains("job 1 for 'office'"), "{r}");
    assert_eq!(s.host.jobs, [("ipp://10.0.0.5/ipp/print".into(), "my status on lpt.txt".into(), "alice".into(), "text/plain".into())]);
    // Another person's private file, a printer that is not there, an empty file.
    let e = s.print_file("/home/bob/diary.txt", "office", "").unwrap_err();
    assert!(!e.starts_with("print") && !e.is_empty(), "{e}");
    assert_eq!(s.print_file("/public/my status on lpt.txt", "attic", "").unwrap_err(), "no printer of that name (see print printers)");
    s.fs.write_file(&c, "/public/empty.txt", b"", false).unwrap();
    assert_eq!(s.print_file("/public/empty.txt", "office", "").unwrap_err(), "the file is empty");
    assert_eq!((s.host.jobs.len(), s.host.how.as_slice()), (1, &["copies=2 sides=two-sided-long-edge pages=1-3,5".to_string()][..]));

    // An encrypted printer: nothing goes to it before its certificate is trusted, by an admin who typed it.
    let print = |s: &mut Session<RamDisk, PrintHost>, admin: bool, a: &[&str]| {
        let c = Cred { admin, ..s.cred() };
        let mut out = Vec::new();
        s.print_call(&c, a, &mut out);
        out.join("\n")
    };
    let pin = "0123456789abcdef".repeat(4);
    assert!(print(&mut s, true, &["add", "vault", "ipps://10.0.0.6/ipp/print"]).contains("until its certificate is trusted"));
    assert_eq!(s.host.checks, [("ipps://10.0.0.6/ipp/print".into(), String::new())]);
    assert!(s.print_file("/public/my status on lpt.txt", "vault", "").unwrap_err().contains("not trusted yet"));
    assert!(print(&mut s, true, &["trust", "vault"]).contains("not shown a certificate yet"));
    assert!(print(&mut s, true, &["trust", "office"]).contains("only an ipps:// printer"));
    s.host.status = std::vec![format!("  certificate ipps://10.0.0.6/ipp/print {pin}")];
    assert!(print(&mut s, false, &["trust", "vault"]).contains("0123 4567 89ab cdef"));
    assert!(print(&mut s, false, &["trust", "vault", &pin]).contains("only an admin"));
    assert!(print(&mut s, true, &["trust", "vault", "0123"]).contains("not the start"));
    assert!(print(&mut s, true, &["trust", "vault", "01:23:45:67:89:ab:cd:ef"]).contains("is trusted"));
    s.print_file("/public/my status on lpt.txt", "vault", "").unwrap();
    assert_eq!(s.host.pins, [String::new(), pin.clone()]);
    // Another certificate at its address is told apart; the trusted one stays what jobs ask for.
    s.host.status = std::vec![format!("  certificate ipps://10.0.0.6/ipp/print {}", "f".repeat(64))];
    assert!(print(&mut s, true, &["trust", "vault"]).contains("NOT the one trusted before"));
    s.print_file("/public/my status on lpt.txt", "vault", "").unwrap();
    assert_eq!(s.host.pins[2], pin);
    let rows = Provider::printers(&mut s);
    assert!(rows[0] == office && rows[1].encrypted && rows[1].trusted && rows[1].shown == "f".repeat(64));

    // What a printer said it can do is what is asked of it; one that said nothing is asked for all.
    s.host.status = std::vec!["  printer ipp://10.0.0.5/ipp/print: Office, idle".to_string(), "  can ipp://10.0.0.5/ipp/print copies=9 pages papers=iso_a4_210x297mm".into(), "  found 1: Lab  (Laser)  ipp://lab.local/x".into(), "  looking for printers on the network".into()];
    let row = Provider::printers(&mut s).remove(0);
    assert_eq!((row.heard.as_str(), row.can.as_str()), ("Office, idle", "copies=9 pages papers=iso_a4_210x297mm"));
    let status = print(&mut s, false, &["status"]);
    assert!(status.contains("Office, idle") && !status.contains("copies=9"), "{status}");
    // A generic host without a trusted owner table must not publish another user's job.
    s.host.status.push("  job 91  bob-private.txt  bob  -> ipp://10.0.0.5/ipp/print  waiting".into());
    assert!(!print(&mut s, false, &["status"]).contains("bob-private.txt"));
    assert!(print(&mut s, true, &["status"]).contains("bob-private.txt"));
    let search = s.printers_found();
    assert!(search.looking && search.made && search.found == [("Lab".to_string(), "Laser".into(), "ipp://lab.local/x".into())]);
    for (words, says) in [(&["two-sided"][..], "'office' cannot do that: it prints on one side only"), (&["copies", "10"], "it prints 9 copies at most"), (&["paper", "a3"], "it has no A3"), (&["on", "lpt", "grey"], "nothing can be chosen"), (&["twice"], "twice is not known here")] {
        let mut a = std::vec!["/public/my status on lpt.txt"];
        a.extend(words);
        let r = print(&mut s, false, &a);
        assert!(r.contains(says), "{r}");
    }
    assert!(print(&mut s, false, &["/public/my status on lpt.txt", "paper", "a4", "pages", "2-", "copies", "9"]).contains("job 4 for 'office'"));
    assert_eq!(s.host.how[3], "copies=9 paper=iso_a4_210x297mm pages=2-");
    // The one that is used when none is named, by an administrator; from Settings the same.
    assert!(print(&mut s, false, &["default", "vault"]).contains("only an admin"));
    assert!(print(&mut s, true, &["default", "attic"]).contains("no printer of that name"));
    assert!(print(&mut s, true, &["default", "vault"]).contains("printer 'vault' is the default"));
    assert_eq!(Provider::printers(&mut s).iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["vault", "office"]);
    assert_eq!(s.printer_do("remove office").unwrap_err(), "only an admin removes printers");
    assert_eq!(s.printer_do("/public/empty.txt").unwrap_err(), "not something done with printers");
    s.printer_do("check office").unwrap();
    assert_eq!(s.host.checks.last().unwrap().0, "ipp://10.0.0.5/ipp/print");
}

fn text(r: &Run) -> String { r.lines.join("\n") }

/// What the Aura Shell program prints for a line: `look`, `info`, `tree` and `syscalls` are laid out in ring 3
/// from `CALL_LIST` and `CALL_STAT` answers, the rest comes from the system service.
fn sh<H: Host>(s: &mut Session<RamDisk, H>, line: &str) -> String {
    let w: Vec<&str> = line.split_whitespace().collect();
    let arg = w.get(1).copied().unwrap_or(".");
    let fail = |e: String| e.split_once(' ').map(|x| String::from(x.1)).unwrap_or(e);
    match calls::resolve(w[0]).unwrap_or(0xFF) {
        calls::LOOK => match s.file_list(arg) { Ok((_, b)) => view::look(&view::decode_entries(&b)).join("\n"), Err(e) => fail(e) },
        calls::INFO => match s.file_stat(arg) { Ok((_, b)) => { let p = s.abs(arg); view::info(&p, &view::decode_facts(&b)).join("\n") } Err(e) => fail(e) },
        calls::SYSCALLS => view::syscalls(w.get(1).copied()).map(|l| l.join("\n")).unwrap_or_else(|| String::from("classes: process, time, memory, ipc, console, service, driver")),
        _ => text(&s.exec(line)),
    }
}

#[test]
fn first_boot_authenticates_once_and_persists_only_the_admin() {
    use sha2::{Digest, Sha256};
    const CODE: &str = "0123456789abcdef0123456789abcdef";
    const PASS: &str = "test-admin-password-47";
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(4096), "Fresh Aurora", 1, 1).unwrap();
    seed::populate(&mut fs, PendingEnrollment::from_verifiers(Sha256::digest(CODE).into(), None)).unwrap();
    assert!(fs.stat(&Cred::KERNEL, "/home/alice").is_err());
    assert!(fs.stat(&Cred::KERNEL, "/home/bob").is_err());
    let mut s = Session::new_locked(fs, MockHost);
    assert!(!s.cred().admin && Provider::accounts(&s).is_empty());
    assert_eq!(s.sign_in_mode(), SignInMode::EnrollAdmin);
    assert!(!s.can_reset_setup_code() && s.reset_setup_code(CODE).is_err(), "older pending disk");
    assert!(s.sign_in(0, "admin").is_err());
    assert!(s.enroll_admin("11111111111111111111111111111111", PASS, PASS).is_err());
    assert!(s.enroll_admin(CODE, "admin", "admin").is_err());
    assert!(s.enroll_admin(CODE, PASS, "not the same password").is_err());
    assert!(s.enroll_admin(CODE, CODE, CODE).is_err());
    assert!(s.fs.read_file(&s.cred(), seed::USERS).is_err());
    assert!(s.accounts.is_empty());
    for _ in 0..4 { assert!(s.enroll_admin("bad", PASS, PASS).is_err()); }
    assert!(s.enroll_admin(CODE, PASS, PASS).unwrap_err().contains("Too many attempts"));
    let mut s = Session::new_locked(AuraFs::mount(s.fs.into_device(), 2).unwrap(), MockHost);
    s.enroll_admin(CODE, PASS, PASS).unwrap();
    assert_eq!(s.accounts.len(), 1);
    assert!(!s.cred().admin && s.fs.key_of(0).is_none());
    assert!(s.enroll_admin(CODE, PASS, PASS).is_err());
    let db = s.fs.read_file(&Cred::KERNEL, seed::USERS).unwrap();
    assert!(!db.windows(CODE.len()).any(|part| part == CODE.as_bytes()));
    assert!(!db.windows(PASS.len()).any(|part| part == PASS.as_bytes()));
    let mut s = Session::new_locked(AuraFs::mount(s.fs.into_device(), 3).unwrap(), MockHost);
    assert_eq!(s.sign_in_mode(), SignInMode::SignIn);
    assert!(s.enroll_admin(CODE, PASS, PASS).is_err());
    assert!(s.sign_in(0, "admin").is_err());
    Provider::sign_in(&mut s, "admin", PASS).unwrap();
    assert!(s.cred().admin);
    assert!(text(&s.exec("enrol carol Running-Cloud-42")).contains("created carol"));
    let mut s = Session::new_locked(AuraFs::mount(s.fs.into_device(), 4).unwrap(), MockHost);
    Provider::sign_in(&mut s, "carol", "Running-Cloud-42").unwrap();
    assert!(!s.cred().admin);
    assert!(text(&s.exec("read /root/audit report.txt")).contains("denied"));
    assert_eq!(private_command("0x34 old new"), Some("repin"));
    assert_eq!(private_command("  \"useradd\" carol secret"), Some("enrol"));
    assert_eq!(private_command("backup to usb1 correct horse"), Some("backup"));
    assert_eq!(private_command("backup list"), None);
    assert_eq!(private_command("net wifi join AuroraNet \"correct horse\""), Some("net"));
    assert_eq!(private_command("net wifi scan"), None);
    assert_eq!(private_command("net wifi"), None);
    assert_eq!(private_command("net wifi forget Home"), None);
    assert_eq!(private_command("net wifi known"), None);
    // A join with its word lost or mistyped keeps the passphrase out of echo, history and the trace.
    assert_eq!(private_command("net wifi  AuroraNet correct-horse-battery"), Some("net"));
    assert_eq!(private_command("net wifi jion Home secret123"), Some("net"));
    assert_eq!(private_command("net wifi scan secret123"), Some("net"));
    assert_eq!(private_command("net status"), None);
    assert_eq!(trace_line("net wifi join Home secret123"), "net [arguments hidden]");
    assert_eq!(private_command("volumes unlock usb1 pass"), Some("volumes"));
    assert_eq!(private_command("volumes keys data add pass"), Some("volumes"));
    assert_eq!(private_command("volumes keys data"), None);
    assert_eq!(trace_line("become admin 0000"), "become [arguments hidden]");
    assert_eq!(trace_line("su admin 0000"), "su [arguments hidden]");
    assert_eq!(trace_line("ls /home"), "ls /home");
    assert_eq!(trace_line("add /Library/VPN/wg0.conf PrivateKey = ESESESES="), "add [arguments hidden]");
    assert_eq!(trace_line("add /Library/VPN/wg0.conf PresharedKey = d3d3="), "add [arguments hidden]");
    assert_eq!(trace_line("add /Library/VPN/wg0.conf PublicKey = d3d3="), "add /Library/VPN/wg0.conf PublicKey = d3d3=");
}

/// While it is typed, a PIN or passphrase is hidden from its first character on; the rest of the line can be read.
#[test]
fn secrets_are_hidden_as_they_are_typed() {
    let open = |line: &str| match secret_at(line) { Some(n) => line.chars().take(n).collect(), None => String::from(line) };
    for (line, seen) in [
        ("become admin 0000", "become admin "), ("become admin ", "become admin "), ("su  \"admin\"  \"0 0", "su  \"admin\"  "), ("0x34 old new", "0x34 "),
        ("unlock 1", "unlock "), ("enrol zoé Running-Cloud-42", "enrol zoé "), ("repin 1111 2222", "repin "),
        ("backup to usb1 correct horse", "backup to usb1 "), ("backup to usb1", "backup to usb1"), ("backup restore /home/a b c", "backup restore /home/a b c"),
        ("net wifi join \"My Home\" secret", "net wifi join \"My Home\" "), ("net wifi join Home", "net wifi join Home"), ("net wifi AuroraNet correct-horse", "net wifi AuroraNet "),
        ("net wifi jion Home secret", "net wifi jion "), ("net wifi forget Home", "net wifi forget Home"),
        ("volumes unlock usb1 pass", "volumes unlock usb1 "), ("volumes encrypt usb1 pass Label", "volumes encrypt usb1 "),
        ("volumes keys data add pass", "volumes keys data add "), ("volumes lock data", "volumes lock data"),
        ("add /Library/VPN/wg0.conf PrivateKey = ESES", "add /Library/VPN/wg0.conf PrivateKey"), ("add w \"PresharedKey=x", "add w \"PresharedKey"),
        ("put note.txt become admin 0000", "put note.txt become admin 0000"), ("", ""), ("  ", "  "),
    ] {
        assert_eq!(open(line), seen, "{line}");
        // Whatever is hidden while it is typed is not kept either; and no prefix shows more than the whole line does.
        if secret_at(line).is_some() { assert!(private_command(line).is_some(), "{line}"); }
        for n in 0..line.chars().count() {
            let part: String = line.chars().take(n).collect();
            assert!(seen.starts_with(&open(&part)), "{part}: {}", open(&part));
        }
    }
}

#[test]
fn recovery_rotates_setup_code_only_while_pending() {
    const SETUP: &str = "0123456789abcdef0123456789abcdef";
    const RECOVERY: &str = "9876543210fedcba9876543210fedcba";
    const PASS: &str = "test-unique-admin-password-87";
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(4096), "Fresh Aurora", 1, 1).unwrap();
    let vr: [u8; 32] = Sha256::digest(RECOVERY).into();
    let orig = PendingEnrollment::from_verifiers(Sha256::digest(SETUP).into(), Some(vr)).unwrap();
    assert!(PendingEnrollment::from_verifiers(vr, Some(vr)).is_none());
    seed::populate(&mut fs, Some(orig)).unwrap();
    let mut s = Session::new_locked(fs, MockHost);
    assert!(s.can_reset_setup_code());
    assert!(s.reset_setup_code(SETUP).is_err(), "setup code cannot authorize a reset");
    assert!(s.enroll_admin(RECOVERY, PASS, PASS).is_err(), "recovery is not a setup code");
    for _ in 0..3 { assert!(s.reset_setup_code("wrong").is_err()); }
    assert!(s.reset_setup_code(RECOVERY).err().unwrap().contains("Too many attempts"));
    let db = s.fs.read_file(&Cred::KERNEL, seed::USERS).unwrap();
    assert_eq!(db, orig.encode().as_bytes());

    let mut s = Session::new_locked(AuraFs::mount(s.fs.into_device(), 2).unwrap(), MockHost);
    let first = s.reset_setup_code(RECOVERY).unwrap();
    assert_ne!(first.as_str(), SETUP);
    assert!(!s.cred().admin && s.accounts.is_empty());
    let db = s.fs.read_file(&Cred::KERNEL, seed::USERS).unwrap();
    let next = PendingEnrollment::parse(core::str::from_utf8(&db).unwrap()).unwrap();
    assert_eq!(next.recovery, Some(vr));
    assert!(Session::<RamDisk, MockHost>::code_matches(&first, &next.setup));
    assert!(!db.windows(32).any(|w| w == first.as_bytes() || w == RECOVERY.as_bytes()));

    let mut s = Session::new_locked(AuraFs::mount(s.fs.into_device(), 3).unwrap(), MockHost);
    assert!(s.enroll_admin(SETUP, PASS, PASS).is_err());
    let second = s.reset_setup_code(RECOVERY).unwrap();
    assert_ne!(first.as_str(), second.as_str());
    assert!(s.enroll_admin(&first, PASS, PASS).is_err());
    assert!(s.enroll_admin(&second, RECOVERY, RECOVERY).is_err());
    s.enroll_admin(&second, PASS, PASS).unwrap();
    assert!(!s.can_reset_setup_code() && s.reset_setup_code(RECOVERY).is_err());
    let mut s = Session::new_locked(AuraFs::mount(s.fs.into_device(), 4).unwrap(), MockHost);
    assert!(!s.can_reset_setup_code() && s.reset_setup_code(RECOVERY).is_err());
    Provider::sign_in(&mut s, "admin", PASS).unwrap();
}

#[test]
fn existing_and_unusable_databases_never_open_enrollment() {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    for stored in [Some("admin"), Some("already-private-67"), Some("corrupt"), None] {
        let mut fs = AuraFs::format(RamDisk::new(4096), "Existing", 1, 1).unwrap();
        seed::populate(&mut fs, None).unwrap();
        if let Some(pw) = stored {
            let body = if pw == "corrupt" { seed::PENDING.to_string() } else {
                format_users(&[Account::create(0, "admin", true, pw, "/root", None).0])
            };
            fs.provision_file(seed::USERS, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, body.as_bytes()).unwrap();
        }
        let mut s = Session::new_locked(fs, MockHost);
        assert!(!s.cred().admin);
        assert!(!s.can_reset_setup_code() && s.reset_setup_code("00000000000000000000000000000000").is_err());
        assert!(s.enroll_admin("00000000000000000000000000000000", "new password test", "new password test").is_err());
        match stored {
            Some("admin") => {
                assert!(Provider::sign_in(&mut s, "admin", "admin").unwrap_err().contains("retired"));
                assert!(!s.cred().admin && s.fs.key_of(0).is_none());
            }
            Some("already-private-67") => assert!(Provider::sign_in(&mut s, "admin", "already-private-67").is_ok()),
            _ => assert_eq!(s.sign_in_mode(), SignInMode::Blocked),
        }
    }
}

#[test]
fn look_shows_only_permitted() {
    let mut s = session("bob");
    let t = sh(&mut s, "look /home");
    assert!(t.contains("bob/") && !t.contains("alice"), "{}", t);
    assert!(text(&s.exec("read /home/alice/notes.md")).contains("access denied"));
    assert!(sh(&mut s, "ls ~").contains("diary.txt"));
}

#[test]
fn every_call_has_a_handler() {
    let mut s = session("alice");
    for c in calls::CALLS {
        if c.id == calls::RESTART { continue; }
        let t = text(&s.exec(c.name));
        assert!(!t.contains("no handler"), "{} -> {}", c.name, t);
    }
}

#[test]
fn files_roundtrip_through_shell() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    s.exec("nest ~/Work");
    s.exec("go Work");
    assert_eq!(text(&s.exec("here")), "/home/alice/Work");
    s.exec("put plan.txt first line");
    s.exec("add plan.txt second line");
    assert_eq!(text(&s.exec("cat plan.txt")), "first line\nsecond line");
    s.exec("dup plan.txt copy.txt");
    s.exec("move copy.txt /public/plan-copy.txt");
    let b = text(&s.exec("seek plan"));
    assert!(b.contains("~/Work/plan.txt") && b.contains("/public/plan-copy.txt"), "{}", b);
    let mut bob = Session::new(AuraFs::mount(s.fs.into_device(), 2).unwrap(), MockHost, "bob");
    let t = text(&bob.exec("seek plan"));
    assert!(t.contains("/public/plan-copy.txt") && !t.contains("Work"), "{}", t);
    assert!(text(&bob.exec("drop /public/plan-copy.txt")).contains("denied"));
}

#[test]
fn become_requires_pin_and_admin_sees_all() {
    let mut s = session("alice");
    assert!(text(&s.exec("become bob 9999")).contains("wrong PIN"));
    assert!(text(&s.exec("su bob 2222")).contains("signed in as bob"));
    assert_eq!(s.me.name, "bob");
    s.exec("become admin 0000");
    assert!(s.me.admin);
    let t = text(&s.exec("seek report"));
    assert!(t.contains("/home/alice") && t.contains("/home/bob") && t.contains("~/audit report.txt"), "{}", t);
}

#[test]
fn usb4_authorize_uses_current_account_even_through_numeric_call() {
    let mut s = session("alice");
    let args = ["authorize", "00:01.0", "11223344-5566-7788-99aa-bbccddeeff00"];
    assert!(text(&s.call(calls::USB4, &args)).contains("only the admin"));
    assert!(text(&s.exec("usb4 status")).contains("connection manager unavailable"));
    assert!(text(&s.exec("become admin 0000")).contains("signed in as admin"));
    assert!(text(&s.call(calls::USB4, &args)).contains("connection manager unavailable"));
}

#[test]
fn enrol_is_admin_only_and_persists() {
    let mut s = session("alice");
    assert!(text(&s.exec("enrol carol 4444")).contains("only the admin"));
    s.exec("become admin 0000");
    assert!(text(&s.exec("enrol carol 4444")).contains("uid 1002"));
    // With the folders for their own things, which are theirs.
    for f in crate::seed::OWN { let n = s.fs.stat(&Cred::KERNEL, &format!("/home/carol/{f}")).unwrap(); assert_eq!((n.owner, n.sphere), (1002, Sphere::Private), "{f}"); }
    let mut s2 = Session::new(AuraFs::mount(s.fs.into_device(), 3).unwrap(), MockHost, "carol");
    assert_eq!(s2.me.uid, 1002);
    assert_eq!(text(&s2.exec("here")), "/home/carol");
    assert!(sh(&mut s2, "look /home").contains("carol/"));
    assert!(!sh(&mut s2, "look /home").contains("alice"));
}

#[test]
fn hex_call_numbers_and_unknowns() {
    let mut s = session("alice");
    assert_eq!(text(&s.exec("0x12")), "/home/alice");
    assert!(text(&s.exec("lok")).contains("did you mean: locale, lock, log"));
    let t = text(&s.exec("calls"));
    assert!(t.contains("0x10  look") && t.contains("0x52  wins"), "{}", t);
}

#[test]
fn open_produces_effects() {
    let mut s = session("alice");
    assert_eq!(s.exec("open terminal").effects, std::vec![Effect::OpenApp("Terminal".into())]);
    assert_eq!(s.exec("open ~/notes.md").effects, std::vec![Effect::OpenFile("/home/alice/notes.md".into())]);
    assert_eq!(s.exec("open /public").effects, std::vec![Effect::OpenFolder("/public".into())]);
}


#[test]
fn private_files_are_locked_until_unlock() {
    let mut s = session("alice");
    assert!(text(&s.exec("read ~/notes.md")).contains("locked"));
    assert!(text(&s.exec("unlock 9999")).contains("wrong PIN"));
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    assert!(text(&s.exec("read ~/notes.md")).contains("# Notes"));
    // Public files never need a key.
    s.exec("lock");
    assert!(text(&s.exec("read /public/welcome.txt")).contains("Welcome"));
    assert!(text(&s.exec("read ~/notes.md")).contains("locked"));
    let v = text(&s.exec("vault"));
    assert!(v.contains("XChaCha20-Poly1305") && v.contains("Argon2id") && v.contains("escrow"), "{}", v);
    // The ciphertext on disk contains no plaintext.
    let (enc, raw) = s.fs.read_raw(&aurafs::Cred::KERNEL, "/home/alice/notes.md").unwrap();
    assert!(enc && !String::from_utf8_lossy(&raw).contains("Notes"));
}

#[test]
fn pin_lockout_after_repeated_failures() {
    let mut s = session("alice");
    for _ in 0..4 { assert!(text(&s.exec("unlock 0001")).contains("wrong PIN")); }
    assert!(text(&s.exec("unlock 0001")).contains("paused"));
    assert!(text(&s.exec("unlock 1111")).contains("try again"));
}

#[test]
fn admin_escrow_reads_every_home_and_switches_without_pin() {
    let mut s = session("alice");
    assert!(text(&s.exec("become admin 0000")).contains("escrow"));
    assert!(text(&s.exec("read /home/bob/diary.txt")).contains("Dear diary"));
    assert!(text(&s.exec("become bob")).contains("signed in as bob (files unlocked)"));
    assert!(text(&s.exec("read ~/diary.txt")).contains("Dear diary"));
    // bob now holds only his own key.
    assert!(!s.fs.is_unlocked(1000));
}

#[test]
fn repin_rewraps_keys_and_enrol_escrows() {
    let mut s = session("bob");
    assert!(text(&s.exec("repin 2222 7777")).contains("Argon2id"));
    let mut s2 = Session::new(AuraFs::mount(s.fs.into_device(), 4).unwrap(), MockHost, "bob");
    assert!(text(&s2.exec("unlock 2222")).contains("wrong PIN"));
    s2.exec("unlock 7777");
    assert!(text(&s2.exec("read ~/diary.txt")).contains("Dear diary"));
    s2.exec("become admin 0000");
    assert!(text(&s2.exec("read /home/bob/diary.txt")).contains("Dear diary"));
    s2.exec("enrol carol 4444");
    s2.exec("become carol");
    s2.exec("put ~/c.txt secret carol");
    s2.exec("become admin 0000");
    assert!(text(&s2.exec("read /home/carol/c.txt")).contains("secret carol"));
}

#[test]
fn random_and_users_file_owner() {
    let mut s = session("alice");
    let t = text(&s.exec("random 16"));
    assert_eq!(t.lines().next().unwrap().len(), 32, "{}", t);
    s.exec("become admin 0000");
    let st = s.fs.stat(&aurafs::Cred::KERNEL, "/etc/aura/users").unwrap();
    assert_eq!(st.owner, aurafs::SYSTEM_UID);
}

#[test]
fn sign_in_screen_switches_user_and_unlocks() {
    let mut s = session("alice");
    let people = Provider::accounts(&s);
    let names: Vec<&str> = people.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["alice", "bob", "admin"]);
    assert!(people[2].admin);
    assert!(Provider::sign_in(&mut s, "bob", "9999").unwrap_err().contains("wrong PIN"));
    assert_eq!(s.me.name, "alice");
    Provider::sign_in(&mut s, "bob", "2222").unwrap();
    assert_eq!((s.me.name.as_str(), s.cwd.as_str()), ("bob", "/home/bob"));
    assert!(text(&s.exec("read ~/diary.txt")).contains("Dear diary"));
    assert!(text(&s.exec("read /home/alice/notes.md")).contains("access denied"));
}

/// A sound card with a volume, or a machine without one.
struct Loud(Option<(u8, bool)>);
impl Host for Loud {
    fn uptime_ms(&self) -> u64 { 0 }
    fn clock_text(&self) -> String { String::new() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 0, heap_total: 0, phys: 0 } }
    fn sys(&self) -> Vec<(String, String)> { Vec::new() }
    fn boot_log(&self) -> Vec<String> { Vec::new() }
    fn volume(&self) -> Option<(u8, bool)> { self.0 }
    fn set_volume(&mut self, percent: u8, muted: bool) { self.0 = Some((percent, muted)); }
}

#[test]
fn volume_is_set_shown_and_kept() {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let mut s = Session::new(fs, Loud(Some((60, false))), "alice");
    s.exec("unlock 1111");
    assert_eq!(text(&s.exec("volume")).trim(), "volume: 60%");
    for (line, now) in [("volume 35", (35, false)), ("volume up", (40, false)), ("volume mute", (40, true)), ("volume down", (35, true)), ("volume up", (40, false)), ("volume mute", (40, true)),
        ("volume unmute", (40, false)), ("volume 98%", (98, false)), ("volume up", (100, false)), ("volume 0", (0, false)), ("volume down", (0, false))] {
        let r = s.exec(line);
        assert_eq!(s.host.0, Some(now), "{line}: {}", text(&r));
        assert!(r.effects.contains(&Effect::Look("volume".into(), aurora_gfx::volume::kept(now))), "{line}");
    }
    for bad in ["volume 101", "volume -5", "volume loud", "volume 5 6", "volume 5 muted"] {
        let r = s.exec(bad);
        assert!(text(&r).contains("usage: volume") && r.effects.is_empty() && s.host.0 == Some((0, false)), "{bad}: {}", text(&r));
    }
    s.exec("volume 45"); s.exec("volume mute");
    assert!(text(&s.exec("read ~/.aura-prefs")).contains("volume 45 muted"));
    s.host.0 = None;
    for line in ["volume", "volume 50", "volume mute"] { let r = s.exec(line); assert!(text(&r).contains("nothing here has a volume") && r.effects.is_empty(), "{line}"); }
}

#[test]
fn away_and_theme_emit_effects() {
    let mut s = session("alice");
    assert!(s.exec("away").effects.contains(&Effect::Lock));
    assert!(s.exec("xlock").effects.contains(&Effect::Lock));
    let look = |k: &str, v: &str| Effect::Look(k.into(), v.into());
    assert!(s.exec("theme dark").effects.contains(&look("mode", "dark")));
    assert!(s.exec("appearance light").effects.contains(&look("mode", "light")));
    assert!(s.exec("theme effects shadows off").effects.contains(&Effect::Visual("shadows".into(), false)));
    assert!(s.exec("theme effects all on").effects.contains(&Effect::Visual("all".into(), true)));
    assert!(s.exec("theme effects windows on").effects.contains(&Effect::Visual("windows".into(), true)));
    assert!(s.exec("theme effects wobble off").effects.is_empty());
    assert!(text(&s.exec("theme blue")).contains("light or dark"));
}

#[test]
fn each_person_chooses_how_large_things_are_on_the_screen() {
    let mut s = session("alice");
    s.exec("unlock 1111");
    let look = |v: &str| [Effect::Look("scale".into(), v.into())];
    assert_eq!(s.exec("display scale").effects, look(""));   // only says how it is
    assert_eq!(s.exec("display scale 150").effects, look("150"));
    assert_eq!(s.exec("display scale 125%").effects, look("125"));
    assert!(text(&s.exec("read ~/.aura-prefs")).contains("scale 125"));
    assert_eq!(s.exec("xrandr scale AUTO").effects, look("auto"));
    for line in ["display scale 130", "display scale 0", "display scale 400", "display scale big", "display scale 100 200"] {
        let r = s.exec(line);
        assert!(text(&r).contains("usage: display scale") && r.effects.is_empty(), "{line}");
    }
    assert!(text(&s.exec("read ~/.aura-prefs")).contains("scale auto"));
}

#[test]
fn listing_carries_size_and_access() {
    let mut s = session("alice");
    let items = Provider::list(&mut s, "~").unwrap();
    let n = items.iter().find(|i| i.name == "notes.md").unwrap();
    assert!(n.encrypted && !n.public && n.size > 0);
    let p = Provider::list(&mut s, "/public").unwrap();
    assert!(p.iter().all(|i| i.public && !i.encrypted));
}

#[test]
fn failed_recording_keeps_existing_native_and_foreign_files() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let c = s.cred();
    let stick = vfs::fat::Fat::mount(vfs::MemDisk(vfs::fat::floppy_image("TRAVEL", 1)), false).unwrap();
    s.fs.mount(std::boxed::Box::new(stick), "usb0", false, vfs::Access::Everyone);
    for (old, new) in [("/home/alice/old.wav", "/home/alice/new.wav"), ("/media/travel/old.wav", "/media/travel/new.wav")] {
        s.fs.write_file(&c, old, b"previous recording", false).unwrap();
        let before = s.fs.stat(&c, old).unwrap();
        assert!(text(&s.exec(&std::format!("record {old} 1"))).contains("no microphone"));
        assert_eq!(s.fs.read_file(&c, old).unwrap(), b"previous recording");
        let after = s.fs.stat(&c, old).unwrap();
        assert_eq!((after.ino, after.size, after.mtime), (before.ino, before.size, before.mtime));
        assert!(text(&s.exec(&std::format!("record {new} 1"))).contains("no microphone"));
        assert_eq!(s.fs.stat(&c, new).unwrap_err(), FsError::NotFound);
    }
    s.exec("become admin 0000");
    assert!(s.cred().admin);
    assert!(text(&s.exec("record /System/test.wav 1")).contains("System Integrity"));
    assert!(!s.fs.exists(&Cred::KERNEL, "/System/test.wav"));
}

#[test]
fn foreign_disks_are_isolated_until_granted() {
    use vfs::{fat::Fat, Access, MemDisk};
    let mut s = session("admin");
    let stick = Fat::mount(MemDisk(vfs::fat::floppy_image("TRAVEL", 0xCAFE_0001)), false).unwrap();
    let name = s.fs.mount(std::boxed::Box::new(stick), "usb0", false, Access::Admin);
    assert_eq!(name, "travel");
    s.mounts_changed();
    let t = text(&s.exec("volumes"));
    assert!(t.contains("/media/travel") && t.contains("FAT12") && t.contains("admin only"), "{}", t);
    s.exec("put \"/media/travel/Harare trip plan.txt\" day one");
    s.exec("add \"/media/travel/Harare trip plan.txt\" day two");
    assert_eq!(text(&s.exec("read \"/media/travel/Harare trip plan.txt\"")), "day one\nday two");
    assert!(text(&s.exec("seek harare")).contains("/media/travel/Harare trip plan.txt"));
    // alice signs in on the same machine: the disk does not exist for her.
    let dev = s.fs.into_device();
    let stick = Fat::mount(MemDisk(vfs::fat::floppy_image("X", 1)), false).unwrap();
    let _ = stick;
    let mut a = Session::new(AuraFs::mount(dev, 9).unwrap(), MockHost, "alice");
    let travel = s_stick_again();
    a.fs.mount(std::boxed::Box::new(travel), "usb0", false, Access::Admin);
    assert!(sh(&mut a, "look /media").trim().is_empty() || !sh(&mut a, "look /media").contains("travel"));
    { let t = text(&a.exec("read \"/media/travel/Harare trip plan.txt\"")); assert!(t.contains("read:") && !t.contains("day one"), "{}", t); }
    assert!(!text(&a.exec("seek harare")).contains("/media/travel"));
    assert!(text(&a.exec("grant travel everyone")).contains("only the admin"));
    assert!(text(&a.exec("volumes")).contains("no other disks") );
}

fn s_stick_again() -> vfs::fat::Fat<vfs::MemDisk> {
    let mut f = vfs::fat::Fat::mount(vfs::MemDisk(vfs::fat::floppy_image("TRAVEL", 0xCAFE_0001)), false).unwrap();
    vfs::Volume::write(&mut f, "/Harare trip plan.txt", b"day one\nday two", false).unwrap();
    f
}

#[test]
fn granted_disk_is_shared_and_searchable() {
    use vfs::{fat::Fat, Access, MemDisk};
    let mut s = session("admin");
    s.fs.mount(std::boxed::Box::new(s_stick_again()), "usb0", false, Access::Admin);
    assert!(text(&s.exec("grant travel everyone")).contains("now open to everyone"));
    let dev = s.fs.into_device();
    let mut b = Session::new(AuraFs::mount(dev, 9).unwrap(), MockHost, "bob");
    // The rule was saved under the disk's serial, so it applies on the next mount.
    b.fs.mount(std::boxed::Box::new(s_stick_again()), "usb0", false, Access::Admin);
    assert!(sh(&mut b, "look /media/travel").contains("Harare trip plan.txt"));
    assert!(text(&b.exec("seek harare")).contains("/media/travel/Harare trip plan.txt"));
    b.exec("move \"/media/travel/Harare trip plan.txt\" \"/media/travel/Plan.txt\"");
    assert!(sh(&mut b, "look /media/travel").contains("Plan.txt"));
    assert!(text(&b.exec("check")).contains("FAT12 check"));
    let _ = Fat::mount(MemDisk(std::vec![0u8; 512]), true).is_err();
}

const SEED: [u8; 32] = [9; 32];
struct KeyHost;
impl Host for KeyHost {
    fn uptime_ms(&self) -> u64 { 0 }
    fn clock_text(&self) -> String { "2026-11-29T14:05:00".into() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 0, heap_total: 0, phys: 0 } }
    fn sys(&self) -> Vec<(String, String)> { Vec::new() }
    fn boot_log(&self) -> Vec<String> { Vec::new() }
    fn signing_key(&self) -> Option<[u8; 32]> { Some(aurora_crypto::sign::public_of(&SEED)) }
    fn services(&self) -> Vec<String> { std::vec![String::from("  shell      running")] }
}

fn package_named(name: &str, version: &str, perms: &str, extra: &str) -> Vec<u8> {
    let m = std::format!("name={name}\nversion={version}\nabi=1\npermissions={perms}\n{extra}");
    aurora_crypto::sign::sign_program(&SEED, name, &apppkg::build(&m, b"\x7fELFbody").unwrap())
}
fn package(version: &str, perms: &str) -> Vec<u8> { package_named("demo", version, perms, "") }

fn fresh() -> Session<RamDisk, KeyHost> {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    Session::new(fs, KeyHost, "alice")
}
fn put(s: &mut Session<RamDisk, KeyHost>, name: &str, data: &[u8]) { s.fs.write_file(&Cred::KERNEL, name, data, false).unwrap(); }

#[test]
fn files_are_opened_by_the_app_that_says_so() {
    let mut s = fresh();
    put(&mut s, "/tmp/a.aap", &package_named("unzip", "1.0.0", "files.read", "opens=zip,jar\n"));
    put(&mut s, "/tmp/b.aap", &package_named("other", "1.0.0", "files.read", "opens=zip\n"));
    s.exec("become admin 0000");
    s.exec("install /tmp/b.aap --system");
    s.exec("become alice 1111");
    assert_eq!((s.opener("zip"), s.opener("jar")), (Some("other".into()), None));
    // Her own comes first, and only she has it.
    s.exec("install /tmp/a.aap");
    assert_eq!((s.opener("zip"), s.opener("jar"), s.opener("rar"), s.opener("")), (Some("unzip".into()), Some("unzip".into()), None, None));
    s.exec("become bob 2222");
    assert_eq!((s.opener("zip"), s.opener("jar")), (Some("other".into()), None));
}

#[test]
fn what_an_app_is_called_and_looks_like() {
    let mut s = fresh();
    let icon = |c: &str| std::format!("title=Unzip\nicon=#{c} #101010; disc 50 50 30 #FFFFFF\n");
    put(&mut s, "/tmp/a.aap", &package_named("unzip", "1.0.0", "files.read", &icon("202020")));
    put(&mut s, "/tmp/b.aap", &package_named("unzip", "1.1.0", "files.read", &icon("303030")));
    put(&mut s, "/tmp/c.aap", &package_named("plain", "1.0.0", "", ""));
    s.exec("become alice 1111");
    assert_eq!(s.app_face("unzip"), None);
    s.exec("install /tmp/a.aap");
    s.exec("install /tmp/c.aap");
    let f = s.app_face("unzip").unwrap();
    assert_eq!((f.name.as_str(), f.title.as_str(), f.icon.starts_with("#202020 ")), ("unzip", "Unzip", true));
    assert_eq!(s.app_face("unzip"), Some(f), "and from memory the same");
    assert_eq!(s.app_face("plain").map(|f| (f.title, f.icon)), Some(("plain".into(), "".into())));
    for no in ["", "Unzip", "../unzip", "nobody"] { assert_eq!(s.app_face(no), None, "{no}"); }
    // Renewed it looks as the new one says; others do not have it; and it goes when it is removed.
    let t = text(&s.exec("install /tmp/b.aap"));
    assert!(s.app_face("unzip").unwrap().icon.starts_with("#303030 "), "{t}");
    let row = s.permission_rows().into_iter().find(|r| r.name == "unzip").unwrap();
    assert!(row.icon.starts_with("#303030 "));
    s.exec("become bob 2222");
    assert_eq!(s.app_face("unzip"), None);
    s.exec("become alice 1111");
    assert!(s.app_face("unzip").is_some());
    s.exec("uninstall unzip");
    assert_eq!(s.app_face("unzip"), None);
}

#[test]
fn bundles_scopes_and_upgrade_rules() {
    let mut s = fresh();
    put(&mut s, "/tmp/demo.aap", &package("1.0.0", "files.read,network"));
    // Anyone can install for themselves; the bundle is a folder in ~/Applications.
    s.exec("become alice 1111");
    assert!(text(&s.exec("install /tmp/demo.aap --system")).contains("only the admin"));
    let t = text(&s.exec("install /tmp/demo.aap"));
    assert!(t.contains("installed demo 1.0.0 as demo.app for you"), "{t}");
    for f in ["manifest", "package", "receipt"] { assert!(s.fs.stat(&Cred { uid: 1000, admin: false }, &std::format!("/home/alice/Applications/demo.app/Contents/{f}")).is_ok(), "{f}"); }
    assert!(s.fs.stat(&Cred::KERNEL, "/home/alice/Applications/demo.app/Contents/Resources").is_ok());
    s.exec("become bob 2222");
    assert!(s.app_manifest("demo").is_none(), "another user cannot see or run it");
    assert!(text(&s.exec("apps")).contains("none installed"));
    s.exec("become admin 0000");
    assert!(s.app_manifest("demo").is_none(), "an admin install is separate from alice's");
    // Unsigned and altered packages are refused.
    put(&mut s, "/tmp/bad.aap", &apppkg::build("name=demo\nversion=1.0.0\nabi=1\npermissions=network\n", b"x").unwrap());
    assert!(text(&s.exec("install /tmp/bad.aap")).contains("not signed"));
    let mut forged = package("1.0.0", "files.read,network");
    let at = forged.windows(4).position(|w| w == b"body").unwrap();
    forged[at] = b'N';
    put(&mut s, "/tmp/bad.aap", &forged);
    assert!(text(&s.exec("install /tmp/bad.aap --system")).contains("signature invalid"));
    let t = text(&s.exec("install /tmp/demo.aap --system"));
    assert!(t.contains("as demo.app for everyone (/Applications)"), "{t}");
    assert!(s.fs.stat(&Cred::KERNEL, "/Applications/demo.app/Contents/package").is_ok());
    assert_eq!(s.app_effective(0, "demo", 65), apppkg::Perms::NONE, "nothing is allowed by default");
    s.exec("permit demo files.read");
    assert_eq!(s.app_grants(0, "demo"), apppkg::Perms::FILES_READ);
    assert!(text(&s.exec("permit demo files.write")).contains("does not ask for"));
    assert!(text(&s.exec("permit demo bogus")).contains("unknown permission"));
    assert!(text(&s.exec("permit nothing all")).contains("no such installed app"));
    // Grants are per user; the system app is visible to alice as well, behind her own copy.
    s.exec("become alice 1111");
    assert_eq!(s.app_grants(1000, "demo"), apppkg::Perms::NONE);
    s.exec("permit demo all");
    assert_eq!(s.app_grants(1000, "demo").0, 65);
    assert!(text(&s.exec("apps")).contains("allowed: files.read,network"));
    s.exec("revoke demo network");
    assert_eq!(s.app_grants(1000, "demo"), apppkg::Perms::FILES_READ);
    assert!(text(&s.exec("services")).contains("shell      running"));
    // Controlling initd needs the admin and a known verb; this host has no service manager.
    assert!(text(&s.exec("services stop echod")).contains("only the admin"));
    assert!(text(&s.exec("services halt echod")).contains("use: services"));
    s.exec("become admin 0000");
    assert!(text(&s.exec("services reload")).contains("no service manager"));
    s.exec("become alice 1111");
    // Upgrades: older refused; a narrower manifest drops stale grants; new permissions start denied.
    s.exec("become admin 0000");
    put(&mut s, "/tmp/old.aap", &package("0.9.0", "files.read"));
    assert!(text(&s.exec("install /tmp/old.aap --system")).contains("older version"));
    put(&mut s, "/tmp/new.aap", &package("2.0.0", "search"));
    assert!(text(&s.exec("install /tmp/new.aap --system")).contains("installed demo 2.0.0"));
    assert_eq!((s.app_grants(0, "demo"), s.app_grants(1000, "demo")), (apppkg::Perms::NONE, apppkg::Perms::NONE));
    s.exec("become alice 1111");
    assert!(text(&s.exec("uninstall demo")).contains("removed demo"), "alice removes her own copy");
    s.exec("become bob 2222");
    assert!(text(&s.exec("uninstall demo")).contains("only the admin"), "the system copy needs the admin");
    s.exec("become admin 0000");
    assert!(text(&s.exec("uninstall demo")).contains("removed demo"));
    assert!(s.fs.stat(&Cred::KERNEL, "/Applications/demo.app").is_err());
    assert!(text(&s.exec("apps")).contains("none installed"));
}

#[test]
fn system_folder_is_sealed_even_for_the_admin() {
    let mut s = fresh();
    assert!(s.fs.stat(&Cred::KERNEL, "/System/Applications/Files.app/Contents/manifest").is_ok());
    s.exec("become admin 0000");
    for cmd in ["put /System/Applications/Files.app/Contents/manifest x", "drop /System/Applications/Files.app", "nest /System/Applications/Evil.app", "move /System/Applications/Files.app /tmp/x", "dup /tmp/nothing /System/Library/Packages/x.aap", "add /System/Library/Packages/x y"] {
        assert!(text(&s.exec(cmd)).contains("System Integrity"), "{cmd}");
    }
    assert!(s.fs.stat(&Cred::KERNEL, "/System/Applications/Files.app/Contents/manifest").is_ok());
    // Reading is fine.
    assert!(!sh(&mut s, "look /System/Applications").contains("System Integrity"));
}

/// The host, able to start programs: it keeps what it started.
struct RunHost(std::rc::Rc<core::cell::RefCell<Vec<(String, Vec<String>)>>>);
impl Host for RunHost {
    fn uptime_ms(&self) -> u64 { 0 }
    fn clock_text(&self) -> String { "2026-11-29T14:05:00".into() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 0, heap_total: 0, phys: 0 } }
    fn sys(&self) -> Vec<(String, String)> { Vec::new() }
    fn boot_log(&self) -> Vec<String> { Vec::new() }
    fn signing_key(&self) -> Option<[u8; 32]> { Some(aurora_crypto::sign::public_of(&SEED)) }
    fn spawn(&mut self, name: &str, _image: &[u8], _uid: u32, _user: &str, args: &[u8]) -> Result<u32, String> {
        let words = args.split(|b| *b == 0).take_while(|w| !w.is_empty()).map(|w| String::from_utf8(w.to_vec()).unwrap()).collect();
        self.0.borrow_mut().push((name.into(), words));
        Ok(7)
    }
}

#[test]
fn apps_that_come_with_the_system() {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let editor = |v: &str| package_named("edit", v, "files.read,files.write", "title=Text Editor\n");
    fn seal(fs: &mut AuraFs<RamDisk>, title: &str, package: &[u8]) -> bool {
        let mut i = installed::Installed::read(fs);
        let wrote = i.seal_app(fs, title, &aurora_crypto::sha256(&[package]), || Ok(package.to_vec())).unwrap();
        i.finish(fs).unwrap();
        wrote
    }
    assert!(seal(&mut fs, "Text Editor", &editor("1.0.0")));
    // Written again only when it is another one, or was damaged.
    assert!(!seal(&mut fs, "Text Editor", &editor("1.0.0")));
    fs.write_file(&Cred::KERNEL, "/System/Applications/Text Editor.app/Contents/manifest", b"x", false).unwrap();
    assert!(seal(&mut fs, "Text Editor", &editor("1.0.0")));
    assert!(seal(&mut fs, "Text Editor", &editor("1.1.0")));
    assert!(seal(&mut fs, "PDF Viewer", &package_named("pdfview", "1.0.0", "files.read", "title=PDF Viewer\nopens=pdf\n")));
    let ran = std::rc::Rc::new(core::cell::RefCell::new(Vec::new()));
    let mut s = Session::new(fs, RunHost(ran.clone()), "alice");
    s.exec("become alice 1111");
    s.strict_surface = false;
    // What it says it opens, it opens.
    assert_eq!((s.opener("pdf").as_deref(), s.opener("txt")), (Some("pdfview"), None));
    // It is started by its name, its title, its bundle, and by the desktop for a file, whatever the file is called.
    for line in ["run edit letter.txt", "run \"Text Editor\"", "open text editor", "open \"/System/Applications/Text Editor.app\""] { let t = text(&s.exec(line)); assert!(t.contains("started edit as pid 7"), "{line}: {t}"); }
    let odd = "/home/alice/a \"b\" ; c.txt";
    assert_eq!(Provider::start_app(&mut s, "edit", odd), Ok(()));
    let ran = ran.take();
    assert!(ran.iter().all(|r| r.0 == "edit"));
    assert_eq!(ran.into_iter().map(|r| r.1).collect::<Vec<_>>(), [std::vec!["letter.txt".to_string()], std::vec![], std::vec![], std::vec![], std::vec![odd.to_string()]]);
    assert_eq!(Provider::start_app(&mut s, "nothing", "").unwrap_err(), "no such file or folder");
    // Shown and given permissions like any other app, but not to be changed, not even by the admin.
    let row = s.permission_rows().into_iter().find(|r| r.name == "edit").unwrap();
    assert_eq!((row.title.as_str(), row.note.as_str(), row.locked, row.version.as_str()), ("Text Editor", "Part of the system", false, "1.1.0"));
    assert!(text(&s.exec("permit edit files.read")).contains("edit may now use: files.read"));
    assert_eq!(s.app_grants(1000, "edit"), apppkg::Perms::FILES_READ);
    assert!(text(&s.exec("apps")).contains("part of the system"));
    s.exec("become admin 0000");
    s.fs.write_file(&Cred::KERNEL, "/tmp/edit.aap", &editor("9.0.0"), false).unwrap();
    for line in ["install /tmp/edit.aap", "install /tmp/edit.aap --system", "uninstall edit", "pkg rollback edit"] { let t = text(&s.exec(line)); assert!(t.contains("part of the system"), "{line}: {t}"); }
    assert_eq!(s.app_manifest("edit").unwrap().version, (1, 1, 0));
    assert!(s.software_rows().is_empty());
}

fn package_body(name: &str, version: &str, body: &[u8]) -> Vec<u8> {
    let m = std::format!("name={name}\nversion={version}\nabi=1\npermissions=files.read\n");
    aurora_crypto::sign::sign_program(&SEED, name, &apppkg::build(&m, body).unwrap())
}

#[test]
fn package_updates_use_deltas_and_roll_back() {
    let mut s = fresh();
    let body1: Vec<u8> = (0..60_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let mut body2 = body1.clone();
    body2[30_000..30_016].copy_from_slice(b"version 1.1 code");
    let v1 = package_body("viewer", "1.0.0", &body1);
    let v2 = package_body("viewer", "1.1.0", &body2);
    put(&mut s, "/System/Library/Packages/viewer.aap", &v1);
    s.exec("become admin 0000");
    assert!(text(&s.exec("pkg install viewer --system")).contains("installed viewer 1.0.0"));
    assert!(text(&s.exec("pkg update")).contains("everything is up to date"));
    assert!(text(&s.exec("pkg rollback viewer")).contains("no earlier version of viewer is kept"));
    // Only a delta to 1.1.0 is published: a few hundred bytes instead of the whole package.
    let d = apppkg::delta::make("viewer", (1, 0, 0), (1, 1, 0), &v1, &v2).unwrap();
    assert!(d.len() < v2.len() / 20, "delta of {} bytes", d.len());
    put(&mut s, "/Library/Packages/viewer-1.0.0-1.1.0.aad", &d);
    s.exec("become alice 1111");
    assert!(text(&s.exec("pkg update")).contains("viewer 1.0.0 can be updated to 1.1.0 by the admin"));
    s.exec("become admin 0000");
    let t = text(&s.exec("pkg update"));
    assert!(t.contains("updated viewer 1.0.0 -> 1.1.0 from a delta"), "{t}");
    assert_eq!(s.app_manifest("viewer").unwrap().version, (1, 1, 0));
    assert_eq!(s.fs.read_file(&Cred::KERNEL, "/Applications/viewer.app/Contents/package").unwrap(), v2);
    assert!(text(&s.exec("pkg update viewer")).contains("up to date"));
    // Software shows the kept version, and its Roll back button does what `pkg rollback` does.
    let kept = |s: &mut Session<_, _>| s.software_rows().into_iter().find(|r| r.name == "viewer").map(|r| r.previous).unwrap();
    assert_eq!(kept(&mut s), "1.0.0");
    let t = aurora_gfx::provider::Provider::pkg_rollback(&mut s, "viewer").unwrap();
    assert!(t.contains("viewer rolled back from 1.1.0 to 1.0.0"), "{t}");
    assert_eq!(s.app_manifest("viewer").unwrap().version, (1, 0, 0));
    assert_eq!(kept(&mut s), "1.1.0");
    assert!(text(&s.exec("pkg history")).contains("rollback  viewer 1.0.0  ok"));
    // Rollback from the shell goes forward again, and back once more.
    assert!(text(&s.exec("pkg rollback viewer")).contains("from 1.0.0 to 1.1.0"));
    let t = text(&s.exec("pkg rollback viewer"));
    assert!(t.contains("viewer rolled back from 1.1.0 to 1.0.0"), "{t}");
    assert_eq!(s.app_manifest("viewer").unwrap().version, (1, 0, 0));
    assert!(text(&s.exec("pkg rollback viewer")).contains("from 1.0.0 to 1.1.0"));
    // A delta that makes an unsigned package is refused and the full package is used instead.
    let mut forged = apppkg::build("name=viewer\nversion=1.2.0\nabi=1\npermissions=files.read,network\n", &body2).unwrap();
    forged.extend_from_slice(b"unsigned");
    let bad = apppkg::delta::make("viewer", (1, 1, 0), (1, 2, 0), &v2, &forged).unwrap();
    put(&mut s, "/Library/Packages/viewer-1.1.0-1.2.0.aad", &bad);
    let v3 = package_body("viewer", "1.2.0", &body2);
    put(&mut s, "/Library/Packages/viewer.aap", &v3);
    let t = text(&s.exec("pkg update"));
    assert!(t.contains("delta refused (package is not signed by the AuroraOS build key or a certified developer); from the full package"), "{t}");
    assert_eq!(s.app_manifest("viewer").unwrap().version, (1, 2, 0));
    // A delta made from bytes other than the installed package is refused too (and nothing newer is left).
    let other = apppkg::delta::make("viewer", (1, 2, 0), (1, 3, 0), &v1, &package_body("viewer", "1.3.0", &body1)).unwrap();
    put(&mut s, "/Library/Packages/viewer-1.2.0-1.3.0.aad", &other);
    let t = text(&s.exec("pkg update"));
    assert!(t.contains("viewer not updated: delta refused (the delta is for another version of this package); no full package of 1.3.0"), "{t}");
    assert_eq!(s.app_manifest("viewer").unwrap().version, (1, 2, 0));
}

#[test]
fn package_manager_resolves_dependencies_and_policy_overrides_users() {
    let mut s = fresh();
    for (n, req) in [("viewer", "requires=codec-lib,fmt-tool\ntitle=Viewer\nsummary=Shows pictures\n"), ("codec-lib", ""), ("fmt-tool", "kind=tool\n")] {
        let bytes = package_named(n, "1.0.0", "files.read,network", req);
        put(&mut s, &std::format!("/System/Library/Packages/{n}.aap"), &bytes);
    }
    s.exec("become alice 1111");
    let t = text(&s.exec("pkg list"));
    assert!(t.contains("viewer") && t.contains("not installed"), "{t}");
    assert!(text(&s.exec("pkg search pictures")).contains("viewer"));
    let t = text(&s.exec("pkg install viewer"));
    assert!(t.contains("only the admin can install command-line tools"), "a tool needs the admin: {t}");
    assert!(t.contains("took out again: codec-lib"), "{t}");
    assert!(s.app_manifest("codec-lib").is_none(), "a failed install takes out the dependencies it added");
    assert!(text(&s.exec("pkg history")).contains("install  fmt-tool 1.0.0  failed: only the admin"));
    s.exec("become admin 0000");
    let t = text(&s.exec("pkg install viewer --system"));
    assert!(t.contains("installed fmt-tool 1.0.0, viewer 1.0.0") || t.contains("fmt-tool"), "{t}");
    assert!(s.fs.stat(&Cred::KERNEL, "/opt/aura/fmt-tool.app/Contents/package").is_ok());
    assert!(text(&s.exec("pkg remove codec-lib")).contains("needed by viewer"));
    assert!(text(&s.exec("pkg info viewer")).contains("codec-lib, fmt-tool"));
    // System policy: a block beats what a user allows, an allow reaches users who never asked.
    s.exec("become alice 1111");
    assert!(text(&s.exec("policy viewer block network")).contains("only the admin"));
    s.exec("permit viewer network");
    s.exec("become admin 0000");
    assert!(text(&s.exec("policy viewer block network")).contains("blocked for everyone: network"));
    assert_eq!(s.app_access(1000, "viewer", 65), (apppkg::Perms::NONE, apppkg::Perms::NETWORK));
    s.exec("policy viewer allow files.read");
    assert_eq!(s.app_access(1000, "viewer", 65).0, apppkg::Perms::FILES_READ);
    s.exec("policy viewer ask all");
    assert_eq!(s.app_access(1000, "viewer", 65), (apppkg::Perms::NETWORK, apppkg::Perms::NONE));
    assert!(text(&s.exec("pkg remove viewer")).contains("removed viewer"));
    assert!(text(&s.exec("pkg remove codec-lib")).contains("removed codec-lib"));
}

#[test]
fn terminal_is_text_only_and_the_desktop_owns_graphical_calls() {
    let mut s = session("alice");
    s.strict_surface = true;
    for line in ["open terminal", "xdg-open /public", "theme dark", "away", "xlock", "shut Notes"] {
        let r = s.exec(line);
        assert!(r.effects.is_empty(), "{line}: {:?}", r.effects);
        assert!(text(&r).contains("desktop action"), "{line}: {}", text(&r));
    }
    assert!(text(&s.exec("open terminal")).contains("shelf, Find or Files"));
    assert!(text(&s.exec("theme dark")).contains("Settings"));
    // Text commands, including the window listing, keep working.
    assert!(!sh(&mut s, "look").contains("desktop action"));
    assert!(!text(&s.exec("wins")).contains("desktop action"));
    s.strict_surface = false;
    assert!(s.exec("theme dark").effects.contains(&Effect::Look("mode".into(), "dark".into())));
}

#[test]
fn the_look_is_kept_per_person() {
    let mut s = session("alice");
    let look = |k: &str, v: &str| Effect::Look(k.into(), v.into());
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    assert_eq!(s.exec("theme accent Teal").effects, [look("accent", "teal")]);
    assert_eq!(s.exec("theme wallpaper Dusk").effects, [look("wallpaper", "dusk")]);
    assert!(text(&s.exec("theme accent mud")).contains("teal") && text(&s.exec("theme accent")).contains("auto"));
    assert!(text(&s.exec("theme wallpaper")).contains("dusk") && text(&s.exec("theme wallpaper nothing")).contains("only PNG"));
    // A picture of one's own: only what is one, can be read and is not confidential. A name may have blanks.
    for f in ["sea and sky.PNG", "plan.png", "text.txt"] { let t = text(&s.exec(&std::format!("put \"~/{f}\" x"))); assert!(!t.contains("put: "), "{t}"); }
    assert!(text(&s.exec("theme wallpaper ~/text.txt")).contains("only PNG"));
    assert!(text(&s.exec("theme wallpaper ~/gone.png")).contains("no such"));
    assert!(text(&s.exec("theme wallpaper /home/bob/plan.png")).contains("theme: "));
    s.fs.xattr_set(&Cred::KERNEL, "/home/alice/plan.png", mac::LABEL, Some(b"confidential")).unwrap();
    let r = s.exec("theme wallpaper ~/plan.png");
    assert!(r.effects.is_empty() && text(&r).contains("confidential"), "{}", text(&r));
    assert_eq!(s.exec("theme wallpaper \"~/sea and sky.PNG\"").effects, [look("picture", "/home/alice/sea and sky.PNG"), look("wallpaper", "own")]);
    assert_eq!(s.exec("theme light").effects, [look("mode", "light")]);
    let kept = text(&s.exec("read /home/alice/.aura-prefs"));
    for l in ["accent teal", "wallpaper own", "picture /home/alice/sea and sky.PNG", "mode light"] { assert!(kept.contains(l), "{l}: {kept}"); }
    assert!(!kept.contains("dusk"));
    // What the desktop asks to keep is judged the same.
    use aurora_gfx::provider::Provider;
    assert!(s.keep("wallpaper", "bloom").is_ok() && s.keep("mode", "dark").is_ok());
    for (k, v) in [("picture", "/home/alice/plan.png"), ("picture", "/home/alice/a\nmode light.png"), ("mode", "blue"), ("reader", "on"), ("accent", "")] { assert!(s.keep(k, v).is_err(), "{k} {v}"); }
    let kept = text(&s.exec("read /home/alice/.aura-prefs"));
    assert!(kept.contains("wallpaper bloom") && kept.contains("mode dark") && kept.contains("sea and sky") && !kept.contains("plan.png"), "{kept}");
}

#[test]
fn keys_of_ones_own_are_kept_per_person() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let look = |v: &str| [Effect::Look("keys".into(), v.into())];
    let t = text(&s.exec("keys"));
    assert!(t.contains("lock               Super+L") && t.contains("dark") && !t.contains("your own"), "{t}");
    assert_eq!(s.exec("keys files super+e").effects, look("Super+E files"));
    // What does something else already, and what types, is not taken.
    for (line, why) in [("keys notes Super+E", "for files already"), ("keys notes Super+2", "always for the same"), ("keys notes E", "not a shortcut"), ("keys nothing Super+T", "no nothing"),
        ("keys ~/gone.txt Super+T", "no such"), ("keys files", "usage"), ("keys a b c", "usage")] {
        let r = s.exec(line);
        assert!(text(&r).contains(why) && r.effects.is_empty(), "{line}: {}", text(&r));
    }
    // An app or a file, by its path: with blanks too.
    assert!(!text(&s.exec("put \"~/my notes.txt\" x")).contains("put: "));
    assert_eq!(s.exec("keys \"~/my notes.txt\" Alt+N").effects, look("Super+E files;Alt+N /home/alice/my notes.txt"));
    assert_eq!(s.exec("keys lock Super+Shift+Q").effects, look("Super+E files;Alt+N /home/alice/my notes.txt;Super+Shift+Q lock"));
    assert!(text(&s.exec("keys")).contains("Super+Shift+Q  (your own)"));
    assert_eq!(s.exec("keys files Super+L").effects, look("Alt+N /home/alice/my notes.txt;Super+Shift+Q lock;Super+L files"));
    assert!(text(&s.exec("read /home/alice/.aura-prefs")).contains("keys Alt+N /home/alice/my notes.txt;Super+Shift+Q lock;Super+L files"));
    assert_eq!(s.exec("keys files default").effects, look("Alt+N /home/alice/my notes.txt;Super+Shift+Q lock"));
    assert_eq!(s.exec("keys default").effects, look(""));
    // The desktop keeps them by the same way, and only what is a list of keys.
    use aurora_gfx::provider::Provider;
    assert!(s.keep("keys", "Super+T terminal").is_ok() && s.keep("keys", "Super+T").is_err() && s.keep("keys", "Super+T terminal\nmode dark").is_err());
    assert!(text(&s.exec("keys")).contains("Super+T  (your own)"));
}

#[test]
fn syscalls_lists_the_kernel_table() {
    let mut s = session("alice");
    let t = sh(&mut s, "syscalls");
    assert!(t.contains("0x72  mem_grow") && t.contains("0x74  msg_send") && t.contains("0x80  dev"), "{}", t);
    let m = sh(&mut s, "syscalls memory");
    assert!(m.contains("mem_info") && !m.contains("msg_send"));
    assert!(sh(&mut s, "syscalls bogus").contains("classes"));
}

#[test]
fn allow_tag_and_quota_through_the_shell() {
    let mut s = session("alice");
    s.exec("unlock 1111");
    s.exec("nest ~/Shared");
    s.exec("put ~/Shared/plan.txt the plan");
    let t = text(&s.exec("allow ~/Shared bob write"));
    assert!(t.contains("bob may now read and change"), "{}", t);
    assert!(text(&s.exec("allow ~/Shared/plan.txt bob")).contains("bob may now read"));
    assert!(text(&s.exec("allow ~/Shared nobody")).contains("no account named nobody"));
    let t = sh(&mut s, "info ~/Shared");
    assert!(t.contains("allowed   bob (read and change)"), "{}", t);
    assert!(text(&s.exec("tag ~/Shared/plan.txt user.status draft two")).contains("user.status set"));
    assert_eq!(text(&s.exec("xattr ~/Shared/plan.txt user.status")), "draft two");
    assert!(text(&s.exec("tag ~/Shared/plan.txt")).contains("user.status"));
    assert!(text(&s.exec("tag ~/Shared/plan.txt system.x 1")).contains("set by the admin"));
    assert!(text(&s.exec("quota alice 10")).contains("only the admin"));
    let me = text(&s.exec("quota"));
    assert!(me.contains("no limit"), "{}", me);
    // Bob walks into the folder, reads the shared file and adds his own.
    let uid = s.accounts.iter().find(|a| a.name == "bob").unwrap().uid;
    let bob = Cred::user(uid);
    assert_eq!(s.fs.read_file(&bob, "/home/alice/Shared/plan.txt").unwrap(), b"the plan\n");
    assert!(s.fs.write_file(&bob, "/home/alice/Shared/plan.txt", b"x", false).is_err(), "read only on the file");
    // Bob's own new file is sealed with his key; stand one in for his session.
    assert_eq!(s.fs.write_file(&bob, "/home/alice/Shared/from-bob.txt", b"hello", false), Err(FsError::Locked));
    s.fs.unlock(uid, [9u8; 32]);
    s.fs.write_file(&bob, "/home/alice/Shared/from-bob.txt", b"hello", false).unwrap();
    assert!(s.fs.read_file(&bob, "/home/alice/notes.md").is_err(), "the rest of the home stays private");
    // An encrypted file needs its owner's key: shared reads stop while it is locked.
    s.fs.lock(s.me.uid);
    assert_eq!(s.fs.read_file(&bob, "/home/alice/Shared/plan.txt"), Err(FsError::Locked));
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    assert!(text(&s.exec("allow ~/Shared bob none")).contains("no longer has extra access"));
    assert!(s.fs.list(&bob, "/home/alice/Shared").is_err(), "the folder is closed again");
    assert!(s.fs.read_file(&bob, "/home/alice/Shared/plan.txt").is_ok(), "the file keeps its own grant");
    assert_eq!(s.fs.read_file(&bob, "/home/alice/Shared/nothing-here"), Err(FsError::Denied), "no name probing");
    s.exec("allow ~/Shared/plan.txt bob none");
    assert_eq!(s.fs.read_file(&bob, "/home/alice/Shared/plan.txt"), Err(FsError::Denied));
    // The admin limits bob; the limit holds and shows in the list.
    s.exec("become admin 0000");
    let t = text(&s.exec("quota bob 2"));
    assert!(t.contains("of 8.0 KiB used") || t.contains("of 2 blocks"), "{}", t);
    assert!(s.fs.write_file(&bob, "/home/bob/big.bin", &[0u8; 3 * 4096], false).is_err());
    assert!(text(&s.exec("quota")).contains("bob"));
    assert!(text(&s.exec("edquota bob off")).contains("no limit"));
    assert!(text(&s.exec("quota")).contains("no quotas set"));
}

#[test]
fn vault_rotate_shred_and_scrub() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    s.exec("put ~/diary.txt dear diary");
    let old = s.fs.key_of(s.me.uid).unwrap();
    assert!(text(&s.exec("vault rotate 9999")).contains("wrong PIN"));
    let t = text(&s.exec("vault rotate 1111"));
    assert!(t.contains("re-encrypted") && t.contains("escrow to the admin renewed"), "{}", t);
    let new = s.fs.key_of(s.me.uid).unwrap();
    assert_ne!(old, new);
    assert_eq!(text(&s.exec("read ~/diary.txt")), "dear diary");
    // The saved vault opens with the PIN and gives the new key, after a fresh mount.
    let mut s = Session::new(AuraFs::mount(s.fs.root.into_device(), 2).unwrap(), MockHost, "alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    assert_eq!(s.fs.key_of(s.me.uid), Some(new));
    assert_eq!(text(&s.exec("read ~/diary.txt")), "dear diary");
    // The admin reads it through the renewed escrow.
    assert!(text(&s.exec("become admin 0000")).contains("signed in as admin"));
    assert_eq!(text(&s.exec("read /home/alice/diary.txt")), "dear diary");
    s.exec("put /public/old.txt AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    let t = text(&s.exec("shred /public/old.txt"));
    assert!(t.contains("1 block(s) overwritten"), "{}", t);
    assert!(text(&s.exec("read /public/old.txt")).contains("no such"));
    assert!(text(&s.exec("disk scrub")).contains("free block(s) and the journal overwritten"));
    assert!(!s.fs.root.device().data.windows(40).any(|w| w == [b'A'; 40]));
    assert!(text(&s.exec("become alice 1111")).contains("signed in as alice"));
    assert!(text(&s.exec("disk scrub")).contains("only the admin"));
    assert!(text(&s.exec("disk upgrade")).contains("has the newest format"));
}

/// Power fails at the write that uses the budget up. What was written stays, for whoever has the disk as well.
#[derive(Clone)]
struct CutDisk { disk: std::rc::Rc<std::cell::RefCell<RamDisk>>, budget: usize }
impl CutDisk {
    fn new(b: Vec<u8>, budget: usize) -> CutDisk { CutDisk { disk: std::rc::Rc::new(std::cell::RefCell::new(RamDisk::from_bytes(b))), budget } }
    fn bytes(&self) -> Vec<u8> { self.disk.borrow().clone().into_bytes() }
}
impl aurafs::BlockDevice for CutDisk {
    fn block_count(&self) -> u64 { self.disk.borrow().block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), FsError> { self.disk.borrow_mut().read_block(n, b) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), FsError> {
        if self.budget == 0 { return Err(FsError::Io); }
        self.budget -= 1;
        self.disk.borrow_mut().write_block(n, b)
    }
}

/// Wherever the power goes while the file key is changed: every file opens afterwards, for the person and for the
/// administrator, and the next sign-in completes the change.
#[test]
fn a_new_file_key_survives_a_power_cut_at_every_write() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let me = s.cred();
    let body = |i: usize| vec_of(i, 3000 * i * i);
    fn vec_of(i: usize, n: usize) -> Vec<u8> { (0..n).map(|k| (k * 7 + i + k / 251) as u8).collect() }
    for i in 0..5 { s.fs.write_file(&me, &format!("/home/alice/{i}"), &body(i), false).unwrap(); }
    let disk = s.fs.root.into_device().into_bytes();
    let open = |disk: Vec<u8>| Session::new(AuraFs::mount(CutDisk::new(disk, usize::MAX), 2).unwrap(), MockHost, "alice");
    let all_there = |s: &mut Session<CutDisk, MockHost>, at: &str| {
        for i in 0..5 { assert!(s.fs.read_file(&Cred::KERNEL, &format!("/home/alice/{i}")).as_deref() == Ok(&body(i)[..]), "{at}: file {i}: {:?}", s.fs.read_file(&Cred::KERNEL, &format!("/home/alice/{i}")).err()); }
    };
    let (mut cut, mut halfway) = (0, 0);
    loop {
        let mut s = open(disk.clone());
        assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
        let old = s.fs.key_of(1000).unwrap();
        s.fs.root.device().budget = cut;
        let done = text(&s.exec("vault rotate 1111")).contains("the old key opens nothing now");
        let at = format!("cut at {cut}");
        let left = s.fs.root.into_device().bytes();
        // The administrator reads all of it, before alice has been there again.
        let mut a = open(left.clone());
        assert!(text(&a.exec("become admin 0000")).contains("signed in as admin"), "{at}");
        all_there(&mut a, &at);
        // Alice signs in, and that completes it; the power may go there as well.
        let again = CutDisk::new(left, cut * 7 % 60);
        if let Ok(fs) = AuraFs::mount(again.clone(), 2) { let _ = Session::new(fs, MockHost, "alice").exec("unlock 1111"); }
        let mut s = open(again.bytes());
        let said = text(&s.exec("unlock 1111"));
        assert!(said.contains("unlocked"), "{at}: {said}");
        all_there(&mut s, &at);
        let now = s.fs.key_of(1000).unwrap();
        assert!(now.before.is_none() && (!done || now != old), "{at}: {said}");
        if said.contains("is complete") { halfway += 1; }
        // With the last key alone, from the disk.
        let mut fs = AuraFs::mount(s.fs.root.into_device(), 9).unwrap();
        fs.unlock(1000, now);
        for i in 0..5 { assert!(fs.read_file(&Cred::KERNEL, &format!("/home/alice/{i}")).as_deref() == Ok(&body(i)[..]), "{at}: file {i} with the last key"); }
        assert!(fs.check().unwrap().errors.is_empty(), "{at}");
        if done { break; }
        cut += 1;
    }
    assert!(cut > 30 && halfway > 10, "{cut} cuts, {halfway} halfway");
}

#[test]
fn a_new_file_key_when_files_cannot_follow() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let me = s.cred();
    let old = s.fs.key_of(1000).unwrap();
    let big: Vec<u8> = (0..6 << 20).map(|k| (k * 7 + k / 251) as u8).collect();
    s.fs.write_file(&me, "/home/alice/big", &big, false).unwrap();
    s.fs.write_file(&me, "/home/alice/small", b"small", false).unwrap();
    // No room for a second version of the longest: nothing begins.
    let free = s.fs.usage().free_blocks as usize;
    s.fs.write_file(&me, "/public/fill", &std::vec![1; (free - 1000) * 4096], false).unwrap();
    let t = text(&s.exec("vault rotate 1111"));
    assert!(t.contains("nothing changed") && s.fs.key_of(1000) == Some(old), "{t}");
    // The room is taken after it began (as by somebody else, after a power cut): the file keeps the key from before.
    s.fs.remove(&me, "/public/fill").unwrap();
    let new = [77; 32];
    s.fs.rekey_begin(1000, new).unwrap();
    let kek = users::check(&s.accounts[1], "1111").unwrap().kek.unwrap();
    assert_eq!(s.accounts[1].uid, 1000);
    s.keep_keys_of(1, &kek, &aurafs::Keys { now: new, before: Some(old.now) }).unwrap();
    s.fs.write_file(&me, "/public/fill", &std::vec![1; (free - 1000) * 4096], false).unwrap();
    let mut s = Session::new(AuraFs::mount(s.fs.root.into_device(), 2).unwrap(), MockHost, "alice");
    let t = text(&s.exec("unlock 1111"));
    assert!(t.contains("1 file(s) still have the file key from before"), "{t}");
    assert_eq!((s.fs.read_file(&me, "/home/alice/small").unwrap(), s.fs.read_file(&me, "/home/alice/big").unwrap() == big), (b"small".to_vec(), true));
    let t = text(&s.exec("vault rotate 1111"));
    assert!(t.contains("not complete"), "{t}");
    // A new PIN keeps both; so does another person's visit. What is added to a file with the old key moves it to the new one.
    assert!(text(&s.exec("repin 1111 4321")).contains("PIN changed"));
    assert!(text(&s.exec("become bob 2222")).contains("signed in as bob"));
    s.fs.remove(&Cred::KERNEL, "/public/fill").unwrap();
    assert!(text(&s.exec("become admin 0000")).contains("signed in as admin"));
    assert!(s.fs.read_file(&Cred::KERNEL, "/home/alice/big").unwrap() == big);
    let t = text(&s.exec("become alice 4321"));
    assert!(t.contains("is complete: 1 more file(s)"), "{t}");
    assert_eq!(s.fs.key_of(1000), Some(new.into()));
    assert!(s.fs.read_file(&me, "/home/alice/big").unwrap() == big && s.fs.check().unwrap().errors.is_empty());
}

pub struct ClockHost(pub std::cell::Cell<u64>);
impl Host for ClockHost {
    fn uptime_ms(&self) -> u64 { 61_000 }
    fn epoch(&self) -> u64 { self.0.get() }
    fn clock_text(&self) -> String { "Monday 14 December 2026, 10:00".into() }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 1 << 20, heap_total: 64 << 20, phys: 900 << 20 } }
    fn sys(&self) -> Vec<(String, String)> { std::vec![("kernel".into(), "test".into())] }
    fn boot_log(&self) -> Vec<String> { std::vec!["[ ok ] boot".into()] }
}

#[test]
fn the_clock_is_set_by_an_administrator() {
    pub struct Settable(Vec<(u64, String)>);
    impl Host for Settable {
        fn uptime_ms(&self) -> u64 { 0 }
        fn zone(&self) -> aurora_gfx::intl::zones::Zone { aurora_gfx::intl::zones::find("Europe/Berlin").unwrap() }
        fn clock_text(&self) -> String { "noon".into() }
        fn mem(&self) -> MemInfo { MemInfo { heap_used: 0, heap_total: 0, phys: 0 } }
        fn sys(&self) -> Vec<(String, String)> { Vec::new() }
        fn boot_log(&self) -> Vec<String> { Vec::new() }
        fn clock_set(&mut self, unix: u64, who: &str) -> Result<(), String> { self.0.push((unix, who.into())); Ok(()) }
    }
    let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let mut s = Session::new(fs, Settable(Vec::new()), "admin");
    assert!(text(&s.exec("clock")).contains("noon"));
    assert!(text(&s.exec("clock set 2026-12-25 18:20")).contains("clock: set to 2026-12-25 18:20"));
    assert!(text(&s.exec("timedatectl set 2026-07-01 9:05:07")).contains("set to"));
    assert_eq!(s.host.0, [(1_798_219_200, "admin".into()), (1_782_889_507, "admin".into())]);
    for bad in ["2026-02-29 12:00", "2026-12-25 24:00", "2026-12-25 12", "2026-12 12:00", "26-12-25-1 12:00", "2026-12-25 12:00:00:0", "2026-+2-25 12:00", "x y", "2026-12-25 :"] {
        assert!(text(&s.exec(&format!("clock set {bad}"))).contains("is no date and time"), "{bad}");
    }
    assert!(text(&s.exec("clock set 2026-12-25")).contains("usage: clock"));
    // Settings does the same.
    let before = s.host.0.len();
    assert_eq!(Provider::config_set(&mut s, "clock", "2026-12-25 18:20").as_deref(), Ok("set to 2026-12-25 18:20"));
    assert_eq!((s.host.0.len(), &s.host.0[before]), (before + 1, &s.host.0[0]));
    for bad in ["2026-12-25", "2026-02-30 10:00", ""] { assert!(Provider::config_set(&mut s, "clock", bad).is_err_and(|e| e.contains("no date and time")), "{bad}"); }
    assert!(text(&s.exec("clock sync")).contains("cannot be set"));
    assert!(text(&s.exec("become alice 1111")).contains("signed in as alice"));
    for not in ["clock set 2026-12-25 18:20", "clock sync"] { assert!(text(&s.exec(not)).contains("needs an admin"), "{not}"); }
    assert!(Provider::config_set(&mut s, "clock", "2026-12-25 18:20").is_err_and(|e| e.contains("needs an admin")));
    assert_eq!(s.host.0.len(), before + 1);
}

#[test]
fn time_zones_are_found_by_a_part_of_their_name() {
    let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let mut s = Session::new(fs, ClockHost(std::cell::Cell::new(1_800_000_000)), "admin");
    // 2027-01-15; the time of the change is shown by the clock after it.
    let t = text(&s.exec("config zones berlin"));
    assert!(t.contains("1 time zone;") && t.contains("Europe/Berlin") && t.contains("UTC+1, UTC+2 from 2027-03-28 03:00"), "{}", t);
    assert!(text(&s.exec("config zones \"new york\"")).contains("America/New_York"));
    let t = text(&s.exec("config zones kolkata"));
    assert!(t.contains("UTC+5:30") && !t.contains("from"), "{}", t);
    assert!(text(&s.exec("config zones atlantis")).contains("no time zone with atlantis"));
    assert!(text(&s.exec("config zones")).lines().count() > 300);
    // Settings > Region asks for the same as `config set`, and only an administrator gets it.
    use aurora_gfx::provider::Provider;
    let admin = s.config_set("timezone", "Europe/Berlin").unwrap_err();
    assert!(!admin.contains("needs an admin"), "{admin}");
    s.exec("become alice 1111");
    assert!(s.config_set("timezone", "Europe/Berlin").unwrap_err().contains("needs an admin"));
    assert!(text(&s.exec("config set hostname mine")).contains("needs an admin"));
}

#[test]
fn backups_run_list_restore_and_verify_from_the_shell() {
    use vfs::{fat::Fat, Access, MemDisk};
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let mut s = Session::new(fs, ClockHost(std::cell::Cell::new(1_800_000_000)), "admin");
    s.strict_surface = false;
    let stick = Fat::mount(MemDisk(vfs::fat::floppy_image("VAULT", 0xBACC_0001)), false).unwrap();
    let name = s.fs.mount(std::boxed::Box::new(stick), "usb0", false, Access::Admin);
    s.mounts_changed();
    assert!(text(&s.exec("backup")).contains("backups are off"));
    s.exec("put /public/notes.txt first draft");
    assert!(text(&s.exec(&std::format!("backup to {} short", name))).contains("at least 8"));
    let t = text(&s.exec(&std::format!("backup to {} correct-horse-battery", name)));
    assert!(t.contains("new backups") && t.contains("files ("), "{}", t);
    assert!(s.fs.root.stat(&Cred::KERNEL, backup::CONFIG).is_ok());
    // Nothing is due yet; an hour later the tick runs one on its own.
    assert!(s.backup_tick().is_none());
    s.exec("put /public/notes.txt second draft");
    s.host.0.set(1_800_000_000 + 3601);
    let l = s.backup_tick().expect("an hourly backup is due");
    assert!(l.contains("1 new") || l.contains("new,"), "{}", l);
    let t = text(&s.exec("backup list"));
    assert!(t.contains("   1 ") && t.contains("   2 "), "{}", t);
    { let t = text(&s.exec("backup show 1 /public")); assert!(t.contains("notes.txt"), "{}", t); }
    let t = text(&s.exec("backup restore /public/notes.txt 1 to /public/old.txt"));
    assert!(t.contains("1 file(s) from snapshot 1"), "{}", t);
    assert_eq!(text(&s.exec("read /public/old.txt")), "first draft");
    assert!(text(&s.exec("backup restore /public/notes.txt 1 to /public/old.txt")).contains("already exists"));
    // A label holds for what comes back too.
    s.exec("clearance admin secret"); s.exec("label /public/notes.txt confidential"); s.exec("nest /public/vault"); s.exec("label /public/vault secret");
    let t = text(&s.exec("backup restore /public/notes.txt 1 to /public/again.txt"));
    assert!(t.contains("1 file(s) from snapshot 1") && s.label_of("/public/again.txt") == 2, "{}", t);
    assert!(text(&s.exec("backup restore /public/notes.txt 1 to /public/vault/notes.txt")).contains("1 file(s) from snapshot 1"));
    assert!(text(&s.exec("backup verify")).contains("every snapshot and object opens"));
    let st = text(&s.exec("backup"));
    assert!(st.contains("every     60 minutes") && st.contains("key       open"), "{}", st);
    // The config survives a restart, with the key closed until the admin signs in.
    let r = Session::new_locked(AuraFs::mount(s.fs.into_device(), 9).unwrap(), MockHost);
    assert!(r.backup.configured() && !r.backup.unlocked() && r.backup.every == 60);
    let mut a = Session::new(AuraFs::mount(r.fs.into_device(), 9).unwrap(), MockHost, "admin");
    a.strict_surface = false;
    assert!(text(&a.exec("backup off")).contains("backups off"));
    assert!(a.fs.root.stat(&Cred::KERNEL, backup::CONFIG).is_err());
}

#[test]
fn a_quick_look_shows_how_a_text_begins_to_those_who_may_read_it() {
    use aurora_gfx::provider::Glance;
    let mut s = session("alice");
    s.exec("become alice 1111");
    let me = s.cred();
    let look = |s: &mut Session<RamDisk, MockHost>, name: &str, data: &[u8]| {
        let p = format!("/home/alice/{name}");
        s.fs.write_file(&me, &p, data, false).unwrap();
        s.glance(&p, 700, 400)
    };
    assert_eq!(look(&mut s, "a.txt", "Grüße,\nAda".as_bytes()), Ok(Glance::Text("Grüße,\nAda".into())));
    assert_eq!(look(&mut s, "empty", b""), Ok(Glance::Text(String::new())));
    // What is no text is not shown as one; old letters in a text are.
    assert_eq!(look(&mut s, "x.bin", &[1, 2, 0, 4]), Ok(Glance::Nothing));
    assert_eq!(look(&mut s, "y.bin", &[0xFF; 100]), Ok(Glance::Nothing));
    assert!(matches!(look(&mut s, "old.txt", b"gr\xFC\xDFe und viele andere Worte"), Ok(Glance::Text(t)) if t.ends_with("andere Worte")));
    // Of a long one it is the beginning, up to a whole letter, whether it is read in parts or not.
    for n in [look::GLANCE_MOST + 1, 300_000, 3_000_000] {
        let long = format!("a{}", "ü".repeat(n / 2));
        let Ok(Glance::Text(t)) = look(&mut s, "long.txt", long.as_bytes()) else { panic!("{n}") };
        assert!(t.len() < look::GLANCE_MOST + 4 && t.len() > look::GLANCE_MOST - 4 && t.ends_with("ü\u{2026}") && long.starts_with(t.trim_end_matches('\u{2026}')), "{n}: {}", t.len());
    }
    // A picture is for whoever draws the desktop to read, if the person may see it.
    assert_eq!(look(&mut s, "p.PNG", b"no matter what"), Ok(Glance::Picture));
    assert_eq!(s.glance("", 0, 0), Ok(Glance::Nothing));
    for name in ["nothing.png", "nothing.txt"] { assert!(s.glance(&format!("/home/alice/{name}"), 700, 400).is_err()); }
    assert!(s.glance("/home/alice", 700, 400).is_err());
    // The same for a small one beside others in a folder, but that is only for pictures.
    assert_eq!(["/home/alice/p.PNG", "/home/alice/a.txt", "/home/alice/nothing.png", "/home/alice", ""].map(|p| s.preview(p, 100, 78).is_ok()), [true, false, false, false, true]);
    s.exec("become admin 0000");
    s.exec("nest /public/vault");
    for f in ["x.txt", "x.png"] { s.exec(&format!("put /public/vault/{f} launch codes")); }
    s.exec("label /public/vault confidential");
    // What is not for everybody shows when a person who may see it asks for it, not by itself.
    assert_eq!(s.glance("/public/vault/x.png", 700, 400), Ok(Glance::Picture));
    assert!(s.preview("/public/vault/x.png", 100, 78).is_err_and(|e| e.contains("marked confidential")));
    s.exec("become alice 1111");
    assert!(s.preview("/public/vault/x.png", 100, 78).is_err());
    for f in ["x.txt", "x.png"] { assert_eq!(s.glance(&format!("/public/vault/{f}"), 700, 400), Err("above your clearance".into())); }
    s.exec("become bob 2222");
    for f in ["a.txt", "p.PNG"] { assert!(s.glance(&format!("/home/alice/{f}"), 700, 400).is_err(), "of another person"); }
    assert!(s.preview("/home/alice/p.PNG", 100, 78).is_err(), "of another person");
}

#[test]
fn labels_keep_files_from_accounts_without_clearance() {
    let mut s = session("admin");
    s.exec("nest /public/vault");
    s.exec("put /public/vault/x.txt launch codes");
    s.exec("put /public/plans.txt plans");
    assert!(text(&s.exec("label /public/vault confidential")).contains("labelled confidential"));
    assert!(text(&s.exec("label /public/vault/x.txt")).contains("confidential (from a folder above)"));
    assert!(text(&s.exec("label /public/vault loud")).contains("a level is"));
    // The kernel's HTTP server reads labels straight from the volume.
    assert_eq!(mac::label_on(&mut s.fs.root, "/public/vault/x.txt"), 2);
    assert_eq!(mac::label_on(&mut s.fs.root, "/public/plans.txt"), 0);
    assert!(text(&s.exec("become alice 1111")).contains("alice"));
    let t = text(&s.exec("read /public/vault/x.txt"));
    assert!(t.contains("is confidential; your clearance is public") && !t.contains("launch"), "{}", t);
    assert!(sh(&mut s, "look /public/vault").contains("your clearance is public"));
    assert!(!text(&s.exec("seek x.txt")).contains("/public/vault"));
    assert!(text(&s.exec("put /public/vault/new.txt x")).contains("your clearance"));
    assert!(text(&s.exec("label /public/vault public")).contains("only the admin"));
    assert!(text(&s.exec("clearance alice secret")).contains("only the admin"));
    assert!(text(&s.exec("tag /public/vault system.label -")).contains("your clearance"));
    s.exec("put /public/note.txt x");
    s.fs.xattr_set(&Cred::KERNEL, "/public/note.txt", mac::LABEL, Some(b"public")).unwrap();
    assert!(text(&s.exec("tag /public/note.txt system.label -")).contains("system. tags are set by the admin"));
    s.exec("become admin 0000");
    assert!(text(&s.exec("clearance alice confidential")).contains("alice cleared for confidential"));
    s.exec("become alice 1111");
    assert_eq!(text(&s.exec("read /public/vault/x.txt")), "launch codes");
    let t = text(&s.exec("dup /public/vault/x.txt /public/copy.txt"));
    assert!(t.contains("may not be copied or moved to") && s.fs.stat(&Cred::KERNEL, "/public/copy.txt").is_err(), "{}", t);
    assert!(text(&s.exec("move /public/vault/x.txt /public/x.txt")).contains("may not be copied or moved"));
    // A label on the file itself: its archive would lie beside it without one, and what is in a labelled archive too.
    s.exec("put /public/own.txt codes"); s.exec("pack /public/own.txt"); s.exec("move /public/own.txt.gz /public/arc.gz");
    s.exec("become admin 0000"); s.exec("label /public/own.txt confidential"); s.exec("label /public/arc.gz confidential"); s.exec("become alice 1111");
    for (l, made) in [("pack /public/own.txt", "/public/own.txt.gz"), ("unpack /public/arc.gz", "/public/arc")] {
        assert!(text(&s.exec(l)).contains("may not be copied or moved to") && s.fs.stat(&Cred::KERNEL, made).is_err(), "{}", l);
    }
    assert!(text(&s.exec("unpack /public/arc.gz /public/vault/arc")).contains("CRC-32 ok"));
    s.exec("dup /public/vault/x.txt /public/vault/y.txt");
    assert!(s.fs.stat(&Cred::KERNEL, "/public/vault/y.txt").is_ok(), "a copy at the same level is fine");
    s.exec("put /public/mine.txt alice's plans");
    let t = text(&s.exec("move /public/mine.txt /public/vault/plans.txt"));
    assert!(s.fs.stat(&Cred::KERNEL, "/public/vault/plans.txt").is_ok(), "raising a file's level is fine: {}", t);
    assert!(text(&s.exec("clearance")).contains("confidential"));
    // Bob still sees nothing of it.
    s.exec("become bob 2222");
    assert!(text(&s.exec("read /public/vault/plans.txt")).contains("your clearance is public"));
    // Clearances survive a restart.
    let dev = s.fs.into_device();
    let r = Session::new(AuraFs::mount(dev, 9).unwrap(), MockHost, "alice");
    assert_eq!(r.clearances.get(&1000), Some(&2));
}

#[test]
fn audit_log_is_chained_and_tampering_shows() {
    let mut s = session("admin");
    s.exec("put /public/a.txt x");
    s.exec("label /public/a.txt secret");
    s.exec("become alice 1111");
    s.exec("read /public/a.txt");
    s.exec("become admin 0000");
    s.exec("clearance alice internal");
    let t = text(&s.exec("audit"));
    for e in ["audit log started", "/public/a.txt labelled secret", "signed in", "read refused: /public/a.txt is secret", "alice cleared for internal"] {
        assert!(t.contains(e), "{} missing from\n{}", e, t);
    }
    assert!(text(&s.exec("audit verify")).contains("intact and in order"));
    s.exec("become alice 1111");
    assert!(text(&s.exec("audit")).contains("only the admin"));
    s.exec("become admin 0000");
    let log = String::from_utf8(s.fs.root.read_file(&Cred::KERNEL, audit::LOG).unwrap()).unwrap();
    let put = |s: &mut Session<RamDisk, MockHost>, t: &str| s.fs.root.write_file(&Cred::KERNEL, audit::LOG, t.as_bytes(), false).unwrap();
    // A changed record.
    put(&mut s, &log.replacen("alice cleared for internal", "alice cleared for public", 1));
    assert!(text(&s.exec("audit verify")).contains("was changed"));
    // A removed record in the middle.
    let lines: Vec<&str> = log.lines().collect();
    let mut cut = lines.clone(); cut.remove(2);
    put(&mut s, &(cut.join("\n") + "\n"));
    assert!(text(&s.exec("audit verify")).contains("removed or added"));
    // The newest records removed.
    put(&mut s, &(lines[..lines.len() - 2].join("\n") + "\n"));
    assert!(text(&s.exec("audit verify")).contains("the newest were removed"));
    put(&mut s, &log);
    // Whoever steals the current key cannot rewrite an older record: its key is gone.
    let keyfile = String::from_utf8(s.fs.root.read_file(&Cred::KERNEL, audit::KEY).unwrap()).unwrap();
    let stolen: [u8; 32] = aurora_crypto::unhex(keyfile.lines().nth(1).unwrap()).unwrap().try_into().unwrap();
    let r0 = audit::parse(lines[0]).unwrap();
    let forged = audit::hmac(&stolen, &[&[0u8; 32], std::format!("0\t{}\t{}\tnothing happened", r0.time, r0.user).as_bytes()]);
    let mut f = lines.clone();
    let fake = std::format!("0\t{}\t{}\tnothing happened\t{}", r0.time, r0.user, aurora_crypto::hex(&forged));
    f[0] = &fake;
    put(&mut s, &(f.join("\n") + "\n"));
    assert!(text(&s.exec("audit verify")).contains("record 0 was changed"));
    put(&mut s, &log);
    // After a restart the writer goes on from where it was, and the chain still checks out.
    let dev = s.fs.into_device();
    let mut r = Session::new(AuraFs::mount(dev, 9).unwrap(), MockHost, "admin");
    r.strict_surface = false;
    r.exec("become admin 0000");
    let t = text(&r.exec("audit verify"));
    assert!(t.contains("intact and in order"), "{}", t);
}

#[test]
fn elevation_checks_the_admin_pin_without_signing_in() {
    let mut s = session("alice");
    s.exec("become alice 1111");
    assert_eq!(s.confirm_admin("0000").map(|(u, n)| (u, n)), Ok((0, String::from("admin"))));
    assert_eq!(s.me.name, "alice", "the session stays alice's");
    assert!(s.confirm_admin("1111").unwrap_err().contains("wrong PIN"), "alice's own PIN is not the admin's");
    for _ in 0..4 { let _ = s.confirm_admin("9999"); }
    let e = s.confirm_admin("0000").unwrap_err();
    assert!(e.contains("try again"), "{}", e);
}

#[test]
fn certified_developer_packages_install_and_stay_with_their_signer() {
    use apppkg::developer::{certify, sign_package, Cert};
    let dev: [u8; 32] = [42; 32];
    let cert = certify(&SEED, &Cert { id: "acme".into(), name: "Acme Software".into(), key: aurora_crypto::sign::public_of(&dev), perms: apppkg::Perms::parse_list("files.read").unwrap(), expires: None });
    let dev_pkg = |v: &str| {
        let m = std::format!("name=acme-notes\nversion={v}\nabi=1\npermissions=files.read\nsandbox=app\n");
        sign_package(&dev, &cert, "acme-notes", &apppkg::build(&m, b"\x7fELFbody").unwrap())
    };
    let mut s = fresh();
    put(&mut s, "/System/Library/Packages/acme-notes.aap", &dev_pkg("1.0.0"));
    s.exec("become alice 1111");
    assert!(text(&s.exec("pkg info acme-notes")).contains("signed by:  Acme Software (developer acme"));
    let t = text(&s.exec("pkg install acme-notes"));
    assert!(t.contains("installed acme-notes 1.0.0"), "{t}");
    // A build-key package of the same name is another signer, and does not replace it.
    let m = "name=acme-notes\nversion=2.0.0\nabi=1\npermissions=files.read\nsandbox=app\n";
    let ours = aurora_crypto::sign::sign_program(&SEED, "acme-notes", &apppkg::build(m, b"\x7fELFbody").unwrap());
    put(&mut s, "/tmp/other.aap", &ours);
    let t = text(&s.exec("install /tmp/other.aap"));
    assert!(t.contains("installed from developer acme; this package is signed by AuroraOS"), "{t}");
    put(&mut s, "/tmp/next.aap", &dev_pkg("1.1.0"));
    assert!(text(&s.exec("install /tmp/next.aap")).contains("acme-notes 1.1.0"));
    // A revoked developer can no longer install.
    s.exec("become admin 0000");
    let list = aurora_crypto::sign::sign_program(&SEED, apppkg::REVOCATION_NAME, b"aurora-revocation 1\ngeneration 1\ndeveloper acme\n");
    put(&mut s, "/tmp/revocation", &list);
    assert!(text(&s.exec("trust revoke /tmp/revocation")).contains("1 developer(s)"));
    assert!(text(&s.exec("trust revocations")).contains("developer acme"));
    put(&mut s, "/tmp/again.aap", &dev_pkg("1.2.0"));
    assert!(text(&s.exec("install /tmp/again.aap")).contains("developer acme is revoked"));
}

#[test]
fn package_inspection_expiry_and_history() {
    use apppkg::developer::{certify, sign_package, Cert};
    let dev: [u8; 32] = [43; 32];
    let cert_until = |d| certify(&SEED, &Cert { id: "zed".into(), name: "Zed Labs".into(), key: aurora_crypto::sign::public_of(&dev), perms: apppkg::Perms::parse_list("files.read").unwrap(), expires: Some(d) });
    let pkg = |cert: &[u8], v: &str| {
        let m = std::format!("name=zed-draw\nversion={v}\nabi=1\npermissions=files.read\nsandbox=app\ntitle=Draw\n");
        sign_package(&dev, cert, "zed-draw", &apppkg::build(&m, b"\x7fELFbody").unwrap())
    };
    let mut s = fresh();
    s.exec("become alice 1111");
    // The host clock says 29 November 2026.
    let live = cert_until((2026, 11, 29));
    put(&mut s, "/tmp/draw.aap", &pkg(&live, "1.0.0"));
    let t = text(&s.exec("pkg inspect /tmp/draw.aap"));
    for want in ["Draw 1.0.0", "Zed Labs (developer zed)", "until 2026-11-29", "sandbox     app", "verdict     can be installed", "sha256"] {
        assert!(t.contains(want), "{want}: {t}");
    }
    assert!(text(&s.exec("install /tmp/draw.aap")).contains("zed-draw 1.0.0"));
    let ended = cert_until((2026, 11, 28));
    put(&mut s, "/tmp/draw2.aap", &pkg(&ended, "1.1.0"));
    assert!(text(&s.exec("pkg inspect /tmp/draw2.aap")).contains("refused: the developer's certificate has ended"));
    let t = text(&s.exec("install /tmp/draw2.aap"));
    assert!(t.contains("ended on 2026-11-28"), "{t}");
    assert_eq!(s.app_manifest("zed-draw").unwrap().version, (1, 0, 0), "the installed version keeps working");
    // A damaged file is described, not installed.
    let mut bad = pkg(&live, "1.2.0");
    bad[40] ^= 1;
    put(&mut s, "/tmp/bad.aap", &bad);
    assert!(text(&s.exec("pkg inspect /tmp/bad.aap")).contains("not accepted"));
    s.exec("pkg remove zed-draw");
    let h = text(&s.exec("pkg history 10"));
    for want in ["alice  install  zed-draw 1.0.0  ok", "install  zed-draw 1.1.0  failed: the certificate of developer zed ended", "remove  zed-draw 1.0.0  ok"] {
        assert!(h.contains(want), "{want}: {h}");
    }
    let parsed = aurora_gfx::sysui::parse_history(&s.history_lines());
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0][2], "remove", "newest first");
    assert_eq!(parsed[0][0], "2026-11-29 14:05:00");
    {
    }
}

#[test]
fn background_sessions_keep_their_file_keys() {
    let mut s = fresh();
    s.exec("become alice 1111");
    assert!(s.fs.is_unlocked(1000));
    // The host keeps alice's session running in the background: bob's sign-in leaves her key in memory.
    s.keep_keys = std::vec![1000];
    s.exec("become bob 2222");
    assert!(s.fs.is_unlocked(1000) && s.fs.is_unlocked(1001));
    assert!(text(&s.exec("sessions")).contains("1 session(s) signed in"));
    assert!(text(&s.exec("sessions end alice")).contains("only the admin"));
    assert!(text(&s.exec("sessions end bob")).contains("your own session"));
    // `lock` erases the caller's key, not those of the sessions in the background.
    s.exec("lock");
    assert!(s.fs.is_unlocked(1000) && !s.fs.is_unlocked(1001));
    // Without a background session, a sign-in erases the previous person's key as before.
    s.keep_keys.clear();
    s.exec("become alice 1111");
    assert!(!s.fs.is_unlocked(1001));
    s.exec("become admin 0000");
    assert!(text(&s.exec("sessions end alice")).contains("no session runs in the background"));
}

#[test]
fn signing_out_locks_the_files_and_leaves_nobody() {
    let mut s = fresh();
    s.exec("become bob 2222");
    s.keep_keys = std::vec![1001];
    // The admin's sign-in opens everybody's files; they close with it, but not those of a session in the background.
    s.exec("become admin 0000");
    assert!((1000..=1001).all(|u| s.fs.is_unlocked(u)));
    assert_eq!(s.sign_out(), "admin");
    assert!(!s.fs.is_unlocked(0) && !s.fs.is_unlocked(1000) && s.fs.is_unlocked(1001));
    assert_eq!((s.me.uid, s.cred().admin, s.cwd.as_str()), (NOBODY, false, "/public"));
    s.keep_keys.clear();
    s.exec("become alice 1111");
    s.strict_surface = false;
    assert_eq!(s.exec("leave").effects, [Effect::SignOut]);
    assert_eq!(s.sign_out(), "alice");
    assert!(!s.fs.is_unlocked(1000) && !s.fs.is_unlocked(1001));
    s.exec("become admin 0000");
    assert!(text(&s.exec("audit 6")).contains("signed out"));
}

#[test]
fn byte_stream_files_snapshot_reads_store_writes_on_close_and_keep_labels() {
    let mut s = session("admin");
    let mut f = files::Files::default();
    s.exec("nest /public/vault");
    s.fs.write_file(&Cred::KERNEL, "/public/bin.dat", &[0u8, 1, 2, 255, 0, 7], false).ok();
    s.exec("put /public/vault/x.txt launch codes");
    s.exec("label /public/vault confidential");
    s.exec("become admin 0000");
    s.exec("clearance alice confidential");
    s.exec("become alice 1111");
    // A binary file round-trips, in chunks, with its zero bytes.
    let w = s.file_open(&mut f, 7, "/public/out.bin", "w").unwrap();
    let id = w.split(' ').nth(1).unwrap().to_string();
    assert!(s.fs.stat(&Cred::KERNEL, "/public/out.bin").is_err(), "nothing is stored before close");
    assert_eq!(s.file_write(&mut f, 7, &id, &[0, 1, 2]).unwrap(), "ok 3");
    assert_eq!(s.file_write(&mut f, 7, &id, &[0xFF, 0]).unwrap(), "ok 5");
    assert!(s.file_write(&mut f, 8, &id, &[1]).is_err(), "another process cannot use the file");
    assert_eq!(s.file_close(&mut f, 7, &id, false).unwrap(), "ok");
    let d = s.file_open(&mut f, 7, "/public/dropped.bin", "w").unwrap();
    let did = d.split(' ').nth(1).unwrap().to_string();
    s.file_write(&mut f, 7, &did, b"half").unwrap();
    s.file_close(&mut f, 7, &did, true).unwrap();
    assert!(s.fs.stat(&Cred::KERNEL, "/public/dropped.bin").is_err(), "a discarded write stores nothing");
    assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/out.bin").unwrap(), [0, 1, 2, 0xFF, 0]);
    let r = s.file_open(&mut f, 7, "/public/out.bin", "r").unwrap();
    let mut it = r.split(' ').skip(1);
    let (id, size) = (it.next().unwrap().to_string(), it.next().unwrap());
    assert_eq!(size, "5");
    assert_eq!(s.file_read(&mut f, 7, &id, "3", "100").unwrap(), (String::from("ok 2"), std::vec![0xFF, 0]));
    assert_eq!(s.file_read(&mut f, 7, &id, "9", "100").unwrap().1.len(), 0);
    assert!(s.file_write(&mut f, 7, &id, b"x").is_err(), "opened for reading");
    s.file_close(&mut f, 7, &id, false).unwrap();
    // Reading confidential data raises the process's level: it may not store into a public file afterwards.
    let r = s.file_open(&mut f, 9, "/public/vault/x.txt", "r").unwrap();
    let id = r.split(' ').nth(1).unwrap().to_string();
    assert_eq!(s.file_read(&mut f, 9, &id, "0", "6").unwrap().1, b"launch");
    let e = s.file_open(&mut f, 9, "/public/leak.txt", "w").unwrap_err();
    assert!(e.contains("13 ") && e.contains("confidential"), "{}", e);
    assert!(s.file_open(&mut f, 9, "/public/vault/copy.txt", "w").is_ok(), "same level is fine");
    // A process that opens first and reads later is checked again at close.
    let w = s.file_open(&mut f, 10, "/public/late.txt", "w").unwrap();
    let wid = w.split(' ').nth(1).unwrap().to_string();
    s.file_open(&mut f, 10, "/public/vault/x.txt", "r").unwrap();
    s.file_write(&mut f, 10, &wid, b"launch").unwrap();
    assert!(s.file_close(&mut f, 10, &wid, false).is_err() && s.fs.stat(&Cred::KERNEL, "/public/late.txt").is_err());
    // The same whichever way it comes and goes: by the calls, by a mapped file, and for all threads of a process.
    let mut g = files::Files::new(|p| if p == 21 { 20 } else { p });
    s.call_flow(&mut g, 20, calls::READ, &["/public/vault/x.txt"], false).unwrap();
    for pid in [20, 21] {
        assert!(s.call_flow(&mut g, pid, calls::PUT, &["/public/leak.txt", "launch"], false).unwrap_err().contains("may not store it"));
        assert!(s.call_flow(&mut g, pid, calls::TAG, &["/public/out.bin", "note", "launch"], false).is_err());
        assert!(s.file_open(&mut g, pid, "/public/leak.txt", "w").is_err() && s.maps(&mut g, pid, "/public/out.bin").is_err());
        s.call_flow(&mut g, pid, calls::PUT, &["/public/vault/y.txt", "launch"], false).unwrap();
        // (What somebody types is not what the shell read.)
        s.call_flow(&mut g, pid, calls::PUT, &["/public/leak.txt", "launch"], true).unwrap();
    }
    // `add`, an app's log and `sum` alike; a new name for the file is not contents.
    assert!(s.call_flow(&mut g, 20, calls::ADD, &["/public/leak.txt", "launch"], false).is_err() && s.log_flow(&g, 21, "demo").is_err());
    s.call_flow(&mut g, 20, calls::NEST, &["/public/folder"], false).unwrap();
    s.log_flow(&g, 23, "demo").unwrap();
    s.call_flow(&mut g, 23, calls::SUM, &["/public/out.bin", "/public/vault/x.txt"], false).unwrap();
    assert!(s.log_flow(&g, 23, "demo").is_err());
    // The shell shows a file and goes on to the next command; other programs keep what they read until they end.
    s.file_open(&mut g, 24, "/public/vault/x.txt", "r").unwrap();
    g.next_command(24);
    assert!(s.file_open(&mut g, 24, "/public/leak.txt", "w").is_err(), "still open");
    g.open.retain(|o| o.pid != 24);
    g.next_command(24);
    s.file_open(&mut g, 24, "/public/leak.txt", "w").unwrap();
    // What is written to a mapped file shows at once: who has one mapped is not given what may not go there.
    s.maps(&mut g, 22, "/public/out.bin").unwrap();
    s.maps(&mut g, 22, "/public/vault/x.txt").unwrap_err();
    assert!(s.file_open(&mut g, 22, "/public/vault/x.txt", "r").unwrap_err().contains("has mapped /public/out.bin"));
    assert!(s.call_flow(&mut g, 22, calls::READ, &["/public/vault/x.txt"], true).is_err());
    s.call_flow(&mut g, 22, calls::PUT, &["/public/leak.txt", "nothing"], false).unwrap();
    s.files_reap(&mut g, |p| p != 22);
    assert!(g.mapped.is_empty());
    // Bob cannot open it at all; folders and System are refused; ended processes are forgotten.
    s.exec("become bob 2222");
    assert!(s.file_open(&mut f, 11, "/public/vault/x.txt", "r").unwrap_err().contains("clearance"));
    assert!(s.file_open(&mut f, 11, "/public", "r").is_err());
    assert!(s.file_open(&mut f, 11, "/System/Applications/x", "w").is_err());
    assert!(s.file_open(&mut f, 11, "/public/bin.dat", "x").unwrap_err().starts_with(&format!("{}22 ", style::ERR)));
    for _ in 0..sysabi::FILE_OPEN_MAX { s.file_open(&mut f, 11, "/public/bin.dat", "r").unwrap(); }
    assert!(s.file_open(&mut f, 11, "/public/bin.dat", "r").unwrap_err().contains("too many"));
    s.files_reap(&mut f, |p| p != 11 && p != 9);
    assert!(f.open.iter().all(|o| o.pid != 11) && !f.level.contains_key(&9));
}

#[test]
fn display_mode_setting_parses_only_sane_sizes() {
    use crate::parse_display_mode as p;
    assert_eq!(p("# comment\nmode 1920x1080\n"), Some((1920, 1080)));
    assert_eq!(p("mode  1024 x 768"), Some((1024, 768)));
    assert_eq!(p("mode auto"), None);
    assert_eq!((p("mode firmware"), crate::keeps_display_mode("# x\n mode  firmware \n"), crate::keeps_display_mode("mode 1920x1080"), crate::keeps_display_mode("")), (None, true, false, false));
    assert_eq!(p("mode 99999x1080"), None);
    assert_eq!(p("mode 100x100"), None);
    assert_eq!(p("size 800x600"), None);
}

fn mk_staged(s: &mut Session<RamDisk, KeyHost>, c: &Cred, dir: &str) {
    for p in [std::format!("{dir}/.demo.app.staged"), std::format!("{dir}/.demo.app.staged/Contents")] {
        s.fs.make_dir(c, &p).unwrap();
    }
}

/// An install cut off at each point of the swap (power loss) leaves the old version or the new one, never
/// neither; the next listing finishes or undoes it.
#[test]
fn interrupted_installs_are_finished_or_undone() {
    let alice = Cred { uid: 1000, admin: false };
    let dir = "/home/alice/Applications";
    let version = |s: &mut Session<RamDisk, KeyHost>| s.app_manifest("demo").map(|m| m.version_text());
    let setup = || {
        let mut s = fresh();
        put(&mut s, "/tmp/v1.aap", &package("1.0.0", "files.read"));
        put(&mut s, "/tmp/v2.aap", &package("1.1.0", "files.read"));
        s.exec("become alice 1111");
        assert!(text(&s.exec("install /tmp/v1.aap")).contains("installed demo 1.0.0"));
        s
    };
    // Cut while writing the staged copy (no receipt yet): the old version stays, the copy is dropped.
    let mut s = setup();
    mk_staged(&mut s, &alice, dir);
    s.fs.write_file(&alice, &std::format!("{dir}/.demo.app.staged/Contents/manifest"), b"half", false).unwrap();
    assert_eq!(version(&mut s).as_deref(), Some("1.0.0"));
    // Leftovers go at the next listing (or install).
    let _ = s.installed_bundles();
    assert!(s.fs.stat(&alice, &std::format!("{dir}/.demo.app.staged")).is_err());
    // Cut after the old bundle was moved aside, before the complete staged one took its place: the new one wins.
    let mut s = setup();
    let v2 = package("1.1.0", "files.read");
    mk_staged(&mut s, &alice, dir);
    let n = u16::from_le_bytes([v2[4], v2[5]]) as usize;
    s.fs.write_file(&alice, &std::format!("{dir}/.demo.app.staged/Contents/manifest"), &v2[6..6 + n], false).unwrap();
    s.fs.write_file(&alice, &std::format!("{dir}/.demo.app.staged/Contents/package"), &v2, false).unwrap();
    s.fs.write_file(&alice, &std::format!("{dir}/.demo.app.staged/Contents/receipt"), b"name=demo\n", false).unwrap();
    s.fs.rename(&alice, &std::format!("{dir}/demo.app"), &std::format!("{dir}/.demo.app.old")).unwrap();
    assert_eq!(version(&mut s).as_deref(), Some("1.1.0"));
    assert!(s.fs.stat(&alice, &std::format!("{dir}/.demo.app.old")).is_err(), "the kept old copy is dropped once the new one is in place");
    // Cut with only the old copy aside (no staged bundle): the old version comes back.
    let mut s = setup();
    s.fs.rename(&alice, &std::format!("{dir}/demo.app"), &std::format!("{dir}/.demo.app.old")).unwrap();
    assert_eq!(version(&mut s).as_deref(), Some("1.0.0"));
    // A normal update leaves no side copies behind and keeps the old version for rollback.
    let mut s = setup();
    assert!(text(&s.exec("install /tmp/v2.aap")).contains("installed demo 1.1.0"));
    let names: Vec<String> = s.fs.list(&alice, dir).unwrap().into_iter().map(|l| l.name).collect();
    assert_eq!(names, std::vec![String::from("demo.app")], "{names:?}");
    assert!(text(&s.exec("pkg rollback demo")).contains("1.0.0"));
    assert_eq!(version(&mut s).as_deref(), Some("1.0.0"));
}

#[test]
fn accessibility_and_language_calls() {
    let mut s = session("alice");
    let r = s.exec("a11y reader on");
    assert!(r.effects.iter().any(|e| matches!(e, Effect::Access(k, v) if k == "reader" && v == "on")));
    assert!(text(&s.exec("a11y loud")).contains("usage"));
    let t = text(&s.exec("locale"));
    assert!(t.contains("ar-EG") && t.contains("he-IL") && t.contains("1.234.567"), "{}", t);
    let r = s.exec("locale de-DE");
    assert!(r.effects.iter().any(|e| matches!(e, Effect::Access(k, v) if k == "locale" && v == "de-DE")));
    assert!(text(&s.exec("locale xx-YY")).contains("no locale"));
    // Up to four keyboard layouts, and one with the letters a to z among them.
    for (line, now) in [("keyboard de", "de"), ("keyboard he", "he,us"), ("keyboard ru,de us", "ru,de,us"), ("keyboard next", "de,us,ru")] {
        let r = s.exec(line);
        assert!(text(&r).ends_with(&std::format!("keyboard: {now}")) && r.effects.iter().any(|e| matches!(e, Effect::Access(k, v) if k == "keyboard" && v == now)), "{line}: {}", text(&r));
    }
    let t = text(&s.exec("keyboard"));
    assert!(["* de ", "+ ru ", "  fr "].iter().all(|w| t.contains(w)), "{t}");
    for bad in ["keyboard klingon", "keyboard de de", "keyboard us de fr es it", "keyboard next de"] { assert!(text(&s.exec(bad)).contains("not one to four layouts"), "{bad}"); }
    // Choices are kept in the person's home, one line per key, the last value winning. (Locked home: kept
    // for the session only, never an error.)
    assert!(s.exec("a11y text 130").lines.is_empty());
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let _ = s.exec("locale de-DE");
    let _ = s.exec("a11y text 130");
    let _ = s.exec("a11y text 115");
    // Going to the next is for now: what is kept is what was chosen.
    let _ = s.exec("keyboard he us");
    let _ = s.exec("keyboard next");
    let _ = s.exec("a11y contrast on");
    let _ = s.exec("a11y repeat slow");
    assert!(text(&s.exec("a11y repeat often")).contains("usage"));
    let prefs = text(&s.exec("read /home/alice/.aura-prefs"));
    assert!(prefs.contains("text 115") && !prefs.contains("text 130") && prefs.contains("contrast on") && prefs.contains("locale de-DE") && prefs.contains("keyboard he,us"), "{}", prefs);
    assert!(text(&s.exec("a11y text 900")).contains("100 to 200"));
    let _ = s.exec("a11y zoom 3x");
    assert!(text(&s.exec("read /home/alice/.aura-prefs")).contains("zoom 3"));
    let r = s.exec("a11y smooth off");
    assert!(r.effects.iter().any(|e| matches!(e, Effect::Access(k, v) if k == "smooth" && v == "off")));
    assert!(text(&s.exec("read /home/alice/.aura-prefs")).contains("smooth off"));
    let r = s.exec("a11y zoom off");
    assert!(r.effects.iter().any(|e| matches!(e, Effect::Access(k, v) if k == "zoom" && v == "1")));
    for bad in ["0", "5", "x", "-1"] { assert!(text(&s.exec(&std::format!("a11y zoom {bad}"))).contains("1 (off) to 4"), "{bad}"); }
}


#[test]
fn diagnostic_report() {
    let mut s = fresh();
    s.exec("become alice 1111");
    let shown = text(&s.exec("diag"));
    assert!(shown.starts_with("AuroraOS diagnostic report"), "{shown}");
    for sect in crate::DIAG_SECTIONS { assert!(shown.lines().any(|l| l == std::format!("== {sect}")), "{sect} missing: {shown}"); }
    // Plain text: no style marks.
    assert!(!shown.chars().any(|c| ('\u{1}'..='\u{5}').contains(&c)));
    let r = text(&s.exec("diag to /home/alice/report.txt"));
    assert!(r.contains("written to"), "{r}");
    let body = std::string::String::from_utf8(s.fs.read_file(&s.cred(), "/home/alice/report.txt").unwrap()).unwrap();
    assert!(body.contains("== tasks") && body.contains("== log"), "{body}");
    // A report never contains a PIN.
    assert!(!body.contains("1111"));
    assert!(text(&s.exec("diag to")).contains("usage: diag"));
}

/// Drops every write after `budget` writes: a power cut in the middle of an operation.
struct Cut { disk: RamDisk, budget: usize }
impl BlockDevice for Cut {
    fn block_count(&self) -> u64 { self.disk.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> aurafs::Result<()> { self.disk.read_block(n, b) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> aurafs::Result<()> {
        if self.budget == 0 { return Ok(()); }
        self.budget -= 1;
        self.disk.write_block(n, b)
    }
}

/// A session on `bytes` as the admin, signed in (so `audit verify` has the first key).
fn admin_on(bytes: Vec<u8>) -> Session<RamDisk, MockHost> {
    let mut r = Session::new(AuraFs::mount(RamDisk { data: bytes }, 9).unwrap(), MockHost, "admin");
    r.strict_surface = false;
    r.exec("become admin 0000");
    r
}

/// A damaged end of the log is given up, and one whose key is damaged is set aside: events are recorded all the same.
#[test]
fn audit_log_goes_on_after_damage() {
    let mut s = session("admin");
    s.exec("become admin 0000");
    for i in 0..60 { s.audit(None, &std::format!("event {}", i)); }
    let d = &mut s.fs.root.device().data;
    let at = d.windows(9).rposition(|w| w == b"\tevent 59").unwrap();
    d[at - 30..at].fill(0);
    assert_eq!(s.fs.root.read_file(&Cred::KERNEL, audit::LOG), Err(FsError::Corrupt));
    s.audit(None, "the one after");
    let t = text(&s.exec("audit 200"));
    assert!(t.contains("event 1") && t.contains("(not a record) ") && t.contains("the one after") && !t.contains("event 59"), "{t}");
    assert!(text(&s.exec("audit verify")).contains(" is not a record") && s.audit_lost() == 0);
    // Its key.
    s.fs.root.write_file(&Cred::KERNEL, audit::KEY, b"noise", false).unwrap();
    let mut s = Session::new(AuraFs::mount(s.fs.root.into_device(), 9).unwrap(), MockHost, "admin");
    (s.strict_surface, s.fixtures) = (false, true);
    s.exec("become admin 0000");
    s.exec("clearance alice internal");
    let t = text(&s.exec("audit"));
    assert!(t.contains("audit log started; the one before is /var/log/audit.log.1, and its key is lost") && t.contains("alice cleared for internal"), "{t}");
    assert!(text(&s.exec("audit verify")).contains("intact and in order"));
    assert!(String::from_utf8(s.fs.root.read_file(&Cred::KERNEL, "/var/log/audit.log.1").unwrap()).unwrap().contains("event 7") && s.fs.root.read_file(&Cred { uid: 1000, admin: false }, "/var/log/audit.log.1") == Err(FsError::Denied));
}

/// A program's log goes on beside the damaged one.
#[test]
fn a_programs_log_goes_on_after_damage() {
    let mut s = session("alice");
    s.exec("become alice 1111");
    for i in 0..3 { s.applog_append("clock", 7, &std::format!("line {}", i)).unwrap(); }
    // Everything of alice's is encrypted: what is wrong in it cannot be opened.
    let p = "/home/alice/Library/Logs/clock.log";
    let (_, raw) = s.fs.root.read_raw(&Cred::KERNEL, p).unwrap();
    let d = &mut s.fs.root.device().data;
    let at = d.windows(40).rposition(|w| w == &raw[..40]).unwrap();
    d[at..at + 9].fill(0);
    assert_eq!(s.fs.read_file(&Cred { uid: 1000, admin: false }, p), Err(FsError::Corrupt));
    let c = s.cred();
    let old = std::format!("{p}.1");
    s.fs.write_file(&c, &old, b"locked old log", false).unwrap();
    let denied = s.applog_append_checked("clock", 7, "not yet", &mut |p| {
        if p == old { Err(String::from("locked")) } else { Ok(()) }
    });
    assert_eq!(denied, Err(String::from("locked")));
    assert_eq!(s.fs.read_file(&c, &old).unwrap(), b"locked old log");
    assert_eq!(s.fs.read_file(&c, p), Err(FsError::Corrupt));
    s.applog_append("clock", 7, "and on").unwrap();
    assert!(text(&s.exec("applog show clock")).contains("and on") && s.fs.exists(&Cred::KERNEL, &std::format!("{p}.1")));
}

#[test]
fn audit_log_survives_a_power_cut_at_every_write() {
    // A log with a few records, on disk.
    let mut s = session("admin");
    s.exec("become admin 0000");
    s.exec("clearance alice internal");
    s.audit(None, "before the cut");
    let base = s.fs.into_device().data;
    // How many device writes one record takes.
    let mut probe = Session::new(AuraFs::mount(Cut { disk: RamDisk { data: base.clone() }, budget: usize::MAX }, 9).unwrap(), MockHost, "admin");
    let before = probe.fs.root.device().budget;
    probe.audit(Some("admin"), "the record being cut");
    let writes = before - probe.fs.root.device().budget;
    assert!(writes >= 3, "writes={}", writes);
    for k in 0..=writes {
        let mut cut = Session::new(AuraFs::mount(Cut { disk: RamDisk { data: base.clone() }, budget: k }, 9).unwrap(), MockHost, "admin");
        cut.audit(Some("admin"), "the record being cut");
        let bytes = cut.fs.into_device().disk.data;
        // After the restart: the chain checks out, the record is there or not at all, and the writer goes on.
        let mut r = admin_on(bytes);
        let log = String::from_utf8(r.fs.root.read_file(&Cred::KERNEL, audit::LOG).unwrap()).unwrap();
        assert!(log.lines().all(|l| audit::parse(l).is_some()), "cut after {} writes: a torn line\n{}", k, log);
        let t = text(&r.exec("audit verify"));
        assert!(t.contains("intact and in order"), "cut after {} of {} writes: {}", k, writes, t);
        r.audit(None, "after the restart");
        let t = text(&r.exec("audit verify"));
        assert!(t.contains("intact and in order"), "cut after {} writes, then one more record: {}", k, t);
    }
}

#[test]
fn audit_log_counts_what_a_full_disk_kept_out() {
    let mut s = session("admin");
    s.exec("become admin 0000");
    for i in 0..100 { s.audit(None, &std::format!("before the disk filled {}", i)); }
    // Fill the disk: large files first, then single blocks, until nothing more fits.
    let mut fill = 0;
    for size in [1 << 20, 64 << 10, 4 << 10, 512] {
        loop {
            match s.fs.root.write_file(&Cred::KERNEL, &std::format!("/public/fill{}", fill), &std::vec![7u8; size], false) {
                Ok(()) => fill += 1,
                Err(e) => { assert_eq!(e, aurafs::FsError::NoSpace); break; }
            }
        }
    }
    assert!(s.fs.root.usage().free_blocks <= 2, "{:?}", s.fs.root.usage());
    let records = |s: &mut Session<RamDisk, MockHost>| String::from_utf8(s.fs.root.read_file(&Cred::KERNEL, audit::LOG).unwrap()).unwrap().lines().count();
    // Events go on until the log's last block is full: until then each new copy of it frees the one before.
    for _ in 0..200 { if s.audit_lost() > 0 { break; } s.audit(None, "lost event 0"); }
    let n = records(&mut s);
    for i in 1..5 { s.audit(None, &std::format!("lost event {}", i)); }
    assert_eq!(records(&mut s), n, "nothing more was written");
    assert_eq!(s.audit_lost(), 5);
    let t = text(&s.exec("audit"));
    assert!(t.contains("newer event(s) could not be written"), "{}", t);
    // Room again: the gap is recorded first, then the event, and the chain is whole.
    for i in 0..fill { let _ = s.fs.root.remove(&Cred::KERNEL, &std::format!("/public/fill{}", i)); }
    s.audit(None, "after space was freed");
    assert_eq!(s.audit_lost(), 0);
    let log = String::from_utf8(s.fs.root.read_file(&Cred::KERNEL, audit::LOG).unwrap()).unwrap();
    let tail: Vec<&str> = log.lines().rev().take(2).collect();
    assert!(tail[1].contains("audit record(s) could not be written before this one"), "{}", log);
    assert!(tail[1].contains("\t5 audit record(s)"), "{}", tail[1]);
    assert!(tail[0].contains("after space was freed"), "{}", log);
    let t = text(&s.exec("audit verify"));
    assert!(t.contains("intact and in order"), "{}", t);
}

/// Concurrent access through the file service (roadmap §8.1): what one process sees while others write.
#[test]
fn concurrent_file_access_has_defined_results() {
    let mut s = session("alice");
    s.exec("become alice 1111");
    let mut f = files::Files::default();
    let id = |r: String| r.split(' ').nth(1).unwrap().to_string();
    let read_all = |s: &mut Session<RamDisk, MockHost>, f: &mut files::Files, pid: u32, i: &str| s.file_read(f, pid, i, "0", "65536").unwrap().1;
    s.exec("put /public/shared.txt version 1");
    // A reader keeps the snapshot it opened, whatever is stored after; a new open sees the new contents.
    let r1 = id(s.file_open(&mut f, 10, "/public/shared.txt", "r").unwrap());
    let w = id(s.file_open(&mut f, 11, "/public/shared.txt", "w").unwrap());
    s.file_write(&mut f, 11, &w, b"version 2, longer").unwrap();
    assert_eq!(read_all(&mut s, &mut f, 10, &r1), b"version 1\n", "nothing is stored before the writer closes");
    s.file_close(&mut f, 11, &w, false).unwrap();
    assert_eq!(read_all(&mut s, &mut f, 10, &r1), b"version 1\n", "an open reader keeps its snapshot");
    let r2 = id(s.file_open(&mut f, 10, "/public/shared.txt", "r").unwrap());
    assert_eq!(read_all(&mut s, &mut f, 10, &r2), b"version 2, longer");
    // Two writers that overlap: each stores its whole contents at close, and the last close wins. Bytes of
    // the two are never mixed.
    let a = id(s.file_open(&mut f, 12, "/public/shared.txt", "w").unwrap());
    let b = id(s.file_open(&mut f, 13, "/public/shared.txt", "w").unwrap());
    s.file_write(&mut f, 12, &a, b"AAAA").unwrap();
    s.file_write(&mut f, 13, &b, b"BB").unwrap();
    s.file_write(&mut f, 12, &a, b"AAAA").unwrap();
    s.file_close(&mut f, 13, &b, false).unwrap();
    assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/shared.txt").unwrap(), b"BB");
    s.file_close(&mut f, 12, &a, false).unwrap();
    assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/shared.txt").unwrap(), b"AAAAAAAA");
    // Two appenders: both appends are kept, in the order they close.
    let x = id(s.file_open(&mut f, 14, "/public/shared.txt", "a").unwrap());
    let y = id(s.file_open(&mut f, 15, "/public/shared.txt", "a").unwrap());
    s.file_write(&mut f, 14, &x, b"-x").unwrap();
    s.file_write(&mut f, 15, &y, b"-y").unwrap();
    s.file_close(&mut f, 15, &y, false).unwrap();
    s.file_close(&mut f, 14, &x, false).unwrap();
    assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/shared.txt").unwrap(), b"AAAAAAAA-y-x");
    // A file removed while a reader has it open: the reader keeps its snapshot; a writer's close makes it again.
    let r3 = id(s.file_open(&mut f, 10, "/public/shared.txt", "r").unwrap());
    let w2 = id(s.file_open(&mut f, 11, "/public/shared.txt", "w").unwrap());
    s.exec("drop /public/shared.txt");
    assert!(s.fs.stat(&Cred::KERNEL, "/public/shared.txt").is_err());
    assert_eq!(read_all(&mut s, &mut f, 10, &r3), b"AAAAAAAA-y-x");
    s.file_write(&mut f, 11, &w2, b"back").unwrap();
    s.file_close(&mut f, 11, &w2, false).unwrap();
    assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/shared.txt").unwrap(), b"back");
    // The shell and the file service see the same file system: no stale copy on either side.
    s.exec("put /public/shared.txt from the shell");
    let r4 = id(s.file_open(&mut f, 10, "/public/shared.txt", "r").unwrap());
    assert_eq!(read_all(&mut s, &mut f, 10, &r4), b"from the shell\n");
    // Handles belong to their process.
    assert!(s.file_read(&mut f, 99, &r4, "0", "4").is_err());
}

/// What a file costs does not follow from its length: one that is shown, printed or read by the system is read only
/// as far as that takes, and what programs write is not collected in memory.
#[test]
fn long_files_are_not_read_to_be_shown() {
    let mut s = session_with("alice", 24_000);
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let me = s.cred();
    let put = |s: &mut Session<RamDisk, MockHost>, p: &str, d: &[u8]| s.fs.write_file(&me, p, d, false).unwrap();
    // Nothing but line ends: a line of the answer each would take more memory than the kernel has for a long file.
    put(&mut s, "/home/alice/ends", &std::vec![b'\n'; 3 << 20]);
    let r = s.exec("read ends").lines;
    assert!(r.len() == view::SHOW_LINES + 1 && r[view::SHOW_LINES].contains("only the first 50000 lines are shown of 3.0 MiB"), "{} {:?}", r.len(), r.last());
    // No text at all.
    put(&mut s, "/home/alice/film.bin", &std::vec![0xFE; 40 << 20]);
    let r = s.exec("cat film.bin").lines;
    assert!(r.len() == 2 && r[0].len() == ANSWER_MOST && r[1].contains("only the first 20.0 KiB are shown of 40.0 MiB"), "{} {:?}", r.len(), r.last());
    // Letters are not cut in two, and a short file ends without a word.
    put(&mut s, "/home/alice/letters", &"é".repeat(700_000).into_bytes());
    let mut odd = std::vec![b'x'];
    odd.extend("é".repeat(700_000).into_bytes());
    put(&mut s, "/home/alice/odd", &odd);
    for (f, n) in [("letters", ANSWER_MOST), ("odd", ANSWER_MOST - 1)] {
        let r = s.exec(&format!("read {f}")).lines;
        assert!(r.len() == 2 && r[0].len() == n && !r[0].contains('\u{FFFD}'), "{f}: {}", r[0].len());
    }
    put(&mut s, "/home/alice/broken", b"caf\xC3");
    assert_eq!(s.exec("read broken").lines, ["caf\u{FFFD}"]);
    // The Notes window, printing, and the files that the system keeps in a person's home.
    assert!(Provider::read_text(&mut s, "/home/alice/film.bin").unwrap_err().contains("longer than 1.0 MiB"));
    put(&mut s, "/home/alice/short.bin", &std::vec![0xFE; 900_000]);
    assert!(Provider::read_text(&mut s, "/home/alice/short.bin").unwrap_err().contains("not a text"));
    assert!(text(&s.exec("print film.bin on lpt")).contains("larger than 4.0 MiB"));
    s.fs.make_dir(&me, "/home/alice/Library").ok();
    s.fs.make_dir(&me, "/home/alice/Library/Logs").ok();
    for p in ["/home/alice/.aura-prefs", "/home/alice/Library/Logs/big.log"] { s.fs.copy(&me, "/home/alice/ends", p).unwrap(); }
    assert!(text(&s.exec("applog show big")).contains("too long"));
    s.save_pref("contrast", "on");
    assert_eq!(s.fs.read_file(&me, "/home/alice/.aura-prefs").unwrap(), b"contrast on\n");
    s.applog_append("big", 1, "goes on").unwrap();
    assert!(text(&s.exec("applog show big")).contains("goes on"));
}

#[test]
fn programs_write_files_of_any_length() {
    let mut s = session_with("alice", 30_000);
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let me = s.cred();
    let mut f = files::Files::default();
    let id = |r: Result<String, String>| r.unwrap().split(' ').nth(1).unwrap().to_string();
    let part: Vec<u8> = (0..sysabi::FILE_CHUNK_MAX).map(|i| (i * 7 + i / 251) as u8).collect();
    // 40 MiB, more than is ever read or written as a whole.
    let parts = (40 << 20) / part.len();
    for path in ["/home/alice/long", "/public/long"] {
        s.fs.write_file(&me, path, b"the old one", false).unwrap();
        let w = id(s.file_open(&mut f, 5, path, "w"));
        for i in 0..parts {
            let r = s.file_write(&mut f, 5, &w, &part).unwrap();
            assert_eq!(r, format!("ok {}", (i + 1) * part.len()));
            assert!(f.held() <= (1 << 20) + (512 << 10), "{} KiB held", f.held() >> 10);
        }
        assert_eq!(s.fs.read_file(&me, path).unwrap(), b"the old one");
        s.file_close(&mut f, 5, &w, false).unwrap();
        let r = id(s.file_open(&mut f, 5, path, "r"));
        for i in [0, 1, parts / 2, parts - 1] { assert!(s.file_read(&mut f, 5, &r, &format!("{}", i * part.len()), "65536").unwrap().1 == part); }
        assert_eq!(s.fs.stat(&me, path).unwrap().size as usize, parts * part.len());
        s.file_close(&mut f, 5, &r, false).unwrap();
    }
    let long = |s: &mut Session<RamDisk, MockHost>, f: &mut files::Files, pid: u32, p: &str| {
        let w = id(s.file_open(f, pid, p, "w"));
        for _ in 0..30 { s.file_write(f, pid, &w, &part).unwrap(); }
        w
    };
    // Given up, and of a program that ended: nothing is left of it.
    let free = s.fs.usage().free_blocks;
    let w = long(&mut s, &mut f, 5, "/public/none");
    assert_eq!(s.fs.being_written(), 1);
    s.file_close(&mut f, 5, &w, true).unwrap();
    long(&mut s, &mut f, 6, "/public/none");
    s.files_reap(&mut f, |p| p != 6);
    assert_eq!((s.fs.being_written(), s.fs.usage().free_blocks, s.fs.exists(&me, "/public/none")), (0, free, false));
    // The disk fills up: that is said when it happens, and again at the end; the old file stays.
    s.fs.write_file(&me, "/public/kept", b"kept", false).unwrap();
    let w = long(&mut s, &mut f, 5, "/public/kept");
    let e = loop { if let Err(e) = s.file_write(&mut f, 5, &w, &part) { break e; } };
    assert!(e.starts_with(&format!("{}{} ", style::ERR, sysabi::Errno::NoSpc as i32)), "{e}");
    assert_eq!(s.file_write(&mut f, 5, &w, &part).unwrap_err(), e);
    assert_eq!(s.file_close(&mut f, 5, &w, false).unwrap_err(), e);
    assert_eq!((s.fs.read_file(&me, "/public/kept").unwrap(), s.fs.being_written()), (b"kept".to_vec(), 0));
    // The key goes: so does what was written with it.
    let w = long(&mut s, &mut f, 5, "/home/alice/other");
    s.fs.lock(1000);
    assert!(s.file_write(&mut f, 5, &w, &part).unwrap_err().contains("can no longer be written"));
    // What is added to a file waits in memory, up to a limit, and takes no more than it needs.
    s.fs.write_file(&me, "/public/log", b"begin ", false).unwrap();
    let a = id(s.file_open(&mut f, 5, "/public/log", "a"));
    let mut n = 0;
    let e = loop {
        match s.file_write(&mut f, 5, &a, &part) { Ok(_) => n += part.len(), Err(e) => break e }
        assert!(f.held() <= n + n / 4 + (256 << 10) && f.held() <= sysabi::FILE_BYTES_MAX, "{n}: {} held", f.held());
    };
    assert!(e.contains("at most 32 MiB") && n + part.len() > sysabi::FILE_BYTES_MAX, "{n} {e}");
    s.fs.remove(&me, "/public/long").unwrap();
    s.file_close(&mut f, 5, &a, false).unwrap();
    assert_eq!(s.fs.stat(&me, "/public/log").unwrap().size as usize, n + 6);
    assert!(s.fs.check().unwrap().errors.is_empty());
}

#[test]
fn applog_guard_protects_append_and_rotation_destinations() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    let c = s.cred();
    let log = s.applog_path("clock");
    let old = std::format!("{log}.1");
    let err = String::from("locked by process 42");
    let deny_log = &mut |p: &str| if p == log { Err(err.clone()) } else { Ok(()) };
    assert_eq!(s.applog_append_checked("clock", 7, "blocked creation", deny_log), Err(err.clone()));
    assert!(!s.fs.exists(&c, &log));
    s.applog_append("clock", 7, "before").unwrap();
    let before = s.fs.read_file(&c, &log).unwrap();
    assert_eq!(s.applog_append_checked("clock", 7, "blocked append", deny_log), Err(err.clone()));
    assert_eq!(s.fs.read_file(&c, &log).unwrap(), before);

    let full = std::vec![b'x'; Session::<RamDisk, MockHost>::APPLOG_FILE_MAX];
    s.fs.write_file(&c, &log, &full, false).unwrap();
    s.fs.write_file(&c, &old, b"keep rotated log", false).unwrap();
    let deny_old = &mut |p: &str| if p == old { Err(err.clone()) } else { Ok(()) };
    assert_eq!(s.applog_append_checked("clock", 7, "blocked rotation", deny_old), Err(err));
    assert_eq!(s.fs.read_file(&c, &log).unwrap(), full);
    assert_eq!(s.fs.read_file(&c, &old).unwrap(), b"keep rotated log");

    let mut checked = Vec::new();
    s.applog_append_checked("clock", 7, "rotation allowed", &mut |p| { checked.push(String::from(p)); Ok(()) }).unwrap();
    assert_eq!(checked, [log.clone(), old.clone()]);
    assert_eq!(s.fs.read_file(&c, &old).unwrap(), full);
    assert!(String::from_utf8_lossy(&s.fs.read_file(&c, &log).unwrap()).contains("rotation allowed"));
}

#[test]
fn applog_writes_shows_lists_and_rotates() {
    let mut s = session("alice");
    assert!(text(&s.exec("unlock 1111")).contains("unlocked"));
    // From the shell: the log is the shell's own.
    let r = text(&s.exec("applog first line"));
    assert!(r.contains("logged"), "{}", r);
    // As the kernel does for a program, named after the app.
    s.applog_append("notes", 42, "saved a note\u{7}").unwrap();
    s.applog_append("notes", 42, "opened settings").unwrap();
    let show = text(&s.exec("applog show notes"));
    assert!(show.contains("notes log, newest 2 of 2 line(s)") && show.contains("[42] saved a note") && show.contains("[42] opened settings"), "{}", show);
    assert!(!show.contains('\u{7}'), "control characters are dropped");
    assert!(text(&s.exec("applog show notes 1")).contains("newest 1 of 2"));
    let list = text(&s.exec("applog list"));
    assert!(list.contains("aush") && list.contains("notes"), "{}", list);
    assert!(text(&s.exec("applog show nobody")).contains("has logged nothing"));
    // Names that could leave the folder, and empty lines, are refused.
    for bad in ["../x", ".hidden", "a/b", ""] { assert!(s.applog_append(bad, 1, "x").is_err(), "{:?}", bad); }
    assert!(s.applog_append("notes", 1, "   ").is_err());
    // Lines are cut at the limit; the log moves to .1 past 64 KiB.
    let long = "y".repeat(1000);
    for _ in 0..300 { s.applog_append("busy", 7, &long).unwrap(); }
    let c = s.cred();
    let cur = s.fs.read_file(&c, "/home/alice/Library/Logs/busy.log").unwrap();
    let old = s.fs.read_file(&c, "/home/alice/Library/Logs/busy.log.1").unwrap();
    assert!(cur.len() < Session::<RamDisk, MockHost>::APPLOG_FILE_MAX + 400, "{}", cur.len());
    assert!(old.len() >= Session::<RamDisk, MockHost>::APPLOG_FILE_MAX);
    assert!(String::from_utf8_lossy(&cur).lines().all(|l| l.len() < 300), "lines are cut at 240 characters of text");
    // The log belongs to its person: bob cannot read alice's.
    let mut bob = Session::new(AuraFs::mount(s.fs.into_device(), 2).unwrap(), MockHost, "bob");
    assert!(bob.fs.read_file(&bob.cred(), "/home/alice/Library/Logs/notes.log").is_err());
}

/// A long file is read in the parts asked for, may be longer than the kernel would hold, and stays what it was.
#[test]
fn a_long_file_is_opened_without_reading_it() {
    let mut s = session("admin");
    s.exec("become alice 1111");
    let mut f = files::Files::default();
    let id = |line: &str| line.split(' ').nth(1).unwrap().to_string();
    let film: Vec<u8> = (0..1_500_000u32).map(|i| (i % 253) as u8).collect();
    s.fs.touch(&s.cred(), "/home/alice/film").unwrap();
    s.fs.write_file(&s.cred(), "/home/alice/film", &film, false).unwrap();
    let r = s.file_open(&mut f, 7, "/home/alice/film", "r").unwrap();
    assert!(r.ends_with(" 1500000"), "{r}");
    assert_eq!(f.held(), 0, "nothing of it is in memory");
    s.exec("drop /home/alice/film");
    let (line, part) = s.file_read(&mut f, 7, &id(&r), "1499000", "48000").unwrap();
    assert!(line == "ok 1000" && part == film[1_499_000..]);
    let (_, part) = s.file_read(&mut f, 7, &id(&r), "4000", "9999999").unwrap();
    assert!(part == film[4000..4000 + sysabi::FILE_CHUNK_MAX]);
    assert!(s.file_write(&mut f, 7, &id(&r), b"x").is_err());
    assert_eq!(s.fs.held().0, 1);
    s.file_close(&mut f, 7, &id(&r), false).unwrap();
    assert_eq!(s.fs.held().0, 0);
    // A program that ends without closing: given back. One whose person signed out: no key, no file.
    for _ in 0..2 { s.fs.write_file(&s.cred(), "/public/film", &film, false).or_else(|_| s.fs.touch(&s.cred(), "/public/film")).unwrap(); }
    s.file_open(&mut f, 8, "/public/film", "r").unwrap();
    assert_eq!(s.fs.held().0, 1);
    s.files_reap(&mut f, |p| p != 8);
    assert_eq!((s.fs.held().0, f.open.len()), (0, 0));
    s.fs.touch(&s.cred(), "/home/alice/film").unwrap();
    s.fs.write_file(&s.cred(), "/home/alice/film", &film, false).unwrap();
    let r = s.file_open(&mut f, 9, "/home/alice/film", "r").unwrap();
    s.fs.lock(1000);
    let e = s.file_read(&mut f, 9, &id(&r), "0", "10").unwrap_err();
    assert!(e.contains("can no longer be read"), "{e}");
}

/// The same on a disk of another system: what a program writes there goes to it as it comes, and what it reads stays.
#[test]
fn a_long_file_on_a_stick_goes_there_in_parts() {
    let mut s = session("alice");
    s.exec("unlock 1111");
    let stick = vfs::fat::Fat::mount(vfs::MemDisk(vfs::fat::floppy_image("TRAVEL", 1)), false).unwrap();
    s.fs.mount(std::boxed::Box::new(stick), "usb0", false, vfs::Access::Everyone);
    let mut f = files::Files::default();
    let id = |line: &str| line.split(' ').nth(1).unwrap().to_string();
    let film: Vec<u8> = (0..1_300_000u32).map(|i| (i % 253) as u8).collect();
    let w = s.file_open(&mut f, 7, "/media/travel/film", "w").unwrap();
    for b in film.chunks(60_000) { s.file_write(&mut f, 7, &id(&w), b).unwrap(); }
    assert!(f.held() == 0 && s.fs.stat(&s.cred(), "/media/travel/film").is_err());
    s.file_close(&mut f, 7, &id(&w), false).unwrap();
    let r = s.file_open(&mut f, 7, "/media/travel/film", "r").unwrap();
    assert!(r.ends_with(" 1300000") && f.held() == 0, "{r}");
    let sum = text(&s.exec("sum /media/travel/film"));
    assert!(sum.contains(&crate::data::sha256_hex(&film)), "{sum}");
    s.exec("drop /media/travel/film");
    let (_, part) = s.file_read(&mut f, 7, &id(&r), "1200000", "48000").unwrap();
    assert!(part == film[1_200_000..1_248_000]);
    // No room, and one given up: nothing is left of either.
    let w = s.file_open(&mut f, 7, "/media/travel/more", "w").unwrap();
    assert!((0..40).any(|_| s.file_write(&mut f, 7, &id(&w), &film[..60_000]).is_err()));
    assert!(s.file_close(&mut f, 7, &id(&w), false).is_err());
    s.file_close(&mut f, 7, &id(&r), false).unwrap();
    let w = s.file_open(&mut f, 7, "/media/travel/more", "w").unwrap();
    for b in film.chunks(60_000) { s.file_write(&mut f, 7, &id(&w), b).unwrap(); }
    s.file_close(&mut f, 7, &id(&w), true).unwrap();
    assert!(s.fs.list(&s.cred(), "/media/travel").unwrap().is_empty());
}

/// A machine that has a server for updates.
#[derive(Default)]
struct UpdateHost { server: Option<String>, day: u8, revoked: u32, boot: Option<aurora_crypto::update::BootInfo>, auto: apppkg::updates::Auto, running: Vec<String> }
impl Host for UpdateHost {
    fn uptime_ms(&self) -> u64 { 0 }
    fn clock_text(&self) -> String { std::format!("2026-12-{:02}T14:05:00", self.day) }
    fn epoch(&self) -> u64 { 1_798_000_000 }
    fn mem(&self) -> MemInfo { MemInfo { heap_used: 0, heap_total: 0, phys: 0 } }
    fn sys(&self) -> Vec<(String, String)> { Vec::new() }
    fn boot_log(&self) -> Vec<String> { Vec::new() }
    fn signing_key(&self) -> Option<[u8; 32]> { Some(aurora_crypto::sign::public_of(&SEED)) }
    fn update_server(&self) -> Option<String> { self.server.clone() }
    fn updates_ready(&mut self) -> Result<(), String> { self.server.as_ref().map(|_| ()).ok_or(String::from("no server is set")) }
    fn updates_status(&self) -> crate::updates::Doing { crate::updates::Doing { running: true, up: true, ..Default::default() } }
    fn auto_update(&self) -> apppkg::updates::Auto { self.auto }
    fn runs(&self, program: &str) -> bool { self.running.iter().any(|r| r == program) }
    fn revocation_changed(&mut self, _: &[u8]) { self.revoked += 1; }
    fn boot_info(&self) -> Option<aurora_crypto::update::BootInfo> { self.boot }
    fn version(&self) -> &'static str { "0.9.0" }
}

/// What a server has: files by name, and a signed list of them.
struct Shelf { files: Vec<(String, Vec<u8>)>, list: Vec<u8> }
fn shelf(generation: u64, packages: &[&[u8]], deltas: &[&[u8]], revoked: Option<(u64, Vec<u8>)>) -> Shelf {
    use apppkg::updates::*;
    let item = |b: &[u8], what| Item { size: b.len() as u64, sha256: aurora_crypto::sha256(&[b]), path: String::from("x"), what };
    let mut items = Vec::new();
    let mut files = Vec::new();
    for p in packages { items.push(item(p, What::Package(apppkg::peek(p).unwrap()))); files.push(p.to_vec()); }
    for d in deltas { let h = apppkg::delta::header(d).unwrap().0; items.push(item(d, What::Delta { name: h.name, from: h.from, to: h.to })); files.push(d.to_vec()); }
    if let Some((g, b)) = revoked { items.push(item(&b, What::Revoked(g))); files.push(b); }
    let list = List { generation, made: (2026, 12, 25), until: (2026, 12, 30), items };
    let at = |i: &Item| files[list.items.iter().position(|x| x == i).unwrap()].clone();
    let text = list.text(&|i| { let b = at(i); String::from_utf8(b[6..6 + u16::from_le_bytes([b[4], b[5]]) as usize].to_vec()).unwrap() });
    Shelf { files: list.items.iter().map(|i| (i.file(), at(i))).collect(), list: sign(&SEED, None, &text) }
}
impl Shelf { fn get(&self, name: &str) -> &[u8] { &self.files.iter().find(|f| f.0 == name).unwrap_or_else(|| panic!("{name}")).1 } }

fn with_updates(server: Option<&str>) -> Session<RamDisk, UpdateHost> {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(8192), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    seed::ensure_layout(&mut fs).unwrap();
    let mut s = Session::new(fs, UpdateHost { server: server.map(String::from), day: 25, ..UpdateHost::default() }, "alice");
    s.exec("unlock 1111");
    s
}

/// What `updaterd` would do: takes the list, and everything it finds wanted. Answers what was refused.
fn fetch(s: &mut Session<RamDisk, UpdateHost>, from: &Shelf) -> Vec<String> {
    let mut wrong = Vec::new();
    if let Err(e) = s.take_update("list", &from.list) { return std::vec![e]; }
    let list = s.update_list().unwrap().clone();
    let facts = s.update_facts();
    for i in list.wanted(&facts) { if let Err(e) = s.take_update(&i.file(), from.get(&i.file())) { wrong.push(e); } }
    wrong
}

#[test]
fn updates_from_a_server_are_kept_and_installed_by_a_person() {
    let mut s = with_updates(Some("http://here/list"));
    let body: Vec<u8> = (0..60_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let mut body2 = body.clone();
    body2[30_000..30_016].copy_from_slice(b"version 1.1 code");
    let (v1, v2) = (package_body("viewer", "1.0.0", &body), package_body("viewer", "1.1.0", &body2));
    s.fs.write_file(&Cred::KERNEL, "/tmp/viewer.aap", &v1, false).unwrap();
    let t = text(&s.exec("install /tmp/viewer.aap"));
    assert!(t.contains("installed viewer 1.0.0"), "{t}");
    assert!(s.updates_changed() && !s.updates_changed());
    let f = s.update_facts();
    assert_eq!((f.server.as_str(), f.seen, f.checked, f.have, f.kept.len()), ("http://here/list", 0, 0, std::vec![("viewer".to_string(), (1, 0, 0))], 0));
    let delta = apppkg::delta::make("viewer", (1, 0, 0), (1, 1, 0), &v1, &v2).unwrap();
    let there = shelf(5, &[&v2, &package_named("paint", "1.0.0", "files.read", "")], &[&delta], None);
    // Without the list nothing is taken, nor anything it does not name.
    assert!(s.take_update("viewer-1.1.0.aap", &v2).unwrap_err().contains("does not name"));
    assert_eq!(fetch(&mut s, &there), [""; 0]);
    assert!(s.fs.stat(&Cred::KERNEL, "/Library/Updates/viewer-1.0.0-1.1.0.aad").is_ok(), "the delta was enough");
    assert!(s.take_update("viewer-1.1.0.aap", &v1).unwrap_err().contains("does not name"));
    assert_eq!(s.app_manifest("viewer").unwrap().version, (1, 0, 0), "nothing is installed by itself");
    let f = s.update_facts();
    assert_eq!((f.seen, f.checked, f.kept), (5, 1_798_000_000, std::vec!["viewer-1.0.0-1.1.0.aad".to_string()]));
    // The delta alone is an update that waits, and Software installs it.
    let r = s.software_rows().into_iter().find(|r| r.name == "viewer").unwrap();
    assert_eq!((r.update, r.version.as_str(), r.installed), (true, "1.1.0", Some(("1.0.0".to_string(), false))));
    assert_eq!(s.updates_waiting(), [("viewer".to_string(), "1.1.0".to_string())]);
    let t = Provider::pkg_install(&mut s, "viewer", false).unwrap();
    assert!(t.contains("updated viewer 1.0.0 -> 1.1.0 from a delta"), "{t}");
    assert!(s.updates_waiting().is_empty() && text(&s.exec("pkg update")).contains("everything is up to date"));
    // An older list from the same server, one that is over, and one that is not signed.
    let old = shelf(4, &[&v1], &[], None);
    assert!(s.take_update("list", &old.list).unwrap_err().contains("number 5 was there before"));
    assert!(s.take_update("list", &there.list[..there.list.len() - 1]).is_err());
    s.host.day = 31;
    assert!(s.take_update("list", &there.list).unwrap_err().contains("counted until 2026-12-30"));
    assert!(s.update_list().is_none(), "cached lists expire without a daemon poll");
    assert!(s.update_facts().seen == 5 && s.update_list().is_none());
    s.host.day = 25;
    // A power cut after writing the state but before the new list must not expose old contents.
    let new = shelf(6, &[&v1], &[], None);
    s.keep_update("state", std::format!("server http://here/list\ngeneration 6\nchecked 0\ndigest {}\n", aurora_crypto::hex(&aurora_crypto::sha256(&[&new.list]))).as_bytes()).unwrap();
    assert_eq!(s.update_facts().seen, 6);
    assert!(s.update_list().is_none());
    assert!(s.take_update("list", &there.list).unwrap_err().contains("number 6 was there before"));
    assert!(s.take_update("list", &new.list).is_ok());
    // A different signed list with the same generation is not the persisted offer.
    let other = shelf(6, &[&v2], &[], None);
    s.keep_update("list", &other.list).unwrap();
    s.update_facts();
    assert!(s.update_list().is_none());
    assert!(s.take_update("list", &new.list).is_ok());
    // Another server has its own count.
    s.host.server = Some(String::from("http://there/list"));
    assert!(s.update_list().is_none(), "old cache cannot survive a server change");
    assert_eq!((s.update_facts().seen, s.updates_checked()), (0, 0));
    assert!(s.update_list().is_none());
    assert!(s.take_update("list", &old.list).is_ok());
}

#[test]
fn a_cached_version_must_match_the_current_signed_offer() {
    let mut s = with_updates(Some("http://here/list"));
    let old = package_named("viewer", "1.0.0", "files.read", "");
    let first = package_named("viewer", "1.1.0", "files.read", "title=First\n");
    let replacement = package_named("viewer", "1.1.0", "files.read", "title=Replacement\n");
    s.fs.write_file(&Cred::KERNEL, "/tmp/viewer.aap", &old, false).unwrap();
    s.exec("install /tmp/viewer.aap");
    assert!(fetch(&mut s, &shelf(1, &[&first], &[], None)).is_empty());
    let second = shelf(2, &[&replacement], &[], None);
    s.take_update("list", &second.list).unwrap();
    s.host.auto = apppkg::updates::Auto::Programs;
    assert!(s.update_facts().kept.is_empty(), "a cache with the wrong digest must not suppress fetch");
    assert_eq!(s.install_unasked(), crate::updates::Unasked::default());
    assert!(text(&s.exec("pkg update viewer")).contains("cached file no longer matches"));
    assert_eq!(s.app_manifest("viewer").unwrap().version, (1, 0, 0));
    s.take_update("viewer-1.1.0.aap", second.get("viewer-1.1.0.aap")).unwrap();
    assert!(s.update_facts().kept.contains(&String::from("viewer-1.1.0.aap")));
    assert!(!s.install_unasked().notes.is_empty());
    assert_eq!(s.app_manifest("viewer").unwrap().title, "Replacement");
}

#[test]
fn what_a_new_version_replaces_is_dropped() {
    let mut s = with_updates(Some("http://here/list"));
    let v = |n: &str| package_named("viewer", n, "files.read", "");
    s.fs.write_file(&Cred::KERNEL, "/tmp/viewer.aap", &v("1.0.0"), false).unwrap();
    s.exec("install /tmp/viewer.aap");
    let names = |s: &mut Session<RamDisk, UpdateHost>| -> Vec<String> { let mut v: Vec<String> = s.fs.list(&Cred::KERNEL, "/Library/Updates").unwrap().into_iter().map(|l| l.name).filter(|n| n.contains(".aa")).collect(); v.sort(); v };
    assert_eq!(fetch(&mut s, &shelf(1, &[&v("1.1.0")], &[], None)), [""; 0]);
    assert_eq!(names(&mut s), ["viewer-1.1.0.aap"]);
    assert_eq!(fetch(&mut s, &shelf(2, &[&v("1.1.0"), &v("1.2.0")], &[], None)), [""; 0]);
    assert_eq!(names(&mut s), ["viewer-1.2.0.aap"]);
    assert_eq!(s.updates_waiting(), [("viewer".to_string(), "1.2.0".to_string())]);
    // A delta that does not lead there from what is installed, one whose package was altered, and a package not
    // signed by the build key, though the list names them all.
    let d = apppkg::delta::make("viewer", (1, 0, 0), (1, 3, 0), &v("1.1.0"), &v("1.3.0")).unwrap();
    let mut forged = v("1.3.0"); let n = forged.len(); forged[n - 1] ^= 1;
    let bent = apppkg::delta::make("viewer", (1, 0, 0), (1, 3, 0), &v("1.0.0"), &forged).unwrap();
    for (file, bytes, why) in [("viewer-1.0.0-1.3.0.aad", &d, "for another version"), ("viewer-1.0.0-1.3.0.aad", &bent, "signature"), ("viewer-1.3.0.aap", &forged, "signature")] {
        let there = if file.ends_with(".aad") { shelf(3, &[], &[bytes], None) } else { shelf(3, &[bytes], &[], None) };
        s.take_update("list", &there.list).unwrap();
        let e = s.take_update(file, bytes).unwrap_err();
        assert!(e.contains(why) || e.contains("signed"), "{file}: {e}");
    }
    assert_eq!(names(&mut s), ["viewer-1.2.0.aap"]);
}

#[test]
fn what_an_administrator_allowed_installs_by_itself() {
    use apppkg::updates::Auto;
    let mut s = with_updates(Some("http://here/list"));
    let v = |name: &str, n: &str, more: &str| package_named(name, n, "files.read", more);
    let put = |s: &mut Session<RamDisk, UpdateHost>, name: &str, more: &str| {
        s.fs.write_file(&Cred::KERNEL, "/tmp/p.aap", &v(name, "1.0.0", ""), false).unwrap();
        let t = text(&s.exec(&std::format!("install /tmp/p.aap {more}")));
        assert!(t.contains("installed"), "{t}");
    };
    s.exec("become admin 0000");
    for n in ["paint", "tunes", "bobs"] { put(&mut s, n, "--system"); }
    s.exec("become alice 1111");
    put(&mut s, "viewer", "");
    let version = |s: &mut Session<RamDisk, UpdateHost>, n: &str| apppkg::updates::version_text(s.app_manifest(n).unwrap().version);
    assert_eq!(fetch(&mut s, &shelf(1, &[&v("viewer", "1.1.0", ""), &v("tunes", "1.1.0", "title=Tunes\n"), &v("paint", "1.1.0", "requires=colours\n"), &v("bobs", "1.1.0", ""), &v("other", "3.0.0", "")], &[], None)), [""; 0]);
    // Nobody allowed it.
    assert_eq!(s.install_unasked(), crate::updates::Unasked::default());
    // Programs for everyone and her own, though she is no administrator; not what runs, and nothing that is new here.
    s.host.auto = Auto::Programs;
    s.host.running.push("viewer".into());
    let r = s.install_unasked();
    assert_eq!((version(&mut s, "tunes"), version(&mut s, "bobs"), version(&mut s, "viewer"), version(&mut s, "paint")), ("1.1.0".into(), "1.1.0".into(), "1.0.0".into(), "1.0.0".into()));
    assert_eq!(r.busy, ["viewer"]);
    assert_eq!(r.notes, [("Updated".into(), "bobs 1.1.0, tunes 1.1.0".into(), false), ("paint 1.1.0 not installed".into(), "it needs colours, which is not installed".into(), true)]);
    assert!(s.find_bundle("colours").is_none() && s.find_bundle("other").is_none());
    let t = text(&s.exec("pkg history"));
    assert!(t.contains("by itself  update  tunes 1.1.0  ok"), "{t}");
    // What went wrong is said once. She may still not do it herself.
    assert_eq!(s.install_unasked(), crate::updates::Unasked { busy: std::vec!["viewer".into()], ..Default::default() });
    assert!(text(&s.exec("pkg update paint")).contains("by the admin") && !s.may_renew() && s.by() == "alice");
    // The program ended.
    s.host.running.clear();
    assert_eq!(s.install_unasked().notes, [("Updated".into(), "viewer 1.1.0".into(), false)]);
    // Who goes back from a version stays there, until there is one after it.
    s.rollback_package("viewer").unwrap();
    assert_eq!((s.install_unasked(), version(&mut s, "viewer")), (crate::updates::Unasked::default(), "1.0.0".into()));
    assert_eq!(fetch(&mut s, &shelf(2, &[&v("viewer", "1.2.0", "")], &[], None)), [""; 0]);
    // The server withdrew it before it was installed.
    s.take_update("list", &shelf(3, &[&v("viewer", "1.1.0", "")], &[], None).list).unwrap();
    assert_eq!(s.install_unasked(), crate::updates::Unasked::default());
    s.take_update("list", &shelf(4, &[&v("viewer", "1.2.0", "")], &[], None).list).unwrap();
    assert_eq!((s.install_unasked().notes.len(), version(&mut s, "viewer")), (1, "1.2.0".into()));
    // Without a server, or when the list is over, nothing changes any more.
    assert_eq!(fetch(&mut s, &shelf(5, &[&v("viewer", "1.3.0", "")], &[], None)), [""; 0]);
    s.host.server = None;
    s.update_facts();
    assert_eq!(s.install_unasked(), crate::updates::Unasked::default());
    let t = text(&s.exec("pkg check"));
    assert!(t.contains("install  programs by themselves"), "{t}");
}

#[test]
fn a_program_only_the_server_has_is_fetched_and_installed() {
    let mut s = with_updates(None);
    let there = shelf(1, &[&package_named("paint", "1.0.0", "files.read", "requires=colours\n"), &package_named("colours", "2.0.0", "files.read", ""), &package_named("greet", "1.0.0", "files.read", "kind=tool\n"), &package_named("lost", "1.0.0", "files.read", "requires=nowhere\n")], &[], None);
    assert!(text(&s.exec("pkg install paint")).contains("paint"), "no server");
    assert!(!s.updates_changed());
    s.host.server = Some(String::from("http://here/list"));
    s.updates_changed();
    assert_eq!(fetch(&mut s, &there), [""; 0]);
    // Software lists what the server has, but not what cannot be installed.
    let rows = |s: &mut Session<RamDisk, UpdateHost>| -> Vec<(String, bool, bool)> { s.software_rows().into_iter().map(|r| (r.name, r.away > 0, r.coming)).collect() };
    assert_eq!(rows(&mut s), [("colours".to_string(), true, false), ("greet".to_string(), true, false), ("paint".to_string(), true, false)]);
    let (paint, colours) = (there.get("paint-1.0.0.aap").len(), there.get("colours-2.0.0.aap").len());
    let row = s.software_rows().pop().unwrap();
    assert_eq!((row.away as usize, row.source.as_str()), (paint + colours, "here"));
    assert_eq!(s.update_note().unwrap(), aurora_gfx::provider::UpdateNote { server: "here".into(), state: "asked just now".into(), trouble: false, auto: "off".into() });
    let t = text(&s.exec("pkg install paint"));
    assert!(t.contains("paint 1.0.0 is being fetched") && s.updates_changed(), "{t}");
    assert_eq!(rows(&mut s)[2], ("paint".to_string(), true, true));
    assert!(text(&s.exec("pkg install paint --system")).contains("only the admin can install for everyone"));
    assert!(text(&s.exec("pkg install greet")).contains("only the admin can install command-line tools"));
    let t = text(&s.exec("pkg install lost"));
    assert!(t.contains("lost is not available"), "{t}");
    assert!(text(&s.exec("pkg install viewer")).contains("viewer"));
    assert_eq!(s.update_facts().asked, ["paint"]);
    assert_eq!(fetch(&mut s, &there), [""; 0]);
    let notes = s.finish_asked("");
    assert_eq!(notes.len(), 1);
    assert!(notes[0].0 == "Installed" && notes[0].1.contains("colours 2.0.0, paint 1.0.0") && !notes[0].2, "{notes:?}");
    assert_eq!((s.app_manifest("paint").unwrap().version, s.update_facts().asked.len()), ((1, 0, 0), 0));
    // One that did not come.
    s.exec("become admin 0000");
    assert!(text(&s.exec("pkg install greet")).contains("is being fetched"));
    let notes = s.finish_asked("greet 1.0.0: it does not answer");
    assert!(notes[0].0 == "greet not installed" && notes[0].1.contains("does not answer") && notes[0].2, "{notes:?}");
    // Asked for by somebody who is not there now: kept for them.
    assert!(text(&s.exec("pkg install greet")).contains("is being fetched"));
    s.exec("become alice 1111");
    assert!(s.finish_asked("").is_empty());
    assert_eq!(s.update_facts().asked, ["greet"]);
}

#[test]
fn a_revocation_list_comes_with_the_updates() {
    let mut s = with_updates(Some("http://here/list"));
    let v = |n: &str| package_named("viewer", n, "files.read", "");
    s.fs.write_file(&Cred::KERNEL, "/tmp/viewer.aap", &v("1.0.0"), false).unwrap();
    s.exec("install /tmp/viewer.aap");
    let signed = |g: u64| aurora_crypto::sign::sign_program(&SEED, apppkg::REVOCATION_NAME, std::format!("aurora-revocation 1\ngeneration {g}\npackage viewer 1.1.0\n").as_bytes());
    // The daemon cannot bypass an announced revocation by offering the package first.
    let first = shelf(1, &[&v("1.1.0")], &[], Some((3, signed(3))));
    s.take_update("list", &first.list).unwrap();
    assert!(s.take_update("viewer-1.1.0.aap", first.get("viewer-1.1.0.aap")).unwrap_err().contains("revocation list 3 must be installed"));
    // The revoked version is not kept, though the server still has it.
    let wrong = fetch(&mut s, &first);
    assert!(wrong.len() == 1 && wrong[0].contains("viewer 1.1.0 is revoked"), "{wrong:?}");
    assert_eq!((s.revocation.as_ref().unwrap().generation, s.host.revoked, s.update_facts().revoked), (3, 1, 3));
    // An older one under a higher number in the list does not go in.
    let there = shelf(2, &[], &[], Some((9, signed(2))));
    s.take_update("list", &there.list).unwrap();
    assert!(s.take_update("revoked", there.get("revoked")).unwrap_err().contains("generation does not match"));
    let stale = shelf(3, &[], &[], Some((2, signed(2))));
    s.take_update("list", &stale.list).unwrap();
    assert!(s.take_update("revoked", stale.get("revoked")).unwrap_err().contains("only move forward"));
}

/// A boot partition of `room` bytes, with its files by path. Another handle on it is what the boot selector sees.
#[derive(Clone, Default)]
struct Part { files: std::rc::Rc<core::cell::RefCell<std::collections::BTreeMap<String, Vec<u8>>>>, room: u64 }
impl Part {
    fn names(&self) -> Vec<String> { self.files.borrow().keys().filter(|k| k.as_str() != vfs::BOOT_VOLUME_MARKER).map(|k| k.rsplit('/').next().unwrap().to_string()).collect() }
    fn mount_bound(&self, s: &mut Session<RamDisk, UpdateHost>) {
        self.files.borrow_mut().insert(vfs::BOOT_VOLUME_MARKER.into(), std::vec![42; 32]);
        s.fs.mount(std::boxed::Box::new(self.clone()), "sata1p1", true, vfs::Access::Admin);
        s.fs.bind_boot_slots([42; 32]).unwrap();
    }
    fn get(&self, n: &str) -> Vec<u8> { self.files.borrow()[&format!("/aurora/slots/{n}")].clone() }
    fn put(&self, n: &str, d: &[u8]) { self.files.borrow_mut().insert(format!("/aurora/slots/{n}"), d.to_vec()); }
    fn used(&self) -> u64 { self.files.borrow().values().map(|f| f.len() as u64).sum() }
}
impl vfs::Volume for Part {
    fn fs_name(&self) -> &'static str { "FAT32" }
    fn label(&self) -> String { String::from("EFI") }
    fn serial(&self) -> u32 { 1 }
    fn capacity(&self) -> (u64, u64) { (self.room, self.room - self.used()) }
    fn list(&mut self, _: &str) -> aurafs::Result<Vec<vfs::Entry>> { Ok(Vec::new()) }
    fn stat(&mut self, p: &str) -> aurafs::Result<vfs::Entry> {
        if p == "/aurora/slots" { return Ok(vfs::Entry { name: String::from("slots"), dir: true, size: 0, mtime: 0 }); }
        self.files.borrow().get(p).map(|f| vfs::Entry { name: p.to_string(), dir: false, size: f.len() as u64, mtime: 0 }).ok_or(FsError::NotFound)
    }
    fn read(&mut self, p: &str) -> aurafs::Result<Vec<u8>> { self.files.borrow().get(p).cloned().ok_or(FsError::NotFound) }
    fn hold(&mut self, p: &str) -> aurafs::Result<(u32, u64)> {
        let id = match p { "/aurora/slots/a.efi" => 1, "/aurora/slots/b.efi" => 2, _ => return Err(FsError::Denied) };
        Ok((id, self.stat(p)?.size))
    }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> aurafs::Result<Vec<u8>> {
        let p = match id { 1 => "/aurora/slots/a.efi", 2 => "/aurora/slots/b.efi", _ => return Err(FsError::NotFound) };
        let f = self.files.borrow();
        let data = f.get(p).ok_or(FsError::NotFound)?;
        let at = usize::try_from(off).map_err(|_| FsError::Corrupt)?;
        let end = at.checked_add(len).ok_or(FsError::Corrupt)?;
        data.get(at..end).map(|b| b.to_vec()).ok_or(FsError::Corrupt)
    }
    fn write(&mut self, p: &str, d: &[u8], append: bool) -> aurafs::Result<()> {
        if self.used() + d.len() as u64 > self.room { return Err(FsError::NoSpace); }
        let mut f = self.files.borrow_mut();
        let f = f.entry(p.to_string()).or_default();
        if !append { f.clear(); }
        f.extend_from_slice(d);
        Ok(())
    }
    fn make_dir(&mut self, _: &str) -> aurafs::Result<()> { Err(FsError::Denied) }
    fn remove(&mut self, p: &str) -> aurafs::Result<()> { self.files.borrow_mut().remove(p).map(|_| ()).ok_or(FsError::NotFound) }
    fn rename(&mut self, _: &str, _: &str) -> aurafs::Result<()> { Err(FsError::Denied) }
    fn sync(&mut self) -> aurafs::Result<()> { Ok(()) }
}

const PIECE: usize = 1000;
/// What `updaterd` does with a system: hands it on in pieces, up to `most` of them.
fn bring_system(s: &mut Session<RamDisk, UpdateHost>, generation: u64, image: &[u8], most: usize) -> Result<Option<String>, String> {
    let mut last = None;
    for (k, p) in image.chunks(PIECE).enumerate().take(most) { last = s.take_system(&format!("system-{generation}"), (k * PIECE) as u64, image.len() as u64, p)?; }
    Ok(last)
}

#[test]
fn a_newer_system_goes_into_the_other_slot() {
    use apppkg::updates::*;
    use aurora_crypto::update::{self, BootInfo, Compat, Other, Slot};
    let part = Part { room: 2 << 20, ..Part::default() };
    part.put("a.efi", b"the one that runs");
    part.put("a.man", b"its manifest");
    let key = aurora_crypto::sign::public_of(&SEED);
    let info = BootInfo { slot: Slot::A, trial: false, generation: 3, floor: 3, other: Other::Free, fell_back: false, key };
    let compat = Compat { abi_major: 1, abi_minor: sysabi::ABI_MINOR as u16, fs_min: 1, fs_max: aurafs::VERSION as u16 };
    let image = |g: u64| (0..40_500u32).map(|i| (i as u64 * g) as u8).collect::<Vec<u8>>();
    // The list: 4 as it should be, 5 signed by someone else, 6 for older disks, 8 as it should be, 99 too far ahead.
    let items = [(4, SEED, 1), (5, [77; 32], 1), (6, SEED, 2), (8, SEED, 1), (99, SEED, 1)].map(|(g, seed, oldest)| {
        let (b, version) = (image(g), (0, 9, g as u16));
        let m = update::sign_manifest_v2(&seed, g, &b, Compat { fs_min: oldest, ..compat }).unwrap();
        let sha256 = aurora_crypto::sha256(&[&b]);
        Item { size: b.len() as u64, sha256, path: String::from("x"), what: What::System(System::new(version, &m, b.len() as u64, &sha256).unwrap()) }
    });
    let list = List { generation: 1, made: (2026, 12, 25), until: (2026, 12, 30), items: items.to_vec() };
    let list = sign(&SEED, None, &list.text(&|_| String::new()));
    let start = |boot: BootInfo, who: &str| {
        let mut s = with_updates(Some("https://here/list"));
        s.host.boot = Some(boot);
        s.exec(who);
        s.take_update("list", &list).unwrap();
        s
    };
    let mount = |s: &mut Session<RamDisk, UpdateHost>| part.mount_bound(s);
    let mut s = start(info, "become admin 0000");
    assert_eq!(s.update_facts().system, None, "no boot partition yet");
    s.updates_changed();
    mount(&mut s);
    assert!(s.updates_changed(), "the daemon hears of the slots");
    assert!(!s.updates_changed());
    assert_eq!(s.update_facts().system, Some((3, 67)));
    // What cannot follow this system never touches the slot, and what is not right does not stay there.
    part.put("b.efi", b"old");
    part.put("b.man", b"old");
    for (g, why) in [(5, "not signed by the key"), (6, "volume format"), (99, "too far ahead"), (7, "does not name")] {
        let e = bring_system(&mut s, g, &image(g), 99).unwrap_err();
        assert!(e.contains(why), "{g}: {e}");
    }
    assert_eq!(part.names(), ["a.efi", "a.man", "b.efi", "b.man"]);
    let mut bad = image(4);
    bad[40_000] ^= 1;
    assert!(bring_system(&mut s, 4, &bad, 99).unwrap_err().contains("not the one its manifest names"));
    assert_eq!(part.names(), ["a.efi", "a.man"]);
    // Cut off in the middle: nothing would start it, and it begins anew.
    assert_eq!(bring_system(&mut s, 4, &image(4), 7), Ok(None));
    assert_eq!((part.names(), part.get("b.efi").len()), (std::vec!["a.efi".into(), "a.man".into(), "b.efi".into()], 7 * PIECE));
    assert!(s.system_row().unwrap().summary.contains("0.9.4 is on its way"));
    assert!(s.take_system("system-4", 9000, 40_500, &[0; PIECE]).unwrap_err().contains("in order"));
    assert_eq!(part.names(), ["a.efi", "a.man"]);
    // A second stream of the same size cannot supply pieces to the first.
    assert_eq!(bring_system(&mut s, 4, &image(4), 1), Ok(None));
    assert!(s.take_system("system-8", PIECE as u64, 40_500, &[0; PIECE]).unwrap_err().contains("in order"));
    assert_eq!(part.names(), ["a.efi", "a.man"]);
    let done = bring_system(&mut s, 4, &image(4), 99).unwrap().unwrap();
    assert_eq!(done, "AuroraOS 0.9.4 (generation 4) is here, in slot B");
    assert_eq!((part.names(), part.get("b.efi")), (std::vec!["a.efi".into(), "a.man".into(), "b.efi".into(), "next.man".into()], image(4)));
    assert_eq!(s.update_facts().system, Some((4, 67)));
    // Another start finds it. Only an administrator installs it, and may think again.
    let mut s = start(info, "become alice 1111");
    mount(&mut s);
    let r = s.system_row().unwrap();
    assert!(!r.update && r.summary.contains("0.9.4 is ready. An administrator can"), "{}", r.summary);
    assert!(s.install_system().unwrap_err().contains("only the admin"));
    s.exec("become admin 0000");
    assert!(s.updates_waiting().contains(&(String::from("AuroraOS"), String::from("0.9.4"))));
    let mut corrupt = image(4);
    corrupt[0] ^= 1;
    part.put("b.efi", &corrupt);
    assert!(s.install_system().unwrap_err().contains("stored boot image"));
    assert_eq!(part.names(), ["a.efi", "a.man"]);
    bring_system(&mut s, 4, &image(4), 99).unwrap().unwrap();
    let r = s.exec("pkg update system").lines.join("\n");
    assert!(r.contains("AuroraOS 0.9.4 starts at the next restart, on trial first") && r.contains("goes back to 0.9.0"), "{r}");
    assert_eq!(part.names(), ["a.efi", "a.man", "b.efi", "b.man"]);
    assert_eq!(update::verify_manifest(&key, &part.get("b.man"), &part.get("b.efi")).unwrap().generation(), 4);
    assert_eq!(s.update_facts().system, None);
    assert!(bring_system(&mut s, 8, &image(8), 1).unwrap_err().contains("starts next"));
    let r = s.system_row().unwrap();
    assert!((r.waits, r.update, &*r.version, &*r.previous) == (true, false, "0.9.4", "0.9.0"), "{r:?}");
    assert!(s.exec("pkg rollback system").lines[0].contains("AuroraOS 0.9.0 stays"));
    assert_eq!(part.names(), ["a.efi", "a.man", "b.efi", "next.man"]);
    // A newer one takes its place.
    assert!(bring_system(&mut s, 8, &image(8), 99).unwrap().is_some());
    assert!(s.exec("pkg update").lines.join("\n").contains("0.9.8 starts at the next restart"));
    // By itself, if an administrator chose so for all, whoever is here; what one took back stays away until a newer one comes.
    let mut a = start(info, "become admin 0000");
    Part { room: 2 << 20, ..Part::default() }.mount_bound(&mut a);
    bring_system(&mut a, 4, &image(4), 99).unwrap().unwrap();
    a.exec("become alice 1111");
    a.host.auto = Auto::Programs;
    assert_eq!(a.install_unasked(), crate::updates::Unasked::default());
    a.host.auto = Auto::All;
    let r = a.install_unasked();
    assert!(r.notes.len() == 1 && r.notes[0].0 == "Installed" && r.notes[0].1.contains("0.9.4 starts at the next restart, on trial first"), "{r:?}");
    assert_eq!(a.install_unasked(), crate::updates::Unasked::default());
    a.exec("become admin 0000");
    a.keep_system().unwrap();
    assert_eq!(a.install_unasked(), crate::updates::Unasked::default());
    assert!(a.system_row().unwrap().update, "a person still can");
    bring_system(&mut a, 8, &image(8), 99).unwrap().unwrap();
    assert!(a.install_unasked().notes[0].1.contains("0.9.8 starts"));
    // On trial nothing changes: slot A is the way back.
    let mut t = start(BootInfo { slot: Slot::B, trial: true, generation: 8, ..info }, "become admin 0000");
    mount(&mut t);
    assert_eq!(t.update_facts().system, None);
    assert!(t.install_system().unwrap_err().contains("on trial") && bring_system(&mut t, 8, &image(8), 1).is_err());
    assert_eq!(t.system_news().unwrap().0, "AuroraOS 0.9.0 runs for the first time");
    // It did not prove itself: said once, and not taken again; there is nothing between 8 and what comes later.
    let mut f = start(BootInfo { other: Other::Refused(8), fell_back: true, ..info }, "become admin 0000");
    mount(&mut f);
    assert_eq!(f.update_facts().system, Some((8, 67)));
    let n = f.system_news().unwrap();
    assert!(n.2 && n.1.contains("did not run well, so 0.9.0 was kept"), "{n:?}");
    assert_eq!(f.system_news(), None);
    assert!(bring_system(&mut f, 8, &image(8), 1).unwrap_err().contains("already"));
    // The selector found another image beside the manifest: it is fetched again.
    let mut d = start(BootInfo { other: Other::Damaged, ..info }, "become admin 0000");
    mount(&mut d);
    assert_eq!(d.update_facts().system, Some((3, 67)));
    assert!(bring_system(&mut d, 8, &image(8), 99).unwrap().is_some());
    assert_eq!(part.names(), ["a.efi", "a.man", "b.efi", "next.man"]);
    // No room, and no selector.
    let mut s = start(info, "become admin 0000");
    let small = Part { room: 100_000, ..Part::default() };
    small.mount_bound(&mut s);
    assert!(bring_system(&mut s, 4, &image(4), 99).unwrap_err().contains("no room"));
    assert!(small.names().is_empty());
    s.host.boot = None;
    assert!(s.exec("pkg check").lines.join("\n").contains("starts without the boot selector"));
    assert!(s.system_row().is_none() && s.install_system().is_err());
}

/// Which windows are open is kept in a file of the person's own, and only while they want them opened again.
#[test]
fn windows_open_again_if_the_person_wants_it() {
    let mut s = session("alice");
    s.exec("unlock 1111");
    let r = s.exec("wins reopen on");
    assert!(r.effects.contains(&Effect::Look("reopen".into(), "on".into())), "{:?}", r.effects);
    assert!(text(&s.exec("read ~/.aura-prefs")).contains("reopen on"));
    for bad in ["wins reopen", "wins reopen maybe", "wins on"] { let r = s.exec(bad); assert!(r.effects.is_empty() && text(&r).contains("usage: wins [reopen on|off]"), "{bad}"); }
    assert_eq!(s.exec("wins").effects, [Effect::Windows]);
    s.keep_windows("desk 0\n0 + . 1 2 300 400 own Files\t/home/alice/Taxes\n").unwrap();
    assert!(text(&s.exec("read ~/.aura-windows")).contains("Taxes"));
    let st = s.fs.stat(&s.cred(), "/home/alice/.aura-windows").unwrap();
    assert_eq!(st.sphere, Sphere::Private);
    s.keep_windows("").unwrap();
    assert!(s.fs.stat(&s.cred(), "/home/alice/.aura-windows").is_err());
    // Nothing there to forget.
    s.keep_windows("").unwrap();
}

/// A document over 4 MiB is held for the print service, and none stays held that is not printed.
#[test]
fn long_documents_are_held_until_they_are_printed() {
    users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
    let mut fs = AuraFs::format(RamDisk::new(8192), "Aurora Disk", 1, 1).unwrap();
    seed::populate_fixture(&mut fs).unwrap();
    let host = PrintHost { jobs: Vec::new(), pins: Vec::new(), how: Vec::new(), checks: Vec::new(), status: Vec::new(), long: Vec::new(), no_long: false };
    let mut s = Session::new(fs, host, "alice");
    s.fs.write_file(&Cred::KERNEL, printers::FILE, b"office\tipp://10.0.0.5/ipp/print\nsafe\tipps://10.0.0.6/ipp/print\n", false).unwrap();
    let c = s.cred();
    let photo: Vec<u8> = (0..5u32 << 20).map(|i| (i / 7) as u8).collect();
    s.fs.write_file(&c, "/public/photo.jpg", &photo, false).unwrap();
    // It is read as it was when it was printed, whatever becomes of the file.
    assert!(text(&s.exec("print /public/photo.jpg")).contains("job 1 for 'office' (5242880 bytes, image/jpeg)"));
    s.fs.write_file(&c, "/public/photo.jpg", b"another", false).unwrap();
    let Some(Document::Held(h)) = s.host.long.pop() else { panic!("it was not held") };
    assert_eq!(s.fs.held_read(&h, 3 << 20, 1000).unwrap(), photo[3 << 20..][..1000]);
    s.fs.release(h);
    // Refused for one reason or another: nothing stays held. (The parallel port takes no long ones; `safe` is not trusted.)
    s.fs.write_file(&c, "/public/photo.jpg", &photo, false).unwrap();
    for (on, why) in [("lpt", "larger than 4.0 MiB"), ("safe", "not trusted yet"), ("office copies 9", "cannot do that")] {
        s.host.status = std::vec!["  can ipp://10.0.0.5/ipp/print copies=1 sides=one-sided papers=iso_a4_210x297mm".into()];
        let r = text(&s.exec(&format!("print /public/photo.jpg on {on}")));
        assert!(r.contains(why), "{on}: {r}");
        assert_eq!(s.fs.held(), (0, 0), "{on}");
    }
    // What the service does not take comes back to the kernel.
    s.host.status.clear();
    s.host.no_long = true;
    assert!(text(&s.exec("print /public/photo.jpg on office")).contains("too many long documents"));
    let Some(Document::Held(h)) = s.host.long.pop() else { panic!("it was not held") };
    s.fs.release(h);
    assert_eq!(s.host.jobs.len(), 1);
}
