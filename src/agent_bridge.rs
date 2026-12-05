// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::permissions::{Kind, Request};
use crate::{Agent, agent::Inspection, agent_process::Job, file_review};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

pub struct Turn<'a> {
    pub cancelled: &'a AtomicBool,
    pub delta: &'a dyn Fn(&str),
    /// A line for the activity list and what it shows when opened, which may be empty.
    pub activity: &'a dyn Fn(&str, &str),
    /// A tool call, shown in the conversation and the activity list: its id, its name, what
    /// it works on, and its whole input.
    pub call: &'a dyn Fn(&str, &str, &str, &str),
    /// What the call with this id returned.
    pub result: &'a dyn Fn(&str, &str),
    pub output: &'a dyn Fn(&str),
    pub approval: &'a dyn Fn(Request<'_>) -> bool,
}

pub fn run(
    agent: Agent,
    project: &Path,
    session: &str,
    prompt: &str,
    turn: &Turn<'_>,
) -> Result<Inspection, String> {
    let mut command = agent.executable()?;
    if !matches!(agent, Agent::Local) {
        agent.attach_map(&mut command, project)?;
    }
    match agent {
        Agent::Codex => {
            command.args(["app-server", "--listen", "stdio://"]);
            codex(
                &mut Wire::start(command, project)?,
                project,
                session,
                prompt,
                turn,
            )
        }
        Agent::Claude => {
            command.args([
                "--print",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                "--permission-mode",
                "default",
                "--permission-prompt-tool",
                "stdio",
                "--setting-sources",
                "",
                "--strict-mcp-config",
            ]);
            if !session.is_empty() {
                command.arg("--resume").arg(session);
            }
            claude(
                &mut Wire::start(command, project)?,
                project,
                session,
                prompt,
                turn,
            )
        }
        Agent::Local => Err("Use the local model connection for local turns".into()),
    }
}

