// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Which of an agent's shell commands can have changed code, and which commit it. Looking at
//! every file after a command that only reads would make the agent wait for nothing. When a
//! command is not understood, it counts as one that may have changed something.

use crate::friction::{READ_PROGRAMS, SEARCH_PROGRAMS, script};
use regex::Regex;
use std::sync::LazyLock;

/// Programs that only read or print, besides those that `friction` knows.
const READERS: &[&str] = &[
    "basename",
    "cd",
    "chcp",
    "cmp",
    "comm",
    "cut",
    "date",
    "df",
    "diff",
    "dir",
    "dirname",
    "du",
    "echo",
    "env",
    "exit",
    "export",
    "false",
    "fd",
    "file",
    "format-list",
    "format-table",
    "gci",
    "get-childitem",
    "get-command",
    "get-date",
    "get-item",
    "get-location",
    "get-process",
    "hostname",
    "jq",
    "less",
    "ls",
    "measure-object",
    "more",
    "nl",
    "od",
    "out-null",
    "out-string",
    "printenv",
    "printf",
    "ps",
    "pwd",
    "read",
    "realpath",
    "resolve-path",
    "select-object",
    "set-location",
    "sleep",
    "sort",
    "sort-object",
    "split-path",
    "stat",
    "tasklist",
    "test",
    "test-path",
    "tr",
    "tree",
    "true",
    "type",
    "uname",
    "uniq",
    "wait",
    "wc",
    "where",
    "whereis",
    "which",
    "whoami",
    "write-host",
    "write-output",
    "[",
    "[[",
];
/// What Git is asked for that changes no file of the project.
const GIT_READS: &[&str] = &[
    "add",
    "blame",
    "branch",
    "cat-file",
    "check-ignore",
    "commit",
    "config",
    "describe",
    "diff",
    "fetch",
    "grep",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "push",
    "reflog",
    "remote",
    "rev-list",
    "rev-parse",
    "shortlog",
    "show",
    "status",
    "tag",
];
/// What Git does that puts other versions of many files in place.
const GIT_MOVES: &[&str] = &[
    "am",
    "checkout",
    "cherry-pick",
    "clone",
    "merge",
    "pull",
    "rebase",
    "reset",
    "restore",
    "revert",
    "stash",
    "switch",
    "worktree",
];

/// The programs that a command starts, each with its arguments. What quotes hold is not
/// looked into: it stands there as `q`.
fn programs(command: &str) -> Vec<Vec<String>> {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)"(?:[^"\\`]|\\.)*"|'[^']*'"#).expect("quoted text pattern")
    });
    let plain = QUOTED.replace_all(script(command), "q");
    plain
        .split([';', '|', '&', '\n', '(', ')', '{', '}', '`'])
        .map(|part| {
            part.split_whitespace()
                // `VAR=value program`, and the words of loops and conditions before one.
                .skip_while(|word| {
                    matches!(
                        *word,
                        "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" | "time"
                    ) || word.split_once('=').is_some_and(|(name, _)| {
                        !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                    })
                })
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|words| !words.is_empty())
        .collect()
}

/// The name of a program without its folder and extension.
fn program(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// What Git is asked to do, after options such as `-C folder`.
fn git(words: &[String]) -> Option<&str> {
    let mut rest = words.iter().skip(1);
    while let Some(word) = rest.next() {
        if matches!(word.as_str(), "-C" | "-c") {
            rest.next();
        } else if !word.starts_with('-') {
            return Some(word);
        }
    }
    None
}

/// Whether a command only reads files or prints something.
pub fn only_reads(command: &str) -> bool {
    static HARMLESS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:\d|\*|&)?>{1,2}\s*(?:/dev/null|\$null|&\d|(?i:nul)\b)")
            .expect("harmless redirection pattern")
    });
    // A substitution inside quotes runs a command that is not looked into.
    let command = script(command);
    if command.contains("<<") || command.contains("$(") && command.contains('"') {
        return false;
    }
    let command = HARMLESS.replace_all(command, " ");
    let programs = programs(&command);
    !programs.is_empty()
        && programs.iter().all(|words| {
            if words.iter().any(|word| word.contains('>')) {
                return false;
            }
            let name = program(&words[0]);
            let has = |start: &str| words[1..].iter().any(|word| word.starts_with(start));
            match name.as_str() {
                "for" | "done" | "fi" | "esac" => true,
                "sed" => !has("-i") && !has("--in-place"),
                "find" => !["-delete", "-exec", "-ok", "-fprint"]
                    .iter()
                    .any(|o| has(o)),
                "sort" => !has("-o"),
                "git" => git(words).is_none_or(|asked| GIT_READS.contains(&asked)),
                name => {
                    READERS.contains(&name)
                        || READ_PROGRAMS.contains(&name)
                        || SEARCH_PROGRAMS.contains(&name)
                }
            }
        })
}

