// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a commit makes harder to maintain: a long function that grew, a new function that does
//! the same as another, and code that now stands in several places. The agent hears it right
//! after the commit, while it still knows the code. It says nothing about code that the commit
//! only moved, and nothing at all where there is nothing to tell.

use super::{MAX_CHANGED, in_time, note, repeats};
use crate::code_map::{self, Symbol};
use crate::{code_parser, project_search, review};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Lines from which a function is long.
const LONG: usize = 100;

/// Lines by which a long function must have grown.
const GROWN: usize = 20;

/// Lines from which a function is worth merging with its copy.
const COPY: usize = 5;

/// What is shown of each kind.
const SHOWN: usize = 3;

/// Places shown for code that stands in several.
const PLACES: usize = 6;

/// Commits that one command can make and the check still follows.
const COMMITS: &str = "30";

/// Characters of a line that say something. Brackets alone recur everywhere.
const TELLING: usize = 4;

/// What a commit did to one file, by line numbers after it.
#[derive(Default)]
pub(super) struct Lines {
    pub(super) new: BTreeSet<usize>,
    /// Where lines went that stand nowhere else now.
    gone: Vec<usize>,
}

impl Lines {
    /// How many lines of a function are new.
    fn new_in(&self, function: &Symbol) -> usize {
        self.new.range(function.line..=function.end_line).count()
    }

    /// How many more lines a function has than before the commit.
    fn growth(&self, function: &Symbol) -> usize {
        let within = |line: &&usize| (function.line..=function.end_line).contains(*line);
        let gone = self.gone.iter().filter(within).count();
        self.new_in(function).saturating_sub(gone)
    }
}

/// What a commit did to the project. A line that it took from one place and put in another is
/// neither new nor removed.
#[derive(Default)]
pub(super) struct Changes {
    pub(super) files: HashMap<String, Lines>,
    pub(super) removed: Vec<String>,
}

/// What to tell the agent about the commits that a command made since `since`, in Unix time.
pub(super) fn check(project: &Path, by: &str, since: Duration) -> Option<String> {
    let began = Instant::now();
    let (old, new) = committed(project, since)?;
    let (outcome, notice) =
        in_time(|late| compare(project, &old, &new, late)).unwrap_or_else(|error| (error, None));
    note(project, by, began, &outcome, notice.as_deref());
    notice
}

/// The commits before and after what a command committed. An amended commit is compared with what
/// it was before. None when there was no commit, or none before it.
fn committed(project: &Path, since: Duration) -> Option<(String, String)> {
    let log = ["log", "-g", "--date=unix", "--format=%H %gd %gs", "-n"];
    let log = review::ask(project, &[&log[..], &[COMMITS, "HEAD"]].concat())?;
    // Each row is such as `<id> HEAD@{1767000000} commit (amend): Fix it`, the latest first.
    let made = |row: &&str| {
        let mut words = row.splitn(3, ' ').skip(1);
        let time = words.next().and_then(|place| {
            let time = place.split_once('{')?.1.strip_suffix('}')?;
            time.parse::<u64>().ok()
        });
        time.is_some_and(|time| time >= since.as_secs())
            && words
                .next()
                .is_some_and(|did| did.starts_with("commit") && !did.starts_with("commit (merge)"))
    };
    let id = |row: &str| row.split(' ').next().map(str::to_owned);
    let before = log.lines().find(|row| !made(row))?;
    let latest = log.lines().next().filter(made)?;
    Some((id(before)?, id(latest)?))
}

