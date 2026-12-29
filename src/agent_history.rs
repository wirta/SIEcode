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

/// Matches one history question chooses from, and how many it shows.
const CANDIDATES: usize = 100;
const SHOWN: usize = 12;
/// How an answer of the history begins, which tells it apart when an agent's record holds it.
const FOUND: &str = "Earlier messages, most relevant first.";
const LATEST: &str = "Latest sessions, newest first.";
const NOTHING: &str = "No earlier message mentions";

/// How much a match counts by its age: a week halves the part that age decides, and age
/// decides at most half, so an old message that matches clearly better still comes first.
fn freshness(days: f64) -> f64 {
    0.5 + 0.5 * 7.0 / (7.0 + days.max(0.0))
}

/// Whether a tool's result is an answer of the history. It repeats the words it was asked and
/// other messages, so it would be found before the messages themselves. Codex records it
/// inside JSON. Code that contains these words has them in the middle of a line.
fn own_answer(text: &str) -> bool {
    text.lines().any(|line| {
        let begins = |line: &str| {
            [FOUND, LATEST, NOTHING]
                .iter()
                .any(|start| line.starts_with(start))
                || line.starts_with('#')
                    && line
                        .split_whitespace()
                        .nth(4)
                        .is_some_and(|word| word == "session")
        };
        begins(line)
            || line
                .split_once("\"text\":\"")
                .is_some_and(|(_, inner)| begins(inner))
    })
}

/// Messages that match any of the words, the most relevant and recent first; with no words,
/// the latest sessions and where each one stopped.
pub fn search(project: &Path, words: &str) -> Result<String, String> {
    let db = open(project)?;
    if words.trim().is_empty() {
        return sessions(&db);
    }
    let (mut agent, mut session, mut since, mut role) = ("", "", "", "");
    let mut terms = Vec::new();
    for word in words.split_whitespace() {
        match word.split_once('=') {
            Some(("agent", value)) => agent = value,
            Some(("session", value)) => session = value,
            Some(("since", value)) => since = value,
            Some(("role", value)) => role = value,
            _ => terms.push(word),
        }
    }
    let query = project_search::match_any(&terms.join(" "))?;
    let mut statement = db
        .prepare(
            "SELECT e.id, e.time, e.agent, e.session, e.role,
                    snippet(history_text, 0, '[', ']', '…', 40),
                    -bm25(history_text), julianday(e.time), e.text
             FROM history_text JOIN history_entries e ON e.id = history_text.rowid
             WHERE history_text MATCH ?1
               AND (?3='' OR e.agent=?3)
               AND substr(e.session,1,length(?4))=?4
               AND e.time>=?5 AND (?6='' OR e.role=?6)
             ORDER BY bm25(history_text) LIMIT ?2",
        )
        .map_err(error)?;
    let mut rows = statement
        .query_map(
            params![query, CANDIDATES as i64, agent, session, since, role],
            |row| {
                let role: String = row.get(4)?;
                // Also leaves out the answers recorded before this was known.
                if role == "result" && own_answer(&row.get::<_, String>(8)?) {
                    return Ok(None);
                }
                // Also those recorded before they were told apart.
                if role == "user" && said_by(&row.get::<_, String>(8)?) != "user" {
                    return Ok(None);
                }
                if role == "call" {
                    let text = row.get::<_, String>(8)?;
                    if text.starts_with("map ") || text.contains("siecode__map") {
                        let compact = text.replace(['\\', ' ', '\n', '\t'], "");
                        if compact.contains("\"operation\":\"history\"")
                            || compact.contains("\"operation\":\"message\"")
                        {
                            return Ok(None);
                        }
                    }
                }
                let line = format!(
                    "  #{}  {}  {} {}  {role}: {}",
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    short(&row.get::<_, String>(3)?),
                    one_line(&row.get::<_, String>(5)?),
                );
                Ok(Some((
                    row.get::<_, f64>(6)?,
                    row.get::<_, Option<f64>>(7)?,
                    line,
                )))
            },
        )
        .map_err(error)?
        .filter_map(Result::transpose)
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)?;
    // Age counts from the newest match, so a project left for months still ranks by it.
    let newest = rows.iter().filter_map(|row| row.1).fold(f64::MIN, f64::max);
    let score = |row: &(f64, Option<f64>, String)| {
        // A message without a time counts as old.
        row.0 * row.1.map_or(0.5, |time| freshness(newest - time))
    };
    rows.sort_by(|a, b| score(b).total_cmp(&score(a)));
    rows.truncate(SHOWN);
    let rows: Vec<String> = rows.into_iter().map(|row| row.2).collect();
    if rows.is_empty() {
        return Ok(format!(
            "{NOTHING} {words}. That does not prove it was never discussed: \
             try other words, or history with no target for the latest sessions."
        ));
    }
    Ok(format!(
        "{FOUND} Read one exactly by its number (map message \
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
    let mut answer = format!(
        "{LATEST} Previews collapse whitespace. For omitted text (…) or exact formatting use \
         message NUMBER. Search earlier work with history WORDS.\n"
    );
    for (session, agent, start, end, count) in found {
        let _ = writeln!(
            answer,
            "\n{agent} session {} from {start} to {end}, {count} messages",
            short(&session)
        );
        // A short session often has its first request in the tail. Compare IDs before
        // labelling it "began" and spend the duplicate preview on the rest of the request.
        let mut messages = db.prepare_cached(
            "WITH opening AS (
                 SELECT id FROM history_entries WHERE session = ?1 AND role = 'user' ORDER BY id LIMIT 1
             ), tail AS (
                 SELECT id FROM history_entries WHERE session = ?1 AND role IN ('user','assistant','summary')
                 ORDER BY id DESC LIMIT 3
             )
             SELECT id, role, text, id IN opening, id IN tail FROM history_entries
             WHERE id IN (SELECT id FROM opening UNION SELECT id FROM tail) ORDER BY id",
        ).map_err(error)?;
        let mut rows = messages.query([&session]).map_err(error)?;
        while let Some(row) = rows.next().map_err(error)? {
            let id: i64 = row.get(0).map_err(error)?;
            let role: String = row.get(1).map_err(error)?;
            let text: String = row.get(2).map_err(error)?;
            let opening: bool = row.get(3).map_err(error)?;
            let recent: bool = row.get(4).map_err(error)?;
            let label = if opening { "began" } else { &role };
            let limit = if opening && recent { 600 } else { 300 };
            let _ = writeln!(answer, "  #{id} {label}: {}", preview(&text, limit));
        }
    }
    Ok(answer)
}

