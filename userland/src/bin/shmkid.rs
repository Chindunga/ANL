//! Child of shmtest: opens the object by name, reads the parent's word and answers through it.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let id = match shm_open("buf", 0, 0) { Ok(i) => i, Err(e) => { Line::new().s("shmkid: open failed: ").s(e.text()).say(); return 1; } };
    let p = match mmap_shm(id, 2, true, false) { Ok(p) => p, Err(e) => { Line::new().s("shmkid: map failed: ").s(e.text()).say(); return 2; } };
    let first = unsafe { p.read() };
    Line::new().s("shmkid[").u(pid()).s("]: parent wrote ").s(if first == b'a' { "ask" } else { "something else" }).say();
    for (i, b) in b"answered by the child\0".iter().enumerate() { unsafe { p.add(i).write(*b); } }
    0
}
