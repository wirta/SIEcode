// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Saving the open conversation and its logs, for analysing what went wrong.
use super::chat::Body;
use super::{Output, Provider, Workspace};
use crate::agent_process;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

impl Workspace {
    /// Save the conversation, the activity, the recorded agent traffic and the agent's own
    /// session log as a zip on the Desktop.
    pub(super) fn export_debug(&mut self, ctx: &egui::Context) {
        let files = vec![
            ("conversation.md", self.conversation_text()),
            ("activity.txt", self.activity_text()),
            ("info.json", self.info()),
        ];
        let (provider, session) = (self.chat.provider, self.chat.session.clone());
        self.start(ctx, "Saving the session", false, move |project, _, _| {
            save(project, provider, &session, &files).map(Output::Saved)
        });
    }

    fn conversation_text(&self) -> String {
        let mut text = String::new();
        for message in &self.chat.messages {
            let time = message.time();
            let _ = match &message.body {
                Body::User(said, pictures) => {
                    let _ = write!(text, "## YOU {time}\n\n{said}\n\n");
                    for picture in pictures {
                        let _ = writeln!(text, "![image]({})\n", picture.path.display());
                    }
                    Ok(())
                }
                Body::Text(said) => write!(text, "## AGENT {time}\n\n{said}\n\n"),
                Body::Step {
                    name,
                    reference,
                    arguments,
                    result,
                    ..
                } => write!(
                    text,
                    "> {name} {reference}  ({time})\n```\n{arguments}\n```\nRESULT\n```\n{result}\n```\n\n"
                ),
                Body::Note(note) => write!(text, "-- {note}\n\n"),
                Body::Error(error) => write!(text, "## ERROR {time}\n\n{error}\n\n"),
            };
        }
        if !self.chat.live.text.is_empty() {
            let _ = write!(text, "## STREAMING\n\n{}\n", self.chat.live.text);
        }
        text
    }

    fn activity_text(&self) -> String {
        let mut text = String::new();
        for entry in &self.activity {
            let _ = writeln!(text, "{} {} {}", entry.time, entry.glyph, entry.text);
            for line in entry.detail.lines() {
                let _ = writeln!(text, "    {line}");
            }
        }
        text
    }

    fn info(&self) -> String {
        let server = self.server.as_ref();
        let server = server.map(|pane| pane.terminal.state().screen.output());
        let info = serde_json::json!({
            "siecode": env!("CARGO_PKG_VERSION"),
            "provider": self.chat.provider.key(),
            "session": self.chat.session,
            "project": self.project,
            "working": self.chat.work.is_some(),
            "doing": self.chat.doing,
            "background_tasks": self.chat.overview.background_names(),
            "context": self.chat.context.map(|context| serde_json::json!({
                "tokens": context.tokens,
                "budget": context.budget,
                "compactions": context.compactions,
            })),
            "settings": self.preferences.model,
            "server_output_tail": tail(&server.unwrap_or_default(), 20_000),
            "command_output_tail": tail(&self.chat.output, 20_000),
        });
        serde_json::to_string_pretty(&info).unwrap_or_default()
    }
}

fn tail(text: &str, limit: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(limit))..]
}

/// Write the files and the logs that belong to the conversation into one zip.
fn save(
    project: &Path,
    provider: Provider,
    session: &str,
    files: &[(&str, String)],
) -> Result<PathBuf, String> {
    let stamp = super::clock().replace(':', "");
    let name = format!("siecode-session-{}-{stamp}", date());
    let folder = std::env::temp_dir().join(&name);
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let written = (|| {
        for (file, text) in files {
            std::fs::write(folder.join(file), text).map_err(|error| error.to_string())?;
        }
        let traffic = project.join(".siecode/debug/agent-traffic.log");
        if traffic.is_file() {
            copy(&traffic, &folder.join("agent-traffic.log"))?;
        }
        let feedback = project.join(crate::memory::FEEDBACK);
        if feedback.is_file() {
            copy(&feedback, &folder.join("siecode-feedback.md"))?;
        }
        let checks = project.join(crate::edit_check::LOG);
        if checks.is_file() {
            copy(&checks, &folder.join("edit-check.log"))?;
        }
        for log in agent_logs(provider, session) {
            let file = log.file_name().unwrap_or_default();
            copy(&log, &folder.join(file))?;
        }
        let zip = desktop(project).join(format!("{name}.zip"));
        zip_folder(&folder, &zip)?;
        Ok(zip)
    })();
    let _ = std::fs::remove_dir_all(&folder);
    written
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|error| format!("Cannot copy {}: {error}", from.display()))
}

/// The agent's own record of the conversation: Claude Code's session file, or Codex's
/// rollout.
fn agent_logs(provider: Provider, session: &str) -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        return Vec::new();
    };
    if session.is_empty() {
        return Vec::new();
    }
    match provider {
        Provider::Claude => {
            let projects = std::fs::read_dir(home.join(".claude/projects"));
            projects
                .into_iter()
                .flatten()
                .flatten()
                .map(|folder| folder.path().join(format!("{session}.jsonl")))
                .filter(|file| file.is_file())
                .collect()
        }
        Provider::Codex => {
            let mut found = Vec::new();
            let mut folders = vec![home.join(".codex/sessions")];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        folders.push(path);
                    } else if entry.file_name().to_string_lossy().contains(session) {
                        found.push(path);
                    }
                }
            }
            found
        }
        Provider::Local => Vec::new(),
    }
}

/// The user's Desktop, also when OneDrive keeps it, or else the project's debug folder.
fn desktop(project: &Path) -> PathBuf {
    ["USERPROFILE", "OneDrive"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|root| PathBuf::from(root).join("Desktop"))
        .find(|folder| folder.is_dir())
        .unwrap_or_else(|| project.join(".siecode/debug"))
}

fn zip_folder(folder: &Path, zip: &Path) -> Result<(), String> {
    if let Some(parent) = zip.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let pack =
        "Compress-Archive -LiteralPath $env:SIECODE_FROM -DestinationPath $env:SIECODE_TO -Force";
    let status = agent_process::script(pack)
        .env("SIECODE_FROM", folder)
        .env("SIECODE_TO", zip)
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() && zip.is_file() {
        Ok(())
    } else {
        Err("Could not write the zip.".into())
    }
}

fn date() -> String {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
    let mut now = SYSTEMTIME::default();
    // SAFETY: the call only writes the structure it is given.
    unsafe { GetLocalTime(&mut now) };
    format!("{:04}{:02}{:02}", now.wYear, now.wMonth, now.wDay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_packed_and_a_missing_one_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("It's a session");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("info.json"), "{}").unwrap();
        let zip = root.path().join("saved/session.zip");
        assert_eq!(zip_folder(&folder, &zip), Ok(()));
        assert!(std::fs::read(&zip).unwrap().starts_with(b"PK"));
        assert!(zip_folder(&root.path().join("missing"), &zip).is_err());
    }
}
