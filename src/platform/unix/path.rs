// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The PATH of a terminal, for a window that was started from the menu.
use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Read};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// How long the user's shell may take to start before the window opens without its answer.
const PATIENCE: Duration = Duration::from_secs(3);

/// Stands around the answer, since a shell's start-up files may write something too.
const MARK: &str = "<siecode-path>";

/// Take over the PATH that the user's terminals have. Many programs, such as the agents, are put
/// on it by the shell's start-up files, which the menu does not read. Call this before the window
/// opens, while there is only one thread.
pub fn complete_path() {
    let shell = std::env::var_os("SHELL").map(PathBuf::from);
    let asked = shell
        .filter(|shell| shell.is_absolute() && !std::io::stdin().is_terminal())
        .and_then(|shell| path_of(&shell, PATIENCE));
    let path = asked.or_else(|| std::env::var_os("PATH"));
    let own = std::env::home_dir().map(|home| home.join(".local/bin"));
    if let Some(path) = with_folder(path.unwrap_or_default(), own) {
        // SAFETY: nothing else runs yet that could read the environment meanwhile.
        unsafe { std::env::set_var("PATH", path) };
    }
}

/// The PATH that a shell has once it has read its start-up files.
fn path_of(shell: &Path, patience: Duration) -> Option<OsString> {
    let mut command = Command::new(shell);
    command
        .args(["-ic", &format!("printf '%s' \"{MARK}$PATH{MARK}\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // In a session of its own it cannot take the terminal.
    let mut child = super::apart(&mut command).spawn().ok()?;
    let mut output = child.stdout.take()?;
    let (sender, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut text, mut part) = (Vec::new(), [0; 4096]);
        // Something left running by the start-up files may keep the output open.
        while between_marks(&text).is_none() {
            match output.read(&mut part) {
                Ok(count) if count > 0 => text.extend_from_slice(&part[..count]),
                _ => break,
            }
        }
        let _ = sender.send(between_marks(&text).map(<[u8]>::to_vec));
    });
    let path = answer.recv_timeout(patience).ok().flatten();
    let _ = child.kill();
    let _ = child.wait();
    path.filter(|path| !path.is_empty()).map(OsString::from_vec)
}

fn between_marks(text: &[u8]) -> Option<&[u8]> {
    let mark = MARK.as_bytes();
    let find = |text: &[u8]| text.windows(mark.len()).position(|part| part == mark);
    let rest = &text[find(text)? + mark.len()..];
    Some(&rest[..find(rest)?])
}

/// PATH with a folder at its end, if it is not there yet. The agents' installers use
/// `~/.local/bin`, and an agent installed from the window is to be found without a new start.
fn with_folder(path: OsString, folder: Option<PathBuf>) -> Option<OsString> {
    let mut folders: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|folder| folder.as_os_str() != OsStr::new(""))
        .collect();
    folders.extend(folder.filter(|folder| !folders.contains(folder)));
    std::env::join_paths(folders).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(folder: &Path, text: &str) -> PathBuf {
        let file = folder.join("shell");
        std::fs::write(&file, format!("#!/bin/sh\n{text}\n")).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&file, mode).unwrap();
        file
    }

    #[test]
    fn a_shell_tells_the_path_of_its_terminals() {
        let dir = tempfile::tempdir().unwrap();
        // It greets, adds a folder and leaves a program behind, as start-up files may.
        let chatty = shell(
            dir.path(),
            "echo Welcome; PATH='/opt/my tools:/usr/bin:/bin'; sleep 5 & eval \"$2\"",
        );
        let path = path_of(&chatty, Duration::from_secs(4));
        assert_eq!(path.unwrap(), "/opt/my tools:/usr/bin:/bin");

        let silent = shell(dir.path(), "exec sleep 5");
        assert_eq!(path_of(&silent, Duration::from_millis(100)), None);
        assert_eq!(
            path_of(Path::new("/no/shell"), Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn a_folder_is_added_to_path_once() {
        let own = || Some(PathBuf::from("/home/me/.local/bin"));
        let path = with_folder("/usr/bin".into(), own()).unwrap();
        assert_eq!(path, "/usr/bin:/home/me/.local/bin");
        assert_eq!(with_folder(path.clone(), own()).unwrap(), path);
        assert_eq!(with_folder("/usr/bin".into(), None).unwrap(), "/usr/bin");
    }
}
