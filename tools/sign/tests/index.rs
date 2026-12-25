//! `aurora-index` run as a person would, and its list read as a computer does.
use apppkg::updates::{self, What};
use aurora_crypto::{sign, update};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

const ROOT: [u8; 32] = [3; 32];
const LISTS: [u8; 32] = [4; 32];

fn package(name: &str, version: &str, body: &[u8]) -> Vec<u8> {
    sign::sign_program(&ROOT, name, &apppkg::build(&format!("name={name}\nversion={version}\nabi=1\nsummary=A program.\n"), body).unwrap())
}

struct Place(PathBuf);
impl Drop for Place { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
impl Place {
    fn new(tag: &str) -> Place {
        let p = Place(std::env::temp_dir().join(format!("aurora-index-{}-{}", tag, std::process::id())));
        let _ = fs::remove_dir_all(&p.0);
        for (d, k) in [("keys", ROOT), ("lists", LISTS)] {
            fs::create_dir_all(p.0.join(d)).unwrap();
            fs::write(p.0.join(d).join("signing.key"), k).unwrap();
            fs::set_permissions(p.0.join(d).join("signing.key"), fs::Permissions::from_mode(0o600)).unwrap();
            fs::write(p.0.join(d).join("signing.pub"), sign::public_of(&k)).unwrap();
        }
        fs::create_dir_all(p.0.join("www/apps")).unwrap();
        p
    }
    fn put(&self, name: &str, b: &[u8]) { fs::write(self.0.join("www").join(name), b).unwrap(); }
    fn run(&self, args: &[&str]) -> Result<String, String> {
        let o = Command::new(env!("CARGO_BIN_EXE_aurora-index")).args(args).current_dir(&self.0).output().unwrap();
        if o.status.success() { Ok(String::from_utf8(o.stdout).unwrap()) } else { Err(String::from_utf8(o.stderr).unwrap()) }
    }
    fn list(&self) -> updates::List {
        let now = updates::date(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs());
        updates::open(&sign::public_of(&ROOT), &fs::read(self.0.join("www/list")).unwrap(), now).unwrap()
    }
}

#[test]
fn a_folder_becomes_a_list() {
    let p = Place::new("folder");
    let body: Vec<u8> = (0..40_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let mut body2 = body.clone();
    body2[9_000..9_004].copy_from_slice(b"new!");
    let (v1, v2) = (package("viewer", "1.0.0", &body), package("viewer", "1.1.0", &body2));
    p.put("apps/viewer-1.0.0.aap", &v1);
    p.put("apps/viewer-1.1.0.aap", &v2);
    p.put("readme.txt", b"not a package");
    p.put("revoked", &sign::sign_program(&ROOT, apppkg::REVOCATION_NAME, b"aurora-revocation 1\ngeneration 7\npackage viewer 1.0.0\n"));
    let t = p.run(&["keys", "www", "--deltas", "--days", "3"]).unwrap();
    assert!(t.contains("list 1 with 2 package(s), 1 delta(s), a revocation list written"), "{t}");
    let l = p.list();
    assert_eq!((l.generation, l.items.len()), (1, 4));
    for i in &l.items {
        let b = fs::read(p.0.join("www").join(&i.path)).unwrap();
        assert_eq!((b.len() as u64, aurora_crypto::sha256(&[&b])), (i.size, i.sha256), "{}", i.path);
    }
    let d = l.items.iter().find(|i| matches!(i.what, What::Delta { .. })).unwrap();
    assert_eq!(apppkg::delta::apply(&v1, &fs::read(p.0.join("www").join(&d.path)).unwrap()).unwrap(), v2);
    assert!(l.items.iter().any(|i| i.what == What::Revoked(7)));
    assert_eq!(l.newest("viewer").unwrap().path, "apps/viewer-1.1.0.aap");
    // Made anew: the next number, and the delta is not made twice.
    assert!(p.run(&["keys", "www", "--deltas"]).unwrap().contains("list 2 with 2 package(s), 1 delta(s)"));
    // With a key of its own, which the build key vouches for.
    p.run(&["certify", "keys", "lists/signing.pub", "2099-12-31", "lists/cert"]).unwrap();
    p.run(&["keys", "www", "--with", "lists", "lists/cert"]).unwrap();
    assert_eq!(p.list().generation, 3);
}

#[test]
fn a_version_of_the_system_is_listed_with_its_manifest() {
    let p = Place::new("system");
    let image = vec![0x5a; 9_000];
    let manifest = update::sign_manifest(&ROOT, 7, &image).unwrap();
    p.put("aurora-0.9.1.efi", &image);
    // Without its manifest, and with that of another image, there is no list.
    assert!(p.run(&["keys", "www"]).unwrap_err().contains("aurora-0.9.1.man"));
    p.put("aurora-0.9.1.man", &update::sign_manifest(&ROOT, 7, &image[1..]).unwrap());
    assert!(p.run(&["keys", "www"]).unwrap_err().contains("not of this image"));
    p.put("aurora-0.9.1.man", &manifest);
    let t = p.run(&["keys", "www"]).unwrap();
    assert!(t.contains("list 1 with 0 package(s), 0 delta(s), 1 system(s) written"), "{t}");
    let l = p.list();
    let (i, s) = l.system((6, 7)).unwrap();
    assert_eq!((i.path.as_str(), i.size, s.version, s.generation, &s.manifest[..]), ("aurora-0.9.1.efi", 9_000, (0, 9, 1), 7, &manifest[..]));
    p.put("nameless.efi", &image);
    assert!(p.run(&["keys", "www"]).unwrap_err().contains("<name>-<x.y.z>.efi"));
}

#[test]
fn what_no_computer_would_take_makes_no_list() {
    let p = Place::new("bad");
    let good = package("viewer", "1.0.0", b"\x7fELF");
    p.put("a.aap", &good);
    p.run(&["keys", "www"]).unwrap();
    let mut bad = good.clone(); bad[good.len() - 20] ^= 1;
    for (name, b, why) in [("b.aap", &bad[..], "signature"), ("b.aap", &good, "there twice"), ("b.aad", b"nothing", "not a package delta"), ("revoked", b"nothing", "not signed"), ("b c.aap", &package("paint", "1.0.0", b"\x7fELF"), "letters, digits")] {
        p.put(name, b);
        let e = p.run(&["keys", "www"]).unwrap_err();
        assert!(e.contains(why) || (why == "signature" && e.contains("signed")), "{name}: {e}");
        fs::remove_file(p.0.join("www").join(name)).unwrap();
    }
    // A key nobody vouches for, and one whose days are over.
    p.run(&["certify", "lists", "lists/signing.pub", "2099-12-31", "lists/own"]).unwrap();
    assert!(p.run(&["keys", "www", "--with", "lists", "lists/own"]).unwrap_err().contains("not vouched for"));
    p.run(&["certify", "keys", "lists/signing.pub", "2020-01-01", "lists/old"]).unwrap();
    assert!(p.run(&["keys", "www", "--with", "lists", "lists/old"]).unwrap_err().contains("has expired"));
    assert_eq!(p.list().generation, 1, "the good list is still there");
}
