// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Programs that SIECode starts.
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

/// Keep Windows from opening a console window for the program, which would flash on the screen.
pub fn hidden(command: &mut Command) -> &mut Command {
    command.creation_flags(0x08000000) // CREATE_NO_WINDOW
}

/// Have the program start so that a [`Job`] can hold it. Windows needs nothing for that.
pub fn apart(command: &mut Command) -> &mut Command {
    command
}

/// Do a command that SIECode only gives itself. Windows needs none.
pub fn own_command(_: &str) -> bool {
    false
}

/// SIECode is a console program, so that its commands print in a terminal. Started from
/// Explorer or a shortcut, it gets a console of its own, which the window leaves empty; it is let
/// go, and closes. A console shared with the terminal SIECode was started from stays. Programs
/// SIECode starts are started without a console window of their own.
pub fn leave_own_console() {
    use windows_sys::Win32::System::Console::{
        FreeConsole, GetConsoleProcessList, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };
    let mut processes = [0u32; 2];
    // SAFETY: the list has room for the two entries the call is told about.
    let sharing = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 2) };
    if sharing == 1 {
        // SAFETY: SIECode is the console's only process, and nothing of SIECode uses it.
        unsafe { FreeConsole() };
        // The console's handles stay behind, dead. A program started with SIECode's own input
        // and output, such as Explorer for a link, would be given them and not start.
        for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: the handle is only forgotten, which is what having no console means.
            unsafe { SetStdHandle(handle, std::ptr::null_mut()) };
        }
    }
}

/// Start the command in a console window of its own, which the user works in.
pub fn in_own_console(mut command: Command) -> io::Result<()> {
    command.creation_flags(0x00000010); // CREATE_NEW_CONSOLE
    command.spawn().map(|_| ())
}

/// Run a line of PowerShell in a console window, which stays open for the user to read.
pub fn run_in_console(line: &str) -> io::Result<()> {
    let mut command = Command::new("powershell.exe");
    command.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-NoExit",
        "-Command",
        line,
    ]);
    in_own_console(command)
}

/// A command line for the user's own shell, without a console window.
pub fn shell(command: &str) -> Command {
    let mut process = Command::new("cmd.exe");
    hidden(&mut process)
        .args(["/d", "/s", "/c"])
        .raw_arg(format!("\"{command}\""));
    process
}

/// A script of several lines, passed as one argument so that no file is needed.
pub fn script(text: &str) -> Command {
    // PowerShell itself reports only success or failure, so pass on a program's exit code.
    let text =
        format!("{text}\nif (!$?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}");
    let mut process = Command::new("powershell.exe");
    hidden(&mut process).args(["-NoProfile", "-NonInteractive", "-Command", &text]);
    process
}

/// End what a program that still runs has started. Its job misses programs from the Microsoft
/// Store, such as its Python, which Windows starts outside of it. They are found as long as the
/// shell that started them is there.
pub fn end_descendants(child: &Child) {
    let _ = hidden(&mut Command::new("taskkill"))
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .output();
}

/// Holds a program and all that it starts. They end with this.
pub struct Job {
    _handle: OwnedHandle,
}

impl Job {
    /// The job of a program that was just started. One that gets no job is ended.
    pub fn of(child: &mut Child) -> Result<Self, String> {
        Self::attach(child).map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            format!("Could not scope the process: {error}")
        })
    }

    /// End what still runs.
    pub fn end(self) {}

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
        let assigned =
            unsafe { AssignProcessToJobObject(handle.as_raw_handle(), process.as_raw_handle()) };
        if assigned == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { _handle: handle })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As from Explorer, SIECode is started with a console of its own here: by `start`, which
    /// runs this test again in the new console.
    #[test]
    fn programs_start_after_the_own_console_is_gone() {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const RESULT: &str = "SIECODE_TEST_CONSOLE_RESULT";
        if let Some(result) = std::env::var_os(RESULT) {
            leave_own_console();
            let started = shell("exit 0").status();
            std::fs::write(result, format!("{started:?}")).unwrap();
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let result = folder.path().join("result.txt");
        let test = std::env::current_exe().unwrap();
        hidden(&mut Command::new("cmd.exe"))
            .raw_arg(format!(
                "/c start \"\" /min /wait \"{}\" --exact {}::programs_start_after_the_own_console_is_gone",
                test.display(),
                module_path!().split_once("::").unwrap().1
            ))
            .env(RESULT, &result)
            .output()
            .unwrap();
        let started = std::fs::read_to_string(&result).unwrap();
        assert!(started.starts_with("Ok("), "{started}");
    }
}