fn codex(
    wire: &mut Wire,
    project: &Path,
    session: &str,
    prompt: &str,
    turn: &Turn<'_>,
) -> Result<Inspection, String> {
    rpc(
        wire,
        1,
        "initialize",
        json!({
            "clientInfo":{"name":"siecode","title":"SIECode","version":env!("CARGO_PKG_VERSION")}
        }),
    )?;
    let mut thread = String::new();
    let mut answer = String::new();
    let mut changes = std::collections::BTreeMap::new();
    let mut backups = std::collections::BTreeMap::new();
    loop {
        let message = wire.receive(turn.cancelled)?;
        if let Some(method) = message["method"].as_str() {
            let params = &message["params"];
            if let Some(id) = message.get("id").filter(|id| !id.is_null()) {
                let response = match method {
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                        let same_thread = params["threadId"].as_str() == Some(thread.as_str());
                        let label = if method.contains("commandExecution") {
                            "Codex command approval"
                        } else {
                            "Codex file change approval"
                        };
                        let patch = params["itemId"].as_str().and_then(|id| changes.get(id));
                        let detail = patch.map_or_else(
                            || params.to_string(),
                            |patch| format!("{params}\n\n{patch}"),
                        );
                        let command = match &params["command"] {
                            Value::String(command) => command.clone(),
                            Value::Array(words) => words
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" "),
                            _ => String::new(),
                        };
                        let kind = if method.contains("fileChange") {
                            Kind::Edit
                        } else if command.is_empty() {
                            Kind::Single
                        } else {
                            Kind::Command(&command)
                        };
                        let request = Request {
                            title: label,
                            details: &detail,
                            kind,
                        };
                        let mut accepted = same_thread
                            && (turn.approval)(request)
                            && !turn.cancelled.load(Ordering::Acquire);
                        if accepted && method == "item/fileChange/requestApproval" {
                            let item = params["itemId"].as_str().unwrap_or_default();
                            let paths = patch
                                .and_then(Value::as_array)
                                .map(|changes| {
                                    changes
                                        .iter()
                                        .flat_map(|change| {
                                            [
                                                change["path"].as_str(),
                                                change
                                                    .pointer("/kind/move_path")
                                                    .or_else(|| change.pointer("/kind/movePath"))
                                                    .and_then(Value::as_str),
                                            ]
                                        })
                                        .flatten()
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default();
                            accepted = capture_protected(project, item, &paths, &mut backups, turn);
                        }
                        json!({"id":id, "result":{"decision":if accepted {"accept"} else {"decline"}}})
                    }
                    "item/permissions/requestApproval" => {
                        json!({"id":id,"result":{"permissions":{},"scope":"turn"}})
                    }
                    "mcpServer/elicitation/request" => {
                        json!({"id":id,"result":{"action":"decline","content":null}})
                    }
                    _ => {
                        json!({"id":id,"error":{"code":-32601,"message":"Unsupported SIECode approval request"}})
                    }
                };
                wire.send(&response)?;
                continue;
            }
            match method {
                "item/agentMessage/delta" => {
                    if let Some(text) = params["delta"].as_str() {
                        (turn.delta)(text);
                    }
                }
                "item/commandExecution/outputDelta" => {
                    if let Some(text) = params["delta"].as_str() {
                        (turn.output)(text);
                    }
                }
                "item/started" | "item/completed" => {
                    let item = &params["item"];
                    if let Some(kind) = item["type"].as_str() {
                        let id = item["id"].as_str().unwrap_or_default();
                        if let Some(name) = codex_step(kind, item) {
                            if method == "item/started" {
                                let input = crate::local_agent::pretty(item);
                                (turn.call)(id, &name, &reference(item), &input);
                            } else {
                                (turn.result)(id, &crate::local_agent::pretty(item));
                            }
                        }
                        if kind == "fileChange"
                            && method == "item/started"
                            && let Some(id) = item["id"].as_str()
                        {
                            changes.insert(id.to_owned(), item["changes"].clone());
                        }
                        if kind == "fileChange"
                            && method == "item/completed"
                            && let Some(id) = item["id"].as_str()
                        {
                            finish_protected(
                                project,
                                id,
                                item["status"] == "completed",
                                &mut backups,
                                turn,
                            );
                            changes.remove(id);
                        }
                        if kind == "agentMessage"
                            && method == "item/completed"
                            && let Some(text) = item["text"].as_str()
                        {
                            if !answer.is_empty() {
                                answer.push_str("\n\n");
                            }
                            answer.push_str(text);
                        }
                    }
                }
                "turn/completed" => {
                    if params["turn"]["status"] != "completed" {
                        return Err(params["turn"]["error"]["message"]
                            .as_str()
                            .unwrap_or("Codex did not complete the turn")
                            .into());
                    }
                    return Ok(Inspection {
                        answer,
                        session: Some(thread),
                    });
                }
                _ => {}
            }
            continue;
        }
        if let Some(error) = message["error"]["message"].as_str() {
            return Err(format!("Codex: {error}"));
        }
        match message["id"].as_u64() {
            Some(1) => {
                wire.send(&json!({"method":"initialized", "params":{}}))?;
                let mut params =
                    json!({"cwd":project, "approvalPolicy":"on-request", "sandbox":"read-only"});
                let method = if session.is_empty() {
                    "thread/start"
                } else {
                    params["threadId"] = json!(session);
                    params["excludeTurns"] = json!(true);
                    "thread/resume"
                };
                rpc(wire, 2, method, params)?;
            }
            Some(2) => {
                thread = message["result"]["thread"]["id"]
                    .as_str()
                    .ok_or("Codex returned no thread ID")?
                    .into();
                rpc(
                    wire,
                    3,
                    "turn/start",
                    json!({"threadId":thread,"input":[{"type":"text","text":prompt}]}),
                )?;
            }
            _ => {}
        }
    }
}

