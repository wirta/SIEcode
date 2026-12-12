// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Long-running programs the user allowed, such as development servers. They belong
//! to a conversation and end with the window. This is not an OS sandbox.
use crate::agent_process::{Job, shell};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 256 * 1024;
const MAX_ACTIVE: usize = 4;
const MAX_RECORDS: usize = 24;

#[derive(Clone)]
pub enum Launch {
    Shell(String),
    /// A program and its arguments without a shell.
    Direct(Vec<String>),
}

impl std::fmt::Display for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shell(command) => f.write_str(command),
            Self::Direct(arguments) => write!(f, "{}", json!(arguments)),
        }
    }
}

/// The newest output, addressed by its position in the whole stream.
#[derive(Default)]
struct Stream {
    data: VecDeque<u8>,
    total: usize,
}

impl Stream {
    fn append(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        self.data.extend(bytes);
        let extra = self.data.len().saturating_sub(OUTPUT_LIMIT);
        self.data.drain(..extra);
    }

    /// Up to `limit` bytes from `start`, moved into what is still kept, and where they start.
    fn bytes(&self, start: usize, limit: usize) -> (usize, Vec<u8>) {
        let earliest = self.total - self.data.len();
        let start = start.clamp(earliest, self.total);
        let bytes = self
            .data
            .iter()
            .skip(start - earliest)
            .take(limit)
            .copied()
            .collect();
        (start, bytes)
    }

    fn read(&self, offset: Option<usize>, limit: usize) -> Value {
        let earliest = self.total - self.data.len();
        let (start, bytes) = self.bytes(offset.unwrap_or(self.total.saturating_sub(limit)), limit);
        json!({
            "text":String::from_utf8_lossy(&bytes), "offset":start,
            "next_offset":start + bytes.len(), "total_bytes":self.total,
            "gap":offset.is_some_and(|offset| offset < earliest)
        })
    }
}

struct Running {
    child: Child,
    /// Closing the job ends the program and everything it started.
    job: Option<Job>,
    exit: Option<i32>,
}

struct Process {
    id: u64,
    task: String,
    launch: Launch,
    folder: PathBuf,
    pid: u32,
    started: Instant,
    running: Mutex<Running>,
    input: mpsc::SyncSender<Vec<u8>>,
    streams: [Arc<Mutex<Stream>>; 2],
}

impl Process {
    /// Start the program. `merged` gives its stdout and stderr one stream in the order they
    /// were written, as a terminal shows them.
    fn start(
        id: u64,
        task: &str,
        launch: Launch,
        folder: PathBuf,
        merged: bool,
    ) -> Result<Self, String> {
        use std::os::windows::process::CommandExt;
        let mut command = match &launch {
            Launch::Shell(command) => shell(command),
            Launch::Direct(arguments) => {
                let mut command = Command::new(&arguments[0]);
                command.args(&arguments[1..]).creation_flags(0x08000000); // CREATE_NO_WINDOW
                command
            }
        };
        let streams: [Arc<Mutex<Stream>>; 2] = Default::default();
        command.current_dir(&folder).stdin(Stdio::piped());
        let output = if merged {
            let (reader, writer) =
                std::io::pipe().map_err(|error| format!("Could not open a pipe: {error}"))?;
            let copy = writer
                .try_clone()
                .map_err(|error| format!("Could not open a pipe: {error}"))?;
            command.stdout(copy).stderr(writer);
            Some(reader)
        } else {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            None
        };
        let spawned = command.spawn();
        // The parent's ends of a merged pipe close here, so the reader ends with the program.
        drop(command);
        let mut child = spawned.map_err(|error| format!("Could not start the process: {error}"))?;
        let job = match Job::attach(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not scope the process: {error}"));
            }
        };
        match output {
            Some(reader) => collect(reader, &streams[0]),
            None => {
                collect(child.stdout.take().expect("piped stdout"), &streams[0]);
                collect(child.stderr.take().expect("piped stderr"), &streams[1]);
            }
        }
        let mut stdin = child.stdin.take().expect("piped stdin");
        let (input, queued) = mpsc::sync_channel::<Vec<u8>>(8);
        std::thread::spawn(move || {
            while let Ok(bytes) = queued.recv() {
                if stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            id,
            task: task.into(),
            launch,
            folder,
            pid: child.id(),
            started: Instant::now(),
            running: Mutex::new(Running {
                child,
                job: Some(job),
                exit: None,
            }),
            input,
            streams,
        })
    }

    /// The exit code once the program has ended.
    fn exit(&self) -> Option<i32> {
        let mut running = self.running.lock().expect("process lock");
        if running.exit.is_none()
            && let Ok(Some(status)) = running.child.try_wait()
        {
            running.exit = Some(status.code().unwrap_or(-1));
            running.job = None;
        }
        running.exit
    }

