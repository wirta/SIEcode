// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

// Until the window comes to the other systems, what only it uses is unused there.
#![cfg_attr(not(windows), allow(dead_code))]

mod agent;
#[cfg(windows)]
mod agent_bridge;
mod agent_history;
mod agent_process;
#[cfg(windows)]
mod artwork;
mod brief;
mod code_map;
mod code_parser;
mod data_outline;
#[cfg(windows)]
mod desktop;
mod edit_check;
mod file_review;
mod friction;
mod hook;
mod journal;
mod knowledge;
mod labels;
mod local_agent;
mod local_model;
mod mcp;
mod memory;
mod model_settings;
mod permissions;
mod platform;
mod project_search;
mod review;
mod safe_save;
mod sha256;
mod source_tools;
mod terminal;
mod tool_servers;
mod usage_limits;
mod wire;

use agent::{Agent, Session};
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, ExitStatus};

const HELP: &str = "SIECode

Usage:
  siecode gui [--project DIR]
  siecode codex [--project DIR] [--last | --resume ID] [-- PROMPT]
  siecode claude [--project DIR] [--last | --resume ID] [-- PROMPT]
  siecode local [--project DIR] [--last | --resume ID] [-- PROMPT]
  siecode inspect-codex [--project DIR] [--last | --resume ID] -- PROMPT
  siecode inspect-claude [--project DIR] [--last | --resume ID] -- PROMPT
  siecode propose-codex [--project DIR] --file FILE [--file FILE ...] -- PROMPT
  siecode propose-claude [--project DIR] --file FILE [--file FILE ...] -- PROMPT
  siecode ask [--project DIR] [--resume NAME] -- PROMPT
  siecode history [--project DIR] [-- SEARCH]
  siecode map [--project DIR] [-- QUESTION]
  siecode mcp [--project DIR]
  siecode hook
  siecode model
  siecode source-search [--project DIR] -- QUERY
  siecode reindex [--project DIR]
  siecode changes [--project DIR]
  siecode pending [--project DIR]
  siecode preview [--project DIR] -- FILE
  siecode approve [--project DIR] -- FILE
  siecode revert [--project DIR] -- FILE

The project defaults to the current directory.
A map question is one quoted argument: 'overview', 'overview FOLDER', 'explain NAME',
'impact NAME', 'path FROM TO', 'find WORDS', 'duplicates [WORDS]', 'notes [WORDS]',
'history [WORDS]' or 'message NUMBER'.
History covers this project's Claude Code and Codex sessions and the local agent's archive.
mcp offers the map to Claude Code, Codex and other MCP clients on standard input and output, and
lets them read the project's terminals. Agents that SIECode's window starts can also work in them.
hook is for Claude Code's hooks. After an edit or a command it tells the agent what still names a
definition that is gone, after a commit what the commit made harder to maintain, and after a
compaction where the work stands. SIECode sets it up for the Claude Code it starts.
Install and authenticate Codex or Claude Code separately.
The local command uses the local model configured in Codex.
The ask command runs the local agent with the model server in the saved settings: one that is
already running, or llama-server on this computer, which it starts when none answers. model
starts llama-server and keeps it running until stopped.
Its file edits are live. Review them with pending, preview, approve and revert.";

enum Action {
    Agent(Agent),
    Inspect(Agent),
    Propose(Agent),
    Changes,
    Ask,
    History,
    Map,
    Mcp,
    SourceSearch,
    Reindex,
    Pending,
    Preview,
    Decide(file_review::Decision),
}

