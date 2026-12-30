// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The user's terminals. Each runs the user's shell in the project, in a console of its own
//! (`pty`), so everything that works in a terminal works here. `screen` holds what it shows.
//! The shell's prompt tells SIECode, unseen, where each command starts and ends, its exit code
//! and the folder. What a terminal shows is also kept as text in the project (`log`), so
//! agents can read it through the map.
mod line;
mod log;
mod parser;
pub mod screen;

pub use line::{Cell, Color, Style};

use crate::pty::{Pty, Size};
use crate::win32::plain_path;
use log::Log;
use screen::Screen;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// How often a changing screen is saved for the agents.
const SAVE_EVERY: Duration = Duration::from_millis(500);
/// What the map gives an agent of one terminal.
const READ: usize = 12_000;
/// Where the terminals are kept in the project.
const FOLDER: &str = ".siecode/terminals";
/// The terminal every project has.
pub const FIRST: &str = "TERMINAL";

pub struct Terminal {
    pub name: String,
    project: PathBuf,
    /// The console the shell runs in. The shell starts when the terminal is first shown.
    pty: Option<Pty>,
    shared: Arc<Shared>,
    /// Wakes the thread that saves the log.
    changed: Option<SyncSender<()>>,
    /// The width changed since the last key, so the shell has its prompt in the wrong place.
    moved: bool,
}

/// What the terminal shares with the threads that take in the shell's output.
struct Shared {
    state: Mutex<State>,
    log: Mutex<Log>,
    /// Someone looks at the terminal, so each change is to be drawn.
    watched: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}

pub struct State {
    pub screen: Screen,
    size: Size,
    /// Which start of the shell this is. Output of an earlier one is left out.
    start: u64,
    /// The shell runs.
    alive: bool,
}

impl Terminal {
    /// `wake` is called when the terminal has something new to draw.
    pub fn new(project: &Path, name: &str, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let size = Size {
            columns: 80,
            rows: 24,
        };
        Self {
            name: name.to_owned(),
            project: PathBuf::from(plain_path(project)),
            pty: None,
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    screen: Screen::new(size),
                    size,
                    start: 0,
                    alive: false,
                }),
                log: Mutex::new(Log::new(log_file(project, name))),
                watched: AtomicBool::new(false),
                wake: Box::new(wake),
            }),
            changed: None,
            moved: false,
        }
    }

    /// What the terminal shows. Its shell's output waits while this is held.
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.shared.state()
    }

    /// The command that runs now.
    pub fn command(&self) -> Option<String> {
        self.state().screen.command.clone()
    }

    /// The folder the shell is in.
    pub fn folder(&self) -> PathBuf {
        let told = self.state().screen.folder.as_ref().map(PathBuf::from);
        told.unwrap_or_else(|| self.project.clone())
    }

    /// Tell whether the terminal is looked at. A program that goes on where nobody sees it
    /// does not make the window draw. Say so before drawing it, so that no change is missed.
    pub fn watch(&self, watched: bool) {
        self.shared.watched.store(watched, Ordering::Relaxed);
    }

    /// Show the terminal at a size. The first time starts the shell.
    pub fn show(&mut self, size: Size) {
        let mut state = self.shared.state();
        let changed = state.size != size;
        if changed {
            self.moved |= state.size.columns != size.columns;
            state.size = size;
            state.screen.resize(size);
        }
        drop(state);
        if self.changed.is_none() {
            self.start();
        } else if changed && let Some(pty) = &self.pty {
            let _ = pty.resize(size);
        }
    }

    /// Give the program what the user typed, as a terminal sends it. After the shell has ended,
    /// Enter starts it again.
    pub fn send(&mut self, typed: &[u8]) {
        let state = self.shared.state();
        let (alive, at_prompt) = (state.alive, state.screen.command.is_none());
        drop(state);
        if alive {
            if at_prompt && std::mem::take(&mut self.moved) {
                self.tell(DRAW_PROMPT);
            }
            self.tell(typed);
        } else if typed.contains(&b'\r') {
            self.start();
        }
    }

    /// Give the program what is not typed, such as where the mouse is.
    pub fn tell(&self, bytes: &[u8]) {
        if let Some(pty) = &self.pty {
            pty.send(bytes);
        }
    }

    /// End everything that runs in the terminal, and start the shell again in the same folder.
    pub fn stop(&mut self) {
        self.end();
        self.state().screen.note("Stopped.");
        self.start();
    }

    /// End the shell and everything it started. What they still write is left out.
    fn end(&mut self) {
        let mut state = self.shared.state();
        state.start += 1;
        state.alive = false;
        drop(state);
        self.pty = None;
    }

    fn start(&mut self) {
        self.end();
        let folder = Some(self.folder()).filter(|folder| folder.is_dir());
        let folder = folder.unwrap_or_else(|| self.project.clone());
        let mut state = self.shared.state();
        state.screen.restart();
        state.alive = true;
        let (start, size) = (state.start, state.size);
        drop(state);
        self.moved = false;

        let changed = self.changed.get_or_insert_with(|| {
            let (changed, changes) = mpsc::sync_channel(1);
            let shared = Arc::clone(&self.shared);
            std::thread::spawn(move || {
                while changes.recv().is_ok() {
                    std::thread::sleep(SAVE_EVERY);
                    shared.save();
                }
            });
            changed
        });
        let hear = {
            let (shared, changed) = (Arc::clone(&self.shared), changed.clone());
            move |output: &[u8]| {
                let mut state = shared.state();
                if state.start != start {
                    return Vec::new();
                }
                let screen = &mut state.screen;
                let before = screen.command.is_some();
                screen.read(output);
                let answer = screen.take_answer();
                let told = screen.command.is_some() != before;
                drop(state);
                // A full channel means that the change is going to be saved anyway.
                let _ = changed.try_send(());
                if told || shared.watched.load(Ordering::Relaxed) {
                    (shared.wake)();
                }
                answer
            }
        };
        let ended = {
            let (shared, changed) = (Arc::clone(&self.shared), changed.clone());
            move || {
                let mut state = shared.state();
                if state.start == start {
                    state.over("The shell ended. Press Enter to start it again.");
                    drop(state);
                    let _ = changed.try_send(());
                    (shared.wake)();
                }
            }
        };
        match Pty::start(&shell(), &folder, size, hear, ended) {
            Ok(pty) => self.pty = Some(pty),
            Err(error) => self.state().over(&format!(
                "The shell did not start: {error}. Press Enter to try again."
            )),
        }
    }
}

