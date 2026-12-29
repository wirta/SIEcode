// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What agents have learned about the project: facts with their evidence, their source and
//! whether they still hold.
//!
//! The parsed map knows only what code says about itself. A fact is what an agent established
//! by work, in any file or outside the files: where data lives, how a feature flows, a
//! convention, a pitfall, the state of a long task. As in SIE, a fact keeps its evidence. Here
//! that is the cited lines and a digest of their text, so a fact whose lines change is reported
//! as needing a check instead of being trusted or silently dropped. Lines that only moved are
//! found again. Facts are primary data in the project's memory database, not part of the index
//! that is rebuilt.
use crate::file_review;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::Path;

/// Places cited by one fact that are kept as its evidence.
const MAX_EVIDENCE: usize = 8;
/// Facts in one answer.
const MAX_SHOWN: usize = 8;
const MAX_SUBJECT: usize = 200;
const MAX_FACT: usize = 4_000;

/// A cited place: a file's lines, or the whole file when `first` is zero.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    path: String,
    first: usize,
    last: usize,
}

/// Whether a fact's evidence still says what it said when the fact was learned.
#[derive(Debug, PartialEq)]
enum State {
    /// Nothing was cited, so nothing can be checked.
    Unchecked,
    Current,
    /// These places have changed or are gone.
    Changed(Vec<String>),
}

pub struct Fact {
    pub id: i64,
    pub subject: String,
    pub text: String,
    pub source: String,
    pub learned: String,
    state: State,
    /// The files its evidence cites.
    pub files: Vec<String>,
}

impl Fact {
    fn observation(&self) -> bool {
        self.text.starts_with("Measured:") || self.text.starts_with("Tested:")
    }

    /// Whether some of its evidence changed since it was learned, so it needs checking.
    pub fn changed(&self) -> bool {
        matches!(self.state, State::Changed(_))
    }
}

/// A separate opt-in experiment. Never insert note text into instructions.
pub fn turn_hint(project: &Path, prompt: &str) -> Option<String> {
    if std::env::var("SIECODE_NOTE_HINTS").as_deref() != Ok("1")
        || std::env::var_os("SIECODE_NO_MAP").is_some()
    {
        return None;
    }
    reminder(project, prompt)
}

/// Keep note contents out of instructions. The agent retrieves them as data.
pub fn reminder(project: &Path, prompt: &str) -> Option<String> {
    if prompt.trim_start().starts_with('/') {
        return None;
    }
    let db = crate::memory::database(project).ok()?;
    let ids = matching(&db, prompt, true).ok()?;
    if ids.is_empty() {
        return None;
    }
    let target = ids
        .iter()
        .take(3)
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(" ");
    Some(format!(
        "Related project notes: use map notes with target \"{target}\" before investigating. Check evidence and scope. Inferences are hypotheses."
    ))
}

/// Explicit searches accept short names too. For unsolicited reminders avoid
/// common prose, but allow specific terms in the body as well as the subject.
fn matching(db: &Connection, words: &str, proactive: bool) -> Result<Vec<i64>, String> {
    const COMMON: &[&str] = &[
        "and", "the", "for", "from", "with", "that", "this", "what", "how", "can", "you", "please",
        "check", "run", "use", "when", "make", "why", "are", "was", "has", "should", "our", "have",
        "does", "about", "into", "not", "which", "where", "will", "project", "code", "test",
        "tests", "file", "files", "fix", "new", "old", "change", "changes", "work", "find", "need",
        "using", "before", "after", "current", "now", "same", "only", "first", "last", "measured",
        "tested", "inferred", "recheck", "would", "could", "there", "your", "these", "then",
        "than",
    ];
    let mut terms = Vec::new();
    let mut identifiers = Vec::new();
    for word in words
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty() && s.len() <= 96)
        .take(128)
    {
        let term = word.to_lowercase();
        if proactive
            && (term.len() < 3
                || COMMON.contains(&term.as_str())
                || !term.chars().any(char::is_alphabetic))
        {
            continue;
        }
        if word.contains('_') || word.chars().filter(|c| c.is_uppercase()).count() >= 2 {
            identifiers.push(term.clone());
        }
        if !terms.contains(&term) {
            terms.push(term);
        }
        if terms.len() == 32 {
            break;
        }
    }
    if terms.is_empty() {
        return Ok(vec![]);
    }
    let mut statement = db
        .prepare(
            "SELECT t.rowid, f.subject, f.fact FROM learned_text t JOIN learned_facts f ON f.id=t.rowid
         WHERE learned_text MATCH ?1 AND f.forgotten IS NULL
         ORDER BY bm25(learned_text, 4.0, 1.0), t.rowid DESC LIMIT ?2",
        )
        .map_err(error)?;
    let query = terms
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    let mut rows = statement.query(params![query, MAX_SHOWN]).map_err(error)?;
    let mut matching = Vec::new();
    while let Some(row) = rows.next().map_err(error)? {
        if proactive {
            let subject: String = row.get(1).map_err(error)?;
            let body: String = row.get(2).map_err(error)?;
            let matches = |s: &str| {
                s.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .map(str::to_lowercase)
                    .filter(|s| terms.contains(s))
                    .collect::<std::collections::HashSet<_>>()
            };
            let title = matches(&subject);
            let evidence = matches(&body);
            if !identifiers
                .iter()
                .any(|id| title.contains(id) || evidence.contains(id))
                && (title.is_empty() || title.union(&evidence).count() < 2)
            {
                continue;
            }
        }
        matching.push(row.get(0).map_err(error)?);
    }
    Ok(matching)
}

