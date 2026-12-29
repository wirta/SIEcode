// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What an edit leaves behind: a definition it removed, or a function whose parameters it
//! changed, that other places still name. A compiler sees the code that names it, but not a
//! member named in a string for reflection, a shader parameter set by name, data or a
//! document. The notice lists those first and only counts the code that a compiler checks.
//! The agent hears it without asking: Claude Code runs `siecode hook` (`hook.rs`) after each edit
//! and command, Codex is told while its turn runs and the local agent finds it in the result.
//!
//! An edit tool says which file it changed and what the file held before. A command does not,
//! so [`after_command`] compares the files that changed on disk while it ran with the text that
//! the index had of them. That way a script, `sed` and `git apply` are checked alike.

pub mod command;

use crate::labels::Labels;
use crate::{code_parser, file_review, memory, project_search, short_text};
use regex::Regex;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// Names reported for one edit.
const MAX_NAMES: usize = 4;
/// Names looked up for one edit. An edit that removes more is a rewrite.
const MAX_CHECKED: usize = 64;
/// Places shown for one name.
const MAX_PLACES: usize = 5;
/// Files searched for one name, best matches first.
const MAX_FILES: usize = 200;
/// Files looked into after one command. One that changes more is a rewrite of the project.
const MAX_CHANGED: usize = 200;
/// How long the agent waits for the check after a command. The index keeps what it has read by
/// then, so a large project's first check goes on after the next command.
const MAX_WAIT: Duration = Duration::from_secs(8);
/// How much earlier than a command a file's time may be, as clocks and file systems round it.
const SLACK: Duration = Duration::from_secs(2);
/// What each check did, in the project, while debug learning is on.
pub const LOG: &str = ".siecode/debug/edit-check.log";

/// What the edit of one file left behind, as [`check`]. `by` names the tool, for the log.
pub fn after_edit(
    project: &Path,
    by: &str,
    path: &str,
    before: &str,
    after: &str,
) -> Option<String> {
    let began = Instant::now();
    let notice = check(project, path, before, after);
    note(project, by, began, path, notice.as_deref());
    notice
}

/// What a command left behind that ran for `ran` until now: as [`check`], for every file that
/// changed on disk meanwhile. `by` names who ran it, for the log.
pub fn after_command(project: &Path, by: &str, command: &str, ran: Duration) -> Option<String> {
    if command::only_reads(command) || !project.join(".siecode/local.sqlite").is_file() {
        return None;
    }
    let began = Instant::now();
    let since = Duration::from_nanos(project_search::now().max(0) as u64)
        .saturating_sub(ran + SLACK)
        .as_nanos() as i64;
    let (outcome, notice) = match changed_since(project, since) {
        Err(error) => (error, None),
        // Moving between versions changes files on both sides of a name.
        Ok(_) if command::moves_versions(command) => ("moved between versions".into(), None),
        Ok((_, files)) if files.is_empty() => ("no code changed".into(), None),
        Ok((_, files)) if files.len() > MAX_CHANGED => {
            (format!("{} files, too many to check", files.len()), None)
        }
        Ok((index, files)) => {
            let names: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
            let names = names.join(", ");
            let until = Some(began + MAX_WAIT);
            (names, check_files(project, &files, Some(index), until))
        }
    };
    note(project, by, began, &outcome, notice.as_deref());
    notice
}

/// The code files that changed on disk since a time, with the index of what they hold now.
fn changed_since(
    project: &Path,
    since: i64,
) -> Result<(project_search::Index, Vec<Changed>), String> {
    let (index, files) = in_time(|late| project_search::replaced(project, since, late))?;
    let files = files
        .into_iter()
        .map(|(path, before)| {
            // A file that is gone defines nothing.
            let after = file_review::read_lossy(project, &path).unwrap_or_default();
            Changed {
                path,
                before,
                after,
            }
        })
        .collect();
    Ok((index, files))
}

/// Do something with the index that is told to stop when the agent has waited long enough.
fn in_time<T>(act: impl FnOnce(&AtomicBool) -> T) -> T {
    let late = Arc::new(AtomicBool::new(false));
    let (done, waits) = std::sync::mpsc::channel::<()>();
    let timer = std::thread::spawn({
        let late = Arc::clone(&late);
        move || {
            if waits.recv_timeout(MAX_WAIT) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                late.store(true, Ordering::Release);
            }
        }
    });
    let result = act(&late);
    drop(done);
    let _ = timer.join();
    result
}

/// With debug learning on, keep what a check looked at and whether it said something, so that a
/// check that saw nothing can be told from one that found nothing.
fn note(project: &Path, by: &str, began: Instant, what: &str, notice: Option<&str>) {
    if crate::model_settings::ModelSettings::debug_learning() {
        record(project, by, began.elapsed(), what, notice);
    }
}

fn record(project: &Path, by: &str, took: Duration, what: &str, notice: Option<&str>) {
    let said = notice.map_or("silent", |_| "notice");
    let what = short_text(what, 300);
    let line = format!("{by}  {} ms  {said}  {what}", took.as_millis());
    let _ = memory::record_line(project, LOG, &line);
}

#[derive(Clone, Copy, PartialEq)]
enum Change {
    Removed,
    Parameters,
}

/// A file that an edit or a command changed.
pub struct Changed {
    pub path: String,
    pub before: String,
    /// Empty when the file is gone.
    pub after: String,
}

/// What the notice after an edit says about one name.
struct Left<'a> {
    path: &'a str,
    name: &'a str,
    change: Change,
    /// Whether other files define the name too.
    elsewhere: bool,
    /// The places that no compiler checks, in the notice's order.
    listed: Vec<Place>,
    /// Code that a compiler checks, which the next build names, so it is only counted.
    checked: Vec<Place>,
}

/// A count and the files it is in, such as `2 code references in 1 file`.
fn counted(count: usize, what: &str, files: usize) -> String {
    let s = |n: usize| if n == 1 { "" } else { "s" };
    format!("{count} {what}{} in {files} file{}", s(count), s(files))
}

/// How a place names something, in the order the notice lists them: what fails only when
/// the program runs comes before what is only out of date.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum How {
    String,
    Data,
    Code,
    Comment,
    Document,
}

impl How {
    fn label(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::String => "in a string",
            Self::Data => "in data",
            Self::Comment => "in a comment",
            Self::Document => "in documentation",
        }
    }
}

struct Place {
    how: How,
    path: String,
    line: usize,
    text: String,
    /// Whether the line writes the name after its type or module, as in
    /// `project_search::walk`, which names the definition as plainly as a distinctive name.
    qualified: bool,
    /// Whether the line writes the name as a member of something: after a dot.
    member: bool,
    /// Whether the line gives the name to something that reaches a member by its name, or
    /// names the definition's type too.
    reaches: bool,
}

impl Place {
    fn row(&self) -> String {
        format!(
            "{}:{} {}: {}",
            self.path,
            self.line,
            self.how.label(),
            self.text
        )
    }
}

/// Places by kind, then by file and line.
fn order(places: &mut [Place]) {
    places.sort_by_cached_key(|place| (place.how, place.path.clone(), place.line));
}

/// Whether a compiler checks the code in `path` that names a definition in `defined_in`:
/// both are in one language that is compiled before it runs.
fn compiled(path: &str, defined_in: &str) -> bool {
    let compiled = |path: &str| {
        matches!(
            path.rsplit_once('.').map(|(_, extension)| extension),
            Some("rs" | "cs" | "ts" | "tsx" | "mts" | "cts")
        )
    };
    compiled(path)
        && compiled(defined_in)
        && code_parser::family(path) == code_parser::family(defined_in)
}

/// Whether a file other than `paths` defines `name` too, so that what names it may mean that
/// one. The map does not read shaders, and effects often declare the same parameter.
fn shared(
    db: Option<&Connection>,
    files: &[project_search::Match],
    name: &str,
    paths: &[&str],
) -> bool {
    db.is_some_and(|db| defined_elsewhere(db, name, paths))
        || files.iter().any(|file| {
            !paths.contains(&file.path.as_str())
                && shader(&file.path)
                && shader_names(&file.body).contains(name)
        })
}

/// The type or module that a scope ends with, such as `Renderer` in `Drizzle::Renderer`.
fn owner(scope: &str) -> &str {
    let last = scope
        .rsplit(['.', ':', '/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or_default();
    last.split(['<', '[', '(']).next().unwrap_or_default()
}

/// Whether a file names one of the owners as a whole word, or none are known. Where other
/// files define a name too, a string in such a file more likely means this definition.
fn names_owner(text: &str, owners: &BTreeSet<String>) -> bool {
    owners.is_empty()
        || owners
            .iter()
            .any(|owner| occurrences(text, owner).next().is_some())
}

/// Whether a string in the definition's own language may call a function by its name. Rust
/// has no reflection, so a Rust string that names a Rust function or macro is a tool's or a
/// key's name.
fn calls_by_name(family: &str, callable: bool) -> bool {
    !(callable && family == "crate")
}

/// Whether a place in a file, whose text is `body`, may name a definition of `family`
/// called `name`, as far as its language tells. Code in another language that names a common
/// word means its own, unless it writes the word after the definition's type or module. A
/// common word in a string is more often text than a name, so the line must also name the type
/// or give the word to something that reaches a member by its name, or the file import the module.
fn may_name(place: &Place, family: &str, name: &str, defined: &Defined, body: &str) -> bool {
    let same = code_parser::family(&place.path) == family;
    match place.how {
        How::String => {
            // Code sets what a shader declares by its name as a rule.
            let means = distinctive(name)
                || place.reaches
                || defined.owners.is_empty()
                || same && imports(body, defined);
            place.qualified || (!same || calls_by_name(family, defined.callable)) && means
        }
        // `image.paste(...)` calls a method of something else than the module's own function.
        How::Code if same && defined.free && place.member && !place.qualified => {
            imports(body, defined)
        }
        How::Code => place.qualified || same || distinctive(name),
        _ => true,
    }
}

/// Whether another file now has what an edit removed from the same type: a file of the same
/// change, or another part of a C# class. A file that had a type of its own by that name all
/// along is a copy.
fn moved(db: &Connection, name: &str, file: &Changed, all: &[Changed], defined: &Defined) -> bool {
    let found = db
        .prepare_cached(
            "SELECT s.scope, f.path, EXISTS(SELECT 1 FROM code_symbols t WHERE t.file = s.file
                AND t.signature LIKE '%partial %' AND s.scope LIKE '%' || t.name)
             FROM code_symbols s JOIN source_files f ON f.id = s.file
             WHERE s.name = ?1 AND f.path <> ?2 AND s.kind <> 'impl'",
        )
        .and_then(|mut statement| {
            statement
                .query_map([name, file.path.as_str()], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?
                .collect::<Result<Vec<(String, String, bool)>, _>>()
        });
    found.is_ok_and(|found| {
        found.iter().any(|(scope, path, partial)| {
            defined.owners.contains(owner(scope))
                && (*partial || all.iter().any(|other| other.path == *path))
        })
    })
}

/// Whether a file imports a module that holds the definition itself, not in a type. The
/// module's name alone may be any word.
fn imports(text: &str, defined: &Defined) -> bool {
    defined.free
        && text.lines().any(|line| {
            let line = line.trim_start();
            ["from ", "import ", "use ", "mod ", "using "]
                .iter()
                .any(|start| line.starts_with(start))
                && names_owner(line, &defined.owners)
        })
}

/// Whether code that ends right before a string takes the string as the name of something to
/// reach, as in `invoke("walk")` or `GetMethod("Walk")`.
fn reaches_by_name(before: &str) -> bool {
    static REACHES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:attr|bind|call|command|dispatch|field|function|handler|invoke|member|method|",
            r"parameters?|property|rpc|symbol|type)\w*\s*(?:<[^<>]*>)?\s*[(\[][^()\[\]]*$"
        ))
        .expect("reach by name pattern")
    });
    REACHES.is_match(before)
}

