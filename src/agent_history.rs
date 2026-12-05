// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Earlier conversations of every agent in a project, searchable and readable exactly.
//!
//! Claude Code keeps each session of a project as JSON lines under its own folder. SIECode reads
//! those files without changing them, and its own agent's archive, into one full-text index in
//! the project memory. The index is rebuildable: the files remain the record. Each question
//! first reads what the files gained since the last one, so the answer includes the session that
//! is asking, from before it was compacted.
use crate::{journal, memory, project_search};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The longest text kept of one message; a whole file read by a tool rarely needs more.
const MAX_ENTRY: usize = 64 * 1024;
/// The most of one message shown at a time.
const PAGE: usize = 6000;
const SESSIONS: usize = 5;

/// Messages that match any of the words, most relevant first; with no words, the latest
/// sessions and where each one stopped.
pub fn search(project: &Path, words: &str) -> Result<String, String> {
    let db = open(project)?;
    if words.trim().is_empty() {
        return sessions(&db);
    }
    let query = project_search::match_any(words)?;
    let mut statement = db
        .prepare(
            "SELECT e.id, e.time, e.agent, e.session, e.role,
                    snippet(history_text, 0, '[', ']', '…', 40)
             FROM history_text JOIN history_entries e ON e.id = history_text.rowid
             WHERE history_text MATCH ?1 ORDER BY bm25(history_text) LIMIT 12",
        )
        .map_err(error)?;
    let rows = statement
        .query_map([query], |row| {
            Ok(format!(
                "  #{}  {}  {} {}  {}: {}",
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                short(&row.get::<_, String>(3)?),
                row.get::<_, String>(4)?,
                one_line(&row.get::<_, String>(5)?),
            ))
        })
        .map_err(error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)?;
    if rows.is_empty() {
        return Ok(format!(
            "No earlier message mentions {words}. That does not prove it was never discussed: \
             try other words, or history with no target for the latest sessions."
        ));
    }
    Ok(format!(
        "Earlier messages, most relevant first. Read one exactly by its number (map message \
         NUMBER, or history_get).\n{}\n",
        rows.join("\n")
    ))
}

