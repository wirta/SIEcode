// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The user's terminals in the window. Each keeps one shell running in the project, so a
//! changed folder or a variable lasts from one command to the next. A command is sent to the
//! shell on one line, wrapped so that the shell ends it with a marker telling the command's
//! exit code and the folder it left the shell in; a line typed while a command runs goes to that
//! command as its input. What a terminal shows is also kept in the project, so agents can read
//! it through the map.
//!
//! This is the light terminal: programs write into a pipe, not a console, so full-screen
//! programs and single key presses do not work.

use crate::processes::Session;
use base64::Engine as _;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Starts the shell's line that tells a command ended.
const MARKER: &str = "\u{1}SIECODE-END ";
/// The text a terminal keeps for the window.
const SHOWN: usize = 64 * 1024;
/// A log longer than this keeps its newer half.
const LOG_LIMIT: u64 = 512 * 1024;
/// What the map gives an agent of one terminal.
const READ: usize = 12_000;
/// Where the terminals are kept in the project.
const FOLDER: &str = ".siecode/terminals";
/// The terminal every project has.
pub const FIRST: &str = "TERMINAL";

pub struct Terminal {
    pub name: String,
    project: PathBuf,
    /// The folder the shell is in.
    folder: PathBuf,
    /// Started with the first command.
    session: Option<Session>,
    offset: usize,
    /// Output bytes that do not make a whole character yet.
    bytes: Vec<u8>,
    /// Output that may still turn out to be the end marker.
    pending: String,
    /// What the terminal shows.
    pub text: String,
    /// The command running now.
    pub command: Option<String>,
    /// The commands typed here, newest last.
    pub history: Vec<String>,
}

impl Terminal {
    pub fn new(project: &Path, name: &str) -> Self {
        Self {
            name: name.to_owned(),
            project: project.to_owned(),
            folder: project.to_owned(),
            session: None,
            offset: 0,
            bytes: Vec::new(),
            pending: String::new(),
            text: String::new(),
            command: None,
            history: Vec::new(),
        }
    }

    pub fn running(&self) -> bool {
        self.command.is_some()
    }

    /// What stands before the input: the shell and the folder it is in.
    pub fn prompt(&self) -> String {
        let folder = self.folder.to_string_lossy();
        let folder = folder.strip_prefix(r"\\?\").unwrap_or(&folder);
        if cfg!(windows) {
            format!("PS {folder}>")
        } else {
            format!("{folder} $")
        }
    }

    /// Run a line as a command, or, while a command runs, give it to that command.
    pub fn enter(&mut self, line: &str) -> Result<(), String> {
        if self.running() {
            self.show(&format!("{line}\n"));
            return self.session()?.send(&format!("{line}\n"));
        }
        let line = line.trim();
        if line.is_empty() {
            return Ok(());
        }
        if self.history.last().is_none_or(|last| last != line) {
            self.history.push(line.to_owned());
        }
        self.show(&format!("{} {line}\n", self.prompt()));
        self.session()?.send(&wrap(line))?;
        self.command = Some(line.to_owned());
        Ok(())
    }

    /// End the running command, and everything it started, by starting the shell again in
    /// the same folder.
    pub fn stop(&mut self) {
        self.session = None;
        if self.command.take().is_some() {
            self.show("Stopped.\n");
        }
        self.offset = 0;
        self.bytes.clear();
        self.pending.clear();
    }

    /// Tell something in the terminal, such as why a line could not be run.
    pub fn note(&mut self, text: &str) {
        self.show(&format!("{text}\n"));
    }

    /// Take in what the shell wrote. True when something changed.
    pub fn poll(&mut self) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        let (bytes, offset) = session.read(self.offset);
        let ended = !session.running();
        self.offset = offset;
        if bytes.is_empty() {
            if ended && self.command.is_some() {
                self.command = None;
                self.session = None;
                self.offset = 0;
                self.show("The shell ended.\n");
                return true;
            }
            return false;
        }
        self.bytes.extend(bytes);
        let whole = match std::str::from_utf8(&self.bytes) {
            Ok(text) => text.len(),
            // An incomplete character at the end waits for the rest; a broken one is shown.
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => self.bytes.len(),
        };
        let text = String::from_utf8_lossy(&self.bytes[..whole]).into_owned();
        self.bytes.drain(..whole);
        self.pending.push_str(&text);
        self.take_pending();
        true
    }

