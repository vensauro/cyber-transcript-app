//! The window's own top bar. Windows moves the window by the parts it is told of. On Linux the app does that
//! too, unless the desktop insists on drawing the frame. GPUI Kit draws the shadow and resizes by the edges.

use gpui_kit::prelude::*;
use gpui_kit::*;

/// Whether the app shows the buttons that close, minimize and maximize.
pub fn is_ours(window: &Window) -> bool {
    !cfg!(target_os = "linux") || matches!(window.window_decorations(), Decorations::Client { .. })
}

/// Makes `bar` move the window. What is to be clicked inside it needs `occlude`, or its clicks move the window.
pub fn drags(bar: Div, window: &Window) -> Div {
    if !cfg!(target_os = "linux") {
        return bar.window_control_area(WindowControlArea::Drag);
    }
    if !is_ours(window) {
        return bar;
    }
    bar.on_mouse_down(MouseButton::Left, |e, window, _| {
        if e.click_count == 2 {
            window.zoom_window();
        } else {
            window.start_window_move();
        }
    })
    .on_mouse_down(MouseButton::Right, |e, window, _| window.show_window_menu(e.position))
}