/// One message exactly, a page at a time, with its neighbours in the same session.
pub fn message(project: &Path, target: &str) -> Result<String, String> {
    let mut parts = target.split_whitespace();
    let id: i64 = parts
        .next()
        .map(|id| id.trim_start_matches('#'))
        .and_then(|id| id.parse().ok())
        .ok_or("message needs the number history gave, such as message 120")?;
    let offset: usize = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let db = open(project)?;
    let Some((time, agent, session, role, text)) = db
        .query_row(
            "SELECT time, agent, session, role, text FROM history_entries WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()
        .map_err(error)?
    else {
        return Err(format!(
            "There is no message {id}. Ask history for numbers."
        ));
    };
    let mut answer = format!("#{id}  {time}  {agent} session {session}  {role}:\n");
    let (page, next) = journal::slice(&text, offset, PAGE);
    answer.push_str(&page);
    if let Some(next) = next {
        let _ = write!(answer, "\n[More: message {id} {next}]");
    }
    for (label, sql) in [
        (
            "Before",
            "SELECT id, role, text FROM history_entries WHERE session = ?1 AND id < ?2 \
             ORDER BY id DESC LIMIT 2",
        ),
        (
            "After",
            "SELECT id, role, text FROM history_entries WHERE session = ?1 AND id > ?2 \
             ORDER BY id LIMIT 2",
        ),
    ] {
        let near = neighbours(&db, sql, &session, id)?;
        if !near.is_empty() {
            let _ = write!(answer, "\n{label}: {}", near.join("; "));
        }
    }
    answer.push('\n');
    Ok(answer)
}

fn neighbours(db: &Connection, sql: &str, session: &str, id: i64) -> Result<Vec<String>, String> {
    let mut statement = db.prepare_cached(sql).map_err(error)?;
    statement
        .query_map(params![session, id], |row| {
            Ok(format!(
                "#{} {}: {}",
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                preview(&row.get::<_, String>(2)?, 80)
            ))
        })
        .map_err(error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)
}

/// The latest sessions: what each began with and where it stopped.
fn sessions(db: &Connection) -> Result<String, String> {
    let mut statement = db
        .prepare(
            "SELECT session, agent, min(time), max(time), count(*) FROM history_entries
             GROUP BY session ORDER BY max(time) DESC, max(id) DESC LIMIT ?1",
        )
        .map_err(error)?;
    let found = statement
        .query_map([SESSIONS as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })
        .map_err(error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)?;
    if found.is_empty() {
        return Ok("No earlier conversation is recorded for this project.\n".into());
    }
    let mut answer = String::from(
        "Latest sessions, newest first. Read any message exactly by its number (map message \
         NUMBER, or history_get); \
         search them with history WORDS.\n",
    );
    for (session, agent, start, end, count) in found {
        let _ = writeln!(
            answer,
            "\n{agent} session {} from {start} to {end}, {count} messages",
            short(&session)
        );
        let pick = |sql: &str| -> Result<Vec<String>, String> {
            let mut statement = db.prepare_cached(sql).map_err(error)?;
            statement
                .query_map([&session], |row| {
                    Ok(format!(
                        "  #{} {}: {}",
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        preview(&row.get::<_, String>(2)?, 300)
                    ))
                })
                .map_err(error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(error)
        };
        let first = pick(
            "SELECT id, 'began', text FROM history_entries WHERE session = ?1 AND role = 'user' \
             ORDER BY id LIMIT 1",
        )?;
        let last = pick(
            "SELECT * FROM (SELECT id, role, text FROM history_entries WHERE session = ?1 \
             AND role IN ('user', 'assistant', 'summary') ORDER BY id DESC LIMIT 3) ORDER BY id",
        )?;
        for line in first
            .iter()
            .chain(last.iter().filter(|line| !first.contains(line)))
        {
            let _ = writeln!(answer, "{line}");
        }
    }
    Ok(answer)
}

/// The project memory, with what the transcripts gained since the last question.
fn open(project: &Path) -> Result<Connection, String> {
    let mut db = memory::database(project)?;
    db.busy_timeout(std::time::Duration::from_secs(10))
        .map_err(error)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS history_sources(
            source TEXT PRIMARY KEY, read INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS history_entries(
            id INTEGER PRIMARY KEY, source TEXT NOT NULL, agent TEXT NOT NULL,
            session TEXT NOT NULL, time TEXT NOT NULL, role TEXT NOT NULL, text TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS history_session_idx ON history_entries(session, id);
        CREATE INDEX IF NOT EXISTS history_source_idx ON history_entries(source);
        CREATE VIRTUAL TABLE IF NOT EXISTS history_text
            USING fts5(text, content='history_entries', content_rowid='id');
        CREATE TRIGGER IF NOT EXISTS history_entries_ad AFTER DELETE ON history_entries BEGIN
            INSERT INTO history_text(history_text, rowid, text) VALUES('delete', old.id, old.text);
        END;",
    )
    .map_err(error)?;
    let tx = db.transaction().map_err(error)?;
    for folder in transcript_folders(project) {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                read_transcript(&tx, &path, Format::Claude)?;
            }
        }
    }
    for path in codex_sessions(&tx, project)? {
        read_transcript(&tx, &path, Format::Codex)?;
    }
    read_own_archive(&tx)?;
    tx.commit().map_err(error)?;
    Ok(db)
}

/// Where Claude Code keeps this project's sessions: its folder is the project path with every
/// character other than a letter, a digit or '-' replaced by '-'.
fn transcript_folders(project: &Path) -> Vec<PathBuf> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| PathBuf::from(home).join(".claude"))
        });
    let Some(config) = config else {
        return Vec::new();
    };
    let mut names = vec![folder_name(&project.to_string_lossy())];
    if let Ok(canonical) = project.canonicalize() {
        let canonical = canonical.to_string_lossy();
        names.push(folder_name(canonical.trim_start_matches(r"\\?\")));
    }
    names.dedup();
    names
        .into_iter()
        .map(|name| config.join("projects").join(name))
        .collect()
}

fn folder_name(path: &str) -> String {
    path.trim_end_matches(['\\', '/'])
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// The agents whose session files are read, as they write them.
#[derive(Clone, Copy)]
enum Format {
    Claude,
    Codex,
}

/// A session file of another project, marked so it is not opened again.
const ELSEWHERE: i64 = -1;

/// This project's Codex sessions. Codex keeps every project's sessions by date and names the
/// working folder on each file's first line, so each new file is opened once to see whose it is.
fn codex_sessions(tx: &Transaction, project: &Path) -> Result<Vec<PathBuf>, String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| PathBuf::from(home).join(".codex"))
        });
    let Some(home) = home else {
        return Ok(Vec::new());
    };
    let mut ours = vec![same_folder(&project.to_string_lossy())];
    if let Ok(canonical) = project.canonicalize() {
        ours.push(same_folder(&canonical.to_string_lossy()));
    }
    let mut files = Vec::new();
    let mut folders = vec![home.join("sessions")];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                files.push(path);
            }
        }
    }
    let mut found = Vec::new();
    for path in files {
        let source = path.to_string_lossy().to_string();
        let known: Option<i64> = tx
            .query_row(
                "SELECT read FROM history_sources WHERE source = ?1",
                [&source],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?;
        match known {
            Some(ELSEWHERE) => {}
            Some(_) => found.push(path),
            None => {
                let mut first = String::new();
                let Ok(file) = File::open(&path) else {
                    continue;
                };
                if BufReader::new(file).read_line(&mut first).is_err() || !first.ends_with('\n') {
                    // Not written yet; looked at again next time.
                    continue;
                }
                let meta: Value = serde_json::from_str(&first).unwrap_or_default();
                let folder = meta["payload"]["cwd"].as_str().map(same_folder);
                if folder.is_some_and(|folder| ours.contains(&folder)) {
                    found.push(path);
                } else {
                    tx.execute(
                        "INSERT INTO history_sources(source, read) VALUES (?1, ?2)",
                        params![source, ELSEWHERE],
                    )
                    .map_err(error)?;
                }
            }
        }
    }
    Ok(found)
}

