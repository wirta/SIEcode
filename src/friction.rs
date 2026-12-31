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
        r#"(?i)(?:^|[;&\n'"(])\s*(?:(?:get-content|gc|cat)\s+[^|;&\n]+\|\s*)?(?:{programs}|git grep)\s"#
    ))
    .expect("search pattern")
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
    // Keep the first occurrence order and compare only the recorded text.
    let mut groups = BTreeMap::new();
    let mut seen: Vec<Vec<&Call>> = Vec::new();
    for call in calls {
        let index = groups
            .entry((&call.name, &call.arguments))
            .or_insert_with(|| {
                seen.push(Vec::new());
                seen.len() - 1
            });
        seen[*index].push(call);
    }
    for group in seen.iter().filter(|group| group.len() > 1).take(3) {
        let first = group[0];
        let comparison = if image_read(first) {
            "image contents unverified"
        } else if group.iter().any(|call| call.result.trim().is_empty()) {
            "result unavailable"
        } else if group.iter().all(|call| call.result == first.result) {
            "same recorded text"
        } else {
            "changed recorded text"
        };
        lines.push(format!(
            "repeated {} times: {} {} ({comparison})",
            group.len(),
            first.name,
            short_text(&first.arguments, 100)
        ));
    }
    let failed: Vec<&Call> = calls.iter().filter(|call| failed(call)).collect();
    if let Some(first) = failed.first() {
        lines.push(format!(
            "failed {} calls; first: {} {}: {}",
            failed.len(),
            first.name,
            short_text(&first.arguments, 80),
            failure_summary(&first.result)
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

/// How a command failed, by what it printed. One that `failed` always gives something. The end
/// of another may hide that a program before it did, so only what a compiler, a test run or a
/// traceback says of a failure counts there.
pub(crate) fn diagnosed(output: &str, failed: bool) -> Option<String> {
    static CERTAIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?m)^\s*(?:error(?:\[\w+\])?: .+|.*\berror (?:CS|TS|MSB)\d+: .+|",
            r"test result: FAILED.*|Build FAILED.*|FAILED \(.*|npm ERR! .+|",
            r"Traceback \(most recent call last\).*)$"
        ))
        .expect("certain failure pattern")
    });
    if failed {
        // Claude Code puts the exit code before what the command printed.
        let printed = output
            .strip_prefix("Exit code ")
            .and_then(|rest| rest.split_once('\n'))
            .map_or(output, |(_, printed)| printed);
        return Some(failure_summary(printed));
    }
    let found = CERTAIN.find(output)?;
    Some(short_text(found.as_str().trim(), 160))
}

