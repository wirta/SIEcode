// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What `siecode hook` answers Claude Code, which runs it after each edit and command and when
//! it has compacted the conversation. Any failure says nothing, so the hook never stands in
//! the way of the agent.

use crate::edit_check::{self, Changed};
use crate::{brief, file_review};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// The answer to an event, for standard output: context for the agent. `event` is what Claude
/// Code sends on standard input. `started` is the folder Claude Code started in, which it names
/// in `CLAUDE_PROJECT_DIR`: the event names only the current folder, which a `cd` may have
/// moved into the project's subfolder.
pub fn answer(event: &str, started: Option<&Path>) -> Option<String> {
    let event: Value = serde_json::from_str(event).ok()?;
    let name = event["hook_event_name"].as_str()?;
    let project = match started {
        Some(started) => started,
        None => Path::new(event["cwd"].as_str()?),
    };
    let session = event["session_id"].as_str().unwrap_or_default();
    let tool = event["tool_name"].as_str().unwrap_or_default();
    let context = match (name, tool) {
        ("PostToolUse", "Edit" | "MultiEdit" | "Write") => edited(project, tool, &event)?,
        // A command that failed may have changed files before it did.
        ("PostToolUse" | "PostToolUseFailure", "Bash" | "PowerShell") => {
            // One left to run in the background has hardly begun.
            if event["tool_input"]["run_in_background"] == true {
                return None;
            }
            let command = event["tool_input"]["command"].as_str()?;
            let failed = name == "PostToolUseFailure" && event["is_interrupt"] != true;
            let output = match failed {
                true => event["error"].as_str().unwrap_or_default().to_owned(),
                false => ["stdout", "stderr"]
                    .map(|part| event["tool_response"][part].as_str().unwrap_or_default())
                    .join("\n"),
            };
            brief::ended(project, session, command, failed, &output);
            let ran = Duration::from_millis(event["duration_ms"].as_u64()?);
            edit_check::after_command(project, tool, command, ran)?
        }
        ("SessionStart", _) if event["source"] == "compact" => brief::tell(project, session)?,
        _ => return None,
    };
    Some(
        json!({"hookSpecificOutput": {"hookEventName": name, "additionalContext": context}})
            .to_string(),
    )
}

/// The notice after an edit that Claude Code tells about.
fn edited(project: &Path, tool: &str, event: &Value) -> Option<String> {
    let file = event["tool_input"]["file_path"].as_str()?;
    let name = file_review::project_relative(project, file).ok()?;
    let after = file_review::read_lossy(project, &name).ok()?;
    let original = event["tool_response"]["originalFile"].as_str();
    // Claude Code reports the text with "\n" line ends where the file keeps "\r\n". Unless
    // both texts end lines alike, every line would differ. Line numbers stay the same.
    let after = if original.is_none_or(|text| !text.contains('\r')) && after.contains("\r\n") {
        after.replace("\r\n", "\n")
    } else {
        after
    };
    // A new file has no earlier text, and nothing can have named it yet.
    let before = match original {
        Some(before) => before.to_owned(),
        None => undo(&after, &event["tool_input"])?,
    };
    let file = Changed {
        path: name,
        before,
        after,
    };
    edit_check::after_edit(project, tool, &[file])
}

/// The text before one replacement, for a client that sends only the replaced text.
fn undo(after: &str, input: &Value) -> Option<String> {
    let (old, new) = (input["old_string"].as_str()?, input["new_string"].as_str()?);
    if new.is_empty() || !after.contains(new) {
        return None;
    }
    Some(if input["replace_all"] == true {
        after.replace(new, old)
    } else {
        after.replacen(new, old, 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_client_without_the_original_file_is_undone_once() {
        let input = json!({"old_string": "fn a() {}", "new_string": "fn b() {}"});
        assert_eq!(
            undo("fn b() {}\nfn b() {}\n", &input).as_deref(),
            Some("fn a() {}\nfn b() {}\n")
        );
        let all = json!({"old_string": "x", "new_string": "y", "replace_all": true});
        assert_eq!(undo("y y", &all).as_deref(), Some("x x"));
        let deleted = json!({"old_string": "fn a() {}", "new_string": ""});
        assert_eq!(undo("", &deleted), None);
    }
}
