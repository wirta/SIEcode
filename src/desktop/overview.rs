// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What the agent is doing now and what the conversation has done, above the event log.
use super::inspector::{Activity, Level};
use std::time::{Duration, Instant};

/// A tool call that has not returned yet.
struct Call {
    /// The agent's id for the call; empty for the local agent, which runs one at a time.
    id: String,
    label: String,
    /// What the agent said the call is for, when it said so.
    purpose: String,
    kind: Kind,
    started: Instant,
}

/// The latest result of one test command.
struct Test {
    command: String,
    summary: String,
    failed: bool,
    time: String,
}

#[derive(Default)]
pub struct Overview {
    calls: Vec<Call>,
    /// The commands the agent keeps running in the background, with when each was first seen.
    background: Vec<(String, Instant)>,
    /// When the open permission request was asked.
    asked: Option<Instant>,
    /// When the running work last reported anything.
    heard: Option<Instant>,
    turns: usize,
    total: usize,
    map: usize,
    searches: usize,
    reads: usize,
    /// The time the finished turns took.
    working: Duration,
    tests: Vec<Test>,
}

/// How long ago, or how long, in the fewest units that read well.
pub fn span(time: Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

/// What a row of the overview shows; it is drawn like an event.
fn row(key: impl std::hash::Hash, glyph: &'static str, text: String, time: String) -> Activity {
    Activity {
        id: egui::Id::new(("overview", key)).value(),
        glyph,
        text,
        detail: String::new(),
        time,
        level: Level::Normal,
    }
}

impl Overview {
    /// The running work reported something.
    pub fn heard(&mut self) {
        self.heard = Some(Instant::now());
    }

    pub fn asked(&mut self, asking: bool) {
        self.asked = asking.then(Instant::now);
    }

    pub fn background(&self) -> usize {
        self.background.len()
    }

    pub fn background_names(&self) -> Vec<&str> {
        self.background
            .iter()
            .map(|(name, _)| name.as_str())
            .collect()
    }

    pub fn tasks(&mut self, tasks: Vec<String>) {
        let seen = std::mem::take(&mut self.background);
        self.background = tasks
            .into_iter()
            .map(|name| {
                let since = seen.iter().find(|(known, _)| *known == name);
                let since = since.map_or_else(Instant::now, |(_, since)| *since);
                (name, since)
            })
            .collect();
    }

    /// The agent called a tool. `arguments` is the call's input as JSON.
    pub fn called(&mut self, id: &str, name: &str, reference: &str, arguments: &str) {
        self.total += 1;
        let kind = kind(name, reference);
        match kind {
            Kind::Map => self.map += 1,
            Kind::Search => self.searches += 1,
            Kind::Read => self.reads += 1,
            _ => {}
        }
        self.calls.push(Call {
            id: id.to_owned(),
            label: call_line(name, reference),
            purpose: purpose(arguments),
            kind,
            started: Instant::now(),
        });
    }

    /// The kind of the newest call that has not returned.
    pub fn current(&self) -> Option<Kind> {
        self.calls.last().map(|call| call.kind)
    }

    /// How long the oldest background command has run, while any does.
    pub fn waited(&self) -> Option<Duration> {
        self.background
            .iter()
            .map(|(_, since)| since.elapsed())
            .max()
    }

    /// The call returned `text`. A test command's result is kept as the latest of its kind.
    pub fn returned(&mut self, id: &str, text: &str, time: String) {
        let Some(index) = self.calls.iter().rposition(|call| call.id == id) else {
            return;
        };
        let call = self.calls.remove(index);
        if !is_test(&call.label) {
            return;
        }
        let Some((summary, failed)) = test_summary(&command_output(text)) else {
            return;
        };
        let command: String = call.label.chars().take(90).collect();
        self.tests.retain(|test| test.command != command);
        self.tests.push(Test {
            command,
            summary,
            failed,
            time,
        });
    }

    /// The turn ended; calls that did not return will not.
    pub fn ended(&mut self, took: Duration, turn: bool) {
        self.calls.clear();
        self.heard = None;
        self.asked = None;
        if turn {
            self.turns += 1;
            self.working += took;
        }
    }

    /// True while a row shows a time that keeps counting.
    pub fn ticking(&self) -> bool {
        !self.calls.is_empty() || !self.background.is_empty() || self.asked.is_some()
    }

    /// What happens now: the agent's state, a question to the user, the calls that have not
    /// returned and the commands in the background.
    pub fn now(
        &self,
        working: Option<(Duration, &str)>,
        asking: Option<&str>,
        output: &str,
    ) -> Vec<Activity> {
        let mut rows = Vec::new();
        match working {
            Some((took, doing)) => {
                let silent = self.heard.map(|heard| heard.elapsed()).unwrap_or_default();
                let mut state = row("state", "›", format!("Working · {doing}"), span(took));
                if silent > Duration::from_secs(60) && asking.is_none() {
                    state.text = format!("No word from the agent for {} · {doing}", span(silent));
                    state.level = Level::Warning;
                }
                rows.push(state);
            }
            None => rows.push(row("state", "·", "Idle".into(), String::new())),
        }
        if let (Some(title), Some(asked)) = (asking, self.asked) {
            let mut question = row(
                "asked",
                "?",
                format!("Waiting for your answer · {title}"),
                span(asked.elapsed()),
            );
            question.level = Level::Warning;
            rows.push(question);
        }
        let last = output.trim_end().lines().last().unwrap_or_default();
        for (index, call) in self.calls.iter().enumerate() {
            let mut text = if call.purpose.is_empty() {
                call.label.clone()
            } else {
                format!("{} · {}", call.purpose, call.label)
            };
            // Only the newest call, when it runs a command, writes the output.
            let command = call.label.split_whitespace().next().unwrap_or_default();
            let command = matches!(
                command.to_ascii_lowercase().as_str(),
                "run" | "bash" | "powershell"
            );
            if index + 1 == self.calls.len() && command && !last.is_empty() {
                text = format!("{text}\n{}", last.chars().take(160).collect::<String>());
            }
            rows.push(row(
                ("call", &call.id, index),
                ">",
                text,
                span(call.started.elapsed()),
            ));
        }
        for (name, since) in &self.background {
            rows.push(row(
                ("background", name),
                "*",
                format!("In the background · {name}"),
                span(since.elapsed()),
            ));
        }
        rows
    }

    /// What the conversation has done so far.
    pub fn totals(&self, context: Option<(usize, usize, usize)>, changed: usize) -> Vec<Activity> {
        let mut rows = Vec::new();
        if let Some((tokens, budget, compactions)) = context {
            let share = (tokens * 100).checked_div(budget).unwrap_or(0);
            let mut text = format!(
                "Context {share}% · {} of {} tokens",
                thousands(tokens),
                thousands(budget)
            );
            if compactions > 0 {
                text.push_str(&format!(" · compacted {compactions}×"));
            }
            let mut context = row("context", "·", text, String::new());
            if share >= 80 {
                context.level = Level::Warning;
            }
            rows.push(context);
        }
        let turns = format!(
            "{} turns · {} calls · {} working",
            self.turns,
            self.total,
            span(self.working)
        );
        rows.push(row("turns", "·", turns, String::new()));
        let files = format!("{} file reads · {changed} changed files", self.reads);
        rows.push(row("files", "·", files, String::new()));
        let map = format!(
            "{} map questions · {} own searches",
            self.map, self.searches
        );
        rows.push(row("map", "·", map, String::new()));
        for test in &self.tests {
            let mut result = row(
                ("test", &test.command),
                if test.failed { "!" } else { "+" },
                format!("{} · {}", test.command, test.summary),
                test.time.clone(),
            );
            if test.failed {
                result.level = Level::Error;
            }
            rows.push(result);
        }
        rows
    }
}

fn thousands(number: usize) -> String {
    match number {
        0..10_000 => number.to_string(),
        _ => format!("{}k", number / 1000),
    }
}

/// What kind of work a call is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Map,
    Search,
    Read,
    Edit,
    Test,
    /// Waiting: a sleep, or a look at a background command's output.
    Wait,
    /// Compiling or checking the code.
    Build,
    /// Another command.
    Run,
    Other,
}