/// Prefer the diagnostic to a command envelope or the build progress preceding it.
fn failure_summary(result: &str) -> String {
    let json = serde_json::from_str::<serde_json::Value>(result).ok();
    if let Some(message) = json.as_ref().and_then(|v| {
        v["error"]["message"]
            .as_str()
            .or_else(|| v["error"].as_str())
    }) && !message.trim().is_empty()
    {
        return short_text(message, 160);
    }
    let fields = ["/stderr", "/aggregatedOutput", "/output", "/stdout"];
    let mut fallback = None;
    let outputs = fields
        .iter()
        .filter_map(|path| json.as_ref()?.pointer(path)?.as_str())
        .chain(json.is_none().then_some(result));
    for output in outputs {
        let mut previous = None;
        for line in output.lines().map(str::trim).filter(|s| !s.is_empty()) {
            if line.starts_with("At line:")
                && let Some(message) = previous
            {
                return short_text(message, 160);
            }
            previous = Some(line);
            fallback.get_or_insert(line);
            let lower = line.to_ascii_lowercase();
            if [
                "error:",
                "error[",
                "error cs",
                "fatal:",
                "cannot be loaded",
                "exception",
                "refusing to",
                "denied",
                "not found",
            ]
            .iter()
            .any(|marker| lower.contains(marker))
                || lower.contains("failed")
                    && !lower.contains(" 0 failed")
                    && !lower.starts_with("0 failed")
            {
                return short_text(line, 160);
            }
        }
    }
    if let Some(value) = &json
        && let Some(code) = value["exitCode"]
            .as_i64()
            .or_else(|| value["exit_code"].as_i64())
    {
        return format!("exit code {code}");
    }
    short_text(fallback.unwrap_or("no diagnostic recorded"), 160)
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

/// Whether a call asks the map. SIECode's other tool, the terminals, is told apart by its name.
fn is_map(call: &Call) -> bool {
    let siecode = call.name.contains("siecode") && !call.name.ends_with("terminal");
    call.name == "map" || call.name.ends_with("__map") || siecode
}

fn reads_history(call: &Call) -> bool {
    call.name == "history_get" || map_operation(call).as_deref() == Some("message")
}

/// Shared terms are a signal for inspection. A later search may be intentional.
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

/// Mixed commands can contribute to both totals, once per category.
fn reads_file(call: &Call) -> bool {
    if let Some(command) = command(call) {
        return shell_reads(&command).is_some();
    }
    call.name.eq_ignore_ascii_case("read") && !image_read(call)
}

fn image_read(call: &Call) -> bool {
    if !call.name.eq_ignore_ascii_case("read") {
        return false;
    }
    let path = ["file_path", "path"]
        .iter()
        .find_map(|key| field(call, key))
        .unwrap_or_default()
        .to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp"]
        .iter()
        .any(|extension| path.ends_with(extension))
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

fn consecutive_lines(mut numbers: impl Iterator<Item = usize>) -> Option<(usize, usize)> {
    let first = numbers.next()?;
    let mut last = first;
    for number in numbers {
        if last.checked_add(1) != Some(number) {
            break;
        }
        last = number;
    }
    Some((first, last))
}

fn structured_read(call: &Call) -> Option<Location> {
    let path = field(call, "file_path").or_else(|| field(call, "path"))?;
    let input: serde_json::Value = serde_json::from_str(&call.arguments).ok()?;
    let args = input.get("arguments").unwrap_or(&input);
    let output = serde_json::from_str::<serde_json::Value>(&call.result).ok();
    // The local reader counts characters for offset. Claude counts lines.
    let lines = if let Some(numbered) = output.as_ref().and_then(|v| v["lines"].as_str()) {
        consecutive_lines(
            numbered
                .lines()
                .map_while(|s| s.split_once(": ")?.0.parse().ok()),
        )
    } else if args["file_path"].is_string() && !call.result.trim().is_empty() {
        // Prefer delivered lines to the requested offset and limit.
        let numbers = call.result.lines().map_while(|line| {
            line.trim_start()
                .split_once(['\t', '→'])?
                .0
                .trim()
                .parse()
                .ok()
        });
        consecutive_lines(numbers).or_else(|| {
            let start = usize::try_from(args["offset"].as_u64().unwrap_or(1))
                .ok()?
                .max(1);
            args["limit"].as_u64().and_then(|count| {
                Some((
                    start,
                    start.checked_add(usize::try_from(count).ok()?.checked_sub(1)?)?,
                ))
            })
        })
    } else {
        None
    };
    Some(Location::new(&path, lines))
}

/// What a command that only starts a shell has it run, or the command. Codex on Windows starts
/// PowerShell or `cmd`, and one may start the other.
pub(crate) fn script(command: &str) -> &str {
    static WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?ix)^ (?:&\s*)? (?: "[^"]*[\\/] | '[^']*[\\/] | [^\s"';&|]*[\\/] | ["'] )?
            (?: (?:powershell|pwsh)(?:\.exe)?["']? \s+ [^;&|]*? -command
              | cmd(?:\.exe)?["']? \s+ (?:/\S+\s+)*? /{1,2}c
              | (?:ba|z)?sh(?:\.exe)?["']? \s+ -l?c ) \s+"#,
        )
        .expect("shell wrapper pattern")
    });
    let mut command = command.trim();
    while let Some(prefix) = WRAPPER.find(command) {
        command = unquote(command[prefix.end()..].trim());
    }
    command
}

/// Split literal statements, keeping quoted paths and search patterns intact.
fn statements(command: &str) -> impl Iterator<Item = &str> {
    let mut quote = None;
    script(command)
        .split(move |c| {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if matches!(c, '\'' | '"') {
                quote = Some(c);
            } else {
                return matches!(c, ';' | '\n' | '&');
            }
            false
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn unquote(text: &str) -> &str {
    for q in ['\'', '"'] {
        if let Some(inner) = text.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return inner;
        }
    }
    text
}

type LineRange = (usize, usize);

fn index_range(text: &str) -> Option<LineRange> {
    static SELECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\|\s*select(?:-object)?\s+-index\s+\(([^)]+)\)$").unwrap()
    });
    let text = text.trim();
    let indices = text
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .or_else(|| Some(SELECT.captures(text)?.get(1)?.as_str()))?;
    let (a, b) = indices.split_once("..").unwrap_or((indices, indices));
    let start = a.trim().parse::<usize>().ok()?.checked_add(1)?;
    let end = b.trim().parse::<usize>().ok()?.checked_add(1)?;
    (start <= end).then_some((start, end))
}

/// Recognize a read statement even if the paths must be resolved at runtime.
fn read_statement(statement: &str, binding: bool) -> Option<(Vec<&str>, Option<LineRange>)> {
    static READER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i)^\(?\s*({})\s+(.+)$",
            READ_PROGRAMS.join("|")
        ))
        .unwrap()
    });
    static OPTIONS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)^(?:-n\s+['"]?(\d+)(?:,(\d+))?p['"]?|-(?:n\s*)?(\d+)|-(?:literalpath|path))\s+"#,
        )
        .unwrap()
    });
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^("[^"]+"|'[^']+'|[^'"<>\s,;|&)]+)\s*(,?)\s*"#).unwrap());
    static RAW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^-raw\s+(?:-encoding\s+\w+\s+)?").unwrap());
    static PAGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:\|\s*(?:select-object|select)\s+(?:-skip\s+(\d+)\s+)?-first|-(?:totalcount|first|head))\s+(\d+)\s*$"
    ).unwrap()
    });
    let reader = READER.captures(statement)?;
    let tool = reader[1].to_ascii_lowercase();
    let mut args = reader.get(2).unwrap().as_str();
    let raw = RAW.find(args);
    if let Some(prefix) = raw {
        args = &args[prefix.end()..];
    }
    let options = OPTIONS.captures(args);
    if let Some(opts) = &options {
        args = &args[opts.get(0).unwrap().end()..];
    }
    let number = |i| options.as_ref()?.get(i)?.as_str().parse::<usize>().ok();
    let mut paths = Vec::new();
    while let Some(file) = PATH.captures(args) {
        let path = unquote(file.get(1).unwrap().as_str());
        if path.starts_with('-') {
            return None;
        }
        paths.push(path);
        args = &args[file.get(0).unwrap().end()..];
        if file[2].is_empty() {
            break;
        }
    }

    if paths.is_empty()
        || binding
            && (paths.len() != 1
                || raw.is_some()
                || !args.is_empty()
                || number(3).is_some()
                || !matches!(tool.as_str(), "get-content" | "gc" | "cat"))
    {
        return None;
    }
    let lines = if raw.is_some() || args.to_ascii_lowercase().starts_with("-raw") {
        None
    } else if tool == "sed" {
        let start = number(1)?;
        Some((start, number(2).unwrap_or(start)))
    } else if tool == "head" {
        Some((1, number(3).unwrap_or(10)))
    } else if let Some(index) = args.strip_prefix(')') {
        index_range(index)
    } else if let Some(page) = PAGE.captures(args) {
        let skip = page
            .get(1)
            .map_or("0", |n| n.as_str())
            .parse::<usize>()
            .ok();
        skip.and_then(|n| Some((n.checked_add(1)?, n.checked_add(page[2].parse().ok()?)?)))
    } else if let Some(range) = index_range(args) {
        Some(range)
    } else if args.starts_with('|') {
        return None;
    } else {
        None
    };

    // A selection on combined output cannot establish per-file ranges.
    let lines = lines.filter(|_| paths.len() == 1);
    Some((paths, lines))
}

