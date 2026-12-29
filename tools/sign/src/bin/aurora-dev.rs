//! aurora-dev: third-party developer keys, certificates and packages.
//!
//!   aurora-dev new     <folder> <name> [title...]
//!       Begins an app: a project of its own, anywhere, that `cargo build --release` builds with this checkout's SDK.
//!   aurora-dev keygen  <dev-dir>
//!       Makes a developer key: `<dev-dir>/developer.key` (secret, mode 0600) and `developer.pub`.
//!   aurora-dev certify <build-key-dir> <id> <developer.pub> <permissions> <out.cert> [display name...]
//!       Run by whoever holds the AuroraOS build key: certifies the developer key for packages named
//!       `<id>-...` that declare at most <permissions> (a comma list, or `none`).
//!   aurora-dev sign    <dev-dir> <cert> <manifest> <elf> [out.aap] [--root <signing.pub>]
//!       Run by the developer: builds the package, signs it with the developer key and attaches the
//!       certificate. With --root the result is checked exactly as AuroraOS will check it.
//!   aurora-dev inspect <file.aap> [--root <signing.pub>] [--on YYYY-MM-DD]
//!       Shows what a package holds and who signed it; with --root, whether AuroraOS would accept it (and on
//!       a given day, for certificate end dates). Exits 1 when it would be refused.
use apppkg::developer::{self, Cert};
use aurora_crypto::sign;
use std::{fs, io::{Read, Write}, path::Path, process::exit};

/// What a new app begins with: the versions of the libraries, the flags and the program the SDK is tested with.
const LOCK: &str = include_str!("../../../../apps/Cargo.lock");
const FLAGS: &str = include_str!("../../../../apps/aurora.toml");
const STARTER: &str = include_str!("../../../../userland/sdk/template/app.rs");

fn die(m: impl std::fmt::Display) -> ! { eprintln!("aurora-dev: {}", m); exit(1) }

fn read_secret(path: &Path) -> [u8; 32] {
    let mut f = fs::File::open(path).unwrap_or_else(|e| die(format!("{}: {}", path.display(), e)));
    let meta = f.metadata().unwrap_or_else(|e| die(e));
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; if meta.permissions().mode() & 0o077 != 0 { die(format!("{} is accessible to group or others", path.display())); } }
    if meta.len() != 32 { die(format!("{}: expected a 32-byte key", path.display())); }
    let mut seed = [0u8; 32];
    f.read_exact(&mut seed).unwrap_or_else(|e| die(e));
    seed
}

fn read_pub(path: &str) -> [u8; 32] {
    let b = fs::read(path).unwrap_or_else(|e| die(format!("{}: {}", path, e)));
    b.as_slice().try_into().unwrap_or_else(|_| die(format!("{}: expected a 32-byte public key", path)))
}

fn usage() -> ! {
    eprintln!("usage: aurora-dev new <folder> <name> [title...]\n       aurora-dev keygen <dev-dir>\n       aurora-dev certify <build-key-dir> <id> <developer.pub> <permissions> <out.cert> [--expires YYYY-MM-DD] [name...]\n       aurora-dev sign <dev-dir> <cert> <manifest> <elf> [out.aap] [--root <signing.pub>]\n       aurora-dev inspect <file.aap> [--root <signing.pub>] [--on YYYY-MM-DD]");
    exit(2)
}

