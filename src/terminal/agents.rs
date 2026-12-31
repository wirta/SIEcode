// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What agents do in the user's terminals. The window owns the terminals, so it asks the user
//! about each request, by the same rules as for other commands. Then the agent's thread types
//! at the prompt, where the user sees it, and waits for the output.
use super::{Shared, State, Terminal, checked_name, latest, link, place};
use crate::permissions::{self, Kind};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

/// The tool, as every agent is told of it.
pub const DESCRIPTION: &str = concat!(
    "The user's terminals in SIECode's window: ",
    crate::platform::terminal_shell!(),
    " in the project folder, where the user sees everything. Use them for servers, watchers and other programs \
that keep running, instead of hidden background commands, and for what the user should see. run \
types one command line and returns its output once it ends, or what it shows after wait seconds \
while it keeps running. read shows the state and latest output of one terminal, or of all: whether it \
is idle, or what runs there and for how long. type sends text to the running program. stop presses \
Ctrl+C, and called again ends the shell with everything it started. remove takes away an idle \
terminal: do it with those you opened once nobody needs them."
);
pub const OPERATIONS: &[&str] = &["run", "read", "type", "stop", "remove"];
pub const NAME: &str = "A terminal's name; the first by default, but remove needs one. run opens a \
new terminal for a new name.";
pub const COMMAND: &str = concat!(
    "For run one line of ",
    crate::platform::terminal_shell!(),
    ". For type the text; a line break is Enter."
);
pub const WAIT: &str = "Seconds to wait for run to end, 1-600; 10 by default.";

/// How many terminals a project may have before agents open no more.
const MOST: usize = 8;
const LONGEST_COMMAND: usize = 4_000;
/// How long a shell may take to start, to show what is typed, and to take a command.
const STARTS: Duration = Duration::from_secs(30);
const SHOWS: Duration = Duration::from_secs(5);
/// How long a program may take to end after Ctrl+C.
const ENDS: Duration = Duration::from_secs(5);
/// An answer to what was typed is whole when nothing follows it for this long.
const QUIET: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operation {
    Run,
    Read,
    Type,
    Stop,
    Remove,
}

/// Something an agent wants done in a terminal.
#[derive(Clone, Debug)]
pub struct Request {
    operation: Operation,
    /// Empty for the first terminal.
    terminal: String,
    command: String,
    wait: Duration,
}

/// A terminal as the window finds it.
pub struct Found {
    pub name: String,
    /// There is none by this name yet.
    pub new: bool,
    /// The command that runs, whether an agent started it, and whether one has pressed Ctrl+C.
    pub running: Option<(String, bool, bool)>,
    /// Something is typed at its prompt.
    pub typing: bool,
    /// An agent opened it, not the user.
    pub by_agent: bool,
    /// The project has no other.
    pub only: bool,
}

impl Found {
    /// Whether an agent may have it removed now, or why not.
    pub fn removable(&self) -> Result<(), String> {
        let name = &self.name;
        Err(match &self.running {
            _ if self.new => format!("No terminal is named {name}."),
            Some((command, ..)) => format!("{name} is busy with `{command}`. Stop it first."),
            None if self.typing => format!("The user is typing in {name}."),
            None if self.only => format!("{name} is the project's only terminal, so it stays."),
            None => return Ok(()),
        })
    }
}

/// The window that has the terminals. An empty name means the first.
pub trait Window {
    fn find(&self, name: &str) -> Result<Found, String>;
    /// Open the terminal that was found for the user to see, with a shell that runs. `stop` ends
    /// everything in it first.
    fn lend(&self, name: &str, stop: bool) -> Result<Access, String>;
    /// What the terminals show and where they stand, or the one named.
    fn read(&self, name: &str) -> Result<String, String>;
    /// Take the terminal away, if it is still removable.
    fn remove(&self, name: &str) -> Result<(), String>;
}

/// What became of a request that was allowed.
pub enum Admitted {
    /// It is to be carried out in this terminal.
    To(Access),
    /// The window has done it, and this is what the agent is told.
    Done(String),
}

impl Admitted {
    /// Do what is left to do, and return what the agent is told.
    pub fn carry_out(self, request: &Request, cancelled: &AtomicBool) -> Result<String, String> {
        match self {
            Self::To(access) => access.carry_out(request, cancelled),
            Self::Done(told) => Ok(told),
        }
    }
}

