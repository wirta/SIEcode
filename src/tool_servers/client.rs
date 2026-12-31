// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The connection to tool servers for the local agent and for the settings, which show what a
//! server offers. It speaks the Model Context Protocol on the server's input and output.
use super::{CALL, START, ToolServer, tool_name};
use crate::wire::Wire;
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A tool as its server describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// The JSON schema of its arguments.
    pub input: Value,
}

impl Tool {
    /// The tool as a function that a model server takes, under the name agents know it by.
    pub fn function(&self, name: &str) -> Value {
        let mut input = self.input.clone();
        // A tool without arguments may leave these out, which not every model server takes.
        if !input.is_object() {
            input = json!({});
        }
        input["type"] = json!("object");
        if !input["properties"].is_object() {
            input["properties"] = json!({});
        }
        json!({"type":"function", "function":{
            "name":name, "description":self.description,
            "parameters":input
        }})
    }
}

/// A running tool server. It ends with this.
pub struct Connection {
    server: ToolServer,
    wire: Wire,
    /// The id of the next request.
    next: u64,
    /// The end of what the server wrote beside its messages, which tells why it failed.
    errors: Arc<Mutex<Vec<u8>>>,
    /// It broke the connection or answered what is no message.
    lost: bool,
    /// What it offers, also the tools that are switched off.
    pub tools: Vec<Tool>,
}

impl Connection {
    /// Start the server in the project's folder and ask what it offers.
    pub fn open(
        server: &ToolServer,
        project: &Path,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        let name = &server.name;
        let words = server.words();
        let (program, arguments) = words
            .split_first()
            .ok_or_else(|| format!("{name} has no command"))?;
        let mut command = Command::new(crate::found_program(program));
        command.args(arguments);
        let mut wire = Wire::start(command, project, Stdio::piped(), None, Box::new(|| {}))
            .map_err(|error| format!("{name} did not start: {program}: {error}"))?;
        wire.silence = START;
        let errors = Arc::default();
        if let Some(from) = wire.child.stderr.take() {
            keep_end(from, Arc::clone(&errors));
        }
        let mut connection = Self {
            server: server.clone(),
            wire,
            next: 1,
            errors,
            lost: false,
            tools: Vec::new(),
        };
        match connection.introduce(cancelled) {
            Ok(()) => Ok(connection),
            Err(error) => Err(format!("{name} did not start: {}", connection.why(error))),
        }
    }

    fn introduce(&mut self, cancelled: &AtomicBool) -> Result<(), String> {
        let version = crate::mcp::VERSIONS[crate::mcp::VERSIONS.len() - 1];
        let hello = json!({"protocolVersion":version, "capabilities":{},
            "clientInfo":{"name":"siecode", "version":env!("CARGO_PKG_VERSION")}});
        self.request("initialize", hello, cancelled)?;
        self.send(&json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))?;
        let mut page = json!({});
        // A server that always names another page would never end.
        for _ in 0..100 {
            let listed = self.request("tools/list", page, cancelled)?;
            let tools = listed["tools"].as_array().into_iter().flatten();
            self.tools.extend(tools.filter_map(|tool| {
                Some(Tool {
                    name: tool["name"].as_str()?.to_owned(),
                    description: tool["description"].as_str().unwrap_or_default().to_owned(),
                    input: tool["inputSchema"].clone(),
                })
            }));
            match listed["nextCursor"].as_str() {
                Some(cursor) => page = json!({"cursor":cursor}),
                None => break,
            }
        }
        self.wire.silence = CALL;
        Ok(())
    }

    /// Its tools that are switched on, each with the name that the agent knows it by.
    fn offered(&self) -> impl Iterator<Item = (String, &Tool)> {
        let on = self
            .tools
            .iter()
            .filter(|tool| self.server.offers(&tool.name));
        on.map(|tool| (tool_name(&self.server.name, &tool.name), tool))
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        let sent = self.wire.send(message);
        self.lost |= sent.is_err();
        sent
    }

    /// Ask the server and wait for its answer.
    fn request(
        &mut self,
        method: &str,
        params: Value,
        cancelled: &AtomicBool,
    ) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}))?;
        let mut heard = Instant::now();
        loop {
            if cancelled.load(Ordering::Acquire) {
                let stop = json!({"requestId":id, "reason":"The user stopped it"});
                self.send(
                    &json!({"jsonrpc":"2.0", "method":"notifications/cancelled", "params":stop}),
                )?;
                return Err("Stopped by the user".into());
            }
            let next = self.wire.next(Duration::from_millis(100));
            self.lost |= next.is_err();
            let Some(message) = next? else {
                if heard.elapsed() > self.wire.silence {
                    self.lost = true;
                    return Err("It does not answer".into());
                }
                continue;
            };
            heard = Instant::now();
            if message["method"].is_string() {
                self.decline(&message)?;
            } else if message["id"] == id {
                return match message["error"]["message"].as_str() {
                    Some(error) => Err(error.to_owned()),
                    None => Ok(message["result"].clone()),
                };
            }
            // Anything else answers a request that was stopped.
        }
    }

    /// Answer what the server asks. SIECode offers servers nothing but its presence, and a
    /// notification needs no answer.
    fn decline(&mut self, asked: &Value) -> Result<(), String> {
        let Some(id) = asked.get("id") else {
            return Ok(());
        };
        let mut answer = json!({"jsonrpc":"2.0", "id":id});
        if asked["method"] == "ping" {
            answer["result"] = json!({});
        } else {
            answer["error"] = json!({"code":-32601, "message":"SIECode does not offer this"});
        }
        self.send(&answer)
    }

    /// Why the server failed: the error, and what the server itself wrote last.
    fn why(&self, error: String) -> String {
        if !self.lost {
            return error;
        }
        // The program may have ended just now, and its last words are still on their way.
        std::thread::sleep(Duration::from_millis(200));
        let errors = self.errors.lock().expect("server errors lock");
        let text = String::from_utf8_lossy(&errors);
        let lines: Vec<_> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        match &lines[lines.len().saturating_sub(3)..] {
            [] => error,
            last => format!("{error}\n{}", last.join("\n")),
        }
    }
}