/// The project memory, with what the transcripts gained since the last question.
fn open(project: &Path) -> Result<Connection, String> {
    let mut db = memory::database(project)?;
    db.busy_timeout(std::time::Duration::from_secs(10))
        .map_err(error)?;
    schema(&db)?;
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
    drop_reviews(&tx)?;
    for path in codex_sessions(&tx, project)? {
        read_transcript(&tx, &path, Format::Codex)?;
    }
    read_own_archive(&tx)?;
    tx.commit().map_err(error)?;
    Ok(db)
}

/// The history's tables, which hold only what the session files say.
fn schema(db: &Connection) -> Result<(), String> {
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
    Ok(())
}

/// Earlier tasks that matched these words in the work.
const MAX_TASKS: usize = 12;
/// Tool calls read after one task's request.
const MAX_CALLS: usize = 400;
/// Files named in one answer.
const MAX_PLACES: usize = 8;

#[derive(Default)]
pub struct EarlierWork {
    pub summary: String,
    /// Most relevant file with both a matching name and multiple visits.
    pub familiar: Option<String>,
}

/// Where earlier tasks about these words worked: the project files the agents' tool calls read
/// and edited after a request that matches them. This is learned from use, so it covers every
/// kind of file and grows with every session. Empty when no task matches or none named a file.
pub fn worked_in(project: &Path, words: &str) -> Result<EarlierWork, String> {
    let db = open(project)?;
    places(&db, project, words)
}