fn schema(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS learned_facts(
            id INTEGER PRIMARY KEY,
            subject TEXT NOT NULL,
            fact TEXT NOT NULL,
            source TEXT NOT NULL,
            learned TEXT NOT NULL DEFAULT (datetime('now')),
            forgotten TEXT
         );
         CREATE TABLE IF NOT EXISTS fact_evidence(
            fact INTEGER NOT NULL REFERENCES learned_facts(id),
            path TEXT NOT NULL,
            first INTEGER NOT NULL,
            last INTEGER NOT NULL,
            digest TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS fact_evidence_path ON fact_evidence(path);
         CREATE VIRTUAL TABLE IF NOT EXISTS learned_text USING fts5(subject, fact);",
    )
    .map_err(error)
}

fn error(error: rusqlite::Error) -> String {
    format!("Learned facts: {error}")
}

/// Record a fact. The places it cites as `file:line`, `file:first-last` or a file name become
/// its evidence.
pub fn learn(
    db: &Connection,
    project: &Path,
    subject: &str,
    text: &str,
    source: &str,
) -> Result<String, String> {
    let (subject, text) = (subject.trim(), text.trim());
    if subject.is_empty() || text.is_empty() {
        return Err("learn needs target, what the fact is about, and to, the fact itself".into());
    }
    if subject.chars().count() > MAX_SUBJECT || text.chars().count() > MAX_FACT {
        return Err(format!(
            "Keep a fact short: target up to {MAX_SUBJECT} characters, to up to {MAX_FACT}."
        ));
    }
    schema(db)?;
    let places = cited(project, text);
    let mut evidence = Vec::new();
    for place in &places {
        if let Some(digest) = digest(project, place) {
            evidence.push((place, digest));
        }
    }
    let tx = db.unchecked_transaction().map_err(error)?;
    tx.execute(
        "INSERT INTO learned_facts(subject, fact, source) VALUES (?1, ?2, ?3)",
        params![subject, text, source],
    )
    .map_err(error)?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO learned_text(rowid, subject, fact) VALUES (?1, ?2, ?3)",
        params![id, subject, text],
    )
    .map_err(error)?;
    for (place, digest) in &evidence {
        tx.execute(
            "INSERT INTO fact_evidence(fact, path, first, last, digest) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, place.path, place.first, place.last, digest],
        )
        .map_err(error)?;
    }
    // A shared topic is a reason to compare claims, not proof of a conflict.
    let previous: Vec<i64> = tx
        .prepare(
            "SELECT id FROM learned_facts WHERE subject = ?1 COLLATE NOCASE
         AND forgotten IS NULL AND id <> ?2 AND fact <> ?3 ORDER BY id DESC LIMIT 3",
        )
        .and_then(|mut s| {
            s.query_map(params![subject, id, text], |r| r.get(0))?
                .collect()
        })
        .map_err(error)?;
    let related = facts(&tx, project, &previous)?;
    tx.commit().map_err(error)?;
    let cited = evidence
        .iter()
        .map(|(place, _)| show(place))
        .collect::<Vec<_>>()
        .join(", ");
    let mut reply = match cited.as_str() {
        "" => format!(
            "Learned #{id}. It cites no project file, so it cannot be checked when files change; \
             cite places as file:line where they exist."
        ),
        cited => format!("Learned #{id}, with evidence {cited}."),
    };
    if !related.is_empty() {
        reply.push_str("\nOther notes on this topic follow. If they disagree, verify which still holds before relying on either.\n");
        reply.push_str(&describe(&related));
    }
    Ok(reply)
}

