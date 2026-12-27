//! Small pieces every view uses.

use crate::theme::Palette;
use gpui_kit::component::{Icon, tooltip::Tooltip};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;

pub fn icon(path: &'static str, size: f32, color: Rgba) -> Icon {
    Icon::empty().path(path).size(px(size)).text_color(color)
}

pub fn button(id: &'static str, label: impl Into<SharedString>, p: Palette, primary: bool) -> Stateful<Div> {
    let label = label.into();
    let (bg, fg) = if primary { (p.accent, p.on_accent) } else { (p.control, p.label) };
    div()
        .id(id)
        .flex_none()
        .h(px(24.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(5.0))
        .bg(bg)
        .text_color(fg)
        .hover(|s| s.opacity(0.85))
        .active(|s| s.opacity(0.7))
        .child(label.clone())
        .tag("button", id, label)
}

/// A square button that says what it does, and its key, when pointed at.
pub fn tool(id: &'static str, path: &'static str, tip: &'static str, on: bool, enabled: bool, p: Palette) -> Stateful<Div> {
    let color = if !enabled { p.separator } else if on { p.accent } else { p.label };
    div()
        .id(id)
        .flex_none()
        .size(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .when(on, |s| s.bg(p.control))
        .when(enabled, |s| s.hover(|s| s.bg(p.control)).active(|s| s.opacity(0.7)))
        .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
        .child(icon(path, 16.0, color))
        .tag(if enabled { "button" } else { "off-button" }, id, tip)
}

pub fn card(p: Palette) -> Div {
    div().rounded(px(8.0)).bg(p.group).border_1().border_color(p.separator).overflow_hidden()
}
