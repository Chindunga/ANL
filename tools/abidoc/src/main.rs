//! Generates the system-call reference, `docs/SYSCALLS.md`, from `abi/syscall.rs`: the table the kernel
//! dispatches with and the shell lists, the doc comments on each call's number, the error codes and the
//! system-call filter groups. `cargo test -p aurora-abidoc` fails when the committed reference is out of date
//! or the table is inconsistent; `cargo run -p aurora-abidoc > docs/SYSCALLS.md` writes it again.

#[allow(dead_code)]
#[path = "../../../abi/syscall.rs"]
mod sysabi;

use std::collections::BTreeMap;
use std::fmt::Write;
use sysabi::{Who, TABLE};

const SOURCE: &str = include_str!("../../../abi/syscall.rs");

/// `pub const NAME: TYPE = VALUE;` lines of the source with the `///` comment lines just above them.
fn constants() -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut doc: Vec<&str> = Vec::new();
    for line in SOURCE.lines() {
        let t = line.trim();
        if let Some(d) = t.strip_prefix("///") {
            doc.push(d.trim());
            continue;
        }
        if let Some(rest) = t.strip_prefix("pub const ") {
            if let (Some((name, after)), true) = (rest.split_once(':'), rest.ends_with(';')) {
                if let Some((_, value)) = after.split_once('=') {
                    out.push((name.trim().to_string(), value.trim().trim_end_matches(';').trim().to_string(), doc.join(" ")));
                }
            }
        }
        doc.clear();
    }
    out
}

fn number(v: &str) -> Option<u64> {
    let v = v.replace('_', "");
    match v.strip_prefix("0x") { Some(h) => u64::from_str_radix(&h, 16).ok(), None => v.parse().ok() }
}

/// The name of the `SYS_` constant for each call number, with its doc comment.
fn call_constants() -> BTreeMap<u64, (String, String)> {
    constants().into_iter()
        .filter(|(n, _, _)| n.starts_with("SYS_"))
        .filter_map(|(n, v, d)| number(&v).map(|nr| (nr, (n, d))))
        .collect()
}

fn group_names(mask: u32) -> String {
    if mask == 0 { return String::from("always allowed"); }
    let groups: BTreeMap<u32, String> = constants().into_iter()
        .filter(|(n, _, _)| n.starts_with("ALLOW_") && n != "ALLOW_ALL")
        .filter_map(|(n, v, _)| {
            let v = v.replace(' ', "");
            let bit = v.strip_prefix("1<<").and_then(|b| b.parse::<u32>().ok())?;
            Some((1u32 << bit, n.trim_start_matches("ALLOW_").to_lowercase()))
        })
        .collect();
    let names: Vec<String> = groups.iter().filter(|(b, _)| mask & **b != 0).map(|(_, n)| format!("`{}`", n)).collect();
    names.join(", ")
}

fn escape(s: &str) -> String { s.replace('|', "\\|") }

