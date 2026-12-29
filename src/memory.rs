// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const RECENT: usize = 24;
const CONTEXT_BYTES: usize = 64 * 1024;

pub struct Context {
    pub messages: Vec<Value>,
}

/// Whether the project has a memory. Asking must not make one, as [`database`] does.
pub fn exists(project: &Path) -> bool {
    project.join(".siecode/local.sqlite").is_file()
}

pub(crate) fn database(project: &Path) -> Result<Connection, String> {
    let dir = project.join(".siecode");
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(format!("Cannot create project memory: {error}")),
    }
    if dir.canonicalize().map_err(|error| error.to_string())? != dir {
        // On Windows canonical paths carry a verbatim prefix, so compare the parent too.
        let root = project.canonicalize().map_err(|error| error.to_string())?;
        if dir.canonicalize().map_err(|error| error.to_string())? != root.join(".siecode") {
            return Err("Project memory directory points outside its expected location".into());
        }
    }
    let path = dir.join("local.sqlite");
    ensure_regular_if_present(&path)?;
    let db = Connection::open(path).map_err(db_error)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_turns(
            id INTEGER PRIMARY KEY,
            prompt TEXT NOT NULL,
            answer TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS local_thread_members(
            turn_id INTEGER PRIMARY KEY REFERENCES local_turns(id),
            task_id TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS local_task_turn_idx ON local_thread_members(task_id, turn_id);
        CREATE TABLE IF NOT EXISTS agent_turns(
            id INTEGER PRIMARY KEY,
            provider TEXT NOT NULL,
            session_id TEXT NOT NULL,
            prompt TEXT NOT NULL,
            answer TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS agent_session_idx ON agent_turns(provider, session_id, id);
        CREATE TABLE IF NOT EXISTS proposed_files(
            path TEXT PRIMARY KEY COLLATE NOCASE,
            expected TEXT NOT NULL,
            content BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS agent_backups(
            path TEXT PRIMARY KEY COLLATE NOCASE,
            original BLOB,
            mode INTEGER,
            expected TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS archived_sessions(
            provider TEXT NOT NULL,
            session_id TEXT NOT NULL,
            PRIMARY KEY(provider, session_id)
        );",
    )
    .map_err(db_error)?;
    Ok(db)
}

pub fn context(project: &Path, task: &str, budget: usize) -> Result<Context, String> {
    let mut db = database(project)?;
    let snapshot = db.transaction().map_err(db_error)?;
    let mut statement = snapshot
        .prepare(&format!(
            "SELECT t.id, t.prompt, t.answer {} LIMIT ?2",
            scope_sql(task)
        ))
        .map_err(db_error)?;
    let mut rows = statement
        .query(params![task, RECENT + 1])
        .map_err(db_error)?;
    let mut retained = Vec::new();
    let mut remaining = budget;
    while let Some(row) = rows.next().map_err(db_error)? {
        let prompt = row.get::<_, String>(1).map_err(db_error)?;
        let answer = row.get::<_, String>(2).map_err(db_error)?;
        let size = prompt.len() + answer.len();
        if size > remaining || retained.len() == RECENT {
            break;
        }
        remaining -= size;
        retained.push((prompt, answer));
    }
    let mut messages = if task.is_empty() || task.starts_with("local:") {
        Vec::new()
    } else {
        legacy_context(project, task, remaining, (RECENT - retained.len()) * 2)?
    };
    messages.extend(retained.into_iter().rev().flat_map(|(user, assistant)| {
        [
            json!({"role":"user", "content":user}),
            json!({"role":"assistant", "content":assistant}),
        ]
    }));
    Ok(Context { messages })
}

/// Make the request visible before the model answers.
pub fn begin_turn(project: &Path, task: &str, prompt: &str) -> Result<i64, String> {
    let mut db = database(project)?;
    let tx = db.transaction().map_err(db_error)?;
    tx.execute(
        "INSERT INTO local_turns(prompt, answer) VALUES (?1, '')",
        [prompt],
    )
    .map_err(db_error)?;
    let turn = tx.last_insert_rowid();
    if !task.is_empty() {
        tx.execute(
            "INSERT INTO local_thread_members(turn_id, task_id) VALUES (?1, ?2)",
            params![turn, task],
        )
        .map_err(db_error)?;
    }
    tx.commit().map_err(db_error)?;
    Ok(turn)
}

pub fn finish_turn(project: &Path, turn: i64, answer: &str) -> Result<(), String> {
    database(project)?
        .execute(
            "UPDATE local_turns SET answer = ?2 WHERE id = ?1",
            params![turn, answer],
        )
        .map_err(db_error)?;
    Ok(())
}

fn scope_sql(task: &str) -> &'static str {
    if task.is_empty() {
        "FROM local_turns t WHERE ?1 = '' AND NOT EXISTS(
            SELECT 1 FROM local_thread_members m WHERE m.turn_id = t.id
         ) ORDER BY t.id DESC"
    } else {
        "FROM local_thread_members m JOIN local_turns t ON t.id = m.turn_id
         WHERE m.task_id = ?1 ORDER BY m.turn_id DESC"
    }
}

fn legacy_context(
    project: &Path,
    task: &str,
    mut remaining: usize,
    limit: usize,
) -> Result<Vec<Value>, String> {
    let archive = project.join(".sieforge/memory.sqlite");
    if !archive.exists() {
        // A name with no earlier history starts a new conversation.
        return Ok(Vec::new());
    }
    ensure_contained(project, &archive)?;
    let db = read_only(&archive)?;
    let tagged: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversation_archive') WHERE name = 'dialogue')",
        [], |row| row.get(0)
    ).map_err(db_error)?;
    let valid: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_archive WHERE task_id = ?1
         AND role IN ('user','assistant'))",
            [task],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    if !valid {
        return Ok(Vec::new());
    }
    let sql = if tagged {
        "SELECT role, content FROM conversation_archive WHERE task_id = ?1 AND dialogue = 1
         AND role IN ('user','assistant') ORDER BY id DESC LIMIT ?2"
    } else {
        "SELECT role, content FROM conversation_archive WHERE task_id = ?1
         AND role IN ('user','assistant') ORDER BY id DESC LIMIT ?2"
    };
    let mut statement = db.prepare(sql).map_err(db_error)?;
    let mut rows = statement.query(params![task, limit]).map_err(db_error)?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next().map_err(db_error)? {
        let role = row.get::<_, String>(0).map_err(db_error)?;
        let content = row.get::<_, String>(1).map_err(db_error)?;
        if content.len() > remaining {
            break;
        }
        remaining -= content.len();
        messages.push(json!({"role":role, "content":content}));
    }
    messages.reverse();
    Ok(messages)
}