    /// Show the pending output up to where an end marker may still be forming, and end the
    /// command at each marker.
    fn take_pending(&mut self) {
        while let Some(at) = self.pending.find(MARKER) {
            let Some(length) = self.pending[at..].find('\n') else {
                // The marker's line is not whole yet.
                let before: String = self.pending.drain(..at).collect();
                self.show(&before);
                return;
            };
            let before: String = self.pending[..at].to_owned();
            let line = self.pending[at + MARKER.len()..at + length]
                .trim_end_matches('\r')
                .to_owned();
            self.pending.drain(..at + length + 1);
            self.show(&before);
            self.ended(&line);
        }
        // A marker starts with a character programs do not print; until it comes, the
        // output is shown at once, so a question without a line break shows too.
        let keep = self.pending.rfind('\u{1}').unwrap_or(self.pending.len());
        let shown: String = self.pending.drain(..keep).collect();
        self.show(&shown);
    }

    /// The shell's end marker: the exit code and the folder.
    fn ended(&mut self, marker: &str) {
        let (code, folder) = marker.split_once(' ').unwrap_or((marker, ""));
        if !folder.is_empty() {
            self.folder = PathBuf::from(folder);
        }
        if self.command.take().is_some() && code != "0" {
            self.show(&format!("Exit code {code}.\n"));
        }
    }

    fn session(&mut self) -> Result<&Session, String> {
        if self
            .session
            .as_ref()
            .is_none_or(|session| !session.running())
        {
            let session = Session::start(shell(), self.folder.clone())?;
            if cfg!(windows) {
                // Programs' output and the commands sent in base64 are read as UTF-8.
                session.send("[Console]::OutputEncoding = [Text.Encoding]::UTF8\n")?;
            }
            self.session = Some(session);
            self.offset = 0;
        }
        Ok(self.session.as_ref().expect("started above"))
    }

    /// Add to what the terminal shows, and to its log. A carriage return without a line
    /// break starts the line again, as progress lines expect.
    fn show(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let text = text.replace("\r\n", "\n");
        for (index, part) in text.split('\r').enumerate() {
            if index > 0 {
                let start = self.text.rfind('\n').map_or(0, |at| at + 1);
                self.text.truncate(start);
            }
            self.text.push_str(part);
        }
        if self.text.len() > SHOWN {
            let mut cut = self.text.len() - SHOWN;
            while !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
        }
        let _ = log(&self.project, &self.name, &text.replace('\r', "\n"));
    }
}

/// The shell a terminal runs, reading its commands from its input.
fn shell() -> Vec<String> {
    if cfg!(windows) {
        ["powershell.exe", "-NoLogo", "-NoProfile", "-Command", "-"]
            .map(String::from)
            .to_vec()
    } else {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        vec![shell, "-s".into()]
    }
}

/// A command as the shell is sent it: on one line, so a program reading its input does not
/// take the end marker, and in base64, so no character or quote is lost on the way.
fn wrap(line: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(line);
    if cfg!(windows) {
        format!(
            "$global:LASTEXITCODE = 0; $siecodeOk = $true; \
             try {{ Invoke-Expression ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}'))) | Out-Default; $siecodeOk = $? }} \
             catch {{ $siecodeOk = $false; [Console]::Error.WriteLine($_) }}; \
             [Console]::Out.WriteLine([char]1 + 'SIECODE-END ' + $(if ($LASTEXITCODE) {{ $LASTEXITCODE }} elseif ($siecodeOk) {{ 0 }} else {{ 1 }}) + ' ' + $PWD.Path)\n"
        )
    } else {
        format!(
            "eval \"$(printf '%s' '{encoded}' | base64 -d)\"; printf '\\001SIECODE-END %s %s\\n' \"$?\" \"$PWD\"\n"
        )
    }
}

fn log_file(project: &Path, name: &str) -> PathBuf {
    let file: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    project.join(FOLDER).join(format!("{file}.log"))
}

