// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What the project consists of and what is connected to what, with the place in the source
//! that shows each connection.
//!
//! The index stores what each file says on its own. Connections between files are followed when
//! asked, so a changed file never leaves stale ones behind. As in SIE, a connection that cannot
//! be shown is unknown, not absent: what may be one is reported as possible.
mod find;
mod impact;
mod overview;
mod resolve;
mod tree;
mod types;

use crate::code_parser::{self, EXTERNAL, RELATIVE, join, last};
use crate::labels::Labels;
use crate::project_search::Held;
use crate::{agent_history, knowledge, project_search};
use rusqlite::{Connection, Row, params};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_OUTPUT: usize = 9_000;
const MAX_LEVEL: usize = 12;

/// A method name shared by more types than this says nothing about which one is meant.
const MAX_CANDIDATES: usize = 2;
const MAX_VISITED: usize = 4_000;

pub fn create(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "DROP TABLE IF EXISTS code_files;
         DROP TABLE IF EXISTS code_symbols;
         DROP TABLE IF EXISTS code_links;
         DROP TABLE IF EXISTS code_imports;
         CREATE TABLE code_files(
            file INTEGER PRIMARY KEY,
            lines INTEGER NOT NULL,
            module TEXT NOT NULL,
            doc TEXT NOT NULL,
            test INTEGER NOT NULL
         );
         CREATE TABLE code_symbols(
            id INTEGER PRIMARY KEY,
            file INTEGER NOT NULL,
            scope TEXT NOT NULL,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            line INTEGER NOT NULL,
            end_line INTEGER NOT NULL,
            signature TEXT NOT NULL,
            doc TEXT NOT NULL,
            returns TEXT NOT NULL,
            body_hash BLOB,
            test INTEGER NOT NULL
         );
         CREATE INDEX code_body ON code_symbols(body_hash) WHERE body_hash IS NOT NULL;
         CREATE INDEX code_symbol_path ON code_symbols(name, scope);
         CREATE INDEX code_symbol_scope ON code_symbols(scope);
         CREATE INDEX code_symbol_file ON code_symbols(file);
         CREATE TABLE code_links(
            file INTEGER NOT NULL,
            symbol INTEGER,
            kind TEXT NOT NULL,
            target TEXT NOT NULL,
            name TEXT NOT NULL,
            line INTEGER NOT NULL
         );
         CREATE INDEX code_link_name ON code_links(name);
         CREATE INDEX code_link_symbol ON code_links(symbol);
         CREATE INDEX code_link_file ON code_links(file);
         CREATE TABLE code_imports(
            file INTEGER NOT NULL,
            scope TEXT NOT NULL,
            alias TEXT NOT NULL,
            target TEXT NOT NULL,
            name TEXT NOT NULL,
            private INTEGER NOT NULL
         );
         CREATE INDEX code_import_scope ON code_imports(scope, alias);
         CREATE INDEX code_import_name ON code_imports(name);
         CREATE INDEX code_import_file ON code_imports(file);",
    )
    .map_err(error)
}

pub fn forget(db: &Connection, file: i64) -> Result<(), String> {
    for table in ["code_files", "code_symbols", "code_links", "code_imports"] {
        db.prepare_cached(&format!("DELETE FROM {table} WHERE file = ?1"))
            .and_then(|mut statement| statement.execute([file]))
            .map_err(error)?;
    }
    Ok(())
}