/// The shell and what it runs end with the terminal, and the log is made whole.
impl Drop for Terminal {
    fn drop(&mut self) {
        if self.changed.is_some() {
            self.end();
            self.shared.save();
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("terminal lock")
    }

    fn save(&self) {
        let mut log = self.log.lock().expect("terminal log lock");
        let mut state = self.state();
        let left = state.screen.take_left();
        let text = state.screen.text();
        drop(state);
        // Without its log the terminal still works; only the agents see less.
        let _ = log.save(&left, &text);
    }
}

impl State {
    /// The shell does not run any more, or did not start.
    fn over(&mut self, why: &str) {
        self.alive = false;
        self.screen.note(why);
    }
}

/// The user's shell, as a command line. The user's own profile is read before the hook.
fn shell() -> OsString {
    format!("powershell.exe -NoLogo -NoExit -Command \"{HOOK}\"").into()
}

/// F24 pressed and released, which the hook makes draw the prompt again. PowerShell remembers
/// where its prompt ended at the old width, and would write over it. No keyboard has the key.
const DRAW_PROMPT: &[u8] = b"\x1b[135;0;0;1;0;1_\x1b[135;0;0;0;0;1_";

/// Makes PowerShell tell SIECode what it does. The file tells more.
const HOOK: &str = include_str!("terminal/hook.ps1");

fn log_file(project: &Path, name: &str) -> PathBuf {
    let file: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    project.join(FOLDER).join(format!("{file}.log"))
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
    let path = project.join(FOLDER).join("terminals.json");
    let text = serde_json::to_vec_pretty(names).map_err(|error| error.to_string())?;
    crate::safe_save::save(&path, &text).map_err(|error| error.to_string())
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
        let text = std::fs::read(log_file(project, name)).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let text = text.trim_end();
        let _ = write!(answer, "{name}");
        if text.is_empty() {
            answer.push_str(": nothing run yet.\n\n");
            continue;
        }
        let shown = match text.ceil_char_boundary(text.len().saturating_sub(READ)) {
            0 => text,
            start => {
                let line = text[start..].find('\n').map_or(start, |at| start + at + 1);
                answer.push_str(" (its latest output)");
                &text[line..]
            }
        };
        let _ = write!(answer, ":\n{shown}\n\n");
    }
    Ok(answer.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const SIZE: Size = Size {
        columns: 100,
        rows: 12,
    };

    fn open(project: &Path) -> Terminal {
        let mut terminal = Terminal::new(project, FIRST, || {});
        terminal.show(SIZE);
        until(&terminal, |text| text.trim_end().ends_with('>'));
        terminal
    }

    /// Wait until the terminal's text is as wanted, and return it.
    fn until(terminal: &Terminal, done: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let text = terminal.state().screen.text();
            if done(&text) {
                return text;
            }
            assert!(Instant::now() < deadline, "{text}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    #[test]
    fn a_terminal_runs_the_users_shell_and_agents_can_read_it() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        let mut terminal = open(root.path());
        assert_eq!(terminal.command(), None);
        terminal.send(b"cd sub\r");
        until(&terminal, |text| text.trim_end().ends_with("sub>"));
        assert!(terminal.folder().ends_with("sub"));
        terminal.send("Write-Output ('a' + 'ä€'); cmd /c exit 3\r".as_bytes());
        until(&terminal, |text| text.contains("\naä€\nExit code 3.\nPS "));
        // A program that asks gets the next line, and the terminal tells what runs.
        terminal.send(b"$name = Read-Host 'your name'; Write-Output ('hello ' + $name)\r");
        until(&terminal, |text| text.contains("\nyour name:"));
        assert!(terminal.command().unwrap().starts_with("$name = Read-Host"));
        terminal.send(b"world\r");
        until(&terminal, |text| text.contains("\nhello world\nPS "));
        assert_eq!(terminal.command(), None);
        // Single keys reach the program, which a pipe never gave.
        terminal.send(b"'key ' + [Console]::ReadKey($true).KeyChar\r");
        until(&terminal, |text| text.contains("ReadKey"));
        std::thread::sleep(Duration::from_millis(300));
        terminal.send(b"q");
        until(&terminal, |text| text.contains("\nkey q\n"));

        std::thread::sleep(SAVE_EVERY * 2);
        let read = read(root.path(), "terminal").unwrap();
        assert!(read.starts_with("TERMINAL:\nPS "), "{read}");
        assert!(read.contains("Exit code 3."), "{read}");
        assert!(read.contains("\nhello world\n"), "{read}");
        assert!(!read.contains('\u{1b}'), "{read}");
        assert!(super::read(root.path(), "other").is_err());
    }

    #[test]
    fn a_new_width_keeps_the_prompt_and_an_old_failure_is_not_told_again() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("a folder with a name of many letters");
        std::fs::create_dir(&root).unwrap();
        let mut terminal = open(&root);
        terminal.send(b"cmd /c exit 7\r");
        until(&terminal, |text| text.contains("Exit code 7."));
        terminal.send(b"Get-Item missing\r");
        until(&terminal, |text| text.contains("Exit code 1."));
        terminal.send(b"'kept'");
        until(&terminal, |text| text.ends_with("'kept'\n"));
        // PowerShell draws its line again at the next key, over its prompt at the wrong place
        // if it is not told.
        for columns in [36, 90, 50, 30, 95] {
            terminal.show(Size { columns, ..SIZE });
            std::thread::sleep(Duration::from_millis(500));
            terminal.send(b"x");
            std::thread::sleep(Duration::from_millis(500));
            terminal.send(b"\x7f");
            std::thread::sleep(Duration::from_millis(500));
            let text = terminal.state().screen.text();
            assert!(
                text.ends_with("many letters> 'kept'\n"),
                "{columns}: {text}"
            );
            assert_eq!(text.matches("'kept'").count(), 1, "{columns}: {text}");
        }
        terminal.send(b"\r");
        until(&terminal, |text| text.contains("\nkept\n"));
    }

    #[test]
    fn a_prompt_changed_in_the_shell_works_too() {
        let root = tempfile::tempdir().unwrap();
        let mut terminal = open(root.path());
        // As a Python environment does when it is activated.
        terminal.send(b"$old = $function:prompt; function prompt { Write-Host '(venv) ' -NoNewline; & $old }\r");
        until(&terminal, |text| text.contains("\n(venv) PS "));
        terminal.send(b"'kept'");
        until(&terminal, |text| text.ends_with("> 'kept'\n"));
        terminal.show(Size {
            columns: 95,
            ..SIZE
        });
        std::thread::sleep(Duration::from_millis(500));
        terminal.send(b"\r");
        let text = until(&terminal, |text| text.contains("\nkept\n(venv) PS "));
        assert!(text.contains("$old = "), "{text}");
        assert_eq!(text.matches("'kept'").count(), 1, "{text}");
        // A prompt that knows nothing of SIECode still ends the command.
        terminal.send(b"function prompt { 'mine> ' }\r");
        until(&terminal, |text| text.ends_with("\nmine>\n"));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(terminal.command(), None);
    }

    #[test]
    fn the_shell_tells_where_the_typed_text_starts() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("one.txt"), "").unwrap();
        let mut terminal = open(root.path());
        // The typed text without the prompt, which stands before it on lines of its own.
        let typed = |terminal: &Terminal, wanted: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let state = terminal.state();
                let line = |line: usize| {
                    let cells = state.screen.line(line).0;
                    cells.iter().map(|cell| cell.character).collect::<String>()
                };
                let (prompt, text) = state.screen.typed().map_or_else(Default::default, |typed| {
                    let text: String = typed.rows.map(line).collect();
                    (line(typed.prompt), text.chars().skip(typed.start).collect())
                });
                drop(state);
                let text: String = text;
                if text.trim_end() == wanted && prompt.starts_with("PS ") {
                    return;
                }
                let now = (prompt, text);
                assert!(Instant::now() < deadline, "{now:?} is not {wanted:?}");
                std::thread::sleep(Duration::from_millis(30));
            }
        };
        typed(&terminal, "");
        // Completed by the shell, and long enough for several rows.
        terminal.send(b"Get-Conte\t");
        typed(&terminal, "Get-Content");
        let long = "x".repeat(150);
        // With output above it, and the cursor in the middle of what is typed.
        terminal.send(b"\x031..30\r");
        until(&terminal, |text| text.contains("\n30\nPS "));
        terminal.send(format!("Get-Content {long}\x1b[D\x1b[D").as_bytes());
        typed(&terminal, &format!("Get-Content {long}"));
        for columns in [40, 95] {
            terminal.show(Size { columns, ..SIZE });
            std::thread::sleep(Duration::from_millis(500));
            typed(&terminal, &format!("Get-Content {long}"));
            terminal.send(b"y\x7f");
            typed(&terminal, &format!("Get-Content {long}"));
        }
        // The next line of a command that is not finished, and then no command at all.
        terminal.send(b"\x03");
        typed(&terminal, "");
        terminal.send(b"if (1) {\r");
        typed(&terminal, ">>");
        terminal.send(b"\x03");
        typed(&terminal, "");
        // The screen is cleared at the prompt, and what was typed stays.
        terminal.send(b"one");
        typed(&terminal, "one");
        terminal.send(b"\x0c");
        until(&terminal, |text| text.lines().count() == 1);
        typed(&terminal, "one");
        let state = terminal.state();
        let screen = &state.screen;
        let places = screen
            .typed()
            .map(|typed| (typed.prompt, screen.lines_without(&typed)));
        let wanted = (screen.top(), screen.lines());
        drop(state);
        assert_eq!(places, Some(wanted));
        terminal.send(b"\x03");
        typed(&terminal, "");
        // Something may be added to the prompt after it has told its end.
        terminal.send(b"$old = $function:prompt; function prompt { (& $old) + 'more> ' }\r");
        until(&terminal, |text| text.trim_end().ends_with("more>"));
        terminal.send(b"Read-Host\r");
        until(&terminal, |text| text.trim_end().ends_with("Read-Host"));
        assert!(terminal.command().is_some());
        assert!(terminal.state().screen.typed().is_none());
        terminal.send(b"\r'kept'");
        typed(&terminal, "'kept'");
    }

    #[test]
    fn stopping_ends_what_runs_and_keeps_the_folder_and_the_text() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        let mut terminal = open(root.path());
        terminal.send(b"cd sub\r");
        until(&terminal, |text| text.trim_end().ends_with("sub>"));
        // Ctrl+C ends a program and leaves the shell.
        terminal.send(b"ping -n 60 127.0.0.1\r");
        until(&terminal, |text| text.contains("Reply"));
        terminal.send(b"\x03");
        until(&terminal, |text| {
            text.contains("statistics") && text.trim_end().ends_with("sub>")
        });
        terminal.send(b"ping -n 60 127.0.0.1\r");
        until(&terminal, |text| text.matches("Reply").count() > 1);
        assert!(terminal.command().is_some());
        terminal.stop();
        assert_eq!(terminal.command(), None);
        until(&terminal, |text| text.trim_end().ends_with("sub>"));
        // The shell can also be ended by itself, and Enter starts it again.
        terminal.send(b"exit\r");
        until(&terminal, |text| text.contains("The shell ended."));
        terminal.send(b"x");
        terminal.send(b"\r");
        until(&terminal, |text| text.trim_end().ends_with("sub>"));
        drop(terminal);
        let text = std::fs::read_to_string(log_file(root.path(), FIRST)).unwrap();
        let places = ["Reply", "statistics", "Stopped.", "exit\nThe shell ended."]
            .map(|part| text.find(part).unwrap_or_else(|| panic!("{part}: {text}")));
        assert!(places.is_sorted(), "{text}");
        assert!(text.trim_end().ends_with("sub>"), "{text}");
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
