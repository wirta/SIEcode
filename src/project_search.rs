// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The project's source on disk as a searchable index that is brought up to date on every use.
use crate::labels::{Label, Labels};
use crate::{code_map, code_parser, data_outline, edit_check, file_review, memory};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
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

/// Folders for temporary work, by their names without a dot or underscore before and a number
/// after.
const TEMPORARY: &[&str] = &[
    "tmp",
    "temp",
    "scratch",
    "sandbox",
    "playground",
    "backup",
    "backups",
    "trash",
];

/// Which top-level folders hold the project's own files. A folder where Git tracks nothing comes
/// after the others, but may be new code that was not added yet. Only where its name also says
/// that the work is temporary, or hides it, does it hold scratch, such as an agent's
/// experiments. Scratch gets a small part of the index and is only searched as text: a copy of
/// a file in it would otherwise pass for the project's own definition.
///
/// The user's labels come before all of this: a labelled file is never scratch, and an ignored
/// one is not looked at.
pub struct Scope {
    pub labels: Labels,
    /// In lowercase, as Git on Windows ignores case. None when Git does not tell, and then every
    /// folder is the project's own.
    tracked: Option<HashSet<String>>,
    /// Files that Git tracks although a `.gitignore` names them, and the folders above them with
    /// `/`, in lowercase. A usual rule for a build's `Debug` folder also fits one with source.
    kept: HashSet<String>,
}

impl Scope {
    /// Git is asked only after its index has changed. The answer is kept in the project's
    /// database.
    pub fn read(project: &Path, db: Option<&Connection>) -> Self {
        let mut kept = HashSet::new();
        let tracked = tracked(project, db).map(|(folders, files)| {
            for file in files.split('\0').filter(|file| !file.is_empty()) {
                kept.extend(
                    file.match_indices('/')
                        .map(|(end, _)| file[..=end].to_owned()),
                );
                kept.insert(file.to_owned());
            }
            let names = folders.split('/').filter(|name| !name.is_empty());
            names.map(str::to_owned).collect::<HashSet<_>>()
        });
        Self {
            labels: db.map(Labels::read).unwrap_or_default(),
            tracked: tracked.filter(|folders| !folders.is_empty()),
            kept,
        }
    }

    /// Whether Git tracks nothing in the top-level folder of a file, by its relative path, or of
    /// a folder, by its path and `/`.
    fn untracked(&self, relative: &str) -> bool {
        let Some((top, _)) = relative.split_once('/') else {
            return false;
        };
        let tracked = self.tracked.as_ref();
        tracked.is_some_and(|folders| !folders.contains(&top.to_lowercase()))
    }

    fn keeps(&self, relative: &str, folder: bool) -> bool {
        !self.kept.is_empty() && {
            let end = if folder { "/" } else { "" };
            self.kept
                .contains(&format!("{}{end}", relative.to_lowercase()))
        }
    }

    pub fn scratch(&self, relative: &str) -> bool {
        let top = relative.split('/').next().unwrap_or_default();
        let name = top
            .trim_start_matches('_')
            .trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '-' | '_'))
            .to_lowercase();
        (top.starts_with('.') || TEMPORARY.contains(&name.as_str()))
            && self.untracked(relative)
            && self.labels.of(relative).is_none()
    }
}

