// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! SIECode on Windows.
pub mod credentials;
pub mod direct3d;
pub mod file_dialog;
mod opener;
mod process;
pub mod pty;
pub mod win32;
pub mod window;

pub use direct3d as card;
pub use opener::{has_drive, link_path, on_network, open_file, open_page};
pub use process::{
    Job, apart, end_descendants, hidden, in_own_console, leave_own_console, own_command,
    run_in_console, script, shell,
};
pub use win32::{local_time, map_file, quoted};

use std::ffi::{OsStr, OsString};
use std::fs::{Metadata, Permissions};
use std::path::{Path, PathBuf};

/// The endings of the files that a program's bare name can mean. Windows itself finds only the
/// first.
pub const PROGRAMS: &[&str] = &["exe", "cmd", "bat"];

/// The shell of the terminals, as the agents are told of it.
macro_rules! terminal_shell {
    () => {
        "PowerShell 5.1"
    };
}
pub(crate) use terminal_shell;

/// Characters with which the terminals' shell makes more of a command than it says.
pub const EXPANDS: &[char] = &[];

/// The programs in a dialog for choosing files.
pub const PROGRAM_FILES: &str = "*.exe";

/// Where SIECode says that a model server's key is kept.
pub const KEY_STORE: &str = "The key is kept in Windows Credential Manager for this address.";

/// The line of a terminal that runs an official installer. Its script has this address, without
/// the ending that tells the system.
macro_rules! installer {
    ($address:literal) => {
        concat!("irm ", $address, ".ps1 | iex")
    };
}
pub(crate) use installer;

/// How a full path starts that a text names, as a part of a pattern.
pub const LINK_ROOTS: &str = r"[A-Za-z]:[\\/]";

/// The folders that can be the user's Desktop. OneDrive may keep it.
pub fn desktops() -> Vec<PathBuf> {
    let drive = std::env::var_os("OneDrive").map(PathBuf::from);
    let roots = [std::env::home_dir(), drive].into_iter().flatten();
    roots.map(|root| root.join("Desktop")).collect()
}

/// Fonts for the characters that SIECode's own lack: symbols, then Chinese and Japanese, then
/// Korean.
pub fn fonts() -> Vec<PathBuf> {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let folder = Path::new(&windows).join("Fonts");
    let names = ["seguisym.ttf", "msyh.ttc", "malgun.ttf"];
    names.map(|name| folder.join(name)).into()
}

/// Programs have the same PATH here however they are started.
pub fn complete_path() {}

/// The file of a program.
pub fn program_file(name: &str) -> String {
    format!("{name}.exe")
}

/// Whether a file is a program that can be started.
pub fn may_run(path: &Path, _: &Metadata) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// A path without the prefix that Windows gives a full one. Ordinary drive and UNC paths work in
/// more programs.
pub fn plain_path(path: PathBuf) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let wide: Vec<_> = path.as_os_str().encode_wide().collect();
    let verbatim: Vec<_> = OsStr::new(r"\\?\").encode_wide().collect();
    let unc: Vec<_> = OsStr::new(r"\\?\UNC\").encode_wide().collect();
    if let Some(tail) = wide.strip_prefix(unc.as_slice()) {
        let mut normal = vec![u16::from(b'\\'); 2];
        normal.extend_from_slice(tail);
        return OsString::from_wide(&normal).into();
    }
    if let Some(tail) = wide.strip_prefix(verbatim.as_slice())
        && tail.get(1) == Some(&u16::from(b':'))
    {
        return OsString::from_wide(tail).into();
    }
    path
}

/// A folder's path in the one form that all ways to write it have in common.
pub fn comparable(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

/// SIECode's own folder in the user's data.
pub fn data_folder() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("SIECode"))
}

/// Who may use a file, as Unix writes it. Windows only knows whether it can be written.
pub fn mode(permissions: &Permissions) -> u32 {
    if permissions.readonly() { 0o444 } else { 0o644 }
}

pub fn set_mode(permissions: &mut Permissions, mode: u32) {
    permissions.set_readonly(mode & 0o200 == 0);
}