/// Keep what one file says. Anything it said before has been forgotten. `tests` is what the user
/// says of whether it holds tests.
pub fn store(
    db: &Connection,
    file: i64,
    path: &str,
    text: &str,
    tests: Option<bool>,
) -> Result<(), String> {
    if !code_parser::supports(path) {
        return Ok(());
    }
    let parsed = code_parser::parse_as(path, text, tests);
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(index, _)| index + 1))
        .collect();
    let line = |position: usize| starts.partition_point(|start| *start <= position);
    db.execute(
        "INSERT INTO code_files VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            file,
            text.lines().count(),
            parsed.module,
            parsed.doc,
            parsed.test
        ],
    )
    .map_err(error)?;
    let mut ids = Vec::with_capacity(parsed.definitions.len());
    let mut insert = db
        .prepare_cached(
            "INSERT INTO code_symbols(file, scope, name, kind, line, end_line, signature, doc,
             returns, test, body_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .map_err(error)?;
    for symbol in &parsed.definitions {
        let id = insert
            .insert(params![
                file,
                symbol.scope,
                symbol.name,
                symbol.kind,
                line(symbol.start),
                line(symbol.end.saturating_sub(1).max(symbol.start)),
                symbol.signature,
                symbol.doc,
                symbol.returns,
                symbol.test,
                symbol.body_hash.as_ref().map(|hash| hash.as_slice())
            ])
            .map_err(error)?;
        ids.push(id);
    }
    let mut insert = db
        .prepare_cached("INSERT INTO code_links VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
        .map_err(error)?;
    for link in &parsed.links {
        insert
            .execute(params![
                file,
                link.from.map(|from| ids[from]),
                link.kind,
                link.target,
                link.name,
                line(link.position)
            ])
            .map_err(error)?;
    }
    let mut insert = db
        .prepare_cached("INSERT INTO code_imports VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
        .map_err(error)?;
    for import in &parsed.imports {
        insert
            .execute(params![
                file,
                import.scope,
                import.alias,
                import.target,
                last(&import.target),
                import.private
            ])
            .map_err(error)?;
    }
    Ok(())
}

/// How an agent should use the map. Every agent that is offered the map gets this text.
pub const DESCRIPTION: &str = "Live project map for Rust, C#, JS/TS, Python and PHP including \
WordPress hooks. find WORDS searches definitions, files and text (--more for more). explain shows \
uses, callers and names in strings, data and docs. impact traces affected code, tests and those \
names. Both take up to 8 targets as [A, B]. \
Use names, file or file:line. Possible links are uncertain and missing links do not prove absence. \
path traces target → destination (to). overview summarizes a project or folder. duplicates finds similar \
functions by name, path or docs. history searches all agents' sessions including compacted turns \
(empty for recent, or words with agent=codex, session=PREFIX, since=YYYY-MM-DD, role=assistant). \
message NUMBER [OFFSET] reads one. notes takes keywords or #IDs. CHECK means cited lines changed. \
learn takes target=topic and to=claim with file:line and Measured:, Tested: or Inferred:. \
After correcting a claim, forget takes its number and reason. feedback only when instructions or \
the user ask for it. \
Use terminal for user commands, output and failures (optional terminal name).";

/// What explain, impact and path can read in this project, for the agents' instructions: how
/// many of its own text files are code the map understands, and the most common other kinds.
/// Empty when the map reads them all.
pub fn coverage(project: &Path) -> String {
    let mut mapped = 0;
    let mut other: BTreeMap<String, usize> = BTreeMap::new();
    let mut large = Vec::new();
    let _ = project_search::each(project, &mut |path, held| match held {
        Held::Outline | Held::Unread => large.push(path),
        Held::Name | Held::Scratch => {}
        Held::Whole if code_parser::supports(&path) => mapped += 1,
        Held::Whole => {
            let name = path.rsplit('/').next().unwrap_or(&path);
            let kind = name
                .rsplit_once('.')
                .map_or_else(|| name.to_owned(), |(_, end)| format!(".{end}"));
            *other.entry(kind.to_lowercase()).or_default() += 1;
        }
    });
    let large = match large.len() {
        0 => String::new(),
        _ => format!(
            " Of large files find holds only the name or an outline, so search inside these as \
             plain text: {}.",
            named(&large)
        ),
    };
    if other.is_empty() {
        return large.trim_start().to_owned();
    }
    let total = mapped + other.values().sum::<usize>();
    let mut common: Vec<_> = other.into_iter().collect();
    common.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let kinds = common
        .iter()
        .take(5)
        .map(|(extension, count)| format!("{extension} {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    if mapped == 0 {
        return format!(
            "None of this project's {total} text files are code the map understands ({kinds}), \
             so do not ask it explain, impact or path; find still searches their text.{large}"
        );
    }
    format!(
        "explain, impact and path understand {mapped} of this project's {total} text files. The \
         others ({kinds}) are reached only by find's text search or plain search, so read them \
         directly instead of asking the map about their structure.{large}"
    )
}

/// What the map says of a file it does not hold whole.
fn held_as(held: Held) -> &'static str {
    match held {
        Held::Whole => "",
        Held::Outline => " (large; find holds an outline)",
        Held::Name => " (not text)",
        Held::Unread => " (not read, for size)",
        Held::Scratch => " (temporary work, searched only as text)",
    }
}

/// The first few of these files, and how many more there are.
fn named(files: &[impl AsRef<str>]) -> String {
    const SHOWN: usize = 3;
    let first: Vec<&str> = files.iter().take(SHOWN).map(AsRef::as_ref).collect();
    match files.len().saturating_sub(SHOWN) {
        0 => first.join(", "),
        more => format!("{} and {more} more", first.join(", ")),
    }
}

/// What the fields of a question hold, as agents are told them.
pub const TARGET: &str = "What to ask about: a name, file, folder or words, a message's or fact's \
    number, or a terminal's name. For learn and feedback supply the topic here and the text in to.";

pub const TO: &str = "For learn, supply a claim with file:line. Label it Measured:, Tested: or Inferred:. Include the baseline and a Recheck: command when useful. Required for feedback: the \
    report. For path: the name to reach. For forget: why. Other operations leave it out.";

/// The questions the map answers, as agents are told them.
pub const OPERATIONS: &[&str] = &[
    "find",
    "explain",
    "impact",
    "path",
    "overview",
    "history",
    "message",
    "learn",
    "forget",
    "feedback",
    "terminal",
    "notes",
    "duplicates",
];

/// Targets that one explain or impact question takes at once.
const MAX_TARGETS: usize = 8;

/// What a list of targets such as `[A, B]` holds between its brackets.
fn listed(target: &str) -> Option<&str> {
    target.strip_prefix('[')?.strip_suffix(']')
}

/// The targets of an explain or impact question: one, or each name of a list once.
fn batch<'a>(operation: &str, target: &'a str) -> Result<Vec<&'a str>, String> {
    let Some(list) = listed(target) else {
        return Ok(vec![target]);
    };
    let mut targets = Vec::new();
    for name in list.split(',').map(str::trim) {
        if name.is_empty() {
            return Err(format!(
                "Use {operation} [Name, OtherName] with no empty names."
            ));
        }
        if !targets.contains(&name) {
            if targets.len() == MAX_TARGETS {
                return Err(format!(
                    "Ask about at most {MAX_TARGETS} {operation} targets at once."
                ));
            }
            targets.push(name);
        }
    }
    Ok(targets)
}

