//! Palet warna JIMAT Studio v4.7 (dipertahankan dari motion.py).

use gpui::{Rgba, rgb, rgba};

pub const BG_HEX: u32 = 0x121110;
pub const SURFACE_HEX: u32 = 0x1A1917;
pub const SURFACE_ALT_HEX: u32 = 0x201E1B;
pub const SURFACE_ROW_HEX: u32 = 0x171614;
pub const CONTROL_HEX: u32 = 0x262320;
pub const CONTROL_HOVER_HEX: u32 = 0x312D28;
pub const BORDER_HEX: u32 = 0x322E29;
pub const BORDER_STRONG_HEX: u32 = 0x49433B;
pub const TEXT_HEX: u32 = 0xF2EFE9;
pub const TEXT_MUTED_HEX: u32 = 0x9E988E;
pub const TEXT_DIM_HEX: u32 = 0x706B63;
pub const ACCENT_HEX: u32 = 0xD95D39;
pub const ACCENT_HOVER_HEX: u32 = 0xE86F4B;
pub const SUCCESS_HEX: u32 = 0x4CAF7A;
pub const SUCCESS_BG_HEX: u32 = 0x15261D;
pub const SUCCESS_BORDER_HEX: u32 = 0x2C6B49;
pub const WARNING_HEX: u32 = 0xDDA143;
pub const WARNING_BG_HEX: u32 = 0x282014;
pub const WARNING_BORDER_HEX: u32 = 0x7A5924;
pub const DANGER_HEX: u32 = 0xD9535F;
pub const DANGER_BG_HEX: u32 = 0x2A1618;
pub const DANGER_BORDER_HEX: u32 = 0x7D3038;

pub fn bg() -> Rgba {
    rgb(BG_HEX)
}
pub fn surface() -> Rgba {
    rgb(SURFACE_HEX)
}
pub fn surface_alt() -> Rgba {
    rgb(SURFACE_ALT_HEX)
}
pub fn surface_row() -> Rgba {
    rgb(SURFACE_ROW_HEX)
}
pub fn control() -> Rgba {
    rgb(CONTROL_HEX)
}
pub fn control_hover() -> Rgba {
    rgb(CONTROL_HOVER_HEX)
}
pub fn border() -> Rgba {
    rgb(BORDER_HEX)
}
pub fn border_strong() -> Rgba {
    rgb(BORDER_STRONG_HEX)
}
pub fn text() -> Rgba {
    rgb(TEXT_HEX)
}
pub fn text_muted() -> Rgba {
    rgb(TEXT_MUTED_HEX)
}
pub fn text_dim() -> Rgba {
    rgb(TEXT_DIM_HEX)
}
pub fn accent() -> Rgba {
    rgb(ACCENT_HEX)
}
pub fn accent_hover() -> Rgba {
    rgb(ACCENT_HOVER_HEX)
}
pub fn selection_bg() -> Rgba {
    rgba(0xD95D3944)
}
pub fn success() -> Rgba {
    rgb(SUCCESS_HEX)
}
pub fn success_bg() -> Rgba {
    rgb(SUCCESS_BG_HEX)
}
pub fn success_border() -> Rgba {
    rgb(SUCCESS_BORDER_HEX)
}
pub fn warning() -> Rgba {
    rgb(WARNING_HEX)
}
pub fn warning_bg() -> Rgba {
    rgb(WARNING_BG_HEX)
}
pub fn warning_border() -> Rgba {
    rgb(WARNING_BORDER_HEX)
}
pub fn danger() -> Rgba {
    rgb(DANGER_HEX)
}
pub fn danger_bg() -> Rgba {
    rgb(DANGER_BG_HEX)
}
pub fn danger_border() -> Rgba {
    rgb(DANGER_BORDER_HEX)
}