/// The work a command does, as each program that may change something and what it is asked,
/// such as `cargo test`. Two commands that differ only in their options do the same work.
pub fn work(command: &str) -> Vec<String> {
    let mut work: Vec<String> = programs(command)
        .iter()
        .filter(|words| !only_reads(&words.join(" ")))
        .map(|words| {
            let asked = words[1..].iter().find(|word| !word.starts_with('-'));
            let asked = asked.map_or(String::new(), |word| format!(" {word}"));
            format!("{}{asked}", program(&words[0]))
        })
        .collect();
    work.dedup();
    work
}

/// Whether a command has Git put other versions of files in place, which says nothing about
/// what the agent changed.
pub fn moves_versions(command: &str) -> bool {
    asks_git(command, GIT_MOVES)
}

/// Whether a command makes a commit.
pub fn commits(command: &str) -> bool {
    asks_git(command, &["commit"])
}

/// Whether a command asks Git for one of these.
fn asks_git(command: &str, wanted: &[&str]) -> bool {
    programs(command).iter().any(|words| {
        program(&words[0]) == "git" && git(words).is_some_and(|asked| wanted.contains(&asked))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_only_read_are_told_from_those_that_may_write() {
        for command in [
            "ls -la src",
            "cat src/main.rs | head -20",
            "rg -n 'fn main' src && git status --short",
            "cd /c/work/app && git -C sub log --oneline -5 2>&1 | tail -3",
            "sed -n '1,20p' src/main.rs",
            "find . -name '*.rs' 2>/dev/null | wc -l",
            "for f in src/*.rs; do wc -l $f; done",
            "Get-ChildItem src | Select-Object -First 5",
            "git commit -m 'Rewrite; rm -rf the > old merge'",
            "echo \"a > b\"",
            "LC_ALL=C sort names.txt | uniq -c",
            r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -Command 'rg -n "fn main" src'"#,
            r#""C:\WINDOWS\system32\cmd.exe" /d /c 'type src\main.rs'"#,
            "bash -lc 'ls src'",
        ] {
            assert!(only_reads(command), "{command}");
        }
        for command in [
            "python tools/rename.py",
            "sed -i 's/a/b/' src/main.rs",
            "echo x > src/main.rs",
            "echo x >> src/main.rs 2>/dev/null",
            "cat <<'E' > a.py\nx = 1\nE",
            "git apply change.patch",
            "find . -name '*.bak' -delete",
            "ls && rm src/old.rs",
            "cargo fmt",
            "echo \"$(python tools/rename.py)\"",
            "Set-Content a.txt b",
            "cat a | tee b",
            r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -Command 'python tools/rename.py'"#,
            r#""C:\WINDOWS\system32\cmd.exe" /c 'python tools\rename.py'"#,
            // What comes before another shell counts too.
            "rm src/old.rs; powershell -Command 'ls'",
            "",
        ] {
            assert!(!only_reads(command), "{command}");
        }
        for command in [
            "git checkout main",
            "cd app && git -c core.autocrlf=false stash pop",
            "git reset --hard HEAD~1; ls",
        ] {
            assert!(moves_versions(command), "{command}");
            assert!(!only_reads(command), "{command}");
        }
        for command in ["git commit -m 'git checkout main'", "git apply a.patch"] {
            assert!(!moves_versions(command), "{command}");
        }
        for command in [
            "git commit -m 'Fix it'",
            "git add -A && git -C sub commit --amend --no-edit",
            "git commit -m \"$(cat <<'EOF'\nFix `it` (again)\nEOF\n)\"",
            "python tools/fix.py; git.exe commit -F message.txt",
            // As Codex on Windows writes it.
            r#""C:\\WINDOWS\\System32\\cmd.exe" /c 'git add -A && git commit -q -m "Fix it"'"#,
            r#""C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe" -Command "cmd.exe /c 'git add -A && git commit -q -m \"Fix it\"'""#,
        ] {
            assert!(commits(command), "{command}");
        }
        for command in ["git log --grep commit", "echo 'git commit'", "git status"] {
            assert!(!commits(command), "{command}");
        }
    }
}
