// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::executable;
use std::path::Path;
use std::process::{Command, ExitStatus};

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

fn commands(project: &Path) -> Result<impl Iterator<Item = (&'static str, Command)> + '_, String> {
    let git = executable("git", None)?;
    Ok(VIEWS.into_iter().map(move |(label, args)| {
        let mut command = Command::new(&git);
        command
            .current_dir(project)
            .args([
                "--no-optional-locks",
                "--no-pager",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args);
        (label, command)
    }))
}

pub fn print(project: &Path) -> Result<ExitStatus, String> {
    let mut last = None;
    for (_, mut command) in commands(project)? {
        let status = command
            .status()
            .map_err(|error| format!("could not start Git: {error}"))?;
        if !status.success() {
            return Ok(status);
        }
        last = Some(status);
    }
    Ok(last.expect("at least one Git view"))
}
