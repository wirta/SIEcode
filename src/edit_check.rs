// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What an edit leaves behind: a definition it removed, or a function whose parameters it
//! changed, that other places still name. A compiler sees the code that names it, but not a
//! member named in a string for reflection, a shader parameter set by name, data or a
//! document. The notice lists those first and only counts the code that a compiler checks.
//! The agent hears it without asking: Claude Code runs `siecode hook` after each edit, Codex
//! is told while its turn runs and the local agent finds it in the edit's result.

use crate::{code_map, code_parser, file_review, project_search, short_text};
use regex::Regex;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;

/// Names reported for one edit.
const MAX_NAMES: usize = 4;
/// Names looked up for one edit. An edit that removes more is a rewrite.
const MAX_CHECKED: usize = 64;
/// Places shown for one name.
const MAX_PLACES: usize = 5;
/// Files searched for one name, best matches first.
const MAX_FILES: usize = 200;

/// Claude Code's PostToolUse hook. `event` is what Claude Code sends on standard input; the
/// answer, for standard output, adds the notice to the agent's context. `started` is the
/// folder Claude Code started in, which it names in `CLAUDE_PROJECT_DIR`: the event names
/// only the current folder, which a `cd` may have moved into the project's subfolder. Any
/// failure says nothing, so the hook never stands in the way of an edit.
pub fn hook(event: &str, started: Option<&Path>) -> Option<String> {
    let event: Value = serde_json::from_str(event).ok()?;
    let tool = event["tool_name"].as_str()?;
    if event["hook_event_name"] != "PostToolUse" || !matches!(tool, "Edit" | "MultiEdit" | "Write")
    {
        return None;
    }
    let project = match started {
        Some(started) => started,
        None => Path::new(event["cwd"].as_str()?),
    };
    let file = event["tool_input"]["file_path"].as_str()?;
    let name = file_review::project_relative(project, file).ok()?;
    let after = file_review::read_lossy(project, &name).ok()?;
    let original = event["tool_response"]["originalFile"].as_str();
    // Claude Code reports the text with "\n" line ends where the file keeps "\r\n". Unless
    // both texts end lines alike, every line would differ. Line numbers stay the same.
    let after = if original.is_none_or(|text| !text.contains('\r')) && after.contains("\r\n") {
        after.replace("\r\n", "\n")
    } else {
        after
    };
    // A new file has no earlier text, and nothing can have named it yet.
    let before = match original {
        Some(before) => before.to_owned(),
        None => undo(&after, &event["tool_input"])?,
    };
    let notice = check(project, &name, &before, &after)?;
    Some(
        json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": notice}})
            .to_string(),
    )
}

