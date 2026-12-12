// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What SIECode measures of an agent's turn by itself, for debug learning. An agent reports the
//! friction it notices; these signals catch the waste it does not, such as reading the history
//! one message at a time, or searching again for what the map was just asked.

use std::path::Path;

/// One tool call of a turn, as the conversation shows it.
pub struct Call {
    pub name: String,
    pub arguments: String,
    pub result: String,
}

/// History reads in a row that count as reading it one message at a time.
const CHAIN: usize = 3;

/// Keep the turn's signals next to the agents' own reports. A turn without waste keeps nothing.
pub fn record(
    project: &Path,
    agent: &str,
    calls: &[Call],
    context: Option<usize>,
) -> Result<(), String> {
    match measure(calls, context) {
        Some(signals) => crate::memory::record_measured(project, agent, &signals),
        None => Ok(()),
    }
}

/// The turn's signals in a few lines, or None when none of them shows waste.
fn measure(calls: &[Call], context: Option<usize>) -> Option<String> {
    let mut lines = Vec::new();
    // The same call made again with the same input.
    let mut seen: Vec<(&str, &str, usize)> = Vec::new();
    for call in calls {
        match seen
            .iter_mut()
            .find(|(name, arguments, _)| *name == call.name && *arguments == call.arguments)
        {
            Some(entry) => entry.2 += 1,
            None => seen.push((&call.name, &call.arguments, 1)),
        }
    }
    for (name, arguments, times) in seen.iter().filter(|(_, _, times)| *times > 1).take(3) {
        lines.push(format!(
            "repeated {times} times: {name} {}",
            short(arguments, 100)
        ));
    }
    let failed: Vec<&Call> = calls.iter().filter(|call| failed(&call.result)).collect();
    if let Some(first) = failed.first() {
        lines.push(format!(
            "failed {} calls; first: {} {}: {}",
            failed.len(),
            first.name,
            short(&first.arguments, 80),
            short(&first.result, 160)
        ));
    }
    let mut chain = 0;
    let mut longest = 0;
    for call in calls {
        chain = if reads_history(call) { chain + 1 } else { 0 };
        longest = longest.max(chain);
    }
    if longest >= CHAIN {
        lines.push(format!(
            "read the history one message at a time: {longest} reads in a row"
        ));
    }
    let again = searched_after_find(calls);
    if !again.is_empty() {
        lines.push(format!(
            "searched the text again after find for: {}",
            again.join(", ")
        ));
    }
    if lines.is_empty() {
        return None;
    }
    let maps = calls.iter().filter(|call| is_map(call)).count();
    let mut text = format!("{} tool calls, {maps} of them to the map", calls.len());
    if let Some(tokens) = context {
        text.push_str(&format!(", {tokens} tokens of context at the end"));
    }
    text.push('.');
    for line in lines {
        text.push_str("\n- ");
        text.push_str(&line);
    }
    Some(text)
}

