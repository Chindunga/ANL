//! `aurora-dev new`: the files of a new app. scripts/new-app.sh builds and signs one.
use std::{fs, path::PathBuf, process::Command};

fn new(dir: &PathBuf, more: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_aurora-dev")).arg("new").arg(dir).args(more).output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stderr).into_owned() + &String::from_utf8_lossy(&o.stdout))
}

#[test]
fn a_new_app() {
    let top = std::env::temp_dir().join(format!("aurora-new-{}", std::process::id()));
    let dir = top.join("draw");
    let (ok, said) = new(&dir, &["zed-draw", "Zed", "Draw"]);
    assert!(ok && said.contains("cargo build --release"), "{said}");
    let read = |f: &str| fs::read_to_string(dir.join(f)).unwrap();
    let m = apppkg::parse_manifest(read("app.manifest").as_bytes()).unwrap();
    assert_eq!((m.name.as_str(), m.title.as_str(), m.sandbox), ("zed-draw", "Zed Draw", apppkg::Sandbox::App));
    let main = read("src/main.rs");
    assert!(main.contains("fn title(&self) -> &str { \"Zed Draw\" }") && main.contains("impl App for ZedDraw") && !main.contains("Starter") && !main.contains("aurora_userland"), "{main}");
    assert!(read("Cargo.toml").contains("name = \"zed-draw\"") && read(".cargo/config.toml").contains("sanitizer=kcfi") && read("Cargo.lock").contains("aurora-sdk"));
    // What is there stays.
    fs::write(dir.join("src/main.rs"), "mine").unwrap();
    assert!(!new(&dir, &["zed-draw"]).0);
    assert_eq!(read("src/main.rs"), "mine");
    for bad in [&["Zed"][..], &["9lives"], &["zed-draw", "a\"b"], &["a-name-that-is-too-long"], &["zed", "two\nlines"]] { let d = top.join("bad"); assert!(!new(&d, bad).0 && !d.exists(), "{bad:?}"); }
    fs::remove_dir_all(&top).unwrap();
}
