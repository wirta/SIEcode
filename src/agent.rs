// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::model_settings::ModelSettings;
use crate::tool_servers::{self, ToolServer};
use crate::{agent_process, executable, file_review};
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};

pub enum Agent {
    Codex,
    Claude,
    Local,
}

pub enum Session {
    New,
    Last,
    Resume(OsString),
}

pub struct Inspection {
    pub answer: String,
    pub session: Option<String>,
}

impl Inspection {
    pub fn display(&self) -> String {
        match &self.session {
            Some(id) => format!("Session: {id}\n\n{}", self.answer),
            None => self.answer.clone(),
        }
    }
}

/// Whether an agent's client is ready to use.
pub struct Setup {
    /// The program, when it was found.
    pub program: Option<std::path::PathBuf>,
    pub version: String,
    pub signed_in: bool,
    /// Why the program was not found or could not tell its state.
    pub problem: String,
}

impl Agent {
    /// The client's official installer, run in PowerShell.
    pub fn installer(&self) -> &'static str {
        match self {
            Self::Claude => "irm https://claude.ai/install.ps1 | iex",
            Self::Codex | Self::Local => "irm https://chatgpt.com/codex/install.ps1 | iex",
        }
    }

    /// Find the client and ask it its version and whether it is signed in. It takes a few
    /// seconds, so call it outside the UI thread.
    pub fn setup(&self) -> Setup {
        let program = match self.executable() {
            Ok(command) => std::path::PathBuf::from(command.get_program()),
            Err(problem) => {
                return Setup {
                    program: None,
                    version: String::new(),
                    signed_in: false,
                    problem,
                };
            }
        };
        let ask = |arguments: &[&str]| {
            agent_process::hidden(&mut Command::new(&program))
                .args(arguments)
                .output()
                .map(|output| {
                    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                    text.push_str(&String::from_utf8_lossy(&output.stderr));
                    (output.status.success(), text)
                })
        };
        let version = ask(&["--version"])
            .map(|(_, text)| text.lines().next().unwrap_or_default().trim().to_owned())
            .unwrap_or_default();
        let status = match self {
            Self::Claude => ask(&["auth", "status", "--json"]),
            Self::Codex | Self::Local => ask(&["login", "status"]),
        };
        let (signed_in, problem) = match status {
            Ok((success, text)) => {
                let signed_in = match self {
                    Self::Claude => serde_json::from_str::<Value>(&text)
                        .is_ok_and(|status| status["loggedIn"] == true),
                    Self::Codex | Self::Local => success && text.contains("Logged in"),
                };
                (signed_in, String::new())
            }
            Err(error) => (false, error.to_string()),
        };
        Setup {
            program: Some(program),
            version,
            signed_in,
            problem,
        }
    }

    #[cfg(windows)]
    /// Open a console that runs the official installer.
    pub fn open_installer(&self) -> Result<(), String> {
        let mut command = Command::new("powershell.exe");
        command
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-NoExit",
                "-Command",
            ])
            .arg(self.installer());
        in_own_console(command).map_err(|error| format!("The installer did not start: {error}"))
    }

    #[cfg(windows)]
    /// Open a console where the user signs in to the client.
    pub fn open_sign_in(&self) -> Result<(), String> {
        let mut command = self.executable()?;
        match self {
            Self::Claude => command.args(["auth", "login"]),
            Self::Codex | Self::Local => command.arg("login"),
        };
        in_own_console(command).map_err(|error| format!("The sign-in did not start: {error}"))
    }

    /// Set the agent up for SIECode: offer it the project map and the user's terminals as an MCP
    /// server. The map only reads, and for the terminals the window asks the user, so the agent
    /// itself never has to. `terminals` is its way to the window that has them. `servers` are the
    /// user's own, whose tools the agent asks about. Claude Code also gets [`claude_settings`].
    pub(crate) fn prepare(
        &self,
        command: &mut Command,
        project: &Path,
        terminals: Option<&str>,
        servers: &[ToolServer],
    ) -> Result<(), String> {
        let program = std::env::current_exe()
            .map_err(|error| format!("Cannot find SIECode itself: {error}"))?;
        self.prepare_with(command, project, &program, terminals, servers);
        Ok(())
    }

    /// As [`prepare`](Self::prepare), with `program` serving the map. A test's own program
    /// cannot.
    pub(crate) fn prepare_with(
        &self,
        command: &mut Command,
        project: &Path,
        program: &Path,
        terminals: Option<&str>,
        servers: &[ToolServer],
    ) {
        let mut instructions = crate::mcp::instructions(project);
        if terminals.is_some() {
            instructions = format!("{instructions} {}", crate::mcp::TERMINAL_INSTRUCTIONS);
        }
        let (program, project) = (program.to_string_lossy(), project.to_string_lossy());
        let set_up = match self {
            Self::Claude => claude_arguments,
            Self::Codex | Self::Local => codex_arguments,
        };
        set_up(
            command,
            &project,
            &program,
            &instructions,
            terminals,
            servers,
        );
    }

    pub(crate) fn executable(&self) -> Result<Command, String> {
        let (name, setting) = match self {
            Self::Codex | Self::Local => ("codex", "SIECODE_CODEX"),
            Self::Claude => ("claude", "SIECODE_CLAUDE"),
        };
        Ok(Command::new(executable(name, Some(setting))?))
    }

    pub fn inspect(
        self,
        project: &Path,
        session: Session,
        prompt: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Inspection, String> {
        if let Session::Resume(id) = &session
            && (id.is_empty() || id.as_encoded_bytes().starts_with(b"-"))
        {
            return Err("Invalid agent session ID or name".into());
        }
        if prompt.len() > 32 * 1024 {
            return Err("The inspection prompt exceeds 32 KiB".into());
        }
        let mut command = self.executable()?;
        self.prepare(&mut command, project, None, &[])?;
        match self {
            Self::Codex | Self::Local => {
                command.args([
                    "exec",
                    "--sandbox",
                    "read-only",
                    "--json",
                    "--skip-git-repo-check",
                ]);
                if matches!(self, Self::Local) {
                    command.arg("--oss");
                }
                match session {
                    Session::New => {}
                    Session::Last => {
                        command.args(["resume", "--last"]);
                    }
                    Session::Resume(id) => {
                        command.arg("resume").arg(id);
                    }
                }
                command.arg("-");
            }
            Self::Claude => {
                command.args([
                    "--print",
                    "--output-format",
                    "json",
                    "--permission-mode",
                    "plan",
                    "--tools",
                    "Read,Glob,Grep",
                    "--strict-mcp-config",
                ]);
                match session {
                    Session::New => {}
                    Session::Last => {
                        command.arg("--continue");
                    }
                    Session::Resume(id) => {
                        command.arg("--resume").arg(id);
                    }
                }
            }
        }
        let (status, output) = agent_process::capture(command, project, prompt, cancel)?;
        let text = String::from_utf8_lossy(&output);
        if matches!(self, Self::Claude) {
            let response: Value = serde_json::from_str(&text)
                .map_err(|_| format!("Claude Code did not return a JSON result ({status})"))?;
            let result = response["result"].as_str().unwrap_or_default();
            if !status.success() || response["is_error"] == true {
                return Err(format!("Claude Code failed ({status}): {result}"));
            }
            return Ok(Inspection {
                answer: result.into(),
                session: response["session_id"].as_str().map(str::to_owned),
            });
        }
        let mut session_id = None;
        let mut answers = Vec::new();
        let mut errors = Vec::new();
        for event in text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            match event["type"].as_str() {
                Some("thread.started") => {
                    session_id = event["thread_id"].as_str().map(str::to_owned)
                }
                Some("item.completed") if event["item"]["type"] == "agent_message" => {
                    if let Some(answer) = event["item"]["text"].as_str() {
                        answers.push(answer.to_owned());
                    }
                }
                Some("turn.failed" | "error") => {
                    if let Some(error) = event
                        .pointer("/error/message")
                        .or_else(|| event.get("message"))
                        .and_then(Value::as_str)
                    {
                        errors.push(error.to_owned());
                    }
                }
                _ => {}
            }
        }
        if !status.success() || answers.is_empty() {
            return Err(format!(
                "Codex returned no successful result ({status}): {}",
                errors.join("\n")
            ));
        }
        Ok(Inspection {
            answer: answers.join("\n\n"),
            session: session_id,
        })
    }

    pub fn propose(
        self,
        project: &Path,
        session: Session,
        paths: &[&str],
        request: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<String, String> {
        if paths.is_empty() || paths.len() > 16 {
            return Err("Choose between one and sixteen project files".into());
        }
        let mut snapshots = std::collections::BTreeMap::new();
        for &path in paths {
            if snapshots
                .keys()
                .any(|name: &&str| name.eq_ignore_ascii_case(path))
            {
                return Err(format!("File listed more than once: {path}"));
            }
            snapshots.insert(path, file_review::snapshot(project, path)?);
        }
        let target = serde_json::to_string(paths).map_err(|error| error.to_string())?;
        let format = if paths.len() == 1 {
            "Return a JSON object with a single key, \"content\", containing the complete replacement text."
        } else {
            "Return a JSON object with a \"files\" array of objects containing \"path\" and \"content\". Only use the listed paths. Include the complete replacement text for each changed file."
        };
        let prompt = format!(
            "Inspect the project and prepare edits for these project-relative UTF-8 files: {target}.\n{format}\n\
             The app will display your proposal for approval. Do not write files yourself.\n\nUser request:\n{request}"
        );
        let result = self.inspect(project, session, &prompt, cancel)?;
        let raw = result.answer.trim();
        let raw = raw
            .strip_prefix("```json")
            .and_then(|text| text.strip_suffix("```"))
            .unwrap_or(raw)
            .trim();
        let payload: Value = serde_json::from_str(raw)
            .map_err(|error| format!("The agent did not return a valid file proposal: {error}"))?;
        let mut proposals = Vec::new();
        if paths.len() == 1 {
            let path = paths[0];
            let content = payload["content"]
                .as_str()
                .ok_or("Agent response omitted the proposal content")?;
            proposals.push((path, content, Some(snapshots[path].as_str())));
        } else {
            let files = payload["files"]
                .as_array()
                .ok_or("Agent response omitted the files array")?;
            if files.is_empty() || files.len() > paths.len() {
                return Err("Invalid number of files in the agent proposal".into());
            }
            for file in files {
                let path = file["path"]
                    .as_str()
                    .ok_or("Agent response omitted a file path")?;
                let base = snapshots
                    .get(path)
                    .ok_or_else(|| format!("Agent proposed an unselected file: {path}"))?;
                let content = file["content"]
                    .as_str()
                    .ok_or("Agent response omitted a replacement")?;
                proposals.push((path, content, Some(base.as_str())));
            }
        }
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            return Err("Agent request cancelled.".into());
        }
        let answer = file_review::propose_batch(project, &proposals)?;
        Ok(Inspection {
            answer,
            session: result.session,
        }
        .display())
    }

    pub fn run(
        self,
        project: &Path,
        session: Session,
        prompt: Option<&OsStr>,
    ) -> Result<ExitStatus, String> {
        self.command(project, session, prompt)?
            .status()
            .map_err(|error| format!("could not start agent: {error}"))
    }

    #[cfg(windows)]
    pub fn open_console(
        self,
        project: &Path,
        session: Session,
        prompt: Option<&OsStr>,
    ) -> Result<(), String> {
        in_own_console(self.command(project, session, prompt)?)
            .map_err(|error| format!("The agent did not start: {error}"))
    }

    fn command(
        self,
        project: &Path,
        session: Session,
        prompt: Option<&OsStr>,
    ) -> Result<Command, String> {
        if let Session::Resume(id) = &session
            && (id.is_empty() || id.as_encoded_bytes().starts_with(b"-"))
        {
            return Err("Invalid agent session ID or name".into());
        }
        if matches!(self, Self::Codex | Self::Local)
            && matches!(session, Session::Last)
            && prompt.is_some()
        {
            return Err("use --resume ID to give Codex a follow-up prompt at launch".into());
        }
        let mut command = self.executable()?;
        let servers = tool_servers::chosen(&ModelSettings::current()?, project);
        self.prepare(&mut command, project, None, &servers)?;
        command.current_dir(project);
        match (&self, session) {
            (Self::Codex | Self::Local, Session::New) => {}
            (Self::Codex | Self::Local, Session::Last) => {
                command.args(["resume", "--last"]);
            }
            (Self::Codex | Self::Local, Session::Resume(id)) => {
                command.arg("resume").arg(id);
            }
            (Self::Claude, session) => {
                command.args(["--permission-mode", "default"]);
                match session {
                    Session::New => {}
                    Session::Last => {
                        command.arg("--continue");
                    }
                    Session::Resume(id) => {
                        command.arg("--resume").arg(id);
                    }
                }
            }
        }
        if matches!(self, Self::Local) {
            command.arg("--oss");
        }
        if let Some(prompt) = prompt {
            command.arg("--").arg(prompt);
        }
        Ok(command)
    }
}

