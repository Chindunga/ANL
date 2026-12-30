//! Aurora design language tokens. Inspired by the clarity of desktop Unix and
//! macOS, but deliberately its own: pinned top bar, right-side
//! monochrome window controls, rounded app tiles on a floating shelf,
//! search that drops from the bar, and an aurora-teal accent.
use crate::canvas::{rgb, Color};

// Brand
pub const ACCENT: Color = rgb(0x2D, 0xD4, 0xBF);      // Aurora Teal
pub const ACCENT_DEEP: Color = rgb(0x0D, 0x94, 0x88);
pub const VIOLET: Color = rgb(0x8B, 0x5C, 0xF6);
pub const INDIGO: Color = rgb(0x4F, 0x46, 0xE5);
pub const AMBER: Color = rgb(0xF5, 0x9E, 0x0B);
pub const ROSE: Color = rgb(0xF4, 0x3F, 0x5E);
pub const GREEN: Color = rgb(0x34, 0xD3, 0x99);

// Neutrals (light surfaces)
pub const INK: Color = rgb(0x0F, 0x17, 0x2A);
pub const INK_2: Color = rgb(0x33, 0x41, 0x55);
pub const INK_3: Color = rgb(0x5B, 0x68, 0x7B);
pub const SURFACE: Color = rgb(0xFB, 0xFC, 0xFD);
pub const SURFACE_2: Color = rgb(0xF1, 0xF4, 0xF8);
pub const RAIL: Color = rgb(0xEC, 0xF0, 0xF5);
pub const HAIRLINE: Color = rgb(0xE2, 0xE7, 0xEE);

// Dark surfaces & glass
pub const NIGHT: Color = rgb(0x07, 0x0B, 0x18);
pub const GLASS_TINT: Color = rgb(0x0E, 0x13, 0x22);
pub const ON_GLASS: Color = rgb(0xE8, 0xEE, 0xF6);
pub const ON_GLASS_DIM: Color = rgb(0x9A, 0xA6, 0xB8);
pub const TERM_BG: Color = rgb(0x0B, 0x0F, 0x17);
pub const TERM_BAR: Color = rgb(0x14, 0x19, 0x24);
pub const WHITE: Color = rgb(0xFF, 0xFF, 0xFF);
pub const BLACK: Color = rgb(0, 0, 0);

// Metrics (pixels at 1x)
pub const BAR_H: f32 = 32.0;
pub const BAR_PAD_X: f32 = 8.0;
pub const WINDOW_MARGIN: f32 = 8.0;
pub const WIN_R: f32 = 14.0;
pub const TITLE_H: f32 = 46.0;
pub const SHELF_H: f32 = 64.0;
pub const SHELF_R: f32 = 22.0;
pub const SHELF_ICON: f32 = 44.0;
pub const SHELF_GAP: f32 = 12.0;
pub const FIND_W: f32 = 640.0;
pub const RAIL_W: f32 = 196.0;

// Type scale
pub const T_BODY: f32 = 13.0;
pub const T_SMALL: f32 = 11.5;
pub const T_LABEL: f32 = 10.5;
pub const T_TITLE: f32 = 15.0;
pub const T_FIND: f32 = 20.0;
pub const T_MONO: f32 = 12.5;
pub const T_HERO: f32 = 76.0;
pub const T_SECTION: f32 = 17.0;

/// Release shown in Settings and on the sign-in screen.
pub const RELEASE: &str = "0.11.0 \"Prism\"";

/// Surface palette for light and dark appearance (Files, Notes, Settings).
#[derive(Clone, Copy, PartialEq)]
pub struct Pal {
    pub dark: bool,
    pub ink: Color, pub ink2: Color, pub ink3: Color,
    pub surface: Color, pub surface2: Color, pub rail: Color, pub card: Color, pub hairline: Color,
    pub hover: Color,
    /// For words that say how things are: in order, to be looked at, gone wrong.
    pub good: Color, pub warn: Color, pub bad: Color,
}
pub const LIGHT: Pal = Pal {
    dark: false, ink: INK, ink2: INK_2, ink3: INK_3,
    surface: SURFACE, surface2: SURFACE_2, rail: RAIL, card: WHITE, hairline: HAIRLINE, hover: rgb(0xE6, 0xEB, 0xF2),
    good: rgb(0x0F, 0x7A, 0x55), warn: rgb(0x8F, 0x5A, 0x00), bad: rgb(0xC8, 0x1E, 0x3F),
};
pub const DARK: Pal = Pal {
    dark: true, ink: rgb(0xEE, 0xF2, 0xF8), ink2: rgb(0xC4, 0xCC, 0xD8), ink3: rgb(0x93, 0xA0, 0xB4),
    surface: rgb(0x10, 0x14, 0x1E), surface2: rgb(0x0B, 0x0E, 0x16), rail: rgb(0x0C, 0x10, 0x18), card: rgb(0x17, 0x1C, 0x28),
    hairline: rgb(0x23, 0x2A, 0x38), hover: rgb(0x1E, 0x25, 0x33),
    good: GREEN, warn: rgb(0xF5, 0xB1, 0x3D), bad: rgb(0xFB, 0x71, 0x85),
};