/// Whether the string after this code is a name in stored data, as in
/// `[JsonPropertyName("price")]`, which stays when the member gets another name.
fn names_data(before: &str) -> bool {
    static STORED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(?:json|xml|yaml|bson|csv|column|table)\w*\s*\(\s*[^()]*$"#)
            .expect("stored name pattern")
    });
    STORED.is_match(before)
}

/// Where other files name `name` in ways that no compiler checks: strings that may bind it
/// by name, data, code in another language that names a distinctive name or writes the name
/// after the definition's type or module, and comments and documents that do. An archive
/// folder holds history and is left out. `definitions` holds the path and scope of each part
/// of the definition, and `kind` is the map's word for what it is. The map links code in the
/// definition's own language. Each place is its `path:line` and its row as the notice after an
/// edit reads. Where other files define the name too, only strings and lines that write the
/// name after the type or module count, in files that name the type or module. The flag then
/// says that a string among the places may still mean the other definition.
pub fn named_outside_code(
    db: &Connection,
    labels: &Labels,
    name: &str,
    kind: &str,
    definitions: &[(&str, &str)],
) -> (Vec<(String, String)>, bool) {
    // As after an edit, shorter names are too common to look for.
    if name.chars().count() < 3 || definitions.is_empty() {
        return (Vec::new(), false);
    }
    let paths: Vec<&str> = definitions.iter().map(|(path, _)| *path).collect();
    let owners: BTreeSet<String> = definitions
        .iter()
        .map(|(_, scope)| owner(scope))
        .filter(|owner| !owner.is_empty())
        .map(str::to_owned)
        .collect();
    let defined = Defined {
        owners,
        callable: matches!(kind, "fn" | "method" | "macro"),
        free: !in_type(kind),
        ..Defined::default()
    };
    let owners = &defined.owners;
    let files = project_search::best_files(db, name, MAX_FILES).unwrap_or_default();
    let elsewhere = shared(Some(db), &files, name, &paths);
    let family = code_parser::family(paths[0]);
    let mut places: Vec<_> = files
        .iter()
        .filter(|file| {
            !paths.contains(&file.path.as_str())
                && !file.outline
                && !file.scratch
                && !labels.history(&file.path)
                && (!elsewhere || names_owner(&file.body, owners))
        })
        .flat_map(|file| {
            let places = scan(&file.path, &file.body, name, &defined);
            places.into_iter().map(move |place| (place, &file.body))
        })
        .filter(|(place, body)| match place.how {
            How::String => may_name(place, family, name, &defined, body),
            // Where other files define the name, a line that writes it after the type or
            // module still means this definition.
            _ if elsewhere && !place.qualified => false,
            How::Code => {
                code_parser::family(&place.path) != family
                    && may_name(place, family, name, &defined, body)
            }
            _ => true,
        })
        .map(|(place, _)| place)
        .collect();
    order(&mut places);
    let ambiguous = elsewhere && places.iter().any(|place| place.how == How::String);
    let places = places
        .iter()
        .map(|place| (format!("{}:{}", place.path, place.line), place.row()))
        .collect();
    (places, ambiguous)
}

/// What other places still name what the edit of `path` removed or changed, as a notice for
/// the agent. Nothing when nothing does. Other files are searched only in a project that
/// SIECode already indexes.
pub fn check(project: &Path, path: &str, before: &str, after: &str) -> Option<String> {
    let file = Changed {
        path: path.to_owned(),
        before: before.to_owned(),
        after: after.to_owned(),
    };
    check_change(project, &[file])
}

/// As [`check`], for an edit of several files at once.
pub fn check_change(project: &Path, files: &[Changed]) -> Option<String> {
    check_files(project, files, None, None)
}

/// A name that an edit removed or changed.
struct Asked<'a> {
    file: &'a Changed,
    name: String,
    change: Change,
    defined: Defined,
}

/// What the edit of one file removed or changed.
fn asked<'a>(labels: &Labels, file: &'a Changed) -> Vec<Asked<'a>> {
    let Changed {
        path,
        before,
        after,
    } = file;
    if labels.archive(path) {
        return Vec::new();
    }
    let tests = labels.tests(path);
    let old = definitions(path, before, tests);
    if old.is_empty() {
        return Vec::new();
    }
    // Most edits change only a body, and a large file takes long to read again. A definition
    // can go only where its name is written less often, and parameters change only where
    // a function's header or its overloads do.
    let (old_lines, new_lines) = changed_lines(before, after);
    let (was, is) = (&before[old_lines.clone()], &after[new_lines]);
    // How often the changed lines name `name` before and after the edit. Words are counted
    // once, since a rewrite changes every line of a file that defines thousands of names.
    let (was_words, is_words) = (words(was), words(is));
    let times = |name: &str| {
        if name.chars().all(word_char) {
            let times = |words: &HashMap<&str, usize>| words.get(name).copied().unwrap_or(0);
            (times(&was_words), times(&is_words))
        } else {
            (count(was, name), count(is, name))
        }
    };
    let reached = old.iter().any(|(name, defined)| {
        let (gone, added) = times(name);
        let header =
            |&(start, end): &(usize, usize)| start <= old_lines.end && end >= old_lines.start;
        gone > added
            || (defined.lists.is_some() && (gone != added || defined.headers.iter().any(header)))
    });
    if !reached {
        return Vec::new();
    }
    let new = definitions(path, after, tests);
    let mut asked = Vec::new();
    for (name, defined) in old {
        let change = match new.get(&name) {
            // A parser that lost its place in a broken edit forgets definitions it still
            // reads, so the name itself must have gone from the text too.
            None if {
                let (gone, added) = times(&name);
                added < gone
            } =>
            {
                Change::Removed
            }
            Some(now) if defined.lists.is_some() && now.lists != defined.lists => {
                Change::Parameters
            }
            _ => continue,
        };
        asked.push(Asked {
            file,
            name,
            change,
            defined,
        });
    }
    if asked.len() > MAX_CHECKED {
        asked.clear();
    }
    asked
}

/// As [`check`], for all the files of one change. `index` is the project's index, if the caller
/// just brought it up to date, and the search ends at `until`. Where a function's parameters
/// changed, a string on a line that the change rewrote in another of its files is the agent's
/// own update of the call.
fn check_files(
    project: &Path,
    files: &[Changed],
    index: Option<project_search::Index>,
    until: Option<Instant>,
) -> Option<String> {
    let late = || until.is_some_and(|until| Instant::now() > until);
    let command = index.is_some();
    let indexed = command || project.join(".siecode/local.sqlite").is_file();
    let labels = indexed
        .then(|| memory::database(project).ok())
        .flatten()
        .map_or_else(Labels::default, |db| Labels::read(&db));
    let mut asked_all = Vec::new();
    for file in files {
        if late() {
            break;
        }
        asked_all.extend(asked(&labels, file));
    }
    if asked_all.is_empty() {
        return None;
    }
    let index = index.or_else(|| {
        let never = AtomicBool::new(false);
        let index = indexed.then(|| project_search::sync(project, &never).ok())??;
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        let _ = project_search::looked_into(&index.db, &paths);
        Some(index)
    });
    let db = index.as_ref().map(|index| &index.db);
    let mut found = Vec::new();
    for asked in &asked_all {
        if late() {
            break;
        }
        found.extend(left(index.as_ref(), &labels, files, asked));
    }
    if found.is_empty() {
        return None;
    }
    if let Some(db) = db {
        let _ = remember(db, &found, &asked_all);
    }
    Some(notice(found, command))
}

/// What still names one name that a change of `files` removed or changed.
fn left<'a>(
    index: Option<&project_search::Index>,
    labels: &Labels,
    files: &[Changed],
    asked: &'a Asked<'_>,
) -> Option<Left<'a>> {
    let Asked {
        file,
        name,
        change,
        defined,
    } = asked;
    let db = index.map(|index| &index.db);
    let path = file.path.as_str();
    // What a scratch file defines is a copy or a trial, which nothing in the project means.
    if index.is_some_and(|index| index.scope.scratch(path)) {
        return None;
    }
    // Another part of the same type or module has it now.
    if *change == Change::Removed && db.is_some_and(|db| moved(db, name, file, files, defined)) {
        return None;
    }
    let family = code_parser::family(path);
    let named = db.map_or_else(Vec::new, |db| {
        project_search::best_files(db, name, MAX_FILES).unwrap_or_default()
    });
    let elsewhere = shared(db, &named, name, &[path]);
    // Code elsewhere may name another definition of the same name, and a changed
    // parameter list is the compiler's to check, except where a string names it.
    let strings_only = elsewhere || *change == Change::Parameters;
    let mut places = Vec::new();
    if !strings_only {
        places.extend(
            scan(path, &file.after, name, defined)
                .into_iter()
                .filter(|place| may_name(place, family, name, defined, &file.after)),
        );
    }
    // An archive holds history, which an edit must not change.
    for other in named.iter().filter(|other| {
        other.path != path
            && !other.outline
            && !other.scratch
            && !labels.history(&other.path)
            && (!elsewhere || names_owner(&other.body, &defined.owners))
    }) {
        places.extend(
            scan(&other.path, &other.body, name, defined)
                .into_iter()
                .filter(|place| {
                    // A removed name written after its type or module means this
                    // definition even where other files define the name.
                    !strings_only
                        || place.how == How::String
                        || (place.qualified && *change == Change::Removed)
                })
                .filter(|place| may_name(place, family, name, defined, &other.body))
                .filter(|place| {
                    *change == Change::Removed || !rewritten(files, place, &other.body)
                }),
        );
    }
    order(&mut places);
    // The next build names the code that a compiler checks, so it is only counted, and a
    // name that nothing else names is left out.
    let (checked, listed): (Vec<_>, Vec<_>) = places
        .into_iter()
        .partition(|place| place.how == How::Code && compiled(&place.path, path));
    (!listed.is_empty()).then_some(Left {
        path,
        name,
        change: *change,
        elsewhere,
        listed,
        checked,
    })
}