/// The top-level names that Git tracks, separated by `/`, and the tracked files that a
/// `.gitignore` names, separated by a zero. All in lowercase.
fn tracked(project: &Path, db: Option<&Connection>) -> Option<(String, String)> {
    let index = fs::metadata(git_index(project)?).ok()?;
    let stamp = format!("{} {}", index.len(), modified(&index));
    let known = db.and_then(|db| {
        db.query_row(
            "SELECT folders, kept FROM git_scope WHERE stamp = ?1",
            [&stamp],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
    });
    if known.is_some() {
        return known;
    }
    let listed = ask_git(project, &["ls-files", "-z"])?;
    // A submodule is listed only as its folder, so names without a folder count too.
    let folders: BTreeSet<&str> = listed
        .split('\0')
        .filter_map(|path| path.split('/').next())
        .filter(|name| !name.is_empty())
        .collect();
    let folders = folders.into_iter().collect::<Vec<_>>().join("/");
    let kept = ask_git(project, &["ls-files", "-ci", "--exclude-standard", "-z"])?;
    if let Some(db) = db {
        // Without this the next question asks Git again.
        let _ = db
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS git_scope(id INTEGER PRIMARY KEY,
                    stamp TEXT NOT NULL, folders TEXT NOT NULL, kept TEXT NOT NULL)",
            )
            .and_then(|()| {
                db.execute(
                    "INSERT OR REPLACE INTO git_scope VALUES (1, ?1, ?2, ?3)",
                    [&stamp, &folders, &kept],
                )
            });
    }
    Some((folders, kept))
}

/// Git's own index of the repository that the project is, or is a folder of. In a worktree
/// `.git` is a file that names the folder.
fn git_index(project: &Path) -> Option<PathBuf> {
    let git = project
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|git| git.exists())?;
    if git.is_dir() {
        return Some(git.join("index"));
    }
    let text = fs::read_to_string(&git).ok()?;
    let folder = text.trim().strip_prefix("gitdir:")?.trim();
    Some(git.parent()?.join(folder).join("index"))
}

/// What Git answers about paths, in lowercase.
fn ask_git(project: &Path, question: &[&str]) -> Option<String> {
    let mut command = crate::review::git(project).ok()?;
    command.args(question).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let output = command.output().ok()?;
    let answer = String::from_utf8_lossy(&output.stdout).to_lowercase();
    output.status.success().then_some(answer)
}

/// Visit the project's files by relative path until `visit` returns false, whatever their kind,
/// untracked folders after the others and scratch last. What the project's `.gitignore` files leave out of Git is left out here
/// too: builds, exports and backups. So are secrets and the folders of tools
/// (`file_review::allowed_component`). False when the project has more entries than are looked
/// through.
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

/// One pattern as a line of a `.gitignore` file, for labels.
pub struct Pattern(IgnoreRule);

impl Pattern {
    /// None for an empty line, a comment and a pattern that takes a path back.
    pub fn new(text: &str) -> Option<Self> {
        let rule = ignore_rules(text, "").into_iter().next()?;
        (!rule.keep).then_some(Self(rule))
    }