/// Put a fact away that turned out wrong or no longer holds. It is kept, but not shown.
pub fn forget(db: &Connection, target: &str, reason: &str) -> Result<String, String> {
    schema(db)?;
    let id: i64 = target
        .trim()
        .trim_start_matches('#')
        .parse()
        .map_err(|_| "forget needs target, the number of a fact, such as 12".to_owned())?;
    let changed = db
        .execute(
            "UPDATE learned_facts SET forgotten = ?2 WHERE id = ?1 AND forgotten IS NULL",
            params![id, reason.trim()],
        )
        .map_err(error)?;
    if changed == 0 {
        return Err(format!("No current fact #{id}."));
    }
    Ok(format!("Forgot #{id}."))
}

/// The facts that best match these words.
pub fn recall(db: &Connection, project: &Path, words: &str) -> Result<Vec<Fact>, String> {
    schema(db)?;
    let ids = matching(db, words, false)?;
    related(db, project, &ids)
}

/// Direct notes queries are broad. Keep incidental word matches out of navigation.
pub fn for_search(
    db: &Connection,
    project: &Path,
    words: &[String],
    expanded: bool,
) -> Result<String, String> {
    let mut found = recall(db, project, &words.join(" "))?;
    if expanded {
        return Ok(describe(&found));
    }
    let relevant: Vec<_> = found
        .iter()
        .filter(|fact| {
            let subject = fact.subject.to_lowercase();
            let body = fact.text.to_lowercase();
            let matches = |s: &str| {
                s.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .filter(|part| words.iter().any(|w| w == part))
                    .collect::<std::collections::HashSet<_>>()
                    .len()
            };
            let hits = matches(&subject);
            hits >= words.len().min(2)
                || (hits > 0
                    && matches(&format!("{subject} {body}")) >= words.len().div_ceil(2).max(2))
                || matches(&body) >= words.len().div_ceil(2).max(3)
        })
        .map(|f| f.subject.to_lowercase())
        .collect();
    found.retain(|f| relevant.contains(&f.subject.to_lowercase()));
    if found.is_empty() {
        return Ok(String::new());
    }
    // Keep complete citations and warnings. Long notes are fetched explicitly by ID.
    let full = describe(&found);
    if full.chars().count() <= 1000 {
        return Ok(full);
    }
    let mut text = String::from("Related notes (use notes with IDs for evidence):\n");
    for fact in found.iter().take(4) {
        let state = if fact.changed() {
            "CHECK"
        } else if fact.observation() {
            "reported observation"
        } else {
            "verify"
        };
        let _ = writeln!(text, "  #{} {} [{state}]", fact.id, fact.subject);
    }
    Ok(text)
}

pub fn notes(project: &Path, target: &str) -> Result<String, String> {
    let db = crate::memory::database(project)?;
    schema(&db)?;
    let found = if target.starts_with('#') {
        let ids = target
            .split_whitespace()
            .map(|id| {
                id.strip_prefix('#')
                    .and_then(|s| s.parse::<i64>().ok())
                    .ok_or("Use notes #1 #2 or notes WORDS")
            })
            .collect::<Result<Vec<_>, _>>()?;
        if ids.len() > MAX_SHOWN {
            return Err(format!("Ask for at most {MAX_SHOWN} notes."));
        }
        related(&db, project, &ids)?
    } else if target.trim().is_empty() {
        return latest(&db, project);
    } else {
        recall(&db, project, target)?
    };
    if found.is_empty() {
        return Ok("No matching active notes.".into());
    }
    Ok(describe(&found))
}

