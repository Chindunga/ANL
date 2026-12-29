//! SDK 1.x compatibility: the 1.0 interface, pinned. Each line below names an item with the exact type an
//! app built against SDK 1.0 relies on, so removing, renaming or changing any of them fails to compile here.
//! Adding things is fine: apps match events and actions with a `_` arm (as the SDK guide says), so new
//! variants do not break them. The behaviour check below is the guide's first example.
use appkit::dialog::{self, Entry, FileDialog, Mode, Step};
use appkit::event::{Decoder, Event, Key, Phase, Pointer, Touch};
use appkit::lifecycle::{Change, Lifecycle, State};
use appkit::theme::{Palette, Theme};
use appkit::ui::{Action, Column, Kind, Rect, Ui, Widget, WidgetId};
use appkit::compat::{Features, MIN_ABI};

#[test]
fn the_1_0_interface() {
    assert_eq!(appkit::SDK_VERSION.0, 1, "a new major version is a new test file");
    assert_eq!(MIN_ABI, 15);
    let _: fn(u32) -> Features = Features::for_abi;
    let _: fn(&Features) -> bool = Features::runnable;
    let _: fn() -> Decoder = Decoder::new;
    let _: fn(&mut Decoder, u8, i32, i32) -> Vec<Event> = Decoder::decode;
    let _: fn(i32) -> Option<Key> = appkit::event::special;
    let _: fn() -> Lifecycle = Lifecycle::new;
    let _: fn(&mut Lifecycle, Change) -> Option<State> = Lifecycle::apply;
    let _: fn(&Lifecycle) -> State = Lifecycle::state;
    let _: fn(&str) -> Option<Theme> = Theme::parse;
    let _: fn(&Theme) -> Palette = Theme::palette;
    let _: fn(u32, u32, Theme) -> Ui = Ui::new;
    let _: fn(&mut Ui, WidgetId, Rect, &str) -> WidgetId = Ui::label;
    let _: fn(&mut Ui, WidgetId, Rect, &str) -> WidgetId = Ui::button;
    let _: fn(&mut Ui, WidgetId, Rect, &str) -> WidgetId = Ui::text_field;
    let _: fn(&mut Ui, WidgetId, Rect, &str, bool) -> WidgetId = Ui::check_box;
    let _: fn(&mut Ui, WidgetId, Rect, Vec<String>) -> WidgetId = Ui::list;
    let _: fn(&mut Ui, &Event) -> Vec<Action> = Ui::event;
    let _: fn(&Ui, WidgetId) -> &str = Ui::text;
    let _: fn(&mut Ui, WidgetId, &str) = Ui::set_text;
    let _: fn(&mut Ui, WidgetId, &str) -> bool = Ui::insert;
    let _: fn(&Ui, WidgetId) -> bool = Ui::checked;
    let _: fn(&Ui, WidgetId) -> Option<usize> = Ui::selected;
    let _: fn(&mut Ui, Option<WidgetId>) -> bool = Ui::focus;
    let _: fn(&Ui) -> Option<WidgetId> = Ui::focused;
    let _: fn(&mut Ui, Theme) = Ui::set_theme;
    let _: fn(&mut Ui, &mut gfx::canvas::Canvas, &mut gfx::text::Fonts, usize) -> Vec<(u16, u16, u16, u16)> = Ui::draw;
    let _: fn(i32, i32, i32, i32) -> Column = Column::new;
    let _: fn(&mut Column, i32) -> Rect = Column::next;
    let _: fn(Mode, &str) -> FileDialog = FileDialog::new;
    let _: fn(&mut FileDialog, &Action, &Ui) -> Step = FileDialog::act;
    let _: fn(&str) -> Vec<Entry> = dialog::parse_listing;
    // The shapes apps build and match.
    let _ = Pointer { x: 0, y: 0, phase: Phase::Down, buttons: 1 };
    let _ = Touch { id: 0, x: 0, y: 0, phase: Phase::Up };
    let _ = Theme { dark: false, accent: 0, animations: true, scale: 100 };
    let _ = Entry { name: String::new(), dir: false, size: 0 };
    let w = Widget { id: 1, kind: Kind::Label, rect: Rect::new(0, 0, 1, 1), text: String::new(), enabled: true };
    let _ = (w.id, w.rect, w.enabled);
    for s in [State::Launching, State::Running, State::Background, State::Closing, State::Ended] { let _ = s; }
    for a in [Action::Pressed(1), Action::Toggled(1, true), Action::Edited(1), Action::Submitted(1), Action::Selected(1, 0),
        Action::Activated(1, 0), Action::Copy(String::new()), Action::Paste(1), Action::Focused(1)] { let _ = a; }
}

