// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The connection to a program that speaks JSON, one message per line: Codex, Claude Code, and
//! the servers whose tools the local agent uses.
use crate::platform::{Job, apart, hidden};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

/// A program SIECode talks to over its standard input and output. It ends with this.
pub struct Wire {
    pub child: Child,
    input: ChildStdin,
    pub output: Receiver<Result<Value, String>>,
    /// How long the program may stay silent while it works. An agent's own commands can take ten
    /// minutes.
    pub silence: Duration,
    trace: Option<std::sync::Arc<std::sync::Mutex<std::fs::File>>>,
    _job: Job,
}

/// Append one line of the traffic: `>` was sent, `<` was received.
fn trace_line(trace: &std::sync::Mutex<std::fs::File>, direction: &str, line: &[u8]) {
    let mut file = trace.lock().expect("trace lock");
    let _ = file.write_all(direction.as_bytes());
    let _ = file.write_all(line.trim_ascii_end());
    let _ = file.write_all(b"\n");
}

impl Wire {
    /// Start the program in the project's folder. `errors` takes what it writes beside its
    /// messages, `trace` is the file that records the traffic, and `notify` runs whenever the
    /// program says something.
    pub fn start(
        mut command: Command,
        project: &Path,
        errors: Stdio,
        trace: Option<&Path>,
        notify: Box<dyn Fn() + Send>,
    ) -> Result<Self, String> {
        let trace = match trace {
            Some(path) => {
                if let Some(folder) = path.parent() {
                    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
                }
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|error| format!("Cannot record agent traffic: {error}"))?;
                Some(std::sync::Arc::new(std::sync::Mutex::new(file)))
            }
            None => None,
        };
        let received = trace.clone();
        let mut child = apart(hidden(&mut command))
            .current_dir(project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(errors)
            .spawn()
            .map_err(|error| error.to_string())?;
        let job = Job::of(&mut child)?;
        let input = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (sender, output) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            const MAX_FRAME: u64 = 8 * 1024 * 1024;
            let mut reader = BufReader::new(stdout);
            let mut frame = Vec::new();
            loop {
                frame.clear();
                let item = match reader
                    .by_ref()
                    .take(MAX_FRAME + 1)
                    .read_until(b'\n', &mut frame)
                {
                    Ok(0) => break,
                    Ok(length) if length as u64 > MAX_FRAME => Err("A message is too large".into()),
                    // A test that plays the agent has its own output around the messages.
                    Ok(_) if cfg!(test) && !frame.starts_with(b"{") => continue,
                    Ok(_) => {
                        if let Some(trace) = &received {
                            trace_line(trace, "< ", &frame);
                        }
                        serde_json::from_slice(&frame)
                            .map_err(|error| format!("Invalid message: {error}"))
                    }
                    Err(error) => Err(format!("Connection: {error}")),
                };
                let failed = item.is_err();
                if sender.send(item).is_err() || failed {
                    break;
                }
                notify();
            }
        });
        Ok(Self {
            child,
            input,
            output,
            silence: Duration::from_secs(900),
            trace,
            _job: job,
        })
    }

    pub fn send(&mut self, message: &Value) -> Result<(), String> {
        if let Some(trace) = &self.trace {
            trace_line(trace, "> ", message.to_string().as_bytes());
        }
        serde_json::to_writer(&mut self.input, message).map_err(|error| error.to_string())?;
        self.input
            .write_all(b"\n")
            .and_then(|_| self.input.flush())
            .map_err(|error| error.to_string())
    }

    /// The next message if one comes within `wait`.
    pub fn next(&self, wait: Duration) -> Result<Option<Value>, String> {
        match self.output.recv_timeout(wait) {
            Ok(message) => message.map(Some),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err("The program closed its connection before returning a result.".into())
            }
        }
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
