// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The project's source on disk as a searchable index that is brought up to date on every use.
mod ignore;
mod scope;

pub use ignore::Pattern;
pub use scope::Scope;

use ignore::{ignore_rules, ignored};

use crate::labels::Label;
use crate::{code_map, code_parser, data_outline, edit_check, file_review, memory};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

/// How much of a project is looked through, and how much of its text the index holds.
struct Limits {
    /// Files and folders looked through.
    entries: usize,
    /// Bytes of the project's own code. Only a guard against generated code: nothing else
    /// takes room from the code.
    code: u64,
    /// Bytes of the project's other text, such as data and documents.
    data: u64,
    /// Bytes of text in scratch folders, taken from what the project's data leaves free.
    scratch: u64,
    /// Files of text besides the project's code.
    files: usize,
}

const LIMITS: Limits = Limits {
    entries: 50_000,
    code: 256 * MB,
    data: 64 * MB,
    scratch: 8 * MB,
    files: 12_000,
};
const MB: u64 = 1024 * 1024;

/// Text that is not code, such as data and exports, is indexed whole up to this size. Of a larger
/// file only an outline is kept, so that its values do not crowd out the rest.
const MAX_TEXT_SIZE: u64 = 512 * 1024;

/// A file is read for its outline up to this size.
const MAX_OUTLINED: u64 = 16 * 1024 * 1024;
const BATCH: usize = 64;

/// Raise the last digits when the tables change.
const VERSION: i64 = code_parser::VERSION * 100 + 4;

/// How long the text that an update replaced waits for the edit check: ten minutes.
const KEPT_REPLACED: i64 = 600_000_000_000;

/// Visit the project's files by relative path until `visit` returns false, whatever their kind,
/// untracked folders after the others and scratch last. What the project's `.gitignore` files
/// leave out of Git is left out here too: builds, exports and backups. So are secrets and the
/// folders of tools (`file_review::allowed_component`). False when the project has more entries
/// than are looked through.
pub fn walk(
    project: &Path,
    cancel: &AtomicBool,
    visit: &mut dyn FnMut(String, &fs::DirEntry) -> Result<bool, String>,
) -> Result<bool, String> {
    let scope = Scope::read(project, memory::database(project).ok().as_ref());
    walk_within(project, &scope, LIMITS.entries, cancel, visit)
}

