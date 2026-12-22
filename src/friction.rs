// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What SIECode measures of an agent's turn by itself, for debug learning. An agent reports the
//! friction it notices; these signals catch the waste it does not, such as reading the history
//! one message at a time, or searching again for what the map was just asked. Every turn with
//! tool calls also keeps what they were, so the turns that used the map well count as well.

use crate::short_text;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

// The activity panel also recognizes these programs. Debug learning additionally
// checks arguments and command boundaries before counting a file read or search.
pub(crate) const SEARCH_PROGRAMS: &[&str] = &["rg", "grep", "findstr", "select-string"];
pub(crate) const READ_PROGRAMS: &[&str] = &["cat", "head", "tail", "sed", "get-content", "gc"];

/// A command that starts by searching or reading files. One that only filters another
/// command's output, as in `cargo test | grep`, looks nothing up in the project.
static SEARCH: LazyLock<Regex> = LazyLock::new(|| {
    let programs = SEARCH_PROGRAMS.join("|");
    Regex::new(&format!(
        r#"(?i)(?:^|[;&\n'"(])\s*(?:{programs}|git grep)\s"#
    ))
    .expect("search pattern")
});
static READ: LazyLock<Regex> = LazyLock::new(|| {
    let programs = READ_PROGRAMS
        .iter()
        .map(|&name| match name {
            "cat" => r"cat\s+[^<>\s]".to_owned(),
            "sed" => r"sed\s+-n\s".to_owned(),
            _ => format!(r"{name}\s"),
        })
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!(r#"(?i)(?:^|[;&\n'"(])\s*(?:{programs})"#)).expect("read pattern")
});
/// A command that ends with a search, whose exit code is then the command's.
static ENDS_WITH_SEARCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:^|[|;&\n'"(])\s*(?:rg|(?:git )?grep|findstr)\s[^;&\n]*$"#)
        .expect("last search pattern")
});

/// One tool call of a turn, as the conversation shows it.
pub struct Call {
    pub name: String,
    pub arguments: String,
    pub result: String,
}

/// History reads in a row that count as reading it one message at a time.
const CHAIN: usize = 3;

/// Keep what the turn's calls were, and its waste, next to the agents' own reports.
pub fn record(
    project: &Path,
    agent: &str,
    session: &str,
    calls: &[Call],
    context: Option<usize>,
) -> Result<(), String> {
    match measure(calls, context) {
        Some(measured) => {
            crate::memory::record_measured(project, agent, &short_text(session, 100), &measured)
        }
        None => Ok(()),
    }
}