/// The purpose an agent gives a call, as Claude Code's `description`.
fn purpose(arguments: &str) -> String {
    let input = serde_json::from_str::<serde_json::Value>(arguments).unwrap_or_default();
    let text = input["description"].as_str().unwrap_or_default();
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

/// A call on one line: the tool and what it works on.
pub fn call_line(name: &str, reference: &str) -> String {
    let name = crate::tool_servers::shown(name);
    let line = format!("{name} {}", reference.replace(['\r', '\n'], " "));
    line.chars().take(160).collect()
}

/// What kind of work a call is, from its tool and what it works on.
fn kind(name: &str, reference: &str) -> Kind {
    let name = name.to_ascii_lowercase();
    if name == "map" || name.ends_with("__map") {
        return Kind::Map;
    }
    if matches!(name.as_str(), "grep" | "glob" | "search" | "list" | "ls") {
        return Kind::Search;
    }
    if matches!(name.as_str(), "read" | "view" | "notebookread") {
        return Kind::Read;
    }
    if matches!(
        name.as_str(),
        "edit" | "write" | "multiedit" | "notebookedit" | "apply_patch"
    ) {
        return Kind::Edit;
    }
    if matches!(
        name.as_str(),
        "bashoutput" | "taskoutput" | "monitor" | "wait" | "sleep"
    ) {
        return Kind::Wait;
    }
    if matches!(name.as_str(), "run" | "bash" | "powershell") {
        let command = reference.trim_start().to_ascii_lowercase();
        // A shell wrapper first names the shell; the command follows it.
        let command = command
            .rsplit_once(" -command ")
            .map_or(command.as_str(), |(_, rest)| rest)
            .trim_start_matches(['"', '\'']);
        if is_test(command) {
            return Kind::Test;
        }
        let mut words = command.split_whitespace();
        let first = words.next().unwrap_or_default();
        let second = words.next().unwrap_or_default();
        let build = ["build", "check", "clippy", "compile", "run build"];
        if matches!(
            first,
            "make" | "cmake" | "msbuild" | "gcc" | "clang" | "tsc" | "javac"
        ) || matches!(
            first,
            "cargo" | "dotnet" | "npm" | "pnpm" | "yarn" | "gradle" | "mvn" | "go"
        ) && build
            .iter()
            .any(|word| second == *word || command.contains(&format!(" {word}")))
        {
            return Kind::Build;
        }
        if first == "git" && matches!(second, "status" | "diff" | "log" | "show" | "blame") {
            return Kind::Read;
        }
        return match first {
            "find" | "fd" | "get-childitem" | "dir" | "ls" | "gci" | "tree" => Kind::Search,
            "type" | "more" => Kind::Read,
            program if crate::friction::SEARCH_PROGRAMS.contains(&program) => Kind::Search,
            program if crate::friction::READ_PROGRAMS.contains(&program) => Kind::Read,
            "sleep" | "start-sleep" | "timeout" => Kind::Wait,
            _ => Kind::Run,
        };
    }
    Kind::Other
}

/// True when the call runs tests.
fn is_test(label: &str) -> bool {
    let label = label.to_ascii_lowercase();
    [
        "cargo test",
        "cargo nextest",
        "pytest",
        "npm test",
        "npm run test",
        "yarn test",
        "pnpm test",
        "dotnet test",
        "go test",
        "jest",
        "vitest",
        "mvn test",
        "gradle test",
        "ctest",
        "unittest",
    ]
    .iter()
    .any(|runner| label.contains(runner))
}

/// The command's output: Codex reports a command as a whole item.
fn command_output(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|item| item["aggregatedOutput"].as_str().map(str::to_owned))
        .unwrap_or_else(|| text.to_owned())
}