fn walk_within(
    project: &Path,
    scope: &Scope,
    limit: usize,
    cancel: &AtomicBool,
    visit: &mut dyn FnMut(String, &fs::DirEntry) -> Result<bool, String>,
) -> Result<bool, String> {
    let mut top = Vec::new();
    if let Ok(text) = fs::read_to_string(project.join(".git/info/exclude")) {
        top.extend(ignore_rules(&text, ""));
    }
    let mut dirs = vec![(project.to_owned(), String::new(), Rc::new(top), false)];
    let mut later = Vec::new();
    let mut entries = 0;
    while let Some((dir, folder, inherited, hidden)) = dirs.pop().or_else(|| later.pop()) {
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
            if entries >= limit {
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
            // In an ignored folder only what Git tracks all the same is the project's.
            let hidden = hidden || ignored(&rules, &relative, kind.is_dir());
            if hidden && !scope.keeps(&relative, kind.is_dir()) {
                continue;
            }
            let left_out = if kind.is_dir() {
                scope.labels.ignores_folder(&relative)
            } else {
                scope.labels.of(&relative) == Some(Label::Ignore)
            };
            if left_out {
                continue;
            }
            if kind.is_dir() {
                if memory::ensure_contained(project, &path).is_ok() {
                    let folder = format!("{relative}/");
                    let next = (path, folder, Rc::clone(&rules), hidden);
                    if scope.scratch(&next.1) {
                        later.insert(0, next);
                    } else if scope.untracked(&next.1) {
                        later.push(next);
                    } else {
                        dirs.push(next);
                    }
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
    /// The text of a file in a folder for temporary work, whose definitions the map leaves out.
    Scratch = 4,
}

impl From<i64> for Held {
    fn from(kept: i64) -> Self {
        match kept {
            1 => Self::Outline,
            2 => Self::Name,
            3 => Self::Unread,
            4 => Self::Scratch,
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

/// Visit each of the project's own files with how much of it the index is to hold, without
/// bringing it up to date.
pub fn each(project: &Path, visit: &mut dyn FnMut(String, Held)) -> Result<(), String> {
    let db = open(project).ok();
    let scope = Scope::read(project, db.as_ref());
    // What the index knows spares opening the files; without it they are all opened.
    let mut known = db.and_then(|db| known(&db).ok()).unwrap_or_default();
    let cancel = AtomicBool::new(false);
    walk_within(
        project,
        &scope,
        LIMITS.entries,
        &cancel,
        &mut |path, entry| {
            if !scope.scratch(&path)
                && let Ok(info) = entry.metadata()
            {
                let unchanged = unchanged(known.remove(&path), &info);
                let held = held(project, &path, info.len(), unchanged);
                visit(path, held);
            }
            Ok(true)
        },
    )?;
    Ok(())
}

/// How much of one part of the project's text the index holds.
#[derive(Default)]
pub struct Part {
    pub files: usize,
    pub bytes: u64,
    pub limit: u64,
    /// Text files known only by name, for their size or because the part is full.
    pub left_out: Vec<String>,
}

/// What fills the index: the project's own code, its other text, and the text of scratch folders.
#[derive(Default)]
pub struct Usage {
    pub code: Part,
    pub data: Part,
    pub scratch: Part,
}

/// The parts of [`Usage`], in the order in which they are given room.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Share {
    Code,
    Data,
    Scratch,
}

impl Usage {
    fn new(limits: &Limits) -> Self {
        let part = |limit| Part {
            limit,
            ..Part::default()
        };
        Self {
            code: part(limits.code),
            data: part(limits.data),
            scratch: part(limits.scratch),
        }
    }

    /// Whether a file that takes this many bytes still fits.
    fn fits(&self, share: Share, bytes: u64, limits: &Limits) -> bool {
        if share == Share::Code {
            return self.code.bytes + bytes <= limits.code;
        }
        self.data.files + self.scratch.files < limits.files
            && self.data.bytes + self.scratch.bytes + bytes <= limits.data
            && (share == Share::Data || self.scratch.bytes + bytes <= limits.scratch)
    }

    fn count(&mut self, share: Share, path: &str, size: u64, held: Held) {
        let part = match share {
            Share::Code => &mut self.code,
            Share::Data => &mut self.data,
            Share::Scratch => &mut self.scratch,
        };
        match held {
            Held::Whole | Held::Outline | Held::Scratch => {
                part.files += 1;
                part.bytes += room(size, held);
            }
            Held::Unread => part.left_out.push(path.to_owned()),
            Held::Name => {}
        }
    }
}

fn share(scope: &Scope, path: &str) -> Share {
    if scope.scratch(path) {
        Share::Scratch
    } else if code_parser::supports(path) {
        Share::Code
    } else {
        Share::Data
    }
}

/// How many bytes of the index a file is counted as.
fn room(size: u64, held: Held) -> u64 {
    match held {
        Held::Whole | Held::Scratch => size,
        Held::Outline => data_outline::MAX_OUTLINE as u64,
        Held::Name | Held::Unread => 0,
    }
}

/// How much of the project the index holds, as it was last brought up to date.
pub fn usage(project: &Path) -> Result<Usage, String> {
    let db = open(project)?;
    let scope = Scope::read(project, Some(&db));
    let mut usage = Usage::new(&LIMITS);
    let mut files: Vec<_> = known(&db)?.into_iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, known) in files {
        usage.count(share(&scope, &path), &path, known.size, known.held);
    }
    Ok(usage)
}

/// A file as it is on disk now, and how much of it the index has and is to have.
struct Found {
    path: String,
    size: u64,
    modified: i64,
    before: Option<Held>,
    held: Held,
}

fn look(
    project: &Path,
    scope: &Scope,
    path: String,
    info: &fs::Metadata,
    known: &mut HashMap<String, Known>,
) -> Found {
    let before = unchanged(known.remove(&path), info);
    let held = match held(project, &path, info.len(), before) {
        Held::Whole if scope.scratch(&path) => Held::Scratch,
        held => held,
    };
    Found {
        path,
        size: info.len(),
        modified: modified(info),
        before,
        held,
    }
}

/// Give the files room in the index: the project's code first, then its other text and scratch
/// last. Within a part what stands beside tracked files comes first, and then the smallest, so
/// that a few large files are left out rather than many small ones.
fn allot(found: &mut [Found], scope: &Scope, limits: &Limits) -> Usage {
    let mut usage = Usage::new(limits);
    found.sort_by_cached_key(|file| {
        let path = &file.path;
        let room = room(file.size, file.held);
        (
            share(scope, path),
            scope.untracked(path),
            room,
            path.clone(),
        )
    });
    for file in found {
        let share = share(scope, &file.path);
        let read = !matches!(file.held, Held::Name | Held::Unread);
        if read && !usage.fits(share, room(file.size, file.held), limits) {
            file.held = Held::Unread;
        }
        usage.count(share, &file.path, file.size, file.held);
    }
    for part in [&mut usage.code, &mut usage.data, &mut usage.scratch] {
        part.left_out.sort();
    }
    usage
}

/// What is in the index and how it got there.
pub struct Index {
    pub db: Connection,
    pub files: usize,
    /// Files read for this call, because they were new or had changed.
    pub updated: usize,
    pub removed: usize,
    /// Text files not held whole: large ones, and those past what a project may have. The
    /// project's own come before scratch.
    pub skipped: Vec<String>,
    pub usage: Usage,
    pub scope: Scope,
    /// False when the project has more entries than were looked through.
    pub whole: bool,
}

/// Bring the index up to date with the files on disk. Only changed files are read, whoever
/// changed them. Every query starts here, so nothing else needs to announce its edits.
pub fn sync(project: &Path, cancel: &AtomicBool) -> Result<Index, String> {
    sync_within(project, &LIMITS, cancel)
}

fn sync_within(project: &Path, limits: &Limits, cancel: &AtomicBool) -> Result<Index, String> {
    let mut db = open(project)?;
    let scope = Scope::read(project, Some(&db));
    let mut known = known(&db)?;
    let mut found = Vec::new();
    let entries = limits.entries;
    let whole = walk_within(project, &scope, entries, cancel, &mut |relative, entry| {
        if let Ok(info) = entry.metadata() {
            found.push(look(project, &scope, relative, &info, &mut known));
        }
        Ok(true)
    })?;
    if !whole {
        // The scan stopped before it had seen everything, so a file it did not see may still be
        // there. Only one that is gone from disk leaves the index.
        for path in known.keys().cloned().collect::<Vec<_>>() {
            if let Ok(info) = fs::symlink_metadata(project.join(&path))
                && info.is_file()
            {
                found.push(look(project, &scope, path, &info, &mut known));
            }
        }
    }
    let usage = allot(&mut found, &scope, limits);
    let files = found.len();
    let mut skipped: Vec<String> = found
        .iter()
        .filter(|file| matches!(file.held, Held::Outline | Held::Unread))
        .map(|file| file.path.clone())
        .collect();
    skipped.sort_by_cached_key(|path| (scope.scratch(path), path.clone()));
    let changed: Vec<Found> = found
        .into_iter()
        .filter(|file| file.before != Some(file.held))
        .collect();
    let removed = known.len();
    if removed > 0 {
        let tx = write(&mut db)?;
        drop_gone(project, &tx, &known)?;
        tx.commit().map_err(error)?;
    }
    // Short transactions let the conversation be saved while a large project is indexed.
    for batch in changed.chunks(BATCH) {
        let tx = write(&mut db)?;
        for file in batch {
            if cancel.load(Ordering::Acquire) {
                return Err("Project scan cancelled".into());
            }
            read(project, &tx, &scope, file)?;
        }
        tx.commit().map_err(error)?;
    }
    Ok(Index {
        db,
        files,
        updated: changed.len(),
        removed,
        skipped,
        usage,
        scope,
        whole,
    })
}

/// Take files that are gone from disk out of the index.
fn drop_gone(project: &Path, tx: &Connection, gone: &HashMap<String, Known>) -> Result<(), String> {
    for (path, Known { id, held, .. }) in gone {
        if *held == Held::Whole && edit_check::defines(path) {
            keep_replaced(tx, path, gone_since(project, path), None)?;
        }
        forget(tx, *id)?;
        tx.execute("DELETE FROM source_files WHERE id = ?1", [id])
            .map_err(error)?;
    }
    Ok(())
}

/// The latest time a file that is gone can have gone at: when its folder last changed, or the
/// nearest one above it that is still there. A file moved earlier is so not put down to the
/// command that runs when the index notices.
fn gone_since(project: &Path, path: &str) -> i64 {
    let file = project.join(path);
    let folders = file.ancestors().skip(1);
    let folder = folders
        .take_while(|folder| folder.starts_with(project))
        .find_map(|folder| fs::metadata(folder).ok());
    folder.map_or_else(now, |info| modified(&info).min(now()))
}

/// Put what a file holds now in the index, as much of it as it was given room for.
fn read(project: &Path, tx: &Connection, scope: &Scope, file: &Found) -> Result<(), String> {
    let (path, held) = (&file.path, file.held);
    let body = match held {
        Held::Whole | Held::Scratch => file_review::read_lossy(project, path).ok(),
        Held::Outline => file_review::read_up_to(project, path, MAX_OUTLINED)
            .ok()
            .map(|text| data_outline::outline(path, &text)),
        Held::Name | Held::Unread => None,
    };
    if held == Held::Whole
        && let Some(body) = &body
        && edit_check::defines(path)
    {
        keep_replaced(tx, path, file.modified, Some(body))?;
    }
    let id = tx
        .query_row(
            "INSERT INTO source_files(path, size, modified, held) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(path) DO UPDATE SET size = ?2, modified = ?3, held = ?4
             RETURNING id",
            params![path, file.size, file.modified, held as i64],
            |row| row.get(0),
        )
        .map_err(error)?;
    forget(tx, id)?;
    // A file that cannot be read is remembered, but has no content. One in an older encoding is
    // read with its unknown characters replaced.
    let Some(body) = body else {
        return Ok(());
    };
    tx.prepare_cached("INSERT INTO source_text(rowid, body) VALUES (?1, ?2)")
        .and_then(|mut statement| statement.execute(params![id, body]))
        .map_err(error)?;
    if held == Held::Scratch {
        return Ok(());
    }
    code_map::store(tx, id, path, &body, scope.labels.tests(path))
}

/// Keep the text that the index has of a file before an update replaces it, unless the text
/// stays the same. A question about the project may update the index between a command and the
/// edit check that follows it.
fn keep_replaced(
    tx: &Connection,
    path: &str,
    modified: i64,
    body: Option<&str>,
) -> Result<(), String> {
    tx.prepare_cached(
        "INSERT INTO source_replaced(path, modified, body)
         SELECT f.path, ?2, t.body FROM source_files f JOIN source_text t ON t.rowid = f.id
         WHERE f.path = ?1 AND f.held = 0 AND t.body IS NOT ?3",
    )
    .and_then(|mut statement| statement.execute(params![path, modified, body]))
    .map_err(error)?;
    tx.prepare_cached("DELETE FROM source_replaced WHERE modified < ?1")
        .and_then(|mut statement| statement.execute([now() - KEPT_REPLACED]))
        .map(|_| ())
        .map_err(error)
}

/// The code files that changed on disk after `since`, in nanoseconds of Unix time, with the
/// text that the index had of each before the first of its changes. The index is up to date
/// after this, and each change is given once.
pub fn replaced(
    project: &Path,
    since: i64,
    cancel: &AtomicBool,
) -> Result<(Index, Vec<(String, String)>), String> {
    let index = sync(project, cancel)?;
    let found = index
        .db
        .prepare(
            "SELECT path, body FROM source_replaced WHERE id IN
                (SELECT min(id) FROM source_replaced WHERE modified >= ?1 GROUP BY path)
             ORDER BY path",
        )
        .and_then(|mut statement| {
            statement
                .query_map([since], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<(String, String)>, _>>()
        })
        .map_err(error)?;
    if !found.is_empty() {
        let paths: Vec<&str> = found.iter().map(|(path, _)| path.as_str()).collect();
        looked_into(&index.db, &paths)?;
    }
    Ok((index, found))
}

/// Forget what an update replaced in some files, whose changes were looked into already.
pub fn looked_into(db: &Connection, paths: &[&str]) -> Result<(), String> {
    for path in paths {
        db.execute("DELETE FROM source_replaced WHERE path = ?1", [path])
            .map_err(error)?;
    }
    Ok(())
}

/// Nanoseconds of Unix time, as `source_files.modified` has them.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos() as i64)
}

/// The project's files as they are on disk now, by path, and its scratch folders as patterns.
pub fn paths(project: &Path) -> Result<(Vec<String>, BTreeSet<String>), String> {
    let index = sync(project, &AtomicBool::new(false))?;
    let mut paths: Vec<String> = known(&index.db)?.into_keys().collect();
    paths.sort();
    let scratch = paths
        .iter()
        .filter(|path| index.scope.scratch(path))
        .filter_map(|path| Some(format!("/{}/", path.split_once('/')?.0)))
        .collect();
    Ok((paths, scratch))
}

/// Have some files read again before the next question, even if they look unchanged.
pub fn read_again(project: &Path, chosen: impl Fn(&str) -> bool) -> Result<(), String> {
    let mut db = open(project)?;
    let known = known(&db)?;
    let tx = write(&mut db)?;
    for (_, Known { id, .. }) in known.iter().filter(|(path, _)| chosen(path)) {
        tx.execute("UPDATE source_files SET modified = -1 WHERE id = ?1", [id])
            .map_err(error)?;
    }
    tx.commit().map_err(error)
}

/// Read every file again, even if it looks unchanged.
pub fn rebuild(project: &Path, cancel: &AtomicBool) -> Result<String, String> {
    open(project)?
        .execute("UPDATE source_files SET modified = -1", [])
        .map_err(error)?;
    let index = sync(project, cancel)?;
    Ok(format!("Indexed {} files.", index.files))
}

/// Whether a word joins others in a sentence and says nothing about what is looked for.
pub fn common(word: &str) -> bool {
    const COMMON: &[&str] = &[
        "a", "about", "after", "an", "and", "are", "as", "at", "be", "been", "before", "by", "can",
        "could", "do", "does", "for", "from", "has", "have", "how", "if", "in", "into", "is", "it",
        "its", "no", "not", "of", "on", "only", "or", "our", "should", "so", "such", "than",
        "that", "the", "their", "them", "then", "there", "these", "they", "this", "those", "to",
        "too", "was", "were", "what", "when", "where", "which", "while", "who", "why", "will",
        "with", "without", "would", "you", "your",
    ];
    COMMON.contains(&word)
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
    /// Whether the file is in a folder for temporary work.
    pub scratch: bool,
}

/// The indexed files that best match any of the words. Outlines come after the files held whole:
/// they are lists of names, which match many words. Scratch comes last.
pub fn best_files(db: &Connection, query: &str, limit: usize) -> Result<Vec<Match>, String> {
    let terms = match_any(query)?;
    db.prepare_cached(
        "SELECT f.id, f.path, source_text.body, f.held = 1, f.held = 4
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
                    scratch: row.get(4)?,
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
         DROP TABLE IF EXISTS source_replaced;
         CREATE VIRTUAL TABLE source_text USING fts5(body);
         CREATE TABLE source_replaced(
            id INTEGER PRIMARY KEY,
            path TEXT NOT NULL,
            modified INTEGER NOT NULL,
            body TEXT NOT NULL
         );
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
pub(crate) mod tests;