/// What the turn's calls were in one line, and a line for each sign of waste. None for a turn
/// without calls.
fn measure(calls: &[Call], context: Option<usize>) -> Option<String> {
    if calls.is_empty() {
        return None;
    }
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
            short_text(arguments, 100)
        ));
    }
    let failed: Vec<&Call> = calls.iter().filter(|call| failed(call)).collect();
    if let Some(first) = failed.first() {
        lines.push(format!(
            "failed {} calls; first: {} {}: {}",
            failed.len(),
            first.name,
            short_text(&first.arguments, 80),
            short_text(&first.result, 160)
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
    let mut operations: BTreeMap<String, usize> = BTreeMap::new();
    for (index, call) in calls.iter().enumerate() {
        let Some(operation) = map_operation(call) else {
            continue;
        };
        if operation == "find" {
            lines.push(navigation(call, &calls[index + 1..]));
        }
        *operations.entry(operation).or_default() += 1;
    }
    let maps = calls.iter().filter(|call| is_map(call)).count();
    let mut text = format!("{} tool calls, {maps} of them to the map", calls.len());
    if !operations.is_empty() {
        let operations: Vec<String> = operations
            .iter()
            .map(|(operation, count)| format!("{operation} {count}"))
            .collect();
        text.push_str(&format!(" ({})", operations.join(", ")));
    }
    // The calls the map could have answered, unlike a build or a screenshot.
    text.push_str(&format!(
        ", {} text searches, {} file reads",
        calls.iter().filter(|call| searches(call)).count(),
        calls.iter().filter(|call| reads_file(call)).count()
    ));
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
/// status, or a tool error, as SIECode's agent, Codex and Claude Code each report it. A search
/// that found nothing ends with exit code 1, which is an answer.
fn failed(call: &Call) -> bool {
    let empty_search =
        || command(call).is_some_and(|text| ENDS_WITH_SEARCH.is_match(&text.replace("2>&1", "")));
    let text = call.result.trim_start();
    if text.starts_with("<tool_use_error>") || text.starts_with("Error:") {
        return true;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(object) = value.as_object()
    {
        let code = ["exit_code", "exitCode"]
            .iter()
            .find_map(|key| object.get(*key).and_then(serde_json::Value::as_i64));
        if code == Some(1) && empty_search() {
            return false;
        }
        return object.get("error").is_some_and(|error| !error.is_null())
            || code.is_some_and(|code| code != 0)
            || object.get("status").and_then(serde_json::Value::as_str) == Some("failed");
    }
    text.lines().take(3).any(|line| {
        line.trim()
            .strip_prefix("Exit code ")
            .or_else(|| line.trim().strip_prefix("Exit code: "))
            .is_some_and(|code| match code.trim() {
                "0" => false,
                "1" => !empty_search(),
                _ => true,
            })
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

/// The command line a call runs, if it runs one.
fn command(call: &Call) -> Option<String> {
    field(call, "command")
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

/// Whether a call searches the project's text: a search tool, or a command that starts with a
/// search program. Searches of the web, the history and an agent's own tools do not count.
fn searches(call: &Call) -> bool {
    if let Some(command) = command(call) {
        return SEARCH.is_match(&command);
    }
    let name = call.name.to_lowercase();
    let elsewhere = ["web", "tool", "history"]
        .iter()
        .any(|kind| name.starts_with(kind));
    !elsewhere && (name.contains("grep") || name.contains("search") || name == "glob")
}

/// Whether a call reads a file's text: a read tool, or a command that starts with one. Looking
/// at an image is not reading, and a command that also searches counts as a search.
fn reads_file(call: &Call) -> bool {
    if let Some(command) = command(call) {
        return READ.is_match(&command) && !SEARCH.is_match(&command);
    }
    let path = ["file_path", "path"]
        .iter()
        .find_map(|key| field(call, key))
        .unwrap_or_default()
        .to_lowercase();
    let image = [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp"]
        .iter()
        .any(|extension| path.ends_with(extension));
    call.name.eq_ignore_ascii_case("read") && !image
}

/// A path alone is weaker evidence than reading the area the map pointed to.
/// Line numbers here are inclusive and start at one.
struct Location {
    path: String,
    lines: Option<(usize, usize)>,
}

impl Location {
    fn new(path: &str, lines: Option<(usize, usize)>) -> Self {
        Self {
            path: path.replace('\\', "/"),
            lines: lines.filter(|(start, end)| *start > 0 && start <= end),
        }
    }

    fn result(row: &str) -> Option<Self> {
        row.trim().split("  ").take(2).find_map(|part| {
            if let Some(path) = part.strip_suffix(" (outline)") {
                return Some(Self::new(path, None));
            }
            let (path, range) = part.rsplit_once(':')?;
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            Some(Self::new(
                path,
                Some((first.parse().ok()?, last.parse().ok()?)),
            ))
        })
    }

    fn range(&self) -> String {
        match self.lines {
            Some((a, b)) if a == b => format!(":{a}"),
            Some((a, b)) => format!(":{a}-{b}"),
            None => String::new(),
        }
    }

    fn matches(&self, result: &Self) -> bool {
        Path::new(&self.path).ends_with(&result.path)
            || cfg!(windows)
                && Path::new(&self.path.to_ascii_lowercase())
                    .ends_with(result.path.to_ascii_lowercase())
    }
}

fn structured_read(call: &Call) -> Option<Location> {
    let path = field(call, "file_path").or_else(|| field(call, "path"))?;
    let input: serde_json::Value = serde_json::from_str(&call.arguments).ok()?;
    let args = input.get("arguments").unwrap_or(&input);
    let output = serde_json::from_str::<serde_json::Value>(&call.result).ok();
    // The local reader counts characters for offset. Claude counts lines.
    let lines = if let Some(numbered) = output.as_ref().and_then(|v| v["lines"].as_str()) {
        let mut numbers = numbered
            .lines()
            .filter_map(|s| s.split_once(": ")?.0.parse::<usize>().ok());
        numbers
            .next()
            .map(|start| (start, numbers.next_back().unwrap_or(start)))
    } else if args["file_path"].is_string() {
        let start = (args["offset"].as_u64().unwrap_or(1) as usize).max(1);
        let count = args["limit"].as_u64().map(|n| n as usize);
        let actual = call
            .result
            .lines()
            .take_while(|line| {
                line.trim_start().starts_with(|c: char| c.is_ascii_digit()) && line.contains('→')
            })
            .count();
        let size = if actual > 0 { Some(actual) } else { count };
        size.and_then(|n| Some((start, start.checked_add(n.checked_sub(1)?)?)))
    } else {
        None
    };
    Some(Location::new(&path, lines))
}

/// Recognize common literal reads only. Never run or expand a command from a transcript.
fn shell_reads(command: &str) -> Vec<Location> {
    static READER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?ix)(?:^|[;&\n'"(])\s*(?:
        sed\s+-n\s+['"]?(\d+)(?:,(\d+))?p['"]? |
        (head|tail)(?:\s+-(?:n\s*)?(\d+))? |
        (?:get-content|gc|cat)(?:\s+-(?:literalpath|path))?
        )\s+("[^"]+"|'[^']+'|[^'"$<>\s;|&)]+)([^\n;&]*)"#,
        )
        .unwrap()
    });
    static INDEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\)\s*\[\s*(\d+)\s*\.\.\s*(\d+)\s*\]").unwrap());
    static PAGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^\s*(?:\|\s*(?:select-object|select)\s+(?:-skip\s+(\d+)\s+)?-first|-(?:totalcount|first|head))\s+(\d+)\b"
    ).unwrap()
    });
    READER
        .captures_iter(command)
        .filter_map(|c| {
            let path = c[5].trim_matches(['\'', '"']);
            if path.starts_with('-') || path.contains(['$', '*', '?']) {
                return None;
            }
            let after = &c[6];
            let lines = if let Some(first) = c.get(1) {
                let start = first.as_str().parse().ok()?;
                Some((start, c.get(2).unwrap_or(first).as_str().parse().ok()?))
            } else if let Some(tool) = c.get(3) {
                let n = c.get(4).map_or("10", |n| n.as_str()).parse().ok()?;
                tool.as_str().eq_ignore_ascii_case("head").then_some((1, n))
            } else if let Some(page) = INDEX.captures(after) {
                Some((
                    page[1].parse::<usize>().ok()?.checked_add(1)?,
                    page[2].parse::<usize>().ok()?.checked_add(1)?,
                ))
            } else if let Some(page) = PAGE.captures(after) {
                let skip = page
                    .get(1)
                    .map_or("0", |n| n.as_str())
                    .parse::<usize>()
                    .ok()?;
                Some((
                    skip.checked_add(1)?,
                    skip.checked_add(page[2].parse().ok()?)?,
                ))
            } else {
                None
            };
            Some(Location::new(path, lines))
        })
        .collect()
}

