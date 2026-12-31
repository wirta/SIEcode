// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a window needs on X11 besides what winit does for all systems.
use crate::artwork::Drawing;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use winit::platform::x11::WindowAttributesExtX11;
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::{Icon, Window, WindowAttributes};

/// The number of SIECode's window once it is there, or zero. Dialogs of the desktop open over it.
static SHOWN: AtomicU64 = AtomicU64::new(0);

/// The number that X11 gave SIECode's window, if it has one.
pub fn shown() -> Option<u64> {
    Some(SHOWN.load(Ordering::Relaxed)).filter(|window| *window != 0)
}

/// The window as OpenGL takes it. Without a display it is `size` pixels of memory.
#[derive(Clone, Copy)]
pub struct Handle {
    pub display: *mut c_void,
    pub window: u64,
    /// The number of the kind of pixels it has.
    pub visual: u64,
    pub size: [u32; 2],
}

/// The icon and the name by which the desktop knows SIECode's windows.
pub fn dress(attributes: WindowAttributes, _: f64) -> WindowAttributes {
    /// The colour and the side of the icon, which the desktop makes smaller.
    const COLOUR: [u8; 3] = [0xFF, 0xDB, 0xC8];
    const SIDE: u32 = 128;
    let mascot = Drawing::read(include_str!("../../../assets/siecode-mascot.svg"));
    let icon = mascot.and_then(|mascot| {
        let covered = mascot.coverage(SIDE as usize, SIDE as usize);
        let [r, g, b] = COLOUR;
        let pixels = covered.into_iter().flat_map(|part| [r, g, b, part]);
        Icon::from_rgba(pixels.collect(), SIDE, SIDE).ok()
    });
    attributes
        .with_name("siecode", "siecode")
        .with_window_icon(icon)
}

/// Take over a window that was just made.
pub fn opened(window: &Window) -> Result<Handle, String> {
    let display = window.display_handle().map_err(|error| error.to_string())?;
    let handle = window.window_handle().map_err(|error| error.to_string())?;
    match (display.as_raw(), handle.as_raw()) {
        (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(handle)) => {
            SHOWN.store(handle.window, Ordering::Relaxed);
            Ok(Handle {
                display: display
                    .display
                    .map_or(std::ptr::null_mut(), |it| it.as_ptr()),
                window: handle.window,
                visual: handle.visual_id,
                size: window.inner_size().into(),
            })
        }
        _ => Err("the window is not one of X11's".to_owned()),
    }
}