/// None means no read. An empty list means the command reads dynamic paths only.
/// Never execute a command or expand variables from a transcript.
fn shell_reads(command: &str) -> Option<Vec<Location>> {
    static VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\$(\w+)\s*(.*)$").unwrap());
    let mut reads = None;
    let literal = |path: &str| !path.contains(['$', '*', '?']);
    let mut bindings: BTreeMap<String, &str> = BTreeMap::new();
    for mut statement in statements(command) {
        let mut assign = None;
        if let Some(var) = VARIABLE.captures(statement) {
            let name = var[1].to_ascii_lowercase();
            let rest = var.get(2).unwrap().as_str();
            if let Some(lines) = index_range(rest) {
                if let Some(path) = bindings.get(&name) {
                    let locations = reads.get_or_insert_with(Vec::new);
                    if literal(path) {
                        locations.push(Location::new(path, Some(lines)));
                    }
                }
                continue;
            }
            bindings.remove(&name);
            let Some(rhs) = rest.strip_prefix('=') else {
                continue;
            };
            assign = Some(name);
            statement = rhs.trim();
        }
        let Some((paths, lines)) = read_statement(statement, assign.is_some()) else {
            continue;
        };
        if let Some(name) = assign {
            // Storing a file in a variable alone displays no lines.
            bindings.insert(name, paths[0]);
        } else {
            reads.get_or_insert_with(Vec::new).extend(
                paths
                    .into_iter()
                    .filter(|path| literal(path))
                    .map(|path| Location::new(path, lines)),
            );
        }
    }
    reads
}