impl Request {
    pub fn new(arguments: &Value) -> Result<Self, String> {
        let text = |key: &str| arguments[key].as_str().unwrap_or_default();
        let operation = match text("operation") {
            "run" => Operation::Run,
            "read" => Operation::Read,
            "type" => Operation::Type,
            "stop" => Operation::Stop,
            "remove" => Operation::Remove,
            other => {
                let all = OPERATIONS.join(", ");
                return Err(format!("Unknown terminal operation: {other}. Use {all}."));
            }
        };
        let command = text("command");
        let command = match operation {
            Operation::Run => command.trim(),
            _ => command,
        };
        if operation == Operation::Run && command.chars().any(char::is_control) {
            return Err("run takes one line. Join commands with ; or write a script file.".into());
        }
        if matches!(operation, Operation::Run | Operation::Type) && command.is_empty() {
            return Err("command is needed.".into());
        }
        let terminal = text("terminal").trim();
        if operation == Operation::Remove && terminal.is_empty() {
            return Err("Name the terminal to remove.".into());
        }
        if command.len() > LONGEST_COMMAND {
            return Err(format!("command is longer than {LONGEST_COMMAND} bytes."));
        }
        Ok(Self {
            operation,
            terminal: terminal.to_owned(),
            command: command.to_owned(),
            wait: Duration::from_secs(arguments["wait"].as_u64().unwrap_or(10).clamp(1, 600)),
        })
    }

    /// Get the terminal from the window, once the user or a rule has allowed the request. What
    /// needs no work in a terminal is done here.
    pub fn admit(
        &self,
        allow: &dyn Fn(permissions::Request<'_>) -> Result<(), String>,
        window: &dyn Window,
    ) -> Result<Admitted, String> {
        if self.operation == Operation::Read {
            return window.read(&self.terminal).map(Admitted::Done);
        }
        let found = window.find(&self.terminal)?;
        if self.operation == Operation::Remove {
            found.removable()?;
            let name = &found.name;
            // What an agent opened, it may remove.
            if !found.by_agent {
                allow(permissions::Request {
                    title: &format!("Remove {name}"),
                    details: "It is idle. Its shell ends and its section goes away.",
                    kind: Kind::Single,
                })?;
            }
            window.remove(name)?;
            return Ok(Admitted::Done(format!("Removed {name}.")));
        }
        let Found {
            name, new, running, ..
        } = found;
        let mut stop = false;
        let (title, details, kind) = match (self.operation, &running) {
            (Operation::Run, Some((command, ..))) => {
                return Err(format!(
                    "{name} is busy with `{command}`. Stop it, or use another terminal; a new name opens one."
                ));
            }
            (Operation::Run, None) => (
                format!("Run in {}{name}", if new { "a new terminal, " } else { "" }),
                self.command.clone(),
                Kind::Command(&self.command),
            ),
            (_, None) => return Err(format!("Nothing runs in {name}.")),
            (Operation::Stop, Some((command, own, interrupted))) => {
                stop = *interrupted;
                // What an agent started, it may stop.
                if *own {
                    return window.lend(&name, stop).map(Admitted::To);
                }
                (
                    format!("Stop what runs in {name}"),
                    command.clone(),
                    Kind::Single,
                )
            }
            (_, Some((command, ..))) => (
                format!("Type in {name}, where `{command}` runs"),
                self.command.escape_debug().to_string(),
                Kind::Single,
            ),
        };
        allow(permissions::Request {
            title: &title,
            details: &details,
            kind,
        })?;
        // What was allowed for one program must not reach another, or the shell.
        if window.find(&name)?.running != running {
            return Err(format!(
                "What runs in {name} changed while the user decided, so nothing was done."
            ));
        }
        window.lend(&name, stop).map(Admitted::To)
    }
}

/// Answer a call of the tool in the agent's tool server. That is another process than the window,
/// to which `way` leads.
pub fn call(project: &Path, arguments: &Value, way: &str) -> Result<String, String> {
    match arguments["operation"].as_str() {
        // Without the window there is still the log, but nobody to tell where a terminal stands.
        Some("read") => link::ask(way, arguments).or_else(|_| {
            super::read(
                project,
                arguments["terminal"].as_str().unwrap_or_default(),
                &[],
            )
        }),
        _ => link::ask(way, arguments),
    }
}

/// The terminal that an agent means among those of a window, or the new one it would open.
pub fn find<'a>(
    terminals: impl Iterator<Item = &'a Terminal>,
    name: &str,
) -> Result<Found, String> {
    let terminals: Vec<_> = terminals.collect();
    let names: Vec<_> = terminals.iter().map(|it| it.name.clone()).collect();
    if let Some(place) = place(&names, name) {
        return Ok(Found {
            only: names.len() == 1,
            ..terminals[place].found()
        });
    }
    if names.len() >= MOST {
        let names = names.join(", ");
        return Err(format!(
            "There are {MOST} terminals already: {names}. Use one of them."
        ));
    }
    Ok(Found {
        name: checked_name(name, &names)?,
        new: true,
        running: None,
        typing: false,
        by_agent: false,
        only: false,
    })
}

/// A terminal in the hands of an agent's thread, while the window goes on drawing it. It ends
/// with the shell that ran when it was given.
pub struct Access {
    pub(super) name: String,
    pub(super) shared: Arc<Shared>,
    pub(super) input: Sender<Vec<u8>>,
    pub(super) start: u64,
}

/// An access while a request is carried out.
struct Work<'a> {
    access: &'a Access,
    /// The agent does not wait any more. What it started goes on.
    cancelled: &'a AtomicBool,
}

