//! Aurora design language tokens. Inspired by the clarity of desktop Unix and
//! macOS, but deliberately its own: floating rounded bar, right-side
//! monochrome window controls, circular app icons on a floating shelf,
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
pub const INK_3: Color = rgb(0x8A, 0x96, 0xA8);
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
pub const BAR_INSET: f32 = 8.0;
pub const BAR_H: f32 = 32.0;
pub const BAR_R: f32 = 12.0;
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
