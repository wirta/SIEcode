// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The project's source on disk as a searchable index that is brought up to date on every use.
use crate::{code_map, code_parser, data_outline, file_review, memory};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_FILES: usize = 12_000;
const MAX_ENTRIES: usize = 50_000;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Text that is not code, such as data and exports, is indexed whole up to this size. Of a larger
/// file only an outline is kept, so that its values do not crowd out the rest.
const MAX_TEXT_SIZE: u64 = 512 * 1024;
/// A file is read for its outline up to this size.
const MAX_OUTLINED: u64 = 16 * 1024 * 1024;
const BATCH: usize = 64;
/// Raise the last digits when the tables change.
const VERSION: i64 = code_parser::VERSION * 100 + 3;

/// Visit the project's files by relative path until `visit` returns false, whatever their kind.
/// What the project's `.gitignore` files leave out of Git is left out here too: builds, exports
/// and backups. So are secrets and the folders of tools (`file_review::allowed_component`).
/// False when the project has more entries than are looked through.
pub fn walk(
    project: &Path,
    cancel: &AtomicBool,
    visit: &mut dyn FnMut(String, &fs::DirEntry) -> Result<bool, String>,
) -> Result<bool, String> {
    let mut top = Vec::new();
    if let Ok(text) = fs::read_to_string(project.join(".git/info/exclude")) {
        top.extend(ignore_rules(&text, ""));
    }
    let mut dirs = vec![(project.to_owned(), String::new(), Rc::new(top))];
    let mut entries = 0;
    while let Some((dir, folder, inherited)) = dirs.pop() {
        let listing: Vec<fs::DirEntry> = match fs::read_dir(&dir) {
            Ok(listing) => listing.flatten().collect(),
            Err(err) if dir == project => return Err(error(err)),
            Err(_) => continue,
        };
        // A folder's own rules apply to everything below it, after the ones above.
        let rules = match fs::read_to_string(dir.join(".gitignore")) {
            Ok(text)
                if listing
                    .iter()
                    .any(|entry| entry.file_name() == ".gitignore") =>
            {
                let mut rules = inherited.as_ref().clone();
                rules.extend(ignore_rules(&text, &folder));
                Rc::new(rules)
            }
            _ => inherited,
        };
        for entry in listing {
            if cancel.load(Ordering::Acquire) {
                return Err("Project scan cancelled".into());
            }
            if entries >= MAX_ENTRIES {
                return Ok(false);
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
            let relative = format!("{folder}{name}");
            if ignored(&rules, &relative, kind.is_dir()) {
                continue;
            }
            if kind.is_dir() {
                if memory::ensure_contained(project, &path).is_ok() {
                    dirs.push((path, format!("{relative}/"), Rc::clone(&rules)));
                }
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            if !visit(relative, &entry)? {
                return Ok(true);
            }
        }
    }
    Ok(true)
}

/// One pattern of a `.gitignore` file.
#[derive(Clone)]
struct IgnoreRule {
    /// The folder of the file that holds it, relative to the project, ending with `/`.
    folder: String,
    /// In lowercase: Git on Windows ignores case.
    pattern: String,
    /// `!pattern` takes a path back.
    keep: bool,
    /// `pattern/` matches only folders.
    folders_only: bool,
    /// A pattern with a slash before its end matches from its folder; others match a name
    /// at any depth.
    anchored: bool,
}

fn ignore_rules(text: &str, folder: &str) -> Vec<IgnoreRule> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            // Trailing spaces count only when escaped.
            let line = if line.ends_with("\\ ") {
                line
            } else {
                line.trim_end()
            };
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (keep, line) = match line.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, line.strip_prefix('\\').unwrap_or(line)),
            };
            let folders_only = line.ends_with('/');
            let line = line.trim_end_matches('/');
            let anchored = line.contains('/');
            let pattern = line.trim_start_matches('/').to_lowercase();
            (!pattern.is_empty()).then(|| IgnoreRule {
                folder: folder.to_owned(),
                pattern,
                keep,
                folders_only,
                anchored,
            })
        })
        .collect()
}

/// Whether the last rule that matches this path leaves it out.
fn ignored(rules: &[IgnoreRule], relative: &str, folder: bool) -> bool {
    if rules.is_empty() {
        return false;
    }
    let relative = relative.to_lowercase();
    let mut ignored = false;
    for rule in rules {
        if rule.folders_only && !folder {
            continue;
        }
        let Some(rest) = relative.strip_prefix(&rule.folder) else {
            continue;
        };
        let text = if rule.anchored {
            rest
        } else {
            rest.rsplit('/').next().unwrap_or(rest)
        };
        if glob(rule.pattern.as_bytes(), text.as_bytes()) {
            ignored = !rule.keep;
        }
    }
    ignored
}

