extern crate std;
use super::*;
use std::string::ToString;
use std::vec;

const ROOT: [u8; 32] = [7; 32];
const LISTS: [u8; 32] = [8; 32];
const TODAY: Date = (2026, 12, 25);

fn root() -> [u8; 32] { sign::public_of(&ROOT) }

fn manifest(name: &str, version: &str, more: &str) -> String { alloc::format!("name={name}\nversion={version}\nabi=1\n{more}") }
fn package(name: &str, version: &str, size: u64, more: &str) -> Item {
    let m = parse_manifest(manifest(name, version, more).as_bytes()).unwrap();
    Item { size, sha256: [size as u8; 32], path: alloc::format!("files/{name}-{version}.aap"), what: What::Package(m) }
}
fn delta(name: &str, from: Version, to: Version, size: u64) -> Item {
    Item { size, sha256: [1; 32], path: delta_file(name, from, to), what: What::Delta { name: name.to_string(), from, to } }
}
fn system(generation: u64, version: Version, size: usize) -> Item {
    let image = vec![generation as u8; size];
    let manifest = update::sign_manifest(&ROOT, generation, &image).unwrap();
    let sha256 = aurora_crypto::sha256(&[&image]);
    Item { size: size as u64, sha256, path: alloc::format!("aurora-{}.efi", version_text(version)), what: What::System(System::new(version, &manifest, size as u64, &sha256).unwrap()) }
}
fn list(items: Vec<Item>) -> List { List { generation: 42, made: TODAY, until: (2027, 1, 8), items } }
/// The manifests as `package` made them.
fn text(l: &List) -> String {
    l.text(&|i| match &i.what { What::Package(m) => manifest(&m.name, &m.version_text(), &if m.requires.is_empty() { String::new() } else { alloc::format!("requires={}\n", m.requires.join(",")) }), _ => String::new() })
}

#[test]
fn a_list_reads_as_it_was_written() {
    let l = list(vec![package("viewer", "1.2.0", 50_000, ""), delta("viewer", (1, 1, 0), (1, 2, 0), 220), package("paint", "2.0.1", 9_000, "requires=viewer\n"), system(5, (0, 1, 2), 700)]);
    let t = text(&l);
    assert_eq!(List::parse(t.as_bytes()), Ok(l.clone()));
    // An entry of a later kind, and a package for a later system, are passed over with their lines.
    let more = t.replace("delta ", "driver 1 2 3\n more=1\nsystem 7 0000000000000000000000000000000000000000000000000000000000000000 x.efi\n version=1.0.0\n manifest=0102\npackage 5 0000000000000000000000000000000000000000000000000000000000000000 x.aap\n name=x\n abi=9\ndelta ");
    assert_eq!(List::parse(more.as_bytes()), Ok(l));
}

#[test]
fn damaged_lists_are_refused() {
    let t = text(&list(vec![package("viewer", "1.2.0", 50_000, ""), delta("viewer", (1, 1, 0), (1, 2, 0), 220)]));
    for (from, to) in [("updates 1", "updates 2"), ("generation 42", "generation x"), ("made 2026-12-25", "made 2026-13-25"), ("until 2027-01-08\n", ""), ("50000", "0"), ("50000", "16777217"),
        ("files/viewer-1.2.0.aap", "../viewer.aap"), ("files/viewer-1.2.0.aap", "/viewer.aap"), ("files/viewer-1.2.0.aap", "files//viewer.aap"), ("files/viewer-1.2.0.aap", "http://x/viewer.aap"), ("files/viewer-1.2.0.aap", "a?b"),
        ("viewer 1.1.0 1.2.0", "viewer 1.2.0 1.1.0"), ("viewer 1.1.0 1.2.0", "viewer 1.1.0"), ("viewer 1.1.0 1.2.0", "Viewer 1.1.0 1.2.0"), ("1.1.0 1.2.0", "1.1.0 1.2.0 x"), ("0101", "01"), ("until 2027-01-08\n", "until 2027-01-08\n name=x\n")] {
        let bad = t.replacen(from, to, 1);
        assert_ne!(bad, t);
        assert!(List::parse(bad.as_bytes()).is_err(), "{from:?} -> {to:?}");
    }
    assert!(List::parse(&[0xFF; 40]).is_err());
}

