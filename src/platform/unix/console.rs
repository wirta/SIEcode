// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! A window of the user's own terminal program, for what the user does outside SIECode: installing
//! an agent, signing in to it, or talking to it there.
use super::process::quoted;
use std::fmt::Write as _;
use std::io::{Error, Result, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// Terminal programs, and what stands before the program that they are to run. The first is the
/// one that the user has chosen, where the desktop can tell.
const TERMINALS: [(&str, &[&str]); 15] = [
    ("xdg-terminal-exec", &[]),
    ("x-terminal-emulator", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("ptyxis", &["--"]),
    ("gnome-terminal", &["--"]),
    ("kgx", &["--"]),
    ("konsole", &["-e"]),
    ("mate-terminal", &["-x"]),
    ("lxterminal", &["-e"]),
    ("kitty", &[]),
    ("alacritty", &["-e"]),
    ("foot", &[]),
    ("wezterm", &["start", "--"]),
    ("st", &["-e"]),
    ("xterm", &["-e"]),
];

/// Start the command in a terminal window. The window closes after it, unless it failed.
pub fn in_own_console(command: Command) -> Result<()> {
    let (script, line) = script_of(&command);
    open(&script, &line, chosen())
}

/// The program that the user has chosen in the environment.
fn chosen() -> Option<String> {
    std::env::var("TERMINAL")
        .ok()
        .filter(|name| !name.is_empty())
}

/// What a terminal is to run for a command, and the line that the user would type.
fn script_of(command: &Command) -> (String, String) {
    let words = std::iter::once(command.get_program()).chain(command.get_args());
    let words: Vec<String> = words.map(|word| quoted(&word.to_string_lossy())).collect();
    let mut script = String::new();
    if let Some(folder) = command.get_current_dir() {
        let _ = writeln!(script, "cd {} || exit", quoted(&folder.to_string_lossy()));
    }
    for (name, value) in command.get_envs() {
        let name = name.to_string_lossy();
        let _ = match value {
            Some(value) => writeln!(script, "export {name}={}", quoted(&value.to_string_lossy())),
            None => writeln!(script, "unset {name}"),
        };
    }
    let line = words.join(" ");
    let _ = write!(
        script,
        "{line}\ncode=$?\nif [ $code -ne 0 ]; then\n    printf '\\nEnded with exit code %s. Press Enter. ' $code\n    read -r _\nfi\n"
    );
    (script, line)
}

/// Run a line in a terminal window, which stays open with a shell.
pub fn run_in_console(line: &str) -> Result<()> {
    open(&format!("{line}\nexec bash\n"), line, chosen())
}

/// `line` is what the user can run without such a window.
fn open(script: &str, line: &str, chosen: Option<String>) -> Result<()> {
    let folder = crate::model_settings::app_folder().map_err(Error::other)?;
    std::fs::create_dir_all(&folder)?;
    let script = write_script(&folder, script)?;
    let chosen = chosen.as_deref().map(|name| {
        let known = TERMINALS
            .iter()
            .find(|(known, _)| Path::new(name).ends_with(known));
        (name, known.map_or(&["-e"][..], |(_, before)| before))
    });
    for (name, before) in chosen.into_iter().chain(TERMINALS) {
        let mut terminal = Command::new(name);
        terminal
            .args(before)
            .arg(&script)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut child) = terminal.spawn() {
            std::thread::spawn(move || child.wait());
            return Ok(());
        }
    }
    let _ = std::fs::remove_file(&script);
    Err(Error::other(format!(
        "no terminal program was found. Run this in one: {line}"
    )))
}

/// The script is a file, since each terminal program reads a command line its own way, and some
/// pass on neither the folder nor the environment. Only the user can read it, and it removes
/// itself first.
fn write_script(folder: &Path, text: &str) -> Result<std::path::PathBuf> {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = folder.join(format!("console-{}-{count}.sh", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut options = std::fs::OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)?;
    write!(file, "#!/usr/bin/env bash\nrm -f -- \"$0\"\n{text}")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_console_gets_the_command_its_folder_and_its_environment() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("it's here");
        std::fs::create_dir(&folder).unwrap();
        // A stand-in for the terminal program, which runs what it is given without the rest.
        let terminal = root.path().join("terminal");
        let text = "#!/bin/sh\ncd /; shift; exec env -i PATH=\"$PATH\" \"$@\" </dev/null\n";
        std::fs::write(&terminal, text).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(&terminal, mode).unwrap();
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "printf '%s|' \"$PWD\" \"$TOKEN\" \"$1\" > out; exit 3",
                "sh",
                "two $words",
            ])
            .current_dir(&folder)
            .env("TOKEN", "a 'b' $c");
        let (script, line) = script_of(&command);
        open(&script, &line, Some(terminal.to_string_lossy().into())).unwrap();
        let mut seen = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !seen.ends_with("words|") {
            assert!(std::time::Instant::now() < deadline, "{seen}");
            std::thread::sleep(std::time::Duration::from_millis(10));
            seen = std::fs::read_to_string(folder.join("out")).unwrap_or_default();
        }
        assert_eq!(seen, format!("{}|a 'b' $c|two $words|", folder.display()));
    }
}
