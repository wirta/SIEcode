// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Programs whose tools SIECode gives every agent, such as Blender's (MCP servers). The user
//! lists them once in the settings and chooses the projects that use them. Codex and Claude Code
//! start them themselves (`Agent::prepare`), and `client` does it for the local agent.
pub mod client;

use crate::model_settings::{ModelSettings, app_folder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a server may take to start: the first time it may have to be downloaded.
pub const START: Duration = Duration::from_secs(120);
/// How long a tool may work without a word. Rendering takes its time, and the user can stop it.
pub const CALL: Duration = Duration::from_secs(3600);
/// SIECode's own server, with the map and the terminals.
pub const OWN: &str = "siecode";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct ToolServer {
    /// What agents and permission requests call it.
    pub name: String,
    /// The command line that starts it, as typed.
    pub command: String,
    /// The folders of the projects that use it.
    pub projects: Vec<String>,
    /// The tools that are switched off. The model is not told of them.
    pub without: Vec<String>,
}

impl ToolServer {
    /// The command line's words: the program and what it is given. Quotation marks keep a word
    /// with spaces together, and a backslash is an ordinary character, as in Windows' paths.
    pub fn words(&self) -> Vec<String> {
        let mut words = Vec::new();
        let mut word: Option<String> = None;
        let mut quoted = false;
        for letter in self.command.chars() {
            match letter {
                '"' => {
                    quoted = !quoted;
                    word.get_or_insert_default();
                }
                _ if letter.is_whitespace() && !quoted => words.extend(word.take()),
                _ => word.get_or_insert_default().push(letter),
            }
        }
        words.extend(word);
        words
    }

    pub fn used_in(&self, project: &Path) -> bool {
        self.projects
            .iter()
            .any(|known| project.as_os_str().eq_ignore_ascii_case(known))
    }

    pub fn use_in(&mut self, project: &Path, used: bool) {
        self.projects
            .retain(|known| !project.as_os_str().eq_ignore_ascii_case(known));
        if used {
            self.projects.push(project.to_string_lossy().into_owned());
        }
    }

    /// Whether one of its tools is switched on.
    pub fn offers(&self, tool: &str) -> bool {
        !self.without.iter().any(|off| off == tool)
    }

    /// Switch one of its tools on or off.
    pub fn offer(&mut self, tool: &str, on: bool) {
        self.without.retain(|off| off != tool);
        if !on {
            self.without.push(tool.to_owned());
        }
    }
}

/// A server's name as typed, once it can stand in a tool's name.
pub fn checked_name(typed: &str) -> Result<String, String> {
    let name = typed.trim();
    let plain = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_');
    if name.is_empty() || name.len() > 32 || !name.chars().all(plain) || name.contains("__") {
        return Err("Name the server with letters, digits and hyphens, at most 32".into());
    }
    if name.eq_ignore_ascii_case(OWN) {
        return Err("SIECode's own tools have that name".into());
    }
    Ok(name.to_owned())
}

/// The servers that a project uses. One that somebody wrote wrong into the settings file is left
/// out, as it would keep the agents from starting.
pub fn chosen(settings: &ModelSettings, project: &Path) -> Vec<ToolServer> {
    settings
        .tool_servers
        .iter()
        .filter(|server| server.used_in(project))
        .filter(|server| checked_name(&server.name).is_ok() && !server.words().is_empty())
        .cloned()
        .collect()
}

/// The name every agent knows a server's tool by. A saved permission has it too, so it counts
/// whichever agent uses the tool.
pub fn tool_name(server: &str, tool: &str) -> String {
    let plain = |letter: char| match letter {
        'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => letter,
        _ => '_',
    };
    let tool: String = tool.chars().map(plain).collect();
    format!("mcp__{server}__{tool}")
}

/// The server and its tool in such a name.
pub fn parts(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")?.split_once("__")
}

/// An agent's tool as the user reads it: with the name of its server, unless it is the agent's
/// or SIECode's own.
pub fn shown(name: &str) -> String {
    match parts(name) {
        Some((OWN, tool)) => tool.to_owned(),
        Some((server, tool)) => format!("{server} · {tool}"),
        None => name.to_owned(),
    }
}

/// The text of what a tool returned: a string, or a list of blocks.
pub fn said(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let texts = blocks.iter().map(|block| match block["text"].as_str() {
                Some(text) => text.to_owned(),
                None if block["type"] == "image" => "[picture]".to_owned(),
                None => crate::local_agent::pretty(block),
            });
            texts.collect::<Vec<_>>().join("\n")
        }
        Value::Null => String::new(),
        other => crate::local_agent::pretty(other),
    }
}