/// Git's wildcards: `*` and `?` within one name, `**` across folders, and `[a-z]` classes.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', b'*', b'/', rest @ ..] => {
            glob(rest, text)
                || (0..text.len()).any(|at| text[at] == b'/' && glob(rest, &text[at + 1..]))
        }
        [b'*', b'*', rest @ ..] => (0..=text.len()).any(|at| glob(rest, &text[at..])),
        [b'*', rest @ ..] => {
            let name = text
                .iter()
                .position(|byte| *byte == b'/')
                .unwrap_or(text.len());
            (0..=name).any(|at| glob(rest, &text[at..]))
        }
        [b'?', rest @ ..] => {
            text.first().is_some_and(|byte| *byte != b'/') && glob(rest, &text[1..])
        }
        [b'[', rest @ ..] => {
            let Some(close) = rest.iter().skip(1).position(|byte| *byte == b']') else {
                return text.first() == Some(&b'[') && glob(rest, &text[1..]);
            };
            let (class, rest) = (&rest[..close + 1], &rest[close + 2..]);
            let Some(&byte) = text.first().filter(|byte| **byte != b'/') else {
                return false;
            };
            let (negated, class) = match class {
                [b'!' | b'^', class @ ..] => (true, class),
                _ => (false, class),
            };
            let mut found = false;
            let mut at = 0;
            while at < class.len() {
                if at + 2 < class.len() && class[at + 1] == b'-' {
                    found |= (class[at]..=class[at + 2]).contains(&byte);
                    at += 3;
                } else {
                    found |= class[at] == byte;
                    at += 1;
                }
            }
            found != negated && glob(rest, &text[1..])
        }
        [b'\\', escaped, rest @ ..] => text.first() == Some(escaped) && glob(rest, &text[1..]),
        [byte, rest @ ..] => text.first() == Some(byte) && glob(rest, &text[1..]),
    }
}

/// How much of a file the index holds, as its table keeps it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Held {
    Whole = 0,
    /// Large data: an outline of it.
    Outline = 1,
    /// Not text, such as an image: its name.
    Name = 2,
    /// Text left out for its size, or because the project has too much of it: its name.
    Unread = 3,
}

impl From<i64> for Held {
    fn from(kept: i64) -> Self {
        match kept {
            1 => Self::Outline,
            2 => Self::Name,
            3 => Self::Unread,
            _ => Self::Whole,
        }
    }
}

/// A file as the index has it.
struct Known {
    id: i64,
    size: u64,
    modified: i64,
    held: Held,
}

fn known(db: &Connection) -> Result<HashMap<String, Known>, String> {
    db.prepare("SELECT path, id, size, modified, held FROM source_files")
        .map_err(error)?
        .query_map([], |row| {
            let known = Known {
                id: row.get(1)?,
                size: row.get(2)?,
                modified: row.get(3)?,
                held: row.get::<_, i64>(4)?.into(),
            };
            Ok((row.get(0)?, known))
        })
        .map_err(error)?
        .collect::<Result<_, _>>()
        .map_err(error)
}

/// How much of a file is to be held for its kind and size. Only a new or changed file is opened
/// to see whether it is text. One that cannot be opened counts as text, so it is not taken for
/// an image.
fn held(project: &Path, path: &str, size: u64, unchanged: Option<Held>) -> Held {
    let text = match unchanged {
        Some(held) => held != Held::Name,
        None => file_review::is_text(project, path).unwrap_or(true),
    };
    if text {
        held_text(path, size)
    } else {
        Held::Name
    }
}

/// Code is read as far as the file tools read it: a project's central file can be its largest.
fn held_text(path: &str, size: u64) -> Held {
    let whole = if code_parser::supports(path) {
        file_review::MAX_FILE
    } else {
        MAX_TEXT_SIZE
    };
    if size <= whole {
        Held::Whole
    } else if size <= MAX_OUTLINED && !code_parser::supports(path) {
        Held::Outline
    } else {
        Held::Unread
    }
}

/// How the index has a file, if the file has not changed since.
fn unchanged(known: Option<Known>, info: &fs::Metadata) -> Option<Held> {
    known
        .filter(|known| (known.size, known.modified) == (info.len(), modified(info)))
        .map(|known| known.held)
}

