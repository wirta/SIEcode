// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! A program in a console of its own that no window shows: Windows' pseudo console. The program
//! sees an ordinary console, so full-screen programs and single key presses work. SIECode gets
//! what it writes as text with escape sequences, and sends it keys the same way. It ends with
//! SIECode, and with everything it started.
use crate::platform::Job;
use crate::platform::win32::{check, succeeded, wide};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Result, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
    SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

/// F24 pressed and released, which the hook makes draw the prompt again. PowerShell remembers
/// where its prompt ended at the old width, and would write over it. No keyboard has the key.
pub const DRAW_PROMPT: &[u8] = b"\x1b[135;0;0;1;0;1_\x1b[135;0;0;0;0;1_";

/// The shell of a terminal, as a command line. The user's own profile is read before the hook,
/// which makes PowerShell tell SIECode what it does.
pub fn shell() -> Result<OsString> {
    const HOOK: &str = include_str!("hook.ps1");
    Ok(format!("powershell.exe -NoLogo -NoExit -Command \"{HOOK}\"").into())
}

const LAST_OUTPUT: Duration = Duration::from_millis(60);

/// The size of a terminal in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

impl Size {
    fn coord(self) -> COORD {
        COORD {
            X: self.columns as i16,
            Y: self.rows as i16,
        }
    }
}

pub struct Pty {
    // The fields go in this order: the programs end before the console does.
    _job: Job,
    console: Console,
    input: mpsc::Sender<Vec<u8>>,
}

struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        // Waits until the last output is read, which the reading thread does.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

impl Pty {
    /// Start the program that a command line names. `hear` gets its output, and returns what to
    /// answer; `ended` is told the exit code when the program ends. Both are called on threads of
    /// their own.
    pub fn start(
        command: &OsStr,
        folder: &Path,
        size: Size,
        hear: impl Fn(&[u8]) -> Vec<u8> + Send + 'static,
        ended: impl FnOnce(i32) + Send + 'static,
    ) -> Result<Self> {
        let (console_input, mut input) = std::io::pipe()?;
        let (mut output, console_output) = std::io::pipe()?;
        let mut console = Console(0);
        check(unsafe {
            CreatePseudoConsole(
                size.coord(),
                console_input.as_raw_handle(),
                console_output.as_raw_handle(),
                0,
                &mut console.0,
            )
        })?;
        // The console has its own copies. Without these the output ends with the console.
        drop((console_input, console_output));
        let process = spawn(command, folder, &console)?;
        let job = Job::attach(&process)?;

        let (sender, queued) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(bytes) = queued.recv() {
                if input.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        let answers = sender.clone();
        std::thread::spawn(move || {
            let mut buffer = [0; 16 * 1024];
            while let Ok(count @ 1..) = output.read(&mut buffer) {
                let answer = hear(&buffer[..count]);
                if !answer.is_empty() {
                    let _ = answers.send(answer);
                }
            }
        });
        std::thread::spawn(move || {
            let mut code = 0;
            unsafe {
                WaitForSingleObject(process.as_raw_handle(), INFINITE);
                GetExitCodeProcess(process.as_raw_handle(), &mut code);
            }
            // The last output may still be on its way.
            std::thread::sleep(LAST_OUTPUT);
            ended(code as i32);
        });
        Ok(Self {
            _job: job,
            console,
            input: sender,
        })
    }

    /// Give the program input, as a terminal sends it.
    pub fn send(&self, bytes: impl Into<Vec<u8>>) {
        // Once the console is gone nobody reads it, and the owner hears that the program ended.
        let _ = self.input.send(bytes.into());
    }

    /// The way to the program's input, for another thread.
    pub fn input(&self) -> mpsc::Sender<Vec<u8>> {
        self.input.clone()
    }

    pub fn resize(&self, size: Size) -> Result<()> {
        check(unsafe { ResizePseudoConsole(self.console.0, size.coord()) })
    }
}

/// Start a program attached to the console.
fn spawn(command: &OsStr, folder: &Path, console: &Console) -> Result<OwnedHandle> {
    let mut bytes = 0;
    // The first call only tells the size, as a failure.
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut bytes) };
    let mut list = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let attributes = list.as_mut_ptr().cast();
    succeeded(unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut bytes) })?;
    succeeded(unsafe {
        UpdateProcThreadAttribute(
            attributes,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console.0 as _,
            size_of::<HPCON>(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    })?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // Without this the program would take SIECode's own input and output, when it has any.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.lpAttributeList = attributes;
    let mut started = PROCESS_INFORMATION::default();
    // Whoever started SIECode may have it ignore Ctrl+C, and a program would inherit that.
    unsafe { SetConsoleCtrlHandler(None, 0) };
    let created = succeeded(unsafe {
        CreateProcessW(
            std::ptr::null(),
            wide(command).as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            environment().as_ptr().cast(),
            wide(folder).as_ptr(),
            &startup.StartupInfo,
            &mut started,
        )
    });
    unsafe { DeleteProcThreadAttributeList(attributes) };
    created?;
    unsafe {
        drop(OwnedHandle::from_raw_handle(started.hThread));
        Ok(OwnedHandle::from_raw_handle(started.hProcess))
    }
}

/// SIECode's own environment, and what tells programs which terminal they are in.
fn environment() -> Vec<u16> {
    const TERMINAL: [(&str, &str); 3] = [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "SIECode"),
    ];
    let own = std::env::vars_os().filter(|(name, _)| {
        !TERMINAL
            .iter()
            .any(|(ours, _)| name.eq_ignore_ascii_case(ours))
    });
    let ours = TERMINAL.map(|(name, value)| (OsString::from(name), OsString::from(value)));
    let mut block = Vec::new();
    for (name, value) in own.chain(ours) {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide().chain([0]));
    }
    block.push(0);
    block
}