/// Keep the end of what a server writes beside its messages.
fn keep_end(mut from: impl Read + Send + 'static, kept: Arc<Mutex<Vec<u8>>>) {
    const LIMIT: usize = 4096;
    std::thread::spawn(move || {
        let mut read = [0; 1024];
        while let Ok(count @ 1..) = from.read(&mut read) {
            let mut kept = kept.lock().expect("server errors lock");
            kept.extend(&read[..count]);
            let over = kept.len().saturating_sub(LIMIT);
            kept.drain(..over);
        }
    });
}

/// What a tool returned.
pub struct Answer {
    /// Its blocks of text and pictures.
    pub content: Value,
    pub failed: bool,
}

/// The servers of one conversation with the local agent. They stay open between its messages.
#[derive(Default)]
pub struct Connections(Mutex<Vec<Connection>>);

impl Connections {
    /// Have exactly these servers open. `starting` hears the name of each one that has to be
    /// started, and `failed` why one could not be.
    pub fn keep(
        &self,
        servers: &[ToolServer],
        project: &Path,
        cancelled: &AtomicBool,
        starting: &dyn Fn(&str),
        failed: &dyn Fn(String),
    ) {
        let mut open = self.0.lock().expect("tool servers lock");
        let mut before = std::mem::take(&mut *open);
        for server in servers {
            let known = before
                .iter()
                .position(|connection| connection.server == *server && !connection.lost);
            if let Some(known) = known {
                open.push(before.swap_remove(known));
                continue;
            }
            starting(&server.name);
            match Connection::open(server, project, cancelled) {
                Ok(connection) => open.push(connection),
                Err(error) => failed(error),
            }
        }
    }

    /// The tools that are switched on, as functions for the model.
    pub fn functions(&self) -> Vec<Value> {
        let open = self.0.lock().expect("tool servers lock");
        let tools = open.iter().flat_map(Connection::offered);
        tools.map(|(name, tool)| tool.function(&name)).collect()
    }

    /// Whether a tool of this name is open and switched on.
    pub fn offers(&self, name: &str) -> bool {
        let open = self.0.lock().expect("tool servers lock");
        let mut tools = open.iter().flat_map(Connection::offered);
        tools.any(|(known, _)| known == name)
    }

