// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

#[cfg(windows)]
pub(crate) use windows::Job;

const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(180);

pub fn capture(
    mut command: Command,
    project: &Path,
    prompt: &str,
    cancel: Option<&AtomicBool>,
) -> Result<(ExitStatus, Vec<u8>), String> {
    let mut child = hidden(&mut command)
        .current_dir(project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start agent: {error}"))?;
    #[cfg(windows)]
    let job = Job::of(&mut child)?;

    let mut stdin = child.stdin.take().expect("piped agent input");
    let stdout = child.stdout.take().expect("piped agent output");
    let input = prompt.as_bytes().to_vec();
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let read = stdout
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut output)
            .map(|_| output);
        let _ = sender.send(read);
    });

    let started = Instant::now();
    let mut output = None;
    let mut status = None;
    let result = loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            break Err("Agent request cancelled.".into());
        }
        if started.elapsed() >= TIMEOUT {
            break Err("Agent request exceeded its three-minute limit.".into());
        }
        if output.is_none() {
            match receiver.recv_timeout(Duration::from_millis(25)) {
                Ok(Ok(bytes)) if bytes.len() as u64 <= MAX_OUTPUT => output = Some(bytes),
                Ok(Ok(_)) => break Err("Agent output exceeded the display limit.".into()),
                Ok(Err(error)) => break Err(format!("Could not read agent output: {error}")),
                Err(RecvTimeoutError::Disconnected) => {
                    break Err("Agent output reader stopped.".into());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(value) => status = value,
                Err(error) => break Err(format!("Could not wait for agent: {error}")),
            }
        }
        if let Some(status) = status
            && let Some(output) = output.take()
        {
            break Ok((status, output));
        }
        if output.is_some() {
            std::thread::sleep(Duration::from_millis(25));
        }
    };

    #[cfg(windows)]
    drop(job);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// Keep Windows from opening a console window for the program, which would flash on the screen.
pub(crate) fn hidden(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}

/// A command line for the user's own shell, without a console window.
#[cfg(windows)]
pub(crate) fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut process = Command::new("cmd.exe");
    hidden(&mut process)
        .args(["/d", "/s", "/c"])
        .raw_arg(format!("\"{command}\""));
    process
}

#[cfg(not(windows))]
pub(crate) fn shell(command: &str) -> Command {
    let mut process = Command::new("/bin/sh");
    process.args(["-c", command]);
    process
}

/// A script of several lines, passed as one argument so that no file is needed.
#[cfg(windows)]
pub(crate) fn script(text: &str) -> Command {
    // PowerShell itself reports only success or failure, so pass on a program's exit code.
    let text =
        format!("{text}\nif (!$?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}");
    let mut process = Command::new("powershell.exe");
    hidden(&mut process).args(["-NoProfile", "-NonInteractive", "-Command", &text]);
    process
}

#[cfg(not(windows))]
pub(crate) fn script(text: &str) -> Command {
    shell(text)
}

/// Run an explicitly approved shell command or script with the user's own permissions.
/// The project directory and timeout are conveniences, not confinement.
pub fn run_command(
    project: &Path,
    mut process: Command,
    command: &str,
    timeout: u64,
    cancel: &AtomicBool,
    output: &dyn Fn(&str),
) -> Result<Value, String> {
    let mut child = process
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start the command: {error}"))?;
    #[cfg(windows)]
    let job = Job::of(&mut child)?;
    output(&format!("> {command}\n"));
    let (sender, receiver) = mpsc::channel();
    forward(
        child.stdout.take().expect("piped stdout"),
        0,
        sender.clone(),
    );
    forward(child.stderr.take().expect("piped stderr"), 1, sender);
    let started = Instant::now();
    let mut tails = [Vec::new(), Vec::new()];
    let mut collect = |(stream, bytes): (usize, Vec<u8>)| {
        output(&String::from_utf8_lossy(&bytes));
        let tail: &mut Vec<u8> = &mut tails[stream];
        tail.extend(bytes);
        let limit = [24_000, 12_000][stream];
        if tail.len() > limit {
            tail.drain(..tail.len() - limit);
        }
    };
    let (status, reason) = loop {
        if let Ok(chunk) = receiver.recv_timeout(Duration::from_millis(50)) {
            collect(chunk);
        }
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break (status, None);
        }
        let reason = if cancel.load(Ordering::Acquire) {
            "stopped"
        } else if started.elapsed() >= Duration::from_secs(timeout) {
            "timeout"
        } else {
            continue;
        };
        // The job misses programs from the Microsoft Store, such as its Python, which Windows
        // starts outside of it. They are found as long as the shell that started them is there.
        #[cfg(windows)]
        let _ = hidden(&mut Command::new("taskkill"))
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .output();
        let _ = child.kill();
        break (
            child.wait().map_err(|error| error.to_string())?,
            Some(reason),
        );
    };
    // Closing the job ends leftover descendants, which also closes the pipes.
    #[cfg(windows)]
    drop(job);
    let drained = Instant::now() + Duration::from_secs(3);
    while let Ok(chunk) = receiver.recv_timeout(drained.saturating_duration_since(Instant::now())) {
        collect(chunk);
    }
    let code = match reason {
        Some("timeout") => Some(124),
        Some(_) => Some(130),
        None => status.code(),
    };
    Ok(json!({
        "command":command, "exit_code":code,
        "stdout":String::from_utf8_lossy(&tails[0]), "stderr":String::from_utf8_lossy(&tails[1]),
        "elapsed_seconds":started.elapsed().as_secs_f32(), "interrupted":reason,
        "execution_security":"HOST_USER_PRIVILEGES_NOT_OS_SANDBOXED"
    }))
}