/// What 1.2 added.
#[test]
fn the_1_2_interface() {
    use appkit::menu::{Menu, MenuItem};
    assert!(appkit::SDK_VERSION >= (1, 2));
    let _: fn(&mut Ui, WidgetId, Rect, &str) -> WidgetId = Ui::text_area;
    let _: fn(&mut Ui, WidgetId, Rect, &str) -> WidgetId = Ui::text_view;
    let _: fn(&mut Ui, WidgetId, Rect, usize, usize, Vec<u32>, &str) -> WidgetId = Ui::image;
    let _: fn(&mut Ui, WidgetId, usize, usize, Vec<u32>) = Ui::set_image;
    let _: fn(&mut Ui, WidgetId, Rect, Vec<Menu>) -> WidgetId = Ui::menu_bar;
    let _: fn(&mut Ui, WidgetId, Rect, Vec<String>, Option<usize>, &str) -> WidgetId = Ui::choice;
    let _: fn(&mut Ui, WidgetId, usize, usize, bool) = Ui::set_item_enabled;
    let _: fn(&mut Ui, WidgetId, isize) -> bool = Ui::scroll;
    let _: fn(&Ui) -> i32 = Ui::row_h;
    let m: Menu = Menu::new("File", &["Save\tCtrl+S", "-"]);
    let _: (&String, &Vec<MenuItem>, &String, bool) = (&m.title, &m.items, &m.items[0].text, m.items[0].enabled);
    let _ = Action::Menu(1, 0, 0);
}

/// What 1.3 added.
#[test]
fn the_1_3_interface() {
    use appkit::event::Way;
    assert!(appkit::SDK_VERSION >= (1, 3));
    let _: fn(&Ui, WidgetId) -> Option<(usize, usize)> = Ui::selection;
    let _: fn(&Ui, WidgetId) -> &str = Ui::selected_text;
    let _: fn(&mut Ui, WidgetId, usize, usize) -> bool = Ui::select_text;
    let _: fn(&mut Ui, WidgetId, &str) = Ui::set_caption;
    for w in [Way::Left, Way::Right, Way::Up, Way::Down, Way::Home, Way::End, Way::PageUp, Way::PageDown] { let _ = Key::Select(w); }
    let _ = (Key::PageUp, Key::PageDown);
}

/// What 1.4 added.
#[test]
fn the_1_4_interface() {
    assert!(appkit::SDK_VERSION >= (1, 4));
    let _: [fn(&mut Ui, WidgetId) -> bool; 2] = [Ui::undo, Ui::redo];
    let _: fn(&mut Ui, u64) = Ui::time;
    let _: fn(&mut Ui, WidgetId, &str, &str) -> bool = Ui::replace_found;
    let _: fn(&mut Ui, WidgetId, &str, &str) -> usize = Ui::replace_all;
    let _: fn(&Ui, WidgetId) -> (bool, bool) = Ui::can_undo;
    let _: fn(&mut Ui, WidgetId, &str, bool) -> bool = Ui::find;
    let _: fn(&Ui, WidgetId) -> Option<usize> = Ui::caret;
    let _: fn(&mut Ui, WidgetId, bool) = Ui::set_visible;
    let _: fn(&Ui, WidgetId) -> bool = Ui::visible;
    let _: fn(&mut Ui, WidgetId, Rect) = Ui::set_rect;
    let _: fn(&mut Ui, WidgetId, bool) = Ui::set_tabs;
    let _: fn(&mut Ui, WidgetId, &str) = Ui::set_about;
    let _: fn(&FileDialog, &mut Ui, u32, u32) = FileDialog::fit;
    assert!(matches!(Decoder::new().decode(10, 640 | 480 << 16, 0)[..], [Event::Size { w: 640, h: 480 }]));
    assert!(appkit::compat::Features::for_abi(31).sizes);
}