    /// Whether it matches a file or a folder, or a folder above it.
    pub fn covers(&self, path: &str, folder: bool) -> bool {
        let rule = std::slice::from_ref(&self.0);
        path.match_indices('/')
            .any(|(end, _)| ignored(rule, &path[..end], true))
            || ignored(rule, path, folder)
    }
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
        for (path, Known { id, held, .. }) in &known {
            if *held == Held::Whole && edit_check::defines(path) {
                keep_replaced(&tx, path, now(), None)?;
            }
            forget(&tx, *id)?;
            tx.execute("DELETE FROM source_files WHERE id = ?1", [id])
                .map_err(error)?;
        }
        tx.commit().map_err(error)?;
    }
    // Short transactions let the conversation be saved while a large project is indexed.
    for batch in changed.chunks(BATCH) {
        let tx = write(&mut db)?;
        for file in batch {
            let (path, held) = (&file.path, file.held);
            if cancel.load(Ordering::Acquire) {
                return Err("Project scan cancelled".into());
            }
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
                keep_replaced(&tx, path, file.modified, Some(body))?;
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
            forget(&tx, id)?;
            // A file that cannot be read is remembered, but has no content. One in an older
            // encoding is read with its unknown characters replaced.
            let Some(body) = body else {
                continue;
            };
            tx.prepare_cached("INSERT INTO source_text(rowid, body) VALUES (?1, ?2)")
                .and_then(|mut statement| statement.execute(params![id, body]))
                .map_err(error)?;
            if held != Held::Scratch {
                code_map::store(&tx, id, path, &body, scope.labels.tests(path))?;
            }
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
pub(crate) mod tests {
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

    /// A project of files with their text, by relative path.
    pub(crate) fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }

    /// Make a folder a Git repository that tracks these paths.
    pub(crate) fn track(root: &Path, paths: &[&str]) {
        for args in [&["init", "-q"][..], &[&["add", "-f", "--"], paths].concat()] {
            let status = crate::review::git(root)
                .unwrap()
                .args(["-c", "core.autocrlf=false"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        }
    }

    #[test]
    fn what_git_tracks_is_read_although_an_ignore_rule_names_it() {
        let root = project(&[
            (".gitignore", "[Dd]ebug/\n*.local.cs\n"),
            ("src/Sinks/Debug/DebugSink.cs", "class DebugSink { }"),
            ("src/Sinks/Debug/Notes.cs", "class Notes { }"),
            ("src/Debug/Build.cs", "class Build { }"),
            ("src/Set.local.cs", "class Set { }"),
            ("src/Other.local.cs", "class Other { }"),
        ]);
        track(
            root.path(),
            &["src/Sinks/Debug/DebugSink.cs", "src/Set.local.cs"],
        );
        let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
        let mut found: Vec<String> = index
            .db
            .prepare("SELECT path FROM source_files WHERE path LIKE 'src/%' ORDER BY path")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        found.dedup();
        assert_eq!(found, ["src/Set.local.cs", "src/Sinks/Debug/DebugSink.cs"]);
    }

    #[test]
    fn scratch_never_takes_room_from_the_project_whatever_its_folder_is_called() {
        let cancel = AtomicBool::new(false);
        let limits = Limits {
            data: 400,
            scratch: 150,
            ..LIMITS
        };
        let filler = "x".repeat(97);
        for name in [".tmp", "Scratch", "_temp2"] {
            let root = project(&[
                ("app/Till.cs", "class Till { void Open() {} }"),
                ("lists/names.json", &format!("\"{filler}\"")),
                ("lists/prices.json", &format!("\"{filler}\"")),
            ]);
            track(root.path(), &["app", "lists"]);
            for at in 0..9 {
                let path = root.path().join(name).join(format!("{at}.cs"));
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("// {filler}")).unwrap();
            }
            let index = sync_within(root.path(), &limits, &cancel).unwrap();
            let usage = &index.usage;
            assert_eq!((usage.code.files, usage.data.files), (1, 2), "{name}");
            let symbols: usize = index
                .db
                .query_row("SELECT count(*) FROM code_files", [], |row| row.get(0))
                .unwrap();
            assert_eq!(symbols, 1, "the map holds only the project's code");
            assert_eq!((usage.data.bytes, usage.scratch.files), (198, 1), "{name}");
            assert!(usage.code.left_out.is_empty() && usage.data.left_out.is_empty());
            assert_eq!(usage.scratch.left_out.len(), 8, "{name}");
            assert_eq!(index.skipped.len(), 8, "{name}");
            // The scan reaches scratch last, so it cannot use up the limit either.
            let limits = Limits {
                entries: 9,
                ..limits
            };
            // An open database cannot be deleted on Windows.
            drop(index);
            fs::remove_file(root.path().join(".siecode/local.sqlite")).unwrap();
            let index = sync_within(root.path(), &limits, &cancel).unwrap();
            assert!(!index.whole);
            assert_eq!((index.usage.code.files, index.usage.data.files), (1, 2));
        }
    }

    #[test]
    fn data_never_pushes_code_out_and_large_data_goes_first() {
        let root = project(&[
            ("a.json", &format!("\"{}\"", "x".repeat(300))),
            ("b.json", "\"small\""),
            ("main.rs", &format!("fn main() {{}} // {}", "x".repeat(300))),
        ]);
        let limits = Limits {
            data: 100,
            ..LIMITS
        };
        let index = sync_within(root.path(), &limits, &AtomicBool::new(false)).unwrap();
        assert_eq!(index.usage.code.files, 1);
        assert_eq!(index.usage.data.files, 1);
        assert_eq!(index.usage.data.left_out, ["a.json"]);
        // The settings read the same from the index alone, by the limits of a real project.
        let usage = usage(root.path()).unwrap();
        assert_eq!((usage.code.files, usage.data.files), (1, 1));
        assert_eq!(usage.data.left_out, ["a.json"]);
    }

    #[test]
    fn new_code_is_the_projects_own_before_git_tracks_it() {
        let root = project(&[
            ("Tools/kept.py", "kept = 1"),
            ("Tools/new/added.py", "added = 1"),
            ("fresh.py", "fresh = 1"),
            ("server/main.py", "def unique_serve(): pass"),
            ("tmp/server.py", "def unique_serve(): pass"),
            ("templates/page.py", "page = 1"),
        ]);
        let db = memory::database(root.path()).unwrap();
        // Before Git tracks anything, all of it is the project's own.
        assert!(!Scope::read(root.path(), Some(&db)).untracked("tmp/server.py"));
        track(root.path(), &["Tools/kept.py"]);
        let scope = Scope::read(root.path(), Some(&db));
        for path in ["tools/new/added.py", "fresh.py"] {
            assert!(!scope.untracked(path) && !scope.scratch(path), "{path}");
        }
        for path in ["server/main.py", "templates/page.py"] {
            assert!(scope.untracked(path) && !scope.scratch(path), "{path}");
        }
        assert!(scope.scratch("tmp/server.py"));
        // The new folder is mapped in full. The copy in the scratch folder is found as text,
        // after the project's own.
        let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
        let found = best_files(&index.db, "unique_serve", 5).unwrap();
        let found: Vec<_> = found.iter().map(|m| (m.path.as_str(), m.scratch)).collect();
        assert_eq!(found, [("server/main.py", false), ("tmp/server.py", true)]);
        // A project may be a folder of a repository.
        let inner = Scope::read(&root.path().join("Tools"), None);
        assert!(inner.untracked("new/added.py"));
        // Git's answer is kept until its index changes. Then the folder's definitions are read.
        db.execute("UPDATE git_scope SET folders = 'tmp'", [])
            .unwrap();
        assert!(!Scope::read(root.path(), Some(&db)).scratch("tmp/server.py"));
        track(root.path(), &["tmp"]);
        let index = sync(root.path(), &AtomicBool::new(false)).unwrap();
        assert_eq!(index.updated, 1);
        let mut found = best_files(&index.db, "unique_serve", 5).unwrap();
        found.retain(|found| found.scratch);
        assert!(found.is_empty());
    }

    #[test]
    fn files_past_the_scan_limit_stay_until_they_are_gone_from_disk() {
        let root = project(&[
            ("a/one.rs", "fn first_name() {}"),
            ("a/two.rs", "fn second_name() {}"),
        ]);
        let cancel = AtomicBool::new(false);
        assert!(sync(root.path(), &cancel).unwrap().whole);
        // Folders are visited in either order, so new files on both sides use up the limit.
        for folder in ["0", "z"] {
            for at in 0..10 {
                let path = root.path().join(folder).join(format!("{at}.txt"));
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "filler").unwrap();
            }
        }
        let limits = Limits {
            entries: 8,
            ..LIMITS
        };
        let index = sync_within(root.path(), &limits, &cancel).unwrap();
        assert!(!index.whole);
        for word in ["first_name", "second_name"] {
            assert_eq!(best_files(&index.db, word, 5).unwrap().len(), 1, "{word}");
        }
        // What is out of reach is still read again when it changes, and leaves when deleted.
        fs::write(root.path().join("a/one.rs"), "fn renamed_first() {}").unwrap();
        fs::remove_file(root.path().join("a/two.rs")).unwrap();
        let index = sync_within(root.path(), &limits, &cancel).unwrap();
        let found = |word: &str| best_files(&index.db, word, 5).unwrap().len();
        assert_eq!(
            [
                found("renamed_first"),
                found("first_name"),
                found("second_name")
            ],
            [1, 0, 0]
        );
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