/// Keep what a notice told of removed names, so that it can be looked up again later.
fn remember(db: &Connection, found: &[Left<'_>], asked: &[Asked<'_>]) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS open_warnings(id INTEGER PRIMARY KEY, path TEXT NOT NULL,
            name TEXT NOT NULL, owners TEXT NOT NULL, callable INTEGER NOT NULL,
            free INTEGER NOT NULL, time TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(path, name));
         DELETE FROM open_warnings WHERE time < datetime('now', '-1 day')",
    )?;
    for left in found.iter().filter(|left| left.change == Change::Removed) {
        let same = |asked: &&Asked<'_>| asked.file.path == left.path && asked.name == left.name;
        let Some(Asked { defined, .. }) = asked.iter().find(same) else {
            continue;
        };
        let owners: Vec<&str> = defined.owners.iter().map(String::as_str).collect();
        db.execute(
            "INSERT OR REPLACE INTO open_warnings(path, name, owners, callable, free)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                left.path,
                left.name,
                owners.join("\n"),
                defined.callable,
                defined.free
            ],
        )?;
    }
    Ok(())
}

/// The names that a notice of the last day told of and that other places still name, the
/// latest first. Each is looked up again, and one that is settled is forgotten.
pub fn still_left(project: &Path) -> Vec<String> {
    let warnings = |db: &Connection| {
        db.prepare(
            "SELECT id, path, name, owners, callable, free FROM open_warnings
             WHERE time > datetime('now', '-1 day') ORDER BY id DESC LIMIT 16",
        )
        .and_then(|mut statement| {
            statement
                .query_map([], |row| {
                    let owners: String = row.get(3)?;
                    let defined = Defined {
                        owners: owners.lines().map(str::to_owned).collect(),
                        callable: row.get(4)?,
                        free: row.get(5)?,
                        ..Defined::default()
                    };
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, defined))
                })?
                .collect::<Result<Vec<(i64, String, String, Defined)>, _>>()
        })
        .unwrap_or_default()
    };
    if memory::database(project).is_ok_and(|db| warnings(&db).is_empty()) {
        return Vec::new();
    }
    let Ok(index) = in_time(|late| project_search::sync(project, late)) else {
        return Vec::new();
    };
    let labels = Labels::read(&index.db);
    let mut rows = Vec::new();
    for (id, path, name, defined) in warnings(&index.db) {
        // A file that is gone defines nothing.
        let after = file_review::read_lossy(project, &path).unwrap_or_default();
        let back = definitions(&path, &after, labels.tests(&path)).contains_key(&name);
        let file = Changed {
            path,
            before: String::new(),
            after,
        };
        let asked = Asked {
            file: &file,
            name,
            change: Change::Removed,
            defined,
        };
        let left = left(Some(&index), &labels, &[], &asked).filter(|_| !back);
        let Some(left) = left else {
            let _ = index
                .db
                .execute("DELETE FROM open_warnings WHERE id = ?1", [id]);
            continue;
        };
        let places: Vec<String> = left
            .listed
            .iter()
            .take(2)
            .map(|place| format!("{}:{} {}", place.path, place.line, place.how.label()))
            .collect();
        let more = match left.listed.len() - places.len() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        rows.push(format!(
            "{}, once in {}: {}{more}",
            left.name,
            left.path,
            places.join(", ")
        ));
    }
    if rows.len() > MAX_NAMES {
        let more = rows.len() - MAX_NAMES + 1;
        rows.truncate(MAX_NAMES - 1);
        rows.push(format!("{more} more names that earlier notices told of"));
    }
    rows
}

/// What the agent is told of the names that are left. `command` says that a command made the
/// change, not an edit tool.
fn notice(mut found: Vec<Left<'_>>, command: bool) -> String {
    // What no compiler would catch first, then the names that reach the most files.
    found.sort_by_cached_key(|left| {
        let files: BTreeSet<_> = left.listed.iter().map(|place| &place.path).collect();
        let strings = left.listed.iter().any(|place| place.how == How::String);
        (
            !strings,
            std::cmp::Reverse(files.len()),
            left.name,
            left.path,
        )
    });
    let mut notice = format!(
        "SIECode checked {}. Other places still name what it removed or changed:\n",
        if command {
            "what this command changed"
        } else {
            "this edit"
        }
    );
    for left in found.iter().take(MAX_NAMES) {
        let what = match left.change {
            Change::Removed => "is no longer defined in",
            Change::Parameters => "has other parameters in",
        };
        // A string may then mean the other definition.
        let also = if left.elsewhere {
            " (other files define it too)"
        } else {
            ""
        };
        let _ = writeln!(notice, "{} {what} {}{also}:", left.name, left.path);
        for place in left.listed.iter().take(MAX_PLACES) {
            let _ = writeln!(notice, "  {}", place.row());
        }
        if left.listed.len() > MAX_PLACES {
            let files: BTreeSet<_> = left.listed.iter().map(|place| &place.path).collect();
            let _ = writeln!(
                notice,
                "  and {} more places, in {} files in all",
                left.listed.len() - MAX_PLACES,
                files.len()
            );
        }
        if !left.checked.is_empty() {
            let files: BTreeSet<_> = left.checked.iter().map(|place| &place.path).collect();
            let _ = writeln!(
                notice,
                "  and {}, which the compiler checks",
                counted(left.checked.len(), "code reference", files.len())
            );
        }
    }
    if found.len() > MAX_NAMES {
        let _ = writeln!(notice, "and {} more names", found.len() - MAX_NAMES);
    }
    if found
        .iter()
        .any(|left| left.listed.iter().any(|place| place.how == How::String))
    {
        notice.push_str(
            "A name in a string is often reflection or a binding by name, which no compiler checks.\n",
        );
    }
    notice
}

/// Whether a change rewrote the line of `place`, whose file now reads `body`: the change
/// edited that file, and its text before held no such line.
fn rewritten(files: &[Changed], place: &Place, body: &str) -> bool {
    let Some(file) = files.iter().find(|file| file.path == place.path) else {
        return false;
    };
    let line = body.lines().nth(place.line - 1).unwrap_or_default();
    !file.before.lines().any(|old| old == line)
}

/// What a file defines under one name.
#[derive(Default)]
struct Defined {
    /// Each function's parameter lists; none for other kinds.
    lists: Option<BTreeSet<String>>,
    /// Where each function's header, up to the end of its parameters, lies in the text.
    headers: Vec<(usize, usize)>,
    /// The types or modules that hold the definitions, such as `Renderer` for its field.
    owners: BTreeSet<String>,
    /// Whether one of the definitions is a function or a macro.
    callable: bool,
    /// Whether all of them stand in a module, not in a type.
    free: bool,
}

/// Whether a definition of this kind stands in a type rather than in a module.
fn in_type(kind: &str) -> bool {
    matches!(kind, "method" | "field" | "variant")
}

/// Whether the check reads what a file of this name defines.
pub fn defines(path: &str) -> bool {
    code_parser::supports(path) || shader(path)
}

/// The names a file defines, with each function's parameter lists. `tests` is what the user says
/// of whether it holds tests.
fn definitions(path: &str, text: &str, tests: Option<bool>) -> BTreeMap<String, Defined> {
    let mut found = BTreeMap::new();
    if code_parser::supports(path) {
        let definitions = code_parser::parse_as(path, text, tests).definitions;
        // What a function defines for itself has no name outside it.
        let mut functions: Vec<(usize, usize)> = Vec::new();
        for definition in definitions {
            let function = matches!(definition.kind, "fn" | "method");
            let span = (definition.start, definition.end);
            let local = functions
                .iter()
                .any(|&(start, end)| start <= span.0 && span.1 <= end && (start, end) != span);
            if function {
                functions.push(span);
            }
            if local
                || definition.test
                || definition.kind == "impl"
                || definition.name.chars().count() < 3
            {
                continue;
            }
            let entry = found
                .entry(definition.name.clone())
                .or_insert_with(|| Defined {
                    lists: function.then(BTreeSet::new),
                    free: true,
                    ..Defined::default()
                });
            entry.callable |= function || definition.kind == "macro";
            entry.free &= !in_type(definition.kind);
            let owner = owner(&definition.scope);
            if !owner.is_empty() {
                entry.owners.insert(owner.to_owned());
            }
            if let Some(lists) = &mut entry.lists {
                lists.insert(parameters(&definition.signature, &definition.name).to_owned());
                entry
                    .headers
                    .push((definition.start, header_end(text, &definition)));
            }
        }
    } else if shader(path) {
        for name in shader_names(text) {
            if name.chars().count() >= 3 {
                found.entry(name).or_default();
            }
        }
    }
    found
}

/// Where a definition's header ends in the text. The signature is the header with its
/// whitespace collapsed and the comma that ends a list split over lines left out, so the
/// header ends where the text has matched the signature's last other character. A shortened
/// signature, or one the text does not match, gives the whole definition.
fn header_end(text: &str, definition: &code_parser::Definition) -> usize {
    let start = definition.start;
    let whole = definition.end.max(start);
    if definition.signature.ends_with('…') || !text.is_char_boundary(start) {
        return whole;
    }
    let mut expected = definition
        .signature
        .chars()
        .filter(|c| !c.is_whitespace())
        .peekable();
    for (at, c) in text[start..]
        .char_indices()
        .filter(|(_, c)| !c.is_whitespace())
    {
        match expected.peek() {
            Some(&next) if next == c => {
                expected.next();
                if expected.peek().is_none() {
                    return start + at + c.len_utf8();
                }
            }
            Some(')') if c == ',' => {}
            _ => return whole,
        }
    }
    whole
}