/// What 1.8 added.
#[test]
fn the_1_8_interface() {
    assert!(appkit::SDK_VERSION >= (1, 8));
    assert!(matches!(Decoder::new().decode(6, 30 | 40 << 16, 4)[..], [Event::Menu { x: 30, y: 40 }]));
    let _ = Key::Menu;
}

/// What 1.9 added to this crate: dragging text.
#[test]
fn the_1_9_interface() {
    assert!(appkit::SDK_VERSION >= (1, 9));
    assert!(matches!(Decoder::new().decode(6, 30 | 40 << 16, 5)[..], [Event::Over { x: 30, y: 40 }]));
    assert!(matches!(Decoder::new().decode(6, 0, 6)[..], [Event::Away]));
    assert!(matches!(Decoder::new().decode(11, 7, 30 | 40 << 16)[..], [Event::DropText { token: 7, x: 30, y: 40 }]));
    assert!(Features::for_abi(34).text_drag && !Features::for_abi(33).text_drag);
    let _: fn(&mut Ui, bool) = Ui::drag_texts;
    let _: fn(&mut Ui, i32, i32, &str, bool) -> Option<WidgetId> = Ui::drop_text;
    let _ = Action::Drag("text".into());
}

/// What 1.12 added to this crate: whether the system has a print sheet.
#[test]
fn the_1_12_interface() {
    assert!(appkit::SDK_VERSION >= (1, 12));
    assert!(Features::for_abi(36).print && !Features::for_abi(35).print);
}

/// What 1.13 added to this crate: a dialog that also takes folders.
#[test]
fn the_1_13_interface() {
    assert!(appkit::SDK_VERSION >= (1, 13));
    let _ = appkit::dialog::FileDialog::new(appkit::dialog::Mode::Any, "/");
}

/// What 1.14 added to this crate: changes to files, as the system tells them.
#[test]
fn the_1_14_interface() {
    use appkit::watch::{Change, Notices, What};
    assert!(appkit::SDK_VERSION >= (1, 14));
    let mut n = Notices::default();
    assert_eq!(n.take(b"\x02\0\0\0\0\0\0\0/a"), Some(Change { path: "/a".into(), what: What::Changed }));
    assert_eq!(n.rest(true), None);
    let _ = [What::Made, What::Gone, What::Moved { from: "/a".into() }, What::Properties, What::Missed];
}

/// What 1.15 added to this crate: short sounds that an app makes.
#[test]
fn the_1_15_interface() {
    use appkit::sound::{bells, Note, RATE};
    assert!(appkit::SDK_VERSION >= (1, 15));
    assert!(Features::for_abi(38).sound && !Features::for_abi(37).sound);
    assert_eq!(RATE, 48_000);
    let _: Vec<i16> = bells(&[Note { at_ms: 0, hz: 440 }]);
}

/// What 1.6 added to this crate.
#[test]
fn the_1_6_interface() {
    use appkit::time::{days_in_month, DateTime};
    assert!(appkit::SDK_VERSION >= (1, 6));
    let _: fn(i64, i64) -> DateTime = DateTime::new;
    let _: fn(&DateTime, i64) -> Option<i64> = DateTime::unix;
    let _: fn(&DateTime) -> u8 = DateTime::weekday;
    let _: [fn(&DateTime) -> String; 2] = [DateTime::date, DateTime::time];
    let _: fn(i32, u8) -> u8 = days_in_month;
    let _ = DateTime { year: 2026, month: 12, day: 25, hour: 14, minute: 5, second: 0 };
}

