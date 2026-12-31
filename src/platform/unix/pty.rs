// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! A program in a terminal of its own that no window shows: a pseudo-terminal. The program sees an
//! ordinary terminal, so full-screen programs and single key presses work. SIECode gets what it
//! writes as text with escape sequences, and sends it keys the same way. It ends with SIECode,
//! and with everything it started.
use super::process::{Job, apart};
use std::ffi::{CStr, OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{Error, Read, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const LAST_OUTPUT: Duration = Duration::from_millis(60);
/// How long a shell may take to save its history when its terminal closes.
const GOODBYE: Duration = Duration::from_millis(300);

/// What makes the shell draw its prompt again after a new width. Bash does so by itself.
pub const DRAW_PROMPT: &[u8] = b"";

/// The size of a terminal in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

/// The shell of a terminal, as a command line. The user's own settings are read before the hook.
pub fn shell() -> Result<OsString> {
    const HOOK: &str = include_str!("hook.bash");
    let folder = crate::model_settings::app_folder().map_err(Error::other)?;
    std::fs::create_dir_all(&folder)?;
    let file = folder.join("hook.bash");
    if std::fs::read(&file).ok().as_deref() != Some(HOOK.as_bytes()) {
        crate::safe_save::save(&file, HOOK.as_bytes())?;
    }
    let file = super::process::quoted(&file.to_string_lossy());
    Ok(format!("bash --rcfile {file} -i").into())
}

pub struct Pty {
    job: Job,
    /// Closed when the program has ended.
    ended: Mutex<Receiver<()>>,
    terminal: File,
    input: mpsc::Sender<Vec<u8>>,
}

impl Drop for Pty {
    fn drop(&mut self) {
        // The shell saves its history. What does not end by itself is ended with the job.
        self.job.hang_up();
        let ended = self.ended.lock().expect("terminal end lock");
        let _ = ended.recv_timeout(GOODBYE);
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
        let (terminal, inside) = open()?;
        set_size(&terminal, size)?;
        // The shell that reads the line becomes the program.
        let mut line = OsString::from("exec ");
        line.push(command);
        let mut process = Command::new("/bin/sh");
        process
            .arg("-c")
            .arg(line)
            .current_dir(folder)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "SIECode")
            // Those of the terminal that SIECode itself was started from.
            .env_remove("COLUMNS")
            .env_remove("LINES")
            .stdin(inside.try_clone()?)
            .stdout(inside.try_clone()?)
            .stderr(inside);
        apart(&mut process);
        // SAFETY: signal and ioctl may be called between fork and exec. The ioctl makes the
        // terminal the one that the new session belongs to, so that Ctrl+C reaches its programs.
        // They would ignore it where SIECode was started in the background of a script.
        unsafe {
            process.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                libc::signal(libc::SIGQUIT, libc::SIG_DFL);
                match libc::ioctl(0, libc::TIOCSCTTY as _, 0) {
                    -1 => Err(Error::last_os_error()),
                    _ => Ok(()),
                }
            });
        }
        let mut child = process.spawn()?;
        // It has SIECode's copies of the terminal's inside, which would keep the output open.
        drop(process);
        let job = Job::of(&mut child).map_err(Error::other)?;

        let (sender, queued) = mpsc::channel::<Vec<u8>>();
        let mut input = terminal.try_clone()?;
        std::thread::spawn(move || {
            while let Ok(bytes) = queued.recv() {
                if input.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        let answers = sender.clone();
        let mut output = terminal.try_clone()?;
        std::thread::spawn(move || {
            let mut buffer = [0; 16 * 1024];
            // Linux tells the end as an error.
            while let Ok(count @ 1..) = output.read(&mut buffer) {
                let answer = hear(&buffer[..count]);
                if !answer.is_empty() {
                    let _ = answers.send(answer);
                }
            }
        });
        let (open, closed) = mpsc::channel();
        std::thread::spawn(move || {
            let code = child.wait().map_or(1, |status| {
                let signal = status.signal().unwrap_or_default();
                status.code().unwrap_or(128 + signal)
            });
            drop(open);
            // The last output may still be on its way.
            std::thread::sleep(LAST_OUTPUT);
            ended(code);
        });
        Ok(Self {
            job,
            ended: Mutex::new(closed),
            terminal,
            input: sender,
        })
    }

    /// Give the program input, as a terminal sends it.
    pub fn send(&self, bytes: impl Into<Vec<u8>>) {
        // Once the terminal is gone nobody reads it, and the owner hears that the program ended.
        let _ = self.input.send(bytes.into());
    }

    /// The way to the program's input, for another thread.
    pub fn input(&self) -> mpsc::Sender<Vec<u8>> {
        self.input.clone()
    }

    pub fn resize(&self, size: Size) -> Result<()> {
        set_size(&self.terminal, size)
    }
}

/// A new terminal: SIECode's end of it, and the one inside, which the program gets. Neither is
/// passed on to other programs.
fn open() -> Result<(File, File)> {
    // The name comes in memory that the system uses again for the next.
    static NAME: Mutex<()> = Mutex::new(());
    // SAFETY: the calls take the number of an open file. The name is read before it changes.
    unsafe {
        let number = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
        if number < 0 {
            return Err(Error::last_os_error());
        }
        let terminal = File::from_raw_fd(number);
        if libc::grantpt(number) != 0 || libc::unlockpt(number) != 0 {
            return Err(Error::last_os_error());
        }
        let _own = NAME.lock().expect("terminal name lock");
        let name = libc::ptsname(number);
        if name.is_null() {
            return Err(Error::last_os_error());
        }
        let name = OsStr::from_bytes(CStr::from_ptr(name).to_bytes());
        let mut options = OpenOptions::new();
        options.read(true).write(true).custom_flags(libc::O_NOCTTY);
        Ok((terminal, options.open(name)?))
    }
}

/// Tell the size. The program in the terminal hears of a new one.
fn set_size(terminal: &File, size: Size) -> Result<()> {
    let size = libc::winsize {
        ws_row: size.rows,
        ws_col: size.columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the file is open, and the call only reads the size.
    match unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSWINSZ, &size) } {
        -1 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}