/// Start the command in a console window of its own, which the user works in.
#[cfg(windows)]
fn in_own_console(mut command: Command) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x00000010); // CREATE_NEW_CONSOLE
    command.spawn().map(|_| ())
}

/// Give Claude Code the map, the terminals, the user's own servers and the instructions.
fn claude_arguments(
    command: &mut Command,
    project: &str,
    program: &str,
    instructions: &str,
    terminals: Option<&str>,
    servers: &[ToolServer],
) {
    let mut environment = json!({"SIECODE_PROMPT_ATTACHED": "1"});
    if let Some(way) = terminals {
        environment[crate::mcp::TERMINALS] = way.into();
    }
    let mut all = json!({"siecode": {
        "type": "stdio",
        "command": program,
        "args": ["mcp", "--project", project],
        "env": environment,
    }});
    let mut off = Vec::new();
    for server in servers {
        let words = server.words();
        all[&server.name] = json!({
            "type": "stdio", "command": words[0], "args": words[1..],
        });
        let tools = server.without.iter();
        off.extend(tools.map(|tool| tool_servers::tool_name(&server.name, tool)));
    }
    if !servers.is_empty() {
        command.env("MCP_TIMEOUT", tool_servers::START.as_millis().to_string());
    }
    if !off.is_empty() {
        command.arg(format!("--disallowedTools={}", off.join(",")));
    }
    let all = json!({"mcpServers": all});
    command
        .arg(format!("--settings={}", claude_settings(program)))
        .arg(format!("--mcp-config={all}"))
        .arg("--allowedTools=mcp__siecode__map,mcp__siecode__terminal")
        .arg(format!("--append-system-prompt={instructions}"));
}

