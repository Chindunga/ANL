//! A new SDK app: copy this file to `userland/sdk/src/bin/<name>.rs`, rename `Starter`, and see
//! docs/SDK.md ("Build, package, run, debug"). It shows a field and a button that greets whoever is named.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use aurora_sdk::appkit::ui::{Action, Column, Ui};
use aurora_sdk::{App, Cx};
use aurora_userland::*;
aurora_sdk::app_heap!();
entry!(main);

const NAME: u16 = 1;
const GREET: u16 = 2;
const OUT: u16 = 3;

struct Starter;

impl App for Starter {
    fn title(&self) -> &str { "Starter" }
    fn size(&self) -> (u32, u32) { (300, 120) }
    fn build(&mut self, ui: &mut Ui) {
        let mut col = Column::new(12, 12, 276, 8);
        ui.text_field(NAME, col.next(28), "Your name");
        ui.button(GREET, col.next(28), "Greet");
        ui.label(OUT, col.next(20), "");
        ui.focus(Some(NAME));
    }
    fn action(&mut self, cx: &mut Cx, a: Action) {
        if a == Action::Pressed(GREET) || a == Action::Submitted(NAME) {
            let t = format!("Hello, {}", cx.ui.text(NAME));
            cx.ui.set_text(OUT, &t);
        }
    }
}

fn main() -> i32 {
    aurora_sdk::run(&mut Starter)
}