/// A folder as written in different ways, compared as Windows compares them.
fn same_folder(path: &str) -> String {
    let path = path
        .trim_start_matches(r"\\?\")
        .trim_end_matches(['\\', '/']);
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_owned()
    }
}

/// Read the lines a transcript gained. A file that shrank was rewritten, so it is read again.
fn read_transcript(tx: &Transaction, path: &Path, format: Format) -> Result<(), String> {
    let source = path.to_string_lossy().to_string();
    let Ok(mut file) = File::open(path) else {
        return Ok(());
    };
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut read: u64 = tx
        .query_row(
            "SELECT read FROM history_sources WHERE source = ?1",
            [&source],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(error)?
        .unwrap_or(0) as u64;
    if read == size {
        return Ok(());
    }
    if size < read {
        tx.execute("DELETE FROM history_entries WHERE source = ?1", [&source])
            .map_err(error)?;
        read = 0;
    }
    file.seek(SeekFrom::Start(read))
        .map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let length = lines
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        // A line still being written is read next time, whole.
        if length == 0 || line.last() != Some(&b'\n') {
            break;
        }
        read += length as u64;
        // Most lines are bookkeeping; only messages are parsed.
        let wanted = match format {
            Format::Claude => {
                contains(&line, b"\"type\":\"user\"") || contains(&line, b"\"type\":\"assistant\"")
            }
            Format::Codex => contains(&line, b"\"type\":\"response_item\""),
        };
        if wanted && let Ok(event) = serde_json::from_slice::<Value>(&line) {
            // Times are UTC, as the transcript records them.
            let time = event["timestamp"].as_str().unwrap_or_default();
            let time = time.get(..16).unwrap_or(time).replace('T', " ");
            let (agent, session, messages) = match format {
                Format::Claude => (
                    "claude",
                    event["sessionId"].as_str().unwrap_or_default().to_owned(),
                    claude_messages(&event),
                ),
                // A Codex file is named rollout-TIME-ID.jsonl, and the ID is a UUID.
                Format::Codex => (
                    "codex",
                    path.file_stem()
                        .map(|stem| stem.to_string_lossy())
                        .map(|stem| stem[stem.len().saturating_sub(36)..].to_owned())
                        .unwrap_or_default(),
                    codex_messages(&event["payload"]),
                ),
            };
            for (role, text) in messages {
                insert(tx, &source, agent, &session, &time, role, &text)?;
            }
        }
    }
    tx.execute(
        "INSERT INTO history_sources(source, read) VALUES (?1, ?2)
         ON CONFLICT(source) DO UPDATE SET read = excluded.read",
        params![source, read as i64],
    )
    .map_err(error)?;
    Ok(())
}