fn requested_reads(call: &Call) -> Vec<Location> {
    if let Some(command) = command(call) {
        shell_reads(&command).unwrap_or_default()
    } else if reads_file(call) {
        structured_read(call).into_iter().collect()
    } else {
        Vec::new()
    }
}

fn ranked_locations(call: &Call) -> (usize, Vec<(usize, Location)>) {
    let wrapped = serde_json::from_str::<serde_json::Value>(&call.result).ok();
    let answer = wrapped
        .as_ref()
        .and_then(|v| {
            ["/content/0/text", "/result/content/0/text", "/0/text"]
                .iter()
                .find_map(|path| v.pointer(path)?.as_str())
        })
        .unwrap_or(&call.result);
    let rows = answer
        .lines()
        .skip_while(|line| *line != "Best matches:")
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .take(36)
        .enumerate()
        .filter_map(|(i, row)| Some((i + 1, Location::result(row)?)))
        .collect();
    (answer.chars().count(), rows)
}

fn edit_call(call: &Call) -> bool {
    matches!(
        call.name.as_str(),
        "Edit" | "Write" | "edit" | "write" | "apply_patch"
    )
}

fn read_ranks(read: &Location, rows: &[(usize, Location)]) -> (Option<usize>, Option<usize>) {
    let mut first = None;
    for (rank, location) in rows {
        if read.matches(location) {
            first.get_or_insert(*rank);
            if let (Some((a, b)), Some((x, y))) = (read.lines, location.lines)
                && a <= y
                && b >= x
            {
                return (first, Some(*rank));
            }
        }
    }
    (first, None)
}

/// Keep delayed evidence separate. A file in both answers is ambiguous.
/// Look across one more find, for at most twelve calls in the same turn.
fn delayed_overlap(rows: &[(usize, Location)], next: &Call, later: &[Call]) -> Option<usize> {
    let (_, newer) = ranked_locations(next);
    for call in later.iter().take(12) {
        if edit_call(call) || map_operation(call).as_deref() == Some("find") {
            break;
        }
        if failed(call) {
            continue;
        }
        for read in requested_reads(call) {
            if !newer.iter().any(|(_, loc)| read.matches(loc))
                && let (_, Some(rank)) = read_ranks(&read, rows)
            {
                return Some(rank);
            }
        }
    }
    None
}