/// The newest notes, and how many more there are.
fn latest(db: &Connection, project: &Path) -> Result<String, String> {
    let ids: Vec<i64> = db
        .prepare("SELECT id FROM learned_facts WHERE forgotten IS NULL ORDER BY id DESC")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(error)?;
    if ids.is_empty() {
        return Ok("No active notes yet.".into());
    }
    let shown = &ids[..ids.len().min(MAX_SHOWN)];
    let mut text = describe(&facts(db, project, shown)?);
    if ids.len() > shown.len() {
        let _ = writeln!(
            text,
            "{} older notes. Use notes WORDS to find one.",
            ids.len() - shown.len()
        );
    }
    Ok(text)
}

/// Bring back competing claims even if the query only matched one note.
/// Keep the strongest matching topic first. Freshness describes evidence only.
fn related(db: &Connection, project: &Path, ids: &[i64]) -> Result<Vec<Fact>, String> {
    let mut selected = Vec::new();
    for &id in ids {
        if !selected.contains(&id) {
            selected.push(id);
        }
    }
    let mut peers = db
        .prepare(
            "SELECT id FROM learned_facts WHERE forgotten IS NULL AND id<>?1
             AND subject=(SELECT subject FROM learned_facts WHERE id=?1 AND forgotten IS NULL) COLLATE NOCASE
             ORDER BY id DESC LIMIT 3",
        )
        .map_err(error)?;
    for &id in ids {
        if selected.len() >= MAX_SHOWN {
            break;
        }
        for peer in peers.query_map([id], |row| row.get(0)).map_err(error)? {
            let peer = peer.map_err(error)?;
            if !selected.contains(&peer) {
                selected.push(peer);
            }
        }
    }
    selected.truncate(MAX_SHOWN);
    let mut found = facts(db, project, &selected)?;
    let topics: Vec<_> = found.iter().map(|fact| fact.subject.clone()).collect();
    found.sort_by_key(|fact| {
        (
            topics
                .iter()
                .position(|topic| topic.eq_ignore_ascii_case(&fact.subject)),
            match fact.state {
                State::Current => 0,
                State::Unchecked => 1,
                State::Changed(_) => 2,
            },
            !fact.observation(),
            std::cmp::Reverse(fact.id),
        )
    });
    Ok(found)
}

/// The facts about a definition: those whose subject is its name, and those that cite its
/// lines. `places` are files and line ranges.
pub fn about(
    db: &Connection,
    project: &Path,
    names: &[&str],
    places: &[(&str, usize, usize)],
) -> Result<Vec<Fact>, String> {
    schema(db)?;
    let mut ids = Vec::new();
    for name in names.iter().filter(|name| !name.is_empty()) {
        let found: Vec<i64> = db
            .prepare(
                "SELECT id FROM learned_facts WHERE forgotten IS NULL AND lower(subject) = lower(?1)",
            )
            .and_then(|mut statement| statement.query_map([name], |row| row.get(0))?.collect())
            .map_err(error)?;
        ids.extend(found);
    }
    for (path, first, last) in places {
        let found: Vec<i64> = db
            .prepare(
                "SELECT DISTINCT e.fact FROM fact_evidence e JOIN learned_facts f ON f.id = e.fact
                 WHERE f.forgotten IS NULL AND e.path = ?1
                 AND (?2 = 0 OR e.first = 0 OR (e.first <= ?3 AND e.last >= ?2))",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![path, first, last], |row| row.get(0))?
                    .collect()
            })
            .map_err(error)?;
        ids.extend(found);
    }
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
    ids.truncate(MAX_SHOWN);
    related(db, project, &ids)
}

/// Every fact that was not forgotten, oldest first, each checked against its evidence.
pub fn all(db: &Connection, project: &Path) -> Result<Vec<Fact>, String> {
    schema(db)?;
    let ids: Vec<i64> = db
        .prepare("SELECT id FROM learned_facts WHERE forgotten IS NULL ORDER BY id")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(error)?;
    facts(db, project, &ids)
}