/// Answer one question about the project as it is on disk now. `source` names who asks, for
/// the facts it teaches.
pub fn query(
    project: &Path,
    operation: &str,
    target: &str,
    to: &str,
    source: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let target = target.trim();
    // What agents said and did is owned by the conversation history, and what they learned by
    // the knowledge, not the code index.
    match operation {
        "history" => return agent_history::search(project, target),
        "message" => return agent_history::message(project, target),
        "notes" => return knowledge::notes(project, target),
        "learn" => {
            let db = crate::memory::database(project)?;
            return knowledge::learn(&db, project, target, to, source);
        }
        "forget" => {
            let db = crate::memory::database(project)?;
            return knowledge::forget(&db, target, to);
        }
        "feedback" => return crate::memory::record_feedback(project, source, target, to),
        // What the user ran in SIECode's terminals, which no agent sees otherwise.
        #[cfg(windows)]
        "terminal" => return crate::terminal::read(project, target),
        _ => {}
    }
    let index = project_search::sync(project, cancel)?;
    let map = Map::new(&index, cancel)?;
    let mut answer = match operation {
        "path" | "overview" | "duplicates"
            if listed(target).is_some_and(|list| list.contains(',')) =>
        {
            return Err(format!(
                "{operation} takes one target; explain and impact take [A, B]."
            ));
        }
        "overview" => map.overview(target)?,
        "duplicates" => map.duplicates(target)?,
        "explain" | "impact" if target.is_empty() => {
            return Err(format!("{operation} needs a target"));
        }
        // What was learned about a target is shown first, since a change can make it stale.
        "explain" => map.explain_targets(project, target)?,
        "impact" => map.impact_targets(project, target)?,
        "path" => map.connection(target, to.trim())?,
        "find" => map.words(project, target)?,
        _ => {
            return Err(format!(
                "Unknown map operation: {operation}. Use {}.",
                OPERATIONS.join(", ")
            ));
        }
    };
    if let Some((end, _)) = answer.char_indices().nth(MAX_OUTPUT) {
        let end = answer[..end].rfind('\n').unwrap_or(end);
        answer.truncate(end);
        answer.push_str("\n[Shortened. Ask about a narrower target.]\n");
    }
    // Project code that the map has not read can hold what an answer misses, so every answer
    // says so. Unread scratch is named by `overview`.
    let unread = &index.usage.code.left_out;
    if !unread.is_empty() {
        let _ = write!(
            answer,
            "\n[The map has not read all code: {} left out for size. Search there as plain text.]",
            named(unread)
        );
    }
    if !index.whole {
        answer.push_str(
            "\n[The project has more files than the map looks through, so some are missing here.]",
        );
    }
    if operation != "find" && index.updated + index.removed > 0 {
        let _ = write!(
            answer,
            "\n[Checked {} files: {} read again, {} removed since the last question.]",
            index.files, index.updated, index.removed
        );
    }
    Ok(answer.trim_end().to_owned())
}

/// Who uses one definition directly, for a text search of its name. Most calls are written
/// without the module path, so the text alone misses them; the map follows imports. None when
/// the query is not a code name, or names nothing or several things.
pub fn direct_users(project: &Path, name: &str, cancel: &AtomicBool) -> Option<Value> {
    let code_like = name.len() <= 200
        && name.chars().any(char::is_alphabetic)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '.'));
    if !code_like {
        return None;
    }
    let index = project_search::sync(project, cancel).ok()?;
    let map = Map::new(&index, cancel).ok()?;
    let found = map.find(name).ok()?;
    if found.is_empty() || found.iter().any(|symbol| symbol.full() != found[0].full()) {
        return None;
    }
    let mut users = BTreeMap::new();
    let mut tests = 0;
    for part in &found {
        for user in map.users(part).ok()? {
            if map.is_test(&user) {
                tests += 1;
            } else {
                users.insert(user.label(), ());
            }
        }
    }
    let users: Vec<String> = users.into_keys().collect();
    let shown = &users[..users.len().min(40)];
    Some(json!({
        "definition": format!("{} {}  {}", found[0].kind, found[0].label(), found[0].place()),
        "used_directly_by": shown,
        "more": users.len() - shown.len(),
        "tests": tests,
        "note": "From the project map, which follows imports, so it includes calls that do not \
                 contain the searched text. Ask map impact for what these lead to and which \
                 tests cover them."
    }))
}

/// The functions of the project's own code. Those of tests and archives are left out.
pub fn functions(
    index: &project_search::Index,
    cancel: &AtomicBool,
) -> Result<Vec<Symbol>, String> {
    let map = Map::new(index, cancel)?;
    let mut found = map.symbols("s.kind IN ('fn', 'method') AND NOT s.test", [])?;
    found.retain(|symbol| {
        !map.test_files.contains(&symbol.file) && !map.labels.history(&symbol.path)
    });
    Ok(found)
}

/// The groups of functions whose bodies do the same, as `duplicates` finds them.
pub fn copies(
    index: &project_search::Index,
    cancel: &AtomicBool,
) -> Result<Vec<Vec<Symbol>>, String> {
    let (groups, _) = Map::new(index, cancel)?.copies()?;
    Ok(groups)
}

/// The most files the memory map shows; a larger project shows its largest files.
const MAX_GRAPH: usize = 400;

/// What the map and the project memory know, as a network for the user to look at: the files,
/// which files use which, and the facts agents learned with the files they cite.
pub struct Graph {
    pub files: Vec<GraphFile>,
    /// Pairs of indexes in `files`: the first uses a definition of the second.
    pub uses: Vec<(usize, usize)>,
    pub facts: Vec<GraphFact>,
    /// Files in the map that did not fit in `files`.
    pub left_out: usize,
}

pub struct GraphFile {
    pub path: String,
    pub lines: usize,
    pub doc: String,
    pub test: bool,
}

pub struct GraphFact {
    pub id: i64,
    pub subject: String,
    pub text: String,
    pub source: String,
    pub learned: String,
    /// Some of its evidence changed since it was learned.
    pub changed: bool,
    /// Indexes in `files` of the files it cites that are shown.
    pub files: Vec<usize>,
    /// The files it cites, shown or not.
    pub cited: Vec<String>,
}

/// The project's map and memory as they are on disk now.
pub fn graph(project: &Path, cancel: &AtomicBool) -> Result<Graph, String> {
    let index = project_search::sync(project, cancel)?;
    let map = Map::new(&index, cancel)?;
    let mut files = map.rows(
        "SELECT f.id, f.path, c.lines, c.doc, c.test FROM code_files c
         JOIN source_files f ON f.id = c.file ORDER BY c.lines DESC, f.path",
        [],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                GraphFile {
                    path: row.get(1)?,
                    lines: row.get(2)?,
                    doc: row.get(3)?,
                    test: row.get(4)?,
                },
            ))
        },
    )?;
    let left_out = files.len().saturating_sub(MAX_GRAPH);
    files.truncate(MAX_GRAPH);
    files.sort_by(|a, b| a.1.path.cmp(&b.1.path));
    let place: HashMap<String, usize> = files
        .iter()
        .enumerate()
        .map(|(index, (_, file))| (file.path.clone(), index))
        .collect();
    let mut uses = Vec::new();
    for (index, (id, _)) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        for used in map.file_uses(*id)? {
            if let Some(&other) = place.get(&used) {
                uses.push((index, other));
            }
        }
    }
    let db = crate::memory::database(project)?;
    let facts = knowledge::all(&db, project)?
        .into_iter()
        .map(|fact| GraphFact {
            changed: fact.changed(),
            files: fact
                .files
                .iter()
                .filter_map(|path| place.get(path).copied())
                .collect(),
            id: fact.id,
            subject: fact.subject,
            text: fact.text,
            source: fact.source,
            learned: fact.learned,
            cited: fact.files,
        })
        .collect();
    Ok(Graph {
        files: files.into_iter().map(|(_, file)| file).collect(),
        uses,
        facts,
        left_out,
    })
}

