// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Programs that SIECode starts. Each gets a session of its own (`apart`), which holds it and all
//! that it starts, and ends as a whole. A guard, SIECode started once more, ends them when
//! SIECode itself was ended and could not. A program that leaves its session, as one that makes
//! itself a daemon does, goes on.
use std::collections::BTreeSet;
use std::io::{self, BufRead, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;

/// Keep the program from opening a window for its output. Only Windows does that.
pub fn hidden(command: &mut Command) -> &mut Command {
    command
}

/// Have the program start in a session of its own, so that a [`Job`] can hold it.
pub fn apart(command: &mut Command) -> &mut Command {
    // SAFETY: setsid is one of the few functions that may be called between fork and exec.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        })
    }
}

/// Start a program that has nothing to do with SIECode any more and goes on without it.
pub fn set_free(command: &mut Command) -> io::Result<()> {
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // It stays listed after its end until somebody has asked how it ended.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A command line for the system's shell.
pub fn shell(command: &str) -> Command {
    let mut process = Command::new("/bin/sh");
    process.args(["-c", command]);
    process
}

/// A script of several lines, passed as one argument so that no file is needed.
pub fn script(text: &str) -> Command {
    // The shell takes a carriage return for a part of the word before it.
    shell(&text.replace("\r\n", "\n"))
}

/// A word of a command line, written so that the shell reads it back as it is.
pub fn quoted(word: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_./:=,+@%".contains(&byte);
    if !word.is_empty() && word.bytes().all(plain) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// End what a program that still runs has started. The end of its [`Job`] does that too.
pub fn end_descendants(child: &Child) {
    end_session(child.id() as i32);
}

/// Holds a program that was started [`apart`] and all that it starts. They end with this.
pub struct Job {
    session: i32,
}

impl Job {
    /// The job of a program that was just started. One that gets no job is ended.
    pub fn of(child: &mut Child) -> Result<Self, String> {
        let session = child.id() as i32;
        let job = Self { session };
        let told = GUARD.lock().expect("guard lock").hold(session);
        if let Err(error) = told {
            drop(job);
            let _ = child.wait();
            return Err(format!("Could not scope the process: {error}"));
        }
        Ok(job)
    }

    /// End what still runs.
    pub fn end(self) {}

    /// Let the program end by itself first, as when its terminal is closed.
    pub fn hang_up(&self) {
        // SAFETY: the call takes numbers only.
        unsafe { libc::kill(self.session, libc::SIGHUP) };
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        end_session(self.session);
        GUARD.lock().expect("guard lock").release(self.session);
    }
}

/// A process: its number, its parent's and its session's.
struct Process {
    number: i32,
    parent: i32,
    session: i32,
    /// It is only listed until its parent has asked how it ended.
    ended: bool,
}

impl Process {
    fn find(number: i32) -> Option<Self> {
        let about = std::fs::read(format!("/proc/{number}/stat")).ok()?;
        let about = String::from_utf8_lossy(&about);
        // The program's name stands in brackets and may hold anything, brackets too.
        let mut fields = about.rsplit_once(')')?.1.split_whitespace();
        Some(Self {
            number,
            ended: matches!(fields.next()?, "Z" | "X"),
            parent: fields.next()?.parse().ok()?,
            session: fields.nth(1)?.parse().ok()?,
        })
    }
}

fn processes() -> Vec<Process> {
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    entries
        .filter_map(|entry| Process::find(entry.file_name().to_str()?.parse().ok()?))
        .collect()
}

/// End all that runs in a session, and what a process of it started outside.
fn end_session(session: i32) {
    // One may start another while the list is read, so look again until none is left.
    for _ in 0..20 {
        let all = processes();
        let mut ends: BTreeSet<i32> = all
            .iter()
            .filter(|it| it.session == session)
            .map(|it| it.number)
            .collect();
        loop {
            let known = ends.len();
            let started = all.iter().filter(|it| ends.contains(&it.parent));
            let started: Vec<i32> = started.map(|it| it.number).collect();
            ends.extend(started);
            if ends.len() == known {
                break;
            }
        }
        let mut any = false;
        for number in ends {
            // SAFETY: the calls take numbers only.
            any |= unsafe { libc::kill(number, libc::SIGKILL) } == 0 && !has_ended(number);
        }
        if !any {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn has_ended(number: i32) -> bool {
    Process::find(number).is_none_or(|process| process.ended)
}

static GUARD: Mutex<Guard> = Mutex::new(Guard {
    held: BTreeSet::new(),
    told: None,
});

/// SIECode's side of the guard. The guard hears of each session, and that SIECode is gone when
/// the connection closes, which the system does however SIECode ended.
struct Guard {
    held: BTreeSet<i32>,
    told: Option<ChildStdin>,
}

impl Guard {
    fn hold(&mut self, session: i32) -> io::Result<()> {
        self.held.insert(session);
        if let Some(guard) = &mut self.told
            && writeln!(guard, "{session}").is_ok()
        {
            return Ok(());
        }
        // The first time, or somebody ended the guard.
        let mut child = apart(&mut guard_command())
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut guard = child.stdin.take().expect("piped guard input");
        for session in &self.held {
            writeln!(guard, "{session}")?;
        }
        self.told = Some(guard);
        Ok(())
    }

    fn release(&mut self, session: i32) {
        self.held.remove(&session);
        if let Some(guard) = &mut self.told {
            let _ = writeln!(guard, "-{session}");
        }
    }
}

/// The command that only SIECode itself gives.
const GUARD_COMMAND: &str = "guard";

#[cfg(not(test))]
fn guard_command() -> Command {
    // The program's file may have been replaced since it started, and this still finds it.
    let own = std::path::Path::new("/proc/self/exe");
    let mut command = match own.exists() {
        true => Command::new(own),
        false => Command::new(std::env::current_exe().unwrap_or_default()),
    };
    command.arg(GUARD_COMMAND);
    command
}

/// The tests are another program, in which one of them stands in for the command.
#[cfg(test)]
fn guard_command() -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    let test = "platform::unix::process::tests::the_guard_itself";
    command
        .args(["--exact", test])
        .env("SIECODE_TEST_GUARD", "1");
    command
}

/// Do a command that SIECode only gives itself. False when it is not one.
pub fn own_command(name: &str) -> bool {
    if name == GUARD_COMMAND {
        guard(io::stdin().lock());
    }
    name == GUARD_COMMAND
}

/// Remember the sessions that SIECode tells of, and end those that are left when it is gone.
fn guard(told: impl BufRead) {
    let mut held = BTreeSet::new();
    for line in told.lines().map_while(Result::ok) {
        match line.parse::<i32>() {
            Ok(session @ 2..) => _ = held.insert(session),
            Ok(session) => _ = held.remove(&-session),
            Err(_) => {}
        }
    }
    held.into_iter().for_each(end_session);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{Duration, Instant};

    #[test]
    fn the_guard_itself() {
        if std::env::var_os("SIECODE_TEST_GUARD").is_some() {
            guard(io::stdin().lock());
        }
    }

    /// Start a shell that starts more, and return it with the numbers of what it started.
    fn family() -> (Child, Vec<i32>) {
        // One in the background, one in a group of its own, and one below another shell.
        let text = "set -m; sleep 60 & echo $!; sh -c 'sleep 60 & echo $!; wait' & wait";
        let mut child = apart(&mut script(text))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = io::BufReader::new(child.stdout.take().unwrap());
        let mut started = || {
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            line.trim().parse().unwrap()
        };
        let started = vec![started(), started()];
        assert!(started.iter().all(|number| !has_ended(*number)));
        (child, started)
    }

    fn until_ended(numbers: &[i32]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !numbers.iter().all(|number| has_ended(*number)) {
            assert!(Instant::now() < deadline, "{numbers:?} still run");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_job_ends_all_that_its_program_started() {
        let (mut child, started) = family();
        let job = Job::of(&mut child).unwrap();
        job.end();
        until_ended(&started);
        assert!(!child.wait().unwrap().success());
        // Also what goes on after the program itself has ended.
        let mut child = apart(&mut script("sleep 60 & echo $!"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let job = Job::of(&mut child).unwrap();
        child.wait().unwrap();
        let mut line = [0; 16];
        let count = child.stdout.take().unwrap().read(&mut line).unwrap();
        let left = String::from_utf8_lossy(&line[..count]);
        let left = left.trim().parse().unwrap();
        assert!(!has_ended(left));
        drop(job);
        until_ended(&[left]);
    }

    #[test]
    fn the_guard_ends_what_is_left_when_siecode_is_gone() {
        let (mut left, still) = family();
        let (mut released, going) = family();
        let mut guard = apart(&mut guard_command())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut told = guard.stdin.take().unwrap();
        let text = format!("{}\n{}\n-{1}\n", left.id(), released.id());
        told.write_all(text.as_bytes()).unwrap();
        // The connection closes when a program ends in any way.
        drop(told);
        assert!(guard.wait().unwrap().success());
        until_ended(&still);
        left.wait().unwrap();
        assert!(going.iter().all(|number| !has_ended(*number)));
        end_session(released.id() as i32);
        released.wait().unwrap();
    }

    #[test]
    fn a_quoted_word_is_read_back_as_it_was() {
        let words = [
            "plain",
            "",
            "two words",
            "it's",
            "$HOME `x` \\",
            "a\"b",
            "ä\t€",
            "*",
        ];
        let line = words.map(quoted).join(" ");
        let output = shell(&format!("printf '%s\\n' {line}")).output().unwrap();
        let read = String::from_utf8(output.stdout).unwrap();
        assert_eq!(read, words.join("\n") + "\n");
    }
}