/// The whole lines that differ between two texts: where they lie in the first and in the
/// second. Text outside them is the same in both, and a word never crosses a line.
fn changed_lines(before: &str, after: &str) -> (Range<usize>, Range<usize>) {
    let (old, new) = (before.as_bytes(), after.as_bytes());
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(old.len().min(new.len()) - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    let start = old[..prefix]
        .iter()
        .rposition(|&c| c == b'\n')
        .map_or(0, |at| at + 1);
    let end = |text: &[u8]| {
        let from = text.len() - suffix;
        text[from..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(text.len(), |at| from + at)
    };
    (start..end(old), start..end(new))
}

/// The parameter list of a signature, or the whole signature when it has none.
fn parameters<'a>(signature: &'a str, name: &str) -> &'a str {
    let Some(at) = signature.find(name) else {
        return signature;
    };
    let rest = &signature[at + name.len()..];
    let Some(open) = rest.find('(') else {
        return signature;
    };
    let mut depth = 0;
    for (index, c) in rest[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &rest[open..=open + index];
                }
            }
            _ => {}
        }
    }
    signature
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Where `name` stands as a whole word in `line`, matching case.
fn occurrences<'a>(line: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    line.match_indices(name)
        .map(|(at, _)| at)
        .filter(move |&at| {
            !line[..at].chars().next_back().is_some_and(word_char)
                && !line[at + name.len()..]
                    .chars()
                    .next()
                    .is_some_and(word_char)
        })
}

fn count(text: &str, name: &str) -> usize {
    text.lines()
        .map(|line| occurrences(line, name).count())
        .sum()
}

/// How often each word stands whole in a text: for a name of word characters, the same as
/// `count`.
fn words(text: &str) -> HashMap<&str, usize> {
    let mut found = HashMap::new();
    for word in text
        .split(|c: char| !word_char(c))
        .filter(|word| !word.is_empty())
    {
        *found.entry(word).or_insert(0) += 1;
    }
    found
}

/// A name that a word of prose rarely is: it has an inner capital, a digit or an underscore.
/// A word in capitals only, such as a heading, is still a word.
fn distinctive(name: &str) -> bool {
    name.contains('_')
        || name.chars().any(|c| c.is_ascii_digit())
        || name.chars().skip(1).any(char::is_uppercase) && name.chars().any(char::is_lowercase)
}

fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .map_or_else(String::new, |(_, extension)| extension.to_ascii_lowercase())
}

/// A package manager's lock file, which it writes itself and which names packages, not code.
fn lock_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    extension(name) == "lock"
        || matches!(
            name,
            "package-lock.json" | "npm-shrinkwrap.json" | "pnpm-lock.yaml" | "packages.lock.json"
        )
}

/// Whether the name at byte `at` of a line is joined by a hyphen to more of a word, as in a
/// package's name or a command's option. No identifier holds a hyphen.
fn hyphenated(line: &str, at: usize, name: &str) -> bool {
    !name.contains('-') && (line[..at].ends_with('-') || line[at + name.len()..].starts_with('-'))
}

/// Whether the name at byte `at` of a line follows one of `owners` and `::` or `.`, as in
/// `crate::project_search::walk`.
fn after_owner(line: &str, at: usize, owners: &BTreeSet<String>) -> bool {
    let before = &line[..at];
    let Some(before) = before
        .strip_suffix("::")
        .or_else(|| before.strip_suffix('.'))
    else {
        return false;
    };
    owners.iter().any(|owner| {
        before
            .strip_suffix(owner.as_str())
            .is_some_and(|rest| !rest.chars().next_back().is_some_and(word_char))
    })
}

/// The lines of a file that name `name`, one place per line. A comment or document that writes
/// the name after the definition's type or module counts as if the name were distinctive.
fn scan(path: &str, text: &str, name: &str, defined: &Defined) -> Vec<Place> {
    let owners = &defined.owners;
    if !text.contains(name) || lock_file(path) {
        return Vec::new();
    }
    let extension = extension(path);
    let document = matches!(
        extension.as_str(),
        "md" | "markdown" | "txt" | "rst" | "adoc"
    );
    let data = matches!(
        extension.as_str(),
        "json"
            | "jsonc"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "csv"
            | "tsv"
            | "ini"
            | "cfg"
            | "conf"
            | "xaml"
            | "resx"
            | "plist"
    );
    let mut places = Vec::new();
    for (index, line) in text.lines().enumerate() {
        // Where the line writes the name after its type or module, that shows why it counts.
        let qualified = occurrences(line, name).find(|&at| after_owner(line, at, owners));
        let plain = qualified.is_some() || distinctive(name);
        let mut tried = qualified.into_iter().chain(occurrences(line, name));
        let found = tried.find_map(|at| {
            let how = if document {
                plain.then_some(How::Document)
            } else {
                match position(&extension, line, at) {
                    // Prose in a string, such as a label, is not a binding.
                    Position::String(literal) if literal.chars().any(char::is_whitespace) => None,
                    Position::String(_) if hyphenated(line, at, name) => None,
                    Position::String(_) if !data && names_data(&line[..at]) => None,
                    Position::String(_) if data => Some(How::Data),
                    Position::String(_) => Some(How::String),
                    Position::Comment => plain.then_some(How::Comment),
                    Position::Code if data && hyphenated(line, at, name) => None,
                    Position::Code if data => Some(How::Data),
                    Position::Code => Some(How::Code),
                }
            };
            how.map(|how| (how, at))
        });
        if let Some((how, at)) = found {
            places.push(Place {
                how,
                path: path.to_owned(),
                line: index + 1,
                text: excerpt(line, at, name),
                qualified: qualified.is_some(),
                member: line[..at].ends_with('.'),
                reaches: how == How::String
                    && (reaches_by_name(&line[..at])
                        || !defined.free && !owners.is_empty() && names_owner(line, owners)),
            });
        }
    }
    places
}

/// Characters of a line shown for a place.
const EXCERPT: usize = 110;

/// The line of a place, short enough for a notice, with `name` at byte `at` in view.
fn excerpt(line: &str, at: usize, name: &str) -> String {
    let whole = short_text(line.trim(), EXCERPT);
    if line[..at + name.len()].trim_start().chars().count() <= EXCERPT || !whole.ends_with('…') {
        return whole;
    }
    // Start a third of the way before the name, so that what follows it shows too.
    let start = line[..at]
        .char_indices()
        .rev()
        .nth(EXCERPT / 3)
        .map_or(0, |(start, _)| start);
    format!("…{}", short_text(&line[start..], EXCERPT))
}

enum Position<'a> {
    Code,
    Comment,
    /// Inside a string literal, with the literal's text.
    String(&'a str),
}

/// Whether the text at byte `at` of a line is code, a comment or inside a string. Only the
/// line itself is read, so this is a guess, and good enough for a notice.
fn position<'a>(extension: &str, line: &'a str, at: usize) -> Position<'a> {
    let hash_comments = matches!(
        extension,
        "py" | "sh" | "bash" | "ps1" | "psm1" | "rb" | "pl" | "toml" | "yaml" | "yml" | "r"
    );
    let single_quotes = matches!(
        extension,
        "py" | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "php"
            | "rb"
            | "sh"
            | "bash"
            | "ps1"
            | "psm1"
            | "lua"
            | "sql"
            | "pl"
            | "yaml"
            | "yml"
            | "toml"
    );
    let trimmed = line.trim_start();
    if trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with("* ")
        || trimmed == "*"
        || hash_comments && trimmed.starts_with('#')
        || matches!(extension, "sql" | "lua") && trimmed.starts_with("--")
    {
        return Position::Comment;
    }
    // Delimiters are ASCII, so stepping by byte never mistakes part of another character.
    let bytes = line.as_bytes();
    let mut quote: Option<(u8, usize)> = None;
    let mut index = 0;
    while index < at {
        let c = bytes[index];
        if let Some((open, _)) = quote {
            if c == b'\\' {
                index += 1;
            } else if c == open {
                quote = None;
            }
            index += 1;
            continue;
        }
        match c {
            b'"' | b'`' => quote = Some((c, index + 1)),
            b'\'' if single_quotes => quote = Some((c, index + 1)),
            // A character such as '"' where strings take double quotes.
            b'\'' => {
                if let Some(length) = char_literal(&line[index..]) {
                    index += length;
                    continue;
                }
            }
            b'/' if line[index..].starts_with("//") => return Position::Comment,
            b'/' if line[index..].starts_with("/*") && !line[index..at].contains("*/") => {
                return Position::Comment;
            }
            b'#' if hash_comments => return Position::Comment,
            _ => {}
        }
        index += 1;
    }
    match quote {
        Some((open, start)) => {
            let end = line[at..]
                .find(char::from(open))
                .map_or(line.len(), |end| at + end);
            Position::String(&line[start..end])
        }
        None => Position::Code,
    }
}

/// The length of the character literal `text` begins with, such as `'"'` or `'\n'`. A Rust
/// lifetime has no closing quote, so it is none.
fn char_literal(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().skip(1);
    let (_, first) = chars.next()?;
    if first == '\\' {
        let escaped = text[2..].chars().next()?;
        let from = 2 + escaped.len_utf8();
        return text[from..]
            .char_indices()
            .take(10)
            .find(|(_, c)| *c == '\'')
            .map(|(at, _)| from + at + 1);
    }
    let (end, close) = chars.next()?;
    (close == '\'' && first != '\'').then_some(end + 1)
}

/// Whether a file other than `paths` defines the name, so code that names it may mean that one.
fn defined_elsewhere(db: &Connection, name: &str, paths: &[&str]) -> bool {
    let Ok(mut statement) = db.prepare_cached(
        "SELECT DISTINCT f.path FROM code_symbols s JOIN source_files f ON f.id = s.file
         WHERE s.name = ?1 AND s.kind <> 'impl'",
    ) else {
        return false;
    };
    statement
        .query_map([name], |row| row.get::<_, String>(0))
        .is_ok_and(|mut found| {
            found.any(|path| path.is_ok_and(|path| !paths.contains(&path.as_str())))
        })
}

fn shader(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "fx" | "fxh"
            | "hlsl"
            | "hlsli"
            | "glsl"
            | "vert"
            | "frag"
            | "geom"
            | "comp"
            | "tesc"
            | "tese"
            | "cginc"
            | "compute"
            | "shader"
            | "usf"
            | "ush"
    )
}