/// Keep what a terminal shows for the agents. A long log keeps its newer half.
fn log(project: &Path, name: &str, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let path = log_file(project, name);
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    if path.metadata().is_ok_and(|info| info.len() > LOG_LIMIT) {
        let kept = std::fs::read(&path)?;
        let half = kept.len() - kept.len() / 2;
        let start = kept[half..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(half, |at| half + at + 1);
        std::fs::write(&path, &kept[start..])?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?
        .write_all(text.as_bytes())
}

/// The terminals of a project, by name: the first, then those the user added.
pub fn names(project: &Path) -> Vec<String> {
    let path = project.join(FOLDER).join("terminals.json");
    let mut names: Vec<String> = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    names.retain(|name| name != FIRST);
    names.insert(0, FIRST.to_owned());
    names
}

/// Keep the project's terminals.
pub fn save_names(project: &Path, names: &[String]) -> Result<(), String> {
    let folder = project.join(FOLDER);
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(names).map_err(|error| error.to_string())?;
    std::fs::write(folder.join("terminals.json"), text).map_err(|error| error.to_string())
}

/// The name for another terminal: the first number not in use.
pub fn next_name(names: &[String]) -> String {
    (2..)
        .map(|number| format!("{FIRST} {number}"))
        .find(|name| !names.contains(name))
        .expect("a free number")
}

/// What the user's terminals show, for an agent: each terminal's latest output, or the one
/// named. Commands stand after the shell's prompt, and a failed one ends with its exit code.
pub fn read(project: &Path, name: &str) -> Result<String, String> {
    let names = names(project);
    let wanted: Vec<&String> = match name.trim() {
        "" => names.iter().collect(),
        name => names
            .iter()
            .filter(|known| known.eq_ignore_ascii_case(name))
            .collect(),
    };
    if wanted.is_empty() {
        return Err(format!(
            "No terminal is named {name}. The terminals are {}.",
            names.join(", ")
        ));
    }
    let mut answer = String::new();
    for name in wanted {
        let text = std::fs::read_to_string(log_file(project, name)).unwrap_or_default();
        let text = text.trim_end();
        let _ = write!(answer, "{name}");
        if text.is_empty() {
            answer.push_str(": nothing run yet.\n\n");
            continue;
        }
        let mut start = text.len().saturating_sub(READ);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        let shown = match start {
            0 => text,
            _ => {
                let line = text[start..].find('\n').map_or(start, |at| start + at + 1);
                answer.push_str(" (its latest output)");
                &text[line..]
            }
        };
        let _ = write!(answer, ":\n{shown}\n\n");
    }
    Ok(answer.trim_end().to_owned())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn until(terminal: &mut Terminal, done: impl Fn(&Terminal) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(terminal) {
            terminal.poll();
            assert!(Instant::now() < deadline, "{}", terminal.text);
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_terminal_keeps_its_folder_tells_failures_and_feeds_a_running_program() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        let mut terminal = Terminal::new(root.path(), FIRST);
        terminal.enter("cd sub").unwrap();
        until(&mut terminal, |terminal| !terminal.running());
        assert!(terminal.prompt().ends_with("sub>"), "{}", terminal.prompt());
        terminal.enter("Write-Output 'aä€'; cmd /c exit 3").unwrap();
        until(&mut terminal, |terminal| !terminal.running());
        assert!(terminal.text.contains("aä€\n"), "{}", terminal.text);
        assert!(terminal.text.contains("Exit code 3."), "{}", terminal.text);
        // A program that asks gets the next line, and the shell goes on after it.
        terminal
            .enter("$name = Read-Host 'name'; Write-Output \"hello $name\"")
            .unwrap();
        until(&mut terminal, |terminal| terminal.text.contains("name"));
        terminal.enter("world").unwrap();
        until(&mut terminal, |terminal| !terminal.running());
        assert!(terminal.text.contains("hello world"), "{}", terminal.text);
        assert!(!terminal.text.contains('\u{1}'), "{}", terminal.text);
        // What the user saw is there for the agents too.
        let read = read(root.path(), "terminal").unwrap();
        assert!(read.starts_with("TERMINAL:\nPS "), "{read}");
        assert!(read.contains("Exit code 3."), "{read}");
        assert!(super::read(root.path(), "other").is_err());
    }

    #[test]
    fn stopping_ends_the_command_and_keeps_the_folder() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        let mut terminal = Terminal::new(root.path(), FIRST);
        terminal.enter("cd sub").unwrap();
        until(&mut terminal, |terminal| !terminal.running());
        terminal.enter("ping -n 60 127.0.0.1").unwrap();
        until(&mut terminal, |terminal| terminal.text.contains("Reply"));
        terminal.stop();
        assert!(!terminal.running());
        terminal.enter("(Get-Location).Path").unwrap();
        until(&mut terminal, |terminal| !terminal.running());
        assert!(
            terminal.text.trim_end().ends_with("sub"),
            "{}",
            terminal.text
        );
    }

    #[test]
    fn terminals_are_named_and_kept_per_project() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(names(root.path()), [FIRST]);
        let mut kept = names(root.path());
        kept.push(next_name(&kept));
        save_names(root.path(), &kept).unwrap();
        assert_eq!(names(root.path()), [FIRST, "TERMINAL 2"]);
        assert_eq!(next_name(&names(root.path())), "TERMINAL 3");
    }
}
