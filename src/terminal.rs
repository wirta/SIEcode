// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The user's terminals. Each runs the user's shell in the project, in a console of its own
//! (`pty`), so everything that works in a terminal works here. `screen` holds what it shows.
//! The shell's prompt tells SIECode, unseen, where each command starts and ends, its exit code
//! and the folder. What a terminal shows is also kept as text in the project (`log`), so
//! agents can read it. With the user's permission they also work in a terminal (`agents`).
//! SIECode's own model server runs in a terminal too, which only shows it.
pub mod agents;
mod line;
pub mod link;
mod log;
mod parser;
pub mod screen;

pub use line::{Cell, Color, Style};

use crate::platform::pty::{DRAW_PROMPT, Pty, Size, shell};
use log::Log;
use screen::Screen;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often a changing screen is saved for the agents.
const SAVE_EVERY: Duration = Duration::from_millis(500);
/// The console's columns when it is looked at in a narrower place. The view wraps the lines, so
/// what a program laid out for this width follows the view's, and agents read whole lines.
const COLUMNS: u16 = 120;
/// What an agent gets to read of one terminal at a time.
const READ: usize = 12_000;
/// Where the terminals are kept in the project.
const FOLDER: &str = ".siecode/terminals";
/// The names of all of them, and of those that an agent opened.
const NAMES: &str = "terminals.json";
const BY_AGENTS: &str = "opened-by-agents.json";
/// The terminal every project has.
pub const FIRST: &str = "TERMINAL";
/// The one that shows the model server. It belongs to the window, not to a project.
pub const SERVER: &str = "MODEL SERVER";

pub struct Terminal {
    pub name: String,
    /// An agent opened it, so an agent may remove it without asking.
    pub by_agent: bool,
    project: PathBuf,
    /// The one program that the terminal shows, in place of a shell. It takes no keys, and the
    /// agents do not get to read it.
    program: Option<OsString>,
    /// The console the shell runs in. The shell starts when the terminal is first shown.
    pty: Option<Pty>,
    shared: Arc<Shared>,
    /// Wakes the thread that saves the log. None while there is nothing to save.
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
    /// When the shell last wrote something.
    heard: Instant,
    /// The command that an agent started last, and the one it pressed Ctrl+C for, by number.
    agents: Option<usize>,
    interrupted: Option<usize>,
}

