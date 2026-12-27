//! Small pieces every view uses.

use crate::theme::Palette;
use gpui_kit::component::{Icon, tooltip::Tooltip};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_pilot::Tag;

pub fn icon(path: &'static str, size: f32, color: Rgba) -> Icon {
    Icon::empty().path(path).size(px(size)).text_color(color)
}

pub fn button(id: impl Into<SharedString>, label: impl Into<SharedString>, p: Palette, primary: bool) -> Stateful<Div> {
    let (id, label) = (id.into(), label.into());
    let (bg, fg) = if primary { (p.accent, p.on_accent) } else { (p.control, p.label) };
    div()
        .id(id.clone())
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
pub fn tool(id: impl Into<SharedString>, path: &'static str, tip: &'static str, on: bool, enabled: bool, p: Palette) -> Stateful<Div> {
    let id = id.into();
    let color = if !enabled { p.separator } else if on { p.accent } else { p.label };
    div()
        .id(id.clone())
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

/// One of a few choices side by side. They belong in [`choices`].
pub fn choice(kind: &'static str, label: &'static str, on: bool, p: Palette) -> Stateful<Div> {
    div()
        .id(label)
        .h(px(22.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .when(on, |s| s.bg(p.accent).text_color(p.on_accent))
        .child(label)
        .tag(kind, label, label)
}

pub fn choices(id: &'static str, p: Palette, all: Vec<Stateful<Div>>) -> Stateful<Div> {
    div().id(id).flex_none().p(px(1.0)).flex().rounded(px(5.0)).bg(p.control).children(all)
}

pub fn card(p: Palette) -> Div {
    div().rounded(px(8.0)).bg(p.group).border_1().border_color(p.separator).overflow_hidden()
}
