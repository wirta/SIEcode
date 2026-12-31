// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! SIECode on Linux and macOS.
pub mod credentials;
mod process;
pub mod pty;

pub use process::{Job, apart, end_descendants, hidden, own_command, quoted, script, shell};

use std::fs::{Metadata, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The endings of the files that a program's bare name can mean. The system finds it itself.
pub const PROGRAMS: &[&str] = &[];

/// The shell of the terminals, as the agents are told of it.
macro_rules! terminal_shell {
    () => {
        "bash"
    };
}
pub(crate) use terminal_shell;

/// Characters with which the terminals' shell makes more of a command than it says: bash puts an
/// earlier command in place of `!!`.
pub const EXPANDS: &[char] = &['!'];

/// The file of a program.
pub fn program_file(name: &str) -> String {
    name.to_owned()
}

/// Whether a file is a program that can be started.
pub fn may_run(_: &Path, metadata: &Metadata) -> bool {
    metadata.permissions().mode() & 0o111 != 0
}

/// A full path as other programs take it, which here is the path itself.
pub fn plain_path(path: PathBuf) -> PathBuf {
    path
}

/// A folder's path in the one form that all ways to write it have in common.
pub fn comparable(path: &str) -> String {
    path.to_owned()
}

/// SIECode's own folder in the user's data.
#[cfg(target_os = "macos")]
pub fn data_folder() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Library/Application Support/SIECode"))
}

/// SIECode's own folder in the user's data, as the XDG base directories name it. A path that is
/// not absolute is to be ignored.
#[cfg(not(target_os = "macos"))]
pub fn data_folder() -> Option<PathBuf> {
    let chosen = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let data = chosen
        .filter(|path| path.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".local/share")))?;
    Some(data.join("siecode"))
}

/// Who may use a file.
pub fn mode(permissions: &Permissions) -> u32 {
    permissions.mode()
}

pub fn set_mode(permissions: &mut Permissions, mode: u32) {
    permissions.set_mode(mode);
}