fn places(db: &Connection, project: &Path, words: &str) -> Result<EarlierWork, String> {
    let Ok(mut query) = project_search::match_any(words) else {
        return Ok(EarlierWork::default());
    };
    // Implicit suggestions need stronger evidence than an explicit history search.
    // Require two distinct terms in the same message before ranking and limiting tasks.
    let mut asked: Vec<_> = words
        .split_whitespace()
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_lowercase)
        .take(12)
        .collect();
    asked.sort_unstable();
    asked.dedup();
    if asked.len() > 1 {
        let mut pairs = Vec::new();
        for (i, a) in asked.iter().enumerate() {
            for b in &asked[..i] {
                pairs.push(format!(
                    "(\"{}\" AND \"{}\")",
                    a.replace('"', "\"\""),
                    b.replace('"', "\"\"")
                ));
            }
        }
        query = pairs.join(" OR ");
    }
    // A task is a request and the work that followed it until the next request. It is found by
    // what was said in it, the agent's words included: "yes, start that" says nothing by itself.
    // Agents also record their own notes as user messages; those start with a tag.
    let tasks: Vec<(i64, String)> = db
        .prepare(
            "SELECT task, session FROM (
                SELECT e.session AS session, -bm25(history_text) AS score,
                    (SELECT MAX(u.id) FROM history_entries u
                     WHERE u.session = e.session AND u.id <= e.id AND u.role = 'user'
                     AND substr(ltrim(u.text), 1, 1) <> '<') AS task
                FROM history_text t JOIN history_entries e ON e.id = t.rowid
                WHERE history_text MATCH ?1 AND e.role IN ('user', 'assistant')
                ORDER BY bm25(history_text) LIMIT 300)
             WHERE task IS NOT NULL GROUP BY task ORDER BY SUM(score) DESC LIMIT ?2",
        )
        .and_then(|mut statement| {
            statement
                .query_map(params![query, MAX_TASKS], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?
                .collect()
        })
        .map_err(error)?;
    if tasks.is_empty() {
        return Ok(EarlierWork::default());
    }
    // Only files that are still the project's source count.
    let known: std::collections::HashSet<String> = db
        .prepare("SELECT path FROM source_files")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .unwrap_or_default();
    let root = project.to_string_lossy().replace('\\', "/").to_lowercase();
    // Per file: the tasks that edited it, the tasks that only read it, and its weight. A task
    // that touched few files says more about each of them than one that touched many.
    let mut found: std::collections::HashMap<String, (usize, usize, f64)> = Default::default();
    let mut working = 0;
    for (id, session) in &tasks {
        let calls: Vec<String> = db
            .prepare(
                "SELECT text FROM history_entries WHERE session = ?1 AND id > ?2 AND role = 'call'
                 AND id < COALESCE((SELECT MIN(id) FROM history_entries
                                    WHERE session = ?1 AND id > ?2 AND role = 'user'), 9e18)
                 ORDER BY id LIMIT ?3",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![session, id, MAX_CALLS], |row| row.get(0))?
                    .collect()
            })
            .map_err(error)?;
        let mut task: std::collections::HashMap<String, bool> = Default::default();
        for call in &calls {
            let edit = edits(call);
            for path in named_files(call, &root, &known) {
                *task.entry(path).or_default() |= edit;
            }
        }
        working += usize::from(!task.is_empty());
        let share = 1.0 / task.len().max(1) as f64;
        for (path, edited) in task {
            let counts = found.entry(path).or_default();
            if edited {
                counts.0 += 1;
                counts.2 += 3.0 * share;
            } else {
                counts.1 += 1;
                counts.2 += share;
            }
        }
    }
    if found.is_empty() {
        return Ok(EarlierWork::default());
    }
    // A file named after what is asked about is likely the place itself.
    let matches_name = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
        asked.iter().any(|word| name.contains(word.as_str()))
    };
    found.retain(|path, (edits, reads, _)| *edits > 0 || (*reads >= 2 && matches_name(path)));
    if found.is_empty() {
        return Ok(EarlierWork::default());
    }
    for (path, (_, _, weight)) in &mut found {
        if matches_name(path) {
            *weight += 1.0;
        }
    }
    let mut ranked: Vec<_> = found.into_iter().collect();
    ranked.sort_by(|(a, (_, _, aw)), (b, (_, _, bw))| bw.total_cmp(aw).then_with(|| a.cmp(b)));
    let mut text = format!("Earlier tasks about this worked in ({working} tasks):\n");
    for (path, (edited, read, _)) in ranked.iter().take(MAX_PLACES) {
        let what = match (edited, read) {
            (0, read) => format!("read in {read}"),
            (edited, 0) => format!("edited in {edited}"),
            (edited, read) => format!("edited in {edited}, read in {read}"),
        };
        let _ = writeln!(text, "  {path}  {what}");
    }
    let familiar = ranked
        .first()
        .filter(|(path, (edited, read, _))| edited + read >= 2 && matches_name(path))
        .map(|(path, _)| path.clone());
    Ok(EarlierWork {
        summary: text,
        familiar,
    })
}

