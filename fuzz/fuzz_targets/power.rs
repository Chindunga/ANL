//! powerd and the kernel's side of its port (`abi/poweripc.rs`). The first byte says who misbehaves: the clients and
//! the firmware (powerd must keep its promises to the kernel and to every client), the kernel's events (it must
//! only stay up), or powerd itself (the kernel's reading of its records).
#![no_main]
use aurora_fuzz::power::{records, run};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&which, d)) = data.split_first() else { return };
    match which % 4 { 0 | 1 => { run(d, false); } 2 => { run(d, true); } _ => { records(d); } }
});