/// The facts as a section of an answer, or nothing.
pub fn describe(facts: &[Fact]) -> String {
    if facts.is_empty() {
        return String::new();
    }
    let mut text = format!("Learned ({}):\n", facts.len());
    for fact in facts {
        let state = match &fact.state {
            State::Current => "cited lines unchanged".to_owned(),
            State::Unchecked => "cites no file".to_owned(),
            State::Changed(places) => format!("CHECK: {} changed since", places.join(", ")),
        };
        let basis = match fact.text.split_once(':').map(|(label, _)| label.trim()) {
            _ if fact.observation() => "reported observation, check baseline and scope",
            Some("Inferred") => "hypothesis, verify independently",
            _ => "basis unspecified",
        };
        let _ = writeln!(
            text,
            "  #{} {}: {}  [{state}; {basis}; {}, {}]",
            fact.id,
            fact.subject,
            fact.text.split_whitespace().collect::<Vec<_>>().join(" "),
            fact.source,
            &fact.learned[..fact.learned.len().min(10)],
        );
    }
    for (i, fact) in facts.iter().enumerate() {
        if facts[..i]
            .iter()
            .any(|other| other.subject.eq_ignore_ascii_case(&fact.subject))
        {
            continue;
        }
        let peers: Vec<_> = facts[i..]
            .iter()
            .filter(|other| other.subject.eq_ignore_ascii_case(&fact.subject))
            .map(|other| format!("#{}", other.id))
            .collect();
        if peers.len() > 1 {
            let _ = writeln!(
                text,
                "  Compare {} on the same topic. Check baselines before drawing conclusions.",
                peers.join(", ")
            );
        }
    }
    text
}

/// Read the facts and check each one's evidence. Evidence that only moved gets its new lines.
fn facts(db: &Connection, project: &Path, ids: &[i64]) -> Result<Vec<Fact>, String> {
    let mut facts = Vec::new();
    for id in ids {
        let row = db
            .query_row(
                "SELECT subject, fact, source, learned FROM learned_facts WHERE id = ?1 AND forgotten IS NULL",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(error)?;
        let Some((subject, text, source, learned)) = row else {
            continue;
        };
        let evidence: Vec<(i64, Place, String)> = db
            .prepare("SELECT rowid, path, first, last, digest FROM fact_evidence WHERE fact = ?1")
            .and_then(|mut statement| {
                statement
                    .query_map([id], |row| {
                        let place = Place {
                            path: row.get(1)?,
                            first: row.get(2)?,
                            last: row.get(3)?,
                        };
                        Ok((row.get(0)?, place, row.get(4)?))
                    })?
                    .collect()
            })
            .map_err(error)?;
        let mut changed = Vec::new();
        for (row, place, digest) in &evidence {
            match check(project, place, digest) {
                Check::Same => {}
                Check::Moved(first) => {
                    let last = first + place.last - place.first;
                    db.execute(
                        "UPDATE fact_evidence SET first = ?2, last = ?3 WHERE rowid = ?1",
                        params![row, first, last],
                    )
                    .map_err(error)?;
                }
                Check::Changed => changed.push(show(place)),
            }
        }
        let mut files: Vec<String> = Vec::new();
        for (_, place, _) in &evidence {
            if !files.contains(&place.path) {
                files.push(place.path.clone());
            }
        }
        let state = match (evidence.is_empty(), changed.is_empty()) {
            (true, _) => State::Unchecked,
            (false, true) => State::Current,
            (false, false) => State::Changed(changed),
        };
        facts.push(Fact {
            id: *id,
            subject,
            text,
            source,
            learned,
            state,
            files,
        });
    }
    Ok(facts)
}

enum Check {
    Same,
    /// The same lines now start here.
    Moved(usize),
    Changed,
}

fn check(project: &Path, place: &Place, digest: &str) -> Check {
    let Ok(text) = file_review::read_project_text(project, &place.path) else {
        return Check::Changed;
    };
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    if place.first == 0 {
        return if hash(&lines) == digest {
            Check::Same
        } else {
            Check::Changed
        };
    }
    let length = place.last - place.first + 1;
    if lines.len() >= place.last && hash(&lines[place.first - 1..place.last]) == digest {
        return Check::Same;
    }
    // Lines added or removed above move the same text.
    (0..lines.len().saturating_sub(length - 1))
        .find(|start| hash(&lines[*start..start + length]) == digest)
        .map_or(Check::Changed, |start| Check::Moved(start + 1))
}

fn digest(project: &Path, place: &Place) -> Option<String> {
    let text = file_review::read_project_text(project, &place.path).ok()?;
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    if place.first == 0 {
        return Some(hash(&lines));
    }
    (place.last <= lines.len()).then(|| hash(&lines[place.first - 1..place.last]))
}

fn hash(lines: &[&str]) -> String {
    format!("{:x}", Sha256::digest(lines.join("\n")))
}

fn show(place: &Place) -> String {
    match (place.first, place.last) {
        (0, _) => place.path.clone(),
        (first, last) if first == last => format!("{}:{first}", place.path),
        (first, last) => format!("{}:{first}-{last}", place.path),
    }
}

/// The project files a fact cites, in the order it cites them.
fn cited(project: &Path, text: &str) -> Vec<Place> {
    let mut places: Vec<Place> = Vec::new();
    let separators = |c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '`' | '"' | '\'')
    };
    for word in text.split(separators) {
        let word = word.trim_end_matches(['.', ':']).replace('\\', "/");
        let (path, lines) = match word.rsplit_once(':') {
            Some((path, lines)) if lines.chars().next().is_some_and(|c| c.is_ascii_digit()) => {
                (path.to_owned(), Some(lines.to_owned()))
            }
            _ => (word.clone(), None),
        };
        if !path.contains(['.', '/']) {
            continue;
        }
        let path = relative(project, &path);
        let Ok(content) = file_review::read_project_text(project, &path) else {
            continue;
        };
        let count = content.lines().count();
        let (first, last) = match lines
            .as_deref()
            .map(|lines| lines.split_once('-').unwrap_or((lines, lines)))
        {
            Some((first, last)) => match (first.parse::<usize>(), last.parse::<usize>()) {
                (Ok(first), Ok(last)) if first >= 1 && first <= last && last <= count => {
                    (first, last)
                }
                _ => continue,
            },
            None => (0, 0),
        };
        let place = Place { path, first, last };
        if !places.contains(&place) {
            places.push(place);
        }
        if places.len() >= MAX_EVIDENCE {
            break;
        }
    }
    places
}