#[test]
fn the_guide_example() {
    // docs/SDK.md, "A first app": a field, a button, and what pressing it does.
    let mut ui = Ui::new(300, 120, Theme::default());
    let mut col = Column::new(12, 12, 276, 8);
    ui.text_field(1, col.next(28), "Your name");
    ui.button(2, col.next(28), "Greet");
    ui.label(3, col.next(20), "");
    ui.focus(Some(1));
    for c in "Ada".chars() { ui.event(&Event::Key(Key::Char(c))); }
    ui.event(&Event::Key(Key::Tab));
    for a in ui.event(&Event::Key(Key::Enter)) {
        if a == Action::Pressed(2) { let t = format!("Hello, {}", ui.text(1)); ui.set_text(3, &t); }
    }
    assert_eq!(ui.text(3), "Hello, Ada");
}

/// 1.16: which button of a notification was pressed, or None for the notification itself.
#[test]
fn notices_1_16() {
    assert!(appkit::SDK_VERSION >= (1, 17));
    let e = appkit::event::Event::Notice { number: 3, button: Some(1) };
    assert!(matches!(e, appkit::event::Event::Notice { number: 3, button: Some(b) } if b == 1usize));
    assert!(appkit::compat::Features::for_abi(40).pdf && !appkit::compat::Features::for_abi(39).pdf);
    assert!(appkit::compat::Features::for_abi(39).notices && !appkit::compat::Features::for_abi(38).notices);
}

/// 1.19: whether an app can say which file shows in its window.
#[test]
fn the_1_19_interface() {
    assert!(appkit::SDK_VERSION >= (1, 19));
    assert!(appkit::compat::Features::for_abi(42).document && !appkit::compat::Features::for_abi(41).document);
}

/// What 1.21 added: how often in a row the button was pressed, as the system counted.
#[test]
fn the_1_21_interface() {
    assert!(appkit::SDK_VERSION >= (1, 21));
    let mut d = appkit::event::Decoder::new();
    assert_eq!(d.presses(), 0);
    let _ = d.decode(gfx::sysabi::SURF_EV_POINTER, 7 | 8 << 16, gfx::sysabi::SURF_PTR_DOWN | 1 << 8 | 2 << gfx::sysabi::SURF_PTR_COUNT);
    assert_eq!(d.presses(), 2);
    Ui::new(300, 120, Theme::default()).presses(d.presses());
}

/// What 1.22 added to this crate: windows laid out from the right.
#[test]
fn the_1_22_interface() {
    assert!(appkit::SDK_VERSION >= (1, 22));
    let mut ui = Ui::new(300, 120, Theme::default());
    ui.button(1, Rect::new(10, 10, 50, 28), "One");
    assert_eq!((ui.mirrored(), ui.place(1), ui.press_count()), (false, Some(Rect::new(10, 10, 50, 28)), 0));
    ui.set_language(&gfx::intl::find("ar").unwrap(), appkit::words::Words::NONE);
    assert_eq!((ui.mirrored(), ui.place(1), ui.place(2)), (true, Some(Rect::new(240, 10, 50, 28)), None));
    ui.set_mirrored(1, false);
    assert_eq!(ui.place(1), ui.widget(1).map(|w| w.rect));
}

/// What 1.20 added to this crate: an app's texts in other languages.
#[test]
fn the_1_20_interface() {
    use appkit::words::Words;
    assert!(appkit::SDK_VERSION >= (1, 20));
    static OWN: Words = Words { languages: &["de"], rows: &[&["Greet", "Grüßen"]] };
    let mut ui = Ui::new(300, 120, Theme::default());
    let _: fn(&Ui) -> &gfx::intl::Locale = Ui::language;
    let _: fn(&Ui, &str, &[&str]) -> appkit::menu::Menu = Ui::menu;
    ui.set_language(&gfx::intl::find("de-DE").unwrap(), OWN);
    let greet: &'static str = ui.tr("Greet");
    let hello: String = ui.tf("Hello, {}", &[&"Ada"]);
    assert_eq!((greet, hello.as_str()), ("Grüßen", "Hello, Ada"));
    let _ = Words::NONE;
}
