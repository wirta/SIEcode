// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The window's own frame in place of the system title bar: moving, resizing and the
//! minimize, maximize and close buttons, and full screen with F11.
use super::theme::{self, Icon};
use eframe::egui::{
    self, Color32, CursorIcon, Rect, ResizeDirection, Sense, Stroke, StrokeKind, Ui,
    ViewportCommand, pos2, vec2,
};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, IsIconic, SetWindowLongPtrW, WM_NCCALCSIZE,
    WNDPROC,
};

/// How far the buttons push the content down.
pub const SPACE: f32 = 14.0;
/// The empty height above the content and between its controls that moves the window.
const HANDLE: f32 = SPACE + 75.0;
const BUTTON: egui::Vec2 = vec2(44.0, 30.0);
const GRIP: f32 = 5.0;
const CORNER: f32 = 14.0;

/// What handled the window's messages before [`minimized`]. One for all windows, since winit has
/// the same for each of its own.
static HANDLED: AtomicIsize = AtomicIsize::new(0);

/// Leave a minimized window without a size, as one with the system's frame is. winit counts the
/// whole of a window without that frame as its content, also the strip that Windows keeps of a
/// minimized one. The interface was then drawn into the strip, where only the three buttons fit,
/// and stretched over the window for a moment when it opened again. Without a size the last
/// frame stays as it is.
pub fn keep_frame_while_minimized(window: HWND) {
    let handler = minimized as *const () as isize;
    // SAFETY: the window belongs to this thread, so no message comes before the old handler is
    // kept. The new one passes on all that it does not answer.
    HANDLED.store(
        unsafe { SetWindowLongPtrW(window, GWLP_WNDPROC, handler) },
        Ordering::Relaxed,
    );
}

/// Lets Windows itself work out how much of a minimized window is content: nothing.
unsafe extern "system" fn minimized(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Windows gives a valid message of this window, which is passed on unchanged, and
    // `HANDLED` holds the handler that Windows named for it.
    unsafe {
        if message == WM_NCCALCSIZE && IsIconic(window) != 0 {
            return DefWindowProcW(window, message, wparam, lparam);
        }
        let handled = std::mem::transmute::<isize, WNDPROC>(HANDLED.load(Ordering::Relaxed));
        CallWindowProcW(handled, window, message, wparam, lparam)
    }
}

fn fullscreen(ui: &Ui) -> bool {
    ui.input(|input| input.viewport().fullscreen.unwrap_or(false))
}

fn maximized(ui: &Ui) -> bool {
    ui.input(|input| input.viewport().maximized.unwrap_or(false))
}

/// Windows keeps a maximized window above the taskbar even in full screen. Leave that
/// state first, and return to it afterwards.
fn toggle_fullscreen(ui: &Ui) {
    let id = egui::Id::new("maximized-before-fullscreen");
    let ctx = ui.ctx();
    if fullscreen(ui) {
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        if ctx.data_mut(|data| data.remove_temp(id)).unwrap_or(false) {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
    } else {
        let maximized = maximized(ui);
        ctx.data_mut(|data| data.insert_temp(id, maximized));
        if maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        }
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
        // A window of exactly the screen's size makes the OpenGL driver bypass the desktop,
        // which can hide dialogs and screen captures. One more row of pixels prevents it.
        if let Some(size) = ui.input(|input| input.viewport().monitor_size) {
            let row = vec2(0.0, 1.0 / ctx.pixels_per_point());
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size + row));
        }
    }
}

/// Maximize the window, or return from full screen or the maximized size.
fn toggle_size(ui: &Ui) {
    if fullscreen(ui) {
        toggle_fullscreen(ui);
    } else {
        let command = ViewportCommand::Maximized(!maximized(ui));
        ui.ctx().send_viewport_cmd(command);
    }
}

/// Holding the key down switches only once.
fn fullscreen_key(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::F11,
                    pressed: true,
                    repeat: false,
                    ..
                }
            )
        })
    })
}