/// The names a shader declares where code can reach them: parameters, textures, samplers,
/// structures, functions, macros, techniques and passes, at the top level or in a constant
/// buffer. Code elsewhere sets many of them by name.
fn shader_names(text: &str) -> BTreeSet<String> {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:#\s*define|technique\d*|pass|struct|cbuffer|tbuffer)\s+([A-Za-z_]\w*)")
            .expect("shader block pattern")
    });
    static DECLARED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^\s*(?:(?:uniform|static|extern|shared|const|volatile|row_major|column_major|",
            r"precise|groupshared|nointerpolation|in|out|inout|attribute|varying|flat|smooth|",
            r"noperspective|highp|mediump|lowp|readonly|writeonly|coherent|restrict|buffer|",
            r"layout\s*\([^)]*\))\s+)*",
            r"[A-Za-z_]\w*(?:\s*<[^>]*>)?\s+([A-Za-z_]\w*)\s*(?:\[[^\]]*\]\s*)?(?:[:=;<({,]|$)"
        ))
        .expect("shader declaration pattern")
    });
    let mut names = BTreeSet::new();
    let mut depth = 0usize;
    // The depths at which a constant buffer's members are declared.
    let mut buffers = Vec::new();
    // A buffer whose opening brace is still to come.
    let mut buffer = false;
    for line in uncommented(text).lines() {
        if depth == 0 || buffers.last() == Some(&depth) {
            if let Some(name) = NAMED.captures(line).and_then(|found| found.get(1)) {
                names.insert(name.as_str().to_owned());
            } else if let Some(name) = DECLARED.captures(line).and_then(|found| found.get(1)) {
                names.insert(name.as_str().to_owned());
                names.extend(declared_with(&line[name.end()..]));
            }
        }
        buffer |= NAMED
            .captures(line)
            .is_some_and(|found| found[0].contains("buffer"));
        for c in line.chars() {
            match c {
                '{' => {
                    depth += 1;
                    if std::mem::take(&mut buffer) {
                        buffers.push(depth);
                    }
                }
                '}' => {
                    if buffers.last() == Some(&depth) {
                        buffers.pop();
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
    }
    names
}

/// The names a declaration such as `float a, b = 1, c[2];` declares after its first, from the
/// text that follows the first name. A function's parameters are not among them.
fn declared_with(rest: &str) -> Vec<String> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*([A-Za-z_]\w*)\s*(?:\[[^\]]*\]\s*)?(?:[:=]|$)")
            .expect("declarator pattern")
    });
    if rest.trim_start().starts_with('(') {
        return Vec::new();
    }
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (at, c) in rest.char_indices().chain([(rest.len(), ';')]) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' | ';' if depth == 0 => {
                if let Some(from) = start
                    && let Some(name) = NAME
                        .captures(&rest[from..at])
                        .and_then(|found| found.get(1))
                {
                    names.push(name.as_str().to_owned());
                }
                if c == ';' {
                    break;
                }
                start = Some(at + 1);
            }
            _ => {}
        }
    }
    names
}