pub fn generate() -> String {
    let consts = call_constants();
    let mut o = String::new();
    let _ = writeln!(o, "# System calls (ABI 1.{})", sysabi::ABI_MINOR);
    let _ = writeln!(o);
    let _ = writeln!(o, "Generated from `abi/syscall.rs` by `tools/abidoc` (`cargo run -p aurora-abidoc > docs/SYSCALLS.md`); do not edit by hand.");
    let _ = writeln!(o, "`cargo test -p aurora-abidoc` fails when this file is out of date.");
    let _ = writeln!(o);
    for l in SOURCE.lines().filter_map(|l| l.strip_prefix("//!")).skip(3) {
        let l = l.trim_start();
        let _ = writeln!(o, "{}", l.replace("[`is_error`]", "`is_error`"));
    }
    let _ = writeln!(o);
    let _ = writeln!(o, "## Calls");
    let _ = writeln!(o);
    let _ = writeln!(o, "| Number | Name | Arguments | Subsystem | Who | Filter group | What it does |");
    let _ = writeln!(o, "|---|---|---|---|---|---|---|");
    let mut calls: Vec<_> = TABLE.iter().collect();
    calls.sort_by_key(|c| c.nr);
    for c in &calls {
        let who = match c.who { Who::Any => "any process", Who::Driver => "a ring-3 driver", Who::Kernel => "the kernel" };
        let _ = writeln!(o, "| `{:#x}` | `{}` | {} | {} | {} | {} | {} |", c.nr, c.name,
            if c.args.is_empty() { String::from("none") } else { format!("`{}`", c.args) }, c.class.label(), who,
            group_names(sysabi::needs(c.nr, 0, 0)), escape(c.about));
    }
    let _ = writeln!(o);
    let _ = writeln!(o, "`mmap` with `MAP_FILE` and `spawn` with `SPAWN_PATH` also need the `files` group.");
    let _ = writeln!(o);
    let _ = writeln!(o, "## Notes on the calls");
    let _ = writeln!(o);
    let _ = writeln!(o, "The doc comments on the call numbers in `abi/syscall.rs`. Calls not listed here are described by the table alone.");
    let _ = writeln!(o);
    for c in &calls {
        if let Some((name, doc)) = consts.get(&c.nr) {
            if !doc.is_empty() { let _ = writeln!(o, "- **`{}`** (`{}`): {}", c.name, name, doc); }
        }
    }
    let _ = writeln!(o);
    let _ = writeln!(o, "## Error codes");
    let _ = writeln!(o);
    let _ = writeln!(o, "Calls from ABI 1.1 on return `-errno` (two's complement) on failure; any of the last 4095 values is an error.");
    let _ = writeln!(o);
    let _ = writeln!(o, "| errno | Meaning |");
    let _ = writeln!(o, "|---|---|");
    for e in 1..4096u64 {
        if let Some(err) = sysabi::Errno::from_ret((-(e as i64)) as u64) {
            let _ = writeln!(o, "| {} `{:?}` | {} |", e, err, err.text());
        }
    }
    let _ = writeln!(o);
    let _ = writeln!(o, "## System-call filter groups (`restrict`)");
    let _ = writeln!(o);
    let _ = writeln!(o, "| Group | Bit | Calls |");
    let _ = writeln!(o, "|---|---|---|");
    for (n, v, d) in constants().into_iter().filter(|(n, _, _)| n.starts_with("ALLOW_") && n != "ALLOW_ALL") {
        let _ = writeln!(o, "| `{}` | `{}` | {} |", n.trim_start_matches("ALLOW_").to_lowercase(), v, escape(&d));
    }
    o
}

fn main() {
    print!("{}", generate());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_is_current() {
        let committed = include_str!("../../../docs/SYSCALLS.md");
        assert!(committed == generate(), "docs/SYSCALLS.md is out of date: run `cargo run -p aurora-abidoc > docs/SYSCALLS.md`");
    }

    /// Every call in the table has a `SYS_` constant, and every `SYS_` constant is a call in the table.
    #[test]
    fn table_and_constants_agree() {
        let consts = call_constants();
        for c in TABLE { assert!(consts.contains_key(&c.nr), "{} ({:#x}) has no SYS_ constant", c.name, c.nr); }
        for (nr, (name, _)) in &consts { assert!(TABLE.iter().any(|c| c.nr == *nr), "{} ({:#x}) is not in the table", name, nr); }
    }

    #[test]
    fn names_are_lowercase_words_and_numbers_unique() {
        for (i, a) in TABLE.iter().enumerate() {
            assert!(!a.name.is_empty() && a.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'), "{}", a.name);
            assert!(!a.about.is_empty(), "{} has no description", a.name);
            for b in &TABLE[i + 1..] { assert_ne!(a.nr, b.nr); assert_ne!(a.name, b.name); }
        }
    }

    /// Driver calls sit in the driver range and are the only calls only drivers may make.
    #[test]
    fn driver_calls_are_marked() {
        for c in TABLE {
            let driver = matches!(c.class, sysabi::Class::Driver);
            assert_eq!(driver, c.who == Who::Driver, "{}", c.name);
        }
    }
}
