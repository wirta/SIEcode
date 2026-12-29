// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What every call to Windows' own functions needs.
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Error, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
};
use windows_sys::core::HRESULT;

/// Text as Windows' functions take it: UTF-16 that ends in a zero.
pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// A path without the mark of Windows' long form, which people do not write and PowerShell does
/// not always take.
pub fn plain_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
}

/// A file as Windows itself keeps it: read when it is needed, and shared with the programs that
/// use it too, so a large one takes next to no memory of SIECode's. It stays until SIECode
/// ends. Only for files that do not change, such as Windows' own.
pub fn map_file(path: &Path) -> Result<&'static [u8]> {
    let file = File::open(path)?;
    let length = file.metadata()?.len() as usize;
    let mapping = unsafe {
        let none = std::ptr::null();
        CreateFileMappingW(file.as_raw_handle(), none, PAGE_READONLY, 0, 0, none.cast())
    };
    if mapping.is_null() {
        return Err(Error::last_os_error());
    }
    // The view stays when the handle to its mapping closes.
    let mapping = unsafe { OwnedHandle::from_raw_handle(mapping) };
    let view = unsafe { MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_READ, 0, 0, length) };
    if view.Value.is_null() {
        return Err(Error::last_os_error());
    }
    Ok(unsafe { std::slice::from_raw_parts(view.Value.cast(), length) })
}

/// The failure that an `HRESULT` tells about.
pub fn check(result: HRESULT) -> Result<()> {
    if result < 0 {
        return Err(Error::from_raw_os_error(result));
    }
    Ok(())
}

/// The failure of a function that returns zero and leaves the reason with Windows.
pub fn succeeded(result: i32) -> Result<()> {
    if result == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}