/// Whether a recorded tool call changes files: Claude Code's editing tools, or a patch.
fn edits(call: &str) -> bool {
    let name = call.split_whitespace().next().unwrap_or_default();
    matches!(
        name,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "apply_patch"
    ) || call.contains("*** Update File:")
        || call.contains("*** Add File:")
}

/// The project files a recorded tool call names, relative to the project.
fn named_files(call: &str, root: &str, known: &std::collections::HashSet<String>) -> Vec<String> {
    let text = call.replace("\\\\", "/").replace('\\', "/");
    let mut files = Vec::new();
    let separators = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\''
                    | '`'
                    | ','
                    | ';'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '='
                    | '<'
                    | '>'
                    | '|'
            )
    };
    for word in text.split(separators) {
        let word = word.trim_end_matches(['.', ':']);
        // `file:12` and `file:12:3` name the file.
        let word = word.split(':').fold(String::new(), |path, part| {
            if !path.is_empty() && part.chars().all(|c| c.is_ascii_digit()) {
                path
            } else if path.is_empty() {
                part.to_owned()
            } else {
                format!("{path}:{part}")
            }
        });
        let lower = word.to_lowercase();
        let relative = match lower.strip_prefix(root) {
            Some(rest) => &word[word.len() - rest.len()..],
            None => word.as_str(),
        };
        let relative = relative.trim_start_matches('/').trim_start_matches("./");
        if known.contains(relative) && !files.iter().any(|file| file == relative) {
            files.push(relative.to_owned());
        }
    }
    files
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

/// A session file whose messages are not kept: another project's, or one of Codex's reviews.
/// It is marked so it is not opened again.
const ELSEWHERE: i64 = -1;

/// Marks in the sources that the reviews kept before they were known have been dropped.
const REVIEWS_DROPPED: &str = "codex-reviews-dropped";

/// What a Codex session file's first line says of it, once that line is written.
fn codex_meta(path: &Path) -> Option<Value> {
    let mut first = String::new();
    BufReader::new(File::open(path).ok()?)
        .read_line(&mut first)
        .ok()?;
    first
        .ends_with('\n')
        .then(|| serde_json::from_str(&first).unwrap_or_default())
}

/// Whether Codex made the session to review its own actions for approval. Such a session is
/// given the reviewed conversation again and again as messages of the user, so it says nothing
/// new and hides the conversation itself.
fn is_review(meta: &Value) -> bool {
    meta["payload"]["source"]["subagent"]["other"] == "guardian"
        || meta["payload"]["thread_source"] == "guardian_review"
}

/// Drop what was kept of Codex's reviews before they were told apart.
fn drop_reviews(tx: &Transaction) -> Result<(), String> {
    let done = tx
        .query_row(
            "SELECT 1 FROM history_sources WHERE source = ?1",
            [REVIEWS_DROPPED],
            |_| Ok(()),
        )
        .optional()
        .map_err(error)?;
    if done.is_some() {
        return Ok(());
    }
    let sources: Vec<String> = tx
        .prepare("SELECT source FROM history_sources WHERE read > 0 AND source LIKE '%.jsonl'")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(error)?;
    for source in sources {
        if codex_meta(Path::new(&source)).is_some_and(|meta| is_review(&meta)) {
            tx.execute("DELETE FROM history_entries WHERE source = ?1", [&source])
                .and_then(|_| {
                    tx.execute(
                        "UPDATE history_sources SET read = ?2 WHERE source = ?1",
                        params![source, ELSEWHERE],
                    )
                })
                .map_err(error)?;
        }
    }
    tx.execute(
        "INSERT INTO history_sources(source, read) VALUES (?1, 0)",
        [REVIEWS_DROPPED],
    )
    .map_err(error)?;
    Ok(())
}

