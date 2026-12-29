// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::executable;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

const VIEWS: [(&str, &[&str]); 3] = [
    (
        "Git status",
        &["status", "--short", "--untracked-files=all"],
    ),
    (
        "Index",
        &["diff", "--no-ext-diff", "--no-textconv", "--cached"],
    ),
    ("Working tree", &["diff", "--no-ext-diff", "--no-textconv"]),
];

/// Git in the project's folder, set to only read: it takes no locks and starts no program that
/// the repository's settings name.
fn git(project: &Path) -> Result<Command, String> {
    let mut command = Command::new(executable("git", None)?);
    command.current_dir(project).args([
        "--no-optional-locks",
        "--no-pager",
        "-c",
        "core.fsmonitor=false",
    ]);
    Ok(command)
}

/// What Git answers without showing a window. None when it fails or is not installed.
pub fn ask(project: &Path, question: &[&str]) -> Option<String> {
    let mut command = git(project).ok()?;
    command.args(question).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let output = command.output().ok()?;
    let answer = String::from_utf8_lossy(&output.stdout).into_owned();
    output.status.success().then_some(answer)
}

pub fn print(project: &Path) -> Result<ExitStatus, String> {
    let mut last = None;
    for (_, args) in VIEWS {
        let status = git(project)?
            .args(args)
            .status()
            .map_err(|error| format!("could not start Git: {error}"))?;
        if !status.success() {
            return Ok(status);
        }
        last = Some(status);
    }
    Ok(last.expect("at least one Git view"))
}