fn claude(
    wire: &mut Wire,
    project: &Path,
    session: &str,
    prompt: &str,
    turn: &Turn<'_>,
) -> Result<Inspection, String> {
    wire.send(&json!({"type":"control_request","request_id":"siecode-init","request":{"subtype":"initialize"}}))?;
    let mut id = (!session.is_empty()).then(|| session.to_owned());
    let mut backups = std::collections::BTreeMap::new();
    loop {
        let message = wire.receive(turn.cancelled)?;
        if let Some(value) = message["session_id"]
            .as_str()
            .filter(|value| !value.is_empty())
        {
            id = Some(value.into());
        }
        match message["type"].as_str() {
            Some("control_response") if message["response"]["request_id"] == "siecode-init" => {
                if message["response"]["subtype"] != "success" {
                    return Err(format!(
                        "Claude Code initialization failed: {}",
                        message["response"]["error"]
                    ));
                }
                wire.send(&json!({
                    "type":"user","session_id":id.as_deref().unwrap_or(""),
                    "parent_tool_use_id":null,
                    "message":{"role":"user","content":[{"type":"text","text":prompt}]}
                }))?;
            }
            Some("control_request") => {
                let request = &message["request"];
                let request_id = message["request_id"]
                    .as_str()
                    .ok_or("Claude Code approval has no ID")?;
                let tool = request["tool_name"].as_str().unwrap_or("tool");
                let input = &request["input"];
                let edit = matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit");
                let command = input["command"].as_str().unwrap_or_default();
                let kind = match tool {
                    _ if edit => Kind::Edit,
                    "Bash" | "PowerShell" if !command.is_empty() => Kind::Command(command),
                    _ => Kind::Tool(tool),
                };
                let title = format!("Claude Code · {tool}");
                let details = if command.is_empty() {
                    input.to_string()
                } else {
                    command.to_owned()
                };
                // SIECode's own map only reads, so it never needs asking.
                let own = tool.starts_with("mcp__siecode__");
                let mut accepted = request["subtype"] == "can_use_tool"
                    && tool != "AskUserQuestion"
                    && (own
                        || (turn.approval)(Request {
                            title: &title,
                            details: &details,
                            kind,
                        }))
                    && !turn.cancelled.load(Ordering::Acquire);
                if accepted && edit {
                    let tool_id = request["tool_use_id"].as_str().unwrap_or_default();
                    let path = input["file_path"]
                        .as_str()
                        .or_else(|| input["notebook_path"].as_str());
                    let paths = path.into_iter().collect::<Vec<_>>();
                    accepted = capture_protected(project, tool_id, &paths, &mut backups, turn);
                }
                let result = if accepted {
                    json!({"behavior":"allow","updatedInput":input})
                } else {
                    json!({"behavior":"deny","message":"Permission was not granted by the SIECode user."})
                };
                wire.send(&json!({"type":"control_response","response":{
                    "subtype":"success","request_id":request_id,"response":result
                }}))?;
            }
            Some("stream_event") => {
                if let Some(text) = message.pointer("/event/delta/text").and_then(Value::as_str) {
                    (turn.delta)(text);
                }
            }
            Some("assistant") => {
                if let Some(blocks) = message
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                {
                    for block in blocks {
                        if block["type"] == "tool_use"
                            && let Some(name) = block["name"].as_str()
                        {
                            let id = block["id"].as_str().unwrap_or_default();
                            let input = &block["input"];
                            let pretty = crate::local_agent::pretty(input);
                            (turn.call)(id, name, &reference(input), &pretty);
                        }
                    }
                }
            }
            Some("user") => {
                if let Some(blocks) = message
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                {
                    for block in blocks {
                        if block["type"] == "tool_result"
                            && let Some(id) = block["tool_use_id"].as_str()
                        {
                            (turn.result)(id, &tool_text(&block["content"]));
                            finish_protected(
                                project,
                                id,
                                block["is_error"] != true,
                                &mut backups,
                                turn,
                            );
                        }
                    }
                }
            }
            Some("result") => {
                let result = message["result"].as_str().unwrap_or_default();
                if message["is_error"] == true {
                    let error = if result.is_empty() {
                        message["errors"].to_string()
                    } else {
                        result.to_owned()
                    };
                    return Err(format!("Claude Code: {error}"));
                }
                return Ok(Inspection {
                    answer: result.into(),
                    session: id,
                });
            }
            _ => {}
        }
    }
}

fn capture_protected(
    project: &Path,
    id: &str,
    paths: &[&str],
    backups: &mut std::collections::BTreeMap<String, Vec<String>>,
    turn: &Turn<'_>,
) -> bool {
    if id.is_empty() || backups.contains_key(id) {
        return false;
    }
    match file_review::capture_agent_files(project, paths) {
        Ok(paths) => {
            backups.insert(id.into(), paths);
            true
        }
        Err(error) => {
            (turn.activity)(&error, "");
            false
        }
    }
}

/// The name a Codex item is shown under, or None for messages and reasoning.
fn codex_step(kind: &str, item: &Value) -> Option<String> {
    Some(match kind {
        "agentMessage" | "userMessage" | "reasoning" => return None,
        "commandExecution" => "run".into(),
        "fileChange" => "edit".into(),
        "webSearch" => "web search".into(),
        "mcpToolCall" => item["tool"].as_str().unwrap_or("tool").to_owned(),
        other => other.to_owned(),
    })
}

/// What a call works on, for its line: a path, a command or a search.
fn reference(input: &Value) -> String {
    for key in [
        "file_path",
        "notebook_path",
        "path",
        "pattern",
        "query",
        "url",
    ] {
        if let Some(text) = input[key].as_str() {
            return text.to_owned();
        }
    }
    match &input["command"] {
        Value::String(command) => return command.clone(),
        Value::Array(parts) => {
            let parts = parts.iter().filter_map(Value::as_str);
            return parts.collect::<Vec<_>>().join(" ");
        }
        _ => {}
    }
    // A Codex file change lists its files.
    let paths = input["changes"].as_array().into_iter().flatten();
    let paths = paths.filter_map(|change| change["path"].as_str());
    paths.collect::<Vec<_>>().join(", ")
}