    /// Call the tool of this name.
    pub fn call(
        &self,
        name: &str,
        arguments: &Map<String, Value>,
        cancelled: &AtomicBool,
    ) -> Result<Answer, String> {
        let mut open = self.0.lock().expect("tool servers lock");
        let found = open.iter_mut().find_map(|connection| {
            let (_, tool) = connection.offered().find(|(known, _)| known == name)?;
            Some((tool.name.clone(), connection))
        });
        let (tool, connection) = found.ok_or_else(|| format!("Unknown tool {name}"))?;
        let params = json!({"name":tool, "arguments":arguments});
        let answered = connection.request("tools/call", params, cancelled);
        let result = answered.map_err(|error| {
            let why = connection.why(error);
            match connection.lost {
                true => format!(
                    "{} stopped working: {why}\nIt starts again with the user's next message.",
                    connection.server.name
                ),
                false => why,
            }
        })?;
        Ok(Answer {
            content: result["content"].clone(),
            failed: result["isError"] == true,
        })
    }
}

/// A tool server for tests, which works in a scene.
#[cfg(test)]
pub mod scene {
    use super::super::ToolServer;
    use std::path::Path;

    #[cfg(windows)]
    const FILE: &str = "scene.ps1";
    #[cfg(windows)]
    const RUN: &str = "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File";
    #[cfg(not(windows))]
    const FILE: &str = "scene.py";
    #[cfg(not(windows))]
    const RUN: &str = "python3";

    #[cfg(windows)]
    const SCRIPT: &str = r#"
        $scene = 'Cube'
        function Say($text) { [Console]::Out.WriteLine($text); [Console]::Out.Flush() }
        while ($null -ne ($line = [Console]::In.ReadLine())) {
            $asked = $line | ConvertFrom-Json
            $id = $asked.id
            $given = $asked.params.arguments
            $said = $null
            if ($asked.method -eq 'initialize') {
                Say ('{"jsonrpc":"2.0","id":' + $id + ',"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}')
            } elseif ($asked.method -eq 'tools/list' -and -not $asked.params.cursor) {
                Say ('{"jsonrpc":"2.0","id":' + $id + ',"result":{"nextCursor":"2","tools":[{"name":"run_code","description":"Runs code in the scene.","inputSchema":{"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}}]}}')
            } elseif ($asked.method -eq 'tools/list') {
                Say ('{"jsonrpc":"2.0","id":' + $id + ',"result":{"tools":[{"name":"view"},{"name":"sleep"},{"name":"end"}]}}')
            } elseif ($asked.params.name -eq 'run_code') {
                if ($given.code -eq 'fail') { $said = '{"isError":true,"content":[{"type":"text","text":"NameError: fail"}]}' }
                else { $scene += ', ' + $given.code; $said = '{"content":[{"type":"text","text":"' + $scene + '"}]}' }
            } elseif ($asked.params.name -eq 'view') {
                # A question that SIECode does not offer to answer, before the picture itself.
                Say '{"jsonrpc":"2.0","id":"q","method":"elicitation/create","params":{"message":"Which side?"}}'
                $answer = [Console]::In.ReadLine() | ConvertFrom-Json
                if ($answer.error.code -ne -32601) { exit 4 }
                $said = '{"content":[{"type":"text","text":"The view"},{"type":"image","mimeType":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg=="}]}'
            } elseif ($asked.params.name -eq 'end') {
                [Console]::Error.WriteLine('Traceback'); [Console]::Error.WriteLine('The scene was closed'); exit 3
            }
            if ($said) { Say ('{"jsonrpc":"2.0","id":' + $id + ',"result":' + $said + '}') }
        }
    "#;

    /// The same server for the systems without PowerShell.
    #[cfg(not(windows))]
    const SCRIPT: &str = r#"
import json, sys

scene = "Cube"
PICTURE = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg=="


def say(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def text(words):
    return {"type": "text", "text": words}


while line := sys.stdin.readline():
    asked = json.loads(line)
    method, params, result = asked["method"], asked.get("params") or {}, None
    name, given = params.get("name"), params.get("arguments") or {}
    if method == "initialize":
        result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}
    elif method == "tools/list" and not params.get("cursor"):
        code = {"type": "object", "properties": {"code": {"type": "string"}}, "required": ["code"]}
        tool = {"name": "run_code", "description": "Runs code in the scene.", "inputSchema": code}
        result = {"nextCursor": "2", "tools": [tool]}
    elif method == "tools/list":
        result = {"tools": [{"name": "view"}, {"name": "sleep"}, {"name": "end"}]}
    elif name == "run_code" and given["code"] == "fail":
        result = {"isError": True, "content": [text("NameError: fail")]}
    elif name == "run_code":
        scene += ", " + given["code"]
        result = {"content": [text(scene)]}
    elif name == "view":
        # A question that SIECode does not offer to answer, before the picture itself.
        say({"id": "q", "method": "elicitation/create", "params": {"message": "Which side?"}})
        if json.loads(sys.stdin.readline())["error"]["code"] != -32601:
            sys.exit(4)
        picture = {"type": "image", "mimeType": "image/png", "data": PICTURE}
        result = {"content": [text("The view"), picture]}
    elif name == "end":
        sys.exit("Traceback\nThe scene was closed")
    if result is not None:
        say({"id": asked["id"], "result": result})
"#;