/// The area that moves the window, and F11. Call this before the content, whose controls
/// win.
pub fn handle(ui: &mut Ui, screen: Rect) {
    if fullscreen_key(ui) {
        toggle_fullscreen(ui);
    }
    let rect = Rect::from_min_size(screen.min, vec2(screen.width(), HANDLE));
    let response = ui.interact(rect, ui.id().with("move"), Sense::click_and_drag());
    if response.double_clicked() {
        toggle_size(ui);
    } else if response.drag_started_by(egui::PointerButton::Primary) && !fullscreen(ui) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// The buttons, the border and the resize grips. Call this after the content.
pub fn controls(ui: &mut Ui, screen: Rect) {
    // There are no edges to show or drag when the window fills the screen.
    let expanded = maximized(ui) || fullscreen(ui);
    if !expanded {
        let stroke = Stroke::new(1.0_f32, theme::colors().edge);
        ui.painter()
            .rect_stroke(screen, 0.0, stroke, StrokeKind::Inside);
        grips(ui, screen);
    }
    let size = if expanded {
        (Icon::Restore, "Restore")
    } else {
        (Icon::Maximize, "Maximize")
    };
    let buttons = [(Icon::Close, "Close"), size, (Icon::Minimize, "Minimize")];
    for (index, (icon, label)) in buttons.into_iter().enumerate() {
        let right = screen.right() - BUTTON.x * index as f32;
        let rect = Rect::from_min_size(pos2(right - BUTTON.x, screen.top()), BUTTON);
        // The outermost pixels still resize the window.
        let target = if expanded { rect } else { rect.shrink(GRIP) };
        let response = ui.interact(target, ui.id().with(("window", index)), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let fill = match (response.hovered() || response.has_focus(), index) {
            (false, _) => Color32::TRANSPARENT,
            (true, 0) => theme::colors().bad,
            (true, _) => theme::colors().hover,
        };
        let inside = if expanded { rect } else { rect.shrink(1.0) };
        ui.painter().rect_filled(inside, 0.0, fill);
        theme::icon(ui.painter(), icon, rect.center(), theme::colors().text);
        if response.clicked() {
            match index {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
                1 => toggle_size(ui),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
            }
        }
    }
}

fn grips(ui: &mut Ui, screen: Rect) {
    use ResizeDirection as To;
    let Rect { min, max } = screen;
    let inner = screen.shrink(GRIP);
    let corner = egui::Vec2::splat(CORNER);
    // The edges stop where the corners begin, so only one grip is under the pointer.
    let (left, right) = (min.x + CORNER, max.x - CORNER);
    let (above, below) = (inner.top(), max.y - CORNER);
    let edges = [
        (To::North, pos2(left, min.y), pos2(right, above)),
        (To::South, pos2(left, inner.bottom()), pos2(right, max.y)),
        (To::West, pos2(min.x, above), pos2(inner.left(), below)),
        (To::East, pos2(inner.right(), above), pos2(max.x, below)),
    ]
    .map(|(to, from, until)| (to, Rect::from_min_max(from, until)));
    // The upper corners stay thin for the buttons.
    let top = vec2(CORNER, GRIP);
    let corners = [
        (To::NorthWest, Rect::from_min_size(min, top)),
        (
            To::NorthEast,
            Rect::from_min_size(pos2(max.x - top.x, min.y), top),
        ),
        (
            To::SouthWest,
            Rect::from_min_size(pos2(min.x, max.y - CORNER), corner),
        ),
        (To::SouthEast, Rect::from_min_size(max - corner, corner)),
    ];
    for (to, rect) in edges.into_iter().chain(corners) {
        let cursor = match to {
            To::North | To::South => CursorIcon::ResizeVertical,
            To::West | To::East => CursorIcon::ResizeHorizontal,
            To::NorthWest | To::SouthEast => CursorIcon::ResizeNwSe,
            To::NorthEast | To::SouthWest => CursorIcon::ResizeNeSw,
        };
        let id = ui.id().with(("resize", to as u8));
        let response = ui
            .interact(rect, id, Sense::drag())
            .on_hover_and_drag_cursor(cursor);
        if response.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(to));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetClientRect, SW_SHOWMINNOACTIVE, ShowWindow, WS_CAPTION,
        WS_EX_TOOLWINDOW,
    };

    /// Leaves out the system's frame as winit does: the whole window is content.
    unsafe extern "system" fn frameless(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_NCCALCSIZE && wparam != 0 {
            return 0;
        }
        // SAFETY: the message is passed on unchanged.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// The size of the content of such a window once it is minimized.
    fn minimized_size(kept: bool) -> (i32, i32) {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let (class, title, null) = (class.as_ptr(), std::ptr::null(), std::ptr::null_mut());
        let mut size = RECT::default();
        // SAFETY: the class exists in every process, and the window belongs to this thread and is
        // destroyed here.
        unsafe {
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                title,
                WS_CAPTION,
                0,
                0,
                900,
                600,
                null,
                null,
                null,
                std::ptr::null(),
            );
            assert!(!window.is_null());
            SetWindowLongPtrW(window, GWLP_WNDPROC, frameless as *const () as isize);
            if kept {
                keep_frame_while_minimized(window);
            }
            ShowWindow(window, SW_SHOWMINNOACTIVE);
            GetClientRect(window, &mut size);
            DestroyWindow(window);
        }
        (size.right, size.bottom)
    }

    #[test]
    fn a_minimized_window_has_no_size_to_draw_in() {
        assert_ne!(minimized_size(false), (0, 0));
        assert_eq!(minimized_size(true), (0, 0));
    }
}
