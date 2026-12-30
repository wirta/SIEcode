// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The programs whose tools every agent gets, such as Blender's.
use super::*;
use crate::tool_servers::{
    ToolServer, checked_name,
    client::{Connection, Tool},
    tool_name,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// What a check found out about a server: its tools, or why it did not start. None while the
/// check runs.
type Found = Arc<Mutex<Option<Result<Vec<Tool>, String>>>>;

#[derive(Default)]
pub(super) struct Servers {
    /// The server being typed.
    new: ToolServer,
    /// Why it was not added.
    problem: String,
    /// What was found by the servers' names. A check fills it from another thread.
    found: HashMap<String, Found>,
}

/// Start a server in a worker, see what it offers and end it again.
fn check_server(ctx: &egui::Context, server: &ToolServer, project: &Path) -> Found {
    let found = Found::default();
    let (result, ctx) = (Arc::clone(&found), ctx.clone());
    let (server, project) = (server.clone(), project.to_owned());
    std::thread::spawn(move || {
        let opened = Connection::open(&server, &project, &AtomicBool::new(false));
        let tools = opened.map(|connection| connection.tools.clone());
        *result.lock().expect("server check lock") = Some(tools);
        ctx.request_repaint();
    });
    found
}

/// A server's tools, each with a tick that offers it to the agents. True when one was changed.
fn tool_list(ui: &mut Ui, server: &mut ToolServer, tools: &[Tool]) -> bool {
    let mut changed = false;
    let offered = tools.iter().filter(|tool| server.offers(&tool.name));
    let functions: Vec<_> = offered
        .map(|tool| tool.function(&tool_name(&server.name, &tool.name)))
        .collect();
    let size: usize = functions
        .iter()
        .map(|function| crate::journal::approx_tokens(&function.to_string()))
        .sum();
    notice(
        ui,
        &format!(
            "It works. {} of its {} tools are on and take about {size} tokens of the context.",
            functions.len(),
            tools.len()
        ),
    );
    for tool in tools {
        let mut offer = server.offers(&tool.name);
        let response = check(ui, &mut offer, &tool.name);
        if response.changed() {
            server.offer(&tool.name, offer);
            changed = true;
        }
        if !tool.description.is_empty() {
            response.on_hover_text(tool.description.trim());
        }
    }
    changed
}

impl Settings {
    pub(super) fn tool_servers(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "TOOL SERVERS");
        notice(
            ui,
            "Let the agents work in other programs, such as Blender. Give the command that starts the program's MCP server once here, and Claude Code, Codex and the local model all get its tools. You are asked before a tool is used.",
        );
        notice(
            ui,
            "A server runs with your own rights, so add only those you trust. A change counts from the next message.",
        );
        let Some(project) = available.project else {
            notice(ui, "Open a project to give it tools.");
            return None;
        };
        let mut changed = false;
        let mut removed = None;
        for (index, server) in self.model.tool_servers.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.add_space(14.0);
                let (edited, remove) = server_section(ui, server, project, &mut self.servers.found);
                changed |= edited;
                if remove {
                    removed = Some(index);
                }
            });
        }
        if let Some(index) = removed {
            let server = self.model.tool_servers.remove(index);
            self.servers.found.remove(&server.name);
            changed = true;
        }
        ui.add_space(22.0);
        title(ui, "ADD A SERVER");
        changed |= self.new_server(ui, project);
        changed.then_some(Action::ToolServers)
    }

    /// The fields for another server. True when it was added.
    fn new_server(&mut self, ui: &mut Ui, project: &Path) -> bool {
        let new = &mut self.servers.new;
        field(ui, "Name", &mut new.name, "Blender");
        field(ui, "Command", &mut new.command, "uvx blender-mcp");
        let typed = !new.name.trim().is_empty() && !new.command.trim().is_empty();
        let pressed = button("Add server")
            .fill(theme::colors().primary)
            .enabled(typed)
            .clicked(ui);
        if pressed {
            match add(&mut self.model.tool_servers, new, project) {
                Ok(server) => {
                    let found = check_server(ui.ctx(), server, project);
                    self.servers.found.insert(server.name.clone(), found);
                    self.servers.new = ToolServer::default();
                    self.servers.problem.clear();
                    return true;
                }
                Err(problem) => self.servers.problem = problem,
            }
        }
        if !self.servers.problem.is_empty() {
            notice(ui, &self.servers.problem);
        }
        false
    }
}

/// Add the server as typed, for the open project.
fn add<'a>(
    servers: &'a mut Vec<ToolServer>,
    typed: &ToolServer,
    project: &Path,
) -> Result<&'a ToolServer, String> {
    let name = checked_name(&typed.name)?;
    if servers
        .iter()
        .any(|known| known.name.eq_ignore_ascii_case(&name))
    {
        return Err(format!("There is a server named {name} already"));
    }
    let mut server = ToolServer {
        name,
        command: typed.command.trim().to_owned(),
        ..ToolServer::default()
    };
    server.use_in(project, true);
    servers.push(server);
    Ok(&servers[servers.len() - 1])
}

/// One server: its command, whether the project uses it, and its tools once they are known.
/// Returns whether something was changed, and whether to remove it.
fn server_section(
    ui: &mut Ui,
    server: &mut ToolServer,
    project: &Path,
    found: &mut HashMap<String, Found>,
) -> (bool, bool) {
    let name = server.name.clone();
    let mut changed = field(ui, &name, &mut server.command, "uvx blender-mcp").changed();
    if changed {
        // What was found belongs to the command as it was.
        found.remove(&name);
    }
    let mut used = server.used_in(project);
    if check(ui, &mut used, "Use in this project").changed() {
        server.use_in(project, used);
        changed = true;
    }
    let checked = found
        .get(&name)
        .map(|found| found.lock().expect("server check lock").clone());
    ui.add_space(4.0);
    let mut remove = false;
    ui.horizontal(|ui| {
        let waiting = matches!(checked, Some(None));
        if button("Check").enabled(!waiting).clicked(ui) {
            let check = check_server(ui.ctx(), server, project);
            found.insert(name.clone(), check);
        }
        remove = button("Remove").clicked(ui);
    });
    match &checked {
        Some(Some(Ok(tools))) => changed |= tool_list(ui, server, tools),
        Some(Some(Err(error))) => notice(ui, error),
        Some(None) => notice(ui, "Starting it to see its tools…"),
        None => {
            let off = server.without.len();
            if off > 0 {
                let tools = if off == 1 { "tool is" } else { "tools are" };
                notice(ui, &format!("{off} {tools} switched off."));
            }
        }
    }
    (changed, remove)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_added_once_and_used_in_the_open_project() {
        let project = Path::new(r"C:\work\scene");
        let typed = |name: &str| ToolServer {
            name: name.into(),
            command: " uvx blender-mcp ".into(),
            ..ToolServer::default()
        };
        let mut servers = Vec::new();
        let added = add(&mut servers, &typed(" Blender "), project).unwrap();
        assert_eq!(
            (&*added.name, &*added.command),
            ("Blender", "uvx blender-mcp")
        );
        assert!(added.used_in(project));
        assert!(add(&mut servers, &typed("blender"), project).is_err());
        assert!(add(&mut servers, &typed("my blender"), project).is_err());
        assert_eq!(servers.len(), 1);
    }
}