    fn stop(&self) {
        let mut running = self.running.lock().expect("process lock");
        if running.exit.is_none() {
            running.job = None;
            let _ = running.child.kill();
            running.exit = Some(
                running
                    .child
                    .wait()
                    .ok()
                    .and_then(|status| status.code())
                    .unwrap_or(-1),
            );
        }
    }

    fn status(&self) -> Value {
        let exit = self.exit();
        json!({
            "process_id":self.id, "pid":self.pid, "command":self.launch.to_string(),
            "state":if exit.is_none() { "running" } else { "exited" }, "exit_code":exit,
            "elapsed_seconds":self.started.elapsed().as_secs()
        })
    }

    fn output(&self, offsets: [Option<usize>; 2], limit: usize) -> Value {
        let mut value = self.status();
        if value["state"] == "exited" {
            // The readers may still be copying the last bytes.
            std::thread::sleep(Duration::from_millis(60));
        }
        for (index, name) in ["stdout", "stderr"].into_iter().enumerate() {
            let stream = self.streams[index].lock().expect("process output lock");
            value[name] = stream.read(offsets[index], limit);
        }
        value
    }
}

fn collect(mut pipe: impl Read + Send + 'static, stream: &Arc<Mutex<Stream>>) {
    let stream = Arc::clone(stream);
    std::thread::spawn(move || {
        let mut buffer = [0; 16 * 1024];
        while let Ok(count @ 1..) = pipe.read(&mut buffer) {
            let mut stream = stream.lock().expect("process output lock");
            stream.append(&buffer[..count]);
        }
    });
}

/// What the window shows about a process.
pub struct View {
    pub id: u64,
    pub label: String,
    pub running: bool,
    pub output: String,
}

#[derive(Default)]
pub struct Processes {
    items: Mutex<(u64, Vec<Arc<Process>>)>,
}

impl Processes {
    pub fn start(&self, task: &str, launch: Launch, folder: PathBuf) -> Result<Value, String> {
        let mut items = self.items.lock().expect("process list lock");
        let (next, processes) = &mut *items;
        let active = processes
            .iter()
            .filter(|process| process.exit().is_none())
            .count();
        if active >= MAX_ACTIVE {
            return Err("Four managed processes are already running; stop one first".into());
        }
        if processes.len() >= MAX_RECORDS
            && let Some(oldest) = processes
                .iter()
                .position(|process| process.exit().is_some())
        {
            processes.remove(oldest);
        }
        *next += 1;
        let process = Arc::new(Process::start(*next, task, launch, folder, false)?);
        processes.push(Arc::clone(&process));
        drop(items);
        // Let an immediate failure show up in the first result.
        std::thread::sleep(Duration::from_millis(300));
        Ok(process.output([None; 2], 4000))
    }

    fn get(&self, task: &str, id: u64) -> Result<Arc<Process>, String> {
        let items = self.items.lock().expect("process list lock");
        items
            .1
            .iter()
            .find(|process| process.id == id && process.task == task)
            .cloned()
            .ok_or_else(|| "Unknown process in this conversation".into())
    }

    pub fn launch(&self, task: &str, id: u64) -> Result<(Launch, PathBuf), String> {
        let process = self.get(task, id)?;
        Ok((process.launch.clone(), process.folder.clone()))
    }

    pub fn list(&self, task: &str) -> Value {
        let items = self.items.lock().expect("process list lock");
        let rows: Vec<_> = items
            .1
            .iter()
            .filter(|process| process.task == task)
            .map(|process| process.status())
            .collect();
        json!({"processes":rows})
    }

    pub fn status(&self, task: &str, id: u64) -> Result<Value, String> {
        Ok(self.get(task, id)?.status())
    }

    pub fn output(
        &self,
        task: &str,
        id: u64,
        offsets: [Option<usize>; 2],
        limit: usize,
    ) -> Result<Value, String> {
        Ok(self.get(task, id)?.output(offsets, limit))
    }

    pub fn input(&self, task: &str, id: u64, text: &str) -> Result<Value, String> {
        let process = self.get(task, id)?;
        if process.exit().is_some() {
            return Err("The process has exited".into());
        }
        process
            .input
            .try_send(text.as_bytes().to_vec())
            .map_err(|_| "The process is not reading its input")?;
        let mut value = process.status();
        value["notice"] = json!("Input queued; the program's reaction is not verified.");
        Ok(value)
    }

    pub fn stop(&self, task: &str, id: u64) -> Result<Value, String> {
        let process = self.get(task, id)?;
        process.stop();
        Ok(process.output([None; 2], 4000))
    }

    /// How many programs are running, in all conversations.
    pub fn running(&self) -> usize {
        let items = self.items.lock().expect("process list lock");
        items
            .1
            .iter()
            .filter(|process| process.exit().is_none())
            .count()
    }

