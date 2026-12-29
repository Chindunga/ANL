//! Starter: a field and a button that greets whoever is named. `aurora-dev new` begins an app with this file
//! (docs/DEVELOPERS.md); docs/SDK.md says what else there is.
#![no_std]
#![no_main]
extern crate alloc;
use aurora_sdk::appkit::ui::{Action, Column, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::{App, Cx};
aurora_sdk::app_heap!();
aurora_sdk::entry!(main);

const NAME: u16 = 1;
const GREET: u16 = 2;
const OUT: u16 = 3;

/// The app's texts in the languages it knows; what is not in here stays as it is below.
static TEXTS: Words = Words { languages: &["de", "fr"], rows: &[
    &["Your name", "Ihr Name", "Votre nom"],
    &["Greet", "Grüßen", "Saluer"],
    &["Hello, {}", "Guten Tag, {}", "Bonjour, {}"],
] };

struct Starter;

impl App for Starter {
    fn title(&self) -> &str { "Starter" }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (300, 120) }
    fn build(&mut self, ui: &mut Ui) {
        let mut col = Column::new(12, 12, 276, 8);
        ui.text_field(NAME, col.next(28), ui.tr("Your name"));
        ui.button(GREET, col.next(28), ui.tr("Greet"));
        ui.label(OUT, col.next(20), "");
        ui.focus(Some(NAME));
    }
    fn action(&mut self, cx: &mut Cx, a: Action) {
        if a == Action::Pressed(GREET) || a == Action::Submitted(NAME) {
            let t = cx.ui.tf("Hello, {}", &[&cx.ui.text(NAME)]);
            cx.ui.set_text(OUT, &t);
        }
    }
}

fn main() -> i32 {
    aurora_sdk::run(&mut Starter)
}
