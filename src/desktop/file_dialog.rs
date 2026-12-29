// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Windows' own dialog for choosing files or a folder. It is a COM object, which `windows-sys`
//! doesn't describe, so the tables of methods it has are written down here.
use crate::wide;
use std::ffi::{OsString, c_void};
use std::io::{Error, Result};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows_sys::Win32::UI::Shell::{
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, SIGDN_FILESYSPATH,
};
use windows_sys::core::{GUID, HRESULT, PCWSTR};

/// What the user is asked for.
pub enum Wanted<'a> {
    Folder,
    /// One file, or `several`: the name of the kind of files and the patterns they match, as in
    /// `*.png;*.jpg`.
    Files {
        kind: &'a str,
        patterns: &'a str,
        several: bool,
    },
}

/// Ask with a dialog over the active window. Nothing is chosen when it was cancelled.
pub fn choose(title: &str, wanted: Wanted) -> Result<Vec<PathBuf>> {
    let _com = Com::start()?;
    let dialog = Object::<Dialog>::from(|place| unsafe {
        let class = CLSCTX_INPROC_SERVER;
        CoCreateInstance(&FileOpenDialog, std::ptr::null_mut(), class, &OPEN, place)
    })?;
    let mut options = 0;
    check(unsafe { (dialog.table().get_options)(dialog.0, &mut options) })?;
    options |= FOS_FORCEFILESYSTEM;
    match wanted {
        Wanted::Folder => options |= FOS_PICKFOLDERS,
        Wanted::Files {
            kind,
            patterns,
            several,
        } => {
            if several {
                options |= FOS_ALLOWMULTISELECT;
            }
            let (kind, patterns) = (wide(kind), wide(patterns));
            let filter = COMDLG_FILTERSPEC {
                pszName: kind.as_ptr(),
                pszSpec: patterns.as_ptr(),
            };
            check(unsafe { (dialog.table().set_file_types)(dialog.0, 1, &filter) })?;
        }
    }
    check(unsafe { (dialog.table().set_options)(dialog.0, options) })?;
    check(unsafe { (dialog.table().set_title)(dialog.0, wide(title).as_ptr()) })?;
    // Closing the dialog without a choice is an error to Windows, but not to SIECode.
    let shown = unsafe { (dialog.table().show)(dialog.0, GetActiveWindow()) };
    if shown as u32 == 0x8007_0000 | ERROR_CANCELLED {
        return Ok(Vec::new());
    }
    check(shown)?;
    let results = dialog.table().get_results;
    let chosen = Object::<Items>::from(|place| unsafe { results(dialog.0, place) })?;
    let mut count = 0;
    check(unsafe { (chosen.table().get_count)(chosen.0, &mut count) })?;
    (0..count)
        .map(|index| {
            let item = Object::<Item>::from(|place| unsafe {
                (chosen.table().get_item_at)(chosen.0, index, place)
            })?;
            let mut name = std::ptr::null_mut();
            check(unsafe {
                (item.table().get_display_name)(item.0, SIGDN_FILESYSPATH, &mut name)
            })?;
            // Windows ends the path with a zero and leaves freeing it to the caller.
            unsafe {
                let length = (0..).take_while(|&at| *name.add(at) != 0).count();
                let path = OsString::from_wide(std::slice::from_raw_parts(name, length));
                CoTaskMemFree(name.cast());
                Ok(path.into())
            }
        })
        .collect()
}

fn check(result: HRESULT) -> Result<()> {
    if result < 0 {
        return Err(Error::from_raw_os_error(result));
    }
    Ok(())
}

/// COM in use on this thread.
struct Com;

impl Com {
    fn start() -> Result<Self> {
        check(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) })?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

type This = *mut c_void;

/// A COM object: it points to the table of its methods, whose layout is `T`.
struct Object<T>(This, std::marker::PhantomData<T>);

impl<T> Object<T> {
    /// The object that `create` puts in the place it is given.
    fn from(create: impl FnOnce(*mut This) -> HRESULT) -> Result<Self> {
        let mut object = std::ptr::null_mut();
        check(create(&mut object))?;
        Ok(Self(object, std::marker::PhantomData))
    }

    fn table(&self) -> &T {
        unsafe { &**self.0.cast::<*const T>() }
    }
}

impl<T> Drop for Object<T> {
    fn drop(&mut self) {
        // Every object's table starts with the same three methods.
        unsafe {
            let base = &**self.0.cast::<*const Base>();
            (base.release)(self.0);
        }
    }
}

/// `IUnknown`. The names of the skipped methods are in Microsoft's `ShObjIdl_core.h`.
#[repr(C)]
struct Base {
    skipped: [usize; 2],
    release: unsafe extern "system" fn(This) -> u32,
}

/// The identifier of `IFileOpenDialog`.
const OPEN: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);

#[repr(C)]
struct Dialog {
    base: Base,
    show: unsafe extern "system" fn(This, HWND) -> HRESULT,
    set_file_types: unsafe extern "system" fn(This, u32, *const COMDLG_FILTERSPEC) -> HRESULT,
    skipped: [usize; 4],
    set_options: unsafe extern "system" fn(This, u32) -> HRESULT,
    get_options: unsafe extern "system" fn(This, *mut u32) -> HRESULT,
    skipped_too: [usize; 6],
    set_title: unsafe extern "system" fn(This, PCWSTR) -> HRESULT,
    skipped_last: [usize; 9],
    get_results: unsafe extern "system" fn(This, *mut This) -> HRESULT,
}

/// `IShellItemArray`.
#[repr(C)]
struct Items {
    base: Base,
    skipped: [usize; 4],
    get_count: unsafe extern "system" fn(This, *mut u32) -> HRESULT,
    get_item_at: unsafe extern "system" fn(This, u32, *mut This) -> HRESULT,
}

/// `IShellItem`.
#[repr(C)]
struct Item {
    base: Base,
    skipped: [usize; 2],
    get_display_name: unsafe extern "system" fn(This, i32, *mut *mut u16) -> HRESULT,
}