/// The pictures a tool returned, kept as files. Claude Code has a picture's data one level
/// deeper than the servers themselves.
pub fn pictures(content: &Value) -> Vec<PathBuf> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let blocks = content.as_array().into_iter().flatten();
    blocks
        .filter(|block| block["type"] == "image")
        .filter_map(|block| {
            let data = block["data"].as_str().or(block["source"]["data"].as_str());
            let bytes = STANDARD.decode(data?).ok()?;
            crate::local_model::keep_image(&bytes, &picture_folder().ok()?, "tool").ok()
        })
        .collect()
}

fn picture_folder() -> Result<PathBuf, String> {
    Ok(app_folder()?.join("tool-pictures"))
}

/// Delete the pictures of earlier days. Only an open conversation shows them.
pub fn forget_pictures() {
    const KEPT: Duration = Duration::from_secs(2 * 24 * 3600);
    let files = picture_folder().ok().and_then(|at| at.read_dir().ok());
    for file in files.into_iter().flatten().flatten() {
        let changed = file.metadata().and_then(|about| about.modified()).ok();
        let age = changed.and_then(|changed| changed.elapsed().ok());
        if age.is_some_and(|age| age > KEPT) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn server(name: &str, command: &str) -> ToolServer {
        ToolServer {
            name: name.into(),
            command: command.into(),
            ..ToolServer::default()
        }
    }

    #[test]
    fn a_command_line_is_read_as_its_words() {
        let words = |command: &str| server("a", command).words();
        assert_eq!(words("  uvx  blender-mcp "), ["uvx", "blender-mcp"]);
        assert_eq!(
            words(r#""C:\Program Files\tool.exe" --dir="D:\my files\" """#),
            [r"C:\Program Files\tool.exe", r"--dir=D:\my files\", ""]
        );
        assert!(words(" ").is_empty());
    }

    #[test]
    fn a_server_is_used_in_the_projects_chosen_for_it() {
        let (one, other) = (Path::new(r"C:\work\One"), Path::new(r"C:\work\other"));
        let mut blender = server("Blender", "uvx blender-mcp");
        blender.use_in(one, true);
        blender.use_in(one, true);
        assert_eq!(blender.projects, [r"C:\work\One"]);
        assert!(blender.used_in(Path::new(r"c:\work\one")) && !blender.used_in(other));
        let mut wrong = server("a.b", "tool");
        let mut empty = server("Empty", " ");
        wrong.use_in(one, true);
        empty.use_in(one, true);
        let settings = ModelSettings {
            tool_servers: vec![wrong, blender.clone(), empty],
            ..ModelSettings::default()
        };
        assert_eq!(chosen(&settings, one), [blender.clone()]);
        assert!(chosen(&settings, other).is_empty());
        blender.use_in(one, false);
        assert!(blender.projects.is_empty());
    }

    #[test]
    fn a_tool_has_one_name_for_all_agents() {
        assert_eq!(checked_name(" Blender ").as_deref(), Ok("Blender"));
        for wrong in ["", "a b", "a__b", "a.b", "SIECode", "ä"] {
            assert!(checked_name(wrong).is_err(), "{wrong}");
        }
        let name = tool_name("Blender", "scene.get info");
        assert_eq!(name, "mcp__Blender__scene_get_info");
        assert_eq!(parts(&name), Some(("Blender", "scene_get_info")));
        assert_eq!(shown(&name), "Blender · scene_get_info");
        assert_eq!(shown("mcp__siecode__map"), "map");
        assert_eq!(shown("Read"), "Read");
    }

    #[test]
    fn what_a_tool_returned_is_text_and_pictures() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let data = STANDARD.encode(png.into_inner());
        let content = json!([
            {"type":"text","text":"The view"},
            {"type":"image","mimeType":"image/png","data":data},
            {"type":"image","source":{"type":"base64","data":data}},
            {"type":"image","data":"bm8gcGljdHVyZQ=="},
        ]);
        assert_eq!(said(&content), "The view\n[picture]\n[picture]\n[picture]");
        let kept = pictures(&content);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0], kept[1]);
        assert!(image::open(&kept[0]).is_ok());
        assert_eq!(said(&json!("plain")), "plain");
        assert!(pictures(&json!("plain")).is_empty());
    }
}