/// Visit every file with how much of it the index is to hold, without bringing it up to date.
pub fn each(project: &Path, visit: &mut dyn FnMut(String, Held)) -> Result<(), String> {
    // What the index knows spares opening the files; without it they are all opened.
    let mut known = open(project).and_then(|db| known(&db)).unwrap_or_default();
    walk(project, &AtomicBool::new(false), &mut |path, entry| {
        if let Ok(info) = entry.metadata() {
            let unchanged = unchanged(known.remove(&path), &info);
            let held = held(project, &path, info.len(), unchanged);
            visit(path, held);
        }
        Ok(true)
    })?;
    Ok(())
}

/// What is in the index and how it got there.
pub struct Index {
    pub db: Connection,
    pub files: usize,
    /// Files read for this call, because they were new or had changed.
    pub updated: usize,
    pub removed: usize,
    /// Text files not held whole: large ones, and those past what a project may have.
    pub skipped: Vec<String>,
    /// False when the project has more entries than were looked through.
    pub whole: bool,
}

/// Bring the index up to date with the files on disk. Only changed files are read, whoever
/// changed them. Every query starts here, so nothing else needs to announce its edits.
pub fn sync(project: &Path, cancel: &AtomicBool) -> Result<Index, String> {
    let mut db = open(project)?;
    let mut known = known(&db)?;
    let mut changed = Vec::new();
    let mut files = 0;
    let mut texts = 0;
    let mut bytes = 0;
    let mut skipped = Vec::new();
    let whole = walk(project, cancel, &mut |relative, entry| {
        let Ok(info) = entry.metadata() else {
            return Ok(true);
        };
        let size = info.len();
        let before = unchanged(known.remove(&relative), &info);
        let mut now = held(project, &relative, size, before);
        let read = match now {
            Held::Whole => size,
            Held::Outline => data_outline::MAX_OUTLINE as u64,
            Held::Name | Held::Unread => 0,
        };
        if matches!(now, Held::Whole | Held::Outline) {
            if texts >= MAX_FILES || bytes + read > MAX_BYTES {
                now = Held::Unread;
            } else {
                texts += 1;
                bytes += read;
            }
        }
        if matches!(now, Held::Outline | Held::Unread) {
            skipped.push(relative.clone());
        }
        files += 1;
        if before != Some(now) {
            changed.push((relative, size, modified(&info), now));
        }
        Ok(true)
    })?;
    let removed = known.len();
    if removed > 0 {
        let tx = write(&mut db)?;
        for Known { id, .. } in known.values() {
            forget(&tx, *id)?;
            tx.execute("DELETE FROM source_files WHERE id = ?1", [id])
                .map_err(error)?;
        }
        tx.commit().map_err(error)?;
    }
    // Short transactions let the conversation be saved while a large project is indexed.
    for batch in changed.chunks(BATCH) {
        let tx = write(&mut db)?;
        for (path, size, modified, held) in batch {
            if cancel.load(Ordering::Acquire) {
                return Err("Project scan cancelled".into());
            }
            let id = tx
                .query_row(
                    "INSERT INTO source_files(path, size, modified, held) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(path) DO UPDATE SET size = ?2, modified = ?3, held = ?4
                     RETURNING id",
                    params![path, size, modified, *held as i64],
                    |row| row.get(0),
                )
                .map_err(error)?;
            forget(&tx, id)?;
            // A file that cannot be read is remembered, but has no content. One in an older
            // encoding is read with its unknown characters replaced.
            let body = match held {
                Held::Whole => file_review::read_lossy(project, path),
                Held::Outline => file_review::read_up_to(project, path, MAX_OUTLINED)
                    .map(|text| data_outline::outline(path, &text)),
                Held::Name | Held::Unread => continue,
            };
            let Ok(body) = body else {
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
        skipped,
        whole,
    })
}

/// Read every file again, even if it looks unchanged.
pub fn rebuild(project: &Path, cancel: &AtomicBool) -> Result<String, String> {
    open(project)?
        .execute("UPDATE source_files SET modified = -1", [])
        .map_err(error)?;
    let index = sync(project, cancel)?;
    Ok(format!("Indexed {} files.", index.files))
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

/// An indexed file that matches a search.
pub struct Match {
    pub id: i64,
    pub path: String,
    /// The file's text, or the outline of a large one.
    pub body: String,
    pub outline: bool,
}

/// The indexed files that best match any of the words. Outlines come after the files held whole:
/// they are lists of names, which match many words.
pub fn best_files(db: &Connection, query: &str, limit: usize) -> Result<Vec<Match>, String> {
    let terms = match_any(query)?;
    db.prepare_cached(
        "SELECT f.id, f.path, source_text.body, f.held = 1
         FROM source_text JOIN source_files f ON f.id = source_text.rowid
         WHERE source_text MATCH ?1 ORDER BY f.held, bm25(source_text) LIMIT ?2",
    )
    .and_then(|mut statement| {
        statement
            .query_map(params![terms, limit], |row| {
                Ok(Match {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    body: row.get(2)?,
                    outline: row.get(3)?,
                })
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
            "SELECT f.path || iif(f.held = 1, ' (outline)', ''), snippet(source_text, 0, '[', ']', ' … ', 18)
         FROM source_text JOIN source_files f ON f.id = source_text.rowid
         WHERE source_text MATCH ?1 ORDER BY f.held, bm25(source_text) LIMIT 20",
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
            modified INTEGER NOT NULL,
            held INTEGER NOT NULL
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
    fn large_code_is_read_and_large_data_is_outlined() {
        let root = tempfile::tempdir().unwrap();
        let filler = "// filler\n".repeat(60_000);
        assert!(filler.len() as u64 > MAX_TEXT_SIZE);
        fs::write(
            root.path().join("world.cs"),
            format!("class World {{\n{filler}void Tick() {{}}\n}}\n"),
        )
        .unwrap();
        let points = "12345,".repeat(100_000);
        let mesh = format!(r#"{{"Name":"Anvil","Points":[{points}0]}}"#);
        fs::write(root.path().join("mesh.json"), mesh).unwrap();
        // Written in Windows-1252.
        fs::write(root.path().join("old.cs"), b"class Old { /* \xe4 */ }").unwrap();
        let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
        assert_eq!(index.skipped, ["mesh.json"]);
        assert!(index.whole);
        for word in ["Tick", "Old", "Anvil"] {
            assert_eq!(best_files(&index.db, word, 5).unwrap().len(), 1, "{word}");
        }
        assert!(best_files(&index.db, "Anvil", 5).unwrap()[0].outline);
        assert!(best_files(&index.db, "12345", 5).unwrap().is_empty());
        let found = search(root.path(), "Anvil", &AtomicBool::new(false)).unwrap();
        assert!(found.contains("mesh.json (outline)"), "{found}");
    }

    #[test]
    fn every_file_is_listed_and_text_of_any_kind_is_read() {
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let write = |name: &str, bytes: &[u8]| fs::write(root.path().join(name), bytes).unwrap();
        write("glow.fx", b"float4 unique_glow() {}");
        write("Makefile", b"unique_make:");
        let wide: Vec<u8> = "\u{feff}unique_wide"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        write("wide.sln", &wide);
        write("logo.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR unique_image");
        write("server.pem", b"unique_secret");
        write(
            "deploy",
            b"-----BEGIN OPENSSH PRIVATE KEY-----\nunique_key\n",
        );
        // server.pem is not even listed.
        let index = sync(root.path(), &cancel).unwrap();
        assert_eq!((index.files, index.skipped.len()), (5, 0));
        let found = |query: &str| search(root.path(), query, &cancel).unwrap();
        assert!(found("unique_glow").contains("glow.fx"));
        assert!(found("unique_make").contains("Makefile"));
        assert!(found("unique_wide").contains("wide.sln"));
        for hidden in ["unique_image", "unique_secret", "unique_key"] {
            assert_eq!(found(hidden), "No indexed source matches.");
        }
        assert_eq!(sync(root.path(), &cancel).unwrap().updated, 0);
        // An image replaced by text is read.
        write("logo.png", b"unique_image as text");
        assert!(found("unique_image").contains("logo.png"));
    }

    #[test]
    fn what_git_ignores_is_left_out() {
        let root = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(
            ".gitignore",
            "# exports\n/export/\n*.tmp.php\nsnapshots/**/*.html\n!keep.tmp.php\n",
        );
        write("site/.gitignore", "Generated/\n");
        write("main.php", "<?php function unique_kept() {}");
        write("keep.tmp.php", "<?php function unique_kept() {}");
        write("draft.tmp.php", "<?php function unique_left() {}");
        write("export/page.html", "unique_left");
        write("site/export/page.html", "unique_kept");
        write("site/generated/page.html", "unique_left");
        write("snapshots/a/b/page.html", "unique_left");
        write("snapshots/a/b/notes.md", "unique_kept");
        let mut files = Vec::new();
        walk(root.path(), &AtomicBool::new(false), &mut |path, _| {
            files.push(path);
            Ok(true)
        })
        .unwrap();
        files.sort();
        assert_eq!(
            files,
            [
                ".gitignore",
                "keep.tmp.php",
                "main.php",
                "site/.gitignore",
                "site/export/page.html",
                "snapshots/a/b/notes.md"
            ]
        );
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