fn read_locations(call: &Call) -> Vec<Location> {
    if !reads_file(call) || failed(call) {
        return Vec::new();
    }
    if let Some(command) = command(call) {
        shell_reads(&command)
    } else {
        structured_read(call).into_iter().collect()
    }
}

/// A later read is evidence of navigation, not proof the answer helped.
/// Stop attributing actions when the next search of the map begins.
fn navigation(call: &Call, later: &[Call]) -> String {
    let wrapped = serde_json::from_str::<serde_json::Value>(&call.result).ok();
    let answer = wrapped
        .as_ref()
        .and_then(|v| {
            ["/content/0/text", "/result/content/0/text", "/0/text"]
                .iter()
                .find_map(|path| v.pointer(path)?.as_str())
        })
        .unwrap_or(&call.result);
    let query = short_text(&field(call, "target").unwrap_or_default(), 160);
    let rows: Vec<_> = answer
        .lines()
        .skip_while(|line| *line != "Best matches:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .take(36)
        .enumerate()
        .filter_map(|(i, row)| Some((i + 1, Location::result(row)?)))
        .collect();
    let ranked = rows
        .iter()
        .map(|(i, loc)| format!("#{i} {}{}", short_text(&loc.path, 140), loc.range()))
        .collect::<Vec<_>>()
        .join(", ");
    let mut count = 0;
    let mut opened = None;
    let mut overlap = None;
    let mut actions = Vec::new();
    let mut edit = false;
    for next in later {
        if map_operation(next).as_deref() == Some("find") {
            break;
        }
        if matches!(
            next.name.as_str(),
            "Edit" | "Write" | "edit" | "write" | "apply_patch"
        ) {
            edit = true;
            break;
        }
        if searches(next) {
            count += 1;
            actions.push("search".to_owned());
        } else if let Some(operation) = map_operation(next) {
            actions.push(short_text(&operation, 24));
        }
        for read in read_locations(next) {
            let mut first = None;
            let mut hit = None;
            for (rank, location) in &rows {
                if !read.matches(location) {
                    continue;
                }
                first.get_or_insert(*rank);
                if let (Some((a, b)), Some((x, y))) = (read.lines, location.lines)
                    && a <= y
                    && b >= x
                {
                    hit = Some(*rank);
                    break;
                }
            }
            opened = opened.or(first);
            overlap = overlap.or(hit);
            let action = match (hit, first) {
                (Some(i), _) => format!("read #{i}{} overlap", read.range()),
                (_, Some(i)) => format!("read #{i}{} file only", read.range()),
                _ => "read other file".to_owned(),
            };
            actions.push(action);
        }
    }
    let rank = |n: Option<usize>| n.map_or_else(|| "unobserved".to_owned(), |i| i.to_string());
    if actions.len() > 12 {
        let more = actions.len() - 12;
        actions.truncate(12);
        actions.push(format!("+{more} more"));
    }
    let end = if edit {
        "first edit call"
    } else {
        "next find or turn end (no edit observed)"
    };
    format!(
        "find {query:?} returned {} characters, results [{ranked}], actions [{}], first overlapping read rank {}, first matching file read rank {}, {count} text searches before {end}",
        answer.chars().count(),
        actions.join(", "),
        rank(overlap),
        rank(opened)
    )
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
    fn navigation_records_rank_without_source_or_absolute_read_paths() {
        let find = call(
            "map",
            r#"{"operation":"find"}"#,
            "Best matches:\n  fn other  src/other.rs:1\n  src/main.rs:4  content\n",
        );
        let later = [
            call("Grep", "{}", ""),
            call(
                "Read",
                r#"{"file_path":"C:\\tmp\\src\\main.rs"}"#,
                "content",
            ),
            call("Edit", "{}", ""),
            call("Grep", "{}", ""),
        ];
        let measured = navigation(&find, &later);
        assert!(
            measured.contains("rank 2, 1 text searches before first edit call"),
            "{measured}"
        );
        assert!(measured.contains("#2 src/main.rs:4"));
        assert!(!measured.contains("tmp") && !measured.contains("content"));
        assert!(measured.contains("overlapping read rank unobserved"));
        assert!(navigation(&find, &[]).contains("no edit observed"));
    }

    #[test]
    fn navigation_distinguishes_file_reads_from_overlapping_ranges() {
        let find = call(
            "map",
            r#"{"operation":"find","target":"render frame"}"#,
            "Best matches:\n  fn render  src/view.rs:189-230\n  src/view.rs:148  source\n",
        );
        let later = [
            call("Read", r#"{"file_path":"src/view.rs","limit":120}"#, "ok"),
            call(
                "Bash",
                r#"{"command":"sed -n '140,160p' src/view.rs; sed -n 191,201p src/view.rs"}"#,
                "ok",
            ),
            call("Edit", "{}", ""),
        ];
        let text = navigation(&find, &later);
        assert!(
            text.contains("render frame") && text.contains("first matching file read rank 1"),
            "{text}"
        );
        assert!(text.contains("first overlapping read rank 2"), "{text}");
        assert!(
            text.contains(
                "read #1:1-120 file only, read #2:140-160 overlap, read #1:191-201 overlap"
            ),
            "{text}"
        );
        let failed = call(
            "run",
            r#"{"command":"head -200 src/view.rs"}"#,
            "Exit code 2",
        );
        assert!(read_locations(&failed).is_empty());
        let local = call(
            "read",
            r#"{"path":"src/view.rs","offset":600}"#,
            r#"{"lines":"182: a\n183: b"}"#,
        );
        assert_eq!(read_locations(&local)[0].lines, Some((182, 183)));
    }

    #[test]
    fn shell_ranges_are_one_based_and_unknown_ranges_remain_unknown() {
        for (command, lines) in [
            (
                r#"powershell.exe -Command "(Get-Content -LiteralPath 'src/view.rs')[139..159]""#,
                Some((140, 160)),
            ),
            (
                "Get-Content src/view.rs | Select-Object -Skip 139 -First 21",
                Some((140, 160)),
            ),
            ("head -n 80 src/view.rs", Some((1, 80))),
            ("cat src/view.rs", None),
            ("tail -10 src/view.rs", None),
        ] {
            let reads = shell_reads(command);
            assert_eq!(reads.len(), 1, "{command}");
            assert_eq!(reads[0].path, "src/view.rs", "{command}");
            assert_eq!(reads[0].lines, lines, "{command}");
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
            text.starts_with(
                "8 tool calls, 3 of them to the map (find 1, message 2), 1 text searches, \
                 1 file reads, 52000 tokens"
            ),
            "{text}"
        );
        assert!(
            text.contains("- repeated 2 times: mcp__siecode__map"),
            "{text}"
        );
        assert!(text.contains("- failed 3 calls; first: run"), "{text}");
        assert!(text.contains("3 reads in a row"), "{text}");
        assert!(text.contains("again after find for: vendor"), "{text}");
        // A turn without waste still keeps the query, even if it had no ranked locations.
        let calm = [
            call("mcp__siecode__map", find, "..."),
            call("Read", "{}", "fn a() {}"),
        ];
        let measured = measure(&calm, None).unwrap();
        assert!(measured.starts_with(
            "2 tool calls, 1 of them to the map (find 1), 0 text searches, 1 file reads."
        ));
        assert!(measured.contains("vendor folder rule") && measured.contains("results []"));
        assert_eq!(measure(&[], None), None);
        let result = |text: &str| failed(&call("run", "{}", text));
        assert!(!result(r#"{"exit_code":0,"stdout":"ok"}"#));
        assert!(result(r#"{"status":"failed","exitCode":null}"#));
    }

    #[test]
    fn measured_turns_identify_the_build_and_session() {
        let dir = tempfile::tempdir().unwrap();
        record(
            dir.path(),
            "agent",
            "test-session",
            &[call("Read", "{}", "")],
            None,
        )
        .unwrap();
        let log = std::fs::read_to_string(dir.path().join(crate::memory::FEEDBACK)).unwrap();
        assert!(log.contains(&format!(
            "SIECode {}, session test-session",
            env!("CARGO_PKG_VERSION")
        )));
    }

    #[test]
    fn previews_preserve_unicode_and_collapse_whitespace() {
        assert_eq!(short_text("  å \n β  ", 3), "å β");
        assert_eq!(short_text("å βγ", 3), "å β…");
    }

    #[test]
    fn commands_are_told_apart_by_what_they_do() {
        let bash = |command: &str, result: &str| {
            let arguments = serde_json::json!({"command":command}).to_string();
            call("Bash", &arguments, result)
        };
        // A search that found nothing is an answer; a failed build or a wrong path is not.
        for (command, result, expected) in [
            ("grep -rn \"a\\|b\" src 2>&1", "Exit code 1", false),
            ("cd src && rg nothing", "Exit code 1", false),
            ("grep x missing.rs", "Exit code 2\nNo such file", true),
            ("grep x a.rs; cargo test", "Exit code 1\nfailed", true),
            ("cargo test", "Exit code 1\nfailed", true),
        ] {
            assert_eq!(failed(&bash(command, result)), expected, "{command}");
        }
        let codex = r#"{"command":"\"powershell.exe\" -Command 'rg nothing src'","exitCode":1}"#;
        assert!(!failed(&call(
            "run",
            codex,
            r#"{"exitCode":1,"status":"failed"}"#
        )));
        assert!(searches(&call("run", codex, "")));
        for (command, search, read) in [
            ("rg -n name src", true, false),
            ("git grep name src", true, false),
            ("Select-String name src/lib.rs", true, false),
            ("sed -i s/a/b/ a.rs", false, false),
            ("tail -10 src/lib.rs", false, true),
            ("cargo test 2>&1 | grep FAILED", false, false),
            ("cd src && sed -n 1,20p a.rs", false, true),
            ("cat > a.rs <<'EOF'", false, false),
            ("Get-Content a.rs", false, true),
            ("cat a.rs; grep x b.rs", true, false),
        ] {
            let call = bash(command, "");
            assert_eq!(
                (searches(&call), reads_file(&call)),
                (search, read),
                "{command}"
            );
        }
        assert!(!searches(&call("WebSearch", r#"{"query":"x"}"#, "")));
        assert!(!searches(&call("ToolSearch", r#"{"query":"x"}"#, "")));
        assert!(!reads_file(&call("Read", r#"{"file_path":"a.PNG"}"#, "")));
    }
}