pub fn history(project: &Path, query: &str) -> Result<String, String> {
    let mut sections = Vec::new();
    let local = project.join(".siecode").join("local.sqlite");
    if local.try_exists().map_err(|error| error.to_string())? {
        ensure_contained(project, &local)?;
        let db = read_only(&local)?;
        let mut statement = db
            .prepare(
                "SELECT id, substr(prompt, 1, 4096), substr(answer, 1, 4096)
                 FROM local_turns
                 WHERE ?1 = '' OR instr(prompt, ?1) > 0 OR instr(answer, ?1) > 0
                 ORDER BY id DESC LIMIT 24",
            )
            .map_err(db_error)?;
        let turns = statement
            .query_map([query], |row| {
                Ok(format!(
                    "[{}] User: {}\n\nAssistant: {}",
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?
                ))
            })
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)?;
        if !turns.is_empty() {
            sections.push(format!(
                "Local conversation\n\n{}",
                turns.into_iter().rev().collect::<Vec<_>>().join("\n\n")
            ));
        }
    }
    let legacy = project.join(".sieforge").join("memory.sqlite");
    if legacy.try_exists().map_err(|error| error.to_string())? {
        ensure_contained(project, &legacy)?;
        let db = read_only(&legacy)?;
        let mut statement = db
            .prepare(
                "SELECT id, task_id, role, substr(content, 1, 4096)
             FROM conversation_archive WHERE role IN ('user', 'assistant')
             AND (?1 = '' OR instr(content, ?1) > 0)
             ORDER BY id DESC LIMIT 24",
            )
            .map_err(db_error)?;
        let turns = statement
            .query_map([query], |row| {
                Ok(format!(
                    "[{}:{}] {}: {}",
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?
                ))
            })
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)?;
        if !turns.is_empty() {
            sections.push(format!(
                "Python archive\n\n{}",
                turns.into_iter().rev().collect::<Vec<_>>().join("\n\n")
            ));
        }
    }
    Ok(if sections.is_empty() {
        if query.is_empty() {
            "The project has no saved conversation.".into()
        } else {
            "No messages matched the search.".into()
        }
    } else {
        sections.join("\n\n")
    })
}

#[cfg(windows)]
pub struct DesktopSession {
    pub id: String,
    pub title: String,
    pub provider: String,
    /// Put away by the user: listed under ARCHIVE instead of with the conversations.
    pub archived: bool,
}

#[cfg(windows)]
pub fn desktop_threads(project: &Path) -> Result<Vec<DesktopSession>, String> {
    let mut threads = listed_threads(project)?;
    let local = project.join(".siecode/local.sqlite");
    if local.try_exists().map_err(|error| error.to_string())? {
        let db = database(project)?;
        let mut statement = db
            .prepare("SELECT provider, session_id FROM archived_sessions")
            .map_err(db_error)?;
        let archived = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(db_error)?
            .collect::<Result<std::collections::HashSet<_>, _>>()
            .map_err(db_error)?;
        for thread in &mut threads {
            thread.archived = archived.contains(&(thread.provider.clone(), thread.id.clone()));
        }
    }
    Ok(threads)
}

