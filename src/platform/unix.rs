// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! SIECode on Linux and macOS.
mod console;
pub mod credentials;
mod dbus;
pub mod file_dialog;
mod opener;
pub mod opengl;
mod path;
mod process;
pub mod pty;
pub mod window;

pub use console::{in_own_console, run_in_console};
pub use opener::{has_drive, link_path, on_network, open_file, open_page};
pub use opengl as card;
pub use path::complete_path;
pub use process::{Job, apart, end_descendants, hidden, own_command, quoted, script, shell};

use std::fs::{Metadata, Permissions};
use std::io::{Error, Result};
use std::os::fd::AsRawFd;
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

/// The programs in a dialog for choosing files.
pub const PROGRAM_FILES: &str = "*";

/// Where SIECode says that a model server's key is kept.
pub const KEY_STORE: &str = "The key is kept in the desktop's keyring for this address.";

/// The line of a terminal that runs an official installer. Its script has this address, without
/// the ending that tells the system.
macro_rules! installer {
    ($address:literal) => {
        concat!("curl -fsSL ", $address, ".sh | bash")
    };
}
pub(crate) use installer;

/// SIECode has a console only when it was started from one, which stays.
pub fn leave_own_console() {}

/// How a full path starts that a text names, as a part of a pattern. A slash alone means many
/// other things, so only the folders that a system has are known. Agents may name a path of
/// Windows here too.
pub const LINK_ROOTS: &str = r"[A-Za-z]:[\\/]|(?:~|/(?:Users|Volumes|etc|home|media|mnt|opt|proc|root|run|srv|tmp|usr|var))/";

/// The folder that is the user's Desktop, which has its name in the user's language.
pub fn desktops() -> Vec<PathBuf> {
    let Some(home) = std::env::home_dir() else {
        return Vec::new();
    };
    let settings = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let settings = settings.unwrap_or_else(|| home.join(".config"));
    let text = std::fs::read_to_string(settings.join("user-dirs.dirs")).unwrap_or_default();
    let named = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("XDG_DESKTOP_DIR="));
    let named = named.map(|value| {
        let value = value.trim_matches('"');
        match value.strip_prefix("$HOME/") {
            Some(rest) => home.join(rest),
            None => value.into(),
        }
    });
    named.into_iter().chain([home.join("Desktop")]).collect()
}

/// Fonts for the characters that SIECode's own lack: symbols, then Chinese, Japanese and Korean.
/// Each system keeps them in folders of its own.
pub fn fonts() -> Vec<PathBuf> {
    const WANTED: [&[&str]; 3] = [
        &["DejaVuSans.ttf", "Apple Symbols.ttf"],
        &[
            "NotoSansSymbols2-Regular.ttf",
            "NotoSansSymbols2-Regular.otf",
        ],
        &[
            "NotoSansCJK-Regular.ttc",
            "NotoSansCJKsc-Regular.otf",
            "wqy-microhei.ttc",
            "PingFang.ttc",
        ],
    ];
    let mut folders: Vec<PathBuf> = [
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/System/Library/Fonts",
    ]
    .map(PathBuf::from)
    .into();
    if let Some(home) = std::env::home_dir() {
        folders
            .extend([".local/share/fonts", ".fonts", "Library/Fonts"].map(|name| home.join(name)));
    }
    let mut found: [Option<PathBuf>; 3] = Default::default();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            // A link to a folder is not followed, so this comes to an end.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(entry.path());
            }
            let place = WANTED
                .iter()
                .position(|names| names.iter().any(|name| entry.file_name() == *name));
            if let Some(place) = place {
                found[place].get_or_insert_with(|| entry.path());
            }
        }
    }
    found.into_iter().flatten().collect()
}

/// A file as the system itself keeps it: read when it is needed, and shared with the programs
/// that use it too, so a large one takes next to no memory of SIECode's. It stays until SIECode
/// ends. Only for files that do not change, such as the system's fonts.
pub fn map_file(path: &Path) -> Result<&'static [u8]> {
    let file = std::fs::File::open(path)?;
    let length = file.metadata()?.len() as usize;
    let (how, shared) = (libc::PROT_READ, libc::MAP_SHARED);
    // SAFETY: the file is open, and nothing takes the mapping away again.
    unsafe {
        let view = libc::mmap(
            std::ptr::null_mut(),
            length,
            how,
            shared,
            file.as_raw_fd(),
            0,
        );
        if view == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(std::slice::from_raw_parts(view.cast(), length))
    }
}

/// The date and time as the user's clock shows them.
pub fn local_time() -> super::Time {
    // SAFETY: the structure may be all zeros, and the calls only write what they are given.
    let now = unsafe {
        let mut now: libc::tm = std::mem::zeroed();
        libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut now);
        now
    };
    super::Time {
        year: now.tm_year + 1900,
        month: now.tm_mon + 1,
        day: now.tm_mday,
        hour: now.tm_hour,
        minute: now.tm_min,
        second: now.tm_sec,
    }
}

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