/// The text before one replacement, for a client that sends only the replaced text.
fn undo(after: &str, input: &Value) -> Option<String> {
    let (old, new) = (input["old_string"].as_str()?, input["new_string"].as_str()?);
    if new.is_empty() || !after.contains(new) {
        return None;
    }
    Some(if input["replace_all"] == true {
        after.replace(new, old)
    } else {
        after.replacen(new, old, 1)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Change {
    Removed,
    Parameters,
}

/// What the notice after an edit says about one name.
struct Left<'a> {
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

/// Whether a place in another file may name a definition of `family` called `name`, as far
/// as its language tells. Code in another language that names a common word means its own,
/// unless it writes the word after the definition's type or module.
fn may_name(place: &Place, family: &str, name: &str, callable: bool) -> bool {
    let same = code_parser::family(&place.path) == family;
    match place.how {
        How::String => place.qualified || !same || calls_by_name(family, callable),
        How::Code => place.qualified || same || distinctive(name),
        _ => true,
    }
}

/// Where other files name `name` in ways that no compiler checks: strings that may bind it
/// by name, data, code in another language that names a distinctive name or writes the name
/// after the definition's type or module, and comments and documents that do. An archive
/// folder holds history and is left out. `definitions` holds the path and scope of each part
/// of the definition, and `callable` says whether it is a function or a macro. The map links
/// code in the definition's own language. Each place is its `path:line` and its row as the
/// notice after an edit reads. Where other files define the name too, only strings and lines
/// that write the name after the type or module count, in files that name the type or module.
/// The flag then says that a string among the places may still mean the other definition.
pub fn named_outside_code(
    db: &Connection,
    name: &str,
    callable: bool,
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
    let files = project_search::best_files(db, name, MAX_FILES).unwrap_or_default();
    let elsewhere = shared(Some(db), &files, name, &paths);
    let family = code_parser::family(paths[0]);
    let mut places: Vec<_> = files
        .iter()
        .filter(|file| {
            !paths.contains(&file.path.as_str())
                && !file.outline
                && !code_map::archived(&file.path)
                && (!elsewhere || names_owner(&file.body, &owners))
        })
        .flat_map(|file| scan(&file.path, &file.body, name, &owners))
        .filter(|place| match place.how {
            How::String => may_name(place, family, name, callable),
            // Where other files define the name, a line that writes it after the type or
            // module still means this definition.
            _ if elsewhere && !place.qualified => false,
            How::Code => {
                code_parser::family(&place.path) != family
                    && may_name(place, family, name, callable)
            }
            _ => true,
        })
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
    check_change(project, path, before, after, &[])
}

/// As [`check`], for `path` in a change of several files. `edited` holds each of its files
/// with the text before it. Where a function's parameters changed, a string on a line that
/// the change rewrote in another of its files is the agent's own update of the call.
pub fn check_change(
    project: &Path,
    path: &str,
    before: &str,
    after: &str,
    edited: &[(String, String)],
) -> Option<String> {
    let old = definitions(path, before);
    if old.is_empty() {
        return None;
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
        return None;
    }
    let new = definitions(path, after);
    let mut asked = Vec::new();
    for (name, defined) in &old {
        let change = match new.get(name) {
            // A parser that lost its place in a broken edit forgets definitions it still
            // reads, so the name itself must have gone from the text too.
            None if {
                let (gone, added) = times(name);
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
        asked.push((name.as_str(), change, defined));
    }
    if asked.is_empty() || asked.len() > MAX_CHECKED {
        return None;
    }
    let index = project
        .join(".siecode/local.sqlite")
        .is_file()
        .then(|| project_search::sync(project, &AtomicBool::new(false)).ok())
        .flatten();
    let family = code_parser::family(path);
    let mut found = Vec::new();
    for (name, change, defined) in asked {
        let callable = defined.callable;
        let files = index.as_ref().map_or_else(Vec::new, |index| {
            project_search::best_files(&index.db, name, MAX_FILES).unwrap_or_default()
        });
        let elsewhere = shared(index.as_ref().map(|index| &index.db), &files, name, &[path]);
        // Code elsewhere may name another definition of the same name, and a changed
        // parameter list is the compiler's to check, except where a string names it.
        let strings_only = elsewhere || change == Change::Parameters;
        let mut places = Vec::new();
        if !strings_only {
            places.extend(scan(path, after, name, &defined.owners));
        }
        // An archive holds history, which an edit must not change.
        for file in files.iter().filter(|file| {
            file.path != path
                && !file.outline
                && !code_map::archived(&file.path)
                && (!elsewhere || names_owner(&file.body, &defined.owners))
        }) {
            places.extend(
                scan(&file.path, &file.body, name, &defined.owners)
                    .into_iter()
                    .filter(|place| {
                        // A removed name written after its type or module means this
                        // definition even where other files define the name.
                        !strings_only
                            || place.how == How::String
                            || (place.qualified && change == Change::Removed)
                    })
                    .filter(|place| may_name(place, family, name, callable))
                    .filter(|place| {
                        change == Change::Removed || !rewritten(edited, place, &file.body)
                    }),
            );
        }
        order(&mut places);
        // The next build names the code that a compiler checks, so it is only counted, and a
        // name that nothing else names is left out.
        let (checked, listed): (Vec<_>, Vec<_>) = places
            .into_iter()
            .partition(|place| place.how == How::Code && compiled(&place.path, path));
        if !listed.is_empty() {
            found.push(Left {
                name,
                change,
                elsewhere,
                listed,
                checked,
            });
        }
    }
    if found.is_empty() {
        return None;
    }
    // What no compiler would catch first, then the names that reach the most files.
    found.sort_by_cached_key(|left| {
        let files: BTreeSet<_> = left.listed.iter().map(|place| &place.path).collect();
        let strings = left.listed.iter().any(|place| place.how == How::String);
        (!strings, std::cmp::Reverse(files.len()), left.name)
    });
    let mut notice = String::from(
        "SIECode checked this edit. Other places still name what it removed or changed:\n",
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
        let _ = writeln!(notice, "{} {what} {path}{also}:", left.name);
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
    Some(notice)
}

/// Whether a change rewrote the line of `place`, whose file now reads `body`: the change
/// edited that file, and its text before held no such line.
fn rewritten(edited: &[(String, String)], place: &Place, body: &str) -> bool {
    let Some((_, before)) = edited.iter().find(|(name, _)| *name == place.path) else {
        return false;
    };
    let line = body.lines().nth(place.line - 1).unwrap_or_default();
    !before.lines().any(|old| old == line)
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
}

/// The names a file defines, with each function's parameter lists.
fn definitions(path: &str, text: &str) -> BTreeMap<String, Defined> {
    let mut found = BTreeMap::new();
    if code_parser::supports(path) {
        for definition in code_parser::parse(path, text).definitions {
            if definition.test || definition.kind == "impl" || definition.name.chars().count() < 3 {
                continue;
            }
            let function = matches!(definition.kind, "fn" | "method");
            let entry = found
                .entry(definition.name.clone())
                .or_insert_with(|| Defined {
                    lists: function.then(BTreeSet::new),
                    ..Defined::default()
                });
            entry.callable |= function || definition.kind == "macro";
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
fn distinctive(name: &str) -> bool {
    name.contains('_')
        || name.chars().any(|c| c.is_ascii_digit())
        || name.chars().skip(1).any(char::is_uppercase)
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

/// The lines of a file that name `name`, one place per line. `owners` are the types or
/// modules of the definition: a comment or document that writes the name after one counts
/// as if the name were distinctive.
fn scan(path: &str, text: &str, name: &str, owners: &BTreeSet<String>) -> Vec<Place> {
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
        let (checks, _) = edit(root.path(), "Checks.cs", "\"Rain\", 1f, 2", "\"Rain\", 2");
        let edited = [
            ("Renderer.cs".to_owned(), before.clone()),
            ("Checks.cs".to_owned(), checks),
        ];
        let change = check_change(root.path(), "Renderer.cs", &before, &after, &edited);
        assert_eq!(change, None);
        // Edited one file at a time, as Claude Code edits, the call is still reported.
        let notice = check(root.path(), "Renderer.cs", &before, &after).unwrap();
        assert!(notice.contains("Checks.cs:6 in a string:"), "{notice}");
        // A removed name stays reported where the change left it written.
        let (before, after) = edit(
            root.path(),
            "Renderer.cs",
            "    private int _rippleVertices;\n",
            "",
        );
        let (checks, _) = edit(root.path(), "Checks.cs", "var count", "var vertices");
        let edited = [("Checks.cs".to_owned(), checks)];
        let notice = check_change(root.path(), "Renderer.cs", &before, &after, &edited).unwrap();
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
            shader_names("float HasLocalDepth,RevealRadiusTiles = 2,Offsets[4] : register(c4);\nfloat4 Blend(float a, float b) { return a; }\n")
                .into_iter()
                .collect::<Vec<_>>(),
            ["Blend", "HasLocalDepth", "Offsets", "RevealRadiusTiles"]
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
            ("scripts/calls.py", "CALLS = [\"shared\"]\n"),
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
            ("src/search.rs", "pub fn walk() {}\npub fn keep() {}\n"),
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
        // The Rust string names a tool, and Python's os.walk is its own.
        assert!(
            !notice.contains("src/tools.rs") && !notice.contains("tests/bench.py"),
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
            "    Check({}, Field<int>(game, \"_terrainColorStamps\"));",
            "\"_terrainBaseKnown\", ".repeat(8)
        );
        let none = BTreeSet::new();
        let places = scan("Checks.cs", &line, "_terrainColorStamps", &none);
        let text = &places[0].text;
        assert!(
            text.starts_with('…') && text.contains("\"_terrainColorStamps\"));"),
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
            let answer: Value = serde_json::from_str(&hook(&event.to_string(), started)?).unwrap();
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
        assert_eq!(hook(&other.to_string(), None), None);
        let mut created = event.clone();
        created["tool_name"] = json!("Write");
        created["tool_response"] = json!({"originalFile": null});
        created["tool_input"] = json!({"file_path": file, "content": "class Renderer {}"});
        assert_eq!(hook(&created.to_string(), None), None);
        let mut outside = event;
        outside["tool_input"]["file_path"] = json!(r"C:\elsewhere\Renderer.cs");
        assert_eq!(hook(&outside.to_string(), None), None);
        assert_eq!(hook("not json", None), None);
    }

    #[test]
    fn an_older_client_without_the_original_file_is_undone_once() {
        let input = json!({"old_string": "fn a() {}", "new_string": "fn b() {}"});
        assert_eq!(
            undo("fn b() {}\nfn b() {}\n", &input).as_deref(),
            Some("fn a() {}\nfn b() {}\n")
        );
        let all = json!({"old_string": "x", "new_string": "y", "replace_all": true});
        assert_eq!(undo("y y", &all).as_deref(), Some("x x"));
        let deleted = json!({"old_string": "fn a() {}", "new_string": ""});
        assert_eq!(undo("", &deleted), None);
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