#[test]
fn systems_have_the_manifest_of_their_file() {
    let l = list(vec![system(5, (0, 1, 2), 700), system(9, (0, 2, 0), 701), system(7, (0, 1, 3), 702)]);
    let t = text(&l);
    for (from, to) in [("version=0.1.2\n", "version=0.1\n"), (" version=0.1.2\n", ""), ("system 700", "system 699"), ("manifest=41", "manifest=4"), ("manifest=41", "manifest=4X"), ("system 700", "system 33554433")] {
        let bad = t.replacen(from, to, 1);
        assert_ne!(bad, t);
        assert!(List::parse(bad.as_bytes()).is_err(), "{from:?} -> {to:?}");
    }
    let get = |facts: Option<(u64, u64)>| l.wanted(&Facts { system: facts, ..Facts::default() }).iter().map(|i| i.file()).collect::<Vec<_>>();
    assert_eq!(get(None), [""; 0]);
    assert_eq!(get(Some((4, 68))), ["system-9"]);
    // The boot selector passes over so many generations, and no more.
    assert_eq!(get(Some((4, 8))), ["system-7"]);
    assert_eq!(get(Some((9, 68))), [""; 0]);
}

#[test]
fn only_the_build_key_and_keys_it_vouches_for_sign_lists() {
    let t = text(&list(vec![package("viewer", "1.2.0", 50_000, "")]));
    let good = sign(&ROOT, None, &t);
    assert_eq!(open(&root(), &good, TODAY).unwrap().generation, 42);
    let cert = certify(&ROOT, &sign::public_of(&LISTS), (2026, 12, 31));
    let good = sign(&LISTS, Some(&cert), &t);
    assert!(open(&root(), &good, TODAY).is_ok());
    assert_eq!(open(&root(), &good, (2027, 1, 1)), Err("the list's key has expired"));
    assert_eq!(open(&root(), &sign(&LISTS, None, &t), TODAY), Err("the list's signature is wrong"));
    // Vouched for by itself; another key with that certificate; a developer's certificate.
    assert!(open(&root(), &sign(&LISTS, Some(&certify(&LISTS, &sign::public_of(&LISTS), (2030, 1, 1))), &t), TODAY).is_err());
    assert!(open(&root(), &sign(&[9; 32], Some(&cert), &t), TODAY).is_err());
    let dev = crate::developer::Cert { id: "acme".into(), name: String::new(), key: sign::public_of(&LISTS), perms: crate::Perms::NONE, expires: None };
    assert_eq!(open(&root(), &sign(&LISTS, Some(&crate::developer::certify(&ROOT, &dev)), &t), TODAY), Err("the list's key is not vouched for"));
    for i in 0..good.len() {
        let mut bad = good.clone(); bad[i] ^= 1;
        assert!(open(&root(), &bad, TODAY).is_err(), "byte {i}");
        assert!(open(&root(), &good[..i], TODAY).is_err(), "cut at {i}");
    }
}

#[test]
fn old_lists_are_noticed() {
    let l = list(vec![]);
    assert_eq!(l.fresh(TODAY, 42), Ok(()));
    assert_eq!(l.fresh((2027, 1, 8), 0), Ok(()));
    assert_eq!(l.fresh((2026, 12, 24), 0), Ok(()), "made where it is a day later");
    assert!(l.fresh((2027, 1, 9), 0).unwrap_err().contains("counted until 2027-01-08"));
    assert!(l.fresh(TODAY, 43).unwrap_err().contains("number 43"));
    assert!(l.fresh((2026, 3, 1), 0).unwrap_err().contains("clock is behind"));
    for (unix, d) in [(0, (1970, 1, 1)), (951_782_400, (2000, 2, 29)), (1_798_156_799, (2026, 12, 24)), (1_798_156_800, (2026, 12, 25)), (4_102_444_800, (2100, 1, 1))] { assert_eq!(date(unix), d); }
    assert_eq!([day((2027, 1, 1)) - day((2026, 12, 31)), day((2028, 3, 1)) - day((2028, 2, 28)), day((2027, 3, 1)) - day((2027, 2, 28))], [1, 2, 1]);
}

