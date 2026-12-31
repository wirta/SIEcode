// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What the user opens outside SIECode: links, files and their folders.
use super::process::set_free;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "macos")]
const OPENER: &str = "open";
#[cfg(not(target_os = "macos"))]
const OPENER: &str = "xdg-open";

/// Hand something to the program that the desktop has for it. It goes on without SIECode.
fn open(what: &OsStr) -> io::Result<()> {
    set_free(Command::new(OPENER).arg(what))
}

/// Open a web page in the user's browser.
pub fn open_page(url: &str) -> io::Result<()> {
    open(OsStr::new(url))
}

/// Open a folder or a document with its program, or only the folder that a file is in.
pub fn open_file(path: &Path, opened: bool) -> io::Result<()> {
    let shown = if opened {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    open(shown.as_os_str())
}

/// Whether a path starts with a drive, which only those of Windows do.
pub fn has_drive(_: &str) -> bool {
    false
}

/// The file or folder that a link names. A relative path starts at the project, and so does one
/// from the project's root, as on the web, when there is such a file and no other.
pub fn link_path(path: &str, project: Option<&Path>) -> Option<PathBuf> {
    let rooted = path.trim_start_matches('/');
    if rooted.is_empty() || path.starts_with("//") {
        return None;
    }
    if path.starts_with('/') {
        let own = project.map(|project| project.join(rooted));
        let own = own.filter(|own| own.exists() && !Path::new(path).exists());
        return Some(own.unwrap_or_else(|| path.into()));
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return Some(std::env::home_dir()?.join(rest));
    }
    // What has a colon is another kind of link, such as an address for mail.
    if path.contains(':') {
        return None;
    }
    std::path::absolute(project?.join(path)).ok()
}

/// Whether a path is on another computer. Its folders look like all others here.
pub fn on_network(_: &Path) -> bool {
    false
}
