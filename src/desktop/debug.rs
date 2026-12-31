// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Saving the open conversation and its logs, for analysing what went wrong.
use super::chat::Body;
use super::{Output, Provider, Workspace};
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
    let mut packed: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|(file, text)| ((*file).to_owned(), text.clone().into_bytes()))
        .collect();
    let logs = [
        (
            project.join(".siecode/debug/agent-traffic.log"),
            "agent-traffic.log",
        ),
        (project.join(crate::memory::FEEDBACK), "siecode-feedback.md"),
        (project.join(crate::edit_check::LOG), "edit-check.log"),
    ];
    let logs = logs.into_iter().filter(|(log, _)| log.is_file());
    let logs = logs.map(|(log, name)| (log, name.to_owned()));
    let sessions = agent_logs(provider, session).into_iter().map(|log| {
        let name = log.file_name().unwrap_or_default().to_string_lossy();
        (log.clone(), name.into_owned())
    });
    for (log, name) in logs.chain(sessions) {
        let content = std::fs::read(&log)
            .map_err(|error| format!("Cannot copy {}: {error}", log.display()))?;
        packed.push((name, content));
    }
    let zip = desktop(project).join(format!("{name}.zip"));
    if let Some(parent) = zip.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    crate::safe_save::save(&zip, &super::zip::pack(&packed)?)
        .map_err(|error| format!("Could not write the zip: {error}"))?;
    Ok(zip)
}

/// The agent's own record of the conversation: Claude Code's session file, or Codex's
/// rollout.
fn agent_logs(provider: Provider, session: &str) -> Vec<PathBuf> {
    let Some(home) = std::env::home_dir() else {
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

/// The user's Desktop, or else the project's debug folder.
fn desktop(project: &Path) -> PathBuf {
    crate::platform::desktops()
        .into_iter()
        .find(|folder| folder.is_dir())
        .unwrap_or_else(|| project.join(".siecode/debug"))
}

fn date() -> String {
    let now = crate::platform::local_time();
    format!("{:04}{:02}{:02}", now.year, now.month, now.day)
}