/// A tool result's text: a string, or the text parts of a list of blocks.
fn tool_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| match block["text"].as_str() {
                Some(text) => text.to_owned(),
                None => crate::local_agent::pretty(block),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => crate::local_agent::pretty(other),
    }
}

fn finish_protected(
    project: &Path,
    id: &str,
    verified: bool,
    backups: &mut std::collections::BTreeMap<String, Vec<String>>,
    turn: &Turn<'_>,
) {
    if let Some(paths) = backups.remove(id) {
        match file_review::finish_agent_files(project, &paths, verified) {
            Ok(()) if verified => (turn.activity)("Agent file changes are ready for review", ""),
            Ok(()) => (turn.activity)("Unverified agent changes were kept as conflicts", ""),
            Err(error) => (turn.activity)(&error, ""),
        }
    }
}

fn rpc(wire: &mut Wire, id: u64, method: &str, params: Value) -> Result<(), String> {
    wire.send(&json!({"method":method,"id":id,"params":params}))
}

struct Wire {
    child: Child,
    input: ChildStdin,
    output: Receiver<Result<Value, String>>,
    /// How long the agent may stay silent. Its own commands can take ten minutes.
    silence: Duration,
    _job: Job,
}

impl Wire {
    fn start(mut command: Command, project: &Path) -> Result<Self, String> {
        let mut child = command
            .current_dir(project)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        let job = match Job::attach(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not scope the agent process: {error}"));
            }
        };
        let input = child.stdin.take().expect("agent stdin");
        let stdout = child.stdout.take().expect("agent stdout");
        let (sender, output) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            const MAX_FRAME: u64 = 8 * 1024 * 1024;
            let mut reader = BufReader::new(stdout);
            let mut frame = Vec::new();
            loop {
                frame.clear();
                let item = match reader
                    .by_ref()
                    .take(MAX_FRAME + 1)
                    .read_until(b'\n', &mut frame)
                {
                    Ok(0) => break,
                    Ok(length) if length as u64 > MAX_FRAME => {
                        Err("Agent event is too large".into())
                    }
                    Ok(_) => serde_json::from_slice(&frame)
                        .map_err(|error| format!("Invalid agent event: {error}")),
                    Err(error) => Err(format!("Agent connection: {error}")),
                };
                let failed = item.is_err();
                if sender.send(item).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            output,
            silence: Duration::from_secs(900),
            _job: job,
        })
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        serde_json::to_writer(&mut self.input, message).map_err(|error| error.to_string())?;
        self.input
            .write_all(b"\n")
            .and_then(|_| self.input.flush())
            .map_err(|error| error.to_string())
    }

    /// Wait for the next message. Neither the length of the whole request nor the time that
    /// the user takes to answer a permission request counts as silence.
    fn receive(&self, cancel: &AtomicBool) -> Result<Value, String> {
        let waiting = Instant::now();
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err("Agent request cancelled.".into());
            }
            if waiting.elapsed() > self.silence {
                return Err("The agent stopped responding.".into());
            }
            match self.output.recv_timeout(Duration::from_millis(50)) {
                Ok(message) => return message,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The agent closed its connection before returning a result.".into());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(script: &str, project: &Path) -> Wire {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
        Wire::start(command, project).expect("fixture transport")
    }

    #[test]
    fn codex_approval_stream_and_resume() {
        let root = tempfile::tempdir().unwrap();
        let mut wire = fixture(
            r#"
            $null = [Console]::ReadLine()
            [Console]::WriteLine('{"id":1,"result":{}}')
            $null = [Console]::ReadLine()
            $thread = [Console]::ReadLine() | ConvertFrom-Json
            if ($thread.method -ne 'thread/resume' -or $thread.params.threadId -ne 'existing') { exit 1 }
            [Console]::WriteLine('{"id":2,"result":{"thread":{"id":"existing"}}}')
            $null = [Console]::ReadLine()
            [Console]::WriteLine('{"method":"item/commandExecution/requestApproval","id":9,"params":{"threadId":"existing","command":"git status"}}')
            $approval = [Console]::ReadLine() | ConvertFrom-Json
            if ($approval.result.decision -ne 'accept') { exit 2 }
            [Console]::WriteLine('{"method":"item/agentMessage/delta","params":{"delta":"hello"}}')
            [Console]::WriteLine('{"method":"item/completed","params":{"item":{"type":"agentMessage","text":"hello"}}}')
            [Console]::WriteLine('{"method":"turn/completed","params":{"turn":{"status":"completed"}}}')
        "#,
            root.path(),
        );
        let streamed = std::cell::RefCell::new(String::new());
        let result = codex(
            &mut wire,
            root.path(),
            "existing",
            "status",
            &Turn {
                cancelled: &AtomicBool::new(false),
                delta: &|text| streamed.borrow_mut().push_str(text),
                activity: &|_, _| {},
                call: &|_, _, _, _| {},
                result: &|_, _| {},
                output: &|_| {},
                approval: &|request| {
                    matches!(request.kind, Kind::Command("git status"))
                        && request.details.contains("git status")
                },
            },
        )
        .unwrap();
        assert_eq!(streamed.into_inner(), "hello");
        assert_eq!(result.answer, "hello");
        assert_eq!(result.session.as_deref(), Some("existing"));
    }

    #[test]
    fn only_silence_ends_a_long_request() {
        let root = tempfile::tempdir().unwrap();
        let script = r#"
            foreach ($n in 0..5) { [Console]::WriteLine("$n"); Start-Sleep -Milliseconds 500 }
            Start-Sleep -Seconds 60
        "#;
        let mut wire = fixture(script, root.path());
        let cancel = AtomicBool::new(false);
        assert_eq!(wire.receive(&cancel).unwrap(), 0);
        wire.silence = Duration::from_millis(1500);
        for number in 1..=5 {
            assert_eq!(wire.receive(&cancel).unwrap(), number);
        }
        let error = wire.receive(&cancel).unwrap_err();
        assert_eq!(error, "The agent stopped responding.");
    }

    #[test]
    fn claude_declines_without_user_approval() {
        let root = tempfile::tempdir().unwrap();
        let mut wire = fixture(
            r#"
            $null = [Console]::ReadLine()
            [Console]::WriteLine('{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success"}}')
            $null = [Console]::ReadLine()
            [Console]::WriteLine('{"type":"control_request","request_id":"tool-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git status"}}}')
            $approval = [Console]::ReadLine() | ConvertFrom-Json
            if ($approval.response.response.behavior -ne 'deny') { exit 3 }
            [Console]::WriteLine('{"type":"result","session_id":"fixture","result":"declined","is_error":false}')
        "#,
            root.path(),
        );
        let result = claude(
            &mut wire,
            root.path(),
            "",
            "status",
            &Turn {
                cancelled: &AtomicBool::new(false),
                delta: &|_| {},
                activity: &|_, _| {},
                call: &|_, _, _, _| {},
                result: &|_, _| {},
                output: &|_| {},
                approval: &|_| false,
            },
        )
        .unwrap();
        assert_eq!(result.answer, "declined");
        assert_eq!(result.session.as_deref(), Some("fixture"));
    }
    #[test]
    fn claude_tool_results_are_paired_with_their_calls() {
        let root = tempfile::tempdir().unwrap();
        let mut wire = fixture(
            r#"
            $null = [Console]::ReadLine()
            [Console]::WriteLine('{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success"}}')
            $null = [Console]::ReadLine()
            [Console]::WriteLine('{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Read","input":{"file_path":"x.rs"}},{"type":"tool_use","id":"b","name":"Grep","input":{"pattern":"fn"}}]}}')
            [Console]::WriteLine('{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":[{"type":"text","text":"found"}]},{"type":"tool_result","tool_use_id":"a","content":"fn main"}]}}')
            [Console]::WriteLine('{"type":"result","session_id":"fixture","result":"done","is_error":false}')
        "#,
            root.path(),
        );
        let calls = std::cell::RefCell::new(Vec::new());
        let results = std::cell::RefCell::new(Vec::new());
        claude(
            &mut wire,
            root.path(),
            "",
            "look",
            &Turn {
                cancelled: &AtomicBool::new(false),
                delta: &|_| {},
                activity: &|_, _| {},
                call: &|id, name, reference, input| {
                    calls.borrow_mut().push((
                        id.to_owned(),
                        format!("{name} {reference}"),
                        input.contains("x.rs"),
                    ))
                },
                result: &|id, text| results.borrow_mut().push((id.to_owned(), text.to_owned())),
                output: &|_| {},
                approval: &|_| false,
            },
        )
        .unwrap();
        let calls = calls.into_inner();
        assert_eq!(calls[0], ("a".into(), "Read x.rs".into(), true));
        assert_eq!((calls[1].0.as_str(), calls[1].1.as_str()), ("b", "Grep fn"));
        let results = results.into_inner();
        assert_eq!(
            results,
            [("b".into(), "found".into()), ("a".into(), "fn main".into())]
        );
    }
}
