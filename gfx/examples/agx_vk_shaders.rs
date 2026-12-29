//! `write <directory>`: jobs for tools/agx-vulkan/shade.cpp. `compare <directory>`: what it made of them, with the interpreter's.
#[path = "../tests/shaders/jobs.rs"]
mod jobs;
use std::{fs, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (what, dir) = (args.next().expect("write or compare"), PathBuf::from(args.next().expect("a directory")));
    let mut wrong = 0;
    for job in jobs::all() {
        if what == "write" {
            let (text, files) = job.written();
            fs::write(dir.join(format!("{}.job", job.name)), text).unwrap();
            for (name, bytes) in files { fs::write(dir.join(name), bytes).unwrap(); }
            println!("{}.job", job.name);
            continue;
        }
        for optimized in [false, true] {
            for (name, got) in job.run(optimized).unwrap() {
                fs::write(dir.join(format!("{name}.agx")), &got).unwrap();
                match job.near.check(&name, &got, &fs::read(dir.join(&name)).unwrap()) { Ok(()) => println!("{name}: the same"), Err(e) => { println!("{e}"); wrong += 1; } }
            }
        }
    }
    if wrong == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