/// The command line's form: the operation followed by its targets.
pub fn command(project: &Path, text: &str) -> Result<String, String> {
    let mut words = text.split_whitespace();
    let operation = words.next().unwrap_or("overview");
    let cancel = AtomicBool::new(false);
    if operation == "path" {
        let target = words.next().unwrap_or_default();
        let to = words.next().unwrap_or_default();
        return query(project, operation, target, to, "command line", &cancel);
    }
    // Every other question has one target, which may be several words. A fact to learn
    // follows its subject after ` | `.
    let target = words.collect::<Vec<&str>>().join(" ");
    // Let developers inspect exactly what a new turn would receive.
    if operation == "reminder" {
        return Ok(knowledge::reminder(project, &target).unwrap_or_default());
    }
    let (target, to) = match operation {
        "learn" | "forget" | "feedback" => target.split_once(" | ").unwrap_or((&target, "")),
        _ => (target.as_str(), ""),
    };
    query(project, operation, target, to, "command line", &cancel)
}

/// A definition in the project.
#[derive(Clone, Debug)]
pub struct Symbol {
    id: i64,
    file: i64,
    pub path: String,
    scope: String,
    name: String,
    kind: String,
    pub line: usize,
    pub end_line: usize,
    signature: String,
    doc: String,
    returns: String,
    test: bool,
}

type Symbols = Rc<Vec<Symbol>>;

const SYMBOL_COLUMNS: &str = "s.id, s.file, f.path, s.scope, s.name, s.kind, s.line, s.end_line,
    s.signature, s.doc, s.returns, s.test";
const SYMBOL_FROM: &str = "FROM code_symbols s JOIN source_files f ON f.id = s.file";

impl Symbol {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            file: row.get(1)?,
            path: row.get(2)?,
            scope: row.get(3)?,
            name: row.get(4)?,
            kind: row.get(5)?,
            line: row.get(6)?,
            end_line: row.get(7)?,
            signature: row.get(8)?,
            doc: row.get(9)?,
            returns: row.get(10)?,
            test: row.get(11)?,
        })
    }

    fn full(&self) -> String {
        join(&self.scope, &self.name)
    }

    pub fn label(&self) -> String {
        shown(&self.full())
    }

    fn place(&self) -> String {
        if self.end_line > self.line {
            format!("{}:{}-{}", self.path, self.line, self.end_line)
        } else {
            format!("{}:{}", self.path, self.line)
        }
    }

    fn is_type(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "struct" | "enum" | "trait" | "class" | "interface"
        )
    }

    fn is_function(&self) -> bool {
        matches!(self.kind.as_str(), "fn" | "method" | "macro")
    }
}

/// A path without the part that every path of its language has.
fn shown(path: &str) -> String {
    ["crate::", "cs::", "js::", "py::", "php::"]
        .iter()
        .find_map(|root| path.strip_prefix(root))
        .unwrap_or(path)
        .to_owned()
}

struct Link {
    file: i64,
    path: String,
    symbol: Option<i64>,
    kind: String,
    target: String,
    name: String,
    line: usize,
}

const LINK: &str = "SELECT l.file, f.path, l.symbol, l.kind, l.target, l.name, l.line
    FROM code_links l JOIN source_files f ON f.id = l.file";

impl Link {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            file: row.get(0)?,
            path: row.get(1)?,
            symbol: row.get(2)?,
            kind: row.get(3)?,
            target: row.get(4)?,
            name: row.get(5)?,
            line: row.get(6)?,
        })
    }
}

/// The users of a symbol: where from, on which lines, and whether that is certain.
struct User {
    symbol: Option<Symbol>,
    path: String,
    lines: Vec<usize>,
    sure: bool,
}

impl User {
    fn label(&self) -> String {
        let lines = self
            .lines
            .iter()
            .take(6)
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let name = match &self.symbol {
            Some(symbol) => symbol.label(),
            None => "(file level)".into(),
        };
        format!("{name}  {}:{lines}", self.path)
    }

    /// The name and first line only, for a row that already names the file.
    fn brief(&self) -> String {
        let name = self.symbol.as_ref().map_or("line", |symbol| &symbol.name);
        format!("{name}:{}", self.lines.first().unwrap_or(&0))
    }
}

struct Map<'a> {
    db: &'a Connection,
    /// Files the index left out.
    skipped: &'a [String],
    usage: &'a project_search::Usage,
    labels: &'a Labels,
    cancel: &'a AtomicBool,
    /// Rust package names and the roots of their paths.
    packages: Vec<(String, String)>,
    test_files: HashSet<i64>,
    paths: RefCell<HashMap<String, Symbols>>,
    relative: RefCell<HashMap<(i64, String, String, bool), Symbols>>,
    /// C# extension methods, by name.
    extensions: RefCell<HashMap<String, Symbols>>,
    names: RefCell<HashMap<String, bool>>,
    by_id: RefCell<HashMap<i64, Option<Symbol>>>,
    /// The namespaces each C# file uses.
    usings: RefCell<HashMap<i64, Rc<Vec<String>>>>,
}

