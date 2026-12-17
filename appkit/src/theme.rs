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

impl Default for Theme { fn default() -> Self { Theme { dark: false, accent: 0x002D_D4BF, animations: true, scale: 100 } } }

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
    pub fn palette(&self) -> Palette {
        if self.dark {
            Palette { bg: 0x0011_1826, fg: 0x00E8_EEF6, dim: 0x009A_A6B8, field: 0x001A_2232, border: 0x0033_4155, accent: self.accent, on_accent: 0x000F_172A, focus: self.accent }
        } else {
            Palette { bg: 0x00FB_FCFD, fg: 0x000F_172A, dim: 0x0064_7488, field: 0x00FF_FFFF, border: 0x00CB_D5E1, accent: self.accent, on_accent: 0x000F_172A, focus: self.accent }
        }
    }
    /// A size in pixels at this scale.
    pub fn px(&self, v: f32) -> f32 { v * self.scale as f32 / 100.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_the_system_answer() {
        assert_eq!(Theme::parse("ok 1 0x8b5cf6 0 200"), Some(Theme { dark: true, accent: 0x8B5CF6, animations: false, scale: 200 }));
        assert_eq!(Theme::parse("0 0x2dd4bf 1 100").map(|t| t.dark), Some(false));
        assert_eq!(Theme::parse("ok 0 0x2dd4bf 1").map(|t| t.scale), Some(100), "an older answer without the zoom");
        assert_eq!(Theme::parse("ok"), None);
        assert_ne!(Theme { dark: true, ..Theme::default() }.palette().bg, Theme::default().palette().bg);
        assert_eq!(Theme { scale: 150, ..Theme::default() }.px(20.0), 30.0);
    }
}