/// The same for Codex, as values of its settings.
fn codex_arguments(
    command: &mut Command,
    project: &str,
    program: &str,
    instructions: &str,
    terminals: Option<&str>,
    servers: &[ToolServer],
) {
    // Codex reads these JSON values as TOML's own.
    let mut set = |key: &str, value: Value| {
        command.arg("-c").arg(format!("{key}={value}"));
    };
    set("mcp_servers.siecode.command", json!(program));
    let arguments = json!(["mcp", "--project", project]);
    set("mcp_servers.siecode.args", arguments);
    let environment = "mcp_servers.siecode.env";
    set(
        &format!("{environment}.SIECODE_PROMPT_ATTACHED"),
        json!("1"),
    );
    if let Some(way) = terminals {
        set(
            &format!("{environment}.{}", crate::mcp::TERMINALS),
            json!(way),
        );
    }
    let approval = "mcp_servers.siecode.tools.terminal.approval_mode";
    set(approval, json!("approve"));
    // The user may take long to answer, or be away.
    set("mcp_servers.siecode.tool_timeout_sec", json!(86400));
    // Codex does not pass an MCP server's instructions to the model, and without them it searches
    // with rg and never asks the map.
    set("developer_instructions", json!(instructions));
    for server in servers {
        let words = server.words();
        for (key, value) in [
            ("command", json!(words[0])),
            ("args", json!(words[1..])),
            ("disabled_tools", json!(server.without)),
            ("startup_timeout_sec", json!(tool_servers::START.as_secs())),
            ("tool_timeout_sec", json!(tool_servers::CALL.as_secs())),
        ] {
            set(&format!("mcp_servers.{}.{key}", server.name), value);
        }
    }
}