impl<'a> Map<'a> {
    fn new(index: &'a project_search::Index, cancel: &'a AtomicBool) -> Result<Self, String> {
        let mut map = Self {
            db: &index.db,
            skipped: &index.skipped,
            usage: &index.usage,
            labels: &index.scope.labels,
            cancel,
            packages: Vec::new(),
            test_files: HashSet::new(),
            paths: RefCell::default(),
            relative: RefCell::default(),
            extensions: RefCell::default(),
            names: RefCell::default(),
            by_id: RefCell::default(),
            usings: RefCell::default(),
        };
        map.test_files = map
            .rows("SELECT file FROM code_files WHERE test", [], |row| {
                row.get(0)
            })?
            .into_iter()
            .collect();
        let manifests = map.rows(
            "SELECT f.path, t.body FROM source_files f JOIN source_text t ON t.rowid = f.id
             WHERE f.path = 'Cargo.toml' OR f.path LIKE '%/Cargo.toml'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        for (path, body) in manifests {
            let root = match path.strip_suffix("/Cargo.toml") {
                Some(folder) => folder.to_owned(),
                None => "crate".to_owned(),
            };
            let name = body.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == "name").then(|| value.trim().trim_matches('"').replace('-', "_"))
            });
            if let Some(name) = name {
                map.packages.push((name, root));
            }
        }
        Ok(map)
    }

    fn rows<T, P: rusqlite::Params>(
        &self,
        sql: &str,
        params: P,
        read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("The question was cancelled".into());
        }
        self.db
            .prepare_cached(sql)
            .map_err(error)?
            .query_map(params, read)
            .map_err(error)?
            .collect::<Result<_, _>>()
            .map_err(error)
    }

    fn symbols<P: rusqlite::Params>(
        &self,
        condition: &str,
        params: P,
    ) -> Result<Vec<Symbol>, String> {
        let sql = format!(
            "SELECT {SYMBOL_COLUMNS} {SYMBOL_FROM} WHERE {condition} ORDER BY f.path, s.line"
        );
        self.rows(&sql, params, Symbol::read)
    }

    fn links<P: rusqlite::Params>(&self, condition: &str, params: P) -> Result<Vec<Link>, String> {
        let sql = format!("{LINK} WHERE {condition} ORDER BY f.path, l.line");
        self.rows(&sql, params, Link::read)
    }

    fn symbol(&self, id: i64) -> Result<Option<Symbol>, String> {
        if let Some(known) = self.by_id.borrow().get(&id) {
            return Ok(known.clone());
        }
        let found = self.symbols("s.id = ?1", [id])?.pop();
        self.by_id.borrow_mut().insert(id, found.clone());
        Ok(found)
    }

    /// Everything that a definition uses: what, on which line, and whether that is certain.
    fn uses(&self, symbol: &Symbol) -> Result<Vec<(Symbol, usize, bool)>, String> {
        let mut uses = Vec::new();
        for link in self.links("l.symbol = ?1", [symbol.id])? {
            let (found, sure) = self.follow(&link, Some(symbol))?;
            for used in found {
                if used.id != symbol.id {
                    uses.push((used, link.line, sure));
                }
            }
        }
        Ok(uses)
    }

    /// Everything that uses a definition.
    fn users(&self, symbol: &Symbol) -> Result<Vec<User>, String> {
        let wanted = symbol.full();
        // A call through a base type may reach this implementation.
        let mut above = HashSet::new();
        if symbol.kind == "method" {
            // bases() already reads every partial declaration of a type in
            // one query. Repeating it for each part makes this quadratic.
            let holders = self.lookup(&symbol.scope, 0)?;
            let mut checked = HashSet::new();
            for holder in holders.iter() {
                if holders.len() > 1 && !checked.insert((&holder.scope, &holder.name)) {
                    continue;
                }
                for base in self.bases(holder, 0)? {
                    for member in self.member(&base, &symbol.name, 0)? {
                        above.insert(member.full());
                    }
                }
            }
        }
        let mut names: Vec<String> = self.rows(
            "SELECT DISTINCT alias FROM code_imports WHERE name = ?1 AND alias <> '*' AND NOT private",
            [&symbol.name],
            |row| row.get(0),
        )?;
        names.push(symbol.name.clone());
        names.sort();
        names.dedup();
        let family = code_parser::family(&symbol.path);
        let mut users: BTreeMap<(String, i64), User> = BTreeMap::new();
        for name in names {
            let mut links = self.links("l.name = ?1", [&name])?;
            if symbol.is_type() {
                // `Type::function()` names the type on the way.
                links.extend(self.links(
                    "l.name <> ?1 AND l.kind IN ('call', 'use') AND instr(l.target, ?1 || '::') > 0",
                    [&name],
                )?);
            }
            for link in links {
                if code_parser::family(&link.path) != family {
                    continue;
                }
                let from = match link.symbol {
                    Some(id) => self.symbol(id)?,
                    None => None,
                };
                if from.as_ref().is_some_and(|from| from.id == symbol.id) {
                    continue;
                }
                let (found, sure) = self.follow(&link, from.as_ref())?;
                let direct = found.iter().any(|found| {
                    found.full() == wanted || (symbol.is_type() && found.scope == wanted)
                });
                if !direct && !found.iter().any(|found| above.contains(&found.full())) {
                    continue;
                }
                let key = (link.path.clone(), from.as_ref().map_or(0, |from| from.id));
                let user = users.entry(key).or_insert_with(|| User {
                    symbol: from,
                    path: link.path.clone(),
                    lines: Vec::new(),
                    sure: false,
                });
                user.sure |= sure && direct;
                user.lines.push(link.line);
            }
        }
        for user in users.values_mut() {
            user.lines.sort_unstable();
            user.lines.dedup();
        }
        Ok(users.into_values().collect())
    }

    fn members(&self, symbol: &Symbol) -> Result<Vec<Symbol>, String> {
        self.symbols("s.scope = ?1 AND s.kind <> 'impl'", [symbol.full()])
    }

    /// Definitions that a question's target names.
    fn find(&self, target: &str) -> Result<Vec<Symbol>, String> {
        // Agents copy names from answers, kind and all: "method a::B::c".
        let target = match target.split_once(' ') {
            Some((kind, rest)) if KINDS.contains(&kind) => rest.trim(),
            _ => target,
        };
        if let Some((path, line)) = target.rsplit_once(':')
            && let Ok(line) = line.parse::<usize>()
        {
            // The innermost definition around a line.
            let around = self.symbols(
                "f.path = ?1 AND s.line <= ?2 AND s.end_line >= ?2",
                params![path, line],
            )?;
            return Ok(around
                .into_iter()
                .min_by_key(|symbol| symbol.end_line - symbol.line)
                .into_iter()
                .collect());
        }
        let path = target.trim_end_matches("()").replace('.', "::");
        let (scope, name) = path.rsplit_once("::").unwrap_or(("", &path));
        for condition in ["s.name = ?1", "s.name = ?1 COLLATE NOCASE"] {
            let mut found = self.symbols(&format!("{condition} AND s.kind <> 'impl'"), [name])?;
            found.retain(|symbol| {
                let within = format!("::{}", symbol.scope.to_lowercase());
                scope.is_empty() || within.ends_with(&format!("::{}", scope.to_lowercase()))
            });
            // A test or a module of the same name is rarely what was meant, and a constructor is
            // part of its type.
            for unlikely in [
                |symbol: &Symbol| symbol.test,
                |symbol: &Symbol| matches!(symbol.kind.as_str(), "mod" | "field"),
                |symbol: &Symbol| symbol.kind == "method" && last(&symbol.scope) == symbol.name,
            ] {
                if found.iter().any(|symbol| !unlikely(symbol)) {
                    found.retain(|symbol| !unlikely(symbol));
                }
            }
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    fn about(
        &self,
        target: &str,
        answer: impl FnOnce(&Self, &[Symbol]) -> Result<String, String>,
    ) -> Result<String, String> {
        if self.file(target)?.is_some() {
            return self.overview(target);
        }
        let mut found = self.find(target)?;
        let mut missing = String::new();
        if found.is_empty() {
            // The right name under a wrong type or module is a common slip.
            let name = target.trim_end_matches("()").rsplit(['.', ':']).next();
            let name = name.unwrap_or_default();
            if !name.is_empty() && name != target {
                found = self.find(name)?;
            }
            if found.is_empty() {
                return self.suggest(target);
            }
            missing = format!("Nothing is called {target}. ");
        }
        // Overloads, and parts of one type in several files, are one answer.
        if found.iter().all(|symbol| symbol.full() == found[0].full()) {
            let answer = answer(self, &found)?;
            if missing.is_empty() {
                return Ok(answer);
            }
            let name = &found[0].name;
            return Ok(format!(
                "{missing}This is the only definition named {name}:\n\n{answer}"
            ));
        }
        let mut text = format!(
            "{missing}{} definitions match {}. Ask again with a longer name or file:line.\n",
            found.len(),
            if missing.is_empty() {
                target
            } else {
                &found[0].name
            },
        );
        for symbol in found.iter().take(40) {
            let _ = writeln!(
                text,
                "  {} {}  {}",
                symbol.kind,
                symbol.label(),
                symbol.place()
            );
        }
        Ok(text)
    }

    /// `parts` are the declarations of one name.
    fn explain(&self, parts: &[Symbol]) -> Result<String, String> {
        let symbol = &parts[0];
        let mut text = heading(parts);
        if symbol.is_type() || symbol.kind == "mod" {
            for base in self.bases(symbol, 0)? {
                let _ = writeln!(text, "Based on {}  {}", base.label(), base.place());
            }
            let members = self.members(symbol)?;
            let (functions, values): (Vec<_>, Vec<_>) =
                members.iter().partition(|member| member.is_function());
            if !values.is_empty() {
                let _ = writeln!(text, "\nContains:");
                for member in values.iter().take(50) {
                    let _ = writeln!(
                        text,
                        "  {}:{} {}",
                        member.kind, member.line, member.signature
                    );
                }
            }
            if !functions.is_empty() {
                let _ = writeln!(text, "\nFunctions:");
                for member in functions.iter().take(60) {
                    let _ = writeln!(text, "  {}  {}", member.signature, member.place());
                }
            }
        }
        let mut uses = Vec::new();
        for part in parts {
            uses.extend(self.uses(part)?);
        }
        for sure in [true, false] {
            let mut seen = HashSet::new();
            let used: Vec<_> = uses
                .iter()
                .filter(|(used, _, certain)| {
                    // Its own parts and parameters are already in sight.
                    *certain == sure
                        && used.scope != symbol.full()
                        && used.full() != symbol.full()
                        && seen.insert(used.full())
                })
                .collect();
            if !used.is_empty() {
                let title = if sure { "Uses" } else { "Possibly uses" };
                let _ = writeln!(text, "\n{title}:");
                for (used, line, _) in used.iter().take(40) {
                    let _ = writeln!(text, "  {}  {}  (line {line})", used.label(), used.place());
                }
                more(&mut text, used.len(), 40);
            }
        }
        let users = self.users(symbol)?;
        let (tests, users): (Vec<_>, Vec<_>) =
            users.into_iter().partition(|user| self.is_test(user));
        list(
            &mut text,
            "Used by",
            users.iter().filter(|user| user.sure),
            40,
        );
        list(
            &mut text,
            "Possibly used by",
            users.iter().filter(|user| !user.sure),
            12,
        );
        list(&mut text, "Tested by", tests.iter(), 12);
        if users.is_empty() && tests.is_empty() {
            let _ = writeln!(
                text,
                "\nNo users found in the mapped source. It may still be used from outside, by \
                 name, or in ways that only a compiler sees."
            );
        }
        let (outside, ambiguous) = self.outside_code(parts);
        if !outside.is_empty() {
            let _ = writeln!(text, "\n{OUTSIDE} ({}):", outside.len());
            let (shown, hidden) = outside_rows(&outside);
            for (_, row) in shown {
                let _ = writeln!(text, "  {row}");
            }
            if !hidden.is_empty() {
                let _ = writeln!(text, "  … and {}", hidden_places(&hidden));
            }
            if ambiguous {
                let _ = writeln!(text, "  {}", shared_note(&parts[0].name));
            }
        }
        Ok(text)
    }

    /// What names a definition where no compiler checks, as the edit check reports it after
    /// an edit that removes the definition. Each place is its `path:line` and its row, and
    /// the flag says that a string among them may mean another definition of the name. A
    /// hook is named by its strings, which the map already follows.
    fn outside_code(&self, parts: &[Symbol]) -> (Vec<(String, String)>, bool) {
        if parts[0].kind == "hook" {
            return (Vec::new(), false);
        }
        let definitions: Vec<(&str, &str)> = parts
            .iter()
            .map(|part| (part.path.as_str(), part.scope.as_str()))
            .collect();
        crate::edit_check::named_outside_code(
            self.db,
            self.labels,
            &parts[0].name,
            &parts[0].kind,
            &definitions,
        )
    }

    fn is_test(&self, user: &User) -> bool {
        match &user.symbol {
            Some(symbol) => symbol.test,
            None => self
                .labels
                .tests(&user.path)
                .unwrap_or_else(|| code_parser::test_pattern(&user.path).is_some()),
        }
    }

    /// Explain each target on its own, numbered in a batch. A note about several of them is
    /// shown once.
    fn explain_targets(&self, project: &Path, target: &str) -> Result<String, String> {
        let targets = batch("explain", target)?;
        let batch = targets.len() > 1;
        let mut shown = HashSet::new();
        let mut answers = Vec::new();
        for (index, name) in targets.into_iter().enumerate() {
            let notes: Vec<_> = self
                .learned(project, name)?
                .into_iter()
                .filter(|fact| shown.insert(fact.id))
                .collect();
            let mut text = if batch {
                format!("[{}] {name}\n", index + 1)
            } else {
                String::new()
            };
            let learned = knowledge::describe(&notes);
            if !learned.is_empty() {
                text.push_str(&learned);
                text.push('\n');
            }
            text.push_str(&self.about(name, Map::explain)?);
            answers.push(text);
        }
        let mut text = answers.join("\n");
        if batch && text.chars().nth(MAX_OUTPUT).is_some() {
            text.insert_str(
                0,
                "[Incomplete batch. Split the target list to see omitted evidence.]\n",
            );
        }
        Ok(text)
    }

    /// The definitions that stand for one end of a connection.
    fn end(&self, target: &str) -> Result<Vec<Symbol>, String> {
        if let Some((id, ..)) = self.file(target)? {
            return self.symbols("s.file = ?1 AND s.kind <> 'impl'", [id]);
        }
        let mut found = self.find(target)?;
        for symbol in found.clone() {
            if symbol.is_type() || symbol.kind == "mod" {
                found.extend(self.members(&symbol)?);
            }
        }
        Ok(found)
    }

    fn connection(&self, from: &str, to: &str) -> Result<String, String> {
        if from.is_empty() || to.is_empty() {
            return Err("path needs a target and a to".into());
        }
        let (start, goal) = (self.end(from)?, self.end(to)?);
        if start.is_empty() {
            return self.suggest(from);
        }
        if goal.is_empty() {
            return self.suggest(to);
        }
        // A longer certain route says more than a short possible one.
        for certain in [true, false] {
            if let Some(text) = self.route(&start, &goal, certain)? {
                return Ok(format!("{from} reaches {to}:\n{text}"));
            }
            if let Some(text) = self.route(&goal, &start, certain)? {
                return Ok(format!(
                    "{from} does not reach {to} in the map, but {to} reaches {from}:\n{text}"
                ));
            }
        }
        Ok(format!(
            "No connection between {from} and {to} was found in either direction. Calls through \
             values of unknown type, and other languages, are not followed."
        ))
    }

    fn route(
        &self,
        start: &[Symbol],
        goal: &[Symbol],
        certain: bool,
    ) -> Result<Option<String>, String> {
        /// Who led to a definition, on which line, and whether that is certain.
        type Step = Option<(i64, usize, bool)>;
        let goals: HashSet<i64> = goal.iter().map(|symbol| symbol.id).collect();
        let mut before: HashMap<i64, (Symbol, Step)> = HashMap::new();
        let mut queue = VecDeque::new();
        for symbol in start {
            before.insert(symbol.id, (symbol.clone(), None));
            queue.push_back(symbol.clone());
        }
        while let Some(symbol) = queue.pop_front() {
            if goals.contains(&symbol.id) {
                let mut steps = Vec::new();
                let mut at = symbol.id;
                loop {
                    let (symbol, from) = &before[&at];
                    let Some((previous, line, sure)) = from else {
                        steps.push(format!("  {}  {}\n", symbol.label(), symbol.place()));
                        break;
                    };
                    let path = &before[previous].0.path;
                    let note = if *sure { "" } else { ", possibly" };
                    steps.push(format!(
                        "  → {}  {}  (from {path}:{line}{note})\n",
                        symbol.label(),
                        symbol.place()
                    ));
                    at = *previous;
                }
                steps.reverse();
                return Ok(Some(steps.concat()));
            }
            if before.len() > MAX_VISITED {
                break;
            }
            for (used, line, sure) in self.uses(&symbol)? {
                // A type leads nowhere by itself; what is called on it has its own link.
                let stop = !used.is_function() && !goals.contains(&used.id);
                if !stop && (sure || !certain) && !before.contains_key(&used.id) {
                    before.insert(used.id, (used.clone(), Some((symbol.id, line, sure))));
                    queue.push_back(used);
                }
            }
        }
        Ok(None)
    }

    /// What agents learned about a target: a file, or a definition by its name and lines.
    fn learned(&self, project: &Path, target: &str) -> Result<Vec<knowledge::Fact>, String> {
        let facts = if let Some((_, path, _)) = self.file(target)? {
            knowledge::about(self.db, project, &[], &[(&path, 0, 0)])?
        } else {
            let found = self.find(target)?;
            let names: Vec<&str> = std::iter::once(target)
                .chain(found.iter().map(|symbol| symbol.name.as_str()))
                .collect();
            let places: Vec<(&str, usize, usize)> = found
                .iter()
                .map(|symbol| (symbol.path.as_str(), symbol.line, symbol.end_line))
                .collect();
            knowledge::about(self.db, project, &names, &places)?
        };
        Ok(facts)
    }

    fn file(&self, path: &str) -> Result<Option<(i64, String, Held)>, String> {
        Ok(self
            .rows(
                "SELECT id, path, held FROM source_files WHERE path = ?1",
                [path.replace('\\', "/")],
                |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)?.into())),
            )?
            .pop())
    }

    /// The groups of functions with the same normalized body, and how many more groups are left
    /// out because all but one of their functions are in archives.
    fn copies(&self) -> Result<(Vec<Vec<Symbol>>, usize), String> {
        let sql = format!(
            "SELECT {SYMBOL_COLUMNS}, s.body_hash {SYMBOL_FROM} WHERE s.body_hash IN
            (SELECT body_hash FROM code_symbols WHERE body_hash IS NOT NULL
             GROUP BY body_hash HAVING count(*)>1) ORDER BY f.path,s.line,s.id"
        );
        let mut groups = BTreeMap::<Vec<u8>, Vec<Symbol>>::new();
        for (hash, symbol) in self.rows(&sql, [], |row| Ok((row.get(12)?, Symbol::read(row)?)))? {
            groups.entry(hash).or_default().push(symbol);
        }
        // A copy in an archive is history, not a second implementation to merge.
        let all = groups.len();
        for group in groups.values_mut() {
            group.retain(|symbol| !self.labels.history(&symbol.path));
        }
        groups.retain(|_, group| group.len() > 1);
        let archived = all - groups.len();
        Ok((groups.into_values().collect(), archived))
    }

    fn duplicates(&self, target: &str) -> Result<String, String> {
        let terms: Vec<_> = target
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect();
        let (groups, archived) = self.copies()?;
        let archived = match archived {
            0 => String::new(),
            1 => "1 group in archives left out.\n".into(),
            more => format!("{more} groups in archives left out.\n"),
        };
        let mut matches: Vec<_> = groups
            .into_iter()
            .filter(|group| {
                group.iter().any(|s| {
                    let text = format!("{} {} {}", s.label(), s.path, s.doc).to_lowercase();
                    terms.iter().all(|term| text.contains(term))
                })
            })
            .collect();
        matches.sort_by_key(|group| (std::cmp::Reverse(group.len()), group[0].place()));
        if matches.is_empty() {
            return Ok(format!(
                "No matching normalized function bodies found. Short bodies and tests are \
                 excluded. Different algorithms may still do the same work.\n{archived}"
            ));
        }
        let mut text = format!(
            "Possible duplicate implementations ({} groups). Names may differ. Verify types and purpose before merging.\n",
            matches.len()
        );
        for (i, group) in matches.iter().take(20).enumerate() {
            let _ = writeln!(text, "\nGroup {} ({} definitions):", i + 1, group.len());
            for s in group.iter().take(10) {
                let _ = writeln!(text, "  {}  {}", s.label(), s.place());
            }
            more(&mut text, group.len(), 10);
        }
        more(&mut text, matches.len(), 20);
        text.push_str(&archived);
        Ok(text)
    }
}