/// A later read is evidence of navigation, not proof the answer helped.
fn navigation(call: &Call, later: &[Call]) -> String {
    let query = short_text(&field(call, "target").unwrap_or_default(), 160);
    let (length, rows) = ranked_locations(call);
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
    let mut delayed = String::new();
    for (index, next) in later.iter().enumerate() {
        if map_operation(next).as_deref() == Some("find") {
            if overlap.is_none()
                && !rows.is_empty()
                && let Some(rank) = delayed_overlap(&rows, next, &later[index + 1..])
            {
                delayed = format!(", delayed overlap rank {rank} after next find");
            }
            break;
        }
        if edit_call(next) {
            edit = true;
            break;
        }
        if searches(next) {
            count += 1;
            actions.push("search".to_owned());
        } else if let Some(operation) = map_operation(next) {
            actions.push(short_text(&operation, 24));
        }
        let reads = requested_reads(next);
        if !reads.is_empty() && failed(next) {
            // A later statement may have failed after printing earlier ranges.
            // Record the attempted selection without crediting a successful read.
            for read in reads {
                if let (_, Some(i)) = read_ranks(&read, &rows) {
                    actions.push(format!("attempted #{i}{} (call failed)", read.range()));
                }
            }
            continue;
        }
        for read in reads {
            let (first, hit) = read_ranks(&read, &rows);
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
        "find {query:?} returned {length} characters, results [{ranked}], actions [{}], first overlapping read rank {}, first matching file read rank {}, {count} text searches before {end}{delayed}",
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
        let report = navigation(&find, &[failed]);
        assert!(report.contains("first matching file read rank unobserved"));
        assert!(report.contains("first overlapping read rank unobserved"));
        let local = call(
            "read",
            r#"{"path":"src/view.rs","offset":600}"#,
            r#"{"lines":"182: a\n183: b"}"#,
        );
        assert_eq!(requested_reads(&local)[0].lines, Some((182, 183)));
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
            let reads = shell_reads(command).unwrap();
            assert_eq!(reads.len(), 1, "{command}");
            assert_eq!(reads[0].path, "src/view.rs", "{command}");
            assert_eq!(reads[0].lines, lines, "{command}");
        }
    }

    #[test]
    fn shell_bindings_are_local_literal_and_one_based() {
        let reads = shell_reads(
            r#"powershell.exe -Command "$m = Get-Content -LiteralPath 'a file.rs'; $M[0..4]; $m[15]; $m=gc b.rs; $m[2..6]; Select-String 'x; cat fake.rs' c.rs""#,
        );
        let reads = reads.unwrap();
        let observed: Vec<_> = reads.iter().map(|r| (r.path.as_str(), r.lines)).collect();
        assert_eq!(
            observed,
            [
                ("a file.rs", Some((1, 5))),
                ("a file.rs", Some((16, 16))),
                ("b.rs", Some((3, 7))),
            ]
        );
        for command in [
            "$m[1..3]",
            "$m=gc a.rs",
            "$m=gc a.rs; $m=other; $m[1..3]",
            "$m=gc a.rs -Raw; $m[1..3]",
            "$m=gc -Raw a.rs; $m[1..3]",
            "$m=gc a.rs,b.rs; $m[1..3]",
            "$m=gc a.rs | Select-Object -Skip 10; $m[1..3]",
            "$m=gc a.rs; $m[2..1]",
            "$m=gc a.rs; $m[18446744073709551615]",
            "echo 'ignore; Get-Content a.rs'",
        ] {
            assert!(shell_reads(command).is_none(), "{command}");
        }
    }

    #[test]
    fn mixed_commands_count_once_in_each_category_and_keep_each_file() {
        let run = call(
            "run",
            r#"{"command":"git grep build; Get-Content -Path 'a,b.md', b.md,c.md; gc d.rs | Select-Object -Index (6..9)"}"#,
            "ok",
        );
        let locations = requested_reads(&run);
        let observed: Vec<_> = locations
            .iter()
            .map(|r| (r.path.as_str(), r.lines))
            .collect();
        assert_eq!(
            observed,
            [
                ("a,b.md", None),
                ("b.md", None),
                ("c.md", None),
                ("d.rs", Some((7, 10)))
            ]
        );
        assert!(
            measure(&[run], None)
                .unwrap()
                .contains("1 text searches, 1 file reads")
        );
        assert!(
            shell_reads("Get-Content a,b | Select-Object -First 2")
                .unwrap()
                .iter()
                .all(|r| r.lines.is_none())
        );
    }

    #[test]
    fn dynamic_reads_count_without_attributing_a_file() {
        for command in [
            r#"Get-Content "$archive.sha256""#,
            "$m=gc $path; $m[0..3]",
            "head -20 */a.rs",
        ] {
            let run = call(
                "run",
                &serde_json::json!({"command":command}).to_string(),
                "ok",
            );
            assert!(reads_file(&run));
            assert!(requested_reads(&run).is_empty());
        }
    }

    #[test]
    fn failed_command_reports_only_an_attempt_even_with_output() {
        let find = call("map", r#"{"operation":"find"}"#, "Best matches:\n  a:7");
        let failed = call(
            "run",
            r#"{"command":"$a=gc a; $a[1..9]; Get-Process missing"}"#,
            r#"{"exitCode":1,"aggregatedOutput":"some output"}"#,
        );
        let report = navigation(&find, &[failed]);
        assert!(report.contains("attempted #1:2-10 (call failed)"));
        assert!(report.contains("first overlapping read rank unobserved"));
        assert!(report.contains("first matching file read rank unobserved"));
    }

    #[test]
    fn numbered_results_take_priority_over_requested_limits() {
        for (result, lines) in [
            ("1\tfirst\n2\tsecond", Some((1, 2))),
            ("  9→foo\n  10→bar", Some((9, 10))),
            ("20\tfirst\n22\tgap", Some((20, 20))),
            ("7\tfirst\n... truncated", Some((7, 7))),
            ("", None),
        ] {
            let read = call(
                "Read",
                r#"{"file_path":"a.rs","offset":50,"limit":100}"#,
                result,
            );
            assert_eq!(structured_read(&read).unwrap().lines, lines);
        }
    }

    #[test]
    fn delayed_overlaps_are_bounded_and_exclude_shared_files() {
        let find = |path| {
            call(
                "map",
                r#"{"operation":"find"}"#,
                &format!("Best matches:\n  {path}:2"),
            )
        };
        let read = || call("Read", r#"{"file_path":"a.rs"}"#, "1\tfoo\n2\tbar");
        let first = find("a.rs");
        let report = navigation(&first, &[find("b.rs"), call("Grep", "{}", ""), read()]);
        assert!(
            report.contains("delayed overlap rank 1 after next find"),
            "{report}"
        );
        assert!(report.contains("first overlapping read rank unobserved"));
        assert!(report.contains("0 text searches"));
        let mut late = vec![find("b.rs")];
        late.extend((0..12).map(|_| call("Grep", "{}", "")));
        late.push(read());
        for later in [
            vec![find("a.rs"), read()],
            vec![find("b.rs"), find("c.rs"), read()],
            vec![find("b.rs"), call("Edit", "{}", ""), read()],
            vec![call("apply_patch", "{}", ""), find("b.rs"), read()],
            late,
        ] {
            assert!(!navigation(&first, &later).contains("delayed overlap"));
        }
    }

    #[test]
    fn repeated_inputs_only_compare_available_text() {
        for (path, result, label) in [
            ("a.rs", "first", "same recorded text"),
            ("a.rs", "second", "changed recorded text"),
            ("a.rs", "", "result unavailable"),
            ("a.png", "first", "image contents unverified"),
        ] {
            let args = serde_json::json!({"file_path":path}).to_string();
            let text = measure(
                &[call("Read", &args, "first"), call("Read", &args, result)],
                None,
            )
            .unwrap();
            assert!(text.contains(label), "{text}");
            assert!(!text.contains("first") && !text.contains("second"));
        }
    }

    #[test]
    fn failures_show_a_diagnostic_instead_of_build_progress() {
        for (result, expected) in [
            (
                r#"{"exitCode":1,"stderr":"warning","aggregatedOutput":"running...\nerror[E0308]: mismatched types\nstopped"}"#,
                "error[E0308]: mismatched types",
            ),
            (r#"{"error":{"message":"no such tool"}}"#, "no such tool"),
            (
                "Exit code 82\nOK\nUnhandled exception: broken\n at line 12",
                "Unhandled exception: broken",
            ),
            (
                "Exit code 1\nFinished\nRefusing to package this build.\n stack",
                "Refusing to package this build.",
            ),
            (r#"{"exit_code":7,"command":"hidden"}"#, "exit code 7"),
            (
                "Exit code 1\ntest result: ok. 9 passed; 0 failed\nScript cannot be loaded",
                "Script cannot be loaded",
            ),
            (
                r#"{"exitCode":1,"aggregatedOutput":"some unrelated code"}"#,
                "exit code 1",
            ),
            (
                "Exit code 82\nBuild succeeded.\nOK last check",
                "Exit code 82",
            ),
            (
                "Exit code 1\nNo window\nAt line:22 char:10\nRuntimeException",
                "No window",
            ),
        ] {
            let text = measure(&[call("run", "{}", result)], None).unwrap();
            assert!(text.ends_with(expected), "{text}");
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
        // Claude Code names both of SIECode's tools after it, and only one is the map.
        let start = r#"{"operation":"run","command":"npm start"}"#;
        let terminal = [call("mcp__siecode__terminal", start, "...")];
        let measured = measure(&terminal, None).unwrap();
        assert!(
            measured.starts_with("1 tool calls, 0 of them to the map, 0 text"),
            "{measured}"
        );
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
            ("cat a.rs; grep x b.rs", true, true),
            ("Get-Content a.rs | Select-String name", true, false),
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