/// Whether a call's result says it failed: an error field, an exit code other than 0, a failed
/// status, or a tool error, as SIECode's agent, Codex and Claude Code each report it.
fn failed(result: &str) -> bool {
    let text = result.trim_start();
    if text.starts_with("<tool_use_error>") || text.starts_with("Error:") {
        return true;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(object) = value.as_object()
    {
        let code = ["exit_code", "exitCode"]
            .iter()
            .find_map(|key| object.get(*key).and_then(serde_json::Value::as_i64));
        return object.get("error").is_some_and(|error| !error.is_null())
            || code.is_some_and(|code| code != 0)
            || object.get("status").and_then(serde_json::Value::as_str) == Some("failed");
    }
    text.lines().take(3).any(|line| {
        line.trim()
            .strip_prefix("Exit code ")
            .or_else(|| line.trim().strip_prefix("Exit code: "))
            .is_some_and(|code| code.trim() != "0")
    })
}

/// The map's operation of a call to it, if it is one.
fn map_operation(call: &Call) -> Option<String> {
    if !is_map(call) {
        return None;
    }
    field(call, "operation")
}

/// One field of a map call's input: Claude Code and SIECode's agent give the input itself,
/// Codex the whole call with the input under arguments.
fn field(call: &Call, key: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(&call.arguments).ok()?;
    [&value[key], &value["arguments"][key]]
        .into_iter()
        .find_map(|field| field.as_str().map(str::to_owned))
}

fn is_map(call: &Call) -> bool {
    call.name == "map" || call.name.ends_with("__map") || call.name.contains("siecode")
}

fn reads_history(call: &Call) -> bool {
    call.name == "history_get" || map_operation(call).as_deref() == Some("message")
}

/// Words a find was asked for that a later text search looked for again: the map's answer did
/// not give what the agent needed.
fn searched_after_find(calls: &[Call]) -> Vec<String> {
    let mut asked: Vec<String> = Vec::new();
    let mut again: Vec<String> = Vec::new();
    for call in calls {
        if map_operation(call).as_deref() == Some("find") {
            let target = field(call, "target").unwrap_or_default().to_lowercase();
            asked.extend(
                target
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .filter(|word| word.len() >= 4)
                    .map(str::to_owned),
            );
        } else if searches(call) {
            let arguments = call.arguments.to_lowercase();
            for word in &asked {
                if arguments.contains(word.as_str()) && !again.contains(word) {
                    again.push(word.clone());
                }
            }
        }
    }
    again
}

/// Whether a call searches the text: a search tool, or a command that runs a search program.
fn searches(call: &Call) -> bool {
    let name = call.name.to_lowercase();
    if name.contains("grep") || name.contains("search") || name == "glob" {
        return !name.starts_with("history");
    }
    let arguments = call.arguments.to_lowercase();
    ["rg ", "grep ", "select-string", "findstr "]
        .iter()
        .any(|program| arguments.contains(program))
}

fn short(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, arguments: &str, result: &str) -> Call {
        Call {
            name: name.into(),
            arguments: arguments.into(),
            result: result.into(),
        }
    }

    #[test]
    fn waste_an_agent_does_not_notice_is_measured() {
        let find = r#"{"type":"mcpToolCall","tool":"map","arguments":{"operation":"find","target":"vendor folder rule"}}"#;
        let message = r#"{"operation":"message","target":"12"}"#;
        let calls = [
            call("map", find, "Definitions (3): ..."),
            call("Grep", r#"{"pattern":"vendor"}"#, "src/a.rs:3"),
            call("mcp__siecode__map", message, "..."),
            call("mcp__siecode__map", message, "..."),
            call("history_get", r#"{"id":13}"#, "..."),
            call("run", r#"{"command":"cargo test"}"#, r#"{"exit_code":101}"#),
            call(
                "Bash",
                r#"{"command":"cargo test"}"#,
                "Exit code 1\nerror[E0308]",
            ),
            call(
                "Read",
                r#"{"file_path":"a.rs"}"#,
                "<tool_use_error>File does not exist",
            ),
        ];
        let text = measure(&calls, Some(52_000)).unwrap();
        assert!(
            text.starts_with("8 tool calls, 3 of them to the map, 52000 tokens"),
            "{text}"
        );
        assert!(
            text.contains("- repeated 2 times: mcp__siecode__map"),
            "{text}"
        );
        assert!(text.contains("- failed 3 calls; first: run"), "{text}");
        assert!(text.contains("3 reads in a row"), "{text}");
        assert!(text.contains("again after find for: vendor"), "{text}");
        // A turn without waste says nothing.
        let calm = [
            call("mcp__siecode__map", find, "..."),
            call("Read", "{}", "fn a() {}"),
        ];
        assert_eq!(measure(&calm, None), None);
        assert!(!failed(r#"{"exit_code":0,"stdout":"ok"}"#));
        assert!(failed(r#"{"status":"failed","exitCode":null}"#));
    }
}
