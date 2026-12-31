// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use crate::permissions::{self, Kind, Request};
use crate::terminal::{agents::Window, link::Link};
use crate::{
    Agent,
    agent::Inspection,
    file_review,
    local_agent::{pretty, reference},
    tool_servers::{self, ToolServer},
    wire::Wire,
};
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

pub struct Turn<'a> {
    pub cancelled: &'a AtomicBool,
    pub delta: &'a dyn Fn(&str),
    /// A line for the activity list and what it shows when opened, which may be empty.
    pub activity: &'a dyn Fn(&str, &str),
    /// A tool call, shown in the conversation and the activity list: its id, its name, what
    /// it works on, and its whole input.
    pub call: &'a dyn Fn(&str, &str, &str, &str),
    /// What the call with this id returned, and the pictures among it.
    pub result: &'a dyn Fn(&str, &str, &[std::path::PathBuf]),
    /// Output of a running command: the id of its call, empty when unknown, and the text.
    pub output: &'a dyn Fn(&str, &str),
    pub approval: &'a dyn Fn(Request<'_>) -> bool,
    /// The window's terminals, for the agent's requests. None where there is no window.
    pub terminals: Option<&'a dyn Window>,
    /// A finished text the agent wrote before it went on working.
    pub message: &'a dyn Fn(&str),
    /// The context in use, the model's context window and how often it was compacted.
    pub context: &'a dyn Fn(usize, usize, usize),
    /// The commands the agent keeps running in the background, by description.
    pub tasks: &'a dyn Fn(&[String]),
    /// Instructions the user sent while the agent works, taken once.
    pub steer: &'a dyn Fn() -> Vec<String>,
    /// A problem the agent reported, such as a lost connection it retries.
    pub warning: &'a dyn Fn(&str),
    /// The images attached to the user's message.
    pub images: &'a [std::path::PathBuf],
    /// The model the user chose for the agent by its [`Model::id`]; empty for the agent's own
    /// default.
    pub model: &'a str,
    /// How hard the model thinks, one of the chosen model's [`Model::efforts`]; empty for
    /// the agent's own default.
    pub effort: &'a str,
}

/// A model an agent offers, as the agent itself lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// What the agent takes as the model's name.
    pub id: String,
    /// What the user sees.
    pub name: String,
    /// The one the agent uses when none is chosen.
    pub default: bool,
    /// The reasoning efforts the model takes, from the lowest.
    pub efforts: Vec<String>,
    /// The effort the agent uses when none is chosen; empty when it does not say.
    pub default_effort: String,
}

/// The models Codex or Claude Code offers, from a short-lived process of its own.
pub fn models(agent: &Agent, project: &Path) -> Result<Vec<Model>, String> {
    Running::start(agent, project, "", &[], None, Box::new(|| {}))?.models()
}

/// The agent process that serves the open conversation. It stays open between messages, so
/// the commands it starts in the background keep running.
pub enum Running {
    Claude(Claude),
    Codex(Codex),
}

impl Running {
    /// Start Codex or Claude Code for a conversation, new when `session` is empty, with the
    /// user's own tool servers. `notify` runs whenever the agent says something, also between
    /// turns.
    pub fn start(
        agent: &Agent,
        project: &Path,
        session: &str,
        servers: &[ToolServer],
        trace: Option<&Path>,
        notify: Box<dyn Fn() + Send>,
    ) -> Result<Self, String> {
        match agent {
            Agent::Claude => {
                Claude::start(project, session, servers, trace, notify).map(Self::Claude)
            }
            Agent::Codex => Codex::start(project, session, servers, trace, notify).map(Self::Codex),
            Agent::Local => Err("The local agent runs inside SIECode.".into()),
        }
    }

    /// Whether this is the agent, started with these tool servers.
    pub fn is(&self, agent: &Agent, servers: &[ToolServer]) -> bool {
        match (self, agent) {
            (Self::Claude(claude), Agent::Claude) => claude.servers == servers,
            (Self::Codex(codex), Agent::Codex) => codex.servers == servers,
            _ => false,
        }
    }

    /// Run the user's message, or with no prompt the turn the agent started by itself.
    /// [`COMPACT`] compacts the context now; Claude Code takes it as its own command.
    pub fn turn(&mut self, prompt: Option<&str>, turn: &Turn<'_>) -> Result<Inspection, String> {
        match self {
            Self::Claude(claude) => claude.turn(prompt, turn),
            Self::Codex(codex) => match prompt {
                Some(COMPACT) => codex.compact(turn),
                Some(prompt) => codex.turn(prompt, turn),
                None => Err("Codex does not continue by itself.".into()),
            },
        }
    }

    /// The models the agent offers.
    pub fn models(&mut self) -> Result<Vec<Model>, String> {
        match self {
            Self::Claude(claude) => claude.models(),
            Self::Codex(codex) => codex.models(),
        }
    }

    /// True when the agent has started a turn of its own; only Claude Code does.
    pub fn stirring(&mut self) -> bool {
        match self {
            Self::Claude(claude) => claude.stirring(),
            Self::Codex(_) => false,
        }
    }

    /// The agent's id for the conversation, once it has named one.
    pub fn session(&self) -> Option<String> {
        match self {
            Self::Claude(claude) => claude.session.clone(),
            Self::Codex(codex) => (!codex.thread.is_empty()).then(|| codex.thread.clone()),
        }
    }

    /// When the conversation may continue after a usage limit stopped its turn, in seconds
    /// since 1970.
    pub fn reset_after_failure(&self) -> Option<i64> {
        match self {
            Self::Claude(claude) => claude.reset.map(|reset| reset + CLAUDE_RESET_MARGIN),
            Self::Codex(codex) => codex.reset,
        }
    }

    /// False once the agent's process has ended.
    pub fn alive(&mut self) -> bool {
        let wire = match self {
            Self::Claude(claude) => &mut claude.wire,
            Self::Codex(codex) => &mut codex.wire,
        };
        matches!(wire.child.try_wait(), Ok(None))
    }
}

/// One Codex app-server for a conversation, on one thread.
pub struct Codex {
    reset: Option<i64>,
    wire: Wire,
    limits_file: Option<std::path::PathBuf>,
    project: std::path::PathBuf,
    thread: String,
    /// The id of the next request SIECode sends.
    next: u64,
    backups: std::collections::BTreeMap<String, Vec<String>>,
    /// The text of each file an approved change is about to edit, by the change's id. The
    /// review backup holds the text from before the first edit, which is older.
    before_edit: std::collections::BTreeMap<String, Vec<(String, String)>>,
    compactions: usize,
    /// Whether Codex hears what its edits leave behind. A benchmark's control runs without.
    check_edits: bool,
    link: Option<Link>,
    servers: Vec<ToolServer>,
    /// Why tool servers did not start, until the next turn tells the user.
    unavailable: Vec<String>,
}

impl Codex {
    pub fn start(
        project: &Path,
        session: &str,
        servers: &[ToolServer],
        trace: Option<&Path>,
        notify: Box<dyn Fn() + Send>,
    ) -> Result<Self, String> {
        let agent = Agent::Codex;
        let mut command = agent.executable()?;
        let link = open_link();
        agent.prepare(&mut command, project, way(&link), servers)?;
        command.args(["app-server", "--listen", "stdio://"]);
        let wire = start_wire(command, project, servers, trace, notify)?;
        let mut codex = Self::over(wire, project, session)?;
        codex.link = link;
        codex.servers = servers.to_vec();
        Ok(codex)
    }

    /// Introduce SIECode and open the thread, new when `session` is empty.
    fn over(wire: Wire, project: &Path, session: &str) -> Result<Self, String> {
        let mut codex = Self {
            wire,
            limits_file: crate::usage_limits::codex_file(),
            project: project.to_owned(),
            thread: String::new(),
            reset: None,
            next: 1,
            backups: Default::default(),
            before_edit: Default::default(),
            compactions: 0,
            check_edits: true,
            link: None,
            servers: Vec::new(),
            unavailable: Vec::new(),
        };
        let client =
            json!({"name":"siecode","title":"SIECode","version":env!("CARGO_PKG_VERSION")});
        let init = codex.request("initialize", json!({ "clientInfo": client }))?;
        codex.reply(init)?;
        codex
            .wire
            .send(&json!({"method":"initialized", "params":{}}))?;
        let mut params =
            json!({"cwd":project, "approvalPolicy":"on-request", "sandbox":"read-only"});
        let method = if session.is_empty() {
            "thread/start"
        } else {
            params["threadId"] = json!(session);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        };
        let open = codex.request(method, params)?;
        codex.thread = codex.reply(open)?["thread"]["id"]
            .as_str()
            .ok_or("Codex returned no thread ID")?
            .to_owned();
        Ok(codex)
    }

    /// Account updates and the state of tool servers can arrive while awaiting a reply as well as
    /// during a turn.
    fn next_event(&mut self) -> Result<Option<Value>, String> {
        let message = self.wire.next(Duration::from_millis(100))?;
        if let Some(event) = &message
            && event["method"] == "account/rateLimits/updated"
            && let Some(path) = &self.limits_file
        {
            crate::usage_limits::record_codex(path, &event["params"]["rateLimits"]);
        }
        if let Some(event) = &message
            && event["method"] == "mcpServer/startupStatus/updated"
            && event["params"]["status"] == "failed"
        {
            let name = event["params"]["name"].as_str().unwrap_or("A tool server");
            let why = event["params"]["error"].as_str().unwrap_or_default();
            self.unavailable.push(not_started(name, why));
        }
        Ok(message)
    }

    /// Wait for the answer to request `id` while Codex starts.
    fn reply(&mut self, id: u64) -> Result<Value, String> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(60) {
            let Some(message) = self.next_event()? else {
                continue;
            };
            if message["id"].as_u64() != Some(id) || message.get("method").is_some() {
                continue;
            }
            if let Some(error) = message["error"]["message"].as_str() {
                return Err(failure("Codex", error));
            }
            return Ok(message["result"].clone());
        }
        Err("Codex did not start.".into())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<u64, String> {
        let id = self.next;
        self.next += 1;
        rpc(&mut self.wire, id, method, params)?;
        Ok(id)
    }

    fn input(text: &str) -> Value {
        json!([{"type":"text","text":text}])
    }

    /// The user's message with its images, which Codex reads from their files.
    fn message(text: &str, images: &[std::path::PathBuf]) -> Result<Value, String> {
        crate::local_model::read_images(images)?;
        let mut input = vec![json!({"type":"text","text":text})];
        for path in images {
            input.push(json!({"type":"localImage","path":path}));
        }
        Ok(json!(input))
    }

    /// Run the user's message until Codex completes the turn. Instructions sent meanwhile
    /// steer the running turn; one Codex no longer takes becomes the next turn.
    pub fn turn(&mut self, prompt: &str, turn: &Turn<'_>) -> Result<Inspection, String> {
        self.reset = None;
        let input = Self::message(prompt, turn.images)?;
        let mut params = json!({"threadId":self.thread,"input":input});
        // The model stays with the thread's later turns, too.
        if !turn.model.is_empty() {
            params["model"] = json!(turn.model);
        }
        if !turn.effort.is_empty() {
            params["effort"] = json!(turn.effort);
        }
        let started = self.request("turn/start", params)?;
        self.follow(started, turn)
    }