/// How many tests passed and failed, and whether any failed, read from a test run's output.
fn test_summary(output: &str) -> Option<(String, bool)> {
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut found = false;
    // Rust prints one line for each test binary.
    for line in output
        .lines()
        .filter(|line| line.trim_start().starts_with("test result:"))
    {
        let (p, f) = counts(line);
        passed += p.unwrap_or(0);
        failed += f.unwrap_or(0);
        found = true;
    }
    if !found {
        // Elsewhere the summary is the last line that counts passed or failed tests.
        let line = output.lines().rev().find(|line| {
            let (p, f) = counts(line);
            p.is_some() || f.is_some()
        });
        if let Some(line) = line {
            let (p, f) = counts(line);
            passed = p.unwrap_or(0);
            failed = f.unwrap_or(0);
            found = true;
        }
    }
    if found {
        return Some((format!("{passed} passed, {failed} failed"), failed > 0));
    }
    // Go reports each package as ok or FAIL.
    let lines = || output.lines().map(str::trim_start);
    if lines().any(|line| line.starts_with("FAIL")) {
        return Some(("failed".into(), true));
    }
    lines()
        .any(|line| line.starts_with("ok "))
        .then(|| ("passed".into(), false))
}

/// The numbers next to "passed" and "failed" on one line, as "5 passed" or "Passed: 5".
fn counts(line: &str) -> (Option<usize>, Option<usize>) {
    let words: Vec<String> = line
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '.' | '|' | '='))
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let number = |index: usize| words.get(index).and_then(|word| word.parse::<usize>().ok());
    let mut passed = None;
    let mut failed = None;
    for (index, word) in words.iter().enumerate() {
        let (label, after) = match word.strip_suffix(':') {
            Some(label) => (label, true),
            None => (word.as_str(), false),
        };
        let count = if after {
            number(index + 1)
        } else {
            index.checked_sub(1).and_then(number)
        };
        match label {
            "passed" | "passing" => passed = passed.or(count),
            "failed" | "failing" | "errors" | "error" => {
                failed = count.map(|count| count + failed.unwrap_or(0)).or(failed);
            }
            _ => {}
        }
    }
    (passed, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_runs_are_read_from_their_output() {
        let rust = "running 3 tests\ntest result: ok. 3 passed; 0 failed; 1 ignored\n\ntest result: FAILED. 2 passed; 1 failed; 0 ignored";
        assert_eq!(
            test_summary(rust),
            Some(("5 passed, 1 failed".into(), true))
        );
        let pytest = "collected 4 items\n...\n===== 4 passed in 0.12s =====";
        assert_eq!(
            test_summary(pytest),
            Some(("4 passed, 0 failed".into(), false))
        );
        let jest = "Tests:       1 failed, 5 passed, 6 total";
        assert_eq!(
            test_summary(jest),
            Some(("5 passed, 1 failed".into(), true))
        );
        let dotnet = "Failed!  - Failed:     2, Passed:    10, Skipped:     0, Total:    12";
        assert_eq!(
            test_summary(dotnet),
            Some(("10 passed, 2 failed".into(), true))
        );
        assert_eq!(
            test_summary("ok  \texample.com/pkg\t0.2s"),
            Some(("passed".into(), false))
        );
        assert_eq!(test_summary("Compiling"), None);
        let codex = r#"{"aggregatedOutput":"test result: ok. 7 passed; 0 failed"}"#;
        assert_eq!(
            test_summary(&command_output(codex)),
            Some(("7 passed, 0 failed".into(), false))
        );
    }

    #[test]
    fn activity_recognizes_shared_programs_and_directory_listings() {
        assert_eq!(kind("run", "Select-String name src/lib.rs"), Kind::Search);
        assert_eq!(kind("run", "Get-ChildItem src"), Kind::Search);
        assert_eq!(kind("Bash", "sed -n 2,8p src/lib.rs"), Kind::Read);
        assert_eq!(kind("PowerShell", "Get-Content src/lib.rs"), Kind::Read);
    }

    #[test]
    fn calls_are_counted_by_kind() {
        let mut overview = Overview::default();
        overview.called("a", "mcp__siecode__map", "Journal", "{}");
        overview.called("b", "Grep", "fn main", "{}");
        overview.called(
            "c",
            "run",
            r#""powershell.exe" -Command "rg -n Turn src""#,
            "",
        );
        overview.called("d", "Read", "src/main.rs", "{}");
        overview.called(
            "e",
            "Bash",
            "cargo test --locked",
            r#"{"command": "cargo test --locked", "description": "Run the tests"}"#,
        );
        assert_eq!(
            (
                overview.map,
                overview.searches,
                overview.reads,
                overview.total
            ),
            (1, 2, 1, 5)
        );
        assert_eq!(overview.current(), Some(Kind::Test));
        assert_eq!(kind("Bash", "cargo build --release"), Kind::Build);
        assert_eq!(
            kind("run", r#""powershell.exe" -Command "npm run build""#),
            Kind::Build
        );
        assert_eq!(kind("Bash", "git diff src/main.rs"), Kind::Read);
        assert_eq!(kind("Bash", "git commit -m x"), Kind::Run);
        let now = overview.now(None, None, "");
        assert!(
            now.iter()
                .any(|row| row.text == "Run the tests · Bash cargo test --locked")
        );
        overview.returned("e", "test result: ok. 2 passed; 0 failed", "10:00".into());
        assert_eq!(overview.tests.len(), 1);
        assert_eq!(overview.calls.len(), 4);
        overview.ended(Duration::from_secs(5), true);
        assert!(overview.calls.is_empty());
        assert_eq!(overview.turns, 1);
    }
}