impl Access {
    /// Do what was asked and return what the agent is told.
    pub fn carry_out(&self, request: &Request, cancelled: &AtomicBool) -> Result<String, String> {
        let work = Work {
            access: self,
            cancelled,
        };
        match request.operation {
            Operation::Run => work.run(&request.command, request.wait),
            Operation::Type => work.write(&request.command, request.wait),
            Operation::Stop => work.stop(),
            Operation::Read | Operation::Remove => unreachable!("done by Request::admit"),
        }
    }
}

impl Work<'_> {
    fn run(&self, command: &str, wait: Duration) -> Result<String, String> {
        let name = &self.access.name;
        // What stands at the prompt, once there is one.
        let typed = |state: &State| {
            let typed = state.screen.typed()?;
            Some(state.screen.typed_text(&typed))
        };
        if !self.until(STARTS, |state| typed(state).is_some())? {
            return Err(format!("{name} does not show a prompt that SIECode knows."));
        }
        let before = {
            let state = self.state()?;
            if typed(&state).is_some_and(|text| !text.is_empty()) {
                return Err(format!(
                    "The user is typing in {name}. Use another terminal; a new name opens one."
                ));
            }
            state.screen.commands
        };
        self.send(command);
        // The line is only run when it is what was allowed, and nothing the user typed as well.
        if !self.until(SHOWS, |state| typed(state).as_deref() == Some(command))? {
            self.send("\x03");
            return Err(format!(
                "{name} did not show the command as it was typed, so it was not run."
            ));
        }
        self.state()?.agents = Some(before + 1);
        self.send("\r");
        if !self.until(SHOWS, |state| state.screen.commands > before)? {
            self.send("\x03");
            return Err("The shell waits for the rest of the command, so it was not run.".into());
        }
        self.until(wait, |state| state.screen.command.is_none())?;
        self.report(wait)
    }

    fn write(&self, text: &str, wait: Duration) -> Result<String, String> {
        let sent = Instant::now();
        self.send(&text.replace("\r\n", "\r").replace('\n', "\r"));
        self.until(wait, |state| {
            let answered = state.heard > sent && state.heard.elapsed() > QUIET;
            answered || state.screen.command.is_none()
        })?;
        self.report(sent.elapsed())
    }

    fn stop(&self) -> Result<String, String> {
        let ended = |state: &State| state.screen.command.is_none();
        if ended(&*self.state()?) {
            return Ok(format!(
                "Everything in {} was ended, and its shell started again.",
                self.access.name
            ));
        }
        {
            let mut state = self.state()?;
            state.interrupted = Some(state.screen.commands);
        }
        self.send("\x03");
        // A batch file asks whether to end it, and takes another Ctrl+C for an answer.
        let asks = |state: &State| state.screen.output().trim_end().ends_with('?');
        if self.until(ENDS, |state| ended(state) || asks(state))? && !ended(&*self.state()?) {
            self.send("\x03");
            self.until(ENDS, ended)?;
        }
        let ended = ended(&*self.state()?);
        let report = self.report(ENDS)?;
        let more = "\nCall stop again to end the shell with everything it started.";
        Ok(if ended { report } else { report + more })
    }

    /// Where the last command stands, and what it has written.
    fn report(&self, waited: Duration) -> Result<String, String> {
        let state = self.state()?;
        let (screen, name) = (&state.screen, &self.access.name);
        let how = match (&screen.command, screen.code) {
            (Some(command), _) => {
                let seconds = waited.as_secs().max(1);
                format!("`{command}` still runs in {name} after {seconds} s.")
            }
            (None, Some(code)) => format!("Ended in {name} with exit code {code}."),
            (None, None) => format!("Ended in {name}."),
        };
        let output = screen.output();
        drop(state);
        let (output, whole) = latest(output.trim_end());
        Ok(match (output, whole) {
            ("", _) => format!("{how} No output."),
            (output, true) => format!("{how} Output:\n{output}"),
            (output, false) => format!("{how} Its latest output:\n{output}"),
        })
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, String> {
        let state = self.access.shared.state();
        if state.start == self.access.start && state.alive {
            Ok(state)
        } else {
            Err(format!("The shell in {} was ended.", self.access.name))
        }
    }

    fn send(&self, text: &str) {
        // A shell that is gone is noticed by the next look at the state.
        let _ = self.access.input.send(text.as_bytes().to_vec());
    }

    /// Wait until the terminal is as wanted. False when it is not in time.
    fn until(&self, wait: Duration, done: impl Fn(&State) -> bool) -> Result<bool, String> {
        const LOOK: Duration = Duration::from_millis(50);
        let began = Instant::now();
        loop {
            if done(&*self.state()?) {
                return Ok(true);
            }
            if began.elapsed() > wait {
                return Ok(false);
            }
            if self.cancelled.load(Ordering::Acquire) {
                return Err("The wait was cancelled.".into());
            }
            std::thread::sleep(LOOK);
        }
    }
}