    /// The models Codex offers. Only the first page is asked for; it holds the current ones.
    fn models(&mut self) -> Result<Vec<Model>, String> {
        let id = self.request("model/list", json!({}))?;
        let listed = self.reply(id)?;
        Ok(codex_models(&listed))
    }

    /// Compact the thread's context now. Codex runs it as a turn of its own.
    pub fn compact(&mut self, turn: &Turn<'_>) -> Result<Inspection, String> {
        let started = self.request("thread/compact/start", json!({"threadId":self.thread}))?;
        self.follow(started, turn)
    }

    /// Keep how a command ended, and check what it left behind.
    fn command_ended(&self, item: &Value) -> Option<String> {
        let command = item["command"].as_str().unwrap_or_default();
        let failed = item["status"] == "failed";
        let output = item["aggregatedOutput"].as_str().unwrap_or_default();
        crate::brief::ended(&self.project, &self.thread, command, failed, output);
        let ran = Duration::from_millis(item["durationMs"].as_u64()?);
        crate::edit_check::after_command(&self.project, "Codex", command, ran)
    }

    /// Follow the turn that request `started` began until Codex completes it.
    fn follow(&mut self, mut started: u64, turn: &Turn<'_>) -> Result<Inspection, String> {
        let mut limits = Value::Null;
        // The running turn, once Codex has named it.
        let mut current: Option<String> = None;
        // Instructions not yet given to Codex, and those it is being given, by request.
        let mut pending: Vec<String> = Vec::new();
        let mut steering = std::collections::BTreeMap::<u64, String>::new();
        // What SIECode found after an edit, for the running turn only.
        let mut notices: Vec<String> = Vec::new();
        // A change that an interrupted turn left unfinished never completes.
        self.before_edit.clear();
        let mut answer = String::new();
        let mut changes = std::collections::BTreeMap::new();
        let mut heard = Instant::now();
        loop {
            for problem in self.unavailable.drain(..) {
                (turn.warning)(&problem);
            }
            pending.extend((turn.steer)());
            if let Some(id) = &current {
                for text in pending.drain(..) {
                    let params = json!({"threadId":self.thread,"expectedTurnId":id,"input":Self::input(&text)});
                    let request = self.request("turn/steer", params)?;
                    steering.insert(request, text);
                }
                // A notice the turn no longer takes is dropped: it must not start a turn.
                for text in notices.drain(..) {
                    let params = json!({"threadId":self.thread,"expectedTurnId":id,"input":Self::input(&text)});
                    self.request("turn/steer", params)?;
                }
            }
            if turn.cancelled.load(Ordering::Acquire) {
                if let Some(id) = &current {
                    self.interrupt(id.clone());
                }
                return Err("Agent request cancelled.".into());
            }
            if admit_to_terminals(self.link.as_ref(), "Codex", turn) {
                heard = Instant::now();
            }
            let Some(message) = self.next_event()? else {
                if heard.elapsed() > self.wire.silence {
                    return Err("The agent stopped responding.".into());
                }
                continue;
            };
            heard = Instant::now();
            let params = &message["params"];
            let Some(method) = message["method"].as_str() else {
                // The answer to a request of SIECode's.
                let id = message["id"].as_u64();
                let error = message["error"]["message"].as_str();
                if id == Some(started) {
                    if let Some(error) = error {
                        self.reset = crate::usage_limits::codex_reset(
                            &message["error"],
                            &limits,
                            &self.thread,
                        );
                        return Err(failure("Codex", error));
                    }
                    current = message["result"]["turn"]["id"].as_str().map(str::to_owned);
                } else if let Some(text) = id.and_then(|id| steering.remove(&id))
                    && error.is_some()
                {
                    // The turn ended before Codex took the instruction.
                    pending.push(text);
                }
                continue;
            };
            if let Some(id) = message.get("id").filter(|id| !id.is_null()) {
                let response = self.decide(method, id, params, &changes, turn);
                self.wire.send(&response)?;
                heard = Instant::now();
                continue;
            }
            match method {
                "account/rateLimits/updated" => limits = params["rateLimits"].clone(),
                "item/agentMessage/delta" => {
                    if let Some(text) = params["delta"].as_str() {
                        (turn.delta)(text);
                    }
                }
                "thread/tokenUsage/updated" => {
                    let usage = &params["tokenUsage"];
                    let used = usage["last"]["totalTokens"].as_u64();
                    let window = usage["modelContextWindow"].as_u64();
                    if let (Some(used), Some(window)) = (used, window) {
                        (turn.context)(used as usize, window as usize, self.compactions);
                    }
                }
                "item/commandExecution/outputDelta" => {
                    if let Some(text) = params["delta"].as_str() {
                        (turn.output)(params["itemId"].as_str().unwrap_or_default(), text);
                    }
                }
                "error" => {
                    let error = params["error"]["message"].as_str().unwrap_or("unknown");
                    let retry = if params["willRetry"] == true {
                        " · retrying"
                    } else {
                        ""
                    };
                    (turn.warning)(&format!("Codex error{retry} · {error}"));
                }
                "item/started" | "item/completed" => {
                    let item = &params["item"];
                    let kind = item["type"].as_str().unwrap_or_default();
                    let id = item["id"].as_str().unwrap_or_default();
                    let completed = method == "item/completed";
                    if let Some(name) = codex_step(kind, item) {
                        if completed && tool_servers::parts(&name).is_some() {
                            let content = &item["result"]["content"];
                            let mut text = tool_servers::said(content);
                            if item["status"] == "failed" {
                                let why = item["error"]["message"].as_str().unwrap_or(&text);
                                text = format!("Error: {why}");
                            }
                            (turn.result)(id, &text, &tool_servers::pictures(content));
                        } else if completed {
                            (turn.result)(id, &pretty(item), &[]);
                        } else {
                            let asked = match kind {
                                "mcpToolCall" => &item["arguments"],
                                _ => item,
                            };
                            let input = pretty(item);
                            (turn.call)(id, &name, &reference(asked), &input);
                        }
                    }
                    match kind {
                        "fileChange" if completed => {
                            let applied = item["status"] == "completed";
                            finish_protected(&self.project, id, applied, &mut self.backups, turn);
                            changes.remove(id);
                            let edited = self.before_edit.remove(id).unwrap_or_default();
                            let changed: Vec<_> = edited
                                .into_iter()
                                .filter(|_| applied && self.check_edits)
                                .filter_map(|(path, before)| {
                                    let after = file_review::read_lossy(&self.project, &path);
                                    Some(crate::edit_check::Changed {
                                        after: after.ok()?,
                                        path,
                                        before,
                                    })
                                })
                                .collect();
                            notices.extend(tell_codex(
                                crate::edit_check::after_edit(&self.project, "Codex", &changed),
                                turn,
                            ));
                        }
                        // One that failed may have changed files before it did.
                        "commandExecution" if completed && self.check_edits => {
                            notices.extend(tell_codex(self.command_ended(item), turn));
                        }
                        "fileChange" => {
                            changes.insert(id.to_owned(), item["changes"].clone());
                        }
                        "contextCompaction" if completed => {
                            self.compactions += 1;
                            if let Some(brief) = crate::brief::tell(&self.project, &self.thread) {
                                (turn.activity)("SIECode told Codex where the work stands", &brief);
                                notices.push(format!("<siecode_brief>\n{brief}</siecode_brief>"));
                            }
                        }
                        "agentMessage" if completed => {
                            let text = item["text"].as_str().unwrap_or_default();
                            // What Codex says along the way is shown at once; the final
                            // answer ends the turn.
                            if item["phase"] == "commentary" {
                                (turn.message)(text);
                            } else if !text.is_empty() {
                                if !answer.is_empty() {
                                    answer.push_str("\n\n");
                                }
                                answer.push_str(text);
                            }
                        }
                        _ => {}
                    }
                }
                // A compaction is named only here.
                "turn/started" if current.is_none() => {
                    current = params["turn"]["id"].as_str().map(str::to_owned);
                }
                "turn/completed" => {
                    let ended = &params["turn"];
                    // A turn that was stopped earlier may report its end late.
                    if ended["id"]
                        .as_str()
                        .is_some_and(|id| current.as_deref() != Some(id))
                    {
                        continue;
                    }
                    if ended["status"] != "completed" {
                        if ended["status"] == "failed" {
                            self.reset = crate::usage_limits::codex_reset(
                                &ended["error"],
                                &limits,
                                &self.thread,
                            );
                        }
                        return Err(ended["error"]["message"]
                            .as_str()
                            .unwrap_or("Codex did not complete the turn")
                            .into());
                    }
                    pending.extend(std::mem::take(&mut steering).into_values());
                    notices.clear();
                    if pending.is_empty() {
                        return Ok(Inspection {
                            answer,
                            session: Some(self.thread.clone()),
                        });
                    }
                    // Instructions that came too late for this turn start the next one.
                    if !answer.is_empty() {
                        (turn.message)(&std::mem::take(&mut answer));
                    }
                    let text = std::mem::take(&mut pending).join("\n\n");
                    started = self.request(
                        "turn/start",
                        json!({"threadId":self.thread,"input":Self::input(&text)}),
                    )?;
                    current = None;
                }
                _ => {}
            }
        }
    }