/// What the check looked at, for the log, and what it tells.
fn compare(
    project: &Path,
    old: &str,
    new: &str,
    late: &AtomicBool,
) -> Result<(String, Option<String>), String> {
    let mut changes = changes(project, old, new).ok_or("Git did not show the commit")?;
    changes.files.retain(|path, _| code_parser::supports(path));
    let outcome = format!("commit of {} code files", changes.files.len());
    if changes.files.is_empty() || changes.files.len() > MAX_CHANGED {
        return Ok((outcome, None));
    }
    let index = project_search::sync(project, late)?;
    let functions = code_map::functions(&index, late)?;
    let copies = code_map::copies(&index, late)?;
    let repeats = repeats::find(&index.db, &functions, &copies, &changes, late)?;
    let notice = notice(
        &grown(&functions, &changes),
        &copied(&copies, &changes),
        &repeats,
    );
    Ok((outcome, notice))
}

/// The lines that differ between two commits. A file that was changed again since is left out: its
/// lines have moved on.
fn changes(project: &Path, old: &str, new: &str) -> Option<Changes> {
    let diff = |more: &[&str]| {
        let always = [
            "-c",
            "core.quotePath=false",
            "diff",
            "--relative",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
        ];
        review::ask(project, &[&always[..], more].concat())
    };
    let lines = ["-U0", "-M", "--src-prefix=a/", "--dst-prefix=b/", old, new];
    let mut changes = read(&diff(&lines)?);
    for path in diff(&["--name-only", new])?.lines() {
        changes.files.remove(path);
    }
    Some(changes)
}

/// A line that a commit removed or added, and where it is or was by the lines after the commit.
struct Line<'a> {
    path: &'a str,
    at: usize,
    text: &'a str,
    new: bool,
}

/// The lines that say something in what `git diff -U0` printed.
fn telling_lines(diff: &str) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    // A file that is gone has no path after the commit.
    let mut path = "";
    // The line after the commit, and how many lines of the hunk are still to come.
    let (mut at, mut minus, mut plus) = (0, 0, 0);
    for row in diff.lines() {
        if let Some(text) = row.strip_prefix('-').filter(|_| minus > 0) {
            minus -= 1;
            let (text, new) = (text.trim(), false);
            lines.push(Line {
                path,
                at,
                text,
                new,
            });
        } else if let Some(text) = row.strip_prefix('+').filter(|_| plus > 0) {
            plus -= 1;
            let (text, new) = (text.trim(), true);
            lines.push(Line {
                path,
                at,
                text,
                new,
            });
            at += 1;
        } else if let Some(name) = row.strip_prefix("+++ ") {
            path = name
                .strip_prefix("b/")
                .map_or("", |name| name.trim_end_matches('\t'));
        } else if let Some(hunk) = row.strip_prefix("@@ ") {
            // Such as `-12,3 +14 @@ fn name()`.
            let mut sides = hunk.split(' ').map(|side| {
                let side = side.trim_start_matches(['-', '+']);
                let (start, count) = side.split_once(',').unwrap_or((side, "1"));
                (start.parse().unwrap_or(0), count.parse().unwrap_or(0))
            });
            (_, minus) = sides.next().unwrap_or_default();
            (at, plus) = sides.next().unwrap_or_default();
        }
    }
    lines.retain(|line| line.text.len() >= TELLING);
    lines
}

/// Read what `git diff -U0` printed, without the lines that only moved.
fn read(diff: &str) -> Changes {
    let lines = telling_lines(diff);
    // How often each text went and came. As many of both were only moved.
    let mut moved: HashMap<&str, [usize; 2]> = HashMap::new();
    for line in &lines {
        moved.entry(line.text).or_default()[usize::from(line.new)] += 1;
    }
    for sides in moved.values_mut() {
        *sides = [sides[0].min(sides[1]); 2];
    }
    let mut changes = Changes::default();
    for Line {
        path,
        at,
        text,
        new,
    } in lines
    {
        let left = &mut moved.entry(text).or_default()[usize::from(new)];
        if *left > 0 {
            *left -= 1;
            continue;
        }
        let file = changes.files.entry(path.to_owned()).or_default();
        if new {
            file.new.insert(at);
        } else {
            file.gone.push(at);
            changes.removed.push(text.to_owned());
        }
    }
    changes
}