/// Codex's own folder: CODEX_HOME, or .codex in the user's home.
pub(crate) fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| PathBuf::from(home).join(".codex"))
        })
}

/// Codex groups sessions by creation date. A resumed session stays in its original folder.
pub(crate) fn codex_files(sessions: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut folders = vec![sessions.to_owned()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                files.push(path);
            }
        }
    }
    files
}

/// This project's Codex sessions. Each new file is opened once to see whose it is.
/// The sessions in which Codex reviews its own actions are left out.
fn codex_sessions(tx: &Transaction, project: &Path) -> Result<Vec<PathBuf>, String> {
    let Some(home) = codex_home() else {
        return Ok(Vec::new());
    };
    let mut ours = vec![same_folder(&project.to_string_lossy())];
    if let Ok(canonical) = project.canonicalize() {
        ours.push(same_folder(&canonical.to_string_lossy()));
    }
    let mut found = Vec::new();
    for path in codex_files(&home.join("sessions")) {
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
                let Some(meta) = codex_meta(&path) else {
                    // Not written yet; looked at again next time.
                    continue;
                };
                let folder = meta["payload"]["cwd"].as_str().map(same_folder);
                if folder.is_some_and(|folder| ours.contains(&folder)) && !is_review(&meta) {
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

/// Who said something that Claude Code records as the user's message. It also writes there
/// itself when a background task ends.
fn said_by(text: &str) -> &'static str {
    if text.trim_start().starts_with("<task-notification>") {
        "notice"
    } else {
        "user"
    }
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
                said_by(text)
            };
            found.push((role, text.clone()));
        }
        Value::Array(blocks) => {
            for block in blocks {
                match block["type"].as_str().unwrap_or_default() {
                    "text" => {
                        let text = block["text"].as_str().unwrap_or_default();
                        let role = if kind == "user" {
                            said_by(text)
                        } else {
                            "assistant"
                        };
                        found.push((role, text.to_owned()));
                    }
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
    fn earlier_tasks_show_where_their_work_was_done() {
        let project = tempfile::tempdir().unwrap();
        let db = memory::database(project.path()).unwrap();
        db.execute_batch(
            "CREATE TABLE source_files(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE,
                size INTEGER NOT NULL, modified INTEGER NOT NULL);
             INSERT INTO source_files(path, size, modified) VALUES
                ('wp-content/plugins/site/articles.php', 1, 1),
                ('wp-content/plugins/site/site.css', 1, 1),
                ('wp-content/plugins/site/vaula-site.php', 1, 1);",
        )
        .unwrap();
        schema(&db).unwrap();
        let mut db = db;
        let root = project.path().display().to_string();
        let tx = db.transaction().unwrap();
        let say = |session: &str, role: &str, text: String| {
            insert(
                &tx,
                "test",
                "claude",
                session,
                "2026-12-12 10:00",
                role,
                &text,
            )
            .unwrap();
        };
        say(
            "a",
            "user",
            "Translate the article listing into Swedish".into(),
        );
        say(
            "a",
            "call",
            format!(
                r#"Read {{"file_path":"{}"}}"#,
                format!("{root}\\wp-content\\plugins\\site\\articles.php").replace('\\', "\\\\")
            ),
        );
        say(
            "a",
            "call",
            r#"Edit {"file_path":"wp-content/plugins/site/articles.php","old_string":"a"}"#.into(),
        );
        say("a", "call", r#"Bash {"command":"grep -n lang wp-content/plugins/site/vaula-site.php:12 missing.php"}"#.into());
        say("a", "user", "Now make the hero red".into());
        say(
            "a",
            "call",
            r#"Edit {"file_path":"wp-content/plugins/site/site.css"}"#.into(),
        );
        say(
            "b",
            "user",
            "<command-name>/compact</command-name> article".into(),
        );
        say(
            "b",
            "call",
            r#"Read {"file_path":"wp-content/plugins/site/site.css"}"#.into(),
        );
        say("d", "user", "Yes, start that".into());
        say(
            "d",
            "assistant",
            "Starting the Swedish translation of the article page.".into(),
        );
        say(
            "d",
            "call",
            r#"Edit {"file_path":"wp-content/plugins/site/vaula-site.php"}"#.into(),
        );
        say(
            "c",
            "user",
            "Why does the Swedish article page lose its category?".into(),
        );
        say("c", "call", "shell {\"command\":[\"bash\",\"-lc\",\"sed -n 1,80p wp-content/plugins/site/articles.php\"]}".into());
        say("e", "user", "Translate a Swedish menu".into());
        say(
            "e",
            "call",
            r#"Edit {"file_path":"wp-content/plugins/site/site.css"}"#.into(),
        );
        say("f", "user", "Check Swedish article copy".into());
        say(
            "f",
            "call",
            r#"Read {"file_path":"wp-content/plugins/site/site.css"}"#.into(),
        );
        tx.commit().unwrap();
        assert!(
            places(&db, project.path(), "article menu")
                .unwrap()
                .summary
                .is_empty()
        );
        let found = places(&db, project.path(), "swedish article").unwrap();
        assert_eq!(
            found.familiar.as_deref(),
            Some("wp-content/plugins/site/articles.php")
        );
        assert_eq!(
            found.summary,
            "Earlier tasks about this worked in (4 tasks):\n  \
             wp-content/plugins/site/articles.php  edited in 1, read in 1\n  \
             wp-content/plugins/site/vaula-site.php  edited in 1, read in 1\n"
        );
        assert_eq!(
            places(&db, project.path(), "unrelated words")
                .unwrap()
                .summary,
            ""
        );
    }

    #[test]
    fn recent_sessions_show_the_opening_request_once_and_keep_the_tail() {
        let project = tempfile::tempdir().unwrap();
        let mut db = memory::database(project.path()).unwrap();
        schema(&db).unwrap();
        let tx = db.transaction().unwrap();
        let request = format!("{}keep the boundary", "detail ".repeat(65));
        let add = |role, text: &str| {
            insert(&tx, "agent", "claude", "s1", "2026-01-01", role, text).unwrap();
        };
        add("user", &request);
        add("assistant", "Started");
        let short = sessions(&tx).unwrap();
        assert_eq!(short.matches("#1 ").count(), 1);
        assert!(short.contains(&format!("began: {request}")));
        assert!(short.contains("#2 assistant: Started"));

        add("user", "Second request");
        add("assistant", "Working");
        add("summary", "Remaining work");
        let long = sessions(&tx).unwrap();
        assert!(long.contains("#1 began:") && !long.contains("keep the boundary"));
        assert!(!long.contains("#2 "));
        assert!(long.contains("#3 user: Second request"));
        assert!(long.contains("#4 assistant: Working"));
        assert!(long.contains("#5 summary: Remaining work"));
    }

    #[test]
    fn recent_messages_come_first_and_the_historys_own_answers_never() {
        let project = tempfile::tempdir().unwrap();
        let mut db = memory::database(project.path()).unwrap();
        schema(&db).unwrap();
        let tx = db.transaction().unwrap();
        let add = |time: &str, role: &str, text: &str| {
            insert(&tx, "s", "codex", "s1", time, role, text).unwrap();
        };
        add(
            "2026-12-05 10:00",
            "assistant",
            "Surface cleanup of the old renderer",
        );
        add(
            "2026-12-15 10:00",
            "assistant",
            "Surface cleanup of the new renderer",
        );
        add("2026-12-04 10:00", "user", "quagga quagga quagga");
        add(
            "2026-12-15 11:00",
            "call",
            r#"map {"arguments":{"operation": "history", "target": "Surface cleanup"}}"#,
        );
        let passing = format!("a quagga {}", "among many other words ".repeat(20));
        add("2026-12-15 10:00", "user", &passing);
        // As Claude Code and Codex record the answers.
        for answer in [
            format!("{FOUND} Read one\n  #1 codex: [Surface] [cleanup]"),
            format!("{{\"content\":[{{\"type\":\"text\",\"text\":\"{FOUND} Surface cleanup"),
            "#12  2026-12-05 10:00  codex session s1  user:\nSurface cleanup".to_owned(),
            format!("{NOTHING} Surface cleanup. That does not prove"),
        ] {
            add("2026-12-15 11:00", "result", &answer);
        }
        // Code that only contains the words is a result like any other.
        add(
            "2026-12-01 10:00",
            "result",
            &format!("  let s = \"{FOUND} Surface\";"),
        );
        tx.commit().unwrap();
        let found = search(project.path(), "Surface cleanup").unwrap();
        let place = |text: &str| {
            found
                .find(text)
                .unwrap_or_else(|| panic!("{text}: {found}"))
        };
        assert!(place("new renderer") < place("old renderer"), "{found}");
        assert!(!found.contains("call:"), "{found}");
        let filtered = search(
            project.path(),
            "Surface agent=codex session=s since=2026-12-14 role=assistant",
        )
        .unwrap();
        assert!(
            filtered.contains("new renderer") && !filtered.contains("old renderer"),
            "{filtered}"
        );
        assert!(
            search(project.path(), "Surface agent=claude")
                .unwrap()
                .starts_with(NOTHING)
        );
        assert_eq!(found.matches("result:").count(), 1, "{found}");
        // A clearly better match still comes before a newer one.
        let found = search(project.path(), "quagga").unwrap();
        assert!(
            found.find("2026-12-04") < found.find("2026-12-15"),
            "{found}"
        );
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
            line(serde_json::json!({"type":"user","sessionId":"s1","timestamp":"2026-12-05T10:00:07Z",
                "message":{"role":"user","content":"<task-notification>\n<summary>Build zebra finished</summary>"}})),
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
        // Codex's review of its own actions repeats the conversation as the user's words.
        let review = |name: &str| {
            let path = day.join(format!("rollout-2026-12-05T13-00-00-{name}.jsonl"));
            let text = [
                event(
                    "session_meta",
                    serde_json::json!({"cwd":project.path(), "thread_source":"guardian_review",
                    "source":{"subagent":{"other":"guardian"}}}),
                ),
                say("user", "input_text", "Reviewed: rename the quagga module"),
            ]
            .concat();
            std::fs::write(&path, &text).unwrap();
            (path.to_string_lossy().into_owned(), text.len() as i64)
        };
        review("1111");
        // One that was kept before reviews were told apart is dropped.
        let (kept, length) = review("2222");
        {
            let mut db = memory::database(project.path()).unwrap();
            schema(&db).unwrap();
            let tx = db.transaction().unwrap();
            insert(&tx, &kept, "codex", "2222", "", "user", "Reviewed quagga").unwrap();
            // Recorded as the user's words before these were told apart.
            let notice = "<task-notification> Tests of zebra finished";
            insert(&tx, "", "siecode", "3333", "", "user", notice).unwrap();
            tx.execute(
                "INSERT INTO history_sources VALUES (?1, ?2)",
                params![kept, length],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        // SAFETY: tests that read CLAUDE_CONFIG_DIR and CODEX_HOME are only this one.
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", config.path()) };
        unsafe { std::env::set_var("CODEX_HOME", &codex) };
        let found = search(project.path(), "quagga").unwrap();
        assert!(found.contains("codex"), "{found}");
        assert!(found.contains("Rename the [quagga] module"), "{found}");
        assert!(found.contains("rg [quagga]"), "{found}");
        assert!(found.contains("Renamed [quagga] to okapi"), "{found}");
        for absent in [
            "Another project",
            "environment_context",
            "You are Codex",
            "Reviewed",
        ] {
            assert!(!found.contains(absent), "{absent}: {found}");
        }
        let found = search(project.path(), "striped").unwrap();
        assert!(
            found.contains("result: fn zebra() { panic!(\"[striped]\") }"),
            "{found}"
        );
        assert!(!search(project.path(), "hidden").unwrap().contains('#'));
        // The end of a background task is recorded as a message of the user's, but isn't one.
        let found = search(project.path(), "role=user zebra").unwrap();
        assert!(found.contains("Fix the [zebra] parser crash"), "{found}");
        assert!(!found.contains("finished"), "{found}");
        let found = search(project.path(), "role=notice finished").unwrap();
        assert!(found.contains("Build zebra"), "{found}");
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