/// A path as the project names it: relative, with forward slashes.
fn relative(project: &Path, path: &str) -> String {
    let root = project.to_string_lossy().replace('\\', "/");
    let root = root.trim_end_matches('/');
    let lower = path.to_lowercase();
    let path = if lower.starts_with(&format!("{}/", root.to_lowercase())) {
        &path[root.len() + 1..]
    } else {
        path
    };
    path.trim_start_matches("./").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("site")).unwrap();
        std::fs::write(
            root.path().join("site/articles.php"),
            "<?php\nfunction url($language) {\n    return get_post_meta(1, '_wpm_manual_path_' . $language);\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("site/style.css"),
            ".hero { color: red; }\n",
        )
        .unwrap();
        root
    }

    fn db(root: &tempfile::TempDir) -> Connection {
        crate::memory::database(root.path()).unwrap()
    }

    #[test]
    fn reminders_find_body_terms_and_keep_the_correction_with_an_inference() {
        let root = project();
        let db = db(&root);
        learn(
            &db,
            root.path(),
            "Power supply",
            "Inferred: FPS loss is unrelated (site/style.css).",
            "codex",
        )
        .unwrap();
        learn(
            &db,
            root.path(),
            "Power supply",
            "Measured: slower on battery (site/style.css).",
            "claude",
        )
        .unwrap();
        let hint = reminder(root.path(), "Measure FPS").unwrap();
        assert!(hint.contains("#1") && !hint.contains("unrelated"));
        let answer = notes(root.path(), "#1").unwrap();
        assert!(
            answer.find("Measured:").unwrap() < answer.find("Inferred:").unwrap(),
            "{answer}"
        );
        assert!(answer.contains("hypothesis") && answer.contains("Compare #2, #1"));
        forget(&db, "1", "incorrect").unwrap();
        assert_eq!(
            notes(root.path(), "#1").unwrap(),
            "No matching active notes."
        );
        assert!(reminder(root.path(), "Measure FPS").is_none());
    }

    #[test]
    fn notes_without_words_list_the_latest() {
        let root = project();
        let db = db(&root);
        assert_eq!(notes(root.path(), "").unwrap(), "No active notes yet.");
        for at in 1..=MAX_SHOWN + 2 {
            learn(
                &db,
                root.path(),
                &format!("Topic {at}"),
                &format!("Thing {at} is done here (site/style.css)."),
                "claude",
            )
            .unwrap();
        }
        forget(&db, "1", "incorrect").unwrap();
        let answer = notes(root.path(), " ").unwrap();
        let newest = format!("#{}", MAX_SHOWN + 2);
        assert!(answer.contains(&newest), "{answer}");
        assert!(!answer.contains("Thing 2 is"), "{answer}");
        assert!(
            answer.ends_with("1 older notes. Use notes WORDS to find one.\n"),
            "{answer}"
        );
    }

    #[test]
    fn notes_with_the_same_subject_prompt_review_and_surface_before_work() {
        let root = project();
        let db = db(&root);
        let topic = "FPS benchmark power";
        assert!(reminder(root.path(), "Measure FPS").is_none());
        learn(
            &db,
            root.path(),
            topic,
            "Inferred: slower on battery",
            "codex",
        )
        .unwrap();
        let hint = reminder(root.path(), "Measure FPS").unwrap();
        assert!(hint.contains("#1") && !hint.contains("battery"));
        assert!(reminder(root.path(), "Fix the parser").is_none());
        assert!(reminder(root.path(), "change the power button").is_none());
        assert!(reminder(root.path(), "repeat power benchmark").is_some());
        assert!(reminder(root.path(), "/compact FPS").is_none());
        let reply = learn(
            &db,
            root.path(),
            topic,
            "Measured: same speed. Recheck: bench",
            "claude",
        )
        .unwrap();
        assert!(reply.contains("Inferred: slower") && reply.contains("verify which"));
        let notes = describe(&recall(&db, root.path(), "benchmark").unwrap());
        assert!(notes.contains("Measured: same speed. Recheck: bench"));
        forget(&db, "1", "wrong").unwrap();
        forget(&db, "2", "obsolete").unwrap();
        assert!(reminder(root.path(), "Measure FPS").is_none());
    }

    #[test]
    fn facts_keep_their_evidence_and_say_when_it_changes() {
        let root = project();
        let db = db(&root);
        let said = learn(
            &db,
            root.path(),
            "article language URLs",
            "Each language's path is the post meta _wpm_manual_path_<lang> (site/articles.php:2-4); the hero colour is in site/style.css.",
            "codex",
        )
        .unwrap();
        assert_eq!(
            said,
            "Learned #1, with evidence site/articles.php:2-4, site/style.css."
        );
        let found = recall(&db, root.path(), "where are language urls").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].state, State::Current);
        let text = describe(&found);
        assert!(
            text.contains("#1 article language URLs: Each language's"),
            "{text}"
        );
        assert!(
            text.contains("[cited lines unchanged; basis unspecified; codex, "),
            "{text}"
        );

        // Lines added above only move the cited lines.
        let path = root.path().join("site/articles.php");
        let moved =
            std::fs::read_to_string(&path)
                .unwrap()
                .replacen("<?php\n", "<?php\n// Paths.\n\n", 1);
        std::fs::write(&path, moved).unwrap();
        let found = about(&db, root.path(), &[], &[("site/articles.php", 4, 4)]).unwrap();
        assert_eq!(found[0].state, State::Current);

        // A changed line asks for a check.
        std::fs::write(
            root.path().join("site/style.css"),
            ".hero { color: blue; }\n",
        )
        .unwrap();
        let found = about(&db, root.path(), &["Article language URLs"], &[]).unwrap();
        assert_eq!(
            found[0].state,
            State::Changed(vec!["site/style.css".into()])
        );
        assert!(describe(&found).contains("CHECK: site/style.css changed since"));

        forget(&db, "#1", "moved to options").unwrap();
        assert!(recall(&db, root.path(), "language").unwrap().is_empty());
        assert!(forget(&db, "1", "").is_err());
    }

    #[test]
    fn a_fact_without_project_files_is_kept_but_cannot_be_checked() {
        let root = project();
        let db = db(&root);
        let said = learn(
            &db,
            root.path(),
            "article rewrite",
            "24 of 32 rewrites applied in the dev database; missing.php:3 and site/articles.php:99 are not evidence",
            "claude-code",
        )
        .unwrap();
        assert!(said.contains("cites no project file"), "{said}");
        let found = recall(&db, root.path(), "rewrites").unwrap();
        assert_eq!(found[0].state, State::Unchecked);
        assert!(learn(&db, root.path(), "", "x", "codex").is_err());
    }
}