#[test]
fn what_is_fetched() {
    let l = list(vec![package("viewer", "1.2.0", 50_000, ""), package("viewer", "1.1.0", 50_000, ""), delta("viewer", (1, 1, 0), (1, 2, 0), 220), delta("viewer", (1, 0, 0), (1, 2, 0), 30_000), delta("viewer", (1, 0, 0), (1, 1, 0), 10),
        package("paint", "2.0.0", 9_000, "requires=colours,viewer\n"), package("colours", "1.0.0", 500, "requires=names\n"), package("names", "1.0.0", 400, "requires=colours\n"), package("tunes", "3.0.0", 1, "")]);
    let facts = |have: &[(&str, Version)], kept: &[&str]| Facts { have: have.iter().map(|(n, v)| (n.to_string(), *v)).collect(), kept: kept.iter().map(|k| k.to_string()).collect(), ..Facts::default() };
    let files = |f: &Facts| -> Vec<String> { l.wanted(f).iter().map(|i| i.file()).collect() };
    let names = |have: &[(&str, Version)], kept: &[&str]| files(&facts(have, kept));
    assert_eq!(names(&[], &[]), [""; 0], "nothing that is not here is fetched");
    assert_eq!(names(&[("viewer", (1, 2, 0)), ("tunes", (3, 0, 1))], &[]), [""; 0]);
    assert_eq!(names(&[("viewer", (1, 1, 0))], &[]), ["viewer-1.1.0-1.2.0.aad"]);
    assert_eq!(names(&[("viewer", (1, 0, 0))], &[]), ["viewer-1.2.0.aap"], "a delta half as long is not worth it");
    // What the new version needs besides comes with it, once.
    assert_eq!(names(&[("paint", (1, 0, 0)), ("viewer", (1, 1, 0))], &[]), ["paint-2.0.0.aap", "colours-1.0.0.aap", "names-1.0.0.aap", "viewer-1.1.0-1.2.0.aad"]);
    assert_eq!(names(&[("paint", (1, 0, 0)), ("viewer", (1, 1, 0))], &["viewer-1.2.0.aap", "paint-2.0.0.aap", "colours-1.0.0.aap"]), ["names-1.0.0.aap"]);
    // A program somebody asked for, with what it needs; not one that is here, nor one the server does not have.
    let asked = |a: &[&str]| files(&Facts { asked: a.iter().map(|a| a.to_string()).collect(), ..facts(&[("viewer", (1, 2, 0))], &[]) });
    assert_eq!(asked(&["paint", "viewer", "other", "tunes"]), ["paint-2.0.0.aap", "colours-1.0.0.aap", "names-1.0.0.aap", "tunes-3.0.0.aap"]);
    // A newer revocation list comes first.
    let r = |g: u64| Item { size: 9, sha256: [g as u8; 32], path: alloc::format!("revoked-{g}"), what: What::Revoked(g) };
    let l = list(vec![package("tunes", "3.0.0", 1, ""), r(6), r(7)]);
    let paths = |revoked| -> Vec<String> { l.wanted(&Facts { revoked, ..facts(&[("tunes", (1, 0, 0))], &[]) }).iter().map(|i| i.path.clone()).collect() };
    assert_eq!([paths(5), paths(7)], [vec!["revoked-7".to_string(), "files/tunes-3.0.0.aap".into()], vec!["files/tunes-3.0.0.aap".into()]]);
    assert_eq!(List::parse(text(&l).as_bytes()), Ok(l));
}

#[test]
fn facts_read_as_they_were_written() {
    let f = Facts { server: "https://x/list".into(), key: [3; 32], seen: 41, checked: 1_798_000_000, revoked: 2, have: vec![("viewer".into(), (1, 1, 0))], kept: vec!["viewer-1.2.0.aap".into()], asked: vec!["paint".into()], system: Some((5, 69)) };
    assert_eq!(Facts::parse(&f.text()), Some(f));
    assert_eq!(Facts::parse(&Facts::default().text()), Some(Facts::default()));
    assert_eq!([Facts::parse("server"), Facts::parse("have viewer\n"), Facts::parse("other 1\n")], [None, None, None]);
}

#[test]
fn a_server_is_asked_daily() {
    let mut p = Pace::new();
    let minutes: Vec<u64> = (0..9).map(|_| p.next(false, 0) / 60_000).collect();
    assert_eq!(minutes, [5, 10, 20, 40, 80, 160, 320, 360, 360]);
    assert_eq!([p.next(true, 0), p.next(true, 255)], [DAY_MS, DAY_MS / 8 * 9]);
    assert_eq!(p.next(false, 0), RETRY_MS);
}
