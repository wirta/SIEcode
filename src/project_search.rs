// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The project's source on disk as a searchable index that is brought up to date on every use.
use crate::{code_map, code_parser, file_review, memory};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_FILES: usize = 12_000;
const MAX_ENTRIES: usize = 50_000;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_SIZE: u64 = 512 * 1024;
const BATCH: usize = 64;
/// Raise the last digits when the tables change.
const VERSION: i64 = code_parser::VERSION * 100 + 1;
const EXTENSIONS: &[&str] = &[
    "rs", "go", "py", "js", "mjs", "cjs", "jsx", "ts", "tsx", "html", "htm", "css", "scss", "json",
    "mts", "cts", "pyi", "jsonc", "toml", "yaml", "yml", "xml", "md", "txt", "c", "h", "cpp",
    "hpp", "cs", "java", "sql", "sh", "ps1", "bat",
];

/// Visit project text files by relative path until `visit` returns false.
pub fn walk(
    project: &Path,
    cancel: &AtomicBool,
    visit: &mut dyn FnMut(String, &fs::DirEntry) -> Result<bool, String>,
) -> Result<(), String> {
    let mut dirs = vec![project.to_owned()];
    let mut entries = 0;
    while let Some(dir) = dirs.pop() {
        let listing = match fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(err) if dir == project => return Err(error(err)),
            Err(_) => continue,
        };
        for entry in listing.flatten() {
            if cancel.load(Ordering::Acquire) {
                return Err("Project scan cancelled".into());
            }
            if entries >= MAX_ENTRIES {
                return Ok(());
            }
            entries += 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let path = entry.path();
            if !file_review::allowed_component(name, kind.is_file()) {
                continue;
            }
            if kind.is_dir() {
                if memory::ensure_contained(project, &path).is_ok() {
                    dirs.push(path);
                }
                continue;
            }
            if !kind.is_file() || !is_source(&path) {
                continue;
            }
            let relative = path
                .strip_prefix(project)
                .map_err(error)?
                .to_string_lossy()
                .replace('\\', "/");
            if !visit(relative, &entry)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn is_source(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

/// What is in the index and how it got there.
pub struct Index {
    pub db: Connection,
    pub files: usize,
    /// Files read for this call, because they were new or had changed.
    pub updated: usize,
    pub removed: usize,
}

/// Bring the index up to date with the files on disk. Only changed files are read, whoever
/// changed them. Every query starts here, so nothing else needs to announce its edits.
pub fn sync(project: &Path, cancel: &AtomicBool) -> Result<Index, String> {
    let mut db = open(project)?;
    let mut known: HashMap<String, (i64, u64, i64)> = db
        .prepare("SELECT path, id, size, modified FROM source_files")
        .map_err(error)?
        .query_map([], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })
        .map_err(error)?
        .collect::<Result<_, _>>()
        .map_err(error)?;
    let mut changed = Vec::new();
    let mut files = 0;
    let mut bytes = 0;
    walk(project, cancel, &mut |relative, entry| {
        let Ok(info) = entry.metadata() else {
            return Ok(true);
        };
        if info.len() > MAX_SOURCE_SIZE {
            return Ok(true);
        }
        if files >= MAX_FILES || bytes + info.len() > MAX_BYTES {
            return Ok(false);
        }
        files += 1;
        bytes += info.len();
        let modified = modified(&info);
        let before = known.remove(&relative);
        if before.is_none_or(|(_, size, time)| (size, time) != (info.len(), modified)) {
            changed.push((relative, info.len(), modified));
        }
        Ok(true)
    })?;
    let removed = known.len();
    if removed > 0 {
        let tx = write(&mut db)?;
        for (id, _, _) in known.values() {
            forget(&tx, *id)?;
            tx.execute("DELETE FROM source_files WHERE id = ?1", [id])
                .map_err(error)?;
        }
        tx.commit().map_err(error)?;
    }
    // Short transactions let the conversation be saved while a large project is indexed.
    for batch in changed.chunks(BATCH) {
        let tx = write(&mut db)?;
        for (path, size, modified) in batch {
            if cancel.load(Ordering::Acquire) {
                return Err("Project scan cancelled".into());
            }
            let id = tx
                .query_row(
                    "INSERT INTO source_files(path, size, modified) VALUES (?1, ?2, ?3)
                     ON CONFLICT(path) DO UPDATE SET size = ?2, modified = ?3 RETURNING id",
                    params![path, size, modified],
                    |row| row.get(0),
                )
                .map_err(error)?;
            forget(&tx, id)?;
            // A file that cannot be read as text is remembered, but has no content.
            let Ok(body) = file_review::read_project_text(project, path) else {
                continue;
            };
            tx.prepare_cached("INSERT INTO source_text(rowid, body) VALUES (?1, ?2)")
                .and_then(|mut statement| statement.execute(params![id, body]))
                .map_err(error)?;
            code_map::store(&tx, id, path, &body)?;
        }
        tx.commit().map_err(error)?;
    }
    Ok(Index {
        db,
        files,
        updated: changed.len(),
        removed,
    })
}

/// Read every file again, even if it looks unchanged.
pub fn rebuild(project: &Path, cancel: &AtomicBool) -> Result<String, String> {
    open(project)?
        .execute("UPDATE source_files SET modified = -1", [])
        .map_err(error)?;
    let index = sync(project, cancel)?;
    Ok(format!("Indexed {} source files.", index.files))
}

/// The words of a query as a full-text match for any of them.
pub(crate) fn match_any(query: &str) -> Result<String, String> {
    let terms = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|text| !text.is_empty())
        .take(12)
        .map(|term| format!("\"{term}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    if terms.is_empty() || query.len() > 256 {
        return Err("Use a source query of 1–256 bytes".into());
    }
    Ok(terms)
}

/// The indexed files that best match any of the words, with their text.
pub fn best_files(
    db: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<(i64, String, String)>, String> {
    let terms = match_any(query)?;
    db.prepare_cached(
        "SELECT f.id, f.path, source_text.body
         FROM source_text JOIN source_files f ON f.id = source_text.rowid
         WHERE source_text MATCH ?1 ORDER BY bm25(source_text) LIMIT ?2",
    )
    .and_then(|mut statement| {
        statement
            .query_map(params![terms, limit], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect()
    })
    .map_err(error)
}

pub fn search(project: &Path, query: &str, cancel: &AtomicBool) -> Result<String, String> {
    let terms = match_any(query)?;
    let db = sync(project, cancel)?.db;
    let mut statement = db
        .prepare(
            "SELECT f.path, snippet(source_text, 0, '[', ']', ' … ', 18)
         FROM source_text JOIN source_files f ON f.id = source_text.rowid
         WHERE source_text MATCH ?1 ORDER BY bm25(source_text) LIMIT 20",
        )
        .map_err(error)?;
    let mut rows = statement.query([terms]).map_err(error)?;
    let mut result = String::new();
    while let Some(row) = rows.next().map_err(error)? {
        if cancel.load(Ordering::Acquire) {
            return Err("Source search cancelled".into());
        }
        let path: String = row.get(0).map_err(error)?;
        let excerpt: String = row.get(1).map_err(error)?;
        let excerpt: String = excerpt.chars().take(360).collect();
        let _ = writeln!(result, "{path}\n{excerpt}\n");
    }
    if result.is_empty() {
        Ok("No indexed source matches.".into())
    } else {
        Ok(format!(
            "Indexed project excerpts. Read the current file before editing.\n\n{result}"
        ))
    }
}

fn modified(info: &fs::Metadata) -> i64 {
    info.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_nanos() as i64)
}

fn write(db: &mut Connection) -> Result<Transaction<'_>, String> {
    db.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)
}

/// Drop everything that was read from a file.
fn forget(db: &Connection, id: i64) -> Result<(), String> {
    db.prepare_cached("DELETE FROM source_text WHERE rowid = ?1")
        .and_then(|mut statement| statement.execute([id]))
        .map_err(error)?;
    code_map::forget(db, id)
}

fn open(project: &Path) -> Result<Connection, String> {
    let mut db = memory::database(project)?;
    // The defaults, 2 MB and 16 statements, read the same pages and SQL again and again.
    db.execute_batch("PRAGMA cache_size = -16000")
        .map_err(error)?;
    db.set_prepared_statement_cache_capacity(64);
    let version: Option<i64> = db
        .query_row("SELECT version FROM source_version", [], |row| row.get(0))
        .ok();
    if version == Some(VERSION) {
        return Ok(db);
    }
    // The index holds nothing that cannot be read again.
    let tx = write(&mut db)?;
    tx.execute_batch(
        "DROP TABLE IF EXISTS project_sources;
         DROP TABLE IF EXISTS source_index_state;
         DROP TABLE IF EXISTS source_version;
         DROP TABLE IF EXISTS source_text;
         DROP TABLE IF EXISTS source_files;
         CREATE VIRTUAL TABLE source_text USING fts5(body);
         CREATE TABLE source_files(
            id INTEGER PRIMARY KEY,
            path TEXT NOT NULL UNIQUE,
            size INTEGER NOT NULL,
            modified INTEGER NOT NULL
         );
         CREATE TABLE source_version(version INTEGER NOT NULL);",
    )
    .map_err(error)?;
    code_map::create(&tx)?;
    tx.execute("INSERT INTO source_version VALUES (?1)", [VERSION])
        .map_err(error)?;
    tx.commit().map_err(error)?;
    Ok(db)
}

fn error(message: impl std::fmt::Display) -> String {
    format!("Project source index: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_indexes_regular_source_without_include_secrets() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("main.rs"), "fn unique_feature() {}").unwrap();
        fs::write(
            root.path().join("credentials.json"),
            r#"{"unique_feature":"excluded"}"#,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let result = search(root.path(), "unique_feature", &cancel).unwrap();
        assert!(result.contains("main.rs"), "{result}");
        assert!(!result.contains("credentials.json"), "{result}");
    }

    #[test]
    fn changes_made_by_anyone_are_seen_by_the_next_query() {
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let file = root.path().join("main.rs");
        fs::write(&file, "fn first_name() {}").unwrap();
        fs::write(root.path().join("other.rs"), "fn other_name() {}").unwrap();
        assert_eq!(sync(root.path(), &cancel).unwrap().updated, 2);
        assert_eq!(sync(root.path(), &cancel).unwrap().updated, 0);
        fs::write(&file, "fn second_name() {}").unwrap();
        fs::remove_file(root.path().join("other.rs")).unwrap();
        let found = |query| search(root.path(), query, &cancel).unwrap();
        assert!(found("second_name").contains("main.rs"));
        assert!(!found("first_name").contains("main.rs"));
        assert!(!found("other_name").contains("other.rs"));
    }

    #[test]
    fn an_index_of_an_older_version_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("main.rs"), "fn current() {}").unwrap();
        memory::database(root.path())
            .unwrap()
            .execute_batch(
                "CREATE VIRTUAL TABLE project_sources USING fts5(path UNINDEXED, body);
                 INSERT INTO project_sources VALUES ('gone.rs', 'current');
                 CREATE TABLE source_index_state(id INTEGER PRIMARY KEY);",
            )
            .unwrap();
        let found = search(root.path(), "current", &AtomicBool::new(false)).unwrap();
        assert!(found.contains("main.rs") && !found.contains("gone.rs"));
    }
}
