//! Colors, sizes and type. The values come from Hushpen's `theme.rs`
//! (https://github.com/samhqapp/hushpen, AGPL-3.0-or-later); the waveform colors are ours.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Rgba, WindowAppearance, px, rgba};

pub const FONT: &str = "Inter";
pub const SIDEBAR_WIDTH: f32 = 232.0;
pub const TOOLBAR_HEIGHT: f32 = 52.0;
pub const ROW_HEIGHT: f32 = 36.0;

#[derive(Clone, Copy)]
pub struct Palette {
    pub content: Rgba,
    pub sidebar: Rgba,
    pub group: Rgba,
    pub selection: Rgba,
    pub control: Rgba,
    pub label: Rgba,
    pub secondary: Rgba,
    pub separator: Rgba,
    pub accent: Rgba,
    pub error: Rgba,
    pub success: Rgba,
    pub wave: Rgba,
    pub on_accent: Rgba,
}

impl Palette {
    pub fn of(dark: bool) -> Palette {
        let c = |light: u32, night: u32| rgba(if dark { night } else { light });
        Palette {
            content: c(0xF5F5F5FF, 0x1E1E1EFF),
            sidebar: c(0xE8E8EAFF, 0x2B2B2DFF),
            group: c(0x00000009, 0xFFFFFF0D),
            selection: c(0x00000017, 0xFFFFFF1A),
            control: c(0x00000014, 0xFFFFFF1F),
            label: c(0x000000D9, 0xFFFFFFD9),
            secondary: c(0x00000080, 0xFFFFFF8C),
            separator: c(0x0000001A, 0xFFFFFF1A),
            accent: c(0x007AFFFF, 0x0A84FFFF),
            error: c(0xFF3B30FF, 0xFF453AFF),
            success: c(0x248A3DFF, 0x30D158FF),
            wave: rgba(0xDC9427FF),
            on_accent: rgba(0xFFFFFFFF),
        }
    }
}

pub fn alpha(color: Rgba, a: f32) -> Rgba {
    Rgba { a, ..color }
}

pub fn is_dark(a: WindowAppearance) -> bool {
    matches!(a, WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// Points the Kit controls at the palette.
pub fn apply(dark: bool, cx: &mut App) {
    let p = Palette::of(dark);
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |t| {
        t.font_family = FONT.into();
        t.radius = px(5.0);
        t.colors.background = p.content.into();
        t.colors.foreground = p.label.into();
        t.colors.border = p.separator.into();
    });
}
