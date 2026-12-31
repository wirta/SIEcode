// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What the user opens outside SIECode: links, files and their folders.
use super::win32::wide;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Open a web page in the user's browser.
pub fn open_page(url: &str) -> io::Result<()> {
    let (open, url) = (wide("open"), wide(url));
    let (window, none) = (null_mut(), null());
    // SAFETY: the texts end in a zero and stay until the call returns.
    let result = unsafe {
        ShellExecuteW(
            window,
            open.as_ptr(),
            url.as_ptr(),
            none,
            none,
            SW_SHOWNORMAL,
        )
    };
    // Up to 32 it is the number of an error.
    if result as isize <= 32 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    Ok(())
}

/// Open a folder or a document with its program, or only show a file selected in Explorer.
pub fn open_file(path: &Path, opened: bool) -> io::Result<()> {
    // Explorer hands the file on and returns; its exit code says nothing about that.
    let mut explorer = std::process::Command::new("explorer.exe");
    explorer.raw_arg(for_explorer(path, opened)).spawn()?;
    Ok(())
}

fn for_explorer(path: &Path, opened: bool) -> String {
    let shown = path.display();
    match opened {
        true => format!("\"{shown}\""),
        false => format!("/select,\"{shown}\""),
    }
}

/// Whether a path starts with a drive, such as `C:/`.
pub fn has_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && b"/\\".contains(&bytes[2])
}

/// The file or folder that a link names. A relative path starts at the project.
pub fn link_path(path: &str, project: Option<&Path>) -> Option<PathBuf> {
    // A slash before the drive comes from a URL.
    let rooted = path.trim_start_matches(['/', '\\']);
    let path = if has_drive(rooted) {
        PathBuf::from(rooted)
    } else if path.starts_with("//") || path.starts_with(r"\\") {
        PathBuf::from(path)
    } else if rooted.is_empty() || rooted.contains(':') {
        return None;
    } else {
        project?.join(rooted)
    };
    // Windows writes the separators, `.` and `..` its own way. This looks at no file.
    std::path::absolute(path).ok()
}

/// Whether a path is on another computer. Only looking there tells that computer who the user
/// is, so nothing does before the user clicks.
pub fn on_network(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().starts_with(br"\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_gets_a_path_with_spaces_and_commas_whole() {
        let path = Path::new(r"D:\my, work\a b.md");
        assert_eq!(for_explorer(path, true), r#""D:\my, work\a b.md""#);
        assert_eq!(for_explorer(path, false), r#"/select,"D:\my, work\a b.md""#);
    }
}