/// The long functions that grew, and by how many lines, most first.
fn grown<'a>(functions: &'a [Symbol], changes: &Changes) -> Vec<(&'a Symbol, usize)> {
    let mut grown: Vec<_> = functions
        .iter()
        .filter(|function| length(function) >= LONG)
        .filter_map(|function| {
            Some((
                function,
                changes.files.get(&function.path)?.growth(function),
            ))
        })
        .filter(|(_, growth)| *growth >= GROWN)
        .collect();
    grown.sort_by_key(|(_, growth)| std::cmp::Reverse(*growth));
    grown
}

fn length(function: &Symbol) -> usize {
    function.end_line - function.line + 1
}

/// The groups of equal functions that the commit added one to, which is then the first.
fn copied<'a>(copies: &'a [Vec<Symbol>], changes: &Changes) -> Vec<Vec<&'a Symbol>> {
    // Lines with only a bracket are not counted as new, so a third is most of a function.
    let new = |function: &Symbol| {
        let lines = changes.files.get(&function.path);
        lines.is_some_and(|lines| lines.new_in(function) * 3 >= length(function))
    };
    copies
        .iter()
        .filter(|group| {
            group.iter().any(&new) && group.iter().all(|function| length(function) >= COPY)
        })
        .map(|group| {
            let mut group: Vec<&Symbol> = group.iter().collect();
            group.sort_by_key(|function| !new(function));
            group
        })
        .collect()
}

/// What the agent is told, or nothing.
fn notice(
    grown: &[(&Symbol, usize)],
    copied: &[Vec<&Symbol>],
    repeats: &[repeats::Repeat],
) -> Option<String> {
    let sections = [
        (
            "Long functions that grew:",
            rows(grown, |(function, growth)| {
                let place = format!("{}:{}", function.path, function.line);
                let lines = length(function);
                format!(
                    "{}  {place}: {lines} lines, {growth} more",
                    function.label()
                )
            }),
        ),
        (
            "Functions that do the same:",
            rows(copied, |group| {
                let place = |f: &&Symbol| format!("{}  {}:{}", f.label(), f.path, f.line);
                let places: Vec<String> = group.iter().map(place).collect();
                some(&places)
            }),
        ),
        (
            "The same code in several places:",
            rows(repeats, |repeat| {
                let places = some(&together(&repeat.places));
                format!(
                    "{}\n    {} places: {places}",
                    repeat.text,
                    repeat.places.len()
                )
            }),
        ),
    ];
    if sections.iter().all(|(_, rows)| rows.is_empty()) {
        return None;
    }
    let mut notice = "SIECode compared the committed code with the code before it. If one of \
                      these is not intended, fix it in a new commit:\n"
        .to_owned();
    for (title, rows) in sections.iter().filter(|(_, rows)| !rows.is_empty()) {
        let _ = write!(notice, "{title}\n{rows}");
    }
    Some(notice)
}

/// The first rows of a section, and how many more there are.
fn rows<T>(found: &[T], row: impl Fn(&T) -> String) -> String {
    let mut text = String::new();
    for one in found.iter().take(SHOWN) {
        let _ = writeln!(text, "  {}", row(one));
    }
    if found.len() > SHOWN {
        let _ = writeln!(text, "  and {} more", found.len() - SHOWN);
    }
    text
}

fn some(places: &[String]) -> String {
    let mut text = places[..places.len().min(PLACES)].join(", ");
    if places.len() > PLACES {
        let _ = write!(text, " and {} more", places.len() - PLACES);
    }
    text
}