    /// The server as the user would have it in the settings, for this project.
    pub fn server(project: &Path) -> ToolServer {
        let script = project.join(FILE);
        std::fs::write(&script, SCRIPT).unwrap();
        let mut server = ToolServer {
            name: "Scene".into(),
            command: format!("{RUN} \"{}\"", script.display()),
            ..ToolServer::default()
        };
        server.use_in(project, true);
        server
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_asked_told_and_stopped() {
        let root = tempfile::tempdir().unwrap();
        let mut server = scene::server(root.path());
        server.offer("sleep", false);
        let servers = Connections::default();
        let going = AtomicBool::new(false);
        let started = std::cell::RefCell::new(Vec::new());
        let keep = |servers: &Connections, wanted: &[ToolServer]| {
            let starting = |name: &str| started.borrow_mut().push(name.to_owned());
            let failed = |error| panic!("{error}");
            servers.keep(wanted, root.path(), &going, &starting, &failed);
        };
        keep(&servers, std::slice::from_ref(&server));
        // The same server stays open for the next message.
        keep(&servers, std::slice::from_ref(&server));
        assert_eq!(*started.borrow(), ["Scene"]);
        let functions = servers.functions();
        let names: Vec<_> = functions
            .iter()
            .map(|tool| &tool["function"]["name"])
            .collect();
        assert_eq!(
            names,
            [
                "mcp__Scene__run_code",
                "mcp__Scene__view",
                "mcp__Scene__end"
            ]
        );
        // A model server gets a whole schema for a tool that has none.
        assert_eq!(
            functions[1]["function"]["parameters"],
            json!({"type":"object", "properties":{}})
        );
        assert!(servers.offers("mcp__Scene__view") && !servers.offers("mcp__Scene__sleep"));

        let call = |name: &str, arguments: Value, stopped: &AtomicBool| {
            servers.call(name, arguments.as_object().unwrap(), stopped)
        };
        let answer = call("mcp__Scene__run_code", json!({"code":"sphere"}), &going).unwrap();
        assert_eq!(answer.content[0]["text"], "Cube, sphere");
        assert!(!answer.failed);
        assert!(
            call("mcp__Scene__run_code", json!({"code":"fail"}), &going)
                .unwrap()
                .failed
        );
        // Stopping a call that says nothing leaves the server as it is.
        let stopped = AtomicBool::new(true);
        assert!(call("mcp__Scene__sleep", json!({}), &stopped).is_err());
        assert_eq!(
            call("mcp__Scene__view", json!({}), &going).unwrap().content[1]["type"],
            "image"
        );
        // One that ended tells why, and is started again for the next message.
        let ended = call("mcp__Scene__end", json!({}), &going).err().unwrap();
        assert!(
            ended.contains("Scene stopped working") && ended.contains("The scene was closed"),
            "{ended}"
        );
        keep(&servers, &[server]);
        assert_eq!(started.borrow().len(), 2);
        assert!(call("mcp__Scene__view", json!({}), &going).is_ok());
        keep(&servers, &[]);
        assert!(servers.functions().is_empty());
    }

    #[test]
    fn a_server_that_does_not_start_says_why() {
        let root = tempfile::tempdir().unwrap();
        let open = |command: &str| {
            let server = ToolServer {
                name: "Gone".into(),
                command: command.into(),
                ..ToolServer::default()
            };
            Connection::open(&server, root.path(), &AtomicBool::new(false))
                .err()
                .unwrap()
        };
        let missing = open("no-such-program --now");
        assert!(
            missing.starts_with("Gone did not start: no-such-program: "),
            "{missing}"
        );
        let ended = open(if cfg!(windows) {
            r#"cmd /c "echo no module named scene 1>&2 & exit 1""#
        } else {
            r#"sh -c "echo no module named scene 1>&2; exit 1""#
        });
        assert!(ended.contains("no module named scene"), "{ended}");
        assert!(open(" ").contains("has no command"));
    }
}