fn forward(
    mut stream: impl Read + Send + 'static,
    index: usize,
    sender: mpsc::Sender<(usize, Vec<u8>)>,
) {
    std::thread::spawn(move || {
        let mut buffer = [0; 8192];
        while let Ok(count @ 1..) = stream.read(&mut buffer) {
            if sender.send((index, buffer[..count].to_vec())).is_err() {
                break;
            }
        }
    });
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    pub struct Job {
        _handle: OwnedHandle,
    }

    impl Job {
        /// The job of a program that was just started. One that gets no job is ended.
        pub fn of(child: &mut std::process::Child) -> Result<Self, String> {
            Self::attach(child).map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                format!("Could not scope the process: {error}")
            })
        }

        pub fn attach(process: &impl AsRawHandle) -> io::Result<Self> {
            // A non-inheritable job handle scopes the subprocess and its descendants.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = unsafe {
                SetInformationJobObject(
                    handle.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if configured == 0 {
                return Err(io::Error::last_os_error());
            }
            let assigned = unsafe {
                AssignProcessToJobObject(handle.as_raw_handle(), process.as_raw_handle())
            };
            if assigned == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { _handle: handle })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_report_output_exit_code_and_timeout() {
        let project = std::env::current_dir().unwrap();
        let cancel = AtomicBool::new(false);
        let run = |command, timeout| {
            run_command(&project, shell(command), command, timeout, &cancel, &|_| {})
        };
        let (failing, long) = if cfg!(windows) {
            (
                r#"echo "two words" & echo oops 1>&2 & exit 3"#,
                "ping -n 30 127.0.0.1",
            )
        } else {
            (r#"echo "two words"; echo oops 1>&2; exit 3"#, "sleep 30")
        };
        let result = run(failing, 20).unwrap();
        assert_eq!(result["exit_code"], 3);
        assert!(result["stdout"].as_str().unwrap().contains("two words"));
        assert!(result["stderr"].as_str().unwrap().contains("oops"));
        let started = Instant::now();
        let result = run(long, 1).unwrap();
        assert_eq!(result["exit_code"], 124);
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    #[cfg(windows)]
    #[test]
    fn scripts_keep_their_lines_quotes_and_exit_code() {
        let project = std::env::current_dir().unwrap();
        let cancel = AtomicBool::new(false);
        let run = |text| run_command(&project, script(text), text, 60, &cancel, &|_| {}).unwrap();
        let text = "$names = @(\"a b\", 'c\\')\nforeach ($name in $names) {\n\n    \"<$name>\"\n}\ncmd /c 'exit 3'";
        let result = run(text);
        let output = result["stdout"].as_str().unwrap().replace('\r', "");
        assert_eq!(output, "<a b>\n<c\\>\n");
        assert_eq!(result["exit_code"], 3);
        assert_eq!(run("'fine' # comment")["exit_code"], 0);
        assert_eq!(run("if (")["exit_code"], 1);
    }

    #[cfg(not(windows))]
    #[test]
    fn scripts_keep_their_lines_quotes_and_exit_code() {
        let project = std::env::current_dir().unwrap();
        let cancel = AtomicBool::new(false);
        let run = |text| run_command(&project, script(text), text, 60, &cancel, &|_| {}).unwrap();
        let result = run("for name in \"a b\" 'c\\'; do\n\n    echo \"<$name>\"\ndone\n(exit 3)");
        assert_eq!(result["stdout"], "<a b>\n<c\\>\n");
        assert_eq!(result["exit_code"], 3);
        assert_eq!(run("echo fine # comment")["exit_code"], 0);
        assert_ne!(run("if (")["exit_code"], 0);
    }

    #[test]
    fn cancelling_a_blocked_agent_returns_promptly() {
        let command = if cfg!(windows) {
            script("Start-Sleep -Seconds 30")
        } else {
            script("exec sleep 30")
        };
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let project = std::env::current_dir().unwrap();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(150));
                cancel.store(true, Ordering::Relaxed);
            });
            capture(command, &project, "", Some(&cancel))
        });
        assert_eq!(result.unwrap_err(), "Agent request cancelled.");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