/// Places such as `src/a.rs:12` and `:40`, which names the file only once.
fn together(places: &[(String, usize)]) -> Vec<String> {
    let mut named = HashSet::new();
    places
        .iter()
        .map(|(path, line)| match named.insert(path) {
            true => format!("{path}:{line}"),
            false => format!(":{line}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{command_event, indexed, told};
    use super::*;
    use std::fs;

    fn git(root: &Path, args: &[&str]) {
        let user = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
        let settings = ["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"];
        let done = review::ask(root, &[&user[..], &settings[..], args].concat());
        assert!(done.is_some(), "{args:?}");
    }

    /// A project whose files are committed, with nothing committed by the agent yet.
    fn committed_project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = indexed(files);
        fs::write(root.path().join(".gitignore"), ".siecode/\n").unwrap();
        git(root.path(), &["init", "-q"]);
        commit(root.path(), &["-m", "Start"]);
        // The history of the head has a row that is no commit, as it does after any time.
        git(root.path(), &["checkout", "-q", "-b", "work"]);
        root
    }

    fn commit(root: &Path, how: &[&str]) {
        git(root, &["add", "-A"]);
        git(root, &[&["commit", "-q"], how].concat());
    }

    /// Write the files, commit them and give what the agent is told.
    fn after(root: &Path, files: &[(&str, &str)], how: &[&str]) -> Option<String> {
        for (path, text) in files {
            fs::write(root.join(path), text).unwrap();
        }
        commit(root, how);
        told(&command_event(root, "git add -A && git commit -m x", false))
    }

    /// A function of so many lines, each unlike the others.
    fn long(name: &str, lines: usize) -> String {
        let body = (2..lines).map(|line| format!("    step_{line}({line});\n"));
        format!("pub fn {name}() {{\n{}}}\n", body.collect::<String>())
    }

    const TOTAL: &str = "pub fn total(prices: &[u32]) -> u32 {\n    let mut sum = 0;\n    for price in prices {\n        sum += price * 2;\n    }\n    sum\n}\n";
    const OPEN: &str =
        "    if project.join(\".shop/orders.db\").is_file() {\n        work();\n    }\n";

    /// Functions that all look for the same file and then differ.
    fn uses(names: &[&str]) -> String {
        let one = |name: &&str| {
            format!("pub fn {name}(project: &Path) {{\n{OPEN}    {name}_all();\n}}\n")
        };
        names.iter().map(one).collect()
    }

    #[test]
    fn a_commit_that_repeats_code_or_lets_a_function_grow_is_told() {
        let start = [
            ("src/shop.rs", &*(long("run", 90) + TOTAL)),
            ("src/desk.rs", "pub fn desk() {}\n"),
        ];
        let root = committed_project(&start);
        let sum = TOTAL.replace("total", "add").replace("sum", "all");
        let desk = uses(&["open", "close", "count"]);
        let changed = [
            ("src/shop.rs", &*(long("run", 130) + TOTAL)),
            ("src/desk.rs", &*(desk + &sum)),
        ];
        let notice = after(root.path(), &changed, &["-m", "Add"]).unwrap();
        for row in [
            "Long functions that grew:\n  shop::run  src/shop.rs:1: 130 lines, 40 more\n",
            "Functions that do the same:\n  desk::add  src/desk.rs:19, shop::total  src/shop.rs:131\n",
            "  if project.join(\".shop/orders.db\").is_file() { work(); }\n    3 places: src/desk.rs:2, :8, :14\n",
        ] {
            assert!(notice.contains(row), "{notice}");
        }
        // What was told of one commit is not told of the next.
        git(root.path(), &["checkout", "-q", "-b", "next"]);
        let more = [("src/more.rs", "pub fn more() {}\n")];
        assert_eq!(after(root.path(), &more, &["-m", "More"]), None);
        // An amended commit is compared with what it was.
        git(root.path(), &["checkout", "-q", "-b", "amended"]);
        let longer = [("src/shop.rs", &*(long("run", 160) + TOTAL))];
        let notice = after(root.path(), &longer, &["--amend", "--no-edit"]).unwrap();
        assert!(notice.contains("160 lines, 30 more"), "{notice}");
        assert!(!notice.contains("several places"), "{notice}");
    }

    #[test]
    fn code_that_a_commit_only_moved_or_rewrote_says_nothing() {
        let run = long("run", 130);
        let desk = uses(&["open", "close", "count"]);
        let root = committed_project(&[
            ("src/shop.rs", &*(run.clone() + TOTAL)),
            ("src/desk.rs", &desk),
        ]);
        let root = root.path();
        // Two files trade what they hold.
        let moved = [("src/shop.rs", &*desk), ("src/desk.rs", &*(run + TOTAL))];
        assert_eq!(after(root, &moved, &["-m", "Move"]), None);
        // The same places get other code around the name.
        git(root, &["checkout", "-q", "-b", "next"]);
        let rewritten = desk.replace("project.join(", "project.to_owned().join(");
        let rewritten = [("src/shop.rs", &*rewritten)];
        assert_eq!(after(root, &rewritten, &["-m", "Rewrite"]), None);
    }

    #[test]
    fn code_that_the_project_repeats_everywhere_is_told_only_when_a_commit_spreads_it() {
        let root = committed_project(&[("src/a.rs", &uses(&["a", "b", "c", "d"]))]);
        let root = root.path();
        let one = [("src/b.rs", &*uses(&["e"]))];
        assert_eq!(after(root, &one, &["-m", "One more"]), None);
        git(root, &["checkout", "-q", "-b", "next"]);
        let many = [("src/c.rs", &*uses(&["f", "g", "h", "i", "j"]))];
        let notice = after(root, &many, &["-m", "Twice as many"]).unwrap();
        assert!(notice.contains("10 places: src/c.rs:2, "), "{notice}");
    }

    #[test]
    fn code_that_only_looks_alike_and_files_changed_since_are_left_out() {
        let root = committed_project(&[("src/shop.rs", "pub fn shop() {}\n")]);
        let root = root.path();
        // Arguments that are no whole expression, and an expression that names nothing.
        let alike = ["one", "two", "six"]
            .map(|name| {
                format!(
                    "pub fn {name}() {{\n    {name}_call(list, \"field\", (at, end), at);\n    let {name} = list.iter().map(|x| x + 1).max();\n}}\n"
                )
            })
            .concat();
        assert_eq!(
            after(root, &[("src/alike.rs", &alike)], &["-m", "Alike"]),
            None
        );
        git(root, &["checkout", "-q", "-b", "next"]);
        fs::write(root.join("src/shop.rs"), long("shop", 130)).unwrap();
        commit(root, &["-m", "Grow"]);
        fs::write(
            root.join("src/shop.rs"),
            "// Again\n".to_owned() + &long("shop", 130),
        )
        .unwrap();
        let event = command_event(root, "git commit -am Grow", false);
        assert_eq!(told(&event), None);
        fs::write(root.join("src/shop.rs"), long("shop", 130)).unwrap();
        assert!(
            told(&event)
                .unwrap()
                .contains("shop::shop  src/shop.rs:1: 130 lines")
        );
        // Only a commit is looked at.
        assert_eq!(told(&command_event(root, "git status", false)), None);
    }

    #[test]
    fn a_diff_is_read_by_its_line_counts() {
        let diff = "diff --git a/q.sql b/q.sql\n--- a/q.sql\n+++ b/q.sql\n@@ -3,2 +3 @@ select\n--- a comment\n-from orders\n+++ counter;\n@@ -9,0 +9,2 @@\n+where paid\n+)\ndiff --git a/old.sql b/old.sql\n--- a/old.sql\n+++ /dev/null\n@@ -1 +0,0 @@\n-where paid\n";
        let changes = read(diff);
        let file = &changes.files["q.sql"];
        // One line came from the file that is gone, and a bracket says nothing.
        assert_eq!(file.new, BTreeSet::from([3]));
        assert_eq!(file.gone, [3, 3]);
        assert_eq!(changes.removed, ["-- a comment", "from orders"]);
    }
}
