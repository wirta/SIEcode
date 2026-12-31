// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What the agents may do without asking. A request names its kind, and the kind gives the
//! rule the user can save for the whole project: a command's program and subcommand, file
//! edits, one of Claude Code's tools, or a folder outside the project. Saved rules live in the
//! project's memory database. Allowing everything in one conversation is the window's state.
use std::path::Path;

/// The user's answer to one request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Permission {
    Deny,
    Once,
    /// Save the request's rule for this project.
    Always,
    /// Allow every request in this conversation without asking.
    Conversation,
}

impl Permission {
    pub fn allows(self) -> bool {
        self != Self::Deny
    }
}

/// What a request would do, which decides the rule that could cover it.
#[derive(Clone, Copy, Debug)]
pub enum Kind<'a> {
    /// One command line for the system shell, or a process to start.
    Command(&'a str),
    /// Changing files in the project. SIECode backs each one up first.
    Edit,
    /// Another agent's tool, by its name.
    Tool(&'a str),
    /// Reading a file or folder outside the project.
    Outside(&'a Path),
    /// Something no rule should cover, such as a script or input to a process.
    Single,
}

pub struct Request<'a> {
    pub title: &'a str,
    pub details: &'a str,
    pub kind: Kind<'a>,
}

/// What a tool is given, as the user reads it: a line for each argument, with the text itself
/// instead of JSON, so code has its own lines. Letters that do not show are written out, because
/// the user allows what they see.
pub fn arguments(input: &serde_json::Value) -> String {
    let Some(given) = input.as_object() else {
        return input.to_string();
    };
    let lines = given.iter().map(|(name, value)| match value.as_str() {
        Some(text) => format!("{name}: {text}"),
        None => format!("{name}: {value}"),
    });
    let text = lines.collect::<Vec<_>>().join("\n").replace("\r\n", "\n");
    let mut shown = String::with_capacity(text.len());
    for letter in text.chars() {
        match invisible(letter) {
            true => shown.extend(letter.escape_unicode()),
            false => shown.push(letter),
        }
    }
    shown
}

/// Whether a letter changes a text without showing in it. Line breaks and tabs do show.
pub fn invisible(letter: char) -> bool {
    letter.is_control() && !matches!(letter, '\n' | '\t')
        || matches!(letter, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// A rule's stored key and what it allows, for the button and the settings list.
#[derive(Debug, PartialEq, Eq)]
pub struct Rule {
    pub key: String,
    pub label: String,
}

/// Programs that run whatever their arguments say, so a rule naming only them would allow
/// anything.
const SHELLS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "bash",
    "sh",
    "zsh",
    "wsl",
    "sudo",
    "runas",
    "start",
    "env",
    "invoke-expression",
    "iex",
    "dash",
    "ksh",
    "fish",
    "doas",
    "su",
    "eval",
    "exec",
    "source",
    ".",
    "command",
    "nohup",
    "xargs",
];

pub fn rule(kind: &Kind<'_>) -> Option<Rule> {
    let key = match kind {
        Kind::Command(command) => command_key(command)?,
        Kind::Edit => "edits".into(),
        Kind::Tool(name) => format!("tool:{name}"),
        Kind::Outside(path) => {
            let folder = if path.is_dir() { path } else { path.parent()? };
            format!("outside:{}", folder_key(folder))
        }
        Kind::Single => return None,
    };
    let label = describe(&key);
    Some(Rule { key, label })
}

/// What a stored rule allows, in words.
pub fn describe(key: &str) -> String {
    if let Some(prefix) = key.strip_prefix("command:") {
        format!("`{prefix} …` commands")
    } else if let Some(command) = key.strip_prefix("exact:") {
        format!("the command `{command}`")
    } else if key == "edits" {
        "file edits, each backed up for revert".into()
    } else if let Some(tool) = key.strip_prefix("tool:") {
        match crate::tool_servers::parts(tool) {
            Some((server, tool)) => format!("{tool} in {server}"),
            None => format!("the {tool} tool"),
        }
    } else if let Some(folder) = key.strip_prefix("outside:") {
        format!("reading {folder}")
    } else {
        key.into()
    }
}

/// A command's program and subcommand, such as `cargo test`, when that can stand for the
/// command. A command that chains, pipes or redirects is not covered by any rule, and one
/// with an option before its subcommand is covered only exactly.
fn command_key(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty()
        || command.contains(['&', '|', ';', '>', '<', '`', '\n', '\r'])
        || command.contains("$(")
    {
        return None;
    }
    let mut words = command.split_whitespace();
    let program = words.next()?.trim_matches(['"', '\'']);
    let program = Path::new(program).file_name()?.to_str()?.to_lowercase();
    let program = [".exe", ".cmd", ".bat", ".ps1"]
        .iter()
        .find_map(|extension| program.strip_suffix(extension))
        .unwrap_or(&program)
        .to_owned();
    // `NAME=value program` sets a variable first, which can change what the program is.
    if SHELLS.contains(&program.as_str()) || program.contains('=') {
        return None;
    }
    match words.next() {
        None => Some(format!("command:{program}")),
        Some(word) if word.starts_with(['-', '/']) => Some(format!("exact:{command}")),
        Some(word) => {
            let plain = word
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
            plain
                .then(|| format!("command:{program} {}", word.to_lowercase()))
                .or_else(|| Some(format!("exact:{command}")))
        }
    }
}

fn folder_key(folder: &Path) -> String {
    let text = folder
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_owned();
    if cfg!(windows) {
        text.replace('/', "\\").to_lowercase()
    } else {
        text
    }
}

fn database(project: &Path) -> Result<rusqlite::Connection, String> {
    let db = crate::memory::database(project)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS permission_rules(rule TEXT PRIMARY KEY)")
        .map_err(|error| error.to_string())?;
    Ok(db)
}

/// The project's saved rules.
pub fn rules(project: &Path) -> Result<Vec<String>, String> {
    let db = database(project)?;
    let mut query = db
        .prepare("SELECT rule FROM permission_rules ORDER BY rule")
        .map_err(|error| error.to_string())?;
    let rows = query
        .query_map([], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<_, _>>()
        .map_err(|error| error.to_string())
}

/// Whether a saved rule of the project covers the request.
pub fn allowed(project: &Path, kind: &Kind<'_>) -> bool {
    let Some(rule) = rule(kind) else {
        return false;
    };
    let Ok(saved) = rules(project) else {
        return false;
    };
    match kind {
        // A rule for a folder covers what is inside it.
        Kind::Outside(path) => path.ancestors().any(|folder| {
            let key = format!("outside:{}", folder_key(folder));
            saved.contains(&key)
        }),
        _ => saved.contains(&rule.key),
    }
}

pub fn remember(project: &Path, kind: &Kind<'_>) -> Result<Rule, String> {
    let rule = rule(kind).ok_or("No rule can cover this request")?;
    database(project)?
        .execute(
            "INSERT OR IGNORE INTO permission_rules(rule) VALUES (?1)",
            [&rule.key],
        )
        .map_err(|error| error.to_string())?;
    Ok(rule)
}

pub fn forget(project: &Path, key: &str) -> Result<(), String> {
    database(project)?
        .execute("DELETE FROM permission_rules WHERE rule = ?1", [key])
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(command: &str) -> Option<String> {
        rule(&Kind::Command(command)).map(|rule| rule.key)
    }

    #[test]
    fn a_command_rule_names_its_program_and_subcommand() {
        assert_eq!(
            key("cargo test --locked").as_deref(),
            Some("command:cargo test")
        );
        let git = if cfg!(windows) {
            "C:\\Tools\\Git.EXE Status"
        } else {
            "/usr/bin/git status"
        };
        assert_eq!(key(git).as_deref(), Some("command:git status"));
        assert_eq!(key("rg").as_deref(), Some("command:rg"));
        // An option before the subcommand could change what it does.
        assert_eq!(
            key("git -C .. push").as_deref(),
            Some("exact:git -C .. push")
        );
        // Chains, pipes, redirection and shells are never generalised.
        for command in [
            "cargo test && git push",
            "rg x | more",
            "echo x > a",
            "powershell -c x",
            "cmd /c dir",
            "/bin/dash -c x",
            "doas rm a",
            "eval ls",
            ". ./setup.sh",
            "xargs rm",
            "PATH=. git status",
            "a\nb",
        ] {
            assert_eq!(key(command), None, "{command}");
        }
    }

    #[test]
    fn saved_rules_cover_matching_requests_until_forgotten() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        assert!(!allowed(root, &Kind::Command("cargo test")));
        remember(root, &Kind::Command("cargo test --locked")).unwrap();
        assert!(allowed(root, &Kind::Command("cargo test -- parser")));
        assert!(!allowed(root, &Kind::Command("cargo publish")));
        assert!(!allowed(
            root,
            &Kind::Command("cargo test && cargo publish")
        ));
        assert!(!allowed(root, &Kind::Edit));
        remember(root, &Kind::Edit).unwrap();
        assert!(allowed(root, &Kind::Edit));

        let outside = tempfile::tempdir().unwrap();
        let inner = outside.path().join("docs");
        std::fs::create_dir(&inner).unwrap();
        assert!(!allowed(root, &Kind::Outside(&inner)));
        remember(root, &Kind::Outside(outside.path())).unwrap();
        assert!(allowed(root, &Kind::Outside(&inner.join("a.md"))));

        assert!(remember(root, &Kind::Single).is_err());
        assert_eq!(rules(root).unwrap().len(), 3);
        forget(root, "command:cargo test").unwrap();
        assert!(!allowed(root, &Kind::Command("cargo test")));
    }
}