/// Collapse whitespace and shorten a preview without splitting a UTF-8 character.
fn short_text(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

fn main() -> ExitCode {
    match run(env::args_os().skip(1)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("siecode: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let Some(action) = args.next() else {
        #[cfg(windows)]
        return open_desktop(None);
        #[cfg(not(windows))]
        {
            println!("{HELP}");
            return Ok(ExitCode::SUCCESS);
        }
    };
    let action = match action.to_str() {
        Some("-h" | "--help" | "help") => {
            println!("{HELP}");
            return Ok(ExitCode::SUCCESS);
        }
        Some("-V" | "--version") => {
            println!("siecode {}", env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
        Some(name) if platform::own_command(name) => return Ok(ExitCode::SUCCESS),
        Some("codex") => Action::Agent(Agent::Codex),
        Some("claude") => Action::Agent(Agent::Claude),
        Some("local") => Action::Agent(Agent::Local),
        Some("inspect-codex") => Action::Inspect(Agent::Codex),
        Some("inspect-claude") => Action::Inspect(Agent::Claude),
        Some("propose-codex") => Action::Propose(Agent::Codex),
        Some("propose-claude") => Action::Propose(Agent::Claude),
        Some("changes") => Action::Changes,
        Some("ask") => Action::Ask,
        Some("history") => Action::History,
        Some("map") => Action::Map,
        Some("mcp") => Action::Mcp,
        Some("source-search") => Action::SourceSearch,
        Some("reindex") => Action::Reindex,
        Some("pending") => Action::Pending,
        Some("preview") => Action::Preview,
        Some("approve") => Action::Decide(file_review::Decision::Approve),
        Some("revert") => Action::Decide(file_review::Decision::Revert),
        Some("hook") => {
            // Claude Code waits for the answer, so a failure, even a panic, stays silent.
            let mut event = String::new();
            let started = std::env::var_os("CLAUDE_PROJECT_DIR").filter(|dir| !dir.is_empty());
            if args.next().is_none()
                && std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut event).is_ok()
            {
                std::panic::set_hook(Box::new(|_| {}));
                let started = started.as_deref().map(Path::new);
                if let Ok(Some(answer)) = std::panic::catch_unwind(|| hook::answer(&event, started))
                {
                    println!("{answer}");
                }
            }
            return Ok(ExitCode::SUCCESS);
        }
        Some("model") => {
            if args.next().is_some() {
                return Err("Usage: siecode model".into());
            }
            local_model::serve(&model_settings::ModelSettings::load()?.with_environment()?)?;
            return Ok(ExitCode::SUCCESS);
        }
        #[cfg(windows)]
        Some("gui") => {
            let project = match args.next() {
                None => None,
                Some(flag) if flag == "--project" => {
                    let path = value(&mut args, "--project needs a directory")?;
                    if args.next().is_some() {
                        return Err("Usage: siecode gui [--project DIR]".into());
                    }
                    Some(project_directory(path.into())?)
                }
                Some(_) => return Err("Usage: siecode gui [--project DIR]".into()),
            };
            return open_desktop(project);
        }
        #[cfg(not(windows))]
        Some("gui") => return Err("The window works only on Windows so far.".into()),
        _ => return Err(format!("unknown command {action:?}. See --help.")),
    };

    let mut project = None;
    let mut session = Session::New;
    let mut prompt = None;
    let mut files = Vec::new();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--project") if project.is_none() => {
                project = Some(PathBuf::from(value(
                    &mut args,
                    "--project needs a directory",
                )?));
            }
            Some("--file") if matches!(action, Action::Propose(_)) => {
                files.push(value(&mut args, "--file needs a project-relative path")?);
            }
            Some("--last")
                if matches!(
                    action,
                    Action::Agent(_) | Action::Inspect(_) | Action::Propose(_)
                ) && matches!(session, Session::New) =>
            {
                session = Session::Last;
            }
            Some("--resume")
                if matches!(
                    action,
                    Action::Agent(_) | Action::Inspect(_) | Action::Propose(_) | Action::Ask
                ) && matches!(session, Session::New) =>
            {
                let id = value(&mut args, "--resume needs a session ID or name")?;
                session = Session::Resume(id);
            }
            Some("--")
                if matches!(
                    action,
                    Action::Agent(_)
                        | Action::Inspect(_)
                        | Action::Propose(_)
                        | Action::Ask
                        | Action::History
                        | Action::Map
                        | Action::SourceSearch
                        | Action::Decide(_)
                        | Action::Preview
                ) =>
            {
                prompt = Some(value(&mut args, "-- needs a prompt or file path")?);
                if args.next().is_some() {
                    return Err("pass the prompt or path as one quoted argument".into());
                }
                break;
            }
            _ => return Err(format!("unexpected argument {flag:?}. See --help.")),
        }
    }

    let path = project
        .map(Ok)
        .unwrap_or_else(env::current_dir)
        .map_err(|error| format!("cannot open project directory: {error}"))?;
    let project = project_directory(path)?;
    match action {
        Action::Agent(agent) => Ok(process_exit(agent.run(
            &project,
            session,
            prompt.as_deref(),
        )?)),
        Action::Changes => Ok(process_exit(review::print(&project)?)),
        Action::Inspect(agent) => {
            let prompt = prompt
                .as_deref()
                .and_then(OsStr::to_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or("inspect requires a nonempty UTF-8 prompt after --")?;
            println!(
                "{}",
                agent.inspect(&project, session, prompt, None)?.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        Action::Propose(agent) => {
            let paths = files
                .iter()
                .map(|path| {
                    path.to_str()
                        .ok_or("propose requires UTF-8 project-relative paths")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let request = prompt
                .as_deref()
                .and_then(OsStr::to_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or("propose requires a nonempty UTF-8 prompt after --")?;
            println!(
                "{}",
                agent.propose(&project, session, &paths, request, None)?
            );
            Ok(ExitCode::SUCCESS)
        }
        Action::Ask => {
            let prompt = prompt
                .as_deref()
                .and_then(OsStr::to_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or("ask requires a nonempty UTF-8 prompt after --")?;
            let task = match &session {
                Session::Resume(id) => id.to_str().ok_or("Invalid UTF-8 task ID")?,
                _ => "",
            };
            println!("{}", local_agent::ask(&project, prompt, task)?);
            Ok(ExitCode::SUCCESS)
        }
        Action::History => {
            let search = prompt
                .as_deref()
                .unwrap_or_default()
                .to_str()
                .ok_or("Invalid UTF-8 search query")?;
            println!("{}", memory::history(&project, search)?);
            Ok(ExitCode::SUCCESS)
        }
        Action::Map => {
            let question = prompt
                .as_deref()
                .unwrap_or_default()
                .to_str()
                .ok_or("map requires a UTF-8 question")?;
            println!("{}", code_map::command(&project, question)?);
            Ok(ExitCode::SUCCESS)
        }
        Action::Mcp => {
            mcp::serve(&project, std::io::stdin().lock(), std::io::stdout())?;
            Ok(ExitCode::SUCCESS)
        }
        Action::SourceSearch => {
            let query = prompt
                .as_deref()
                .and_then(OsStr::to_str)
                .ok_or("source-search requires a UTF-8 query")?;
            println!(
                "{}",
                project_search::search(
                    &project,
                    query,
                    &std::sync::atomic::AtomicBool::new(false)
                )?
            );
            Ok(ExitCode::SUCCESS)
        }
        Action::Reindex => {
            println!(
                "{}",
                project_search::rebuild(&project, &std::sync::atomic::AtomicBool::new(false))?
            );
            Ok(ExitCode::SUCCESS)
        }
        Action::Pending => {
            println!("{}", file_review::pending(&project)?);
            Ok(ExitCode::SUCCESS)
        }
        Action::Preview => {
            let path = prompt
                .as_deref()
                .and_then(OsStr::to_str)
                .ok_or("preview requires a project-relative path after --")?;
            println!("{}", file_review::preview(&project, path)?);
            Ok(ExitCode::SUCCESS)
        }
        Action::Decide(decision) => {
            let path = prompt
                .as_deref()
                .and_then(OsStr::to_str)
                .ok_or("approve and revert require a project-relative path after --")?;
            println!("{}", file_review::decide(&project, path, decision)?);
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[cfg(windows)]
fn open_desktop(project: Option<PathBuf>) -> Result<ExitCode, String> {
    desktop::run(project)?;
    Ok(ExitCode::SUCCESS)
}

fn project_directory(path: PathBuf) -> Result<PathBuf, String> {
    let project = path
        .canonicalize()
        .map_err(|error| format!("cannot open project directory: {error}"))?;
    if !project.is_dir() {
        return Err(format!("not a project directory: {}", project.display()));
    }
    Ok(platform::plain_path(project))
}

fn value(args: &mut impl Iterator<Item = OsString>, message: &str) -> Result<OsString, String> {
    args.next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| message.to_owned())
}

pub(crate) fn executable(name: &str, setting: Option<&str>) -> Result<PathBuf, String> {
    if let Some(setting) = setting
        && let Some(path) = env::var_os(setting).map(PathBuf::from)
    {
        if path.is_absolute() && is_executable(&path) {
            return Ok(path);
        }
        return Err(format!(
            "{setting} must be an absolute path to the {name} executable"
        ));
    }

    let filename = platform::program_file(name);
    on_path(&filename, is_executable).ok_or_else(|| match setting {
        Some(key) => format!("cannot find {filename}. Install it on PATH or set {key}."),
        None => format!("cannot find {filename} on PATH."),
    })
}

/// The first file of this name on PATH that `suits`.
fn on_path(filename: &str, suits: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(filename))
        .find(|candidate| suits(candidate))
}

/// A program as a command line names it. Windows finds only an .exe by its bare name, but npx and
/// others like it are scripts. One that is not found is returned as it is, so starting it tells.
pub(crate) fn found_program(name: &str) -> PathBuf {
    let bare = Path::new(name);
    if bare.components().count() != 1 || bare.extension().is_some() {
        return bare.to_owned();
    }
    platform::PROGRAMS
        .iter()
        .find_map(|extension| on_path(&format!("{name}.{extension}"), Path::is_file))
        .unwrap_or_else(|| bare.to_owned())
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    metadata.is_file() && platform::may_run(path, &metadata)
}

fn process_exit(status: ExitStatus) -> ExitCode {
    let code = status.code().filter(|&code| code != 0 || status.success());
    ExitCode::from(code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    #[cfg(windows)]
    #[test]
    fn a_program_is_found_by_its_bare_name() {
        let found = |name: &str| super::found_program(name);
        // Windows has both on PATH, the second as a script.
        for (name, file) in [("cmd", "cmd.exe"), ("winrm", "winrm.cmd")] {
            let path = found(name);
            assert!(path.is_absolute() && path.ends_with(file), "{path:?}");
        }
        for name in ["no-such-program", r"C:\tools\winrm", "winrm.vbs"] {
            assert_eq!(found(name), std::path::Path::new(name));
        }
    }

    #[test]
    fn every_library_has_the_users_yes() {
        let list = include_str!("../docs/libraries.md");
        // Each package starts with its name; SIECode's own entry lists what it uses directly.
        let name = |package: &'static str| package.split('"').nth(1).unwrap();
        let packages = include_str!("../Cargo.lock").split("[[package]]").skip(1);
        let (own, others): (Vec<_>, Vec<_>) =
            packages.partition(|package| name(package) == "siecode");
        let present: BTreeSet<&str> = others.into_iter().map(name).collect();
        let allowed: BTreeSet<&str> = list
            .split("```")
            .filter_map(|block| block.strip_prefix("text"))
            .flat_map(str::split_whitespace)
            .collect();
        let missing: Vec<_> = present.difference(&allowed).collect();
        assert!(
            missing.is_empty(),
            "{missing:?} came in without a permission. Ask the user, as docs/libraries.md says."
        );
        let gone: Vec<_> = allowed.difference(&present).collect();
        assert!(gone.is_empty(), "take {gone:?} out of docs/libraries.md");
        let used = own[0].split("dependencies = [").nth(1).unwrap();
        for library in used.split('"').skip(1).step_by(2) {
            let library = library.split(' ').next().unwrap();
            assert!(
                list.lines()
                    .any(|line| line.starts_with('|') && line.contains(&format!("`{library}`"))),
                "{library} has no row in docs/libraries.md"
            );
        }
    }

    /// What differs between the systems is in `platform`, so that all else is written once.
    #[test]
    fn only_the_platform_calls_the_operating_system() {
        // These parts of the window are still to be moved. Nothing is added here.
        const LEFT: [&str; 4] = [
            "desktop.rs",
            "desktop/chat/link.rs",
            "desktop/titlebar.rs",
            "desktop/window.rs",
        ];
        // Written in two parts, so that this list does not find itself.
        let calls = [
            concat!("windows", "_sys"),
            concat!("os::", "windows"),
            concat!("os::", "unix"),
            concat!("os::", "linux"),
            concat!("os::", "macos"),
            concat!("target", "_os"),
        ];
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut folders = vec![source.clone()];
        let mut found = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(&source).unwrap();
                let name = name.to_string_lossy().replace('\\', "/");
                if path.is_dir() {
                    if name != "platform" {
                        folders.push(path);
                    }
                } else if name.ends_with(".rs") && !LEFT.contains(&name.as_str()) {
                    let text = std::fs::read_to_string(&path).unwrap();
                    if calls.iter().any(|call| text.contains(call)) {
                        found.push(name);
                    }
                }
            }
        }
        assert!(found.is_empty(), "{found:?} belong behind src/platform");
    }
}