/// Put a conversation away under ARCHIVE, or bring it back.
#[cfg(windows)]
pub fn set_archived(
    project: &Path,
    provider: &str,
    session: &str,
    archived: bool,
) -> Result<(), String> {
    let db = database(project)?;
    let sql = if archived {
        "INSERT OR IGNORE INTO archived_sessions(provider, session_id) VALUES (?1, ?2)"
    } else {
        "DELETE FROM archived_sessions WHERE provider = ?1 AND session_id = ?2"
    };
    db.execute(sql, params![provider, session])
        .map_err(db_error)?;
    Ok(())
}

#[cfg(windows)]
fn listed_threads(project: &Path) -> Result<Vec<DesktopSession>, String> {
    let local = project.join(".siecode/local.sqlite");
    let mut threads = Vec::new();
    if local.try_exists().map_err(|error| error.to_string())? {
        let db = database(project)?;
        let mut statement = db.prepare(
            "SELECT m.task_id, substr(t.prompt, 1, 120)
             FROM local_thread_members m JOIN local_turns t ON t.id = m.turn_id
             WHERE m.turn_id = (SELECT MIN(turn_id) FROM local_thread_members WHERE task_id = m.task_id)
             AND m.task_id LIKE 'local:%' ORDER BY m.turn_id DESC LIMIT 50"
        ).map_err(db_error)?;
        threads = statement
            .query_map([], |row| {
                Ok(DesktopSession {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    provider: "local".into(),
                    archived: false,
                })
            })
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)?;
        let unnamed = db
            .query_row(
                "SELECT substr(prompt, 1, 120) FROM local_turns t WHERE NOT EXISTS(
                    SELECT 1 FROM local_thread_members m WHERE m.turn_id = t.id
                 ) ORDER BY t.id LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        threads.extend(unnamed.map(|title| DesktopSession {
            id: String::new(),
            title,
            provider: "local".into(),
            archived: false,
        }));
        let mut statement = db
            .prepare(
                "SELECT a.session_id, substr(a.prompt, 1, 120), a.provider
             FROM agent_turns a
             JOIN (SELECT MIN(id) AS first_id, MAX(id) AS last_id FROM agent_turns
                   GROUP BY provider, session_id ORDER BY last_id DESC LIMIT 50) s
             ON s.first_id = a.id ORDER BY s.last_id DESC",
            )
            .map_err(db_error)?;
        let external = statement
            .query_map([], |row| {
                Ok(DesktopSession {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    provider: row.get(2)?,
                    archived: false,
                })
            })
            .map_err(db_error)?;
        threads.extend(external.collect::<Result<Vec<_>, _>>().map_err(db_error)?);
    }
    let path = project.join(".sieforge/memory.sqlite");
    if !path.try_exists().map_err(|error| error.to_string())? {
        return Ok(threads);
    }
    ensure_contained(project, &path)?;
    let db = read_only(&path)?;
    let mut statement = db
        .prepare(
            "SELECT a.task_id, substr(a.content, 1, 120)
         FROM conversation_archive a
         JOIN (SELECT MIN(id) first_id, MAX(id) last_id FROM conversation_archive
               WHERE role = 'user' GROUP BY task_id ORDER BY last_id DESC LIMIT 50) t
         ON t.first_id = a.id ORDER BY t.last_id DESC",
        )
        .map_err(db_error)?;
    let rows = statement
        .query_map([], |row| {
            let id: String = row.get(0)?;
            let text: String = row.get(1)?;
            Ok(DesktopSession {
                id,
                title: text.split_whitespace().collect::<Vec<_>>().join(" "),
                provider: "local".into(),
                archived: false,
            })
        })
        .map_err(db_error)?;
    threads.extend(rows.collect::<Result<Vec<_>, _>>().map_err(db_error)?);
    Ok(threads)
}

/// Where agents' reports about SIECode itself are kept, in the project, for the user to read.
pub const FEEDBACK: &str = ".siecode/debug/siecode-feedback.md";

/// Keep an agent's report of what in SIECode slowed it down, from debug learning. The file is
/// plain Markdown, newest last, so the user can read it and give it to whoever improves SIECode.
pub fn record_feedback(
    project: &Path,
    source: &str,
    about: &str,
    report: &str,
) -> Result<String, String> {
    let report = report.trim();
    if report.is_empty() {
        return Err("feedback needs the report in to".into());
    }
    let about = match about.trim() {
        "" => String::new(),
        about => format!(": {about}"),
    };
    let version = env!("CARGO_PKG_VERSION");
    append_feedback(
        project,
        &format!("SIECode {version} {source}{about}"),
        report,
    )?;
    Ok(format!("Kept in {FEEDBACK}. Thank you."))
}

