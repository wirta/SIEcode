// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! How an agent's request reaches the window that has the terminals. The agent talks to a tool
//! server of its own (`mcp`), which is another process. The window listens on this computer only,
//! and the server it started for its agent knows the way and the secret. Each request is a
//! connection with one line of JSON each way.
use super::agents::{Admitted, Request};
use serde_json::{Value, json};
use std::hash::{BuildHasher as _, RandomState};
use std::io::{BufRead as _, BufReader, Read as _, Result, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// The window's end, for one agent.
pub struct Link {
    /// What the agent's tool server has to know: the port and the secret.
    pub way: String,
    port: u16,
    asked: Receiver<Asked>,
    closed: Arc<AtomicBool>,
}

/// A request that waits for the window to admit it.
pub struct Asked {
    pub request: Request,
    reply: Sender<std::result::Result<Admitted, String>>,
}

impl Asked {
    pub fn answer(self, admitted: std::result::Result<Admitted, String>) {
        // The agent may have given up.
        let _ = self.reply.send(admitted);
    }
}

impl Link {
    pub fn open() -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let part = |_| format!("{:016x}", RandomState::new().hash_one(port));
        let secret: String = (0..2).map(part).collect();
        let (sender, asked) = mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let way = format!("{port}:{secret}");
        let over = Arc::clone(&closed);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if over.load(Ordering::Acquire) {
                    break;
                }
                let (Ok(stream), secret, sender) = (stream, secret.clone(), sender.clone()) else {
                    continue;
                };
                let over = Arc::clone(&over);
                std::thread::spawn(move || serve(stream, &secret, &sender, &over));
            }
        });
        Ok(Self {
            way,
            port,
            asked,
            closed,
        })
    }

    /// The next request that waits, if there is one.
    pub fn next(&self) -> Option<Asked> {
        self.asked.try_recv().ok()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        // The thread that listens wakes up and ends.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
    }
}

/// Take in one request, and answer it once it is carried out.
fn serve(
    stream: TcpStream,
    secret: &str,
    sender: &Sender<Asked>,
    closed: &AtomicBool,
) -> Option<()> {
    const LONGEST: u64 = 64 * 1024;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut line = String::new();
    let mut reader = BufReader::new(&stream).take(LONGEST);
    reader.read_line(&mut line).ok()?;
    let message: Value = serde_json::from_str(&line).ok()?;
    if message["secret"].as_str() != Some(secret) {
        return None;
    }
    let answer = Request::new(&message["arguments"]).and_then(|request| {
        let (reply, admitted) = mpsc::channel();
        let asked = Asked {
            request: request.clone(),
            reply,
        };
        let gone = |_| "SIECode ended the agent's connection.".to_owned();
        sender.send(asked).map_err(|_| gone(mpsc::RecvError))?;
        admitted.recv().map_err(gone)??.carry_out(&request, closed)
    });
    let answer = match answer {
        Ok(text) => json!({"text": text}),
        Err(error) => json!({"error": error}),
    };
    writeln!(&stream, "{answer}").ok()
}

