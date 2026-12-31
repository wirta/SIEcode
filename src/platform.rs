// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What differs between the operating systems. Each has the same functions here, chosen when
//! SIECode is built, so that the rest of the code is written once and calls no system itself.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

/// The date and time as the user's clock shows them.
pub struct Time {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
}

/// What the user is asked for in a dialog.
pub enum Wanted<'a> {
    Folder,
    /// One file, or `several`: the name of the kind of files and the patterns they match, as in
    /// `*.png;*.jpg`.
    #[cfg_attr(not(windows), expect(dead_code, reason = "there is no dialog yet"))]
    Files {
        kind: &'a str,
        patterns: &'a str,
        several: bool,
    },
}
