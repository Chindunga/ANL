//! The look an app follows: light or dark, the person's accent colour, whether to animate, and the text
//! scale. [`Theme::parse`] reads the system's answer (`SURF_APPEARANCE`); [`Theme::default`] is the light
//! look, used on systems that do not say.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub dark: bool,
    pub accent: u32,
    pub animations: bool,
    /// Text and control scale, in percent (100: as designed).
    pub scale: u32,
}

impl Default for Theme { fn default() -> Self { Theme { dark: false, accent: gfx::theme::ACCENT, animations: true, scale: 100 } } }

/// The colours of one look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette { pub bg: u32, pub fg: u32, pub dim: u32, pub field: u32, pub border: u32, pub accent: u32, pub on_accent: u32, pub focus: u32 }

impl Theme {
    /// `ok <dark> <accent> <animations> <zoom percent>` (the text after `ok` may be passed too).
    pub fn parse(s: &str) -> Option<Theme> {
        let mut w = s.trim().trim_start_matches("ok").split_whitespace();
        let dark = w.next()? == "1";
        let a = w.next()?;
        let accent = u32::from_str_radix(a.trim_start_matches("0x"), 16).ok()? & 0x00FF_FFFF;
        let animations = w.next()? == "1";
        let scale = w.next().and_then(|z| z.parse().ok()).unwrap_or(100u32).clamp(50, 400);
        Some(Theme { dark, accent, animations, scale })
    }
    /// The person chose high contrast: everything is black and white, with an accent that nothing else has.
    pub fn contrast(&self) -> bool { self.dark && self.accent == gfx::theme::CONTRAST_ACCENT }
    pub fn palette(&self) -> Palette {
        let p = if self.contrast() { gfx::theme::CONTRAST } else if self.dark { gfx::theme::DARK } else { gfx::theme::LIGHT };
        Palette {
            bg: p.surface, fg: p.ink, dim: p.ink2,
            field: p.card, border: p.hairline, accent: self.accent,
            on_accent: accent_foreground(self.accent), focus: self.accent,
        }
    }
    /// The colours of a window behind another: what is chosen there is grey. (Not in high contrast, where everything stays as clear as
    /// it can be.)
    pub fn palette_behind(&self) -> Palette {
        let p = self.palette();
        if self.contrast() { return p; }
        let grey = gfx::canvas::mix(p.dim, p.bg, 0.4);
        Palette { accent: grey, on_accent: accent_foreground(grey), focus: grey, ..p }
    }
    /// A size in pixels at this scale.
    pub fn px(&self, v: f32) -> f32 { v * self.scale as f32 / 100.0 }
}

/// Select black or white using WCAG relative luminance.
pub(crate) fn accent_foreground(accent: u32) -> u32 {
    fn linear(v: u32) -> f32 {
        let c = v as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else {
            // Fifth root of x^12 via binary search: x^2.4, without std or a new dependency.
            let x = (c + 0.055) / 1.055;
            let x2 = x * x;
            let target = x2 * x2 * x2 * x2 * x2 * x2;
            let (mut lo, mut hi) = (0.0f32, 1.0f32);
            for _ in 0..24 {
                let m = (lo + hi) * 0.5;
                if m*m*m*m*m < target { lo = m; } else { hi = m; }
            }
            (lo + hi) * 0.5
        }
    }
    let l = 0.2126 * linear((accent >> 16) & 255)
        + 0.7152 * linear((accent >> 8) & 255)
        + 0.0722 * linear(accent & 255);
    if l > 0.1791288 { 0 } else { 0x00FF_FFFF }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accent_text_contrast() {
        assert_eq!(accent_foreground(0), 0x00FF_FFFF);
        assert_eq!(accent_foreground(0x00FF_FFFF), 0);
        assert_eq!(accent_foreground(0x002D_D4BF), 0);
        assert_eq!(accent_foreground(0x0000_00FF), 0x00FF_FFFF);
    }
    #[test]
    fn native_surface_palette() {
        let light = Theme::default().palette();
        let dark = Theme { dark: true, ..Theme::default() }.palette();
        assert_eq!((light.bg, light.fg, light.border), (0x00FB_FCFD, 0x000F_172A, 0x00E2_E7EE));
        assert_eq!((dark.bg, dark.fg, dark.field, dark.border), (0x0010_141E, 0x00EE_F2F8, 0x0017_1C28, 0x0023_2A38));
    }
    #[test]
    fn parses_the_system_answer() {
        // High contrast: as the desktop's own windows, and words on the accent can be read.
        let strong = Theme::parse("ok 1 0xffd400 1 100").unwrap();
        let p = strong.palette();
        assert!(strong.contrast() && !Theme { dark: false, ..strong }.contrast() && !Theme::parse("ok 1 0xffb020 1 100").unwrap().contrast());
        assert_eq!((p.bg, p.fg, p.dim, p.field, p.border, p.on_accent), (0, 0xFF_FFFF, 0xFF_FFFF, 0, 0xFF_FFFF, 0));
        assert_eq!(Theme::parse("ok 1 0x8b5cf6 0 200"), Some(Theme { dark: true, accent: 0x8B5CF6, animations: false, scale: 200 }));
        assert_eq!(Theme::parse("0 0x2dd4bf 1 100").map(|t| t.dark), Some(false));
        assert_eq!(Theme::parse("ok 0 0x2dd4bf 1").map(|t| t.scale), Some(100), "an older answer without the zoom");
        assert_eq!(Theme::parse("ok"), None);
        assert_ne!(Theme { dark: true, ..Theme::default() }.palette().bg, Theme::default().palette().bg);
        assert_eq!(Theme { scale: 150, ..Theme::default() }.px(20.0), 30.0);
    }
}