    /// Answer Codex's request for permission.
    fn decide(
        &mut self,
        method: &str,
        id: &Value,
        params: &Value,
        changes: &std::collections::BTreeMap<String, Value>,
        turn: &Turn<'_>,
    ) -> Value {
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let same_thread = params["threadId"].as_str() == Some(self.thread.as_str());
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
                    // Codex hears only the decision; the reason is shown as a warning.
                    accepted =
                        capture_protected(&self.project, item, &paths, &mut self.backups, turn)
                            .is_ok();
                    // A new file has no text yet, and nothing can name what it defines.
                    if accepted && let Some(names) = self.backups.get(item) {
                        let before = names
                            .iter()
                            .filter_map(|name| {
                                let text = file_review::read_lossy(&self.project, name).ok()?;
                                Some((name.clone(), text))
                            })
                            .collect();
                        self.before_edit.insert(item.to_owned(), before);
                    }
                }
                json!({"id":id, "result":{"decision":if accepted {"accept"} else {"decline"}}})
            }
            "item/permissions/requestApproval" => {
                (turn.warning)("Codex asked for wider permissions, which SIECode does not give");
                json!({"id":id,"result":{"permissions":{},"scope":"turn"}})
            }
            "mcpServer/elicitation/request" => {
                json!({"id":id,"result":self.asked_by_server(params, turn)})
            }
            _ => {
                (turn.warning)(&format!(
                    "SIECode refused a request it does not know: {method}"
                ));
                json!({"id":id,"error":{"code":-32601,"message":"Unsupported SIECode approval request"}})
            }
        }
    }

    /// Answer a request about another server's tools: Codex asks whether one may run, or the
    /// server itself wants something from the user, which SIECode cannot show.
    fn asked_by_server(&self, params: &Value, turn: &Turn<'_>) -> Value {
        let server = params["serverName"].as_str().unwrap_or("A tool server");
        let about = &params["_meta"];
        let tool = about["tool_name"].as_str();
        let (Some(tool), true) = (tool, about["codex_approval_kind"] == "mcp_tool_call") else {
            (turn.warning)(&unshown(server, &params["message"]));
            return json!({"action":"cancel","content":null});
        };
        if params["threadId"].as_str() != Some(self.thread.as_str()) {
            (turn.warning)(&format!(
                "SIECode refused {tool} in {server}: the request belongs to another conversation"
            ));
            return json!({"action":"decline","content":null});
        }
        let name = tool_servers::tool_name(server, tool);
        let allowed = (turn.approval)(Request {
            title: &format!("Codex · {}", tool_servers::shown(&name)),
            details: &permissions::arguments(&about["tool_params"]),
            kind: Kind::Tool(&name),
        });
        match allowed && !turn.cancelled.load(Ordering::Acquire) {
            true => json!({"action":"accept","content":{}}),
            false => json!({"action":"decline","content":null}),
        }
    }

    /// Stop the running turn and wait briefly for Codex to end it.
    fn interrupt(&mut self, id: String) {
        let params = json!({"threadId":self.thread,"turnId":id});
        if self.request("turn/interrupt", params).is_err() {
            return;
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            match self.next_event() {
                Ok(Some(message)) if message["method"] == "turn/completed" => return,
                Ok(Some(message)) if message["method"].is_string() && message["id"].is_number() => {
                    let decline = json!({"id":message["id"],"result":{"decision":"decline"}});
                    let _ = self.wire.send(&decline);
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }
}

/// One Claude Code process for a conversation. It stays open between messages, so the
/// commands it runs in the background keep running, and when one of them finishes Claude
/// Code continues by itself in a turn of its own.
pub struct Claude {
    reset: Option<i64>,
    wire: Wire,
    project: std::path::PathBuf,
    /// The conversation, once Claude Code has named it.
    session: Option<String>,
    /// What Claude Code said while no turn was running.
    early: Option<Result<Value, String>>,
    backups: std::collections::BTreeMap<String, Vec<String>>,
    window: usize,
    compactions: usize,
    /// The models Claude Code offers, from its answer when it started.
    models: Vec<Model>,
    /// The model last set in this process; empty until one is.
    model: String,
    /// The effort last set in this process; empty until one is.
    effort: String,
    link: Option<Link>,
    servers: Vec<ToolServer>,
    /// The tool servers whose trouble the user has been told of. Claude Code repeats their state
    /// with every turn.
    told: Vec<String>,
}

impl Claude {
    /// Start Claude Code for a conversation, new when `session` is empty. `notify` runs
    /// whenever Claude Code says something, also between turns.
    pub fn start(
        project: &Path,
        session: &str,
        servers: &[ToolServer],
        trace: Option<&Path>,
        notify: Box<dyn Fn() + Send>,
    ) -> Result<Self, String> {
        let agent = Agent::Claude;
        let mut command = agent.executable()?;
        let link = open_link();
        agent.prepare(&mut command, project, way(&link), servers)?;
        command.args([
            "--print",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            // Each message comes back when its turn starts, which tells the user's turns
            // apart from the ones Claude Code starts by itself.
            "--replay-user-messages",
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
        let wire = start_wire(command, project, servers, trace, notify)?;
        let mut claude = Self::over(wire, project, session)?;
        claude.link = link;
        claude.servers = servers.to_vec();
        Ok(claude)
    }

    fn over(mut wire: Wire, project: &Path, session: &str) -> Result<Self, String> {
        wire.send(&json!({"type":"control_request","request_id":"siecode-init","request":{"subtype":"initialize"}}))?;
        let models;
        let started = Instant::now();
        loop {
            let message = wire
                .next(Duration::from_millis(100))?
                .filter(|message| message["type"] == "control_response");
            if let Some(message) = message {
                let response = &message["response"];
                if response["subtype"] != "success" {
                    return Err(format!(
                        "Claude Code initialization failed: {}",
                        response["error"]
                    ));
                }
                models = claude_models(&response["response"]);
                break;
            }
            if started.elapsed() > Duration::from_secs(60) {
                return Err("Claude Code did not start.".into());
            }
        }
        Ok(Self {
            wire,
            project: project.to_owned(),
            session: (!session.is_empty()).then(|| session.to_owned()),
            reset: None,
            early: None,
            backups: Default::default(),
            window: 200_000,
            compactions: 0,
            models,
            model: String::new(),
            effort: String::new(),
            link: None,
            servers: Vec::new(),
            told: Vec::new(),
        })
    }

    /// The models Claude Code offers. Its answer to `initialize` does not name the effort it
    /// uses, so its settings are asked for that; the default model gets it.
    fn models(&mut self) -> Result<Vec<Model>, String> {
        let mut models = self.models.clone();
        let request = json!({"type":"control_request","request_id":"siecode-settings",
            "request":{"subtype":"get_settings"}});
        self.wire.send(&request)?;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            let Some(message) = self.wire.next(Duration::from_millis(100))? else {
                continue;
            };
            let response = &message["response"];
            if message["type"] != "control_response" || response["request_id"] != "siecode-settings"
            {
                continue;
            }
            if let Some(effort) = response["response"]["applied"]["effort"].as_str() {
                for model in models.iter_mut().filter(|model| model.default) {
                    model.default_effort = effort.to_owned();
                }
            }
            break;
        }
        Ok(models)
    }

    /// True when Claude Code has spoken while no turn runs, because it continues by itself,
    /// or stopped.
    pub fn stirring(&mut self) -> bool {
        if self.early.is_none() {
            self.early = match self.wire.output.try_recv() {
                Ok(message) => Some(message),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("Claude Code has stopped.".into())),
            };
        }
        self.early.is_some()
    }

    fn say(&mut self, text: &str, images: &[std::path::PathBuf]) -> Result<(), String> {
        let content = claude_content(text, images)?;
        self.wire.send(&json!({
            "type":"user","session_id":self.session.as_deref().unwrap_or(""),
            "parent_tool_use_id":null,
            "message":{"role":"user","content":content}
        }))
    }

    /// Stop the running turn and wait briefly for Claude Code to settle.
    fn interrupt(&mut self) {
        let request = json!({"type":"control_request","request_id":"siecode-stop","request":{"subtype":"interrupt"}});
        if self.wire.send(&request).is_err() {
            return;
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            match self.wire.next(Duration::from_millis(100)) {
                Ok(Some(message)) if message["type"] == "result" => return,
                Ok(Some(message)) if message["type"] == "control_request" => {
                    let deny = json!({"behavior":"deny","message":"The user stopped the request."});
                    let _ = self.answer(&message["request_id"], deny);
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }

    /// Run the user's message, or with no prompt the turn Claude Code started by itself,
    /// until its result.
    pub fn turn(&mut self, prompt: Option<&str>, turn: &Turn<'_>) -> Result<Inspection, String> {
        // The user's messages that Claude Code has not started yet.
        let mut waiting = 0usize;
        self.reset = None;
        let mut rejected = None;
        let mut rate_error = false;
        // Claude Code takes a model for the rest of the conversation. The change goes ahead of
        // the message, so the message gets the new model; its answer is not needed.
        // Claude Code names its own default `default`.
        if turn.model != self.model {
            let model = if turn.model.is_empty() {
                "default"
            } else {
                turn.model
            };
            let request = json!({"type":"control_request","request_id":"siecode-model",
                "request":{"subtype":"set_model","model":model}});
            self.wire.send(&request)?;
            self.model = turn.model.to_owned();
        }
        // The effort is a setting of the session, changed the same way; empty goes back to
        // Claude Code's own default.
        if turn.effort != self.effort {
            let effort = (!turn.effort.is_empty()).then_some(turn.effort);
            let request = json!({"type":"control_request","request_id":"siecode-effort",
                "request":{"subtype":"apply_flag_settings","settings":{"effortLevel":effort}}});
            self.wire.send(&request)?;
            self.effort = turn.effort.to_owned();
        }
        if let Some(prompt) = prompt {
            self.say(prompt, turn.images)?;
            waiting += 1;
        }
        let mut ours = prompt.is_none();
        // The latest text, shown once more work follows it or the turn ends.
        let mut text = String::new();
        let mut heard = Instant::now();
        loop {
            for instruction in (turn.steer)() {
                self.say(&instruction, &[])?;
                waiting += 1;
            }
            if turn.cancelled.load(Ordering::Acquire) {
                self.interrupt();
                return Err("Agent request cancelled.".into());
            }
            if admit_to_terminals(self.link.as_ref(), "Claude Code", turn) {
                heard = Instant::now();
            }
            let message = match self.early.take() {
                Some(message) => message?,
                None => match self.wire.next(Duration::from_millis(100))? {
                    Some(message) => message,
                    None if heard.elapsed() > self.wire.silence => {
                        return Err("The agent stopped responding.".into());
                    }
                    None => continue,
                },
            };
            heard = Instant::now();
            if let Some(value) = message["session_id"]
                .as_str()
                .filter(|value| !value.is_empty())
            {
                self.session = Some(value.into());
            }
            match message["type"].as_str() {
                Some("control_request") => self.permission(&message, turn)?,
                Some("rate_limit_event") => {
                    crate::usage_limits::record_claude(&message["rate_limit_info"]);
                    rejected = crate::usage_limits::claude_reset(
                        &message["rate_limit_info"],
                        crate::usage_limits::now(),
                    );
                }
                Some("stream_event") => {
                    if let Some(delta) =
                        message.pointer("/event/delta/text").and_then(Value::as_str)
                    {
                        (turn.delta)(delta);
                    }
                }
                Some("assistant") => {
                    rate_error = message["error"] == "rate_limit";
                    let blocks = message
                        .pointer("/message/content")
                        .and_then(Value::as_array);
                    for block in blocks.into_iter().flatten() {
                        match block["type"].as_str() {
                            Some("text") => {
                                if !text.is_empty() {
                                    (turn.message)(&text);
                                }
                                text = block["text"].as_str().unwrap_or_default().to_owned();
                            }
                            Some("tool_use") => {
                                if !text.is_empty() {
                                    (turn.message)(&std::mem::take(&mut text));
                                }
                                let name = block["name"].as_str().unwrap_or("tool");
                                let id = block["id"].as_str().unwrap_or_default();
                                let input = &block["input"];
                                let shown = pretty(input);
                                (turn.call)(id, name, &reference(input), &shown);
                            }
                            _ => {}
                        }
                    }
                    let usage = &message["message"]["usage"];
                    let used = [
                        "input_tokens",
                        "cache_creation_input_tokens",
                        "cache_read_input_tokens",
                    ]
                    .iter()
                    .filter_map(|key| usage[key].as_u64())
                    .sum::<u64>();
                    if used > 0 {
                        (turn.context)(used as usize, self.window, self.compactions);
                    }
                }
                Some("user") if message["isReplay"] == true => {
                    waiting = waiting.saturating_sub(1);
                    ours = true;
                }
                Some("user") => {
                    let blocks = message
                        .pointer("/message/content")
                        .and_then(Value::as_array);
                    for block in blocks.into_iter().flatten() {
                        if block["type"] == "tool_result"
                            && let Some(id) = block["tool_use_id"].as_str()
                        {
                            let content = &block["content"];
                            let pictures = tool_servers::pictures(content);
                            (turn.result)(id, &tool_servers::said(content), &pictures);
                            let verified = block["is_error"] != true;
                            finish_protected(&self.project, id, verified, &mut self.backups, turn);
                        }
                    }
                }
                Some("system") => self.system(&message, turn),
                Some("result") => {
                    let windows = message["modelUsage"].as_object().into_iter().flatten();
                    let window = windows
                        .filter_map(|(_, usage)| usage["contextWindow"].as_u64())
                        .max();
                    if let Some(window) = window {
                        self.window = window as usize;
                    }
                    let result = message["result"].as_str().unwrap_or_default();
                    let error = (message["is_error"] == true).then(|| {
                        if result.is_empty() {
                            message["errors"].to_string()
                        } else {
                            result.to_owned()
                        }
                    });
                    let answer = if result.is_empty() {
                        std::mem::take(&mut text)
                    } else {
                        text.clear();
                        result.to_owned()
                    };
                    if ours && waiting == 0 {
                        if rate_error || error.is_some() && rejected.is_some() {
                            self.reset = rejected;
                            return Err(failure(
                                "Claude Code",
                                if answer.is_empty() {
                                    error.as_deref().unwrap_or("Usage limit reached")
                                } else {
                                    &answer
                                },
                            ));
                        }
                        if let Some(error) = error {
                            return Err(failure("Claude Code", &error));
                        }
                        return Ok(Inspection {
                            answer,
                            session: self.session.clone(),
                        });
                    }
                    // A turn Claude Code finished before it took up the user's message, such
                    // as its answer to a background command that ended.
                    rejected = None;
                    rate_error = false;
                    match error {
                        Some(error) => (turn.activity)(&format!("Claude Code: {error}"), ""),
                        None if !answer.is_empty() => (turn.message)(&answer),
                        None => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn system(&mut self, message: &Value, turn: &Turn<'_>) {
        match message["subtype"].as_str() {
            Some("init") => {
                for server in message["mcp_servers"].as_array().into_iter().flatten() {
                    let name = server["name"].as_str().unwrap_or_default();
                    let problem = match server["status"].as_str() {
                        Some("failed") => not_started(name, ""),
                        Some("pending") => {
                            format!("{name} is still starting. Its tools come later.")
                        }
                        _ => continue,
                    };
                    if !self.told.contains(&problem) {
                        (turn.warning)(&problem);
                        self.told.push(problem);
                    }
                }
            }
            Some("background_tasks_changed") => {
                let tasks = message["tasks"].as_array().into_iter().flatten();
                let tasks = tasks
                    .map(|task| {
                        let description = task["description"].as_str();
                        description.unwrap_or("Background task").to_owned()
                    })
                    .collect::<Vec<_>>();
                (turn.tasks)(&tasks);
            }
            Some("task_started") => {
                let description = message["description"].as_str().unwrap_or_default();
                (turn.activity)("Background task started", description);
            }
            Some("task_notification") => {
                let status = message["status"].as_str().unwrap_or("ended");
                let detail = pretty(message);
                (turn.activity)(&format!("Background task {status}"), &detail);
            }
            Some("compact_boundary") => self.compactions += 1,
            Some("api_error") => {
                let error = &message["error"];
                let text = error["formatted"].as_str().or(error["message"].as_str());
                (turn.warning)(&format!("API error · {}", text.unwrap_or("unknown")));
            }
            _ => {}
        }
    }

    fn permission(&mut self, message: &Value, turn: &Turn<'_>) -> Result<(), String> {
        let request = &message["request"];
        let request_id = &message["request_id"];
        if request_id.is_null() {
            return Err("Claude Code approval has no ID".into());
        }
        if request["subtype"] == "elicitation" {
            let server = request["mcp_server_name"]
                .as_str()
                .unwrap_or("A tool server");
            (turn.warning)(&unshown(server, &request["message"]));
            return self.answer(request_id, json!({"action":"cancel"}));
        }
        let tool = request["tool_name"].as_str().unwrap_or("tool");
        let input = &request["input"];
        let edit = matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit");
        let command = input["command"].as_str().unwrap_or_default();
        let kind = match tool {
            _ if edit => Kind::Edit,
            "Bash" | "PowerShell" if !command.is_empty() => Kind::Command(command),
            _ => Kind::Tool(tool),
        };
        let title = format!("Claude Code · {}", tool_servers::shown(tool));
        let details = if command.is_empty() {
            permissions::arguments(input)
        } else {
            command.to_owned()
        };
        // SIECode's own map reads the project and writes only SIECode's memory of it, and for the
        // terminals the user is asked once the request reaches the window.
        let own = tool.starts_with("mcp__siecode__");
        // SIECode does not show Claude Code's own questions yet, so the user cannot have
        // declined one.
        let question = tool == "AskUserQuestion";
        let mut refusal = if question { UNASKED } else { DECLINED }.to_owned();
        let mut accepted = request["subtype"] == "can_use_tool"
            && !question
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
            if let Err(reason) =
                capture_protected(&self.project, tool_id, &paths, &mut self.backups, turn)
            {
                refusal = reason;
                accepted = false;
            }
        }
        let result = if accepted {
            json!({"behavior":"allow","updatedInput":input})
        } else {
            json!({"behavior":"deny","message":refusal})
        };
        self.answer(request_id, result)
    }

    /// Answer a request of Claude Code's.
    fn answer(&mut self, request_id: &Value, response: Value) -> Result<(), String> {
        self.wire
            .send(&json!({"type":"control_response","response":{
                "subtype":"success","request_id":request_id,"response":response
            }}))
    }
}

/// A way for the agent's tool server to the window. Without one the agent works as before, and
/// is told why it cannot use the terminals.
fn open_link() -> Option<Link> {
    Link::open().ok()
}

fn way(link: &Option<Link>) -> Option<&str> {
    link.as_ref().map(|link| link.way.as_str())
}

/// Put what the agent wants to do in the terminals to the user, and lend it the terminal. The
/// work there goes on beside the turn. True when there was something to answer.
fn admit_to_terminals(link: Option<&Link>, agent: &str, turn: &Turn<'_>) -> bool {
    let Some(asked) = link.and_then(Link::next) else {
        return false;
    };
    let allow = |request: Request<'_>| {
        let title = format!("{agent} · {}", request.title);
        let request = Request {
            title: &title,
            ..request
        };
        let allowed = (turn.approval)(request) && !turn.cancelled.load(Ordering::Acquire);
        allowed.then_some(()).ok_or(DECLINED.to_owned())
    };
    let admitted = match turn.terminals {
        Some(window) => asked.request.admit(&allow, window),
        None => Err("There is no window with terminals.".into()),
    };
    asked.answer(admitted);
    true
}

/// The message that compacts the conversation's context now, for every agent.
pub const COMPACT: &str = "/compact";

/// Seconds that a conversation waits past the reset time Claude Code reports before it
/// continues: a message sent at that time can arrive a few seconds before the limit resets,
/// and fails.
const CLAUDE_RESET_MARGIN: i64 = 60;

/// What an agent hears when the user declined a request or stopped the work.
const DECLINED: &str =
    "Not allowed: the SIECode user declined this request or sent a new instruction instead.";

/// What Claude Code hears when it asks the user through its question tool, which SIECode does
/// not show. The user did not see the question.
const UNASKED: &str = "SIECode cannot show this question to the user, who has not seen it. Ask it \
    in your reply and end the turn; the user answers in their next message.";

/// Back up the files an edit changes, so the user can review it. When that is not possible
/// the edit is refused with the reason, which the agent hears and the activity shows; the
/// user did not decline it.
fn capture_protected(
    project: &Path,
    id: &str,
    paths: &[&str],
    backups: &mut std::collections::BTreeMap<String, Vec<String>>,
    turn: &Turn<'_>,
) -> Result<(), String> {
    let refused = |reason: String| {
        let reason = format!(
            "SIECode {} refused this edit without asking the user: {reason}",
            env!("CARGO_PKG_VERSION")
        );
        (turn.warning)(&reason);
        Err(reason)
    };
    if id.is_empty() {
        return refused("the edit has no tool call id to keep its review under.".into());
    }
    if backups.contains_key(id) {
        return refused(format!("the tool call {id} was already approved once."));
    }
    match file_review::capture_agent_files(project, paths) {
        Ok(captured) => {
            for name in &captured.changed_outside {
                (turn.warning)(&format!(
                    "{name} changed outside the agent's edits since its last review; the review shows both"
                ));
            }
            backups.insert(id.into(), captured.paths);
            Ok(())
        }
        Err(error) => refused(format!(
            "its review backup could not be made: {error}. For reports use .siecode/reports/name.md and for temporary files use .siecode/scratch/name.ext inside this project."
        )),
    }
}

/// The models in Claude Code's answer to `initialize`. Its first, `default`, follows Claude
/// Code's recommendation; it is listed by the model it stands for. Older models it lists
/// as overflow are left out.
fn claude_models(answer: &Value) -> Vec<Model> {
    let listed = answer["models"].as_array().map_or(&[][..], Vec::as_slice);
    let default = listed
        .iter()
        .find(|model| model["value"] == "default")
        .and_then(|model| model["resolvedModel"].as_str());
    listed
        .iter()
        .filter(|model| model["overflow"] != true && model["value"] != "default")
        .filter_map(|model| {
            Some(Model {
                id: model["value"].as_str()?.to_owned(),
                name: model["displayName"].as_str()?.to_owned(),
                default: default.is_some() && model["resolvedModel"].as_str() == default,
                efforts: model["supportedEffortLevels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| Some(effort.as_str()?.to_owned()))
                    .collect(),
                default_effort: String::new(),
            })
        })
        .collect()
}

/// The models in Codex's answer to `model/list`.
fn codex_models(answer: &Value) -> Vec<Model> {
    let listed = answer["data"].as_array().map_or(&[][..], Vec::as_slice);
    listed
        .iter()
        .filter_map(|model| {
            let id = model["model"].as_str().or(model["id"].as_str())?;
            Some(Model {
                id: id.to_owned(),
                name: model["displayName"].as_str().unwrap_or(id).to_owned(),
                default: model["isDefault"] == true,
                efforts: model["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| Some(effort["reasoningEffort"].as_str()?.to_owned()))
                    .collect(),
                default_effort: model["defaultReasoningEffort"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect()
}

/// An agent's error as the user is told it. An agent's status says it is signed in as long as it
/// keeps credentials, even ones that expired, so a failed sign-in says where to sign in again.
fn failure(agent: &str, error: &str) -> String {
    let lower = error.to_lowercase();
    let signed_out = [
        "authenticat",
        "oauth",
        "unauthorized",
        "log in again",
        "login again",
    ]
    .iter()
    .any(|sign| lower.contains(sign));
    if signed_out {
        let page = agent.to_uppercase();
        format!("{agent}: {error} Sign in again in SETTINGS → {page} → Sign in again.")
    } else {
        format!("{agent}: {error}")
    }
}

/// Show the user a notice of the edit check, and make it a message to Codex. Codex records it
/// as the user's message; a tag keeps it out of the requests that the history divides tasks by.
fn tell_codex(notice: Option<String>, turn: &Turn<'_>) -> Option<String> {
    let notice = notice?;
    (turn.activity)("SIECode told Codex what its edit left behind", &notice);
    Some(format!(
        "<siecode_edit_check>\n{notice}</siecode_edit_check>"
    ))
}

/// Start an agent's program. While a tool of the user's servers works, the agent says nothing, so
/// with such servers it may be silent for as long as a tool may work, and a little longer.
fn start_wire(
    command: Command,
    project: &Path,
    servers: &[ToolServer],
    trace: Option<&Path>,
    notify: Box<dyn Fn() + Send>,
) -> Result<Wire, String> {
    let mut wire = Wire::start(command, project, Stdio::null(), trace, notify)?;
    if !servers.is_empty() {
        wire.silence = tool_servers::CALL + Duration::from_secs(60);
    }
    Ok(wire)
}

/// What the user is told when a tool server wants a form filled in or a page opened.
fn unshown(server: &str, question: &Value) -> String {
    let question = question.as_str().unwrap_or_default();
    format!("{server} asked for something SIECode cannot show, so it got no answer: {question}")
}

/// What the user is told when a tool server did not start.
fn not_started(server: &str, why: &str) -> String {
    let why = if why.is_empty() {
        ""
    } else {
        &format!(": {why}")
    };
    format!(
        "{server} did not start, so its tools are missing{why}. SETTINGS → TOOL SERVERS can check it."
    )
}

/// The name a Codex item is shown under, or None for messages and reasoning. Tools of other
/// servers have the name that all agents know them by.
fn codex_step(kind: &str, item: &Value) -> Option<String> {
    Some(match kind {
        "agentMessage" | "userMessage" | "reasoning" => return None,
        "commandExecution" => "run".into(),
        "fileChange" => "edit".into(),
        "webSearch" => "web search".into(),
        "mcpToolCall" => {
            let tool = item["tool"].as_str().unwrap_or("tool");
            match item["server"].as_str() {
                None | Some(tool_servers::OWN) => tool.to_owned(),
                Some(server) => tool_servers::tool_name(server, tool),
            }
        }
        other => other.to_owned(),
    })
}

/// A message to Claude Code: its images first, then the text. Claude takes no BMP, so a
/// BMP goes as PNG.
fn claude_content(text: &str, images: &[std::path::PathBuf]) -> Result<Value, String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut content = Vec::new();
    for image in crate::local_model::read_images(images)? {
        let (mime, bytes) = if image.mime == "image/bmp" {
            let decoded =
                image::load_from_memory(&image.bytes).map_err(|error| error.to_string())?;
            let mut png = std::io::Cursor::new(Vec::new());
            decoded
                .write_to(&mut png, image::ImageFormat::Png)
                .map_err(|error| error.to_string())?;
            ("image/png", png.into_inner())
        } else {
            (image.mime, image.bytes)
        };
        content.push(json!({"type":"image","source":{
            "type":"base64","media_type":mime,"data":STANDARD.encode(bytes)
        }}));
    }
    content.push(json!({"type":"text","text":text}));
    Ok(json!(content))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expired_sign_in_says_where_to_sign_in_again() {
        let error = "Failed to authenticate. OAuth session expired and could not be refreshed.";
        assert_eq!(
            failure("Claude Code", error),
            format!(
                "Claude Code: {error} Sign in again in SETTINGS → CLAUDE CODE → Sign in again."
            )
        );
        assert_eq!(failure("Codex", "stream closed"), "Codex: stream closed");
    }

    #[test]
    fn images_go_to_claude_as_base64_and_to_codex_as_paths() {
        let dir = tempfile::tempdir().unwrap();
        let bmp = dir.path().join("shot.bmp");
        image::RgbImage::new(2, 2).save(&bmp).unwrap();
        let content = claude_content("look", std::slice::from_ref(&bmp)).unwrap();
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert!(content[0]["source"]["data"].as_str().unwrap().len() > 10);
        assert_eq!(content[1], json!({"type":"text","text":"look"}));
        let input = Codex::message("look", std::slice::from_ref(&bmp)).unwrap();
        assert_eq!(input[1]["type"], "localImage");
        assert_eq!(input[1]["path"], bmp.to_string_lossy().as_ref());
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "not an image").unwrap();
        assert!(claude_content("look", &[text]).is_err());
    }

    /// The agent's side of a connection. When something is not as it should be, it ends, and the
    /// test hears of the closed connection.
    struct Fake;

    impl Fake {
        fn hear(&self) -> Value {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn say(&self, line: impl std::fmt::Display) {
            use std::io::Write;
            // Past the test's own output, which is kept back. That may have begun the line.
            let mut output = std::io::stdout();
            write!(output, "\n{line}\n")
                .and_then(|_| output.flush())
                .unwrap();
        }
    }

    /// A connection to an agent that does what `agent` says. It is the same test once more, in a
    /// program of its own, which gets no further than this.
    fn fixture(project: &Path, agent: impl FnOnce(&Fake)) -> Wire {
        const ITSELF: &str = "SIECODE_TEST_AGENT";
        if std::env::var_os(ITSELF).is_some() {
            agent(&Fake);
            // The test's folder goes with it.
            std::panic::resume_unwind(Box::new("the agent has ended"));
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "--nocapture",
                std::thread::current().name().unwrap(),
            ])
            .env(ITSELF, "1");
        // What it leaves behind when it is stopped goes with this test's folder.
        let left = project.join(".siecode");
        std::fs::create_dir_all(&left).unwrap();
        for folder in ["TMPDIR", "TEMP", "TMP"] {
            command.env(folder, &left);
        }
        start_wire(command, project, &[], None, Box::new(|| {})).expect("fixture transport")
    }

    fn pause(milliseconds: u64) {
        std::thread::sleep(Duration::from_millis(milliseconds));
    }

    #[test]
    fn an_agent_may_be_silent_as_long_as_a_tool_works() {
        let silence = |servers: &[ToolServer]| {
            let command = crate::platform::shell("exit");
            let project = std::env::temp_dir();
            let wire = start_wire(command, &project, servers, None, Box::new(|| {})).unwrap();
            wire.silence
        };
        assert!(silence(&[]) < tool_servers::CALL);
        assert!(silence(&[ToolServer::default()]) > tool_servers::CALL);
    }

    #[test]
    fn codex_approval_stream_and_resume() {
        let root = tempfile::tempdir().unwrap();
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"id":1,"result":{}}"#);
            agent.hear();
            let thread = agent.hear();
            assert_eq!(thread["method"], "thread/resume");
            assert_eq!(thread["params"]["threadId"], "existing");

            agent.say(r#"{"id":2,"result":{"thread":{"id":"existing"}}}"#);
            agent.hear();
            agent.say(r#"{"id":3,"result":{"turn":{"id":"t1"}}}"#);
            agent.say(r#"{"method":"item/commandExecution/requestApproval","id":9,"params":{"threadId":"existing","command":"git status"}}"#);
            let approval = agent.hear();
            assert_eq!(approval["result"]["decision"], "accept");

            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","phase":"commentary","text":"Looking."}}}"#);
            agent.say(r#"{"method":"item/agentMessage/delta","params":{"delta":"hello"}}"#);
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","phase":"final_answer","text":"hello"}}}"#);
            agent.say(r#"{"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"totalTokens":500},"modelContextWindow":1000}}}"#);
            agent.say(
                r#"{"method":"turn/completed","params":{"turn":{"id":"t1","status":"completed"}}}"#,
            );
            // The same process takes the next message; an instruction steers its turn.
            let next = agent.hear();
            assert_eq!(next["method"], "turn/start");
            assert_eq!(next["id"], 4);

            agent.say(r#"{"id":4,"result":{"turn":{"id":"t2"}}}"#);
            let steer = agent.hear();
            assert_eq!(steer["method"], "turn/steer");
            assert_eq!(steer["params"]["expectedTurnId"], "t2");

            agent.say(r#"{"id":5,"result":{"turnId":"t2"}}"#);
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","phase":"final_answer","text":"steered"}}}"#);
            agent.say(
                r#"{"method":"turn/completed","params":{"turn":{"id":"t2","status":"completed"}}}"#,
            );
            agent.hear();
            let reset = crate::usage_limits::now() + 300;
            agent.say(r#"{"id":6,"result":{"turn":{"id":"t3"}}}"#);
            agent.say(r#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":@}}}}"#.replace("@", &reset.to_string()));
            agent.say(r#"{"method":"turn/completed","params":{"turn":{"id":"t3","status":"failed","error":{"codexErrorInfo":"usageLimitExceeded","message":"Usage limit reached"}}}}"#);
            pause(5000);
        });
        let streamed = std::cell::RefCell::new(String::new());
        let messages = std::cell::RefCell::new(Vec::new());
        let context = std::cell::Cell::new((0, 0));
        let steering = std::cell::RefCell::new(Vec::new());
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|text| streamed.borrow_mut().push_str(text),
            activity: &|_, _| {},
            call: &|_, _, _, _| {},
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|request| {
                matches!(request.kind, Kind::Command("git status"))
                    && request.details.contains("git status")
            },
            message: &|text| messages.borrow_mut().push(text.to_owned()),
            context: &|used, window, _| context.set((used, window)),
            tasks: &|_| {},
            steer: &|| std::mem::take(&mut *steering.borrow_mut()),
            warning: &|_| {},
            images: &[],
            model: "",
            effort: "",
        };
        let mut codex = Codex::over(wire, root.path(), "existing").unwrap();
        let limits = root.path().join("codex-limits.json");
        codex.limits_file = Some(limits.clone());
        let result = codex.turn("status", &turn).unwrap();
        assert_eq!(streamed.take(), "hello");
        assert_eq!(result.answer, "hello");
        assert_eq!(result.session.as_deref(), Some("existing"));
        assert_eq!(*messages.borrow(), ["Looking."]);
        assert_eq!(context.get(), (500, 1000));
        steering.borrow_mut().push("also this".to_owned());
        let result = codex.turn("next", &turn).unwrap();
        assert_eq!(result.answer, "steered");
        assert!(codex.turn("more", &turn).is_err());
        let report: crate::usage_limits::Limits =
            serde_json::from_slice(&std::fs::read(limits).unwrap()).unwrap();
        let window = report.five_hours.unwrap();
        assert_eq!(window.used, 100.0);
        assert_eq!(Some(window.resets_at), codex.reset);
        assert!(
            codex
                .reset
                .is_some_and(|time| time > crate::usage_limits::now())
        );
    }

    #[test]
    fn codex_asks_before_another_servers_tool_runs() {
        let root = tempfile::tempdir().unwrap();
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"id":1,"result":{}}"#);
            agent.hear();
            agent.hear();
            agent.say(r#"{"method":"mcpServer/startupStatus/updated","params":{"name":"Gone","status":"failed","error":"program not found"}}"#);
            agent.say(r#"{"id":2,"result":{"thread":{"id":"existing"}}}"#);
            agent.hear();
            agent.say(r#"{"id":3,"result":{"turn":{"id":"t1"}}}"#);
            agent.say(r#"{"method":"item/started","params":{"item":{"type":"mcpToolCall","id":"c1","server":"Blender","tool":"execute_code","arguments":{"code":"sphere()"}}}}"#);
            let ask = r#"{"method":"mcpServer/elicitation/request","id":9,"params":{"threadId":"THREAD","serverName":"Blender","message":"Which name?","_meta":META}}"#;
            let meta = r#"{"codex_approval_kind":"mcp_tool_call","tool_name":"execute_code","tool_params":{"code":"import bpy\nsphere()"}}"#;
            let expected = ["accept", "decline", "cancel"];
            let asked = [("existing", meta), ("other", meta), ("existing", "null")];
            for ((thread, meta), expected) in asked.into_iter().zip(expected) {
                agent.say(ask.replace("THREAD", thread).replace("META", meta));
                let answer = agent.hear();
                assert_eq!(answer["result"]["action"], expected);
            }
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"mcpToolCall","id":"c1","server":"Blender","tool":"execute_code","status":"completed","result":{"content":[{"type":"text","text":"Done"},{"type":"image","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg=="}]}}}}"#);
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"mcpToolCall","id":"c2","server":"Blender","tool":"execute_code","status":"failed","result":null,"error":{"message":"user rejected MCP tool call"}}}}"#);
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","phase":"final_answer","text":"Ready"}}}"#);
            agent.say(
                r#"{"method":"turn/completed","params":{"turn":{"id":"t1","status":"completed"}}}"#,
            );
            pause(5000);
        });
        let calls = std::cell::RefCell::new(Vec::new());
        let asked = std::cell::RefCell::new(Vec::new());
        let results = std::cell::RefCell::new(Vec::new());
        let warnings = std::cell::RefCell::new(Vec::new());
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|_, _| {},
            call: &|_, name, reference, _| calls.borrow_mut().push(format!("{name} {reference}")),
            result: &|_, text, pictures| {
                results.borrow_mut().push((text.to_owned(), pictures.len()));
            },
            output: &|_, _| {},
            terminals: None,
            approval: &|request| {
                let rule = permissions::rule(&request.kind).unwrap();
                let line = format!("{}|{}|{}", request.title, request.details, rule.key);
                asked.borrow_mut().push(line);
                true
            },
            message: &|_| {},
            context: &|_, _, _| {},
            tasks: &|_| {},
            steer: &|| Vec::new(),
            warning: &|text| warnings.borrow_mut().push(text.to_owned()),
            images: &[],
            model: "",
            effort: "",
        };
        let mut codex = Codex::over(wire, root.path(), "existing").unwrap();
        assert_eq!(codex.turn("Add a sphere", &turn).unwrap().answer, "Ready");
        assert_eq!(*calls.borrow(), ["mcp__Blender__execute_code sphere()"]);
        // One question, for the request that belongs to this conversation.
        assert_eq!(
            *asked.borrow(),
            [
                "Codex · Blender · execute_code|code: import bpy\nsphere()|tool:mcp__Blender__execute_code"
            ]
        );
        let results = results.into_inner();
        assert_eq!(results[0], ("Done\n[picture]".to_owned(), 1));
        assert_eq!(results[1].0, "Error: user rejected MCP tool call");
        let warnings = warnings.into_inner();
        assert!(
            warnings[0].contains("Gone did not start") && warnings[0].contains("program not found")
        );
        assert!(warnings[1].contains("another conversation"));
        assert!(warnings[2].contains("cannot show") && warnings[2].contains("Which name?"));
    }

    #[test]
    fn codex_hears_what_its_edit_left_behind_while_the_turn_runs() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("Renderer.cs"),
            "class Renderer\n{\n    private int _rippleVertices;\n    private int _streaks;\n    public void Draw() { }\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("Checks.cs"),
            "class Checks\n{\n    void Run(Renderer r)\n    {\n        var n = Field<int>(r, \"_rippleVertices\");\n        n = Field<int>(r, \"_streaks\");\n    }\n}\n",
        )
        .unwrap();
        crate::project_search::sync(root.path(), &AtomicBool::new(false)).unwrap();
        // Codex asks to change Renderer.cs, applies the change once allowed, and must then be
        // told in the same turn that a string still names the field it removed. Then a command
        // removes another field before it fails.
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"id":1,"result":{}}"#);
            agent.hear();
            agent.hear();
            agent.say(r#"{"id":2,"result":{"thread":{"id":"existing"}}}"#);
            agent.hear();
            agent.say(r#"{"id":3,"result":{"turn":{"id":"t1"}}}"#);
            agent.say(r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"c1","changes":[{"path":"Renderer.cs","kind":{"type":"update"}}]}}}"#);
            agent.say(r#"{"method":"item/fileChange/requestApproval","id":9,"params":{"threadId":"existing","itemId":"c1"}}"#);
            let approval = agent.hear();
            assert_eq!(approval["result"]["decision"], "accept");

            let path = "Renderer.cs";
            let text = std::fs::read_to_string(path).unwrap();
            std::fs::write(path, text.replace("    private int _rippleVertices;\n", "")).unwrap();
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"fileChange","id":"c1","status":"completed","changes":[]}}}"#);
            let steer = agent.hear();
            assert_eq!(steer["method"], "turn/steer");
            assert_eq!(steer["params"]["expectedTurnId"], "t1");

            let notice = steer["params"]["input"][0]["text"].as_str().unwrap();
            assert!(notice.starts_with("<siecode_edit_check>"));
            assert!(notice.contains("Checks.cs:5 in a string"));

            agent
                .say(r#"{"id":@,"result":{"turnId":"t1"}}"#.replace("@", &steer["id"].to_string()));
            agent.say(r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"c2","command":"python tools/clean.py"}}}"#);
            let text = std::fs::read_to_string(path).unwrap();
            std::fs::write(path, text.replace("    private int _streaks;\n", "")).unwrap();
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c2","command":"python tools/clean.py","status":"failed","exitCode":1,"durationMs":300}}}"#);
            let steer = agent.hear();
            let notice = steer["params"]["input"][0]["text"].as_str().unwrap();
            assert!(notice.contains("what this command changed"));
            assert!(notice.contains("Checks.cs:6 in a string"));

            agent
                .say(r#"{"id":@,"result":{"turnId":"t1"}}"#.replace("@", &steer["id"].to_string()));
            agent.say(r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","phase":"final_answer","text":"noted"}}}"#);
            agent.say(
                r#"{"method":"turn/completed","params":{"turn":{"id":"t1","status":"completed"}}}"#,
            );
            pause(5000);
        });
        let activity = std::cell::RefCell::new(Vec::new());
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|title, text| activity.borrow_mut().push(format!("{title}: {text}")),
            call: &|_, _, _, _| {},
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|request| matches!(request.kind, Kind::Edit),
            message: &|_| {},
            context: &|_, _, _| {},
            tasks: &|_| {},
            steer: &Vec::new,
            warning: &|_| {},
            images: &[],
            model: "",
            effort: "",
        };
        let mut codex = Codex::over(wire, root.path(), "existing").unwrap();
        codex.limits_file = None;
        let result = codex.turn("remove the field", &turn).unwrap();
        assert_eq!(result.answer, "noted");
        let activity = activity.borrow();
        assert!(
            activity.iter().any(|entry| entry
                .contains("_rippleVertices is no longer defined in Renderer.cs:")),
            "{activity:?}"
        );
    }

    #[test]
    fn only_silence_ends_a_long_request() {
        let root = tempfile::tempdir().unwrap();
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"id":1,"result":{}}"#);
            agent.hear();
            agent.hear();
            agent.say(r#"{"id":2,"result":{"thread":{"id":"t"}}}"#);
            agent.hear();
            agent.say(r#"{"id":3,"result":{"turn":{"id":"t1"}}}"#);
            for _ in 0..6 {
                agent.say(
                    r#"{"method":"item/commandExecution/outputDelta","params":{"delta":"."}}"#,
                );
                pause(500);
            }
            pause(60000);
        });
        let mut codex = Codex::over(wire, root.path(), "").unwrap();
        codex.wire.silence = Duration::from_millis(1500);
        let output = std::cell::RefCell::new(String::new());
        let started = Instant::now();
        let Err(error) = codex.turn(
            "work",
            &Turn {
                cancelled: &AtomicBool::new(false),
                delta: &|_| {},
                activity: &|_, _| {},
                call: &|_, _, _, _| {},
                result: &|_, _, _| {},
                output: &|_, text| output.borrow_mut().push_str(text),
                terminals: None,
                approval: &|_| false,
                message: &|_| {},
                context: &|_, _, _| {},
                tasks: &|_| {},
                steer: &Vec::new,
                warning: &|_| {},
                images: &[],
                model: "",
                effort: "",
            },
        ) else {
            panic!("the request outlived the silence");
        };
        assert_eq!(error, "The agent stopped responding.");
        // Steady output kept the request alive past the silence limit.
        assert_eq!(output.take(), "......");
        assert!(started.elapsed() > Duration::from_millis(3000));
    }

    #[test]
    fn claude_reset_belongs_only_to_the_interrupted_turn() {
        let root = tempfile::tempdir().unwrap();
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success"}}"#);
            agent.hear();
            agent.say(r#"{"type":"user","isReplay":true}"#);
            let reset = crate::usage_limits::now() + 300;
            agent.say(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":@}}"#.replace("@", &reset.to_string()));
            agent.say(r#"{"type":"assistant","error":"rate_limit"}"#);
            agent.say(r#"{"type":"result","session_id":"fixture","result":"Limit reached","is_error":true}"#);
            agent.hear();
            agent.say(r#"{"type":"user","isReplay":true}"#);
            agent.say(
                r#"{"type":"result","session_id":"fixture","result":"done","is_error":false}"#,
            );
        });
        let mut claude = Claude::over(wire, root.path(), "").unwrap();
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|_, _| {},
            call: &|_, _, _, _| {},
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|_| false,
            message: &|_| {},
            context: &|_, _, _| {},
            tasks: &|_| {},
            steer: &Vec::new,
            warning: &|_| {},
            images: &[],
            model: "",
            effort: "",
        };
        assert!(claude.turn(Some("work"), &turn).is_err());
        let reset = claude.reset.unwrap();
        assert!(reset > crate::usage_limits::now());
        // A message sent at the reported reset can still meet the limit, so the conversation
        // continues a minute later.
        let mut running = Running::Claude(claude);
        assert_eq!(running.reset_after_failure(), Some(reset + 60));
        let answer = running.turn(Some("continue"), &turn).unwrap().answer;
        assert_eq!(answer, "done");
        assert_eq!(running.reset_after_failure(), None);
    }

    #[test]
    fn claude_declines_without_user_approval() {
        let root = tempfile::tempdir().unwrap();
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success"}}"#);
            agent.hear();
            agent.say(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":[{"type":"text","text":"x"}]}}"#);
            agent.say(r#"{"type":"control_request","request_id":"tool-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git status"}}}"#);
            let approval = agent.hear();
            assert_eq!(approval["response"]["response"]["behavior"], "deny");

            agent.say(
                r#"{"type":"result","session_id":"fixture","result":"declined","is_error":false}"#,
            );
        });
        let mut claude = Claude::over(wire, root.path(), "").unwrap();
        let result = claude
            .turn(
                Some("status"),
                &Turn {
                    cancelled: &AtomicBool::new(false),
                    delta: &|_| {},
                    activity: &|_, _| {},
                    call: &|_, _, _, _| {},
                    result: &|_, _, _| {},
                    output: &|_, _| {},
                    terminals: None,
                    approval: &|_| false,
                    message: &|_| {},
                    context: &|_, _, _| {},
                    tasks: &|_| {},
                    steer: &Vec::new,
                    warning: &|_| {},
                    images: &[],
                    model: "",
                    effort: "",
                },
            )
            .unwrap();
        assert_eq!(result.answer, "declined");
        assert_eq!(result.session.as_deref(), Some("fixture"));
    }

    #[test]
    fn a_question_that_is_not_shown_does_not_count_as_declined() {
        let root = tempfile::tempdir().unwrap();
        // The fixture answers with the message that Claude Code heard.
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success"}}"#);
            agent.hear();
            agent.say(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":[{"type":"text","text":"x"}]}}"#);
            agent.say(r#"{"type":"control_request","request_id":"tool-1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which portrait?","header":"Portrait","options":[{"label":"A","description":"a"},{"label":"B","description":"b"}],"multiSelect":false}]}}}"#);
            let answer = agent.hear();
            assert_eq!(answer["response"]["response"]["behavior"], "deny");

            agent.say(r#"{"type":"control_request","request_id":"form-1","request":{"subtype":"elicitation","mcp_server_name":"Blender","message":"Which name?","mode":"form"}}"#);
            let form = agent.hear();
            assert_eq!(form["response"]["request_id"], "form-1");
            assert_eq!(form["response"]["response"]["action"], "cancel");

            let result = &answer["response"]["response"]["message"];
            agent.say(
                json!({"type":"result","session_id":"fixture","result":result,"is_error":false}),
            );
        });
        let mut claude = Claude::over(wire, root.path(), "").unwrap();
        let asked = std::cell::Cell::new(false);
        let warnings = std::cell::RefCell::new(Vec::new());
        let result = claude
            .turn(
                Some("choose"),
                &Turn {
                    cancelled: &AtomicBool::new(false),
                    delta: &|_| {},
                    activity: &|_, _| {},
                    call: &|_, _, _, _| {},
                    result: &|_, _, _| {},
                    output: &|_, _| {},
                    terminals: None,
                    approval: &|_| {
                        asked.set(true);
                        true
                    },
                    message: &|_| {},
                    context: &|_, _, _| {},
                    tasks: &|_| {},
                    steer: &Vec::new,
                    warning: &|text| warnings.borrow_mut().push(text.to_owned()),
                    images: &[],
                    model: "",
                    effort: "",
                },
            )
            .unwrap();
        assert_eq!(result.answer, UNASKED);
        // The user was never asked, so nothing says that they declined.
        assert!(!asked.get());
        // A program's form is not shown either, and the user hears of it.
        let warnings = warnings.into_inner();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Blender") && warnings[0].contains("Which name?"));
    }

    #[test]
    fn claude_lists_its_models_and_takes_the_chosen_one_before_the_message() {
        let root = tempfile::tempdir().unwrap();
        // The model goes first, and once: the second turn with the same model sends none.
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)"},{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5"},{"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet 5.5"},{"value":"claude-opus-4-7","resolvedModel":"claude-opus-4-7","displayName":"Opus 4.7","overflow":true}]}}}"#);
            for answer in ["one", "two"] {
                let mut first = agent.hear();
                if answer == "one" {
                    assert_eq!(first["request"]["subtype"], "set_model");
                    assert_eq!(first["request"]["model"], "sonnet");
                    first = agent.hear();
                }
                assert_eq!(first["type"], "user");

                agent.say(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":[{"type":"text","text":"x"}]}}"#);
                agent.say(
                    r#"{"type":"result","session_id":"fixture","result":"@","is_error":false}"#
                        .replace("@", answer),
                );
            }
        });
        let mut claude = Claude::over(wire, root.path(), "").unwrap();
        let named: Vec<_> = claude
            .models
            .iter()
            .map(|model| (model.id.as_str(), model.name.as_str(), model.default))
            .collect();
        assert_eq!(
            named,
            [("opus", "Opus 5.5", true), ("sonnet", "Sonnet 5.5", false)]
        );
        for answer in ["one", "two"] {
            let turn = Turn {
                cancelled: &AtomicBool::new(false),
                delta: &|_| {},
                activity: &|_, _| {},
                call: &|_, _, _, _| {},
                result: &|_, _, _| {},
                output: &|_, _| {},
                terminals: None,
                approval: &|_| false,
                message: &|_| {},
                context: &|_, _, _| {},
                tasks: &|_| {},
                steer: &Vec::new,
                warning: &|_| {},
                images: &[],
                model: "sonnet",
                effort: "",
            };
            assert_eq!(claude.turn(Some("hi"), &turn).unwrap().answer, answer);
        }
    }

    /// Both agents list their models: `cargo test live_models -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the installed, signed-in Claude Code and Codex"]
    fn live_models_are_listed_by_both_agents() {
        let root = tempfile::tempdir().unwrap();
        for agent in [Agent::Claude, Agent::Codex] {
            let listed = models(&agent, root.path()).unwrap();
            eprintln!("{listed:?}");
            assert_eq!(listed.iter().filter(|model| model.default).count(), 1);
        }
    }

    #[test]
    fn codex_models_are_read_from_its_list() {
        let listed = json!({"data":[
            {"id":"gpt-6.2-sol","model":"gpt-6.2-sol","displayName":"GPT-6.2-Sol","isDefault":true,
             "supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}],
             "defaultReasoningEffort":"high"},
            {"id":"gpt-6-luna","model":"gpt-6-luna","displayName":"GPT-6-Luna","isDefault":false}
        ],"nextCursor":null});
        assert_eq!(
            codex_models(&listed),
            [
                Model {
                    id: "gpt-6.2-sol".into(),
                    name: "GPT-6.2-Sol".into(),
                    default: true,
                    efforts: vec!["low".into(), "high".into()],
                    default_effort: "high".into(),
                },
                Model {
                    id: "gpt-6-luna".into(),
                    name: "GPT-6-Luna".into(),
                    default: false,
                    efforts: Vec::new(),
                    default_effort: String::new(),
                },
            ]
        );
    }

    #[test]
    fn claude_tool_results_are_paired_with_their_calls() {
        let root = tempfile::tempdir().unwrap();
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success"}}"#);
            agent.hear();
            agent.say(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":[{"type":"text","text":"x"}]}}"#);
            agent.say(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Read","input":{"file_path":"x.rs"}},{"type":"tool_use","id":"b","name":"Grep","input":{"pattern":"fn"}}]}}"#);
            agent.say(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":[{"type":"text","text":"found"}]},{"type":"tool_result","tool_use_id":"a","content":"fn main"}]}}"#);
            agent.say(
                r#"{"type":"result","session_id":"fixture","result":"done","is_error":false}"#,
            );
        });
        let calls = std::cell::RefCell::new(Vec::new());
        let results = std::cell::RefCell::new(Vec::new());
        let mut claude = Claude::over(wire, root.path(), "").unwrap();
        claude
            .turn(
                Some("look"),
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
                    result: &|id, text, _| {
                        results.borrow_mut().push((id.to_owned(), text.to_owned()))
                    },
                    output: &|_, _| {},
                    terminals: None,
                    approval: &|_| false,
                    message: &|_| {},
                    context: &|_, _, _| {},
                    tasks: &|_| {},
                    steer: &Vec::new,
                    warning: &|_| {},
                    images: &[],
                    model: "",
                    effort: "",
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

    /// Both agents compact on request: `cargo test live_compact -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the installed, signed-in Claude Code and Codex"]
    fn live_compact_reaches_both_agents() {
        let root = tempfile::tempdir().unwrap();
        let compactions = std::cell::Cell::new(0usize);
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|_, _| {},
            call: &|_, _, _, _| {},
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|_| false,
            message: &|_| {},
            context: &|_, _, count| compactions.set(count),
            tasks: &|_| {},
            steer: &Vec::new,
            warning: &|text| eprintln!("warning: {text}"),
            images: &[],
            model: "",
            effort: "",
        };
        let ask = "Remember the word PELICAN. Reply only with OK.";
        let mut claude =
            Running::Claude(Claude::start(root.path(), "", &[], None, Box::new(|| {})).unwrap());
        claude.turn(Some(ask), &turn).unwrap();
        let compacted = claude.turn(Some(COMPACT), &turn).unwrap();
        eprintln!(
            "claude: {:?} · compactions {}",
            compacted.answer,
            compactions.get()
        );
        let after = claude
            .turn(
                Some("Which word did I ask you to remember? One word."),
                &turn,
            )
            .unwrap();
        eprintln!("claude after: {}", after.answer);
        assert!(compactions.get() >= 1);
        compactions.set(0);
        let mut codex =
            Running::Codex(Codex::start(root.path(), "", &[], None, Box::new(|| {})).unwrap());
        codex.turn(Some(ask), &turn).unwrap();
        let compacted = codex.turn(Some(COMPACT), &turn).unwrap();
        eprintln!(
            "codex: {:?} · compactions {}",
            compacted.answer,
            compactions.get()
        );
        let after = codex
            .turn(
                Some("Which word did I ask you to remember? One word."),
                &turn,
            )
            .unwrap();
        eprintln!("codex after: {}", after.answer);
        assert!(compactions.get() >= 1);
    }

    /// Both agents see an attached image: `cargo test live_image -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the installed, signed-in Claude Code and Codex"]
    fn live_image_reaches_both_agents() {
        let root = tempfile::tempdir().unwrap();
        let red = root.path().join("colour.bmp");
        image::RgbImage::from_pixel(64, 64, image::Rgb([220, 20, 20]))
            .save(&red)
            .unwrap();
        let images = [red];
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|_, _| {},
            call: &|_, _, _, _| {},
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|_| false,
            message: &|_| {},
            context: &|_, _, _| {},
            tasks: &|_| {},
            steer: &Vec::new,
            warning: &|_| {},
            images: &images,
            model: "",
            effort: "",
        };
        let ask = "Which colour fills the attached image? Reply with one lowercase word.";
        let mut claude = Claude::start(root.path(), "", &[], None, Box::new(|| {})).unwrap();
        let answer = claude.turn(Some(ask), &turn).unwrap().answer;
        eprintln!("claude: {answer}");
        assert!(answer.to_lowercase().contains("red"), "{answer}");
        let mut codex = Codex::start(root.path(), "", &[], None, Box::new(|| {})).unwrap();
        let answer = codex.turn(ask, &turn).unwrap().answer;
        eprintln!("codex: {answer}");
        assert!(answer.to_lowercase().contains("red"), "{answer}");
    }

    /// Runs the installed Claude Code: `cargo test live_claude -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the installed, signed-in Claude Code"]
    fn live_claude_continues_when_a_background_command_ends() {
        let root = tempfile::tempdir().unwrap();
        let log = |label: &str, text: &str| {
            eprintln!("{label}: {}", text.lines().next().unwrap_or_default())
        };
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|text, _| log("activity", text),
            call: &|_, name, reference, _| log("call", &format!("{name} {reference}")),
            result: &|_, text, _| log("result", text),
            output: &|_, _| {},
            terminals: None,
            approval: &|_| true,
            message: &|text| log("message", text),
            context: &|used, window, _| log("context", &format!("{used}/{window}")),
            tasks: &|tasks| log("tasks", &tasks.join(", ")),
            steer: &Vec::new,
            warning: &|_| {},
            images: &[],
            model: "",
            effort: "",
        };
        let mut claude = Claude::start(root.path(), "", &[], None, Box::new(|| {})).unwrap();
        let first = claude
            .turn(
                Some("Run this exact shell command in the background (run_in_background): sleep 8; echo finished-ok . Then reply only with the word STARTED."),
                &turn,
            )
            .unwrap();
        eprintln!("answer: {}", first.answer);
        let started = Instant::now();
        while !claude.stirring() {
            assert!(
                started.elapsed() < Duration::from_secs(90),
                "Claude Code did not continue"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        let own = claude.turn(None, &turn).unwrap();
        eprintln!("own turn: {}", own.answer);
        let second = claude
            .turn(Some("Reply only with the word SECOND."), &turn)
            .unwrap();
        assert!(second.answer.contains("SECOND"), "{}", second.answer);
    }

    /// Runs the installed Codex: `cargo test live_codex -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the installed, signed-in Codex"]
    fn live_codex_keeps_background_commands_between_messages() {
        let root = tempfile::tempdir().unwrap();
        let log = |label: &str, text: &str| {
            eprintln!("{label}: {}", text.lines().next().unwrap_or_default())
        };
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|text, _| log("activity", text),
            call: &|_, name, reference, _| log("call", &format!("{name} {reference}")),
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|_| true,
            message: &|text| log("message", text),
            context: &|used, window, _| log("context", &format!("{used}/{window}")),
            tasks: &|_| {},
            steer: &Vec::new,
            warning: &|_| {},
            images: &[],
            model: "",
            effort: "",
        };
        let mut codex = Codex::start(root.path(), "", &[], None, Box::new(|| {})).unwrap();
        let first = codex
            .turn(
                "Start this PowerShell command so it keeps running in the background and do not wait for it: Start-Sleep -Seconds 15; 'finished-ok' | Out-File done.txt . Then reply only with the word STARTED.",
                &turn,
            )
            .unwrap();
        eprintln!("answer: {}", first.answer);
        let done = root.path().join("done.txt");
        let started = Instant::now();
        while !done.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(90),
                "the background command died"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        let second = codex
            .turn("Reply only with the word SECOND.", &turn)
            .unwrap();
        assert!(second.answer.contains("SECOND"), "{}", second.answer);
        assert_eq!(second.session, first.session);
    }

    /// Runs the installed Codex: `cargo test live_codex_hears -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the installed, signed-in Codex"]
    fn live_codex_hears_what_its_edit_left_behind() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("Renderer.cs"),
            "class Renderer\n{\n    private int _rippleVertices;\n    public void Draw() { }\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("Checks.cs"),
            "class Checks\n{\n    void Run(Renderer r)\n    {\n        var n = Field<int>(r, \"_rippleVertices\");\n    }\n}\n",
        )
        .unwrap();
        crate::project_search::sync(root.path(), &AtomicBool::new(false)).unwrap();
        let log = |label: &str, text: &str| {
            eprintln!("{label}: {}", text.lines().next().unwrap_or_default())
        };
        let notices = std::cell::RefCell::new(Vec::new());
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|title, text| {
                log("activity", title);
                if title.contains("left behind") {
                    notices.borrow_mut().push(text.to_owned());
                }
            },
            call: &|_, name, reference, _| log("call", &format!("{name} {reference}")),
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|_| true,
            message: &|text| log("message", text),
            context: &|_, _, _| {},
            tasks: &|_| {},
            steer: &Vec::new,
            warning: &|text| log("warning", text),
            images: &[],
            model: "",
            effort: "",
        };
        let mut codex = Codex::start(root.path(), "", &[], None, Box::new(|| {})).unwrap();
        let result = codex
            .turn(
                "In Renderer.cs, delete only the line that declares _rippleVertices, with apply_patch. Do not read or search any other file. If SIECode tells you anything after the edit, quote it exactly in your reply; otherwise reply NONE.",
                &turn,
            )
            .unwrap();
        eprintln!("answer: {}", result.answer);
        let after = std::fs::read_to_string(root.path().join("Renderer.cs")).unwrap();
        assert!(!after.contains("_rippleVertices"), "{after}");
        assert!(!notices.borrow().is_empty(), "SIECode sent no notice");
        assert!(result.answer.contains("Checks.cs:5"), "{}", result.answer);
    }

    /// One Codex trial of tests/left_behind_benchmark.py, which prepares the project and passes
    /// the trial in the environment: the prompt, the SIECode build that serves the map, whether
    /// Codex hears what its edits leave behind, and the files for the result and the wire.
    #[test]
    #[ignore = "run by tests/left_behind_benchmark.py"]
    fn bench_codex_trial() {
        let setting = |name: &str| std::env::var(name).unwrap_or_default();
        let project = std::path::PathBuf::from(setting("SIECODE_BENCH_PROJECT"));
        let (model, effort) = (
            setting("SIECODE_BENCH_MODEL"),
            setting("SIECODE_BENCH_EFFORT"),
        );
        let mut command = Agent::Codex.executable().unwrap();
        let map = std::path::PathBuf::from(setting("SIECODE_BENCH_MAP"));
        Agent::Codex.prepare_with(&mut command, &project, &map, None, &[]);
        command.args([
            "-c",
            "memories.generate_memories=false",
            "-c",
            "memories.use_memories=false",
            "app-server",
            "--listen",
            "stdio://",
        ]);
        // Codex's commands inherit the environment, and the trial's settings are not theirs.
        for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("SIECODE_BENCH_")) {
            command.env_remove(name);
        }
        let trace = std::path::PathBuf::from(setting("SIECODE_BENCH_TRACE"));
        let wire = start_wire(command, &project, &[], Some(&trace), Box::new(|| {})).unwrap();
        let mut codex = Codex::over(wire, &project, "").unwrap();
        codex.check_edits = setting("SIECODE_BENCH_WARN") == "1";
        let notices = std::cell::RefCell::new(Vec::new());
        let commands = std::cell::RefCell::new(Vec::new());
        let calls = std::cell::RefCell::new(Vec::new());
        let edits = std::cell::Cell::new(0);
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|title, text| {
                if title.contains("left behind") {
                    notices.borrow_mut().push(text.to_owned());
                }
            },
            call: &|_, name, reference, _| calls.borrow_mut().push(json!([name, reference])),
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            // Edits and builds go ahead. The game and its checks need a session that the
            // project says only CI has.
            approval: &|request| match request.kind {
                Kind::Edit => {
                    edits.set(edits.get() + 1);
                    true
                }
                Kind::Command(line) => {
                    let lower = line.to_lowercase();
                    let allowed = ![
                        "dotnet run",
                        "dotnet test",
                        "drizzle_session",
                        "checks.dll",
                        "checks.exe",
                        "drizzle.dll",
                        "drizzle.exe",
                    ]
                    .iter()
                    .any(|word| lower.contains(word));
                    commands
                        .borrow_mut()
                        .push(json!({"command": line, "allowed": allowed}));
                    allowed
                }
                _ => false,
            },
            message: &|_| {},
            context: &|_, _, _| {},
            tasks: &|_| {},
            steer: &Vec::new,
            warning: &|text| eprintln!("warning: {text}"),
            images: &[],
            model: &model,
            effort: &effort,
        };
        let started = Instant::now();
        let (answer, error) = match codex.turn(&setting("SIECODE_BENCH_PROMPT"), &turn) {
            Ok(inspection) => (inspection.answer, None),
            Err(error) => (String::new(), Some(error)),
        };
        let record = json!({
            "answer": answer,
            "error": error,
            "seconds": started.elapsed().as_secs_f64(),
            "notices": notices.take(),
            "commands": commands.take(),
            "calls": calls.take(),
            "edits": edits.get(),
        });
        std::fs::write(setting("SIECODE_BENCH_RESULT"), record.to_string()).unwrap();
    }

    #[test]
    fn claude_turns_of_its_own_never_answer_the_user() {
        let root = tempfile::tempdir().unwrap();
        // Resumed, Claude Code first answers that a background command ended, then takes up
        // the message. Later a background command ends while no turn runs.
        let wire = fixture(root.path(), |agent| {
            agent.hear();
            agent.say(r#"{"type":"control_response","response":{"request_id":"siecode-init","subtype":"success"}}"#);
            agent.hear();
            agent.say(r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"description":"cargo test"}]}"#);
            agent.say(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"The tests stopped."}]}}"#);
            agent.say(r#"{"type":"result","session_id":"s","result":"The tests stopped.","is_error":false}"#);
            agent.say(r#"{"type":"user","isReplay":true,"message":{"role":"user","content":[{"type":"text","text":"x"}]}}"#);
            agent.say(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looking."}],"usage":{"input_tokens":10,"cache_read_input_tokens":990}}}"#);
            agent.say(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}}]}}"#);
            agent.say(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"All fine."}]}}"#);
            agent.say(r#"{"type":"result","session_id":"s","result":"All fine.","is_error":false,"modelUsage":{"m":{"contextWindow":1000000}}}"#);
            pause(300);
            agent.say(r#"{"type":"system","subtype":"init"}"#);
            agent.say(r#"{"type":"result","session_id":"s","result":"The build finished.","is_error":false}"#);
            pause(5000);
        });
        let messages = std::cell::RefCell::new(Vec::new());
        let tasks = std::cell::RefCell::new(Vec::new());
        let context = std::cell::Cell::new((0, 0));
        let turn = Turn {
            cancelled: &AtomicBool::new(false),
            delta: &|_| {},
            activity: &|_, _| {},
            call: &|_, _, _, _| {},
            result: &|_, _, _| {},
            output: &|_, _| {},
            terminals: None,
            approval: &|_| false,
            message: &|text| messages.borrow_mut().push(text.to_owned()),
            context: &|used, window, _| context.set((used, window)),
            tasks: &|list| tasks.borrow_mut().extend_from_slice(list),
            steer: &Vec::new,
            warning: &|_| {},
            images: &[],
            model: "",
            effort: "",
        };
        let mut claude = Claude::over(wire, root.path(), "").unwrap();
        let answer = claude.turn(Some("status"), &turn).unwrap();
        assert_eq!(answer.answer, "All fine.");
        assert_eq!(answer.session.as_deref(), Some("s"));
        assert_eq!(*messages.borrow(), ["The tests stopped.", "Looking."]);
        assert_eq!(*tasks.borrow(), ["cargo test"]);
        assert_eq!(context.get(), (1000, 200_000));
        let started = Instant::now();
        while !claude.stirring() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "no turn of its own"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let own = claude.turn(None, &turn).unwrap();
        assert_eq!(own.answer, "The build finished.");
        assert_eq!(claude.window, 1_000_000);
    }
}