fn heading(parts: &[Symbol]) -> String {
    let symbol = &parts[0];
    let mut text = format!(
        "{} {}  {}\n{}\n",
        symbol.kind,
        symbol.label(),
        symbol.place(),
        symbol.signature
    );
    if let Some(part) = parts.iter().find(|part| !part.doc.is_empty()) {
        let _ = writeln!(text, "{}", part.doc);
    }
    if parts.len() > 1 {
        let _ = writeln!(text, "\nAlso declared, and answered for together:");
        for part in parts[1..].iter().take(12) {
            let _ = writeln!(text, "  {}  {}", part.signature, part.place());
        }
        more(&mut text, parts.len() - 1, 12);
    }
    text
}

fn list<'u>(text: &mut String, title: &str, users: impl Iterator<Item = &'u User>, max: usize) {
    let users: Vec<_> = users.collect();
    if users.is_empty() {
        return;
    }
    let _ = writeln!(text, "\n{title} ({}):", users.len());
    for user in users.iter().take(max) {
        let _ = writeln!(text, "  {}", user.label());
    }
    more(text, users.len(), max);
}

/// Places shown for one definition that name it where no compiler checks.
const MAX_OUTSIDE: usize = 8;

/// Of those, the places shown from one file.
const MAX_OUTSIDE_IN_FILE: usize = 3;

