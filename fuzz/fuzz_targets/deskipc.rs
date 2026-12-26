//! The desktop's messages (`abi/deskipc.rs`). `desktopd` runs in ring 3 and the kernel trusts nothing it
//! writes: its outcomes (`Outcome`) and its session calls (`wire::serve`, answered by the kernel's Provider)
//! must decode or be refused, never crash. The commands it reads from the kernel are decoded too, and so is what a
//! program says is in its window (`SURF_ACCESS`) and in its menus (`SURF_MENUS`), which any program with a window can send.
#![no_main]
use aurora_gfx::{a11y, progmenu};
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::remote::{Cmd, Outcome};
use aurora_gfx::wire::{self, Wire, R};
use libfuzzer_sys::fuzz_target;

/// A session that answers every call with nothing much.
struct Stub;
impl Provider for Stub {
    fn user_name(&self) -> String { "u".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/u".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

fuzz_target!(|data: &[u8]| {
    let Some((&which, rest)) = data.split_first() else { return };
    match which % 4 {
        0 => { let mut r = R::new(rest); let _ = Outcome::get(&mut r); }
        1 => { let _ = wire::serve(&mut Stub, rest); }
        2 => { let mut r = R::new(rest); let _ = Cmd::get(&mut r); }
        _ => {
            let Ok(text) = std::str::from_utf8(rest) else { return };
            // No control starts with this, and all menus do.
            if text.starts_with('=') {
                let Some(menus) = progmenu::decode(text) else { return };
                assert!(menus.iter().all(|m| !m.items.is_empty() && !m.title.contains(char::is_control)));
                if let Some(t) = progmenu::encode(&menus) { assert_eq!(progmenu::decode(&t), Some(menus)); }
                return;
            }
            let Some(nodes) = a11y::decode(text, 640, 480) else { return };
            assert!(nodes.iter().map(a11y::Node::count_focused).sum::<usize>() <= 1);
            for l in nodes.iter().flat_map(|n| n.lines()) { assert!(!l.contains(|c: char| c.is_control())); }
            // What was taken can be told again, and says the same.
            let again = a11y::decode(&a11y::encode(&nodes), 640, 480).expect("its own words");
            let said = |t: &[a11y::Node]| t.iter().find_map(a11y::Node::focused).map(|n| n.announce(&aurora_gfx::intl::DEFAULT));
            assert_eq!(said(&nodes), said(&again));
        }
    }
});