/// Keep what SIECode measured of an agent's turn next to the agents' own reports.
pub fn record_measured(
    project: &Path,
    agent: &str,
    session: &str,
    signals: &str,
) -> Result<(), String> {
    let version = env!("CARGO_PKG_VERSION");
    append_feedback(
        project,
        &format!("{agent}, measured by SIECode {version}, session {session}"),
        signals,
    )
}

fn append_feedback(project: &Path, heading: &str, text: &str) -> Result<(), String> {
    let entry = |time: &str| format!("## {time} {heading}\n\n{text}\n\n");
    append(project, FEEDBACK, entry)
}

/// Add a line with its time to a log in the project, such as [`crate::edit_check::LOG`].
pub fn record_line(project: &Path, log: &str, line: &str) -> Result<(), String> {
    append(project, log, |time| format!("{time}  {line}\n"))
}

fn append(project: &Path, file: &str, entry: impl Fn(&str) -> String) -> Result<(), String> {
    let time: String = database(project)?
        .query_row("SELECT datetime('now', 'localtime')", [], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    let path = project.join(file);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    use std::io::Write as _;
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(entry(&time).as_bytes()))
        .map_err(|error| format!("Cannot write {file}: {error}"))
}

#[cfg(windows)]
pub fn record_agent_turn(
    project: &Path,
    provider: &str,
    session: &str,
    prompt: &str,
    answer: &str,
) -> Result<(), String> {
    database(project)?
        .execute(
            "INSERT INTO agent_turns(provider, session_id, prompt, answer) VALUES (?1, ?2, ?3, ?4)",
            params![provider, session, prompt, answer],
        )
        .map_err(db_error)?;
    Ok(())
}

#[cfg(windows)]
pub fn agent_transcript(
    project: &Path,
    provider: &str,
    session: &str,
) -> Result<Vec<(String, String)>, String> {
    let db = database(project)?;
    let mut statement = db
        .prepare(
            "SELECT substr(prompt,1,16384), substr(answer,1,65536) FROM agent_turns
         WHERE provider = ?1 AND session_id = ?2 ORDER BY id DESC LIMIT 24",
        )
        .map_err(db_error)?;
    let rows = statement
        .query_map(params![provider, session], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(db_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .rev()
        .flat_map(|(prompt, answer)| [("user".into(), prompt), ("assistant".into(), answer)])
        // A turn the agent started by itself has no message from the user.
        .filter(|(role, text): &(String, String)| role != "user" || !text.is_empty())
        .collect())
}

#[cfg(windows)]
pub fn desktop_transcript(project: &Path, task: &str) -> Result<Vec<(String, String)>, String> {
    if task.is_empty()
        && !project
            .join(".siecode/local.sqlite")
            .try_exists()
            .map_err(|error| error.to_string())?
    {
        return Ok(Vec::new());
    }
    Ok(context(project, task, CONTEXT_BYTES)?
        .messages
        .into_iter()
        .filter_map(|message| {
            Some((
                message["role"].as_str()?.into(),
                message["content"].as_str()?.into(),
            ))
        })
        .collect())
}

fn ensure_regular_if_present(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.file_type().is_file() => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err("Project memory must be a regular file".into()),
        Err(error) => Err(error.to_string()),
    }
}

pub(crate) fn ensure_contained(project: &Path, path: &Path) -> Result<(), String> {
    let root = project.canonicalize().map_err(|error| error.to_string())?;
    let actual = path.canonicalize().map_err(|error| error.to_string())?;
    let expected: PathBuf = root.join(
        path.strip_prefix(project)
            .map_err(|error| error.to_string())?,
    );
    if actual != expected {
        return Err("Project history points outside its expected location".into());
    }
    Ok(())
}

fn read_only(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db_error)
}

fn db_error(error: rusqlite::Error) -> String {
    format!("Project memory: {error}")
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn an_archived_conversation_stays_archived_until_restored() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        record_agent_turn(project, "claude", "one", "First question", "answer").unwrap();
        record_agent_turn(project, "codex", "two", "Second question", "answer").unwrap();
        let archived = |project| -> Vec<(String, bool)> {
            desktop_threads(project)
                .unwrap()
                .into_iter()
                .map(|thread| (thread.id, thread.archived))
                .collect()
        };
        set_archived(project, "claude", "one", true).unwrap();
        // Archiving twice keeps one entry.
        set_archived(project, "claude", "one", true).unwrap();
        assert_eq!(
            archived(project),
            [("two".to_owned(), false), ("one".to_owned(), true)]
        );
        set_archived(project, "claude", "one", false).unwrap();
        assert!(archived(project).iter().all(|(_, archived)| !archived));
    }
}