/// Settings every Claude Code session gets from SIECode: no credit for Claude in commits and
/// pull requests, and `siecode hook` after each edit and command, which tells the agent what
/// still names a definition it removed, and after a compaction, where the work stands. SIECode
/// starts Claude Code without the user's own settings files, so a preference kept there does not
/// reach it. `includeCoAuthoredBy` is the older name of the setting.
pub fn claude_settings(program: &str) -> String {
    let mut settings = json!({
        "attribution": {"commit": "", "pr": ""},
        "includeCoAuthoredBy": false,
    });
    // Claude Code runs a hook through a shell, which would expand these characters.
    if !program.contains(['"', '$', '`', '%', '!']) {
        let command = format!("\"{}\" hook", program.replace('\\', "/"));
        let on = |tools: &str| {
            json!([{
                "matcher": tools,
                "hooks": [{"type": "command", "command": command, "timeout": 30}],
            }])
        };
        settings["hooks"] = json!({
            "PostToolUse": on("Edit|MultiEdit|Write|Bash|PowerShell"),
            // A command that fails may have changed files before it did.
            "PostToolUseFailure": on("Bash|PowerShell"),
            // The summary of a compacted conversation may have lost where the work stands.
            "SessionStart": on("compact"),
        });
    }
    settings.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blender() -> ToolServer {
        ToolServer {
            name: "Blender".into(),
            command: r#""C:\my tools\uvx.exe" blender-mcp"#.into(),
            projects: Vec::new(),
            without: vec!["set texture".into()],
        }
    }

    #[test]
    fn claude_writes_commits_without_crediting_itself() {
        let mut command = Command::new("claude");
        Agent::Claude
            .prepare(
                &mut command,
                Path::new(r"C:\work\app"),
                Some("1:secret"),
                &[blender()],
            )
            .unwrap();
        let settings = command
            .get_args()
            .find_map(|arg| arg.to_str()?.strip_prefix("--settings=").map(str::to_owned))
            .unwrap();
        let settings: Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(settings["attribution"]["commit"], "");
        assert_eq!(settings["attribution"]["pr"], "");
        assert_eq!(settings["includeCoAuthoredBy"], false);
        // After each edit Claude Code asks this program what the edit left behind.
        let hook = &settings["hooks"]["PostToolUse"][0];
        assert_eq!(hook["matcher"], "Edit|MultiEdit|Write|Bash|PowerShell");
        let failed = &settings["hooks"]["PostToolUseFailure"][0];
        assert_eq!(failed["matcher"], "Bash|PowerShell");
        assert_eq!(failed["hooks"], hook["hooks"]);
        let compacted = &settings["hooks"]["SessionStart"][0];
        assert_eq!(compacted["matcher"], "compact");
        assert_eq!(compacted["hooks"], hook["hooks"]);
        let program = std::env::current_exe().unwrap();
        assert_eq!(
            hook["hooks"][0]["command"],
            format!("\"{}\" hook", program.to_string_lossy().replace('\\', "/"))
        );
        let shell = claude_settings(r"C:\Users\$me\siecode.exe");
        assert!(!shell.contains("hooks"), "{shell}");
        let servers = command
            .get_args()
            .find_map(|arg| {
                arg.to_str()?
                    .strip_prefix("--mcp-config=")
                    .map(str::to_owned)
            })
            .unwrap();
        let servers: Value = serde_json::from_str(&servers).unwrap();
        let environment = &servers["mcpServers"]["siecode"]["env"];
        assert_eq!(environment["SIECODE_PROMPT_ATTACHED"], "1");
        // The way to the window that has the terminals.
        assert_eq!(environment["SIECODE_TERMINALS"], "1:secret");
        // The user's own server, without the tool that is switched off.
        let blender = &servers["mcpServers"]["Blender"];
        assert_eq!(blender["command"], r"C:\my tools\uvx.exe");
        assert_eq!(blender["args"], json!(["blender-mcp"]));
        let off = "--disallowedTools=mcp__Blender__set_texture";
        assert!(command.get_args().any(|arg| arg == off));
    }

    #[test]
    fn codex_gets_the_map_and_its_instruction() {
        let mut command = Command::new("codex");
        Agent::Codex
            .prepare(
                &mut command,
                Path::new(r"C:\it's\app"),
                Some("1:secret"),
                &[blender()],
            )
            .unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let instructions = args
            .iter()
            .find_map(|arg| arg.strip_prefix("developer_instructions="))
            .unwrap();
        // The value is quoted and escaped, so Codex reads it back as the same text.
        let text: String = serde_json::from_str(instructions).unwrap();
        assert!(text.starts_with(crate::mcp::INSTRUCTIONS), "{text}");
        assert!(text.ends_with(crate::mcp::TERMINAL_INSTRUCTIONS), "{text}");
        for set in [
            r#"mcp_servers.siecode.args=["mcp","--project","C:\\it's\\app"]"#,
            r#"mcp_servers.siecode.env.SIECODE_PROMPT_ATTACHED="1""#,
            r#"mcp_servers.siecode.env.SIECODE_TERMINALS="1:secret""#,
            r#"mcp_servers.Blender.command="C:\\my tools\\uvx.exe""#,
            r#"mcp_servers.Blender.args=["blender-mcp"]"#,
            r#"mcp_servers.Blender.disabled_tools=["set texture"]"#,
            "mcp_servers.Blender.tool_timeout_sec=3600",
        ] {
            assert!(args.contains(&set.into()), "{set} in {args:?}");
        }
    }
}