/// The text without `//` and `/* */` comments, keeping its lines.
fn uncommented(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let line = rest.find("//");
        let block = rest.find("/*");
        match (line, block) {
            (Some(at), block) if block.is_none_or(|block| at < block) => {
                out.push_str(&rest[..at]);
                rest = &rest[at..];
                rest = rest.find('\n').map_or("", |end| &rest[end..]);
            }
            (_, Some(at)) => {
                out.push_str(&rest[..at]);
                let end = rest[at + 2..]
                    .find("*/")
                    .map_or(rest.len(), |end| at + 2 + end + 2);
                out.extend(rest[at..end].chars().filter(|c| *c == '\n'));
                rest = &rest[end..];
            }
            _ => {
                out.push_str(rest);
                rest = "";
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook::answer;
    use serde_json::{Value, json};
    use std::fs;

    const RENDERER: &str = "class Renderer\n{\n    private int _rippleVertices;\n    public void Rain(float time, int wind) { _rippleVertices = wind; }\n    public void Draw() { Rain(1, 2); }\n}\n";
    const CHECKS: &str = "class Checks\n{\n    void Run(Renderer renderer)\n    {\n        var count = Field<int>(renderer, \"_rippleVertices\");\n        Call(renderer, \"Rain\", 1f, 2);\n        Log(\"Rain falls on _rippleVertices\");\n    }\n}\n";

    /// A project with an index, as SIECode keeps it, and the edited file's text before.
    fn indexed(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        project_search::sync(root.path(), &AtomicBool::new(false)).unwrap();
        root
    }

    fn edit(root: &Path, path: &str, old: &str, new: &str) -> (String, String) {
        let before = fs::read_to_string(root.join(path)).unwrap();
        let after = before.replacen(old, new, 1);
        assert_ne!(before, after, "the edit must change {path}");
        fs::write(root.join(path), &after).unwrap();
        (before, after)
    }

    #[test]
    fn archives_and_scratch_neither_warn_nor_are_warned_about() {
        let field = "    private int _rippleVertices;\n";
        let root = indexed(&[
            ("Renderer.cs", RENDERER),
            ("Old/Checks.cs", CHECKS),
            ("Old/Renderer.cs", RENDERER),
            ("tmp/Checks.cs", CHECKS),
        ]);
        let root = root.path();
        project_search::tests::track(root, &["Renderer.cs", "Old"]);
        let notice = |path: &str| {
            let (before, after) = edit(root, path, field, "");
            let notice = check(root, path, &before, &after);
            fs::write(root.join(path), before).unwrap();
            notice
        };
        assert!(notice("Renderer.cs").unwrap().contains("Old/Checks.cs"));
        crate::labels::set(root, "Old/", Some(crate::labels::Label::Archive)).unwrap();
        assert_eq!(notice("Renderer.cs"), None);
        assert_eq!(notice("Old/Renderer.cs"), None);
        // A trial copy that loses a field says nothing about the project's own.
        crate::labels::set(root, "Old/", None).unwrap();
        fs::write(root.join("tmp/Renderer.cs"), RENDERER).unwrap();
        assert_eq!(notice("tmp/Renderer.cs"), None);
    }

    #[test]
    fn a_removed_field_still_named_by_reflection_is_reported() {
        let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
        let (before, after) = edit(
            root.path(),
            "Renderer.cs",
            "    private int _rippleVertices;\n",
            "",
        );
        let notice = check(root.path(), "Renderer.cs", &before, &after).unwrap();
        assert!(
            notice.contains("_rippleVertices is no longer defined in Renderer.cs:"),
            "{notice}"
        );
        assert!(
            notice.contains(
                "Checks.cs:5 in a string: var count = Field<int>(renderer, \"_rippleVertices\");"
            ),
            "{notice}"
        );
        // The rest of the edited file still assigns it. The compiler names that, so it is
        // counted after what no compiler checks.
        assert!(
            notice.contains(
                "\"_rippleVertices\");\n  and 1 code reference in 1 file, which the compiler checks\n"
            ),
            "{notice}"
        );
        assert!(!notice.contains("Renderer.cs:3"), "{notice}");
        // A sentence that mentions the name is not a binding.
        assert!(!notice.contains("Checks.cs:7"), "{notice}");
        assert!(notice.contains("no compiler checks"), "{notice}");
    }

    #[test]
    fn code_that_a_compiler_checks_is_counted_and_alone_says_nothing() {
        let lib = "class Lib\n{\n    public static int Twice(int x) => x * 2;\n}\n";
        let app = "class App\n{\n    int Run() => Lib.Twice(2) + Lib.Twice(3);\n    int Again() => Lib.Twice(4);\n}\n";
        let root = indexed(&[("Game/Lib.cs", lib), ("Game/App.cs", app)]);
        let method = "    public static int Twice(int x) => x * 2;\n";
        let (before, after) = edit(root.path(), "Game/Lib.cs", method, "");
        // The next build names every call.
        assert_eq!(check(root.path(), "Game/Lib.cs", &before, &after), None);
        // Beside a call by name, the calls in code are counted.
        fs::create_dir(root.path().join("Tools")).unwrap();
        fs::write(
            root.path().join("Tools/Checks.cs"),
            "class Checks { void Run() { Call(typeof(Lib), \"Twice\", 2); } }\n",
        )
        .unwrap();
        let notice = check(root.path(), "Game/Lib.cs", &before, &after).unwrap();
        assert!(
            notice.contains("Twice is no longer defined in Game/Lib.cs:\n  Tools/Checks.cs:1 in a string: class Checks { void Run() { Call(typeof(Lib), \"Twice\", 2); } }\n  and 2 code references in 1 file, which the compiler checks\n"),
            "{notice}"
        );
        // Python is not compiled, so its code is listed, and so is JavaScript that names a
        // TypeScript definition.
        assert!(!compiled("tools/run.py", "tools/lib.py"));
        assert!(compiled("ui/app.tsx", "ui/state.ts") && !compiled("ui/app.js", "ui/state.ts"));
        assert!(!compiled("src/main.rs", "Game/Lib.cs"));
    }

    #[test]
    fn changed_parameters_report_only_strings_that_name_the_function() {
        let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
        let (before, after) = edit(
            root.path(),
            "Renderer.cs",
            "Rain(float time, int wind)",
            "Rain(float time)",
        );
        let notice = check(root.path(), "Renderer.cs", &before, &after).unwrap();
        assert!(
            notice.contains("Rain has other parameters in Renderer.cs:"),
            "{notice}"
        );
        assert!(notice.contains("Checks.cs:6 in a string:"), "{notice}");
        // The call in code is the compiler's to check.
        assert!(!notice.contains("Renderer.cs:5"), "{notice}");
        assert!(!notice.contains("_rippleVertices"), "{notice}");
    }

    #[test]
    fn a_call_by_name_that_the_same_change_rewrote_is_the_agents_own_update() {
        let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
        // One change drops a parameter and updates the call by name, as one Codex patch can.
        let (before, after) = edit(
            root.path(),
            "Renderer.cs",
            "Rain(float time, int wind)",
            "Rain(int wind)",
        );
        let checks = edit(root.path(), "Checks.cs", "\"Rain\", 1f, 2", "\"Rain\", 2");
        let changed = |path: &str, (before, after): &(String, String)| Changed {
            path: path.to_owned(),
            before: before.clone(),
            after: after.clone(),
        };
        let both = [
            changed("Renderer.cs", &(before.clone(), after.clone())),
            changed("Checks.cs", &checks),
        ];
        assert_eq!(check_change(root.path(), &both), None);
        // Edited one file at a time, as Claude Code edits, the call is still reported.
        let notice = check(root.path(), "Renderer.cs", &before, &after).unwrap();
        assert!(notice.contains("Checks.cs:6 in a string:"), "{notice}");
        // A removed name stays reported where the change left it written.
        let renderer = edit(
            root.path(),
            "Renderer.cs",
            "    private int _rippleVertices;\n",
            "",
        );
        let checks = edit(root.path(), "Checks.cs", "var count", "var vertices");
        let both = [
            changed("Renderer.cs", &renderer),
            changed("Checks.cs", &checks),
        ];
        let notice = check_change(root.path(), &both).unwrap();
        assert!(notice.contains("Checks.cs:5 in a string:"), "{notice}");
    }

    #[test]
    fn a_later_line_of_a_signature_and_a_new_overload_count_but_a_body_edit_is_quiet() {
        let lib = "class Lib\n{\n    public static bool Check(\n        string path,\n        int depth)\n    {\n        return true;\n    }\n}\n";
        let calls =
            "class Calls\n{\n    void Run() { var m = typeof(Lib).GetMethod(\"Check\"); }\n}\n";
        let root = indexed(&[("Lib.cs", lib), ("Calls.cs", calls)]);
        // A body edit reaches no header and takes no name away, so the text after it is
        // never parsed.
        let body = lib.replace("return true;", "return depth > 0;");
        assert_eq!(check(root.path(), "Lib.cs", lib, &body), None);
        // Only the last line of the signature changes.
        let later = lib.replace("int depth)", "long depth)");
        let notice = check(root.path(), "Lib.cs", lib, &later).unwrap();
        assert!(
            notice.contains("Check has other parameters in Lib.cs:"),
            "{notice}"
        );
        assert!(notice.contains("Calls.cs:3 in a string:"), "{notice}");
        // A new overload makes a lookup by name ambiguous.
        let overload = lib.replace(
            "        return true;\n    }\n",
            "        return true;\n    }\n\n    public static bool Check(string path) { return true; }\n",
        );
        let notice = check(root.path(), "Lib.cs", lib, &overload).unwrap();
        assert!(
            notice.contains("Check has other parameters in Lib.cs:"),
            "{notice}"
        );
        // A signature leaves out the comma that ends a list split over lines, so a parameter
        // added on the line of the closing parenthesis still reaches the header.
        // A script that calls the function by name hears of it; Rust itself cannot.
        let rust = "pub fn check_all(\n    project: &str,\n    path: &str,\n) {\n}\n";
        let registry = "def register(table):\n    table.call(\"check_all\", PROJECT, PATH)\n";
        let root = indexed(&[("src/lib.rs", rust), ("tools/registry.py", registry)]);
        let added = rust.replace(") {", "    strict: bool,\n) {");
        let notice = check(root.path(), "src/lib.rs", rust, &added).unwrap();
        assert!(
            notice.contains("check_all has other parameters in src/lib.rs:"),
            "{notice}"
        );
        assert!(
            notice.contains("tools/registry.py:2 in a string:"),
            "{notice}"
        );
        let body = rust.replace("{\n}", "{\n    let _ = path;\n}");
        assert_eq!(check(root.path(), "src/lib.rs", rust, &body), None);
        // The changed lines are whole lines in both texts.
        assert_eq!(changed_lines("a\nb\nc\n", "a\nx\nc\n"), (2..3, 2..3));
        assert_eq!(changed_lines("a\nb\n", "a\nx\nb\n"), (2..3, 2..5));
        assert_eq!(changed_lines("ab", "ab ✓"), (0..2, 0..6));
    }

    #[test]
    fn a_shader_parameter_removed_while_code_sets_it_by_name_is_reported() {
        let effect = "// Rain streaks\nfloat2 Wind;\nfloat Streak = 1;\ncbuffer Frame\n{\n    float4x4 ViewProjection;\n};\nfloat4 Shade(float2 uv : TEXCOORD0) : COLOR0\n{\n    float2 local = uv * Wind;\n    return float4(local, Streak, 1);\n}\ntechnique Precipitation { pass Fall { PixelShader = compile ps_3_0 Shade(); } }\n";
        assert_eq!(
            shader_names(effect).into_iter().collect::<Vec<_>>(),
            [
                "Frame",
                "Precipitation",
                "Shade",
                "Streak",
                "ViewProjection",
                "Wind"
            ]
        );
        let code = "class Rain\n{\n    void Apply(Effect effect, Vector2 wind)\n    {\n        var p = effect.Parameters;\n        p[\"Wind\"].SetValue(wind);\n        p[\"ViewProjection\"].SetValue(Matrix.Identity);\n    }\n}\n";
        let root = indexed(&[("Effects/Rain.fx", effect), ("Rain.cs", code)]);
        let (before, after) = edit(root.path(), "Effects/Rain.fx", "float2 Wind;\n", "");
        let notice = check(root.path(), "Effects/Rain.fx", &before, &after).unwrap();
        assert!(
            notice.contains("Wind is no longer defined in Effects/Rain.fx:"),
            "{notice}"
        );
        assert!(
            notice.contains("Rain.cs:6 in a string: p[\"Wind\"].SetValue(wind);"),
            "{notice}"
        );
        assert!(notice.contains("Effects/Rain.fx:9 code:"), "{notice}");
        assert!(!notice.contains("ViewProjection"), "{notice}");

        // One declaration can name several parameters; a function's parameters are not among them.
        assert_eq!(
            shader_names("float UseFog,FogRadius = 2,Offsets[4] : register(c4);\nfloat4 Blend(float a, float b) { return a; }\n")
                .into_iter()
                .collect::<Vec<_>>(),
            ["Blend", "FogRadius", "Offsets", "UseFog"]
        );
        // Another effect that declares the parameter too uses its own, so only the strings
        // that set it by name are reported, and the notice says that it is defined elsewhere.
        let snow = "float Depth,Wind;\nfloat4 Drift(float2 uv : TEXCOORD0) : COLOR0 { return float4(uv * Wind, Depth, 1); }\n";
        let root = indexed(&[
            ("Effects/Rain.fx", effect),
            ("Effects/Snow.fx", snow),
            ("Rain.cs", code),
        ]);
        let (before, after) = edit(root.path(), "Effects/Rain.fx", "float2 Wind;\n", "");
        let notice = check(root.path(), "Effects/Rain.fx", &before, &after).unwrap();
        assert!(
            notice.contains(
                "Wind is no longer defined in Effects/Rain.fx (other files define it too):"
            ),
            "{notice}"
        );
        assert!(notice.contains("Rain.cs:6 in a string:"), "{notice}");
        assert!(
            !notice.contains("Snow.fx") && !notice.contains("Rain.fx:9"),
            "{notice}"
        );
    }

    #[test]
    fn nothing_is_reported_when_the_edit_takes_every_use_with_it() {
        let root = indexed(&[
            (
                "lib.py",
                "def area(width, height):\n    return width * height\n\nprint(area(2, 3))\n",
            ),
            ("notes.md", "Area is width times height.\n"),
        ]);
        let (before, after) = edit(
            root.path(),
            "lib.py",
            "def area(width, height):\n    return width * height\n\nprint(area(2, 3))\n",
            "print(6)\n",
        );
        assert_eq!(check(root.path(), "lib.py", &before, &after), None);
        // A broken edit that hides a definition from the parser, but not its text, is quiet.
        let broken = "def ok():\n    pass\n\ndef area(width, height:\n    return width * height\n";
        assert_eq!(
            check(
                root.path(),
                "lib.py",
                "def ok():\n    pass\n\ndef area(width, height):\n    return width * height\n",
                broken
            ),
            None
        );
    }

    #[test]
    fn a_name_defined_elsewhere_reports_only_strings_that_bind_it() {
        let root = indexed(&[
            ("a.py", "def refresh():\n    pass\n"),
            ("b.py", "def refresh():\n    pass\n"),
            (
                "c.py",
                "from a import refresh\nrefresh()\nhandlers = {'refresh': refresh}\nlabel = 'refresh the page'\n",
            ),
            ("guide.md", "Call refresh after loading.\n"),
        ]);
        let (before, after) = edit(root.path(), "a.py", "def refresh():\n    pass\n", "");
        let notice = check(root.path(), "a.py", &before, &after).unwrap();
        assert!(notice.contains("c.py:3 in a string:"), "{notice}");
        // Code may mean the other definition, a label is prose and an ordinary word in
        // documentation is not a reference.
        assert!(!notice.contains("c.py:2"), "{notice}");
        assert!(!notice.contains("c.py:4"), "{notice}");
        assert!(!notice.contains("guide.md"), "{notice}");
    }

    #[test]
    fn package_names_and_options_are_not_bindings() {
        let root = indexed(&[
            ("src/store.rs", "pub fn shared() {}\npub fn keep() {}\n"),
            ("Cargo.lock", "[[package]]\nname = \"shared\"\n"),
            (
                "build.rs",
                "fn main() { link(\"--shared\"); link(\"wasm-bindgen-shared\"); }\n",
            ),
            ("deps.json", "{\"foreign-types-shared\": \"1.0\"}\n"),
            ("scripts/calls.py", "library.call(\"shared\")\n"),
        ]);
        let (before, after) = edit(root.path(), "src/store.rs", "pub fn shared() {}\n", "");
        let notice = check(root.path(), "src/store.rs", &before, &after).unwrap();
        assert!(
            notice.contains("scripts/calls.py:1 in a string:"),
            "{notice}"
        );
        // A lock file names packages, and a hyphen joins words that no identifier holds.
        for other in ["Cargo.lock", "build.rs", "deps.json"] {
            assert!(!notice.contains(other), "{notice}");
        }
    }

    #[test]
    fn a_rust_string_or_a_common_word_in_another_language_does_not_call_a_rust_function() {
        let root = indexed(&[
            (
                "src/search.rs",
                "pub fn walk() {}\npub fn keep() { say(\"walk\"); }\n",
            ),
            (
                "src/main.rs",
                "mod search;\nfn main() { search::walk(); }\n",
            ),
            (
                "src/tools.rs",
                "pub fn run(name: &str) { match name { \"walk\" => {} _ => {} } }\n",
            ),
            (
                "tests/bench.py",
                "for root, dirs, files in os.walk(path):\n    pass\n",
            ),
            ("ui/app.js", "invoke(\"walk\");\n"),
            (
                "tests/checks.py",
                "CHECK = r'''\nfn walks() { crate::search::walk(); }\n'''\n",
            ),
            (
                "docs/search.md",
                "`search::walk` visits each file.\nThen take a walk.\n",
            ),
            (
                "docs/index.md",
                "A walk through the index: it keeps one row for each file that it has read, and \
                 the map reads those rows to answer. `search::walk` visits each file.\n",
            ),
        ]);
        let (before, after) = edit(root.path(), "src/search.rs", "pub fn walk() {}\n", "");
        let notice = check(root.path(), "src/search.rs", &before, &after).unwrap();
        // A call by name from another language counts. Rust code is the compiler's to check.
        assert!(notice.contains("ui/app.js:1 in a string:"), "{notice}");
        assert!(
            !notice.contains("src/main.rs")
                && notice.contains("  and 1 code reference in 1 file, which the compiler checks\n"),
            "{notice}"
        );
        // The Rust strings name a tool, also in the file itself, and Python's os.walk is its own.
        assert!(
            !notice.contains("src/tools.rs")
                && !notice.contains("  src/search.rs:")
                && !notice.contains("tests/bench.py"),
            "{notice}"
        );
        // Written after its module, the common word names this function.
        assert!(notice.contains("tests/checks.py:2 code:"), "{notice}");
        assert!(
            notice.contains("docs/search.md:1 in documentation:")
                && !notice.contains("docs/search.md:2"),
            "{notice}"
        );
        // A long line is shown where it writes the module.
        assert!(
            notice.contains("docs/index.md:1 in documentation: …")
                && notice.contains("`search::walk` visits each file."),
            "{notice}"
        );
    }

    #[test]
    fn a_rust_string_does_not_call_a_rust_macro() {
        let rule = "macro_rules! ensure { () => {} }\n";
        let root = indexed(&[
            ("src/check.rs", rule),
            (
                "src/tools.rs",
                "pub fn run(name: &str) { match name { \"ensure\" => {} _ => {} } }\n",
            ),
        ]);
        let (before, after) = edit(root.path(), "src/check.rs", rule, "");
        let notice = check(root.path(), "src/check.rs", &before, &after);
        assert!(notice.is_none(), "{notice:?}");
    }

    #[test]
    fn a_shared_name_counts_only_strings_in_files_that_name_its_type() {
        let root = indexed(&[
            (
                "Game/Root.cs",
                "class Root\n{\n    void Draw(int frame) {}\n}\n",
            ),
            (
                "Game/Terrain.cs",
                "class Terrain\n{\n    void Draw(int frame) {}\n}\n",
            ),
            (
                "Checks/Frames.cs",
                "class Frames { void Run(Root root) { Call(root, \"Draw\", 1); } }\n",
            ),
            (
                "Checks/Other.cs",
                "class Other { void Run(object game) { Call(game, \"Draw\", 1); } }\n",
            ),
        ]);
        let (before, after) = edit(root.path(), "Game/Terrain.cs", "int frame", "");
        // No file that calls Draw by name names Terrain.
        assert_eq!(check(root.path(), "Game/Terrain.cs", &before, &after), None);
        let (before, after) = edit(root.path(), "Game/Root.cs", "int frame", "");
        let notice = check(root.path(), "Game/Root.cs", &before, &after).unwrap();
        assert!(
            notice.contains("Draw has other parameters in Game/Root.cs (other files define it too):\n  Checks/Frames.cs:1 in a string:"),
            "{notice}"
        );
        assert!(!notice.contains("Checks/Other.cs"), "{notice}");
    }

    #[test]
    fn a_line_that_writes_the_type_counts_where_other_files_define_the_name() {
        let draw = "class Root\n{\n    void Draw(int frame) {}\n}\n";
        let root = indexed(&[
            ("Game/Root.cs", draw),
            (
                "Game/Terrain.cs",
                "class Terrain\n{\n    void Draw(int frame) {}\n}\n",
            ),
            (
                "docs/drawing.md",
                "`Root.Draw` paints the frame.\n`Terrain.Draw` paints the ground.\nDraw once.\n",
            ),
        ]);
        let method = "    void Draw(int frame) {}\n";
        let (before, after) = edit(root.path(), "Game/Root.cs", method, "");
        let notice = check(root.path(), "Game/Root.cs", &before, &after).unwrap();
        assert!(
            notice.contains("Draw is no longer defined in Game/Root.cs (other files define it too):\n  docs/drawing.md:1 in documentation:"),
            "{notice}"
        );
        assert!(
            !notice.contains("docs/drawing.md:2") && !notice.contains("docs/drawing.md:3"),
            "{notice}"
        );
        // A changed parameter list is the compiler's to check, so a document does not count.
        fs::write(root.path().join("Game/Root.cs"), draw).unwrap();
        let (before, after) = edit(root.path(), "Game/Root.cs", "int frame", "");
        assert_eq!(check(root.path(), "Game/Root.cs", &before, &after), None);
    }

    #[test]
    fn a_long_line_is_shown_around_the_name() {
        let line = format!(
            "    Check({}, Field<int>(game, \"_surfaceColorStamps\"));",
            "\"_surfaceBaseKnown\", ".repeat(8)
        );
        let none = Defined::default();
        let places = scan("Checks.cs", &line, "_surfaceColorStamps", &none);
        let text = &places[0].text;
        assert!(
            text.starts_with('…') && text.contains("\"_surfaceColorStamps\"));"),
            "{text}"
        );
        assert!(text.chars().count() <= EXCERPT + 2, "{text}");
        // A short line is shown whole.
        assert_eq!(
            scan("Checks.cs", "  Call(game, \"Draw\");", "Draw", &none)[0].text,
            "Call(game, \"Draw\");"
        );
    }

    #[test]
    fn a_distinctive_name_in_documentation_and_data_is_reported() {
        let root = indexed(&[
            (
                "src/weather.rs",
                "pub fn advance_season_coverage() {}\npub fn keep() {}\n",
            ),
            ("docs/weather.md", "`advance_season_coverage` melts snow.\n"),
            (
                "docs/ARCHIVE/2025/weather.md",
                "`advance_season_coverage` melted snow.\n",
            ),
            (
                "data/hooks.json",
                "{\"after_turn\": \"advance_season_coverage\"}\n",
            ),
        ]);
        let (before, after) = edit(
            root.path(),
            "src/weather.rs",
            "pub fn advance_season_coverage() {}\n",
            "",
        );
        let notice = check(root.path(), "src/weather.rs", &before, &after).unwrap();
        assert!(notice.contains("data/hooks.json:1 in data:"), "{notice}");
        assert!(
            notice.contains("docs/weather.md:1 in documentation:"),
            "{notice}"
        );
        let data = notice.find("in data").unwrap();
        assert!(data < notice.find("in documentation").unwrap(), "{notice}");
        // An archive is history, which the edit must not change.
        assert!(!notice.contains("ARCHIVE"), "{notice}");
    }

    #[test]
    fn without_an_index_only_the_edited_file_is_read() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("checks.py"), "CALLS = [\"area\"]\n").unwrap();
        let area = "def area(width, height):\n    return width * height\n\n";
        let lib = format!("{area}print(area(2, 3))\n");
        let notice = check(root.path(), "lib.py", &lib, "print(area(2, 3))\n").unwrap();
        // Python is not compiled, so the call is listed.
        let call = "lib.py:1 code: print(area(2, 3))";
        assert!(notice.contains(call), "{notice}");
        assert!(!notice.contains("checks.py"), "{notice}");
        // In C# the rest of the file is the compiler's to check.
        fs::write(root.path().join("Checks.cs"), CHECKS).unwrap();
        let after = RENDERER.replacen("    private int _rippleVertices;\n", "", 1);
        assert_eq!(check(root.path(), "Renderer.cs", RENDERER, &after), None);
        assert!(!root.path().join(".siecode").exists());
    }

    #[test]
    fn the_hook_answers_claude_code_with_context_for_the_agent() {
        let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
        let (before, _) = edit(
            root.path(),
            "Renderer.cs",
            "    private int _rippleVertices;\n",
            "",
        );
        let file = root.path().join("Renderer.cs");
        let event = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "cwd": root.path(),
            "tool_input": {"file_path": file, "old_string": "    private int _rippleVertices;\n", "new_string": ""},
            "tool_response": {"originalFile": before},
        });
        let notice = |event: &Value, started: Option<&Path>| {
            let answer: Value =
                serde_json::from_str(&answer(&event.to_string(), started)?).unwrap();
            assert_eq!(answer["hookSpecificOutput"]["hookEventName"], "PostToolUse");
            Some(
                answer["hookSpecificOutput"]["additionalContext"]
                    .as_str()?
                    .to_owned(),
            )
        };
        assert!(
            notice(&event, None)
                .unwrap()
                .contains("Checks.cs:5 in a string:")
        );
        // The file keeps "\r\n" line ends, which Claude Code reports as "\n".
        let after = fs::read_to_string(&file).unwrap();
        fs::write(&file, after.replace('\n', "\r\n")).unwrap();
        let crlf = notice(&event, None).unwrap();
        assert!(crlf.contains("Checks.cs:5 in a string:"), "{crlf}");
        assert!(crlf.contains("and 1 code reference in 1 file"), "{crlf}");
        // After a cd into a subfolder the project is still where Claude Code started.
        let mut moved = event.clone();
        fs::create_dir(root.path().join("docs")).unwrap();
        moved["cwd"] = json!(root.path().join("docs"));
        assert_eq!(notice(&moved, None), None);
        assert!(
            notice(&moved, Some(root.path()))
                .unwrap()
                .contains("Checks.cs:5 in a string:")
        );
        // Another event, a new file or a file outside the project says nothing.
        let mut other = event.clone();
        other["hook_event_name"] = json!("PreToolUse");
        assert_eq!(answer(&other.to_string(), None), None);
        let mut created = event.clone();
        created["tool_name"] = json!("Write");
        created["tool_response"] = json!({"originalFile": null});
        created["tool_input"] = json!({"file_path": file, "content": "class Renderer {}"});
        assert_eq!(answer(&created.to_string(), None), None);
        let mut outside = event;
        outside["tool_input"]["file_path"] = json!(r"C:\elsewhere\Renderer.cs");
        assert_eq!(answer(&outside.to_string(), None), None);
        assert_eq!(answer("not json", None), None);
    }

    /// What Claude Code tells its hook after a command.
    fn command_event(root: &Path, command: &str, failed: bool) -> Value {
        json!({
            "hook_event_name": if failed { "PostToolUseFailure" } else { "PostToolUse" },
            "tool_name": "Bash",
            "cwd": root,
            "duration_ms": 400,
            "tool_input": {"command": command},
        })
    }

    fn told(event: &Value) -> Option<String> {
        let answer: Value = serde_json::from_str(&answer(&event.to_string(), None)?).unwrap();
        let answer = &answer["hookSpecificOutput"];
        assert_eq!(answer["hookEventName"], event["hook_event_name"]);
        Some(answer["additionalContext"].as_str()?.to_owned())
    }

    /// Set a file's time as if it was written some seconds ago.
    fn written_ago(path: &Path, seconds: u64) {
        let time = std::time::SystemTime::now() - Duration::from_secs(seconds);
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn a_command_that_changes_a_file_is_told_the_same_as_an_edit() {
        let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
        let root = root.path();
        let file = root.join("Renderer.cs");
        let field = "    private int _rippleVertices;\n";
        let rows = |notice: &str| notice.split_once('\n').unwrap().1.to_owned();
        let (before, after) = edit(root, "Renderer.cs", field, "");
        let expected = check(root, "Renderer.cs", &before, &after).unwrap();
        assert!(expected.starts_with("SIECode checked this edit."));
        let restore = || {
            fs::write(&file, RENDERER).unwrap();
            written_ago(&file, 60);
            project_search::sync(root, &AtomicBool::new(false)).unwrap();
        };
        for (command, failed, asked) in [
            ("python tools/clean.py", false, false),
            ("sed -i '/_rippleVertices;/d' Renderer.cs", false, false),
            ("git apply clean.patch", false, false),
            // It changed the file and failed later.
            ("python tools/clean.py && cargo test", true, false),
            // A question about the project updated the index before the hook ran.
            ("python tools/clean.py", false, true),
        ] {
            restore();
            fs::write(&file, &after).unwrap();
            if asked {
                project_search::sync(root, &AtomicBool::new(false)).unwrap();
            }
            let event = command_event(root, command, failed);
            let notice = told(&event).unwrap_or_else(|| panic!("nothing after {command}"));
            assert!(
                notice.starts_with("SIECode checked what this command changed."),
                "{notice}"
            );
            assert_eq!(rows(&notice), rows(&expected), "{command}");
            // Each change is told once.
            assert_eq!(told(&event), None, "{command}");
        }
    }

    #[test]
    fn commands_that_changed_nothing_themselves_say_nothing() {
        let root = indexed(&[("Renderer.cs", RENDERER), ("Checks.cs", CHECKS)]);
        let root = root.path();
        let file = root.join("Renderer.cs");
        let changed = RENDERER.replace("    private int _rippleVertices;\n", "");
        let write = |seconds: u64| {
            fs::write(&file, &changed).unwrap();
            written_ago(&file, seconds);
        };
        // The user changed the file earlier.
        write(120);
        assert_eq!(told(&command_event(root, "python tools/x.py", false)), None);
        fs::write(&file, RENDERER).unwrap();
        written_ago(&file, 60);
        project_search::sync(root, &AtomicBool::new(false)).unwrap();
        // Another version of the files, a command that only reads, and one that goes on.
        write(0);
        assert_eq!(told(&command_event(root, "git checkout main", false)), None);
        fs::write(&file, RENDERER).unwrap();
        written_ago(&file, 60);
        project_search::sync(root, &AtomicBool::new(false)).unwrap();
        write(0);
        assert_eq!(told(&command_event(root, "cat Renderer.cs", false)), None);
        let mut background = command_event(root, "python tools/x.py", false);
        background["tool_input"]["run_in_background"] = json!(true);
        assert_eq!(told(&background), None);
        // The change is still there to be told of.
        assert!(told(&command_event(root, "python tools/x.py", false)).is_some());
        // Without an index there is nothing to compare with, and none is made.
        let bare = tempfile::tempdir().unwrap();
        fs::write(bare.path().join("Renderer.cs"), &changed).unwrap();
        let event = command_event(bare.path(), "python tools/x.py", false);
        assert_eq!(told(&event), None);
        assert!(!bare.path().join(".siecode").exists());
    }

    #[test]
    fn a_command_over_several_files_gets_one_notice() {
        let root = indexed(&[
            ("Renderer.cs", RENDERER),
            ("Checks.cs", CHECKS),
            ("Rain.cs", "class Rain\n{\n    int _drops;\n}\n"),
            (
                "More.cs",
                "class More { void Run(Rain rain) { Field<int>(rain, \"_drops\"); } }\n",
            ),
            ("Part.cs", "partial class Sky\n{\n    int _clouds;\n}\n"),
            ("Part.More.cs", "partial class Sky\n{\n}\n"),
            (
                "See.cs",
                "class See { void Run(Sky sky) { Field<int>(sky, \"_clouds\"); } }\n",
            ),
        ]);
        let root = root.path();
        // Renamed everywhere: nothing is left behind.
        for file in ["Renderer.cs", "Checks.cs"] {
            let text = fs::read_to_string(root.join(file)).unwrap();
            fs::write(root.join(file), text.replace("_rippleVertices", "_ripples")).unwrap();
        }
        let event = command_event(root, "python tools/rename.py", false);
        assert_eq!(told(&event), None);
        // Moved to another part of the same class.
        fs::write(root.join("Part.cs"), "partial class Sky\n{\n}\n").unwrap();
        fs::write(
            root.join("Part.More.cs"),
            "partial class Sky\n{\n    int _clouds;\n}\n",
        )
        .unwrap();
        assert_eq!(told(&event), None);
        // One field is gone and one file with another.
        edit(root, "Renderer.cs", "    private int _ripples;\n", "");
        fs::remove_file(root.join("Rain.cs")).unwrap();
        let notice = told(&event).unwrap();
        assert!(
            notice.contains("_ripples is no longer defined in Renderer.cs:"),
            "{notice}"
        );
        assert!(
            notice.contains("_drops is no longer defined in Rain.cs:"),
            "{notice}"
        );
        assert_eq!(notice.matches("SIECode checked").count(), 1, "{notice}");
    }

    #[test]
    fn a_word_that_only_looks_like_the_name_is_not_reported() {
        let root = indexed(&[
            (
                "tools/page.py",
                "ROWS = 1\nCOLUMNS, PAGE_SIZE = 2, 3\n\ndef card(size):\n    def hidden():\n        pass\n    hidden()\n\ndef paste(part):\n    pass\n\ndef keep(im):\n    im.paste(1)\n",
            ),
            (
                "tools/canvas.py",
                "import image\n\ndef run(canvas):\n    canvas.paste(image.new(), (0, 0))\n    text = 'hidden'\n",
            ),
            (
                "tools/use.py",
                "import page\n\ndef run(size):\n    page.paste(size)\n    call(page, 'card')\n",
            ),
            (
                "Shop/Pay.cs",
                "class Pay { string Kind() => Pick(\"card\", \"cash\"); string Mode => \"hidden\"; }\n",
            ),
            (
                "Shop/Print.cs",
                "class Print {\n    void Run() { Use(\"PAGE_SIZE\"); }\n    [JsonPropertyName(\"PAGE_SIZE\")] int Size;\n}\n",
            ),
        ]);
        let root = root.path();
        let notice = |old: &str, new: &str| {
            let (before, after) = edit(root, "tools/page.py", old, new);
            let notice = check(root, "tools/page.py", &before, &after);
            fs::write(root.join("tools/page.py"), before).unwrap();
            notice
        };
        // Still defined, now together with another.
        assert_eq!(
            notice(
                "ROWS = 1\nCOLUMNS, PAGE_SIZE = 2, 3\n",
                "ROWS, COLUMNS, PAGE_SIZE = 1, 2, 3\n"
            ),
            None
        );
        assert!(
            notice("COLUMNS, PAGE_SIZE = 2, 3", "COLUMNS = 2")
                .unwrap()
                .contains(concat!(
                    "  Shop/Print.cs:2 in a string: void Run() { Use(\"PAGE_SIZE\"); }\n",
                    "A name in a string"
                ))
        );
        // A function inside a function has no name outside it.
        assert_eq!(
            notice(
                "    def hidden():\n        pass\n    hidden()\n",
                "    pass\n"
            ),
            None
        );
        // The word for a way to pay is not the function, but a file that names its module may
        // mean it.
        let card = notice("def card(size):", "def ticket(size):").unwrap();
        assert!(card.contains("tools/use.py:5 in a string"), "{card}");
        assert!(!card.contains("Pay.cs"), "{card}");
        // Neither is a method of an image.
        let paste = notice("def paste(part):\n    pass\n\n", "").unwrap();
        assert!(paste.contains("tools/use.py:4 code"), "{paste}");
        assert!(!paste.contains("canvas.py"), "{paste}");
        assert!(!paste.contains("  tools/page.py:"), "{paste}");
    }

    #[test]
    fn each_check_can_be_followed_in_the_log() {
        let root = indexed(&[("Renderer.cs", RENDERER)]);
        let took = Duration::from_millis(12);
        record(root.path(), "Bash", took, "no code changed", None);
        record(root.path(), "Codex", took, "Renderer.cs", Some("notice"));
        let log = fs::read_to_string(root.path().join(LOG)).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert!(
            lines[0].ends_with("  Bash  12 ms  silent  no code changed"),
            "{log}"
        );
        assert!(
            lines[1].ends_with("  Codex  12 ms  notice  Renderer.cs"),
            "{log}"
        );
    }

    #[test]
    fn positions_tell_code_comments_and_strings_apart() {
        let at = |line: &str, name: &str| line.find(name).unwrap();
        let line = "let a = call(\"name\"); // name";
        assert!(matches!(
            position("rs", line, at(line, "name")),
            Position::String("name")
        ));
        assert!(matches!(
            position("rs", line, line.rfind("name").unwrap()),
            Position::Comment
        ));
        let line = "x = 'name' # name";
        assert!(matches!(
            position("py", line, at(line, "name")),
            Position::String("name")
        ));
        assert!(matches!(
            position("py", line, line.rfind("name").unwrap()),
            Position::Comment
        ));
        // A C# character literal is not a string.
        let line = "if (c == '\"') name();";
        assert!(matches!(
            position("cs", line, at(line, "name")),
            Position::Code
        ));
        let line = "/* name */ call();";
        assert!(matches!(
            position("rs", line, at(line, "name")),
            Position::Comment
        ));
        assert_eq!(
            parameters("public void Rain(float time, int wind)", "Rain"),
            "(float time, int wind)"
        );
        assert_eq!(parameters("int Count", "Count"), "int Count");
        assert_eq!(count("a_b ab a_b2 a_b", "a_b"), 2);
        assert_eq!(words("a_b ab a_b2 a_b\n(a_b)")["a_b"], 3);
        assert_eq!(count("a_b ab a_b2 a_b\n(a_b)", "a_b"), 3);
    }
}