/// Prism accent swatches offered in Settings > Appearance.
pub const PRISM: [(&str, Color); 8] = [
    ("Coral", rgb(0xFF, 0x6B, 0x5B)), ("Amber", rgb(0xFF, 0xB0, 0x20)), ("Lime", rgb(0x8B, 0xD4, 0x50)), ("Teal", rgb(0x2D, 0xD4, 0xBF)),
    ("Sky", rgb(0x38, 0xB6, 0xFF)), ("Indigo", rgb(0x63, 0x66, 0xF1)), ("Violet", rgb(0xA8, 0x55, 0xF7)), ("Magenta", rgb(0xEC, 0x48, 0x99)),
];
/// Wallpapers drawn by the desktop itself (`chrome::wallpaper_kind`).
pub const WALLPAPERS: [&str; 3] = ["Borealis", "Bloom", "Dusk"];
/// What comes after them: a picture of the person's.
pub const OWN_WALL: usize = WALLPAPERS.len();

/// The locale the desktop draws in (an index into `intl::LOCALES`). One desktop runs per process.
static LOCALE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
pub fn set_locale(l: &intl::Locale) { LOCALE.store(l.index(), core::sync::atomic::Ordering::Relaxed); }
pub fn locale() -> intl::Locale { intl::LOCALES.get(LOCALE.load(core::sync::atomic::Ordering::Relaxed)).copied().unwrap_or(intl::DEFAULT) }
/// A built-in app's or place's name, or a menu's word, in the current locale (the English one when no catalog has it).
pub fn tr(english: &'static str) -> &'static str { known(english).unwrap_or(english) }
/// The same for a text that is not one of the desktop's own: what is not known stays as it is.
pub fn said(english: &str) -> &str { known(english).unwrap_or(english) }
fn known(english: &str) -> Option<&'static str> {
    let l = locale();
    if l.tag.starts_with("en") { return None; }
    intl::catalog::app(&l, english).or_else(|| intl::words::word(&l, english))
}
/// A sentence in the current locale, with what stands at each `{}`.
pub fn tf(english: &'static str, with: &[&dyn core::fmt::Display]) -> alloc::string::String {
    let with: alloc::vec::Vec<_> = with.iter().map(|w| alloc::string::ToString::to_string(*w)).collect();
    intl::words::fill(&locale(), tr(english), with.iter().map(|w| w.as_str()))
}
/// What the system says of itself (Settings > About and Status, Files), told in English: in the current locale, as far as it is
/// known there.
pub fn told(english: &str) -> alloc::string::String { intl::system::told(&locale(), english) }
/// A sentence begins with a capital letter.
pub fn capital(t: &str) -> alloc::string::String {
    let mut t = alloc::string::String::from(t);
    if let Some(first) = t.get_mut(..1) { first.make_ascii_uppercase(); }
    t
}
/// How many things there are, in words.
pub fn items(n: u64) -> alloc::string::String { intl::msg_count(&locale(), intl::Counted::Items, n) }

/// A catalog message in the current locale.
pub fn msg(m: intl::Msg) -> &'static str { intl::msg(&locale(), m) }
/// Settings page `i`'s name in the current locale.
pub fn page_name(i: usize) -> &'static str {
    use intl::Msg::*;
    msg([About, Permissions, Appearance, Status, Accessibility, Backups, WiFi, Region, Printers].get(i).copied().unwrap_or(About))
}

/// High-contrast palette: white on black, no tints.
pub const CONTRAST: Pal = Pal {
    dark: true, ink: WHITE, ink2: WHITE, ink3: rgb(0xD8, 0xD8, 0xD8),
    surface: BLACK, surface2: BLACK, rail: BLACK, card: BLACK, hairline: WHITE, hover: rgb(0x30, 0x30, 0x30),
    good: rgb(0x4A, 0xDE, 0x9F), warn: rgb(0xFF, 0xC2, 0x4A), bad: rgb(0xFF, 0x8A, 0x9B),
};
/// The accent used with high contrast. Nobody chooses it otherwise: it is not one of [`PRISM`], and what comes of a picture
/// (`chrome::accent_from`) is never this bright. Programs know high contrast by it.
pub const CONTRAST_ACCENT: Color = rgb(0xFF, 0xD4, 0x00);
