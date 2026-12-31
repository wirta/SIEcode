// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Programs that SIECode starts.
use std::process::{Child, Command};

/// Keep the program from opening a window for its output. Only Windows does that.
pub fn hidden(command: &mut Command) -> &mut Command {
    command
}

/// A command line for the system's shell.
pub fn shell(command: &str) -> Command {
    let mut process = Command::new("/bin/sh");
    process.args(["-c", command]);
    process
}

/// A script of several lines, passed as one argument so that no file is needed.
pub fn script(text: &str) -> Command {
    shell(text)
}

/// End what a program that still runs has started. Not done yet: only the program itself ends.
pub fn end_descendants(_: &Child) {}

/// Holds a program and all that it starts. It does not end them yet.
pub struct Job;

impl Job {
    pub fn of(_: &mut Child) -> Result<Self, String> {
        Ok(Self)
    }

    /// End what still runs.
    pub fn end(self) {}
}
