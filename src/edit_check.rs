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
//! the index had of them. That way a script, `sed` and `git apply` are checked alike. After one
//! that commits, `commit` also tells which functions grew long and what the commit repeats.

pub mod command;
mod commit;
mod definitions;
mod places;
mod repeats;

pub use definitions::defines;

use crate::labels::Labels;
use crate::{code_parser, file_review, memory, project_search, short_text};
use rusqlite::Connection;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use definitions::{Defined, changed_lines, definitions, in_type, owner, shader, shader_names};
use places::{How, Place, count, extension, may_name, names_owner, order, scan, word_char, words};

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

/// What other places still name that one edit of some files removed or changed, as a notice for
/// the agent. Nothing when nothing does. Other files are searched only in a project that SIECode
/// already indexes. `by` names who edited, for the log.
pub fn after_edit(project: &Path, by: &str, files: &[Changed]) -> Option<String> {
    let began = Instant::now();
    let notice = check(project, files, None, None);
    note(project, by, began, &paths(files), notice.as_deref());
    notice
}

/// As [`after_edit`], for a command that ran for `ran` until now: for every file that changed on
/// disk meanwhile, and for what the command committed.
pub fn after_command(project: &Path, by: &str, command: &str, ran: Duration) -> Option<String> {
    if !memory::exists(project) {
        return None;
    }
    let since =
        Duration::from_nanos(project_search::now().max(0) as u64).saturating_sub(ran + SLACK);
    let left = (!command::only_reads(command))
        .then(|| after_change(project, by, command, since))
        .flatten();
    let committed = command::commits(command)
        .then(|| commit::check(project, by, since))
        .flatten();
    match (left, committed) {
        (Some(left), Some(committed)) => Some(format!("{left}\n{committed}")),
        (left, committed) => left.or(committed),
    }
}

/// What a command left behind that began at `since`, in Unix time.
fn after_change(project: &Path, by: &str, command: &str, since: Duration) -> Option<String> {
    let began = Instant::now();
    let (outcome, notice) = match changed_since(project, since.as_nanos() as i64) {
        Err(error) => (error, None),
        // Moving between versions changes files on both sides of a name.
        Ok(_) if command::moves_versions(command) => ("moved between versions".into(), None),
        Ok((_, files)) if files.is_empty() => ("no code changed".into(), None),
        Ok((_, files)) if files.len() > MAX_CHANGED => {
            (format!("{} files, too many to check", files.len()), None)
        }
        Ok((index, files)) => {
            let until = Some(began + MAX_WAIT);
            let notice = check(project, &files, Some(index), until);
            (paths(&files), notice)
        }
    };
    note(project, by, began, &outcome, notice.as_deref());
    notice
}

fn paths(files: &[Changed]) -> String {
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    paths.join(", ")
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
/// check that saw nothing can be told from one that found nothing. A project that SIECode has no
/// memory of gets none by this.
fn note(project: &Path, by: &str, began: Instant, what: &str, notice: Option<&str>) {
    if memory::exists(project) && crate::model_settings::ModelSettings::debug_learning() {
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

/// Whether a compiler checks the code in `path` that names a definition in `defined_in`:
/// both are in one language that is compiled before it runs.
fn compiled(path: &str, defined_in: &str) -> bool {
    let compiled = |path: &str| {
        matches!(
            extension(path).as_str(),
            "rs" | "cs" | "ts" | "tsx" | "mts" | "cts"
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

/// The notice for all the files of one change. `index` is the project's index, if the caller
/// just brought it up to date, and the search ends at `until`. Where a function's parameters
/// changed, a string on a line that the change rewrote in another of its files is the agent's
/// own update of the call.
fn check(
    project: &Path,
    files: &[Changed],
    index: Option<project_search::Index>,
    until: Option<Instant>,
) -> Option<String> {
    let late = || until.is_some_and(|until| Instant::now() > until);
    let command = index.is_some();
    let indexed = command || memory::exists(project);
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

/// Whether a change rewrote the line of `place`, whose file now reads `body`: the change
/// edited that file, and its text before held no such line.
fn rewritten(files: &[Changed], place: &Place, body: &str) -> bool {
    let Some(file) = files.iter().find(|file| file.path == place.path) else {
        return false;
    };
    let line = body.lines().nth(place.line - 1).unwrap_or_default();
    !file.before.lines().any(|old| old == line)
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

#[cfg(test)]
mod tests;