impl Terminal {
    /// `wake` is called when the terminal has something new to draw.
    pub fn new(project: &Path, name: &str, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let size = Size {
            columns: COLUMNS,
            rows: 24,
        };
        Self {
            name: name.to_owned(),
            by_agent: false,
            project: project.to_owned(),
            program: None,
            pty: None,
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    screen: Screen::new(size),
                    size,
                    start: 0,
                    alive: false,
                    heard: Instant::now(),
                    agents: None,
                    interrupted: None,
                }),
                log: Mutex::new(Log::new(log_file(project, name))),
                watched: AtomicBool::new(false),
                wake: Box::new(wake),
            }),
            changed: None,
            moved: false,
        }
    }

    /// A terminal that shows one program, which starts at once from its command line.
    pub fn of_program(
        name: &str,
        command: OsString,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let mut terminal = Self::new(&std::env::current_dir()?, name, wake);
        terminal.program = Some(command);
        terminal.run()?;
        Ok(terminal)
    }

    /// Whether the terminal only shows its program, which takes no keys.
    pub fn only_shows(&self) -> bool {
        self.program.is_some()
    }

    /// Whether its shell or program runs.
    pub fn alive(&self) -> bool {
        self.state().alive
    }

    /// The exit code of the program that has ended. It is told once.
    pub fn take_end(&mut self) -> Option<i32> {
        self.state().screen.code.take()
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

    /// Show the terminal in a view of a size. The first time starts the shell.
    pub fn show(&mut self, view: Size) {
        let mut state = self.shared.state();
        let least = if state.screen.is_drawn() { 0 } else { COLUMNS };
        let size = Size {
            columns: view.columns.max(least),
            ..view
        };
        let changed = state.size != size;
        if changed {
            self.moved |= state.size.columns != size.columns;
            state.size = size;
            state.screen.resize(size);
        }
        let (new, alive) = (state.start == 0, state.alive);
        drop(state);
        if new {
            self.start();
        } else if changed
            && alive
            // Without its program Windows' console would draw over what SIECode told of the end.
            && let Some(pty) = &self.pty
        {
            let _ = pty.resize(size);
        }
    }

    /// Give the program what the user typed, as a terminal sends it. After the shell has ended,
    /// Enter starts it again.
    pub fn send(&mut self, typed: &[u8]) {
        if self.only_shows() {
            return;
        }
        let state = self.shared.state();
        let (alive, at_prompt) = (state.alive, state.screen.command.is_none());
        drop(state);
        if alive {
            if at_prompt {
                self.mend_prompt();
            }
            self.tell(typed);
        } else if typed.contains(&b'\r') {
            self.start();
        }
    }

    /// Have the shell draw its prompt again before something is typed, if the width changed.
    fn mend_prompt(&mut self) {
        if std::mem::take(&mut self.moved) {
            self.tell(DRAW_PROMPT);
        }
    }

    /// The terminal as an agent finds it.
    fn found(&self) -> agents::Found {
        let state = self.state();
        let number = Some(state.screen.commands);
        let running = |command: &String| {
            let own = state.agents == number;
            (command.clone(), own, state.interrupted == number)
        };
        let typed = state.screen.typed();
        agents::Found {
            name: self.name.clone(),
            new: false,
            running: state.screen.command.as_ref().map(running),
            typing: typed.is_some_and(|typed| !state.screen.typed_text(&typed).is_empty()),
            by_agent: self.by_agent,
            only: false,
        }
    }

    /// Where the terminal stands, by its name, as an agent that reads it is told.
    pub fn standing(&self) -> (String, String) {
        let state = self.state();
        let screen = &state.screen;
        let standing = match (&screen.command, screen.code) {
            (Some(command), _) => {
                let who = match state.agents == Some(screen.commands) {
                    true => "an agent",
                    false => "the user",
                };
                let command = crate::short_text(command, 200);
                let time = crate::span(screen.began.elapsed());
                format!("running `{command}` for {time}, started by {who}")
            }
            _ if state.start == 0 => "idle, its shell not started yet".to_owned(),
            _ if !state.alive => "idle, its shell ended".to_owned(),
            (None, Some(code)) => format!("idle, last exit code {code}"),
            (None, None) => "idle".to_owned(),
        };
        (self.name.clone(), standing)
    }

    /// Let an agent's thread work in the terminal, whose shell starts if it does not run.
    pub fn lend(&mut self) -> Result<agents::Access, String> {
        if !self.state().alive {
            self.start();
        } else if self.command().is_none() {
            self.mend_prompt();
        }
        let input = self.pty.as_ref().map(Pty::input);
        Ok(agents::Access {
            name: self.name.clone(),
            shared: Arc::clone(&self.shared),
            input: input.ok_or("The shell did not start.")?,
            start: self.state().start,
        })
    }

    /// Give the terminal another name. What it showed stays with it.
    pub fn rename(&mut self, name: &str) -> Result<(), String> {
        let mut log = self.shared.log.lock().expect("terminal log lock");
        log.rename(log_file(&self.project, name))
            .map_err(|error| format!("{} keeps its name: {error}", self.name))?;
        drop(log);
        self.name = name.to_owned();
        Ok(())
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
        if let Err(error) = self.run() {
            self.state().over(&format!(
                "The shell did not start: {error}. Press Enter to try again."
            ));
        }
    }

    /// Start the shell or the program.
    fn run(&mut self) -> std::io::Result<()> {
        self.end();
        let folder = Some(self.folder()).filter(|folder| folder.is_dir());
        let folder = folder.unwrap_or_else(|| self.project.clone());
        let mut state = self.shared.state();
        state.screen.restart();
        state.screen.command = self
            .program
            .as_ref()
            .map(|line| line.to_string_lossy().into());
        state.alive = true;
        let (start, size) = (state.start, state.size);
        drop(state);
        self.moved = false;

        if self.changed.is_none() && self.program.is_none() {
            let (changed, changes) = mpsc::sync_channel(1);
            let shared = Arc::clone(&self.shared);
            std::thread::spawn(move || {
                while changes.recv().is_ok() {
                    std::thread::sleep(SAVE_EVERY);
                    shared.save();
                }
            });
            self.changed = Some(changed);
        }
        let save = {
            let changed = self.changed.clone();
            // A full channel means that the change is going to be saved anyway.
            move || changed.iter().for_each(|changed| _ = changed.try_send(()))
        };
        let hear = {
            let (shared, save) = (Arc::clone(&self.shared), save.clone());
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
                state.heard = Instant::now();
                drop(state);
                save();
                if told || shared.watched.load(Ordering::Relaxed) {
                    (shared.wake)();
                }
                answer
            }
        };
        let ended = {
            let (shared, is_shell) = (Arc::clone(&self.shared), self.program.is_none());
            move |code| {
                let mut state = shared.state();
                if state.start != start {
                    return;
                }
                if is_shell {
                    state.over("The shell ended. Press Enter to start it again.");
                } else {
                    state.over(&format!("Ended with exit code {code}."));
                    state.screen.code = Some(code);
                }
                drop(state);
                save();
                (shared.wake)();
            }
        };
        let command = self.program.clone().map_or_else(shell, Ok)?;
        self.pty = Some(Pty::start(&command, &folder, size, hear, ended)?);
        Ok(())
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

fn file_name(name: &str) -> String {
    let plain = |c: char| if c.is_alphanumeric() { c } else { '-' };
    name.to_lowercase().chars().map(plain).collect()
}

fn log_file(project: &Path, name: &str) -> PathBuf {
    project
        .join(FOLDER)
        .join(format!("{}.log", file_name(name)))
}

/// The terminals of a project, by name and in the user's order.
pub fn names(project: &Path) -> Vec<String> {
    match kept_names(project, NAMES) {
        names if names.is_empty() => vec![FIRST.to_owned()],
        names => names,
    }
}

/// Those of the terminals that an agent opened.
pub fn opened_by_agents(project: &Path) -> Vec<String> {
    kept_names(project, BY_AGENTS)
}

fn kept_names(project: &Path, file: &str) -> Vec<String> {
    let kept = std::fs::read_to_string(project.join(FOLDER).join(file)).ok();
    kept.and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Which of the terminals an agent means. Without a name it is the first.
fn place(names: &[String], name: &str) -> Option<usize> {
    match name.trim() {
        "" => (!names.is_empty()).then_some(0),
        name => names.iter().position(|known| alike(known, name)),
    }
}

/// Whether two names mean the same terminal and log.
fn alike(one: &str, other: &str) -> bool {
    file_name(one) == file_name(other)
}

/// The name for a terminal beside the others as it is kept, in the capitals of the panel's other
/// headings. An agent finds a terminal and its log by the name, so no two may be alike.
pub fn checked_name(name: &str, others: &[String]) -> Result<String, String> {
    const LONGEST: usize = 24;
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name.to_uppercase();
    if !name.chars().any(char::is_alphanumeric) || name.chars().any(char::is_control) {
        return Err("A terminal's name needs a letter or a number.".into());
    }
    if name.chars().count() > LONGEST {
        return Err(format!(
            "A terminal's name has at most {LONGEST} characters."
        ));
    }
    let own = [SERVER.to_owned()];
    match others.iter().chain(&own).find(|other| alike(other, &name)) {
        Some(other) => Err(format!("The name is too much like {other}.")),
        None => Ok(name),
    }
}

/// Keep the project's terminals.
pub fn save_names(project: &Path, names: &[String]) -> Result<(), String> {
    keep_names(project, NAMES, names)
}

/// Keep which of them an agent opened.
pub fn save_opened_by_agents(project: &Path, names: &[String]) -> Result<(), String> {
    if names == opened_by_agents(project) {
        return Ok(());
    }
    keep_names(project, BY_AGENTS, names)
}

fn keep_names(project: &Path, file: &str, names: &[String]) -> Result<(), String> {
    let path = project.join(FOLDER).join(file);
    let text = serde_json::to_vec_pretty(names).map_err(|error| error.to_string())?;
    crate::safe_save::save(&path, &text).map_err(|error| error.to_string())
}

/// The name for another terminal: the first number not in use.
pub fn next_name(names: &[String]) -> String {
    std::iter::once(FIRST.to_owned())
        .chain((2..).map(|number| format!("{FIRST} {number}")))
        .find(|name| checked_name(name, names).is_ok())
        .expect("a free number")
}

/// The end of a long text, from the start of a line, and whether that is all of it.
fn latest(text: &str) -> (&str, bool) {
    match text.ceil_char_boundary(text.len().saturating_sub(READ)) {
        0 => (text, true),
        start => {
            let line = text[start..].find('\n').map_or(start, |at| start + at + 1);
            (&text[line..], false)
        }
    }
}

/// What the user's terminals show, for an agent: each terminal's latest output, or the one
/// named. Commands stand after the shell's prompt, and a failed one ends with its exit code.
/// `standings` tells where each stands, from the window that has them.
pub fn read(project: &Path, name: &str, standings: &[(String, String)]) -> Result<String, String> {
    let names = names(project);
    let wanted = if name.trim().is_empty() {
        0..names.len()
    } else {
        let place = place(&names, name).ok_or_else(|| {
            let names = names.join(", ");
            format!("No terminal is named {name}. The terminals are {names}.")
        })?;
        place..place + 1
    };
    let mut answer = String::new();
    for name in &names[wanted] {
        let text = std::fs::read(log_file(project, name)).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let text = text.trim_end();
        let (shown, whole) = latest(text);
        let which = if whole { "" } else { " (its latest output)" };
        let _ = match shown {
            "" => writeln!(answer, "{name}: nothing run yet."),
            shown => writeln!(answer, "{name}{which}:\n{shown}"),
        };
        // Last, since agents often keep only the end of what a terminal shows.
        if let Some((_, standing)) = standings.iter().find(|(known, _)| known == name) {
            let _ = writeln!(answer, "{name}: {standing}");
        }
        answer.push('\n');
    }
    Ok(answer.trim_end().to_owned())
}

#[cfg(all(test, unix))]
mod bash_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    const SIZE: Size = Size {
        columns: 130,
        rows: 12,
    };

    #[cfg(windows)]
    fn open(project: &Path) -> Terminal {
        let mut terminal = Terminal::new(project, FIRST, || {});
        terminal.show(SIZE);
        until(&terminal, |text| text.trim_end().ends_with('>'));
        terminal
    }

    #[cfg(windows)]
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

    #[cfg(windows)]
    #[test]
    fn a_terminal_runs_the_users_shell_and_agents_can_read_it() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        let mut terminal = open(root.path());
        assert_eq!(terminal.command(), None);
        terminal.send(b"cd sub\r");
        until(&terminal, |text| text.trim_end().ends_with("sub>"));
        assert!(terminal.folder().ends_with("sub"));
        // Not every console takes a typed euro.
        terminal.send("Write-Output ('aä' + [char]0x20AC); cmd /c exit 3\r".as_bytes());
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
        let read = read(root.path(), "terminal", &[]).unwrap();
        assert!(read.starts_with("TERMINAL:\nPS "), "{read}");
        assert!(read.contains("Exit code 3."), "{read}");
        assert!(read.contains("\nhello world\n"), "{read}");
        assert!(!read.contains('\u{1b}'), "{read}");
        assert!(super::read(root.path(), "other", &[]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_new_width_keeps_the_prompt_and_an_old_failure_is_not_told_again() {
        let folder = tempfile::tempdir().unwrap();
        // The prompt takes two rows in most of the widths.
        let root = folder
            .path()
            .join("a folder ".repeat(9) + "with a name of many letters");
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
        for columns in [121, 200, 150, 120, 175] {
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

    #[cfg(windows)]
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
            columns: 125,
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

    #[cfg(windows)]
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
        for columns in [120, 175] {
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
            .map(|typed| (typed.prompt, screen.shown(Some(&typed))));
        let wanted = (screen.top(), (screen.top(), usize::from(SIZE.rows)));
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

    #[cfg(windows)]
    #[test]
    fn a_narrow_view_gets_whole_lines_and_a_program_that_draws_gets_its_size() {
        let root = tempfile::tempdir().unwrap();
        let name = "a file with a name of quite many letters.txt";
        std::fs::write(root.path().join(name), "").unwrap();
        let mut terminal = open(root.path());
        let narrow = Size {
            columns: 44,
            ..SIZE
        };
        terminal.show(narrow);
        // PowerShell leaves out what its table has no room for.
        terminal.send(b"ls\r");
        until(&terminal, |text| text.contains(&format!(" {name}\n")));
        let ask = "[Console]::Write([char]27 + '[?2004h'); [Console]::ReadKey(1); \
                   'wide ' + [Console]::WindowWidth; [Console]::Write([char]27 + '[?2004l')\r";
        terminal.send(ask.as_bytes());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !terminal.state().screen.is_drawn() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(30));
        }
        terminal.show(narrow);
        std::thread::sleep(Duration::from_millis(300));
        terminal.send(b"q");
        until(&terminal, |text| text.contains("\nwide 44\n"));
        until(&terminal, |text| text.trim_end().ends_with('>'));
        terminal.show(narrow);
        assert_eq!(terminal.state().size.columns, COLUMNS);
    }

    #[cfg(windows)]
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

    #[cfg(windows)]
    #[test]
    fn a_terminal_can_show_one_program_that_takes_no_keys() {
        let told = Arc::new(AtomicBool::new(false));
        let wake = {
            let told = Arc::clone(&told);
            move || told.store(true, Ordering::Relaxed)
        };
        let line = "cmd.exe /c \"echo one& ping -n 3 127.0.0.1 >nul& echo two& exit 3\"";
        let mut terminal = Terminal::of_program(SERVER, line.into(), wake).unwrap();
        assert!(terminal.only_shows() && terminal.alive());
        assert_eq!(terminal.command().as_deref(), Some(line));
        until(&terminal, |text| text.contains("one"));
        assert_eq!(terminal.take_end(), None);
        terminal.show(SIZE);
        terminal.send(b"typed\x03");
        until(&terminal, |text| text.contains("Ended"));
        assert!(!terminal.alive() && told.load(Ordering::Relaxed));
        assert_eq!(terminal.command(), None);
        // Enter would start a shell again, and Windows' console would draw over the last line.
        terminal.send(b"\r");
        terminal.show(Size { rows: 20, ..SIZE });
        std::thread::sleep(Duration::from_millis(500));
        assert!(!terminal.alive());
        let output = terminal.state().screen.output();
        assert_eq!(output, "one\ntwo\nEnded with exit code 3.\n");
        assert_eq!((terminal.take_end(), terminal.take_end()), (Some(3), None));
        // It is not one of the project's, which are kept for the agents.
        let project = std::env::current_dir().unwrap();
        drop(terminal);
        assert!(!log_file(&project, SERVER).exists());
        assert!(Terminal::of_program(SERVER, "no-such-program.exe".into(), || {}).is_err());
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
        // In any order and with any names, also without the first one's.
        let kept = ["WEB SERVER".to_owned(), "TERMINAL 2".to_owned()];
        save_names(root.path(), &kept).unwrap();
        assert_eq!(names(root.path()), kept);
        assert_eq!(next_name(&kept), FIRST);
        assert_eq!(place(&kept, ""), Some(0));
        assert_eq!(place(&kept, " web-server"), Some(0));
        assert_eq!(place(&kept, "terminal 2"), Some(1));
        assert_eq!(place(&kept, "other"), None);
        // An agent has to be able to tell them apart.
        assert_eq!(checked_name("  my  api ", &kept).unwrap(), "MY API");
        for name in ["", " - ", "web_server", "Model-server", &"x".repeat(25)] {
            assert!(checked_name(name, &kept).is_err(), "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_renamed_terminal_keeps_what_it_showed() {
        let root = tempfile::tempdir().unwrap();
        let mut terminal = open(root.path());
        terminal.send(b"'before'\r");
        until(&terminal, |text| text.contains("\nbefore\n"));
        std::thread::sleep(SAVE_EVERY * 2);
        // The log of a terminal that was removed earlier makes way.
        std::fs::write(log_file(root.path(), "API"), "old").unwrap();
        terminal.rename("API").unwrap();
        assert_eq!(terminal.name, "API");
        terminal.send(b"'after'\r");
        until(&terminal, |text| text.contains("\nafter\nPS "));
        drop(terminal);
        assert!(!log_file(root.path(), FIRST).exists());
        save_names(root.path(), &["API".to_owned()]).unwrap();
        let read = read(root.path(), "", &[]).unwrap();
        assert!(read.starts_with("API:\nPS "), "{read}");
        assert_eq!(read.matches("\nbefore\n").count(), 1, "{read}");
        assert_eq!(read.matches("\nafter\n").count(), 1, "{read}");
    }
}
