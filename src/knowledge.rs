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
use crate::{file_review, project_search};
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
    /// Whether some of its evidence changed since it was learned, so it needs checking.
    pub fn changed(&self) -> bool {
        matches!(self.state, State::Changed(_))
    }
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
    db.execute(
        "INSERT INTO learned_facts(subject, fact, source) VALUES (?1, ?2, ?3)",
        params![subject, text, source],
    )
    .map_err(error)?;
    let id = db.last_insert_rowid();
    db.execute(
        "INSERT INTO learned_text(rowid, subject, fact) VALUES (?1, ?2, ?3)",
        params![id, subject, text],
    )
    .map_err(error)?;
    for (place, digest) in &evidence {
        db.execute(
            "INSERT INTO fact_evidence(fact, path, first, last, digest) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, place.path, place.first, place.last, digest],
        )
        .map_err(error)?;
    }
    let cited = evidence
        .iter()
        .map(|(place, _)| show(place))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(match cited.as_str() {
        "" => format!(
            "Learned #{id}. It cites no project file, so it cannot be checked when files change; \
             cite places as file:line where they exist."
        ),
        cited => format!("Learned #{id}, with evidence {cited}."),
    })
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
    let Ok(query) = project_search::match_any(words) else {
        return Ok(Vec::new());
    };
    let ids: Vec<i64> = db
        .prepare(
            "SELECT t.rowid FROM learned_text t JOIN learned_facts f ON f.id = t.rowid
             WHERE learned_text MATCH ?1 AND f.forgotten IS NULL
             ORDER BY bm25(learned_text, 4.0, 1.0) LIMIT ?2",
        )
        .and_then(|mut statement| {
            statement
                .query_map(params![query, MAX_SHOWN], |row| row.get(0))?
                .collect()
        })
        .map_err(error)?;
    facts(db, project, &ids)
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
    facts(db, project, &ids)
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
            State::Current => "current".to_owned(),
            State::Unchecked => "cites no file".to_owned(),
            State::Changed(places) => format!("CHECK: {} changed since", places.join(", ")),
        };
        let _ = writeln!(
            text,
            "  #{} {}: {}  [{state}; {}, {}]",
            fact.id,
            fact.subject,
            fact.text.split_whitespace().collect::<Vec<_>>().join(" "),
            fact.source,
            &fact.learned[..fact.learned.len().min(10)],
        );
    }
    text
}

/// Read the facts and check each one's evidence. Evidence that only moved gets its new lines.
fn facts(db: &Connection, project: &Path, ids: &[i64]) -> Result<Vec<Fact>, String> {
    let mut facts = Vec::new();
    for id in ids {
        let row = db
            .query_row(
                "SELECT subject, fact, source, learned FROM learned_facts WHERE id = ?1",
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
        assert!(text.contains("[current; codex, "), "{text}");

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