/// The places to show, in their order: at most three from one file, so that a key repeated
/// through a data file leaves room for other files. Then the places left out.
fn outside_rows(outside: &[(String, String)]) -> (Vec<&(String, String)>, Vec<&str>) {
    let mut from_file: HashMap<&str, usize> = HashMap::new();
    let (mut shown, mut hidden) = (Vec::new(), Vec::new());
    for entry in outside {
        // Each place is `path:line`.
        let place = entry.0.as_str();
        let file = place.rsplit_once(':').map_or(place, |(file, _)| file);
        let count = from_file.entry(file).or_default();
        if shown.len() < MAX_OUTSIDE && *count < MAX_OUTSIDE_IN_FILE {
            *count += 1;
            shown.push(entry);
        } else {
            hidden.push(file);
        }
    }
    (shown, hidden)
}

/// How many places were left out and the files they are in, such as `2 more, in 1 file`.
fn hidden_places(files: &[&str]) -> String {
    let distinct: HashSet<&&str> = files.iter().collect();
    let within = if distinct.len() == 1 { "file" } else { "files" };
    format!("{} more, in {} {within}", files.len(), distinct.len())
}

fn more_files(count: usize) -> String {
    format!("{count} more {}", if count == 1 { "file" } else { "files" })
}

/// The title of the places that name a definition where no compiler checks.
const OUTSIDE: &str = "Named where no compiler checks";

/// Where other files define the name too, a string among those places may mean theirs.
fn shared_note(name: &str) -> String {
    format!("Other files define {name} too, so a string may mean theirs.")
}

fn more(text: &mut String, total: usize, shown: usize) {
    if total > shown {
        let _ = writeln!(text, "  … and {} more", total - shown);
    }
}

/// The kinds of definition that answers name before a definition.
const KINDS: &[&str] = &[
    "class",
    "const",
    "enum",
    "field",
    "fn",
    "hook",
    "impl",
    "interface",
    "macro",
    "method",
    "mod",
    "record",
    "struct",
    "trait",
    "type",
    "union",
    "variant",
];

fn error(message: impl std::fmt::Display) -> String {
    format!("Code map: {message}")
}

#[cfg(test)]
mod tests;