/// Send a request from the agent's tool server to the window, and wait for its answer.
pub fn ask(way: &str, arguments: &Value) -> std::result::Result<String, String> {
    let known = way.split_once(':');
    let known = known.and_then(|(port, secret)| Some((port.parse::<u16>().ok()?, secret)));
    let (port, secret) = known.ok_or(
        "Only an agent that works in SIECode's window can use its terminals. read works without.",
    )?;
    let asked = || {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        writeln!(
            stream,
            "{}",
            json!({"secret": secret, "arguments": arguments})
        )?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        Result::Ok(serde_json::from_str::<Value>(&line)?)
    };
    let answer = asked().map_err(|error| format!("SIECode's window did not answer: {error}"))?;
    match (answer["text"].as_str(), answer["error"].as_str()) {
        (Some(text), _) => Ok(text.to_owned()),
        (None, error) => Err(error
            .unwrap_or("SIECode's window gave no answer.")
            .to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::agents::{Access, Found, Window, find};
    use super::super::{FIRST, Terminal};
    use super::*;
    use crate::permissions::Kind;
    use std::cell::RefCell;

    /// A window with nothing but its terminals.
    struct Terminals(tempfile::TempDir, RefCell<Vec<Terminal>>);

    impl Window for Terminals {
        fn find(&self, name: &str) -> std::result::Result<Found, String> {
            find(self.1.borrow().iter(), name)
        }

        fn lend(&self, name: &str, stop: bool) -> std::result::Result<Access, String> {
            let new = self.find(name)?.new;
            let mut terminals = self.1.borrow_mut();
            if new {
                let mut terminal = Terminal::new(self.0.path(), name, || {});
                terminal.by_agent = true;
                terminals.push(terminal);
            }
            let terminal = terminals.iter_mut().find(|it| it.name == name).unwrap();
            if stop {
                terminal.stop();
            }
            terminal.lend()
        }

        fn read(&self, name: &str) -> std::result::Result<String, String> {
            let terminals = self.1.borrow();
            let names: Vec<_> = terminals.iter().map(|it| it.name.clone()).collect();
            super::super::save_names(self.0.path(), &names)?;
            let standings: Vec<_> = terminals.iter().map(Terminal::standing).collect();
            super::super::read(self.0.path(), name, &standings)
        }

        fn remove(&self, name: &str) -> std::result::Result<(), String> {
            self.find(name)?.removable()?;
            self.1.borrow_mut().retain(|it| it.name != name);
            Ok(())
        }
    }

    /// What the test runs, in the terminals' own shell.
    struct Commands {
        fails: &'static str,
        silent: &'static str,
        never: &'static str,
        counts: &'static str,
        asks: &'static str,
        waits: &'static str,
        unfinished: &'static str,
        deaf: &'static str,
    }

    #[cfg(windows)]
    const COMMANDS: Commands = Commands {
        // A console takes only the typed characters that its keyboard and code page have, and
        // not every computer has a euro there.
        fails: "'aä' + [char]0x20AC; cmd /c exit 3",
        silent: "$null = 1",
        never: "'never'",
        counts: "1..90 | % { \"line $_\"; Start-Sleep 1 }",
        asks: "$name = Read-Host 'name'; 'hello ' + $name",
        waits: "Read-Host",
        unfinished: "if (1) {",
        deaf: "[Console]::TreatControlCAsInput = 1; 'deaf'; Start-Sleep 90",
    };

    #[cfg(not(windows))]
    const COMMANDS: Commands = Commands {
        fails: "printf 'aä€\\n'; (exit 3)",
        silent: "true",
        never: "echo 'never'",
        counts: "for i in {1..90}; do echo line $i; sleep 1; done",
        asks: "read -p 'name:' name; echo hello $name",
        waits: "read",
        unfinished: "if true; then",
        deaf: "(trap '' INT; echo deaf; sleep 90)",
    };

    #[test]
    fn an_agent_works_in_the_terminals_as_far_as_the_user_allows() {
        let folder = tempfile::tempdir().unwrap();
        let first = Terminal::new(folder.path(), FIRST, || {});
        let window = Terminals(folder, RefCell::new(vec![first]));
        let link = Link::open().unwrap();
        // What the user was asked, and whether a rule could cover it.
        let questions = RefCell::new(Vec::new());
        let ask = |operation: &str, terminal: &str, command: &str, wait: u64, allowed: bool| {
            let arguments = json!({"operation": operation, "terminal": terminal,
                "command": command, "wait": wait});
            let way = link.way.clone();
            let agent = std::thread::spawn(move || super::ask(&way, &arguments));
            while !agent.is_finished() {
                std::thread::sleep(Duration::from_millis(10));
                let Some(asked) = link.next() else { continue };
                let allow = |request: crate::permissions::Request<'_>| {
                    let rule = matches!(request.kind, Kind::Command(_));
                    let question = format!("{}: {}", request.title, request.details);
                    questions.borrow_mut().push((question, rule));
                    if command == "late\n" {
                        window.1.borrow_mut()[0].send(b"\x03");
                        std::thread::sleep(Duration::from_secs(1));
                    }
                    allowed.then_some(()).ok_or("Declined.".to_owned())
                };
                let access = asked.request.admit(&allow, &window);
                asked.answer(access);
            }
            agent.join().unwrap()
        };
        let told = |answer: std::result::Result<String, String>, parts: &[&str]| {
            let answer = answer.unwrap_or_else(|error| format!("Error: {error}"));
            for part in parts {
                assert!(answer.contains(part), "{answer} has no {part}");
            }
        };
        // The shell starts with the first command. Only its own output comes back.
        told(
            ask("run", "", COMMANDS.fails, 20, true),
            &["Ended in TERMINAL with exit code 3. Output:\naä€"],
        );
        told(
            ask("run", "", COMMANDS.silent, 20, true),
            &["exit code 0. No output."],
        );
        let declined = ask("run", "terminal", COMMANDS.never, 20, false);
        told(declined, &["Error: Declined."]);
        assert!(!window.1.borrow()[0].state().screen.text().contains("never"));
        // One that goes on is told of in time, and nothing else runs beside it.
        told(
            ask("run", "", COMMANDS.counts, 2, true),
            &["still runs in TERMINAL after 2 s. Output:\nline 1\n"],
        );
        told(ask("run", "", "ls", 1, true), &["Error: TERMINAL is busy"]);
        told(
            ask("read", "", "", 1, false),
            &[
                "TERMINAL:\n",
                "\nTERMINAL: running `",
                "s, started by an agent",
            ],
        );
        told(
            ask("remove", "terminal", "", 1, true),
            &["Error: TERMINAL is busy", "Stop it first."],
        );
        // What an agent started it may stop, without a question.
        let before = questions.borrow().len();
        told(ask("stop", "", "", 1, false), &["Ended in TERMINAL"]);
        told(ask("stop", "", "", 1, true), &["Error: Nothing runs in"]);
        assert_eq!(questions.borrow().len(), before);
        // A program that asks gets its answer, and typing is always asked about.
        let name = COMMANDS.asks;
        told(ask("run", "", name, 1, true), &["still runs", "name:"]);
        told(
            ask("type", "", "world\n", 9, true),
            &["exit code 0.", "hello world"],
        );
        told(
            ask("read", "", "", 1, false),
            &["\nTERMINAL: idle, last exit code 0"],
        );
        // The program ended while the user decided: the text must not become a command.
        told(ask("run", "", COMMANDS.waits, 1, true), &["still runs"]);
        told(ask("type", "", "late\n", 1, true), &["Error: What runs in"]);
        // A command that is not whole is not run, and neither is one of several lines.
        told(
            ask("run", "", COMMANDS.unfinished, 9, true),
            &["Error: The shell waits"],
        );
        told(
            ask("run", "", "1\n2", 9, true),
            &["Error: run takes one line"],
        );
        // The user's own typing stays as it is.
        window.1.borrow_mut()[0].send(b"mine");
        std::thread::sleep(Duration::from_millis(600));
        told(ask("run", "", "2", 9, true), &["Error: The user is typing"]);
        told(
            ask("remove", "terminal", "", 1, true),
            &["Error: The user is typing"],
        );
        assert!(
            window.1.borrow()[0]
                .state()
                .screen
                .text()
                .ends_with("mine\n")
        );
        // A new name opens a new terminal. One that ignores Ctrl+C is ended with its shell.
        let deaf = COMMANDS.deaf;
        told(
            ask("run", "web server", deaf, 2, true),
            &["still runs in WEB SERVER", "deaf"],
        );
        told(ask("stop", "web server", "", 1, true), &["Call stop again"]);
        let asked = questions.borrow().len();
        told(ask("run", &"x".repeat(25), "1", 1, true), &["at most 24"]);
        assert_eq!(questions.borrow().len(), asked);
        told(
            ask("stop", "web server", "", 1, true),
            &["Everything in WEB SERVER"],
        );
        // It is idle now, and what an agent opened it may remove, without a question.
        told(
            ask("remove", "web server", "", 1, false),
            &["Removed WEB SERVER."],
        );
        assert_eq!(questions.borrow().len(), asked);
        assert_eq!(window.1.borrow().len(), 1);

        let questions = questions.borrow();
        let has = |text: &str, rule: bool| questions.contains(&(text.to_owned(), rule));
        let never = format!("Run in TERMINAL: {}", COMMANDS.never);
        assert!(has(&never, true), "{questions:?}");
        let typed = format!("Type in TERMINAL, where `{name}` runs: world\\n");
        assert!(has(&typed, false), "{questions:?}");
        let opened = format!("Run in a new terminal, WEB SERVER: {deaf}");
        assert!(has(&opened, true), "{questions:?}");
    }

    #[test]
    fn a_terminal_of_the_users_is_removed_only_with_their_yes() {
        let folder = tempfile::tempdir().unwrap();
        let open = |name| Terminal::new(folder.path(), name, || {});
        let terminals = vec![open(FIRST), open("MINE")];
        let window = Terminals(folder, RefCell::new(terminals));
        let questions = RefCell::new(Vec::new());
        let remove = |name: &str, allowed: bool| {
            let allow = |request: crate::permissions::Request<'_>| {
                assert!(matches!(request.kind, Kind::Single));
                questions.borrow_mut().push(request.title.to_owned());
                allowed.then_some(()).ok_or("Declined.".to_owned())
            };
            let request = Request::new(&json!({"operation": "remove", "terminal": name}))?;
            let admitted = request.admit(&allow, &window)?;
            admitted.carry_out(&request, &AtomicBool::new(false))
        };
        assert!(remove("", true).unwrap_err().contains("Name the terminal"));
        assert!(remove("other", true).unwrap_err().contains("No terminal"));
        assert_eq!(remove("mine", false).unwrap_err(), "Declined.");
        assert_eq!(window.1.borrow().len(), 2);
        assert_eq!(remove("mine", true).unwrap(), "Removed MINE.");
        assert_eq!(*questions.borrow(), ["Remove MINE", "Remove MINE"]);
        // The last one stays, whoever asks.
        assert!(remove("terminal", true).unwrap_err().contains("only"));
        assert_eq!(window.1.borrow().len(), 1);
        let read = window.read("").unwrap();
        assert_eq!(
            read,
            "TERMINAL: nothing run yet.\nTERMINAL: idle, its shell not started yet"
        );
    }

    #[test]
    fn only_who_knows_the_secret_is_heard() {
        let link = Link::open().unwrap();
        let (port, secret) = link.way.split_once(':').unwrap();
        assert_eq!(secret.len(), 32);
        let run = json!({"operation": "run", "command": "ls"});
        assert!(super::ask(&format!("{port}:{}", "0".repeat(32)), &run).is_err());
        assert!(link.next().is_none());
        assert!(
            super::ask("", &run)
                .unwrap_err()
                .contains("SIECode's window")
        );
        // The window is gone, and with it the way to it.
        let way = link.way.clone();
        drop(link);
        std::thread::sleep(Duration::from_millis(100));
        assert!(super::ask(&way, &run).is_err());
    }
}