/// Makes the files of a new app. Nothing that is there is touched.
fn begin(dir: &Path, name: &str, title: &str) -> Result<(), String> {
    let title = if title.is_empty() { name.chars().take(1).flat_map(char::to_uppercase).chain(name.chars().skip(1)).collect() } else { title.to_string() };
    let manifest = format!("name={name}\nversion=1.0.0\nabi=1\ntitle={title}\nsummary=Greets whoever is named\nsandbox=app\n");
    apppkg::parse_manifest(manifest.as_bytes())?;
    if !name.starts_with(|c: char| c.is_ascii_lowercase()) { return Err("the name must start with a letter".into()); }
    if title.contains(['"', '\\', '{', '}']) { return Err("the title cannot have quotes, braces or backslashes".into()); }
    let sdk = fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../../userland/sdk")).map_err(|e| format!("the SDK is not where this program was built: {e}"))?;
    let sdk = sdk.to_str().filter(|p| !p.contains(['"', '\\'])).ok_or("the SDK is in a folder whose name cannot be written into a project")?;
    if fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) { return Err(format!("{} is not empty", dir.display())); }
    let cargo = format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\n[dependencies]\naurora-sdk = {{ path = \"{sdk}\" }}\n\n[profile.release]\npanic = \"abort\"\nopt-level = \"s\"\nlto = true\n\n# A project of its own, whatever folder it is in.\n[workspace]\n");
    let flags = FLAGS.split_once("[build]").map(|(_, f)| format!("# What an AuroraOS program is built for and with.\n[build]{f}")).ok_or("no flags")?;
    let program = STARTER.replace("Starter", &title.replace(|c: char| !c.is_alphanumeric(), "")).replace(&format!("\"{}\"", title.replace(|c: char| !c.is_alphanumeric(), "")), &format!("\"{title}\""));
    let files = [("Cargo.toml", cargo.as_str()), ("Cargo.lock", LOCK), (".cargo/config.toml", &flags), ("src/main.rs", &program), ("app.manifest", &manifest),
        ("rust-toolchain.toml", "[toolchain]\nchannel = \"nightly\"\ncomponents = [\"rust-src\"]\n"), (".gitignore", "target/\n*.aap\ndeveloper.key\n")];
    for (path, text) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap_or(dir)).and_then(|_| fs::write(&p, text)).map_err(|e| format!("{}: {}", p.display(), e))?;
    }
    Ok(())
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("new") if a.len() >= 4 => {
            begin(Path::new(&a[2]), &a[3], &a[4..].join(" ")).unwrap_or_else(|e| die(e));
            println!("aurora-dev: {} begun in {}\n  build    cargo build --release\n  program  target/x86_64-unknown-none/release/{}\n  next     aurora-dev sign (docs/DEVELOPERS.md)", a[3], a[2], a[3]);
        }
        Some("keygen") if a.len() == 3 => {
            let dir = Path::new(&a[2]);
            fs::create_dir_all(dir).unwrap_or_else(|e| die(e));
            let mut seed = [0u8; 32];
            fs::File::open("/dev/urandom").and_then(|mut r| r.read_exact(&mut seed)).unwrap_or_else(|e| die(e));
            let mut o = fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            { use std::os::unix::fs::OpenOptionsExt; o.mode(0o600); }
            let kp = dir.join("developer.key");
            let mut f = o.open(&kp).unwrap_or_else(|e| die(format!("{}: {} (an existing key is never replaced)", kp.display(), e)));
            f.write_all(&seed).and_then(|_| f.sync_all()).unwrap_or_else(|e| die(e));
            let pk = sign::public_of(&seed);
            fs::write(dir.join("developer.pub"), pk).unwrap_or_else(|e| die(e));
            println!("aurora-dev: developer key {} written to {}; send developer.pub to be certified", sign::fingerprint(&pk), dir.display());
        }
        Some("certify") if a.len() >= 7 => {
            let mut a = a.clone();
            let expires = match a.iter().position(|s| s == "--expires") {
                Some(i) if i >= 7 => {
                    let d = a.get(i + 1).and_then(|v| developer::parse_date(v).filter(|_| v.len() == 10)).unwrap_or_else(|| die("--expires needs YYYY-MM-DD"));
                    a.drain(i..i + 2);
                    Some(d)
                }
                Some(_) => usage(),
                None => None,
            };
            let root = read_secret(&Path::new(&a[2]).join("signing.key"));
            let perms = if a[5] == "none" { apppkg::Perms::NONE } else { apppkg::Perms::parse_list(&a[5]).unwrap_or_else(|| die("unknown permission")) };
            let cert = Cert { id: a[3].clone(), name: a[7..].join(" "), key: read_pub(&a[4]), perms, expires };
            let text = cert.text();
            Cert::parse(text.as_bytes()).unwrap_or_else(|e| die(e));
            let signed = developer::certify(&root, &cert);
            developer::open_cert(&sign::public_of(&root), &signed).unwrap_or_else(|e| die(e));
            fs::write(&a[6], &signed).unwrap_or_else(|e| die(e));
            println!("aurora-dev: certified developer {} (key {}) for packages {}-... declaring at most {}{}; written to {}",
                cert.id, sign::fingerprint(&cert.key), cert.id, perms.list(),
                expires.map_or(String::new(), |d| format!(", until {}", developer::date_text(d))), a[6]);
        }
        Some("sign") if a.len() >= 6 => {
            let mut rest: Vec<&String> = a[6..].iter().collect();
            let root = match rest.iter().position(|s| *s == "--root") {
                Some(i) => { let p = rest.get(i + 1).unwrap_or_else(|| usage()).to_string(); rest.drain(i..i + 2); Some(read_pub(&p)) }
                None => None,
            };
            let seed = read_secret(&Path::new(&a[2]).join("developer.key"));
            let signed_cert = fs::read(&a[3]).unwrap_or_else(|e| die(format!("{}: {}", a[3], e)));
            let cert = Cert::parse(sign::verify_program(&[0; 32], developer::CERT_NAME, &signed_cert).1).unwrap_or_else(|e| die(e));
            if cert.key != sign::public_of(&seed) { die("this certificate is for another developer key"); }
            let manifest = fs::read_to_string(&a[4]).unwrap_or_else(|e| die(format!("{}: {}", a[4], e)));
            let elf = fs::read(&a[5]).unwrap_or_else(|e| die(format!("{}: {}", a[5], e)));
            let m = apppkg::parse_manifest(manifest.as_bytes()).unwrap_or_else(|e| die(e));
            let body = apppkg::build(&manifest, &elf).unwrap_or_else(|e| die(e));
            let file = developer::sign_package(&seed, &signed_cert, &m.name, &body);
            match root {
                Some(r) => { apppkg::open(&r, &file).unwrap_or_else(|e| die(e)); }
                None => {
                    // Without the build key's public half, check what does not need it.
                    let own = m.name.strip_prefix(cert.id.as_str()).is_some_and(|r| r.len() > 1 && r.starts_with('-'));
                    if !own { die(format!("the package must be named {}-...", cert.id)); }
                    if !cert.perms.contains(m.perms) { die(format!("the certificate allows at most {}", cert.perms.list())); }
                    if m.sandbox == apppkg::Sandbox::None { die("the manifest must declare a sandbox"); }
                }
            }
            let out = rest.first().map(|s| s.to_string()).unwrap_or_else(|| format!("{}.aap", m.name));
            fs::write(&out, &file).unwrap_or_else(|e| die(e));
            println!("aurora-dev: {} {} signed by developer {} ({} bytes) written to {}", m.name, m.version_text(), cert.id, file.len(), out);
        }
        Some("inspect") if a.len() >= 3 => {
            let mut rest: Vec<String> = a[3..].to_vec();
            let mut opt = |name: &str| -> Option<String> {
                let i = rest.iter().position(|s| s == name)?;
                let v = rest.get(i + 1).cloned().unwrap_or_else(|| usage());
                rest.drain(i..i + 2);
                Some(v)
            };
            let root = opt("--root").map(|p| read_pub(&p));
            let on = opt("--on").map(|d| developer::parse_date(&d).filter(|_| d.len() == 10).unwrap_or_else(|| die("--on needs YYYY-MM-DD")));
            if !rest.is_empty() { usage(); }
            let file = fs::read(&a[2]).unwrap_or_else(|e| die(format!("{}: {}", a[2], e)));
            println!("file        {} ({} bytes)", a[2], file.len());
            println!("sha256      {}", aurora_crypto::hex(&aurora_crypto::sha256(&[&file])));
            let m = apppkg::peek(&file).unwrap_or_else(|e| die(format!("not a package: {}", e)));
            println!("package     {} {} ({})", m.name, m.version_text(), if m.kind == apppkg::Kind::Tool { "tool" } else { "app" });
            println!("asks for    {}", if m.perms == apppkg::Perms::NONE { String::from("nothing") } else { m.perms.list() });
            if let Some(h) = &m.hosts { println!("connects to {}", apppkg::reach::text(h)); }
            println!("sandbox     {}", m.sandbox.name());
            if !m.opens.is_empty() { println!("opens       {}", m.opens.join(", ")); }
            println!("icon        {}", if m.icon.is_empty() { "none of its own" } else { "its own" });
            println!("needs       {}", if m.requires.is_empty() { String::from("nothing") } else { m.requires.join(", ") });
            // The certificate can be read without the build key; whether it is genuine needs --root.
            let cert = match developer::split(&file) {
                None => { println!("signer      the AuroraOS build key"); None }
                Some(Err(e)) => die(e),
                Some(Ok((_, signed))) => {
                    let c = Cert::parse(sign::verify_program(&[0; 32], developer::CERT_NAME, signed).1).unwrap_or_else(|e| die(e));
                    println!("signer      developer {} ({}), key {}", c.id, c.display(), sign::fingerprint(&c.key));
                    println!("certificate packages {}-..., at most {}, {}", c.id, if c.perms == apppkg::Perms::NONE { String::from("none") } else { c.perms.list() },
                        c.expires.map_or(String::from("no end date"), |d| format!("until {}", developer::date_text(d))));
                    Some(c)
                }
            };
            let Some(r) = root else { println!("verdict     not checked (give --root <signing.pub> to check signatures)"); return };
            let verdict = match apppkg::open(&r, &file) {
                Err(e) => Err(e.to_string()),
                Ok(_) => match (&cert, on) {
                    (Some(c), Some(day)) if c.expired(day) => Err(format!("the certificate ended on {}", developer::date_text(c.expires.unwrap_or_default()))),
                    _ => Ok(()),
                },
            };
            match verdict {
                Ok(()) => println!("verdict     accepted by a system that trusts this build key"),
                Err(e) => { println!("verdict     refused: {}", e); exit(1) }
            }
        }
        _ => usage(),
    }
}
