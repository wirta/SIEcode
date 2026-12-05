//! Persistent working memory of the local agent. The active window is append-only
//! until a real token threshold; every message and tool observation stays in the
//! archive and remains addressable after compaction.
use crate::{file_review, memory};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const IMAGE_TOKENS: usize = 11_000;

/// Wire messages that must stay together, such as a tool call and its results.
struct Turn {
    kind: String,
    messages: Vec<Value>,
}

pub struct Journal {
    db: Connection,
    project: PathBuf,
    task: String,
    turns: Vec<Turn>,
    last_id: i64,
    ratio: f64,
}

pub struct Budget {
    pub tokens: usize,
    pub compact_percent: usize,
    /// Fixed cost of the tool definitions sent with every request.
    pub overhead: usize,
}

pub struct Window {
    pub messages: Vec<Value>,
    pub tokens: usize,
    pub compacted: bool,
}

/// One archived step of a conversation, oldest first.
#[cfg(windows)]
pub struct Archived {
    pub id: i64,
    pub kind: String,
    pub messages: Vec<Value>,
}

#[cfg(windows)]
pub fn archived(
    project: &Path,
    task: &str,
    before: i64,
    limit: usize,
) -> Result<Vec<Archived>, String> {
    let db = memory::database(project)?;
    create_tables(&db)?;
    let mut statement = db
        .prepare(
            "SELECT id, kind, messages FROM agent_archive
             WHERE task = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
        )
        .map_err(error)?;
    let mut rows = statement
        .query_map(params![task, before, limit as i64], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?))
        })
        .map_err(error)?
        .map(|row| {
            let (id, kind, messages) = row.map_err(error)?;
            Ok(Archived {
                id,
                kind,
                messages: serde_json::from_str(&messages).map_err(error)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    rows.reverse();
    Ok(rows)
}

fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_window(
            id INTEGER PRIMARY KEY AUTOINCREMENT, task TEXT NOT NULL,
            kind TEXT NOT NULL, messages TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS agent_window_idx ON agent_window(task, id);
        CREATE TABLE IF NOT EXISTS agent_archive(
            id INTEGER PRIMARY KEY, task TEXT NOT NULL,
            kind TEXT NOT NULL, messages TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS agent_archive_idx ON agent_archive(task, id);
        CREATE TABLE IF NOT EXISTS agent_entries(
            id INTEGER PRIMARY KEY, task TEXT NOT NULL, step INTEGER NOT NULL,
            kind TEXT NOT NULL, action TEXT NOT NULL, reference TEXT NOT NULL,
            summary TEXT NOT NULL, payload TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS agent_entries_idx ON agent_entries(task, id);
        CREATE TABLE IF NOT EXISTS agent_pins(
            id INTEGER PRIMARY KEY, task TEXT NOT NULL, content TEXT NOT NULL,
            source INTEGER);
        CREATE TABLE IF NOT EXISTS agent_notes(
            id INTEGER PRIMARY KEY, content TEXT NOT NULL);",
    )
    .map_err(error)
}

impl Journal {
    pub fn open(project: &Path, task: &str, seed_bytes: usize) -> Result<Self, String> {
        let db = memory::database(project)?;
        create_tables(&db)?;
        let mut journal = Self {
            db,
            project: project.into(),
            task: task.into(),
            turns: Vec::new(),
            last_id: 0,
            ratio: 1.0,
        };
        journal.load()?;
        if journal.turns.is_empty() {
            // Conversations from before the journal continue from their saved messages.
            for message in memory::context(project, task, seed_bytes)?.messages {
                let kind = message["role"].as_str().unwrap_or("user").to_owned();
                journal.append(&kind, vec![message])?;
            }
        }
        Ok(journal)
    }

    fn load(&mut self) -> Result<(), String> {
        let mut statement = self
            .db
            .prepare("SELECT id, kind, messages FROM agent_window WHERE task = ?1 ORDER BY id")
            .map_err(error)?;
        let rows = statement
            .query_map([&self.task], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(error)?;
        for row in rows {
            let (id, kind, messages) = row.map_err(error)?;
            self.last_id = id;
            self.turns.push(Turn {
                kind,
                messages: serde_json::from_str(&messages).map_err(error)?,
            });
        }
        Ok(())
    }

    pub fn append(&mut self, kind: &str, messages: Vec<Value>) -> Result<(), String> {
        let archived: Vec<Value> = messages.iter().map(without_images).collect();
        let tx = self.db.transaction().map_err(error)?;
        check_unchanged(&tx, &self.task, self.last_id)?;
        tx.execute(
            "INSERT INTO agent_archive(task, kind, messages) VALUES (?1, ?2, ?3)",
            params![self.task, kind, json!(archived).to_string()],
        )
        .map_err(error)?;
        tx.execute(
            "INSERT INTO agent_window(task, kind, messages) VALUES (?1, ?2, ?3)",
            params![self.task, kind, json!(messages).to_string()],
        )
        .map_err(error)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(error)?;
        self.last_id = id;
        self.turns.push(Turn {
            kind: kind.into(),
            messages,
        });
        Ok(())
    }

    pub fn window(&mut self, system: &str, budget: &Budget) -> Result<Window, String> {
        let trigger = budget.tokens * budget.compact_percent / 100;
        let mut tokens = self.count(system, budget);
        let compacted = tokens >= trigger;
        if compacted {
            self.compact(system, budget)?;
            tokens = self.count(system, budget);
        }
        if tokens > budget.tokens {
            return Err(format!(
                "The conversation needs about {tokens} tokens but the prompt budget is {}. Increase the budget or start a new conversation.",
                budget.tokens
            ));
        }
        let mut messages = vec![json!({"role":"system", "content":system})];
        messages.extend(
            self.turns
                .iter()
                .flat_map(|turn| turn.messages.iter().cloned()),
        );
        Ok(Window {
            messages,
            tokens,
            compacted,
        })
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn compactions(&self) -> Result<usize, String> {
        self.db
            .query_row(
                "SELECT COUNT(*) FROM agent_archive WHERE task = ?1 AND kind = 'compaction'",
                [&self.task],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count as usize)
            .map_err(error)
    }

    /// An interrupted task ends in a request or a tool result instead of an answer.
    pub fn unfinished(&self) -> bool {
        self.turns
            .last()
            .is_some_and(|turn| turn.kind != "assistant")
    }

    /// Correct the estimate when the server reports a larger prompt than expected.
    pub fn observe_usage(&mut self, actual: usize, estimate: usize) {
        if actual > estimate && estimate > 0 {
            self.ratio = (self.ratio * actual as f64 / estimate as f64 * 1.05).min(8.0);
        }
    }

    fn count(&self, system: &str, budget: &Budget) -> usize {
        let text = approx_tokens(system) + self.turns.iter().map(turn_tokens).sum::<usize>();
        ((text + budget.overhead + 40) as f64 * self.ratio) as usize
    }

    fn compact(&mut self, system: &str, budget: &Budget) -> Result<(), String> {
        let target = budget.tokens * 58 / 100;
        let latest = self.turns.iter().rposition(|turn| turn.kind == "user");
        let mut actions = self.recent(12)?;
        let mut files: Vec<String> = file_review::pending_files(&self.project)?
            .into_iter()
            .map(|file| file.path)
            .take(20)
            .collect();
        let mut pins = self.pins()?;
        let verification = self.verification()?;
        let old = std::mem::take(&mut self.turns);
        let summary = |actions: &[Value], files: &[String], pins: &[Value]| Turn {
            kind: "compaction".into(),
            messages: vec![json!({"role":"user", "content":json!({
                "type":"SIE_COMPACTION",
                "notice":"Older turns are archived. Use history_search and history_get for exact conversation, memory_search and memory_get for tool evidence. Read current source before relying on old evidence.",
                "completed_actions":actions, "changed_files":files,
                "pinned_constraints":pins, "verification":verification,
            }).to_string()})],
        };
        let fixed = approx_tokens(system) + budget.overhead + 40;
        let fits = |tokens: usize| ((fixed + tokens) as f64 * self.ratio) as usize <= target;
        let request = latest.map_or(0, |index| turn_tokens(&old[index]));
        let mut head = summary(&actions, &files, &pins);
        while !fits(turn_tokens(&head) + request) {
            if !actions.is_empty() {
                actions.remove(0);
            } else if !files.is_empty() {
                files.remove(0);
            } else if !pins.is_empty() {
                pins.remove(0);
            } else {
                break;
            }
            head = summary(&actions, &files, &pins);
        }
        // Keep the newest contiguous turns that fit, never half of an exchange.
        let mut used = turn_tokens(&head) + request;
        let first = latest.map_or(0, |index| index + 1);
        let mut keep = old.len();
        while keep > first && old[keep - 1].kind != "compaction" {
            let size = turn_tokens(&old[keep - 1]);
            if !fits(used + size) {
                break;
            }
            used += size;
            keep -= 1;
        }
        let mut turns = vec![head];
        for (index, turn) in old.into_iter().enumerate() {
            if Some(index) == latest || index >= keep {
                turns.push(turn);
            }
        }
        let tx = self.db.transaction().map_err(error)?;
        check_unchanged(&tx, &self.task, self.last_id)?;
        tx.execute("DELETE FROM agent_window WHERE task = ?1", [&self.task])
            .map_err(error)?;
        for turn in &turns {
            tx.execute(
                "INSERT INTO agent_window(task, kind, messages) VALUES (?1, ?2, ?3)",
                params![self.task, turn.kind, json!(turn.messages).to_string()],
            )
            .map_err(error)?;
        }
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO agent_archive(task, kind, messages) VALUES (?1, 'compaction', '[]')",
            [&self.task],
        )
        .map_err(error)?;
        tx.commit().map_err(error)?;
        self.last_id = id;
        self.turns = turns;
        Ok(())
    }

    pub fn record(
        &self,
        step: usize,
        action: &str,
        reference: &str,
        result: &Value,
    ) -> Result<i64, String> {
        let failed = result.get("error").is_some();
        let kind = match action {
            _ if failed => "error",
            "edit" | "write" if result["changed"] == true => "edit",
            "run" => "test",
            _ => "tool_result",
        };
        let outcome = match action {
            _ if failed => "failed".into(),
            "run" => format!("exit {}", result["exit_code"]),
            "edit" | "write" if result["changed"] != true => "unchanged".into(),
            _ => "ok".into(),
        };
        let reference: String = reference.chars().take(300).collect();
        self.db
            .execute(
                "INSERT INTO agent_entries(task, step, kind, action, reference, summary, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    self.task,
                    step as i64,
                    kind,
                    action,
                    reference,
                    format!("{action} {reference}: {outcome}"),
                    result.to_string()
                ],
            )
            .map_err(error)?;
        Ok(self.db.last_insert_rowid())
    }

    fn recent(&self, limit: usize) -> Result<Vec<Value>, String> {
        let mut entries = self.entries(
            "SELECT id, step, kind, summary, '' FROM agent_entries
             WHERE task = ?1 ORDER BY id DESC LIMIT ?2",
            limit,
        )?;
        entries.reverse();
        Ok(entries.into_iter().map(|(value, _)| value).collect())
    }

    fn entries(&self, sql: &str, limit: usize) -> Result<Vec<(Value, String)>, String> {
        let mut statement = self.db.prepare(sql).map_err(error)?;
        statement
            .query_map(params![self.task, limit as i64], |row| {
                Ok((
                    json!({
                        "memory_id":row.get::<_, i64>(0)?, "step":row.get::<_, i64>(1)?,
                        "kind":row.get::<_, String>(2)?, "summary":row.get::<_, String>(3)?
                    }),
                    row.get(4)?,
                ))
            })
            .map_err(error)?
            .collect::<Result<_, _>>()
            .map_err(error)
    }

    /// A command result only counts for the source it ran against.
    fn verification(&self) -> Result<Value, String> {
        let last = |kind: &str| {
            self.db
                .query_row(
                    "SELECT id, summary, payload FROM agent_entries
                     WHERE task = ?1 AND kind = ?2 ORDER BY id DESC LIMIT 1",
                    params![self.task, kind],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(error)
        };
        let edit = last("edit")?;
        let test = last("test")?;
        let current = match (&edit, &test) {
            (Some(edit), Some(test)) => test.0 > edit.0,
            (None, Some(_)) => true,
            _ => false,
        };
        let passed = test.as_ref().is_some_and(|(_, _, payload)| {
            serde_json::from_str::<Value>(payload).is_ok_and(|value| value["exit_code"] == 0)
        });
        let status = match (current, passed) {
            (true, true) => "last_command_passed",
            (true, false) => "last_command_failed",
            _ => "unverified",
        };
        Ok(json!({
            "status":status,
            "latest_edit":edit.map(|(id, summary, _)| json!({"memory_id":id, "summary":summary})),
            "latest_command":test.map(|(id, summary, _)| json!({"memory_id":id, "summary":summary})),
        }))
    }

    pub fn memory_search(&self, query: &str) -> Result<Value, String> {
        let terms = terms(query);
        let entries = self.entries(
            "SELECT id, step, kind, summary, substr(payload, 1, 6000) FROM agent_entries
             WHERE task = ?1 ORDER BY id DESC LIMIT ?2",
            8000,
        )?;
        let mut scored: Vec<_> = entries
            .into_iter()
            .filter_map(|(value, payload)| {
                let score = score(&terms, &format!("{} {payload}", value["summary"]));
                (score > 0).then_some((score, value))
            })
            .collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        Ok(scored.into_iter().take(8).map(|(_, value)| value).collect())
    }

    pub fn memory_get(&self, id: i64, start: usize, max: usize) -> Result<Value, String> {
        let (action, reference, payload): (String, String, String) = self
            .db
            .query_row(
                "SELECT action, reference, payload FROM agent_entries WHERE task = ?1 AND id = ?2",
                params![self.task, id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(error)?
            .ok_or("Memory entry not found in this conversation")?;
        let (chunk, next) = slice(&payload, start, max.clamp(100, 12_000));
        Ok(json!({
            "memory_id":id, "action":action, "reference":reference, "offset":start,
            "chunk":chunk, "next_offset":next
        }))
    }

    pub fn history_search(&self, query: &str) -> Result<Value, String> {
        let terms = terms(query);
        let mut statement = self
            .db
            .prepare(
                "SELECT id, kind, messages FROM agent_archive
                 WHERE task = ?1 AND kind != 'compaction' ORDER BY id DESC LIMIT 8000",
            )
            .map_err(error)?;
        let rows = statement
            .query_map([&self.task], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(error)?;
        let mut scored = Vec::new();
        for row in rows {
            let (id, kind, messages) = row.map_err(error)?;
            let text = readable(&messages);
            let score = score(&terms, &text);
            if score > 0 {
                let preview: String = text.chars().take(700).collect();
                scored.push((score, json!({"id":id, "kind":kind, "preview":preview})));
            }
        }
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        if scored.is_empty() {
            // Other conversations and the Python archive remain searchable as excerpts.
            return Ok(
                json!({"matches":[], "other_conversations":memory::history(&self.project, query)?}),
            );
        }
        Ok(
            json!({"matches":scored.into_iter().take(12).map(|(_, value)| value).collect::<Vec<_>>()}),
        )
    }

    pub fn history_get(&self, id: i64, offset: usize) -> Result<Value, String> {
        let (kind, messages): (String, String) = self
            .db
            .query_row(
                "SELECT kind, messages FROM agent_archive WHERE task = ?1 AND id = ?2",
                params![self.task, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(error)?
            .ok_or("Archived message not found. Use an ID returned by history_search.")?;
        let (content, next) = slice(&readable(&messages), offset, 12_000);
        Ok(json!({"kind":kind, "content":content, "next_offset":next}))
    }

    pub fn pin(&self, text: &str, source: Option<i64>) -> Result<Value, String> {
        if text.trim().is_empty() || text.len() > 16_000 {
            return Err("A pin must contain between 1 and 16,000 bytes".into());
        }
        if let Some(source) = source {
            self.memory_get(source, 0, 100)?;
        }
        self.db
            .execute(
                "INSERT INTO agent_pins(task, content, source) VALUES (?1, ?2, ?3)",
                params![self.task, text, source],
            )
            .map_err(error)?;
        Ok(json!({"saved":true, "note":"Agent-supplied assertion, not automatically verified"}))
    }

    fn pins(&self) -> Result<Vec<Value>, String> {
        let mut statement = self
            .db
            .prepare("SELECT content, source FROM agent_pins WHERE task = ?1 ORDER BY id")
            .map_err(error)?;
        statement
            .query_map([&self.task], |row| {
                Ok(json!({
                    "text":row.get::<_, String>(0)?,
                    "source_memory_id":row.get::<_, Option<i64>>(1)?
                }))
            })
            .map_err(error)?
            .collect::<Result<_, _>>()
            .map_err(error)
    }

    pub fn remember(&self, text: &str) -> Result<Value, String> {
        if text.trim().is_empty() {
            return Err("A note cannot be empty".into());
        }
        let text: String = text.chars().take(2500).collect();
        self.db
            .execute("INSERT INTO agent_notes(content) VALUES (?1)", [text])
            .map_err(error)?;
        Ok(json!({"saved":true}))
    }

    pub fn recall(&self, query: &str) -> Result<Value, String> {
        let terms = terms(query);
        let mut statement = self
            .db
            .prepare("SELECT content FROM agent_notes ORDER BY id DESC LIMIT 2000")
            .map_err(error)?;
        let notes = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(error)?;
        let notes: Vec<_> = notes
            .into_iter()
            .filter(|note| score(&terms, note) > 0)
            .take(12)
            .collect();
        let pins: Vec<_> = self
            .pins()?
            .into_iter()
            .filter(|pin| score(&terms, pin["text"].as_str().unwrap_or_default()) > 0)
            .take(12)
            .collect();
        Ok(json!({"notes":notes, "pins":pins}))
    }
}

fn check_unchanged(db: &Connection, task: &str, last: i64) -> Result<(), String> {
    let current: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(id), 0) FROM agent_window WHERE task = ?1",
            [task],
            |row| row.get(0),
        )
        .map_err(error)?;
    if current == last {
        Ok(())
    } else {
        Err("This conversation changed in another SIECode process. Send the request again.".into())
    }
}

pub fn approx_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(3)
}

fn turn_tokens(turn: &Turn) -> usize {
    turn.messages
        .iter()
        .map(|message| {
            let images = message["content"].as_array().map_or(0, |parts| {
                parts
                    .iter()
                    .filter(|part| part["type"] == "image_url")
                    .count()
            });
            let text = if images == 0 {
                message.to_string()
            } else {
                without_images(message).to_string()
            };
            approx_tokens(&text) + images * IMAGE_TOKENS
        })
        .sum()
}

fn without_images(message: &Value) -> Value {
    let mut message = message.clone();
    if let Some(parts) = message["content"].as_array_mut() {
        for part in parts {
            if part["type"] == "image_url" {
                *part = json!({"type":"text", "text":"[attached image]"});
            }
        }
    }
    message
}

pub(crate) fn readable(messages: &str) -> String {
    let messages: Vec<Value> = serde_json::from_str(messages).unwrap_or_default();
    messages
        .iter()
        .map(|message| {
            let mut text = match &message["content"] {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            if let Some(calls) = message.get("tool_calls") {
                text.push_str(&calls.to_string());
            }
            format!("{}: {text}", message["role"].as_str().unwrap_or_default())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn terms(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .filter(|term| !term.is_empty())
        .take(16)
        .map(str::to_owned)
        .collect()
}

fn score(terms: &[String], text: &str) -> usize {
    let text = text.to_lowercase();
    terms.iter().filter(|term| text.contains(*term)).count()
}

/// A character range and the offset that continues it.
pub fn slice(text: &str, start: usize, max: usize) -> (String, Option<usize>) {
    let mut rest = text.chars().skip(start);
    let chunk: String = rest.by_ref().take(max).collect();
    let next = rest.next().map(|_| start + max);
    (chunk, next)
}

fn error(message: impl std::fmt::Display) -> String {
    format!("Agent journal: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compaction_keeps_request_pairs_and_archive() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().canonicalize().unwrap();
        let budget = Budget {
            tokens: 4000,
            compact_percent: 75,
            overhead: 100,
        };
        let mut journal = Journal::open(&project, "local:t", 1000).unwrap();
        let say = |role: &str, text: &str| vec![json!({"role":role, "content":text})];
        journal.append("user", say("user", "old")).unwrap();
        journal
            .append("assistant", say("assistant", "old answer"))
            .unwrap();
        journal.append("user", say("user", "latest")).unwrap();
        journal.pin("Keep the API.", None).unwrap();
        let mut compactions = 0;
        let mut messages = Vec::new();
        for index in 0..25 {
            let id = format!("c{index}");
            let result = json!({"path":"a.rs", "lines":"x"});
            journal.record(index, "read", "a.rs", &result).unwrap();
            journal
                .append(
                    "exchange",
                    vec![
                        json!({"role":"assistant", "content":null, "tool_calls":[{"id":id}]}),
                        json!({"role":"tool", "tool_call_id":id, "content":"x".repeat(1800)}),
                    ],
                )
                .unwrap();
            let window = journal.window("system", &budget).unwrap();
            compactions += usize::from(window.compacted);
            messages = window.messages;
        }
        assert!(compactions > 1, "{compactions}");
        let latest = messages.iter().filter(|m| m["content"] == "latest").count();
        assert_eq!(latest, 1);
        assert!(json!(messages).to_string().contains("Keep the API."));
        for (index, message) in messages.iter().enumerate() {
            if message["role"] == "tool" {
                assert_eq!(
                    message["tool_call_id"],
                    messages[index - 1]["tool_calls"][0]["id"]
                );
            }
        }
        // The dropped beginning is still exact in the archive, also after reopening.
        let journal = Journal::open(&project, "local:t", 1000).unwrap();
        let found = journal.history_search("old answer").unwrap();
        let id = found["matches"][0]["id"].as_i64().unwrap();
        assert!(
            journal.history_get(id, 0).unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("old answer")
        );
        assert_eq!(
            journal
                .memory_search("read a.rs")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            8
        );
    }

    #[test]
    fn a_passing_command_is_stale_after_an_edit() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().canonicalize().unwrap();
        let journal = Journal::open(&project, "", 1000).unwrap();
        assert_eq!(journal.verification().unwrap()["status"], "unverified");
        journal
            .record(1, "edit", "a", &json!({"changed":true}))
            .unwrap();
        journal
            .record(2, "run", "test", &json!({"exit_code":0}))
            .unwrap();
        assert_eq!(
            journal.verification().unwrap()["status"],
            "last_command_passed"
        );
        journal
            .record(3, "edit", "a", &json!({"changed":true}))
            .unwrap();
        assert_eq!(journal.verification().unwrap()["status"], "unverified");
    }
}