/// The readable messages of one transcript line: what was said, the tool calls and their results.
fn claude_messages(event: &Value) -> Vec<(&'static str, String)> {
    let kind = event["type"].as_str().unwrap_or_default();
    if !matches!(kind, "user" | "assistant")
        || event["isSidechain"] == true
        || event["isMeta"] == true
    {
        return Vec::new();
    }
    let mut found = Vec::new();
    match &event["message"]["content"] {
        Value::String(text) if kind == "user" => {
            let role = if event["isCompactSummary"] == true {
                "summary"
            } else {
                "user"
            };
            found.push((role, text.clone()));
        }
        Value::Array(blocks) => {
            for block in blocks {
                match block["type"].as_str().unwrap_or_default() {
                    "text" => found.push((
                        if kind == "user" { "user" } else { "assistant" },
                        block["text"].as_str().unwrap_or_default().to_owned(),
                    )),
                    // Asking the history is not worth finding in it again.
                    "tool_use"
                        if matches!(
                            block["input"]["operation"].as_str(),
                            Some("history" | "message")
                        ) => {}
                    "tool_use" => found.push((
                        "call",
                        format!(
                            "{} {}",
                            block["name"].as_str().unwrap_or_default(),
                            block["input"]
                        ),
                    )),
                    "tool_result" => found.push(("result", result_text(&block["content"]))),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    found.retain(|(_, text)| !text.trim().is_empty());
    found
}

/// The readable messages of one Codex response item, as for Claude Code. Codex also records its
/// own instructions and the environment as user messages; they start with a tag or a heading.
fn codex_messages(item: &Value) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    match item["type"].as_str().unwrap_or_default() {
        "message" => {
            let role = match item["role"].as_str() {
                Some("user") => "user",
                Some("assistant") => "assistant",
                _ => return found,
            };
            for part in item["content"].as_array().into_iter().flatten() {
                let text = part["text"].as_str().unwrap_or_default();
                let context = text.trim_start().starts_with('<')
                    || text.starts_with("# AGENTS.md instructions");
                if !(role == "user" && context) {
                    found.push((role, text.to_owned()));
                }
            }
        }
        "function_call" | "custom_tool_call" | "local_shell_call" => {
            let input = match &item["input"] {
                Value::String(input) => input.clone(),
                Value::Null => item["arguments"]
                    .as_str()
                    .map_or_else(|| item["action"].to_string(), str::to_owned),
                other => other.to_string(),
            };
            // Asking the history is not worth finding in it again.
            let history = input.contains("siecode")
                && (input.contains("\"history\"") || input.contains("\"message\""));
            if !history {
                let name = item["name"].as_str().unwrap_or("shell");
                found.push(("call", format!("{name} {input}")));
            }
        }
        "function_call_output" | "custom_tool_call_output" => {
            let output = match &item["output"] {
                Value::Object(output) => result_text(output.get("content").unwrap_or(&Value::Null)),
                other => result_text(other),
            };
            found.push(("result", output));
        }
        _ => {}
    }
    found.retain(|(_, text)| !text.trim().is_empty());
    found
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The source name of SIECode's own archive. Before it, the archive was indexed as 'siecode' with
/// every tool call as a message of its own; those rows are dropped and indexed again.
const OWN: &str = "siecode-dialogue";

/// SIECode's own agent archives every turn in the same memory; index what it added. Only what the
/// user and the agent said is kept: tool calls and results are steps, and paging through them
/// one by one cost a fresh session more than the conversation itself.
fn read_own_archive(tx: &Transaction) -> Result<(), String> {
    let exists: bool = tx
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'agent_archive'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(error)?
        > 0;
    if !exists {
        return Ok(());
    }
    tx.execute_batch(
        "DELETE FROM history_entries WHERE source = 'siecode';
         DELETE FROM history_sources WHERE source = 'siecode';",
    )
    .map_err(error)?;
    let read: i64 = tx
        .query_row(
            "SELECT read FROM history_sources WHERE source = ?1",
            [OWN],
            |row| row.get(0),
        )
        .optional()
        .map_err(error)?
        .unwrap_or(0);
    let rows = {
        let mut statement = tx
            .prepare(
                "SELECT id, task, kind, messages FROM agent_archive
                 WHERE id > ?1 AND kind != 'compaction' ORDER BY id",
            )
            .map_err(error)?;
        statement
            .query_map([read], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(error)?
    };
    let Some(last) = rows.last().map(|row| row.0) else {
        return Ok(());
    };
    for (_, task, kind, messages) in rows {
        let role = if kind == "user" { "user" } else { "assistant" };
        let text = spoken(&messages);
        if !text.trim().is_empty() {
            insert(tx, OWN, "siecode", &task, "", role, &text)?;
        }
    }
    tx.execute(
        "INSERT INTO history_sources(source, read) VALUES (?1, ?2)
         ON CONFLICT(source) DO UPDATE SET read = excluded.read",
        params![OWN, last],
    )
    .map_err(error)?;
    Ok(())
}

/// The text the user and the agent wrote in one archived turn, without tool calls and results.
fn spoken(messages: &str) -> String {
    let messages: Vec<Value> = serde_json::from_str(messages).unwrap_or_default();
    messages
        .iter()
        .filter(|message| matches!(message["role"].as_str(), Some("user" | "assistant")))
        .filter_map(|message| match &message["content"] {
            Value::String(text) if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

fn insert(
    tx: &Transaction,
    source: &str,
    agent: &str,
    session: &str,
    time: &str,
    role: &str,
    text: &str,
) -> Result<(), String> {
    let mut text = text.to_owned();
    if text.len() > MAX_ENTRY {
        let mut end = MAX_ENTRY;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[The rest is in the transcript file.]");
    }
    tx.prepare_cached(
        "INSERT INTO history_entries(source, agent, session, time, role, text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .and_then(|mut statement| statement.execute(params![source, agent, session, time, role, text]))
    .map_err(error)?;
    let id = tx.last_insert_rowid();
    tx.prepare_cached("INSERT INTO history_text(rowid, text) VALUES (?1, ?2)")
        .and_then(|mut statement| statement.execute(params![id, text]))
        .map_err(error)?;
    Ok(())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn short(session: &str) -> &str {
    session.get(..8).unwrap_or(session)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn preview(text: &str, max: usize) -> String {
    let text = one_line(text);
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

fn error(error: rusqlite::Error) -> String {
    format!("Conversation history: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_follow_claude_code_naming() {
        assert_eq!(folder_name(r"C:\Projects\SIEcode"), "C--Projects-SIEcode");
        assert_eq!(folder_name("/home/me/my_app.v2/"), "-home-me-my-app-v2");
    }

    #[test]
    fn a_transcript_is_searchable_and_read_as_it_grows() {
        let config = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let folder = config
            .path()
            .join("projects")
            .join(folder_name(&project.path().to_string_lossy()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("s1.jsonl");
        let line = |value: Value| format!("{value}\n");
        let mut text = [
            line(serde_json::json!({"type":"session-owner"})),
            line(serde_json::json!({"type":"user","sessionId":"s1","timestamp":"2026-12-05T10:00:00Z",
                "message":{"role":"user","content":"Fix the zebra parser crash"}})),
            line(serde_json::json!({"type":"assistant","sessionId":"s1","timestamp":"2026-12-05T10:00:05Z",
                "message":{"role":"assistant","content":[{"type":"tool_use","name":"Read","input":{"file_path":"zebra.rs"}}]}})),
            line(serde_json::json!({"type":"user","sessionId":"s1","timestamp":"2026-12-05T10:00:06Z",
                "message":{"role":"user","content":[{"type":"tool_result","content":"fn zebra() { panic!(\"striped\") }"}]}})),
            line(serde_json::json!({"type":"user","isMeta":true,"sessionId":"s1",
                "message":{"role":"user","content":"hidden reminder zebra"}})),
        ]
        .concat();
        // The last line is still being written.
        text.push_str("{\"type\":\"assistant\"");
        std::fs::write(&file, &text).unwrap();
        // A Codex session of this project, and one of another project that is never read.
        let codex = config.path().join("codex");
        let day = codex.join("sessions").join("2026").join("12").join("05");
        std::fs::create_dir_all(&day).unwrap();
        let id = "01a247c7-2a4f-7842-9ff0-89562442612c";
        let event = |kind: &str, payload: Value| {
            line(
                serde_json::json!({"timestamp":"2026-12-05T11:00:00Z","type":kind,"payload":payload}),
            )
        };
        let say = |role: &str, kind: &str, text: &str| {
            event(
                "response_item",
                serde_json::json!({"type":"message","role":role,
                "content":[{"type":kind,"text":text}]}),
            )
        };
        std::fs::write(
            day.join(format!("rollout-2026-12-05T11-00-00-{id}.jsonl")),
            [
                event(
                    "session_meta",
                    serde_json::json!({"id":id,
                    "cwd":format!("{}{}", project.path().display(), std::path::MAIN_SEPARATOR)}),
                ),
                say("developer", "input_text", "You are Codex, quagga rules"),
                say(
                    "user",
                    "input_text",
                    "<environment_context>quagga</environment_context>",
                ),
                say("user", "input_text", "Rename the quagga module"),
                event(
                    "response_item",
                    serde_json::json!({"type":"custom_tool_call","name":"exec",
                    "input":"await tools.exec_command({cmd:\"rg quagga\"})"}),
                ),
                event(
                    "response_item",
                    serde_json::json!({"type":"custom_tool_call_output",
                    "output":[{"type":"input_text","text":"src/quagga.rs:1"}]}),
                ),
                say("assistant", "output_text", "Renamed quagga to okapi."),
            ]
            .concat(),
        )
        .unwrap();
        std::fs::write(
            day.join("rollout-2026-12-05T12-00-00-0000.jsonl"),
            [
                event("session_meta", serde_json::json!({"cwd":"C:\\elsewhere"})),
                say("user", "input_text", "Another project's quagga"),
            ]
            .concat(),
        )
        .unwrap();
        // SAFETY: tests that read CLAUDE_CONFIG_DIR and CODEX_HOME are only this one.
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", config.path()) };
        unsafe { std::env::set_var("CODEX_HOME", &codex) };
        let found = search(project.path(), "quagga").unwrap();
        assert!(found.contains("codex"), "{found}");
        assert!(found.contains("Rename the [quagga] module"), "{found}");
        assert!(found.contains("rg [quagga]"), "{found}");
        assert!(found.contains("Renamed [quagga] to okapi"), "{found}");
        for absent in ["Another project", "environment_context", "You are Codex"] {
            assert!(!found.contains(absent), "{absent}: {found}");
        }
        let found = search(project.path(), "striped").unwrap();
        assert!(
            found.contains("result: fn zebra() { panic!(\"[striped]\") }"),
            "{found}"
        );
        assert!(!search(project.path(), "hidden").unwrap().contains('#'));
        let sessions = search(project.path(), "").unwrap();
        assert!(
            sessions.contains("began: Fix the zebra parser crash"),
            "{sessions}"
        );

        text.truncate(text.rfind('{').unwrap());
        text.push_str(&line(serde_json::json!({"type":"assistant","sessionId":"s1",
            "timestamp":"2026-12-05T10:01:00Z",
            "message":{"role":"assistant","content":[{"type":"text","text":"The zebra crash came from the unwrap."}]}})));
        std::fs::write(&file, &text).unwrap();
        let found = search(project.path(), "unwrap").unwrap();
        let id = found
            .split('#')
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        let exact = message(project.path(), id).unwrap();
        assert!(
            exact.contains("assistant:\nThe zebra crash came from the unwrap."),
            "{exact}"
        );
        assert!(exact.contains("Before: #"), "{exact}");
        // Read again from the start after a rewrite, without duplicates.
        std::fs::write(
            &file,
            line(serde_json::json!({"type":"user","sessionId":"s2",
            "message":{"role":"user","content":"Only this remains"}})),
        )
        .unwrap();
        assert!(
            search(project.path(), "zebra")
                .unwrap()
                .starts_with("No earlier message")
        );
        unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") };
        unsafe { std::env::remove_var("CODEX_HOME") };
    }
}