    pub fn stop_all(&self) {
        let items = self.items.lock().expect("process list lock");
        items.1.iter().for_each(|process| process.stop());
    }

    pub fn views(&self, task: &str) -> Vec<View> {
        let items = self.items.lock().expect("process list lock");
        let mut views: Vec<_> = items
            .1
            .iter()
            .filter(|process| process.task == task)
            .map(|process| {
                let exit = process.exit();
                let mut output = format!("> {}\n", process.launch);
                for (stream, title) in process.streams.iter().zip(["", "STDERR:\n"]) {
                    let stream = stream.lock().expect("process output lock");
                    if stream.total > 0 {
                        output.push_str(title);
                        output.push_str(stream.read(None, 4000)["text"].as_str().unwrap_or(""));
                        output.push('\n');
                    }
                }
                let state = exit.map_or_else(|| "Running".into(), |code| format!("Exit {code}"));
                View {
                    id: process.id,
                    label: format!("{state} · {}", process.launch),
                    running: exit.is_none(),
                    output,
                }
            })
            .collect();
        views.sort_by_key(|view| (!view.running, std::cmp::Reverse(view.id)));
        views.truncate(6);
        views
    }
}

impl Drop for Processes {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// A program the user talks to, such as a terminal's shell: one stream of output in the order
/// it was written, input sent as it is typed. It ends with SIECode, and with everything it
/// started.
pub struct Session(Process);

impl Session {
    pub fn start(arguments: Vec<String>, folder: PathBuf) -> Result<Self, String> {
        Process::start(0, "", Launch::Direct(arguments), folder, true).map(Self)
    }

    /// Send text to the program's input.
    pub fn send(&self, text: &str) -> Result<(), String> {
        self.0
            .input
            .try_send(text.as_bytes().to_vec())
            .map_err(|_| "The program is not reading its input".into())
    }

    /// The output after `offset`, as bytes, since a character may be split between reads, and
    /// the offset after it. Output older than what is kept is skipped.
    pub fn read(&self, offset: usize) -> (Vec<u8>, usize) {
        let stream = self.0.streams[0].lock().expect("process output lock");
        let (_, bytes) = stream.bytes(offset, usize::MAX);
        (bytes, stream.total)
    }

    pub fn running(&self) -> bool {
        self.0.exit().is_none()
    }
}

/// Dropping a session ends the program and everything it started.
impl Drop for Session {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Read part of a growing project log without loading all of it.
pub fn project_log(path: &Path, offset: Option<u64>, limit: u64) -> Result<Value, String> {
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let info = file.metadata().map_err(|error| error.to_string())?;
    if !info.is_file() {
        return Err("Expected a regular project log file".into());
    }
    let size = info.len();
    let reset = offset.is_some_and(|offset| offset > size);
    let start = match offset {
        Some(offset) if !reset => offset,
        _ => size.saturating_sub(limit),
    };
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.take(limit).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    Ok(json!({
        "text":String::from_utf8_lossy(&bytes), "offset":start,
        "next_offset":start + bytes.len() as u64, "size_bytes":size, "reset":reset
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn until(processes: &Processes, id: u64, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let value = processes.output("a", id, [Some(0); 2], 4000).unwrap();
            if done(&value) {
                return value;
            }
            assert!(Instant::now() < deadline, "{value}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_process_takes_input_and_belongs_to_its_conversation() {
        let processes = Processes::default();
        let folder = std::env::current_dir().unwrap();
        let launch = Launch::Shell("set /p name= & call echo hello %^name%".into());
        let first = processes.start("a", launch, folder).unwrap();
        assert_eq!(first["state"], "running");
        let id = first["process_id"].as_u64().unwrap();
        assert!(processes.status("b", id).is_err());
        processes.input("a", id, "world\r\n").unwrap();
        let end = until(&processes, id, |value| value["state"] == "exited");
        assert_eq!(end["exit_code"], 0);
        assert!(end["stdout"]["text"].as_str().unwrap().contains("world"));
        assert!(processes.input("a", id, "late\n").is_err());
    }

    #[test]
    fn stopping_ends_the_descendants_and_the_limit_holds() {
        let processes = Processes::default();
        let folder = std::env::current_dir().unwrap();
        let start = || {
            let launch = Launch::Shell("ping -n 60 127.0.0.1".into());
            processes.start("a", launch, folder.clone())
        };
        let id = start().unwrap()["process_id"].as_u64().unwrap();
        until(&processes, id, |value| value["stdout"]["total_bytes"] != 0);
        let started = Instant::now();
        assert_eq!(processes.stop("a", id).unwrap()["state"], "exited");
        assert!(started.elapsed() < Duration::from_secs(5));
        for _ in 0..MAX_ACTIVE {
            start().unwrap();
        }
        assert!(start().is_err());
    }
}
