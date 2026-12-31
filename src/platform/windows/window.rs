// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a window needs on Windows besides what winit does for all systems.
use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, IsIconic, SetWindowLongPtrW, WM_NCCALCSIZE,
    WNDPROC,
};
use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Icon, Window, WindowAttributes};

/// The window as Direct3D takes it.
pub type Handle = HWND;

/// The icon's number in the program file, which `build.rs` gives it.
const ICON: u16 = 1;

/// The icons in the sizes that the window and the taskbar show.
pub fn dress(attributes: WindowAttributes, scale: f64) -> WindowAttributes {
    let icon = |side: f64| {
        let side = (side * scale).round() as u32;
        Icon::from_resource(ICON, Some((side, side).into())).ok()
    };
    attributes
        .with_window_icon(icon(16.0))
        .with_taskbar_icon(icon(32.0))
}

/// Take over a window that was just made.
pub fn opened(window: &Window) -> Result<Handle, String> {
    let handle = window.window_handle().map_err(|error| error.to_string())?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return Err("the window is not one of Windows'".to_owned());
    };
    let handle = handle.hwnd.get() as HWND;
    keep_frame_while_minimized(handle);
    Ok(handle)
}

/// What handled the window's messages before [`minimized`]. One for all windows, since winit has
/// the same for each of its own.
static HANDLED: AtomicIsize = AtomicIsize::new(0);

/// Leave a minimized window without a size, as one with the system's frame is. winit counts the
/// whole of a window without that frame as its content, also the strip that Windows keeps of a
/// minimized one. The interface was then drawn into the strip, where only the three buttons fit,
/// and stretched over the window for a moment when it opened again. Without a size the last
/// frame stays as it is.
fn keep_frame_while_minimized(window: HWND) {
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
        let class = crate::platform::win32::wide("STATIC");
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
