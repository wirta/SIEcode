// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What the project consists of and what is connected to what, with the place in the source
//! that shows each connection.
//!
//! The index stores what each file says on its own. Connections between files are followed when
//! asked, so a changed file never leaves stale ones behind. As in SIE, a connection that cannot
//! be shown is unknown, not absent: what may be one is reported as possible.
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
/// A list of files is useful up to here; folders are shown beyond it.
const MAX_FILES: usize = 60;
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

#[derive(Clone, Debug)]
struct Symbol {
    id: i64,
    file: i64,
    path: String,
    scope: String,
    name: String,
    kind: String,
    line: usize,
    end_line: usize,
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

    fn label(&self) -> String {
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

/// A file as a folder's overview lists it.
struct Listed {
    id: i64,
    path: String,
    /// None when its language is not in the map.
    lines: Option<usize>,
    doc: String,
    held: Held,
    test: bool,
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

/// What a value is, as far as the source says.
#[derive(Clone, Debug)]
enum Type {
    Unknown,
    /// Something that this project does not define.
    External,
    /// A written type, and where it was written.
    Written {
        text: String,
        file: i64,
        scope: String,
    },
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

/// Rows in one evidence category, in the order they were found. Identical locations at
/// different distances or certainty levels must stay separate. Numbers refer to the input order.
#[derive(Default)]
struct ImpactRows {
    rows: Vec<(String, Vec<usize>)>,
    places: HashMap<String, usize>,
    /// Who uses the targets, since a row may stand for a whole file of them.
    users: HashSet<String>,
    by_file: bool,
}

impl ImpactRows {
    fn add(&mut self, number: usize, row: String) {
        let next = self.rows.len();
        let at = *self.places.entry(row.clone()).or_insert(next);
        if at == next {
            self.rows.push((row, Vec::new()));
        }
        let targets = &mut self.rows[at].1;
        if targets.last() != Some(&number) {
            targets.push(number);
        }
    }

    /// One row for each user, or for each file when there are more than `limit`, at most
    /// `most` files. The limits are for one target, so that each of several is told as much as
    /// when it is asked alone.
    fn add_users(&mut self, number: usize, users: &[User], limit: usize, most: usize) {
        self.users.extend(users.iter().map(User::label));
        if users.len() <= limit {
            for user in users {
                self.add(number, user.label());
            }
            return;
        }
        let mut files: Vec<(&str, Vec<&User>)> = Vec::new();
        for user in users {
            match files.iter_mut().find(|(path, _)| *path == user.path) {
                Some((_, users)) => users.push(user),
                None => files.push((&user.path, vec![user])),
            }
        }
        self.by_file = true;
        // The files with most of it first, and otherwise the nearest.
        files.sort_by_key(|(_, users)| std::cmp::Reverse(users.len()));
        for (path, users) in files.iter().take(most) {
            let names: Vec<_> = users.iter().take(5).map(|user| user.brief()).collect();
            let rest = match users.len().saturating_sub(5) {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            self.add(number, format!("{path}  {}{rest}", names.join(", ")));
        }
        if files.len() > most {
            self.add(number, format!("… and {}", more_files(files.len() - most)));
        }
    }

    fn write(mut self, text: &mut String, title: &str, batch: bool) {
        // What is left out comes after the rows of every target.
        self.rows.sort_by_key(|(row, _)| row.starts_with('…'));
        if !self.rows.is_empty() {
            let count = match self.by_file {
                true => format!("{}, by file", self.users.len()),
                false => self.rows.len().to_string(),
            };
            let _ = writeln!(text, "\n{title} ({count}):");
        }
        for (row, numbers) in self.rows {
            if batch {
                let _ = writeln!(text, "  {numbers:?} {row}");
            } else {
                let _ = writeln!(text, "  {row}");
            }
        }
    }
}

#[derive(Default)]
struct ImpactReport {
    callers: [ImpactRows; 4],
    possible: ImpactRows,
    tests: ImpactRows,
    outside: ImpactRows,
    mentions: ImpactRows,
    summary: ImpactRows,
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

    // Following names.

    fn defined(&self, scope: &str, name: &str) -> Result<Vec<Symbol>, String> {
        self.symbols(
            "s.name = ?1 AND s.scope = ?2 AND s.kind <> 'impl'",
            params![name, scope],
        )
    }

    /// The definitions that an absolute path means, through re-exports, base types and values.
    fn lookup(&self, path: &str, level: usize) -> Result<Symbols, String> {
        if let Some(known) = self.paths.borrow().get(path) {
            return Ok(known.clone());
        }
        let Some((scope, name)) = path.rsplit_once("::").filter(|_| level < MAX_LEVEL) else {
            return Ok(Rc::default());
        };
        // Imports may go in circles.
        self.paths
            .borrow_mut()
            .insert(path.to_owned(), Rc::default());
        let found = Rc::new(self.search(scope, name, level)?);
        self.paths
            .borrow_mut()
            .insert(path.to_owned(), found.clone());
        Ok(found)
    }

    fn search(&self, scope: &str, name: &str, level: usize) -> Result<Vec<Symbol>, String> {
        let direct = self.defined(scope, name)?;
        if !direct.is_empty() {
            if overrides(&direct) {
                let holders = self.lookup(scope, level + 1)?;
                if let Some(holder) = holders.iter().find(|holder| holder.is_type()) {
                    return self.member(holder, name, level + 1);
                }
            }
            return Ok(direct);
        }
        // Nothing has this name, also under an alias: no need to look further.
        if !self.exists(name)? {
            return Ok(direct);
        }
        for alias in [name, "*"] {
            let targets: Vec<String> = self.rows(
                "SELECT target FROM code_imports WHERE scope = ?1 AND alias = ?2 AND NOT private",
                params![scope, alias],
                |row| row.get(0),
            )?;
            for target in targets.iter().flat_map(|target| target.split('|')) {
                let path = if alias == "*" {
                    if target == scope {
                        continue;
                    }
                    join(target, name)
                } else {
                    target.to_owned()
                };
                let found = self.lookup(&path, level + 1)?;
                if !found.is_empty() {
                    return Ok(found.to_vec());
                }
            }
        }
        for holder in self.lookup(scope, level + 1)?.iter() {
            let full = holder.full();
            let found = if holder.is_type() {
                self.member(holder, name, level + 1)?
            } else if full != scope {
                self.lookup(&join(&full, name), level + 1)?.to_vec()
            } else if holder.kind != "mod" {
                let value = self.value(holder, level + 1)?;
                self.member_of(&value, name, level + 1)?.unwrap_or_default()
            } else {
                Vec::new()
            };
            if !found.is_empty() {
                return Ok(found);
            }
        }
        // Another package of the same project, by the name in its manifest.
        let path = join(scope, name);
        if let Some((first, rest)) = path.split_once("::") {
            for (package, root) in &self.packages {
                if package == first && root != first {
                    let found = self.lookup(&join(root, rest), level + 1)?;
                    if !found.is_empty() {
                        return Ok(found.to_vec());
                    }
                }
            }
        }
        Ok(Vec::new())
    }

    fn exists(&self, name: &str) -> Result<bool, String> {
        if let Some(known) = self.names.borrow().get(name) {
            return Ok(*known);
        }
        let found = !self
            .rows(
                "SELECT 1 FROM code_symbols WHERE name = ?1 UNION ALL
                 SELECT 1 FROM code_imports WHERE alias = ?1 LIMIT 1",
                [name],
                |_| Ok(()),
            )?
            .is_empty();
        self.names.borrow_mut().insert(name.to_owned(), found);
        Ok(found)
    }

    /// The definitions that a written path means: the first alternative that exists.
    fn resolve(
        &self,
        target: &str,
        file: i64,
        scope: &str,
        level: usize,
    ) -> Result<Symbols, String> {
        for path in target.split('|') {
            let found = match path.strip_prefix(RELATIVE) {
                Some(path) => self.relative(path, file, scope, level, false)?,
                None => self.lookup(path, level)?,
            };
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Rc::default())
    }

    /// The definitions of a name that stands where only a type can. A C# property is often
    /// named like its type, and does not hide it there.
    fn resolve_type(
        &self,
        target: &str,
        file: i64,
        scope: &str,
        level: usize,
    ) -> Result<Symbols, String> {
        if let Some(path) = target.strip_prefix(RELATIVE) {
            let found = self.relative(path, file, scope, level, true)?;
            if !found.is_empty() {
                return Ok(found);
            }
        }
        self.resolve(target, file, scope, level)
    }

    /// A C# name: in the types and namespaces around it, then in what the file uses.
    fn relative(
        &self,
        path: &str,
        file: i64,
        scope: &str,
        level: usize,
        types: bool,
    ) -> Result<Symbols, String> {
        let first = path.split("::").next().unwrap_or(path);
        if level >= MAX_LEVEL || !(self.exists(first)? || self.exists(last(path))?) {
            return Ok(Rc::default());
        }
        let key = (file, scope.to_owned(), path.to_owned(), types);
        if let Some(known) = self.relative.borrow().get(&key) {
            return Ok(known.clone());
        }
        self.relative
            .borrow_mut()
            .insert(key.clone(), Rc::default());
        let mut scopes = vec![scope.to_owned()];
        while let Some((above, _)) = scopes[scopes.len() - 1].rsplit_once("::") {
            let above = above.to_owned();
            scopes.push(above);
        }
        // What the file itself names comes before the usings of all the files of a program.
        let root = scopes.pop().unwrap_or_default();
        let known = self.usings.borrow().get(&file).cloned();
        let usings = match known {
            Some(known) => known,
            None => {
                let mut read = self.rows(
                    "SELECT DISTINCT i.target, i.file <> ?1, f.path,
                        (SELECT path FROM source_files WHERE id = ?1)
                     FROM code_imports i JOIN source_files f ON f.id = i.file
                     WHERE i.alias = '*' AND (i.file = ?1 OR (i.scope = 'cs' AND NOT i.private))",
                    [file],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, bool>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    },
                )?;
                // A repository can hold several programs. The nearest one's usings are meant.
                read.sort_by_key(|(_, elsewhere, path, own)| {
                    let shared = path.split('/').zip(own.split('/'));
                    let shared = shared.take_while(|(a, b)| a == b).count();
                    (*elsewhere, std::cmp::Reverse(shared))
                });
                let read = Rc::new(read.into_iter().map(|(target, ..)| target).collect());
                self.usings.borrow_mut().insert(file, Rc::clone(&read));
                read
            }
        };
        let first = scopes.len();
        scopes.push(root.clone());
        scopes.extend(usings.iter().cloned());
        scopes.push(root);
        let mut found = Symbols::default();
        for (index, scope) in scopes.iter().enumerate() {
            found = if index != first {
                self.lookup(&join(scope, path), level + 1)?
            } else if path.contains("::") {
                continue;
            } else {
                // Without the usings of other files, which a lookup here goes through.
                Rc::new(self.defined(scope, path)?)
            };
            if types && !found.is_empty() {
                let named = found.iter().filter(|s| s.is_type() || s.kind == "type");
                found = Rc::new(named.cloned().collect());
            }
            if !found.is_empty() {
                break;
            }
        }
        self.relative.borrow_mut().insert(key, found.clone());
        Ok(found)
    }

    // Following types.

    /// A member of a type or of what it is based on.
    fn member(&self, holder: &Symbol, name: &str, level: usize) -> Result<Vec<Symbol>, String> {
        let mut direct = self.defined(&holder.full(), name)?;
        if level < MAX_LEVEL && overrides(&direct) {
            // The bases may have other methods of the name, which are not hidden.
            for base in self.bases(holder, level)? {
                let above = self.member(&base, name, level + 1)?;
                if above.len() > direct.len() {
                    direct.extend(above);
                    break;
                }
            }
        }
        if !direct.is_empty() || level >= MAX_LEVEL {
            return Ok(direct);
        }
        for base in self.bases(holder, level)? {
            let found = self.member(&base, name, level + 1)?;
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    fn bases(&self, holder: &Symbol, level: usize) -> Result<Vec<Symbol>, String> {
        let links = self.rows(
            "SELECT l.target, l.file FROM code_symbols s JOIN code_links l ON l.symbol = s.id
             WHERE s.name = ?1 AND s.scope = ?2 AND l.kind = 'implements'",
            params![holder.name, holder.scope],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
        )?;
        let mut bases = Vec::new();
        for (target, file) in links {
            let found = self.resolve_type(&target, file, &holder.scope, level + 1)?;
            bases.extend(
                found
                    .iter()
                    .filter(|base| base.is_type() && base.full() != holder.full())
                    .cloned(),
            );
        }
        Ok(bases)
    }

    /// C# methods that a value has from outside its type. Their first parameter says for what.
    fn extensions(&self, current: &Type, name: &str, level: usize) -> Result<Symbols, String> {
        let known = self.extensions.borrow().get(name).cloned();
        let named = match known {
            Some(known) => known,
            None => {
                let found = Rc::new(self.symbols(
                    "s.name = ?1 AND s.kind = 'method' AND instr(s.signature, '(this ') > 0",
                    [name],
                )?);
                let mut extensions = self.extensions.borrow_mut();
                extensions.insert(name.to_owned(), found.clone());
                found
            }
        };
        if named.is_empty() || !matches!(current, Type::Written { .. }) {
            return Ok(Rc::default());
        }
        let (head, _) = self.parts(current);
        let mut types = vec![last(&head).trim_start_matches(RELATIVE).to_owned()];
        let mut holders = self.holders(current, level)?.unwrap_or_default();
        while let Some(holder) = holders.pop().filter(|_| types.len() < 32) {
            if !types.contains(&holder.name) {
                types.push(holder.name.clone());
            }
            let bases = self.bases(&holder, level)?;
            holders.extend(bases.into_iter().filter(|base| !types.contains(&base.name)));
        }
        let fits = |symbol: &&Symbol| {
            let receiver = symbol.signature.split_once("(this ").map_or("", |(_, r)| r);
            let mut words = receiver.split([' ', '<', '?', '[', ',', ')']);
            let written = words.find(|word| !matches!(*word, "in" | "ref" | "scoped"));
            let written = written.and_then(|word| word.rsplit('.').next());
            types.iter().any(|name| Some(name.as_str()) == written)
        };
        Ok(Rc::new(named.iter().filter(fits).cloned().collect()))
    }

    /// What a definition gives when it is used as a value, or called if it is a function.
    fn value(&self, symbol: &Symbol, level: usize) -> Result<Type, String> {
        let written = |text: String| Type::Written {
            text,
            file: symbol.file,
            scope: symbol.full(),
        };
        if symbol.is_type() {
            return Ok(written(symbol.full()));
        }
        if symbol.kind == "variant" {
            return Ok(written(symbol.scope.clone()));
        }
        if symbol.returns.is_empty() {
            return Ok(if symbol.path.ends_with(".rs") && symbol.is_function() {
                Type::External
            } else {
                Type::Unknown
            });
        }
        if symbol.returns.starts_with('=')
            || symbol.returns.contains('\t')
            || symbol.returns.ends_with("()")
        {
            return self.evaluate(&symbol.returns, symbol.file, &symbol.full(), level + 1);
        }
        Ok(written(symbol.returns.clone()))
    }

    /// The type that the steps to a value lead to.
    fn evaluate(&self, steps: &str, file: i64, scope: &str, level: usize) -> Result<Type, String> {
        if level >= MAX_LEVEL || steps.is_empty() {
            return Ok(Type::Unknown);
        }
        let mut steps = steps.split('\t');
        let first = steps.next().unwrap_or_default();
        let written = |text: String| Type::Written {
            text,
            file,
            scope: scope.to_owned(),
        };
        let mut current = if first == EXTERNAL {
            Type::External
        } else if let Some(text) = first.strip_prefix('=') {
            written(text.to_owned())
        } else {
            let call = Call::read(first);
            match self.resolve(call.name, file, scope, level + 1)?.first() {
                Some(symbol) if symbol.is_function() && call.name == first => Type::Unknown,
                Some(symbol) => match call.given(symbol) {
                    Some(given) => written(given),
                    None => self.result(symbol, &call, level + 1)?,
                },
                None => match (unresolved(call.name), call.asked()) {
                    (Type::External, Some(asked)) => written(asked),
                    (unknown, _) => unknown,
                },
            }
        };
        for step in steps {
            let call = Call::read(step);
            // The types that a call names are known where the call is, not where the method is.
            let given = match &current {
                Type::Written { .. } if !call.types.is_empty() => self
                    .members_of(&current, call.name, level + 1)?
                    .iter()
                    .find_map(|member| call.given(member)),
                _ => None,
            };
            let next = match given {
                Some(given) => written(given),
                None => self.step(&current, step, level + 1)?,
            };
            current = match (&next, call.asked()) {
                (Type::External, Some(asked)) => written(asked),
                _ => next,
            };
        }
        Ok(current)
    }

    /// The members of a type and the C# methods that extend it.
    fn members_of(&self, current: &Type, name: &str, level: usize) -> Result<Vec<Symbol>, String> {
        let mut found = self.member_of(current, name, level)?.unwrap_or_default();
        found.extend(self.extensions(current, name, level)?.iter().cloned());
        Ok(found)
    }

    /// What a call of a definition gives: its value, or its `out` argument at a place.
    fn result(&self, symbol: &Symbol, call: &Call, level: usize) -> Result<Type, String> {
        let Some(place) = call.out else {
            return self.value(symbol, level);
        };
        let extends = symbol.signature.contains("(this ");
        let written = parameter(
            &symbol.signature,
            &symbol.name,
            place + usize::from(extends),
        );
        Ok(written.map_or(Type::Unknown, |written| Type::Written {
            text: as_written(&written),
            file: symbol.file,
            scope: symbol.full(),
        }))
    }

    /// The library collection that a type of the project is based on, such as
    /// `IReadOnlyList<Order>`, which says what its items are.
    fn collection(&self, holders: &[Symbol], level: usize) -> Result<Option<Type>, String> {
        for holder in holders {
            let bases = holder.signature.split_once(" : ").map_or("", |(_, b)| b);
            let bases = bases.split(" where ").next().unwrap_or_default();
            for base in split(bases, ',') {
                let (head, arguments) = written_parts(base);
                let known = [
                    "Enumerable",
                    "List",
                    "Collection",
                    "Set",
                    "Dictionary",
                    "Queue",
                ];
                if !arguments.is_empty() && known.iter().any(|name| head.contains(name)) {
                    return Ok(Some(Type::Written {
                        text: as_written(base),
                        file: holder.file,
                        scope: holder.full(),
                    }));
                }
            }
        }
        if level < MAX_LEVEL {
            for holder in holders {
                let bases = self.bases(holder, level)?;
                if !bases.is_empty()
                    && let Some(found) = self.collection(&bases, level + 1)?
                {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }

    fn step(&self, current: &Type, step: &str, level: usize) -> Result<Type, String> {
        let Type::Written { text, file, scope } = current else {
            return Ok(current.clone());
        };
        let holders = self.holders(current, level)?;
        let inner = |text: Option<String>| {
            text.map_or(Type::Unknown, |text| Type::Written {
                text,
                file: *file,
                scope: scope.clone(),
            })
        };
        let (head, arguments) = self.parts(current);
        let first = arguments.first().cloned();
        if step == "base" {
            let base = match &holders {
                Some(holders) if !holders.is_empty() => {
                    self.bases(&holders[0], level)?.into_iter().next()
                }
                _ => None,
            };
            return base.map_or(Ok(Type::External), |base| self.value(&base, level));
        }
        if step == "?" {
            return Ok(inner(
                first.filter(|_| matches!(last(&head), "Result" | "Option")),
            ));
        }
        if let Some(place) = step.strip_prefix("part:") {
            let place: usize = place.parse().unwrap_or_default();
            return Ok(inner(if text.starts_with('(') {
                tuple_part(text, place)
            } else {
                arguments.get(place).cloned()
            }));
        }
        if matches!(step, "[]" | "each")
            && arguments.is_empty()
            && let Some(holders) = &holders
            && level < MAX_LEVEL
            && let Some(collection) = self.collection(holders, level + 1)?
        {
            return self.step(&collection, step, level + 1);
        }
        if step == "[]" {
            return Ok(inner(arguments.last().cloned()));
        }
        if step == "each" {
            // The items of a dictionary are pairs.
            return Ok(inner(match (&arguments[..], last(&head)) {
                ([key, value], name) if name.contains("Dictionary") => {
                    Some(format!("KeyValuePair<{key}, {value}>"))
                }
                (_, name) if name.contains("Lookup") => None,
                _ => arguments.last().cloned(),
            }));
        }
        let call = Call::read(step);
        let name = call.name;
        if let Some(holders) = holders.filter(|holders| !holders.is_empty()) {
            for holder in &holders {
                let members = self.member(holder, name, level)?;
                let called = name.len() + 1 < step.len();
                let member = members
                    .iter()
                    .find(|member| member.is_function() == called)
                    .or(members.first());
                if let Some(member) = member {
                    return self.result(member, &call, level + 1);
                }
            }
            if let Some(found) = self.extensions(current, name, level)?.first() {
                return self.result(found, &call, level + 1);
            }
            if level < MAX_LEVEL
                && let Some(collection) = self.collection(&holders, level + 1)?
            {
                return self.step(&collection, step, level + 1);
            }
            return Ok(if SAME.contains(&name) {
                current.clone()
            } else {
                Type::Unknown
            });
        }
        if let Some(found) = self.extensions(current, name, level)?.first() {
            return self.result(found, &call, level + 1);
        }
        let element = || inner(arguments.last().cloned());
        if call.out.is_some() {
            // `TryGetValue(key, out var value)` and the like of a library's collections.
            return Ok(if name.starts_with("Try") {
                element()
            } else {
                Type::External
            });
        }
        Ok(match name {
            "Key" => inner(first.filter(|_| {
                let kind = last(&head).trim_start_matches(RELATIVE);
                matches!(kind, "KeyValuePair" | "IGrouping")
            })),
            "Keys" | "Values" if arguments.len() == 2 => {
                let wanted = usize::from(name == "Values");
                inner(Some(format!("{}[]", arguments[wanted])))
            }
            _ if SAME.contains(&name) => current.clone(),
            "unwrap" | "expect" | "unwrap_or_default" | "unwrap_or_else" | "unwrap_or"
            | "borrow" | "borrow_mut" => inner(first),
            "lock" | "read" | "write" => {
                inner(first.filter(|_| matches!(last(&head), "Mutex" | "RwLock")))
            }
            "ok" | "ok_or" | "ok_or_else" | "map_err" => {
                inner(first.map(|first| format!("Option<{first}>")))
            }
            "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut" | "pop" | "next"
            | "remove" | "pop_front" | "pop_back" | "take" => {
                inner(arguments.last().map(|element| format!("Option<{element}>")))
            }
            "First"
            | "FirstOrDefault"
            | "Last"
            | "LastOrDefault"
            | "Single"
            | "SingleOrDefault"
            | "ElementAt"
            | "FirstAsync"
            | "FirstOrDefaultAsync"
            | "SingleOrDefaultAsync"
            | "Find"
            | "FindLast"
            | "MinBy"
            | "MaxBy"
            | "Dequeue"
            | "Peek"
            | "Pop"
            | "Value"
            | "Result"
            | "find"
            | "at"
            | "shift"
            | "current" => element(),
            _ => Type::External,
        })
    }

    /// The definitions of a written type. Nothing means that it is unknown.
    fn holders(&self, current: &Type, level: usize) -> Result<Option<Vec<Symbol>>, String> {
        let Type::Written { text, file, scope } = current else {
            return Ok(matches!(current, Type::External).then(Vec::new));
        };
        let mut unknown = true;
        for part in split(text, '|') {
            if matches!(part, "None" | "null" | "undefined") {
                continue;
            }
            let (head, _) = written_parts(part);
            let found = self.resolve_type(&head, *file, scope, level + 1)?;
            for symbol in found.iter() {
                if symbol.is_type() {
                    return Ok(Some(
                        found.iter().filter(|s| s.is_type()).cloned().collect(),
                    ));
                }
                // An alias, or a value whose type is its own.
                if !symbol.is_function() && symbol.kind != "mod" && level < MAX_LEVEL {
                    let value = self.value(symbol, level + 1)?;
                    return self.holders(&value, level + 2);
                }
            }
            if matches!(unresolved(&head), Type::External) {
                unknown = false;
            }
        }
        Ok((!unknown).then(Vec::new))
    }

    fn parts(&self, current: &Type) -> (String, Vec<String>) {
        let Type::Written { text, .. } = current else {
            return Default::default();
        };
        split(text, '|')
            .into_iter()
            .find(|part| !matches!(*part, "None" | "null" | "undefined"))
            .map_or_else(Default::default, written_parts)
    }

    /// Members of a type by name. Nothing means that the type is unknown.
    fn member_of(
        &self,
        current: &Type,
        name: &str,
        level: usize,
    ) -> Result<Option<Vec<Symbol>>, String> {
        let Some(holders) = self.holders(current, level)? else {
            return Ok(None);
        };
        for holder in &holders {
            let found = self.member(holder, name, level)?;
            if !found.is_empty() {
                return Ok(Some(found));
            }
        }
        Ok(Some(Vec::new()))
    }

    // Following links.

    /// Where a link's names are looked up.
    fn scope(&self, link: &Link, from: Option<&Symbol>) -> Result<String, String> {
        match from {
            Some(symbol) => Ok(symbol.full()),
            None => Ok(self
                .rows(
                    "SELECT module FROM code_files WHERE file = ?1",
                    [link.file],
                    |row| row.get(0),
                )?
                .pop()
                .unwrap_or_default()),
        }
    }

    /// What a link leads to, and whether that is certain.
    fn follow(&self, link: &Link, from: Option<&Symbol>) -> Result<(Vec<Symbol>, bool), String> {
        let scope = self.scope(link, from)?;
        if matches!(link.kind.as_str(), "method" | "field") {
            let holder = self.evaluate(&link.target, link.file, &scope, 0)?;
            if let Some(mut found) = self.member_of(&holder, &link.name, 0)? {
                let called = link.kind == "method";
                if found.iter().any(|found| found.is_function() == called) {
                    found.retain(|found| found.is_function() == called);
                }
                if found.is_empty() && called && link.path.ends_with(".cs") {
                    found = self.extensions(&holder, &link.name, 0)?.to_vec();
                }
                let sure = one_owner(&found);
                return Ok((found, sure));
            }
            let mut found = self.candidates(link)?;
            if found.len() > MAX_CANDIDATES {
                found.clear();
            }
            return Ok((found, false));
        }
        if link.target.is_empty() {
            let found = self.symbols("s.name = ?1 AND s.kind = 'macro'", [&link.name])?;
            return Ok((found, true));
        }
        let named = if matches!(link.kind.as_str(), "type" | "implements") {
            self.resolve_type(&link.target, link.file, &scope, 0)?
        } else {
            self.resolve(&link.target, link.file, &scope, 0)?
        };
        let mut found = named.to_vec();
        if link.kind == "through" {
            found.retain(|found| matches!(found.kind.as_str(), "field" | "const"));
            return Ok((found, true));
        }
        if link.path.ends_with(".cs") {
            // `new Coin(...)` where a property is called Coin, too.
            if link.kind == "call" && found.iter().all(|s| s.kind == "field") {
                found = self
                    .resolve_type(&link.target, link.file, &scope, 0)?
                    .to_vec();
            }
            // Inside a nested type an unqualified reference to its name can
            // resolve to its own constructor. A type annotation never calls it.
            if link.kind == "call" {
                let mut constructors = Vec::new();
                for ty in found.iter().filter(|s| s.is_type()) {
                    constructors.extend(self.defined(&ty.full(), &ty.name)?);
                }
                found.extend(constructors);
            } else {
                found.retain(|s| !(s.kind == "method" && last(&s.scope) == s.name));
            }
        }
        // `format!` is not a function called `format`.
        found.retain(|found| (found.kind == "macro") == (link.kind == "macro"));
        let sure = one_owner(&found);
        Ok((found, sure))
    }

    /// Members that a link through an unknown value could mean.
    fn candidates(&self, link: &Link) -> Result<Vec<Symbol>, String> {
        if COMMON.contains(&link.name.as_str()) {
            return Ok(Vec::new());
        }
        let family = code_parser::family(&link.path);
        let mut found = self.symbols(
            "s.name = ?1 AND s.kind IN ('method', 'field')",
            [&link.name],
        )?;
        found.retain(|symbol| {
            code_parser::family(&symbol.path) == family
                && (symbol.kind == "method") == (link.kind == "method")
                && (!symbol.test || self.test_files.contains(&link.file))
        });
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

    // Answering.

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

    /// From words to code: definitions named or documented with them, and the definitions
    /// whose source mentions them.
    fn words(&self, project: &Path, target: &str) -> Result<String, String> {
        let expanded = target.starts_with("--more ");
        let query = target.strip_prefix("--more ").unwrap_or(target).trim();
        if query.len() > 256 {
            return Err("Use at most 256 bytes for a find query.".into());
        }
        let mut seen = HashSet::new();
        let words: Vec<_> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
            .filter(|s| seen.insert(s.clone()))
            .take(12)
            .collect();
        if words.is_empty() || query == "--more" {
            return Err("find needs words to look for".into());
        }
        let mut ranked: HashMap<i64, (usize, Symbol)> = HashMap::new();
        let mut weights = Vec::new();
        for word in &words {
            let found = self.symbols(
                "NOT s.test AND s.kind NOT IN ('impl', 'field') AND
                 (instr(lower(s.name), ?1) > 0 OR instr(lower(s.doc), ?1) > 0)",
                [word],
            )?;
            // Discount frequent matches without maintaining a second vocabulary.
            let weight = 16 - found.len().max(1).ilog2().min(12) as usize;
            weights.push(weight);
            for symbol in found {
                let name = symbol.name.to_lowercase();
                let score = if name == *word && words.len() == 1 {
                    10_000
                } else if name == *word {
                    5 * weight
                } else if name.contains(word.as_str()) {
                    4 * weight
                } else {
                    weight
                };
                ranked.entry(symbol.id).or_insert((0, symbol)).0 += score;
            }
        }
        let pairs: Vec<_> = words.windows(2).map(|p| p.concat()).collect();
        let mut candidates = Vec::new();
        for (mut score, symbol) in ranked.into_values() {
            let name = symbol.name.to_lowercase().replace('_', "");
            if let Some(position) = pairs.iter().position(|pair| name.contains(pair)) {
                // In a description, a compound identifier often names the feature.
                score += if position == 0 { 60 } else { 30 };
            }
            let doc: String = symbol.doc.chars().take(80).collect();
            let mut row = format!("{} {}  {}", symbol.kind, symbol.label(), symbol.place());
            if !doc.is_empty() {
                let _ = write!(row, "  // {doc}");
            }
            candidates.push((score, 0, symbol.path, symbol.line, row));
        }
        let files = project_search::best_files(self.db, &words.join(" "), 40)?;
        let mut implementations = Vec::new();
        for (rank, found) in files.iter().enumerate() {
            let (file, path, body) = (&found.id, &found.path, &found.body);
            if self.test_files.contains(file) {
                continue;
            }
            if found.outline {
                if let Some((matched, line)) = outline_place(body, &words) {
                    candidates.push((
                        matched,
                        rank + 1,
                        path.clone(),
                        0,
                        format!("{path} (outline)  {line}"),
                    ));
                }
                continue;
            }
            let symbols = self.symbols(
                "s.file = ?1 AND s.kind NOT IN ('impl', 'field', 'variant', 'const')",
                [file],
            )?;
            let mut lines = Vec::new();
            let mut evidence = Vec::new();
            let inspect = words.len() >= 2 && symbols.iter().any(Symbol::is_function);
            for (index, line) in body.lines().enumerate() {
                let lower = line.to_lowercase();
                let mut score = 0;
                let mut mask = 0u16;
                let mut last_match = 0;
                for (i, (word, weight)) in words.iter().zip(&weights).enumerate() {
                    if let Some(position) = lower.find(word.as_str()) {
                        score += weight * 2;
                        mask |= 1 << i;
                        last_match = last_match.max(position + word.len());
                    }
                }
                // Terms scattered through long serialized records are weak evidence.
                score /= 1 + line.len() / 360;
                if score > 0 {
                    lines.push((score, index + 1, line));
                }
                if inspect && score > 0 {
                    // This is a ranking hint, not a parser. Don't let a quoted example
                    // or comment supply all the evidence for an implementation.
                    let code = line.split(['"', '\'', '`', '#']).next().unwrap_or_default();
                    let code = code.split("//").next().unwrap_or_default();
                    if last_match > code.len() || !line.is_ascii() {
                        let prefix = code.to_lowercase();
                        for (i, word) in words.iter().enumerate() {
                            if mask & (1 << i) != 0 && !prefix.contains(word.as_str()) {
                                mask &= !(1 << i);
                            }
                        }
                    }
                    if mask != 0 {
                        evidence.push((index + 1, mask));
                    }
                }
            }
            for symbol in symbols.iter().filter(|s| s.is_function() && !s.test) {
                let start = evidence.partition_point(|e| e.0 < symbol.line);
                let terms = evidence[start..]
                    .iter()
                    .take_while(|e| e.0 <= symbol.end_line)
                    .fold(0u16, |terms, (_, mask)| terms | mask);
                if terms.count_ones() < 2 {
                    continue;
                }
                let score: usize = weights
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| terms & (1 << i) != 0)
                    .map(|(_, weight)| weight * 3)
                    .sum();
                let row = format!("{} {}  {}", symbol.kind, symbol.label(), symbol.place());
                let score = score.min(160) * 100 / (100 + (symbol.end_line - symbol.line) / 2);
                implementations.push((score, rank + 1, path.clone(), symbol.line, row));
            }
            // Resolve enclosing functions only for lines that could be displayed.
            lines.sort_by_key(|row| std::cmp::Reverse(row.0));
            let mut kept = 0;
            let document = is_document(path);
            for (score, number, line) in lines {
                let around = symbols
                    .iter()
                    .filter(|s| s.line <= number && number <= s.end_line)
                    .min_by_key(|s| s.end_line - s.line);
                if around.is_some_and(|s| s.test) {
                    continue;
                }
                let around = around.map_or_else(String::new, |s| format!("in {}: ", s.label()));
                let bonus = if document && kept == 0 && words.len() > 1 {
                    let filename = path.rsplit('/').next().unwrap_or(path).to_lowercase();
                    if words
                        .iter()
                        .any(|w| filename.split('.').next() == Some(w.as_str()))
                    {
                        40
                    } else {
                        10
                    }
                } else {
                    0
                };
                let line: String = line.trim().chars().take(110).collect();
                candidates.push((
                    score + bonus,
                    rank + 1,
                    path.clone(),
                    number,
                    format!("{path}:{number}  {around}{line}"),
                ));
                kept += 1;
                if kept == 6 {
                    break;
                }
            }
        }
        let scratch: HashSet<&str> = files
            .iter()
            .filter(|file| file.scratch)
            .map(|file| file.path.as_str())
            .collect();
        for row in candidates.iter_mut().chain(&mut implementations) {
            if scratch.contains(row.2.as_str()) {
                row.0 /= 4;
            } else if self.labels.history(&row.2) {
                row.0 /= 2;
            }
        }
        // A broad description can match the bodies of many callers. Reserve
        // at most one new spot among name, line and documentation hits.
        implementations.sort_by_key(|row| (std::cmp::Reverse(row.0), row.1, row.3));
        candidates.extend(
            implementations
                .into_iter()
                .take(if expanded { 12 } else { 1 }),
        );
        candidates.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.cmp(&b.3))
                .then_with(|| a.4.cmp(&b.4))
        });
        let worked = agent_history::worked_in(project, &words.join(" ")).unwrap_or_default();
        // History can promote a matching location, never create one.
        if words.len() >= 3
            && let Some(path) = &worked.familiar
            && let Some(i) = candidates
                .iter()
                .position(|row| row.0 >= 30 && &row.2 == path)
            && i > 1
        {
            candidates[1..=i].rotate_right(1);
        }
        // A description can span several modules. Include a strong prose hit
        // alongside definitions even when none of the identifiers names the document.
        if words.len() >= 3
            && let Some(i) = candidates
                .iter()
                .position(|row| row.0 >= 50 && is_document(&row.2))
            && i > 2
        {
            candidates[2..=i].rotate_right(1);
        }
        let mut text = String::new();
        let mut locations = HashSet::new();
        let mut per_file = HashMap::new();
        let limit = if expanded { 36 } else { 10 };
        for (_, _, path, line, row) in &candidates {
            if locations.len() >= limit {
                break;
            }
            let count = per_file.entry(path).or_insert(0);
            if (!expanded && *count >= 3) || !locations.insert((path, line)) {
                continue;
            }
            if text.is_empty() {
                text.push_str("Best matches:\n");
            }
            let _ = writeln!(text, "  {row}");
            *count += 1;
        }
        text.push_str(&self.files_named(&words, expanded)?);
        if text.is_empty() {
            let words = words.join(" or ");
            text = match self.skipped.len() {
                0 => format!("Nothing in the project mentions {words}.\n"),
                _ => format!(
                    "Nothing the map has read mentions {words}. Of large files it holds only the \
                     name or an outline, so search these as plain text: {}.\n",
                    named(self.skipped)
                ),
            };
        }
        if !expanded {
            text.push_str("For more results use find with target \"--more <your query>\".\n");
        }
        let learned = knowledge::for_search(self.db, project, &words, expanded)?;
        if !learned.is_empty() {
            text.push('\n');
            text.push_str(&learned);
        }
        if !worked.summary.is_empty() {
            text.push('\n');
            for line in worked
                .summary
                .lines()
                .take(if expanded { usize::MAX } else { 4 })
            {
                let _ = writeln!(text, "{line}");
            }
        }
        Ok(text)
    }

    /// Files outside the map named with these words: images, sounds, data and documents.
    fn files_named(&self, words: &[String], expanded: bool) -> Result<String, String> {
        let files = self.rows(
            "SELECT f.path, f.held FROM source_files f
             LEFT JOIN code_files c ON c.file = f.id WHERE c.file IS NULL",
            [],
            |row| Ok((row.get::<_, String>(0)?, Held::from(row.get::<_, i64>(1)?))),
        )?;
        let mut named: Vec<(usize, String)> = files
            .into_iter()
            .filter_map(|(path, held)| {
                let name = name_words(path.rsplit('/').next().unwrap_or(&path));
                // A shorter word, such as "in", begins too many names.
                let matched = words
                    .iter()
                    .filter(|word| word.len() > 2)
                    .filter(|word| name.iter().any(|part| part.starts_with(word.as_str())))
                    .count();
                (matched > 0
                    && (expanded || words.len() < 3 || matched >= 2 || held == Held::Whole))
                    .then(|| (matched, path + held_as(held)))
            })
            .collect();
        named.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut text = String::new();
        if !named.is_empty() {
            let _ = writeln!(text, "\nFiles so named ({}):", named.len());
            let limit = if expanded { 10 } else { 3 };
            for (_, file) in named.iter().take(limit) {
                let _ = writeln!(text, "  {file}");
            }
            more(&mut text, named.len(), limit);
        }
        Ok(text)
    }

    fn suggest(&self, target: &str) -> Result<String, String> {
        let name = target.rsplit(['.', ':']).next().unwrap_or(target);
        let mut similar = self.symbols(
            "instr(lower(s.name), lower(?1)) > 0 AND s.kind <> 'impl' AND NOT s.test",
            [name],
        )?;
        // The closest names add the least to what was asked.
        similar.sort_by_key(|symbol| symbol.name.len());
        if similar.is_empty()
            && !name.is_empty()
            && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            && name.len() <= 256
        {
            let mut matches = Vec::new();
            for found in project_search::best_files(self.db, name, 12)? {
                let (path, body) = (found.path, found.body);
                if let Some((line, text)) = body.lines().enumerate().find(|(_, s)| s.contains(name))
                {
                    matches.push(format!(
                        "  {path}:{}  {}",
                        line + 1,
                        text.trim().chars().take(120).collect::<String>()
                    ));
                }
            }
            if !matches.is_empty() {
                matches.truncate(5);
                return Ok(format!(
                    "Could not resolve {target}. Indexed text matches only; dependencies and tests are unknown.\n{}",
                    matches.join("\n")
                ));
            }
        }
        if similar.is_empty() || name.is_empty() {
            return Ok(format!(
                "Nothing in the map is called {target}. The map covers Rust, C#, JavaScript, \
                 TypeScript, Python and PHP; use search for other files."
            ));
        }
        let mut text = format!("Nothing is called {target}. Similar names:\n");
        for symbol in similar.iter().take(10) {
            let _ = writeln!(
                text,
                "  {} {}  {}",
                symbol.kind,
                symbol.label(),
                symbol.place()
            );
        }
        more(&mut text, similar.len(), 10);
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

    /// Resolve all targets against a single synchronized map. Keep each
    /// traversal independent, including its visit budget and test reachability.
    fn impact_targets(&self, project: &Path, target: &str) -> Result<String, String> {
        let targets = batch("impact", target)?;
        let batch = targets.len() > 1;
        let mut report = ImpactReport::default();
        let mut headings = String::new();
        let mut notes = Vec::new();
        let mut references = BTreeMap::<i64, Vec<usize>>::new();
        for (index, name) in targets.into_iter().enumerate() {
            let number = index + 1;
            for fact in self.learned(project, name)? {
                let ids = references.entry(fact.id).or_default();
                if ids.is_empty() {
                    notes.push(fact);
                }
                ids.push(number);
            }
            let result = self.about(name, |map, parts| {
                map.impact(parts, number, &mut report)?;
                Ok(heading(parts))
            })?;
            if batch {
                let _ = writeln!(headings, "[{number}] {name} — {}", result.trim_end());
            } else {
                headings = result;
            }
        }
        let mut text = knowledge::describe(&notes);
        if batch && !notes.is_empty() {
            for (note, ids) in references {
                let _ = writeln!(text, "  #{note} applies to {ids:?}");
            }
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&headings);
        for (i, rows) in report.callers.into_iter().enumerate() {
            let title = if i == 0 {
                "Directly affected".into()
            } else {
                format!("Through those, {} steps away", i + 1)
            };
            rows.write(&mut text, &title, batch);
        }
        report.possible.write(&mut text, "Possibly affected", batch);
        report.tests.write(&mut text, "Tests that reach it", batch);
        report.outside.write(&mut text, OUTSIDE, batch);
        report
            .mentions
            .write(&mut text, "Possible uses by name (verify manually)", batch);
        report.summary.write(&mut text, "Summary", batch);
        if batch && text.chars().nth(MAX_OUTPUT).is_some() {
            text.insert_str(
                0,
                "[Incomplete batch. Split the target list to see omitted evidence.]\n",
            );
        }
        Ok(text)
    }

    /// Whether other tests call a function of a test file. A project's own test program may call
    /// each of its tests from its main function or its top-level code, which makes none of them
    /// a helper.
    fn serves_tests(&self, helper: &Symbol) -> Result<bool, String> {
        Ok(self.users(helper)?.iter().any(|user| {
            let test = user.symbol.as_ref().filter(|symbol| {
                symbol.id != helper.id && !symbol.name.eq_ignore_ascii_case("main")
            });
            user.sure && test.is_some() && self.is_test(user)
        }))
    }

    /// What a change could reach, nearest first.
    fn impact(
        &self,
        parts: &[Symbol],
        number: usize,
        report: &mut ImpactReport,
    ) -> Result<(), String> {
        let symbol = &parts[0];
        let mut frontier = parts.to_vec();
        if symbol.is_type() {
            frontier.extend(self.members(symbol)?);
        }
        let mut seen: HashSet<i64> = frontier.iter().map(|symbol| symbol.id).collect();
        let mut files = HashSet::new();
        // In the order they are reached, so the most direct ones are shown.
        let mut tests = Vec::new();
        let mut possible = Vec::new();
        let mut archived = 0;
        for depth in 1..=4 {
            let mut reached = Vec::new();
            let mut next = Vec::new();
            let mut helpers = Vec::new();
            for symbol in &frontier {
                for user in self.users(symbol)? {
                    let id = user
                        .symbol
                        .as_ref()
                        .map_or(-user.lines[0].cast_signed() as i64, |s| s.id);
                    if !seen.insert(id) {
                        continue;
                    }
                    if self.labels.archive(&user.path) {
                        archived += 1;
                        continue;
                    }
                    if self.is_test(&user) {
                        if !user.sure {
                            possible.push(user);
                            continue;
                        }
                        // A helper that other tests call leads on to those tests.
                        match &user.symbol {
                            Some(helper) if self.serves_tests(helper)? => {
                                next.push(helper.clone());
                                helpers.push(user);
                            }
                            _ => tests.push(user),
                        }
                        continue;
                    }
                    files.insert(user.path.clone());
                    if !user.sure {
                        // What is only possible is named, but not followed further.
                        possible.push(user);
                        continue;
                    }
                    next.extend(user.symbol.clone());
                    reached.push(user);
                }
            }
            let (limit, most) = if depth == 1 { (25, 15) } else { (8, 6) };
            report.callers[depth - 1].add_users(number, &reached, limit, most);
            if depth == 4 || seen.len() > MAX_VISITED {
                // The tests that call these helpers are not looked for any more.
                tests.append(&mut helpers);
                break;
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        if archived > 0 {
            let uses = if archived == 1 { "use" } else { "uses" };
            report.summary.add(
                number,
                format!("{archived} {uses} in folders labelled Archive left out"),
            );
        }
        for user in possible.iter().take(15) {
            report.possible.add(number, user.label());
        }
        if possible.len() > 15 {
            report.summary.add(
                number,
                format!("{} more possible callers", possible.len() - 15),
            );
        }
        if tests.is_empty() {
            report.summary.add(number,"No tests found through resolved references within four steps. Coverage is incomplete.".into());
        }
        let (named, rest) = tests.split_at(tests.len().min(20));
        for test in named {
            report.tests.add(number, test.label());
        }
        if !rest.is_empty() {
            report.summary.add(number, more_tests(named, rest));
        }
        let (outside, ambiguous) = self.outside_code(parts);
        let (shown, hidden) = outside_rows(&outside);
        for (_, row) in &shown {
            report.outside.add(number, (*row).clone());
        }
        if !hidden.is_empty() {
            report
                .summary
                .add(number, format!("{OUTSIDE}: {}", hidden_places(&hidden)));
        }
        if ambiguous {
            report.summary.add(number, shared_note(&symbol.name));
        }
        let listed: HashSet<&str> = shown.iter().map(|(place, _)| place.as_str()).collect();
        if symbol.path.ends_with(".cs") {
            // Reflection can reach private code without a static call. Keep
            // literal and nameof evidence out of the definite call graph.
            let literal = format!("\"{}\"", symbol.name);
            let query = format!("\"{}\"", symbol.name.replace('"', "\"\""));
            let hits = self.rows(
                "SELECT f.path, c.test, source_text.body FROM source_text
                 JOIN source_files f ON f.id = source_text.rowid
                 JOIN code_files c ON c.file = f.id
                 WHERE source_text MATCH ?1 AND f.path LIKE '%.cs'
                 AND (c.test OR instr(source_text.body, ?2) OR instr(source_text.body, 'nameof'))",
                params![query, literal],
                |row| {
                    let path: String = row.get(0)?;
                    let test: bool = row.get(1)?;
                    let body: String = row.get(2)?;
                    let line = body.lines().enumerate().find(|(_, s)| {
                        s.contains(&literal)
                            || ((test && tests.is_empty() || s.contains("nameof"))
                                && s.split(|c: char| !c.is_alphanumeric() && c != '_')
                                    .any(|w| w == symbol.name))
                    });
                    Ok(line.map(|(i, _)| (test, format!("{path}:{}", i + 1))))
                },
            )?;
            let mut mentions: Vec<_> = hits.into_iter().flatten().collect();
            mentions.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            if !mentions.is_empty() {
                let count = mentions.iter().filter(|(test, _)| *test).count();
                // Custom test runners can live anywhere. An unclassified file
                // is evidence to inspect even when no path looks like a test.
                let summary = if count > 0 {
                    format!("Possible uses by name in recognized test files: {count}")
                } else {
                    format!(
                        "Name matches in {} file(s). Verify whether these are tests.",
                        mentions.len()
                    )
                };
                report.summary.add(number, summary);
                // A place already shown with its line needs no second row.
                let unlisted: Vec<_> = mentions
                    .iter()
                    .filter(|(_, place)| !listed.contains(place.as_str()))
                    .collect();
                for (_, place) in unlisted.iter().take(10) {
                    report.mentions.add(number, place.clone());
                }
                if unlisted.len() > 10 {
                    report
                        .summary
                        .add(number, format!("{} more uses by name", unlisted.len() - 10));
                }
            }
        }
        report.summary.add(
            number,
            format!(
                "Potentially affected files outside tests found within four steps: {}.",
                files.len()
            ),
        );
        Ok(())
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

    fn duplicates(&self, target: &str) -> Result<String, String> {
        let terms: Vec<_> = target
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect();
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
        let archived = match all - groups.len() {
            0 => String::new(),
            1 => "1 group in archives left out.\n".into(),
            more => format!("{more} groups in archives left out.\n"),
        };
        let mut matches: Vec<_> = groups
            .into_values()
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

    fn overview(&self, target: &str) -> Result<String, String> {
        if let Some((id, path, held)) = self.file(target)? {
            return self.file_overview(id, &path, held);
        }
        let mut text = self.folder_overview(target)?;
        if matches!(target, "" | ".") {
            let usage = self.usage;
            for (part, what) in [
                (&usage.data, "data and documents"),
                (&usage.scratch, "temporary work that Git does not track"),
            ] {
                if !part.left_out.is_empty() {
                    let _ = writeln!(
                        text,
                        "Not read, for size or past the {} MB kept for {what}: {}.",
                        part.limit / (1024 * 1024),
                        named(&part.left_out)
                    );
                }
            }
        }
        Ok(text)
    }

    /// The folders of a large part of the project in two levels: how much code each holds, what
    /// the rest of the code uses from it most, and the folders it uses itself.
    fn tree_overview(&self, prefix: &str, files: &[Listed]) -> Result<String, String> {
        /// About one screen.
        const ROWS: usize = 40;
        #[derive(Default)]
        struct Folder<'a> {
            files: usize,
            code: usize,
            lines: usize,
            tests: usize,
            archived: usize,
            /// Code files that lie in it directly.
            own: Vec<&'a Listed>,
            /// The users of each definition, by its id.
            used: HashMap<i64, (String, HashSet<i64>)>,
            uses: HashMap<&'a str, HashSet<i64>>,
        }
        // The folder of a file at a level below the prefix, without its own name.
        fn at<'a>(path: &'a str, prefix: &str, level: usize) -> Option<&'a str> {
            let rest = path.strip_prefix(prefix)?;
            let (end, _) = rest.match_indices('/').nth(level)?;
            Some(&path[..prefix.len() + end + 1])
        }
        let mut folders: BTreeMap<&str, Folder> = BTreeMap::new();
        let mut here = Vec::new();
        for file in files {
            for level in 0..2 {
                let Some(folder) = at(&file.path, prefix, level) else {
                    match at(&file.path, prefix, 0).and_then(|folder| folders.get_mut(folder)) {
                        None => here.push(file),
                        Some(folder) if file.lines.is_some() => folder.own.push(file),
                        Some(_) => {}
                    }
                    break;
                };
                let entry = folders.entry(folder).or_default();
                entry.files += 1;
                if let Some(lines) = file.lines {
                    entry.code += 1;
                    entry.lines += lines;
                    entry.tests += usize::from(file.test);
                    entry.archived += usize::from(self.labels.history(&file.path));
                }
            }
        }
        // Written paths are compared as they are, and a C# type by its name where only one has
        // it. Following every name of a large project would take a minute.
        type Place<'a> = (i64, String, &'a str);
        let own: HashMap<i64, &Listed> = files.iter().map(|file| (file.id, file)).collect();
        let mut paths: HashMap<String, Place> = HashMap::new();
        let mut csharp: BTreeMap<String, String> = BTreeMap::new();
        for symbol in self.symbols(
            "s.kind IN ('struct', 'enum', 'trait', 'class', 'interface', 'fn') AND NOT s.test",
            [],
        )? {
            if self.labels.history(&symbol.path) {
                continue;
            }
            let full = symbol.full();
            if symbol.is_type() && full.starts_with("cs::") {
                csharp.insert(full.clone(), symbol.name.clone());
            }
            if let Some(file) = own.get(&symbol.file) {
                paths
                    .entry(full)
                    .or_insert((symbol.id, symbol.name, &file.path));
            }
        }
        // Parts of one type in several files are one. A type inside another is named mostly there,
        // and elsewhere its name often means something of a library.
        let mut types: HashMap<&str, Option<&str>> = HashMap::new();
        for (full, name) in &csharp {
            if !csharp.contains_key(code_parser::parent(full)) {
                types
                    .entry(name)
                    .and_modify(|known| *known = None)
                    .or_insert(Some(full));
            }
        }
        let place = |target: &str| {
            target.split('|').find_map(|path| {
                if let Some(path) = path.strip_prefix(RELATIVE) {
                    let known = path.split("::").find_map(|part| types.get(part));
                    return paths.get((*known?)?);
                }
                // A method is known by its type.
                let mut path = path;
                loop {
                    if let Some(place) = paths.get(path) {
                        return Some(place);
                    }
                    path = path.rsplit_once("::")?.0;
                }
            })
        };
        // What tests and old copies use says little of how the program is built.
        let named = self.rows(
            "SELECT DISTINCT l.target, l.file FROM code_links l
             JOIN code_files c ON c.file = l.file LEFT JOIN code_symbols s ON s.id = l.symbol
             WHERE l.kind NOT IN ('method', 'field', 'through') AND NOT c.test AND (s.id IS NULL OR NOT s.test)",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
        for (target, user) in named {
            let Some((id, name, path)) = place(&target) else {
                continue;
            };
            let from = own.get(&user).map(|file| file.path.as_str());
            if from.is_some_and(|from| self.labels.history(from)) {
                continue;
            }
            for level in 0..2 {
                let from = from.and_then(|from| at(from, prefix, level));
                let to = at(path, prefix, level);
                if from == to {
                    continue;
                }
                if let Some(folder) = to.and_then(|to| folders.get_mut(to)) {
                    let known = folder.used.entry(*id);
                    let known = known.or_insert_with(|| (name.clone(), HashSet::new()));
                    known.1.insert(user);
                }
                // What lies directly in a first level is named by that.
                let to = to.or_else(|| at(path, prefix, 0));
                if let Some((to, folder)) = to.zip(from.and_then(|from| folders.get_mut(from))) {
                    folder.uses.entry(to).or_default().insert(user);
                }
            }
        }
        // Whole first levels are shown; the rest of the screen goes to the largest below them.
        let level = |folder: &str| folder[prefix.len()..].matches('/').count();
        let mut below: Vec<_> = folders
            .iter()
            .filter(|(folder, about)| level(folder) == 2 && about.code > about.archived)
            // A folder that holds all of the one above says nothing more.
            .filter(|(folder, about)| {
                at(folder, prefix, 0).is_none_or(|above| folders[above].code > about.code)
            })
            .map(|(folder, about)| (about.lines, *folder))
            .collect();
        below.sort_by_key(|(lines, folder)| (std::cmp::Reverse(*lines), *folder));
        let top = folders
            .iter()
            .filter(|(folder, about)| level(folder) == 1 && about.code > 0)
            .count();
        let hidden = below.split_off(below.len().min(ROWS.saturating_sub(top).max(10)));
        let below: HashSet<_> = below.into_iter().map(|(_, folder)| folder).collect();
        let most = |mut counted: Vec<(usize, String)>, shown: usize| {
            counted.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            counted.truncate(shown);
            let names: Vec<_> = counted.into_iter().map(|(_, name)| name).collect();
            names.join(", ")
        };
        let largest = |mut files: Vec<&Listed>, shown: usize| {
            files.sort_by_key(|file| std::cmp::Reverse(file.lines));
            let mut text = String::new();
            for file in files.iter().take(shown) {
                let name = file.path.rsplit('/').next().unwrap_or_default();
                let before = if text.is_empty() { "" } else { ", " };
                let _ = write!(text, "{before}{name}");
                if let Some(lines) = file.lines {
                    let _ = write!(text, " ({lines})");
                }
            }
            if files.len() > shown {
                let _ = write!(text, " and {} more", files.len() - shown);
            }
            text
        };
        let mut text = String::from(
            "Each folder: its size, what other folders use from it most, and what it uses. \
             Ask for an overview of one for all its files.\n",
        );
        let mut plain = Vec::new();
        for (folder, about) in &folders {
            let first = level(folder) == 1;
            if about.code == 0 {
                if first {
                    plain.push(format!("{folder} ({})", about.files));
                }
                continue;
            }
            if !first && !below.contains(folder) {
                continue;
            }
            let kind = if about.archived == about.code {
                " (archive)"
            } else if about.tests * 2 > about.code {
                " (tests)"
            } else {
                ""
            };
            let _ = write!(
                text,
                "{}{folder}{kind}  {} files, {} lines",
                if first { "" } else { "  " },
                about.code,
                about.lines
            );
            let used = about.used.values();
            let used = most(
                used.map(|(name, users)| (users.len(), name.clone()))
                    .collect(),
                if first { 5 } else { 3 },
            );
            if !used.is_empty() {
                let _ = write!(text, ": {used}");
            }
            let uses = about.uses.iter();
            let uses = most(
                uses.map(|(to, users)| (users.len(), to.trim_end_matches('/').to_owned()))
                    .collect(),
                if first { 5 } else { 3 },
            );
            if !uses.is_empty() {
                let _ = write!(text, "; uses {uses}");
            }
            text.push('\n');
            if kind.is_empty() && !about.own.is_empty() {
                let _ = writeln!(text, "  files: {}", largest(about.own.clone(), 6));
            }
        }
        if !hidden.is_empty() {
            let _ = writeln!(text, "  … and {} smaller folders below these", hidden.len());
        }
        if !plain.is_empty() {
            let _ = writeln!(text, "Without code: {}", plain.join(", "));
        }
        if !here.is_empty() {
            let _ = write!(text, "Files directly here ({}): ", here.len());
            text.push_str(&largest(here, 12));
            text.push('\n');
        }
        Ok(text)
    }

    fn folder_overview(&self, target: &str) -> Result<String, String> {
        let folder = target.replace('\\', "/");
        let folder = folder.trim_matches('/').trim_start_matches("./");
        let prefix = if matches!(folder, "" | ".") {
            String::new()
        } else {
            format!("{folder}/")
        };
        let files = self.rows(
            "SELECT f.id, f.path, c.lines, c.doc, f.held, c.test FROM source_files f
             LEFT JOIN code_files c ON c.file = f.id
             WHERE substr(f.path, 1, length(?1)) = ?1 ORDER BY f.path",
            [&prefix],
            |row| {
                Ok(Listed {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    lines: row.get(2)?,
                    doc: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    held: row.get::<_, i64>(4)?.into(),
                    test: row.get::<_, Option<bool>>(5)?.unwrap_or_default(),
                })
            },
        )?;
        if files.is_empty() {
            return self.suggest(target);
        }
        let mapped: Vec<_> = files.iter().filter(|file| file.lines.is_some()).collect();
        let mut text = format!(
            "{} files, {} of them code in the map, {} lines.\n",
            files.len(),
            mapped.len(),
            mapped.iter().filter_map(|file| file.lines).sum::<usize>()
        );
        if mapped.len() > MAX_FILES {
            text.push_str(&self.tree_overview(&prefix, &files)?);
            return Ok(text);
        }
        let others: Vec<_> = files.iter().filter(|file| file.lines.is_none()).collect();
        for file in mapped {
            let _ = write!(text, "{} ({})", file.path, file.lines.unwrap_or(0));
            if !file.doc.is_empty() {
                let _ = write!(text, " {}", file.doc);
            }
            let used = self.file_uses(file.id)?;
            if !used.is_empty() {
                let names: Vec<_> = used
                    .iter()
                    .map(|path| path.strip_prefix(&prefix).unwrap_or(path))
                    .collect();
                let _ = write!(text, "\n  uses {}", names.join(", "));
            }
            text.push('\n');
        }
        if !others.is_empty() {
            let _ = writeln!(text, "Other files ({}):", others.len());
            for file in others.iter().take(40) {
                let _ = writeln!(text, "  {}{}", file.path, held_as(file.held));
            }
            more(&mut text, others.len(), 40);
        }
        Ok(text)
    }

    /// What a file names, and the scope it names it in. With `defined`, only names that file
    /// defines.
    fn named_in(&self, file: i64, defined: Option<i64>) -> Result<Vec<(String, String)>, String> {
        self.rows(
            "SELECT DISTINCT l.target, coalesce(s.scope || '::' || s.name, c.module)
             FROM code_links l JOIN code_files c ON c.file = l.file
             LEFT JOIN code_symbols s ON s.id = l.symbol
             WHERE l.file = ?1 AND l.kind NOT IN ('method', 'field', 'through') AND l.target <> ''
               AND (s.id IS NULL OR NOT s.test OR c.test)
               AND (?2 IS NULL OR l.name IN (SELECT name FROM code_symbols WHERE file = ?2))",
            params![file, defined],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    /// Whether a file names something another one defines.
    fn uses_file(&self, file: i64, other: i64) -> Result<bool, String> {
        for (target, scope) in self.named_in(file, Some(other))? {
            let found = self.resolve(&target, file, &scope, 0)?;
            if found.first().is_some_and(|symbol| symbol.file == other) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The other files whose definitions a file names.
    fn file_uses(&self, file: i64) -> Result<Vec<String>, String> {
        let mut used = HashSet::new();
        for (target, scope) in self.named_in(file, None)? {
            for symbol in self.resolve(&target, file, &scope, 0)?.iter().take(1) {
                if symbol.file != file {
                    used.insert(symbol.path.clone());
                }
            }
        }
        let mut used: Vec<_> = used.into_iter().collect();
        used.sort();
        Ok(used)
    }

    fn file_overview(&self, id: i64, path: &str, held: Held) -> Result<String, String> {
        let about = self.rows(
            "SELECT lines, doc FROM code_files WHERE file = ?1",
            [id],
            |row| Ok((row.get::<_, usize>(0)?, row.get::<_, String>(1)?)),
        )?;
        let Some((lines, doc)) = about.into_iter().next() else {
            return Ok(match held {
                Held::Whole => format!(
                    "{path} is indexed for search, but its language is not in the map. Use read."
                ),
                _ => format!(
                    "{path}{}. find with its name shows what mentions it.",
                    held_as(held)
                ),
            });
        };
        let mut text = format!("{path}, {lines} lines. {doc}\n");
        let mut symbols = self.symbols(
            "s.file = ?1 AND s.kind NOT IN ('field', 'variant') AND NOT s.test",
            [id],
        )?;
        // Values inside a function matter only there.
        let functions: HashSet<String> = symbols
            .iter()
            .filter(|symbol| symbol.is_function())
            .map(Symbol::full)
            .collect();
        symbols.retain(|symbol| symbol.kind != "const" || !functions.contains(&symbol.scope));
        let used = self.file_uses(id)?;
        if !used.is_empty() {
            let _ = writeln!(text, "Uses {}", used.join(", "));
        }
        // Files that name something defined here.
        let names: HashSet<&str> = symbols.iter().map(|symbol| symbol.name.as_str()).collect();
        let others: Vec<(i64, String)> = self.rows(
            "SELECT DISTINCT l.file, f.path FROM code_symbols s JOIN code_links l ON l.name = s.name
             JOIN source_files f ON f.id = l.file
             WHERE s.file = ?1 AND l.file <> ?1 ORDER BY f.path",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut users = Vec::new();
        if !names.is_empty() {
            for (file, name) in others {
                if self.uses_file(file, id)? {
                    users.push(name);
                }
            }
        }
        if !users.is_empty() {
            let _ = writeln!(text, "Used by {}", users.join(", "));
        }
        text.push('\n');
        for symbol in symbols {
            let indent = if symbol.kind == "method" { "  " } else { "" };
            let _ = write!(text, "{indent}{}: {}", symbol.line, symbol.signature);
            if !symbol.doc.is_empty() {
                let _ = write!(text, "  // {}", symbol.doc);
            }
            text.push('\n');
        }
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

/// How many tests are not listed, and the files that hold them and none of the listed ones, so
/// that nobody has to look for them. Files of one folder follow its name.
fn more_tests(named: &[User], rest: &[User]) -> String {
    let mut seen: HashSet<&str> = named.iter().map(|test| test.path.as_str()).collect();
    let mut folders: Vec<(&str, Vec<&str>)> = Vec::new();
    let (mut files, mut left_out) = (0, 0);
    for test in rest.iter().filter(|test| seen.insert(&test.path)) {
        if files == 40 {
            left_out += 1;
            continue;
        }
        files += 1;
        let at = test.path.rfind('/').map_or(0, |at| at + 1);
        let (folder, file) = test.path.split_at(at);
        match folders.iter_mut().find(|(name, _)| *name == folder) {
            Some((_, names)) => names.push(file),
            None => folders.push((folder, vec![file])),
        }
    }
    let mut text = format!("{} more tests", rest.len());
    if files == 0 {
        text.push_str(" in the same files");
        return text;
    }
    let folders: Vec<_> = folders
        .iter()
        .map(|(folder, names)| match names.as_slice() {
            [name] => format!("{folder}{name}"),
            names => format!("{folder} {}", names.join(", "))
                .trim_start()
                .to_owned(),
        })
        .collect();
    let _ = write!(text, ", also in {}", folders.join("; "));
    if left_out > 0 {
        let _ = write!(text, " and {}", more_files(left_out));
    }
    text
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

/// The words of a file's name, such as those of `SoftShadow.fx` or `bell-ring.ogg`, each with
/// what follows it, so that a search for `bell-ring` finds it too.
fn name_words(name: &str) -> Vec<String> {
    let mut before = ' ';
    let mut starts = Vec::new();
    for (at, c) in name.char_indices() {
        if c.is_alphanumeric()
            && (!before.is_alphanumeric() || (c.is_uppercase() && before.is_lowercase()))
        {
            starts.push(at);
        }
        before = c;
    }
    starts
        .into_iter()
        .map(|at| name[at..].to_lowercase())
        .collect()
}

/// The line of an outline with the most of these words, from just before the first of them.
fn outline_place(outline: &str, words: &[String]) -> Option<(usize, String)> {
    let mut best: Option<(usize, String)> = None;
    for line in outline.lines().skip(1) {
        let lower = line.to_lowercase();
        let found: Vec<usize> = words
            .iter()
            .filter_map(|word| lower.find(word.as_str()))
            .collect();
        let Some(&first) = found.iter().min() else {
            continue;
        };
        if best.as_ref().is_none_or(|(most, _)| found.len() > *most) {
            let skipped = lower[..first].chars().count().saturating_sub(40);
            let part: String = line.chars().skip(skipped).take(110).collect();
            best = Some((found.len(), part.trim().to_owned()));
        }
    }
    best
}

/// Whether a path is in an archive folder, which holds what no longer applies.
fn is_document(path: &str) -> bool {
    matches!(path.rsplit('.').next(), Some("md" | "rst" | "txt" | "adoc"))
}

/// Methods that give the same value, its copy or another view of the same elements.
const SAME: &[&str] = &[
    "clone",
    "cloned",
    "copied",
    "to_owned",
    "as_ref",
    "as_mut",
    "as_deref",
    "as_deref_mut",
    "by_ref",
    "iter",
    "iter_mut",
    "into_iter",
    "rev",
    "skip",
    "filter",
    "or_else",
    "to_vec",
    "slice",
    "sort",
    "AsEnumerable",
    "Concat",
    "DefaultIfEmpty",
    "Distinct",
    "DistinctBy",
    "Except",
    "FindAll",
    "Intersect",
    "Reverse",
    "Skip",
    "SkipWhile",
    "Take",
    "TakeLast",
    "TakeWhile",
    "ThenBy",
    "ThenByDescending",
    "ToHashSet",
    "Union",
    "Where",
    "OrderBy",
    "OrderByDescending",
    "ToList",
    "ToArray",
    "ToListAsync",
    "ConfigureAwait",
];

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

/// Methods that libraries have on many types. On an unknown value they are almost never ours.
const COMMON: &[&str] = &[
    "add",
    "all",
    "any",
    "append",
    "apply",
    "as_str",
    "ask",
    "bind",
    "body",
    "build",
    "call",
    "chars",
    "clear",
    "clone",
    "close",
    "collect",
    "connect",
    "contains",
    "copy",
    "count",
    "create",
    "data",
    "delete",
    "display",
    "end",
    "entry",
    "enumerate",
    "error",
    "execute",
    "exists",
    "extend",
    "fill",
    "filter",
    "find",
    "first",
    "flush",
    "format",
    "get",
    "has",
    "id",
    "index",
    "info",
    "insert",
    "into",
    "is_empty",
    "items",
    "iter",
    "join",
    "key",
    "keys",
    "kill",
    "label",
    "last",
    "len",
    "line",
    "lines",
    "load",
    "lock",
    "log",
    "map",
    "match",
    "max",
    "min",
    "name",
    "new",
    "next",
    "open",
    "parse",
    "path",
    "pop",
    "pos",
    "position",
    "push",
    "put",
    "query",
    "read",
    "recv",
    "remove",
    "render",
    "replace",
    "reset",
    "row",
    "run",
    "save",
    "scan",
    "search",
    "send",
    "set",
    "size",
    "sort",
    "source",
    "split",
    "start",
    "state",
    "status",
    "step",
    "stop",
    "strip",
    "submit",
    "take",
    "test",
    "text",
    "then",
    "to_string",
    "trim",
    "type",
    "update",
    "value",
    "values",
    "wait",
    "width",
    "write",
];

/// Types that are used as if they were what they contain.
const TRANSPARENT: &[&str] = &[
    "Box",
    "Rc",
    "Arc",
    "Ref",
    "RefMut",
    "MutexGuard",
    "Cow",
    "Pin",
    "LazyLock",
    "OnceLock",
    "Task",
    "ValueTask",
    "Nullable",
    "Lazy",
    "Promise",
    "Awaitable",
    "Awaited",
    "Readonly",
    "Partial",
    "Required",
    "Optional",
    "Annotated",
    "ClassVar",
    "Final",
];

/// A step of a value that calls something: `.Read<Order>()`, or `.TryGet#1` for its second
/// argument, which it gives a value.
struct Call<'a> {
    name: &'a str,
    /// The types that the call names.
    types: Vec<String>,
    out: Option<usize>,
}

impl<'a> Call<'a> {
    fn read(step: &'a str) -> Self {
        let step = step.trim_start_matches('.').trim_end_matches("()");
        let (step, out) = match step.rsplit_once('#') {
            Some((step, place)) => (step, place.parse().ok()),
            None => (step, None),
        };
        let (name, types) = step.split_once('<').map_or((step, ""), |(name, types)| {
            (name, types.strip_suffix('>').unwrap_or(types))
        });
        let types = split(types, ',')
            .into_iter()
            .filter(|text| !text.is_empty());
        Self {
            name,
            types: types.map(str::to_owned).collect(),
            out,
        }
    }

    /// The type that a definition's own type parameter stands for in this call.
    fn given(&self, symbol: &Symbol) -> Option<String> {
        if self.types.is_empty() || !symbol.is_function() {
            return None;
        }
        let (_, rest) = symbol.signature.split_once(&format!("{}<", symbol.name))?;
        let parameters = rest.split_once('>')?.0.split(',').map(str::trim);
        let result = match self.out {
            Some(place) => parameter(&symbol.signature, &symbol.name, place)?,
            None => last(&symbol.returns).to_owned(),
        };
        let result = result.trim_start_matches(RELATIVE).trim_end_matches('?');
        let place = parameters.into_iter().position(|name| name == result)?;
        self.types.get(place).cloned()
    }

    /// What a library's method gives that is asked for one type, as in `Read<Order>()`.
    fn asked(&self) -> Option<String> {
        let [asked] = &self.types[..] else {
            return None;
        };
        // Methods that set something up give what they are called on.
        let builds = ["Add", "Use", "Map", "With", "Configure", "Register"];
        if builds.iter().any(|start| self.name.starts_with(start)) {
            return None;
        }
        let several = matches!(self.name, "OfType" | "Cast" | "Empty");
        Some(if several {
            format!("IEnumerable<{asked}>")
        } else {
            asked.clone()
        })
    }
}

/// The type of a C# method's parameter, as its signature writes it.
fn parameter(signature: &str, name: &str, place: usize) -> Option<String> {
    let rest = &signature[signature
        .find(&format!("{name}("))
        .or_else(|| signature.find(&format!("{name}<")))?
        + name.len()..];
    let rest = &rest[rest.find('(')? + 1..];
    let mut depth = 1;
    let close = rest.find(|c: char| {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        depth == 0
    })?;
    let written = *split(&rest[..close], ',').get(place)?;
    let written = written.strip_prefix("out ").unwrap_or(written);
    let (kind, _) = written.split(" = ").next()?.rsplit_once(' ')?;
    Some(kind.trim().to_owned())
}

/// The type of a tuple's part: `Order` for the first of `(Order first, int count)`.
fn tuple_part(text: &str, place: usize) -> Option<String> {
    let inside = text
        .trim_end_matches('?')
        .strip_prefix('(')?
        .strip_suffix(')')?;
    let part = *split(inside, ',').get(place)?;
    let mut depth = 0;
    let named = part.rfind(|c: char| {
        depth += match c {
            '>' | ')' | ']' => 1,
            '<' | '(' | '[' => -1,
            _ => 0,
        };
        c == ' ' && depth == 0
    });
    Some(part[..named.unwrap_or(part.len())].to_owned())
}

/// A type from C# source text, whose names are to be looked up where it stands.
fn as_written(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for character in text.chars() {
        let word = character.is_alphanumeric() || character == '_';
        if word && !inside {
            out.push(RELATIVE);
        }
        inside = word || inside && character == '.';
        if character == '.' {
            out.push_str("::");
        } else {
            out.push(character);
        }
    }
    out
}

/// What an undefined name is: part of the language or a library, or something not understood.
fn unresolved(path: &str) -> Type {
    const KNOWN: &[&str] = &[
        "String", "Vec", "Option", "Result", "Array", "Map", "Set", "Date", "Error", "Promise",
    ];
    let own = ["crate::", "js::"]
        .iter()
        .any(|root| path.starts_with(root));
    let lowercase = path.starts_with(|first: char| !first.is_uppercase());
    if !own
        && (path.contains("::")
            || path.starts_with(RELATIVE)
            || KNOWN.contains(&path)
            || lowercase && !path.is_empty())
    {
        Type::External
    } else {
        Type::Unknown
    }
}

/// Whether C# methods are all of one type. If not, only their parameters tell which is called.
fn one_owner(methods: &[Symbol]) -> bool {
    let mut methods = methods
        .iter()
        .filter(|s| s.kind == "method" && s.path.ends_with(".cs"));
    let first = methods.next();
    first.is_none_or(|first| methods.all(|s| s.scope == first.scope))
}

/// Whether C# methods replace those of a base type.
fn overrides(methods: &[Symbol]) -> bool {
    let mut methods = methods.iter().filter(|s| s.path.ends_with(".cs"));
    methods.any(|s| s.signature.contains("override "))
}

/// Split at a character outside brackets.
fn split(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (index, character) in text.char_indices() {
        match character {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            _ if character == separator && depth == 0 => {
                parts.push(text[start..index].trim());
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

/// The name of a written type and its arguments. An array's argument is its element.
fn written_parts(text: &str) -> (String, Vec<String>) {
    let mut text = text.trim().trim_end_matches('?').trim();
    for _ in 0..8 {
        if let Some(element) = text.strip_suffix("[]") {
            return ("Array".into(), vec![element.to_owned()]);
        }
        if let Some(inner) = text.strip_prefix('[') {
            let inner = inner.trim_end_matches(']');
            return ("Array".into(), vec![split(inner, ';')[0].to_owned()]);
        }
        let Some((head, rest)) = text.split_once('<') else {
            return (text.to_owned(), Vec::new());
        };
        let arguments = split(rest.strip_suffix('>').unwrap_or(rest), ',');
        let name = last(head).trim_start_matches(RELATIVE);
        if !TRANSPARENT.contains(&name) {
            let arguments = arguments.into_iter().map(str::to_owned).collect();
            return (head.to_owned(), arguments);
        }
        text = arguments[0].trim_end_matches('?');
    }
    (text.to_owned(), Vec::new())
}

fn error(message: impl std::fmt::Display) -> String {
    format!("Code map: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    fn ask(root: &tempfile::TempDir, question: &str) -> String {
        command(root.path(), question).unwrap()
    }

    #[test]
    fn a_searched_name_lists_users_the_text_does_not_show() {
        let root = project(&[
            (
                "src/main.rs",
                "mod store;\nmod app;\nfn main() { app::run(); }\n",
            ),
            (
                "src/store.rs",
                "pub fn open_db() {}\n#[test]\nfn opens() { open_db(); }\n",
            ),
            (
                "src/app.rs",
                "use crate::store::open_db;\npub fn run() { open_db(); }\npub fn load() { crate::store::open_db(); }\n",
            ),
        ]);
        let cancel = AtomicBool::new(false);
        let users = direct_users(root.path(), "store::open_db", &cancel).unwrap();
        assert_eq!(
            users["used_directly_by"],
            json!(["app::load  src/app.rs:3", "app::run  src/app.rs:2"])
        );
        assert_eq!(users["tests"], 1);
        // Words and unknown names are left to the text search.
        assert!(direct_users(root.path(), "open the db", &cancel).is_none());
        assert!(direct_users(root.path(), "store::missing", &cancel).is_none());
    }

    #[test]
    fn rust_connections_cross_files_and_follow_edits() {
        let root = project(&[
            (
                "src/main.rs",
                "mod store;\nmod view;\npub use store::Store as Saved;\nfn main() { view::show(&Saved::open()); }\n",
            ),
            (
                "src/store.rs",
                "//! Keeps things.\npub struct Store { log: Log }\nimpl Store {\n    pub fn open() -> Self { todo!() }\n    pub fn save(&self) { self.log.write(); }\n}\nstruct Log;\nimpl Log { fn write(&self) {} }\n",
            ),
            (
                "src/view.rs",
                "use crate::Saved;\npub fn show(store: &Saved) { store.save(); }\n#[test]\nfn shows() { show(&Saved::open()); }\n#[cfg(test)]\nmod tests {\n    fn helper() { super::show(&crate::Saved::open()); }\n    #[test]\n    fn through_helper() { helper(); }\n}\n",
            ),
        ]);
        let answer = ask(&root, "explain Store::save");
        assert!(
            answer.contains("store::Log::write  src/store.rs:8"),
            "{answer}"
        );
        assert!(
            answer.contains("Used by (1):\n  view::show  src/view.rs:2"),
            "{answer}"
        );
        let answer = ask(&root, "explain Store");
        assert!(answer.contains("main  src/main.rs:4"), "{answer}");
        let answer = ask(&root, "explain method store::Store::save");
        assert!(answer.starts_with("method store::Store::save"), "{answer}");
        let answer = ask(&root, "find keeps");
        assert!(
            answer.contains("src/store.rs:1  //! Keeps things."),
            "{answer}"
        );
        let answer = ask(&root, "find write");
        assert!(
            answer.contains("method store::Log::write  src/store.rs:8"),
            "{answer}"
        );
        assert!(answer.contains("in store::Store::save:"), "{answer}");
        let answer = ask(&root, "path main Log::write");
        assert!(answer.contains("→ store::Log::write"), "{answer}");
        assert!(!answer.contains("possibly"), "{answer}");
        let answer = ask(&root, "impact Log::write");
        assert!(answer.contains("main  src/main.rs:4"), "{answer}");
        assert!(answer.contains("view::shows  src/view.rs:4"), "{answer}");
        assert!(answer.contains("view::tests::through_helper"), "{answer}");
        assert!(!answer.contains("view::tests::helper"), "{answer}");
        assert!(ask(&root, "overview").contains("src/store.rs (8) Keeps things."));
        // An edit by any program is in the next answer.
        std::fs::write(root.path().join("src/view.rs"), "pub fn show() {}\n").unwrap();
        let answer = ask(&root, "explain Store::save");
        assert!(answer.contains("No users found"), "{answer}");
        assert!(answer.contains("1 read again"), "{answer}");
    }

    #[test]
    fn find_keeps_strong_locations_despite_noise_and_allows_expansion() {
        let root = project(&[
            (
                "src/pay.py",
                "def schedule_overdue_payment(invoice):\n    return invoice.date\n",
            ),
            ("src/other.py", "def schedule_overdue_payment(): pass\n"),
            ("guide.md", "# Chargeback dispute window\n"),
        ]);
        let noise = (0..60)
            .map(|i| format!("def invoice_{i}(): pass\n"))
            .collect::<String>();
        std::fs::write(root.path().join("noise.py"), noise).unwrap();
        for i in 0..8 {
            ask(
                &root,
                &format!("learn Invoice colors {i} | Color example noise.py:1"),
            );
        }
        ask(
            &root,
            "learn overdue payment | Tested: schedule runs on the due date src/pay.py:2",
        );
        ask(&root, "overview");
        let short = ask(&root, "find invoice invoice overdue payment schedule");
        assert!(
            short
                .lines()
                .nth(1)
                .unwrap()
                .contains("schedule_overdue_payment"),
            "{short}"
        );
        assert!(
            short.contains("due date") && !short.contains("Color example"),
            "{short}"
        );
        assert_eq!(short, ask(&root, "find invoice overdue payment schedule"));
        let long = ask(&root, "find --more invoice overdue payment schedule");
        assert!(
            long.len() > short.len() && long.contains("Color example"),
            "{long}"
        );
        let exact = ask(&root, "find schedule_overdue_payment");
        assert!(
            exact.contains("src/other.py:1") && exact.contains("src/pay.py:1"),
            "{exact}"
        );
        assert!(ask(&root, "find chargeback dispute").contains("guide.md:1"));
        std::fs::write(
            root.path().join("src/pay.py"),
            "def schedule_overdue_payment(): pass",
        )
        .unwrap();
        assert!(ask(&root, "find overdue payment").contains("CHECK: src/pay.py:2"));
    }

    #[test]
    fn find_names_the_function_whose_code_uses_the_words_not_a_quote_or_comment() {
        let root = project(&[
            (
                "stock.py",
                "def allocate(warehouse, shipping):\n    stock = warehouse.available\n    return shipping.reserve(stock)\n\ndef describe():\n    # warehouse shipping notes\n    return \"warehouse shipping\"\n",
            ),
            ("labels.json", "[\"warehouse shipping\"]"),
        ]);
        let answer = ask(&root, "find warehouse stock shipping");
        let best = answer.lines().nth(1).unwrap_or_default();
        assert!(best.contains("::allocate  stock.py:1"), "{answer}");
        assert!(!answer.contains("fn stock::describe"), "{answer}");
    }

    #[test]
    fn batch_impact_keeps_targets_evidence_and_unresolved_names_separate() {
        let root = project(&[(
            "lib.rs",
            "fn one() {}\nfn two() {}\nfn both() { one(); two(); }\nfn just_one() { one(); }\n#[test] fn check() { both(); }\n",
        )]);
        ask(&root, "learn shared | Tested: one finding lib.rs:1-2");
        let answer = ask(&root, "impact [one, two, one, missing]");
        for row in [
            "[1, 2] lib::both  lib.rs:3",
            "[1] lib::just_one  lib.rs:4",
            "[1, 2] lib::check  lib.rs:5",
            "[3] missing",
            "#1 applies to [1, 2]",
        ] {
            assert!(answer.contains(row), "{answer}");
        }
        for item in ["one finding", "both  lib.rs:3", "check  lib.rs:5"] {
            assert_eq!(answer.matches(item).count(), 1, "{answer}");
        }
        assert_eq!(ask(&root, "impact one"), ask(&root, "impact [one, one]"));
        for invalid in ["[]", "[one,]", "[a,b,c,d,e,f,g,h,i]"] {
            assert!(command(root.path(), &format!("impact {invalid}")).is_err());
        }
        std::fs::write(
            root.path().join("lib.rs"),
            "fn one() {}\nfn two() { one(); }\nfn both() { two(); }\n",
        )
        .unwrap();
        let changed = ask(&root, "impact [one, two]");
        assert!(changed.contains("CHECK: lib.rs:1-2"), "{changed}");
        assert!(changed.contains("[2] lib::both  lib.rs:3"), "{changed}");
        assert!(
            changed.contains("Through those, 2 steps away (1):\n  [1] lib::both  lib.rs:3"),
            "{changed}"
        );
    }

    #[test]
    fn explain_takes_a_batch_and_other_operations_say_they_take_one_target() {
        let root = project(&[("lib.rs", "fn one() {}\nfn two() { one(); }\n")]);
        ask(&root, "learn shared | Tested: one finding lib.rs:1-2");
        let answer = ask(&root, "explain [one, two, one, missing]");
        // Each target once and in order, and a note about several of them once.
        let first = answer.find("[1] one\n").expect(&answer);
        let second = answer.find("[2] two\n").expect(&answer);
        let third = answer.find("[3] missing\n").expect(&answer);
        assert!(first < second && second < third, "{answer}");
        assert!(!answer.contains("[4]"), "{answer}");
        assert_eq!(answer.matches("one finding").count(), 1, "{answer}");
        assert_eq!(ask(&root, "explain one"), ask(&root, "explain [one]"));
        for invalid in ["[]", "[one,]", "[a,b,c,d,e,f,g,h,i]"] {
            assert!(command(root.path(), &format!("explain {invalid}")).is_err());
        }
        let cancel = AtomicBool::new(false);
        for operation in ["path", "overview", "duplicates"] {
            let error =
                query(root.path(), operation, "[one, two]", "", "test", &cancel).unwrap_err();
            assert_eq!(
                error,
                format!("{operation} takes one target; explain and impact take [A, B].")
            );
        }
    }

    #[test]
    fn production_checks_are_not_tests_and_reflection_remains_visible() {
        let root = project(&[
            ("Orders.cs", "class Orders { public void Submit() {} }"),
            (
                "HealthChecks/AvailabilityChecks.cs",
                "class AvailabilityChecks { public void Probe(Orders o) { o.Submit(); } }",
            ),
            (
                "ValidationChecks/Schema.cs",
                "class Schema { public void Match() { typeof(Orders).GetMethod(\"Submit\"); } }",
            ),
        ]);
        let answer = ask(&root, "impact Orders.Submit");
        assert!(
            answer.contains("Directly affected (1):\n  AvailabilityChecks::Probe"),
            "{answer}"
        );
        assert!(
            answer.contains("No tests found") && answer.contains("ValidationChecks/Schema.cs:1"),
            "{answer}"
        );
        assert!(
            answer.contains("Verify whether these are tests") && !answer.contains("test files: 0"),
            "{answer}"
        );
    }

    #[test]
    fn a_key_repeated_through_a_data_file_leaves_room_for_other_files() {
        let cards: String = (0..5).map(|_| "  {\"CardPicture\": \"\"},\n").collect();
        let root = project(&[
            (
                "World/Store.cs",
                "class Store\n{\n    public string CardPicture { get; set; }\n}\n",
            ),
            ("Data/Cards.json", &format!("[\n{cards}]\n")),
            ("docs/cards.md", "`CardPicture` names the picture.\n"),
        ]);
        let answer = ask(&root, "explain Store.CardPicture");
        assert!(
            answer.contains("Named where no compiler checks (6):"),
            "{answer}"
        );
        assert_eq!(answer.matches("Data/Cards.json:").count(), 3, "{answer}");
        assert!(
            answer.contains("docs/cards.md:1 in documentation:")
                && answer.contains("  … and 2 more, in 1 file"),
            "{answer}"
        );
        let answer = ask(&root, "impact Store.CardPicture");
        assert!(
            answer.contains("Named where no compiler checks: 2 more, in 1 file"),
            "{answer}"
        );
    }

    #[test]
    fn explain_leaves_out_what_cannot_call_a_rust_function() {
        let root = project(&[
            ("src/search.rs", "pub fn walk() {}\n"),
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
        ]);
        let answer = ask(&root, "explain search::walk");
        assert!(
            answer.contains("Named where no compiler checks (1):\n  ui/app.js:1 in a string:"),
            "{answer}"
        );
    }

    #[test]
    fn explain_and_impact_show_what_names_a_definition_where_no_compiler_checks() {
        let root = project(&[
            (
                "Game/Renderer.cs",
                "class Renderer\n{\n    private int _rippleVertices;\n    public Renderer(int segments) { _rippleVertices = segments * 2; }\n}\n",
            ),
            (
                "Game/Settings.cs",
                "class Settings\n{\n    public float RainDensity { get; set; }\n}\n",
            ),
            (
                "Game/Scene.cs",
                "class Scene\n{\n    float Density(Settings settings) => settings.RainDensity;\n}\n",
            ),
            (
                "Tools/Checks/Program.cs",
                "class Program\n{\n    static void Main() { var count = Reflect.Field<int>(new Renderer(4), \"_rippleVertices\"); }\n}\n",
            ),
            ("settings.json", "{\"RainDensity\": 0.6}\n"),
            (
                "docs/ARCHITECTURE.md",
                "`_rippleVertices` holds two vertices per segment.\n| RainDensity | streaks per pixel |\n",
            ),
            (
                "docs/archive/2025/ARCHITECTURE.md",
                "`_rippleVertices` held one vertex per segment.\n",
            ),
            ("scripts/plot.py", "print(settings.RainDensity)\n"),
            (
                "Game/OrderStore.cs",
                "partial class OrderStore { void Save() {} }\n",
            ),
            (
                "Game/OrderStore.Query.cs",
                "partial class OrderStore { void Find() {} }\n",
            ),
            ("docs/stores.md", "OrderStore keeps orders.\n"),
            (
                "Game/Level.cs",
                "class Level { public void LoadLevel() {} }\n",
            ),
            (
                "Tools/Editor.cs",
                "class Editor { public void LoadLevel() {} }\n",
            ),
            (
                "Game/Console.cs",
                "class Console { void Run(Level level) { Invoke(level, \"LoadLevel\"); } }\n",
            ),
            (
                "Game/Menu.cs",
                "class Menu { void Open(object screen) { Invoke(screen, \"LoadLevel\"); } }\n",
            ),
            (
                "docs/levels.md",
                "Call LoadLevel first.\n`Level.LoadLevel` reads the file.\n`Editor.LoadLevel` opens it.\n",
            ),
        ]);
        // A field that a check reads by reflection, and that a document describes. An archive
        // is history.
        let answer = ask(&root, "explain _rippleVertices");
        assert!(
            answer.contains("Named where no compiler checks (2):") && !answer.contains("archive"),
            "{answer}"
        );
        let string = answer
            .find("Tools/Checks/Program.cs:3 in a string:")
            .expect(&answer);
        let document = answer
            .find("docs/ARCHITECTURE.md:1 in documentation:")
            .expect(&answer);
        assert!(string < document, "{answer}");
        // Impact shows the string once, not again as a use by name, and still says that the
        // file may be a test.
        let answer = ask(&root, "impact _rippleVertices");
        assert!(
            answer.contains("Tools/Checks/Program.cs:3 in a string:")
                && !answer.contains("Possible uses by name"),
            "{answer}"
        );
        assert!(answer.contains("Name matches in 1 file(s)"), "{answer}");
        // A setting that data holds, a script in another language reads and a table names.
        let answer = ask(&root, "impact RainDensity");
        for expected in [
            "Scene::Density",
            "scripts/plot.py:1 code: print(settings.RainDensity)",
            "settings.json:1 in data:",
            "docs/ARCHITECTURE.md:2 in documentation:",
        ] {
            assert!(answer.contains(expected), "{answer}");
        }
        // The parts of one type are one definition.
        let answer = ask(&root, "explain OrderStore");
        assert!(
            answer.contains("Named where no compiler checks (1):\n  docs/stores.md:1"),
            "{answer}"
        );
        // Where other files define the name too, only strings count, in files that name the
        // definition's type, and they may still mean the other one. A line that writes the
        // type before the name means this one.
        let answer = ask(&root, "explain Level.LoadLevel");
        assert!(
            answer.contains(
                "Named where no compiler checks (2):\n  Game/Console.cs:1 in a string:"
            ) && answer.contains(
                "  docs/levels.md:2 in documentation: `Level.LoadLevel` reads the file.\n  Other files define LoadLevel too, so a string may mean theirs."
            ),
            "{answer}"
        );
        assert!(
            !answer.contains("Game/Menu.cs")
                && !answer.contains("docs/levels.md:1")
                && !answer.contains("docs/levels.md:3"),
            "{answer}"
        );
        // Without a string among the places, none may mean the other definition.
        let answer = ask(&root, "explain Editor.LoadLevel");
        assert!(
            answer.contains(
                "Named where no compiler checks (1):\n  docs/levels.md:3 in documentation:"
            ) && !answer.contains("Other files define"),
            "{answer}"
        );
    }

    #[test]
    fn duplicates_follow_renames_but_keep_operators_literals_and_calls() {
        let root = project(&[
            (
                "cart.rs",
                "fn price(units:i32,rate:i32)->i32 { let cost = units * rate; cost + fee(4) }",
            ),
            (
                "invoice.rs",
                "fn amount(n:i32,r:i32)->i32 { /* migrated */ let total=n*r; total+fee(4) }",
            ),
            (
                "other.rs",
                "fn adjusted(n:i32,r:i32)->i32 { let total=n*r; total+fee(5) }\nfn tax(n:i32,r:i32)->i32 { let total=n*r; total+levy(4) }\nfn credit(n:i32,r:i32)->i32 { let total=n*r; total-fee(4) }",
            ),
            (
                "tests/copy.rs",
                "fn ignored(n:i32,r:i32)->i32 { let total=n*r; total+fee(4) }",
            ),
        ]);
        let answer = ask(&root, "duplicates price");
        assert!(
            answer.contains("cart.rs:1") && answer.contains("invoice.rs:1"),
            "{answer}"
        );
        assert!(
            !answer.contains("other.rs") && !answer.contains("copy.rs"),
            "{answer}"
        );
        std::fs::write(root.path().join("invoice.rs"), "fn amount() {}").unwrap();
        assert!(ask(&root, "duplicates").contains("No matching"));
    }

    #[test]
    fn csharp_constructor_impact_includes_typed_new_and_possible_reflection() {
        let large = format!(
            "//{}\npartial class World {{ public bool IsResting() => true; }}",
            " ".repeat(530_000)
        );
        let root = project(&[
            ("World/Large.cs", &large),
            (
                "World/Route.cs",
                "partial class World {\n private class Query {\n public Query(World world) {}\n public Query Reset() => this;\n }\n Query FindRoute() => new Query(this);\n Query Short() => new(this);\n void Local() { Query q = new(this); }\n}",
            ),
            (
                "Tools/Tests/Route.cs",
                "class Check { void Verify() { typeof(World).GetNestedType(\"Query\"); } }",
            ),
            ("notes.txt", "UnresolvedName"),
        ]);
        let answer = ask(&root, "impact World/Route.cs:3");
        for expected in [
            "FindRoute",
            "Short",
            "Local",
            "test files: 1",
            "Tools/Tests/Route.cs:1",
        ] {
            assert!(answer.contains(expected), "{answer}");
        }
        assert!(!answer.contains("Reset"), "{answer}");
        let by_name = ask(&root, "impact Query");
        assert!(by_name.contains("FindRoute"), "{by_name}");
        let answer = ask(&root, "impact IsResting");
        assert!(answer.contains("World/Large.cs:2"), "{answer}");
        let answer = ask(&root, "impact UnresolvedName");
        assert!(answer.contains("notes.txt:1"), "{answer}");
    }

    #[test]
    fn csharp_connections_follow_namespaces_bases_and_interfaces() {
        let root = project(&[
            (
                "Data/Store.cs",
                "namespace Shop.Data;\npublic interface IStore { void Save(); }\npublic abstract class Base { protected void Note() {} }\npublic partial class Store : Base {}\n",
            ),
            (
                "Data/Store.Actions.cs",
                "namespace Shop.Data;\npublic partial class Store : IStore {\n  public void Save() { Note(); }\n}\n",
            ),
            (
                "Orders/Service.cs",
                "using Shop.Data;\nnamespace Shop.Orders;\npublic class Service {\n  private readonly IStore _store;\n  private Store Own { get; } = new();\n  public void Place() { _store.Save(); }\n  public void Place(int count) { Note(); }
  void Note() {}  public void Direct() { Own.Save(); }\n}\n",
            ),
            (
                "Orders/Other.cs",
                "namespace Shop.Orders { class Other { void Go(Service service) => service.Place(); } }\n",
            ),
        ]);
        let answer = ask(&root, "explain Store.Save");
        assert!(answer.contains("Shop::Data::Base::Note"), "{answer}");
        assert!(
            answer.contains("Used by (1):\n  Shop::Orders::Service::Direct"),
            "{answer}"
        );
        assert!(
            answer.contains("Possibly used by (1):\n  Shop::Orders::Service::Place"),
            "{answer}"
        );
        let answer = ask(&root, "explain Service.Place");
        assert!(answer.contains("Shop::Orders::Other::Go"), "{answer}");
        // Overloads are answered for together.
        assert!(answer.contains("public void Place(int count)"), "{answer}");
        assert!(answer.contains("Shop::Orders::Service::Note"), "{answer}");
    }

    #[test]
    fn csharp_is_followed_as_its_compiler_reads_it() {
        // Each found with tests/csharp_accuracy.py.
        let root = project(&[
            // Another program of the same repository, with a type of the same name.
            ("Away/Usings.cs", "global using Away.Money;"),
            ("Away/Coin.cs", "namespace Away.Money; public class Coin { }"),
            ("Bank/Usings.cs", "global using Shop;"),
            (
                "Bank/Vault.cs",
                "namespace Bank; class Vault { void Add(Coin coin) {} }",
            ),
            (
                "Bank/Teller.cs",
                "using Shop; namespace Bank; class Teller { void Give(Coin coin) {} }",
            ),
            (
                "Shop/Coin.cs",
                "\u{feff}// Notice
namespace Shop;
public enum Metal { Gold, Iron }
public class Coin {
    public Metal Metal { get; set; }
    public int Worth;
    public Coin Twin() => new(Worth);
    public Coin(int worth) { Worth = worth; }
}
public static class Coins {
    public static readonly Counter<int> Minted = Meter.Create<int>();
    public static int Weigh(this Metal metal) => 3;
    public static Coin Polish(this Coin coin) => coin;
    public static void Weigh(this Stranger stranger) {}
}",
            ),
            (
                "Shop/Till.cs",
                "namespace Shop;
public class Drawer { public void Open() {} public Coin Coin { get; } }
public partial class Till {
    private Coin _last;
    private bool _locked;
    private List<Coin> _coins;
    private Drawer _drawer = new Drawer();
    void Shut(bool now) { if (now) _drawer.Open(); }
    void Lock() { if (_last.Worth > 1) { } else if (!_locked) _last.Twin(); }
    void Take(Coin coin) { Metal metal = coin.Metal; Show(coin.Metal.Weigh()); }
    void Test(object thing) { if (thing is not Coin coin) return; coin.Twin(); }
    void Mint() { Coins.Minted.Add(1); }
    void Own() { var coin = _last ?? Coins.Missing; coin.Twin(); }
    void Fill() { _last = new(3); }
    void Rich() { Show(_coins.Where(coin => coin.Worth > 3).Select(kept => kept.Twin())); }
    void Shine(Drawer drawer) { drawer.Coin.Polish().Twin(); }
    void Pair() { (Coin first, Coin second) both = Two(); both.first.Twin(); }
    Coin Either(bool now) { return now ? _last : _spare; }
    void Show(object what) {}
    private Coin _spare;
}",
            ),
            (
                "Shop/Till.Rest.cs",
                "namespace Shop;
public partial class Till { void Later() { _drawer.Coin.Twin(); } }",
            ),
            (
                "Shop/Walk.cs",
                "namespace Shop;
public abstract class Walker { public void Visit(object any) {} protected abstract void Visit(Coin coin); }
public class Counting : Walker { protected override void Visit(Coin coin) {} void Go() { Visit(3); } }",
            ),
            (
                "Shop/Purse.cs",
                "namespace Shop;
public sealed class Coins2 : IReadOnlyList<Coin> { public int Size; }
public class Purse {
    public Coins2 All => null;
    private Dictionary<string, Drawer> _drawers;
    private int _wide;
    public int Worth;
    private const int Heavy = 3;
    void Each() { foreach (var kept in All.Where(kept => kept.Worth > 1).ToList()) kept.Twin(); }
    void At() { All[0].Twin(); Show(All.Size); }
    void Pairs() { foreach (var (name, drawer) in _drawers) drawer.Open(); }
    void Out(string key) { if (_drawers.TryGetValue(key, out var drawer)) drawer.Open(); }
    bool Pick(int at, out Coin? coin) { coin = null; return false; }
    void Picked() { if (!Pick(1, out var found)) return; found.Twin(); }
    void Read(Reader reader) { var coin = reader.Read<Coin>(\"x\"); coin.Twin(); }
    void Load() { var coin = Json.Load<Coin>(\"x\"); coin.Twin(); }
    T Make<T>() => default;
    void Made() { var coin = Make<Coin>(); coin.Twin(); }
    (Coin, Drawer) Both() => default;
    void Split() { var (coin, drawer) = Both(); coin.Twin(); drawer.Open(); }
    int Wide(Drawer drawer) { return Sum(drawer.Coin.Worth * _wide, 2); }
    string Named(int size) => size switch { Heavy => \"heavy\", _ => \"light\" };
    void Change(Coin coin) { var other = coin with { Worth = 4 }; other.Twin(); }
    void Give() { Take(new() { Worth = 2 }); }
}",
            ),
        ]);
        let cancel = AtomicBool::new(false);
        let index = project_search::sync(root.path(), &cancel).unwrap();
        let map = Map::new(&index, &cancel).unwrap();
        let mut wrong = Vec::new();
        for (function, expected) in [
            ("Vault::Add", vec!["Coin"]),
            ("Teller::Give", vec!["Coin"]),
            ("Till::Shut", vec!["Drawer::Open", "Till::_drawer"]),
            (
                "Till::Lock",
                vec!["Coin::Twin", "Coin::Worth", "Till::_last", "Till::_locked"],
            ),
            (
                "Till::Take",
                vec!["Coin", "Coin::Metal", "Coins::Weigh", "Metal", "Till::Show"],
            ),
            ("Till::Test", vec!["Coin", "Coin::Twin"]),
            ("Till::Mint", vec!["Coins::Minted"]),
            ("Till::Own", vec!["Coin::Twin", "Till::_last"]),
            ("Till::Fill", vec!["Coin", "Coin::Coin", "Till::_last"]),
            (
                "Till::Rich",
                vec!["Coin::Twin", "Coin::Worth", "Till::Show", "Till::_coins"],
            ),
            (
                "Till::Shine",
                vec!["Coin::Twin", "Coins::Polish", "Drawer", "Drawer::Coin"],
            ),
            (
                "Till::Later",
                vec!["Coin::Twin", "Drawer::Coin", "Till::_drawer"],
            ),
            ("Till::Either", vec!["Coin", "Till::_last", "Till::_spare"]),
            // A collection of the project's own has the items that its base names.
            (
                "Purse::Each",
                vec!["Coin::Twin", "Coin::Worth", "Purse::All"],
            ),
            (
                "Purse::At",
                vec!["Coin::Twin", "Coins2::Size", "Purse::All"],
            ),
            ("Purse::Pairs", vec!["Drawer::Open", "Purse::_drawers"]),
            ("Purse::Out", vec!["Drawer::Open", "Purse::_drawers"]),
            ("Purse::Picked", vec!["Coin::Twin", "Purse::Pick"]),
            // A library's generic method usually gives what it is asked for.
            ("Purse::Read", vec!["Coin", "Coin::Twin"]),
            ("Purse::Load", vec!["Coin", "Coin::Twin"]),
            ("Purse::Made", vec!["Coin", "Coin::Twin", "Purse::Make"]),
            (
                "Purse::Split",
                vec!["Coin::Twin", "Drawer::Open", "Purse::Both"],
            ),
            (
                "Purse::Wide",
                vec!["Coin::Worth", "Drawer", "Drawer::Coin", "Purse::_wide"],
            ),
            ("Purse::Named", vec!["Purse::Heavy"]),
            ("Purse::Change", vec!["Coin", "Coin::Twin", "Coin::Worth"]),
            // Not `Purse::Worth`: which type is made takes a compiler here.
            ("Purse::Give", vec![]),
            // Which overload is called takes a compiler, so neither is certain.
            ("Counting::Go", vec![]),
            ("Coin::Twin", vec!["Coin", "Coin::Coin", "Coin::Worth"]),
        ] {
            let mut found: Vec<_> = map
                .find(function)
                .unwrap()
                .iter()
                .flat_map(|symbol| map.uses(symbol).unwrap())
                .filter(|(_, _, sure)| *sure)
                .map(|(used, ..)| used.label().replace("Shop::", ""))
                .collect();
            found.sort();
            found.dedup();
            if found != expected {
                wrong.push(format!("{function}\n  {found:?}\n  {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        for method in ["Counting.Visit", "Walker.Visit"] {
            let answer = ask(&root, &format!("explain {method}"));
            assert!(
                answer.contains("Possibly used by (1):\n  Shop::Counting::Go"),
                "{answer}"
            );
        }
        // A field in the middle of a path has its user, too.
        assert!(ask(&root, "explain Till._drawer").contains("Shop::Till::Later"));
    }

    #[test]
    fn script_and_python_connections_follow_imports() {
        let root = project(&[
            (
                "web/store.ts",
                "export default class Store { save() {} }\nexport function open(): Store { return new Store() }\n",
            ),
            ("web/index.ts", "export { open as start } from './store'\n"),
            (
                "web/app.tsx",
                "import { start } from '.'\nimport Keeper from './store'\nexport const run = () => { start().save() }\nconst other = (keeper: Keeper) => keeper.save()\n",
            ),
            (
                "app/store.py",
                "class Base:\n    def save(self): pass\n    def archive(self): pass\nclass Store(Base): pass\n",
            ),
            (
                "app/main.py",
                "from store import Store\ndef run():\n    store = Store()\n    store.save()\ndef guess(store):\n    store.save()\n    store.archive()\n",
            ),
        ]);
        let answer = ask(&root, "explain web/store.ts:1");
        assert!(answer.contains("save"), "{answer}");
        let answer = ask(&root, "explain store.Store.save");
        assert!(answer.contains("web::app::run  web/app.tsx:3"), "{answer}");
        assert!(
            answer.contains("web::app::other  web/app.tsx:4"),
            "{answer}"
        );
        let answer = ask(&root, "explain Base.save");
        assert!(
            answer.contains("Used by (1):\n  app::main::run"),
            "{answer}"
        );
        assert!(!answer.contains("guess"), "{answer}");
        let answer = ask(&root, "explain Base.archive");
        assert!(
            answer.contains("Possibly used by (1):\n  app::main::guess"),
            "{answer}"
        );
    }

    #[test]
    fn php_namespaces_and_wordpress_hooks_connect_files() {
        let root = project(&[
            (
                "src/Store/Orders.php",
                "<?php\nnamespace Shop\\Store;\n\nclass Orders\n{\n    public function find(int $id): Order { return new Order(); }\n}\n",
            ),
            (
                "src/Store/Order.php",
                "<?php\nnamespace Shop\\Store;\n\nclass Order\n{\n    public function close(): void {}\n}\n",
            ),
            (
                "src/Mail/Sender.php",
                "<?php\nnamespace Shop\\Mail;\n\nuse Shop\\Store\\Orders;\n\nclass Sender\n{\n    private Orders $orders;\n\n    public function register(): void\n    {\n        add_action('save_post', [$this, 'on_save']);\n    }\n\n    public function on_save(int $id): void\n    {\n        $this->orders->find($id)->close();\n    }\n}\n",
            ),
            (
                "theme/functions.php",
                "<?php\nadd_filter('the_title', 'shop_title');\n\nfunction shop_title($title)\n{\n    return shop_clean($title);\n}\n",
            ),
            (
                "theme/helpers.php",
                "<?php\nfunction shop_clean($text) { return trim($text); }\n",
            ),
            (
                "wp-includes/post.php",
                "<?php\nfunction wp_insert_post($post)\n{\n    do_action('save_post', $post);\n}\n",
            ),
        ]);
        let answer = ask(&root, "explain Order.close");
        assert!(answer.contains("Shop::Mail::Sender::on_save"), "{answer}");
        let answer = ask(&root, "explain shop_clean");
        assert!(
            answer.contains("shop_title  theme/functions.php:6"),
            "{answer}"
        );
        let answer = ask(&root, "explain hook save_post");
        assert!(answer.contains("on_save"), "{answer}");
        assert!(answer.contains("wp_insert_post"), "{answer}");
        let answer = ask(&root, "impact Sender.on_save");
        assert!(answer.contains("wp_insert_post"), "{answer}");
        let answer = ask(&root, "explain shop_title");
        assert!(answer.contains("the_title"), "{answer}");
    }

    #[test]
    fn the_memory_map_shows_files_their_uses_and_learned_facts() {
        let root = project(&[
            (
                "src/main.rs",
                "mod store;\nmod shop;\nfn main() { shop::buy(); }\n",
            ),
            ("src/store.rs", "/// Keeps orders.\npub fn save() {}\n"),
            (
                "src/shop.rs",
                "use crate::store::save;\npub fn buy() {\n    save();\n}\n",
            ),
        ]);
        ask(
            &root,
            "learn orders | Orders are kept by save in src/store.rs:2.",
        );
        let graph = graph(root.path(), &AtomicBool::new(false)).unwrap();
        let paths: Vec<&str> = graph.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["src/main.rs", "src/shop.rs", "src/store.rs"]);
        assert_eq!(graph.uses, [(0, 1), (1, 2)]);
        assert_eq!(graph.facts.len(), 1);
        assert_eq!(graph.facts[0].subject, "orders");
        assert_eq!(graph.facts[0].files, [2]);
        assert!(!graph.facts[0].changed);
        assert_eq!(graph.left_out, 0);
    }

    #[test]
    fn feedback_about_siecode_is_kept_for_the_user() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("lib.rs"), "pub fn save() {}\n").unwrap();
        let answer = command(
            root.path(),
            "feedback find | The answer listed 87 definitions; the one I needed was 11th.",
        )
        .unwrap();
        assert!(answer.starts_with("Kept in"), "{answer}");
        assert!(command(root.path(), "feedback find").is_err());
        let kept = std::fs::read_to_string(root.path().join(crate::memory::FEEDBACK)).unwrap();
        assert!(kept.starts_with("## "), "{kept}");
        assert!(
            kept.contains(" command line: find\n\nThe answer listed 87 definitions"),
            "{kept}"
        );
    }

    #[test]
    fn learned_facts_come_back_with_the_code_they_cite() {
        let root = project(&[(
            "theme/functions.php",
            "<?php\nfunction shop_title($title)\n{\n    return get_option('shop_title_suffix') . $title;\n}\n",
        )]);
        let cancel = AtomicBool::new(false);
        let learned = query(
            root.path(),
            "learn",
            "title suffix",
            "The suffix is the option shop_title_suffix, set in Settings > Shop (theme/functions.php:4).",
            "codex",
            &cancel,
        )
        .unwrap();
        assert_eq!(learned, "Learned #1, with evidence theme/functions.php:4.");
        let answer = ask(&root, "explain shop_title");
        assert!(
            answer.starts_with("Learned (1):\n  #1 title suffix: The suffix is the option"),
            "{answer}"
        );
        assert!(
            answer.contains("[cited lines unchanged; basis unspecified; codex, "),
            "{answer}"
        );
        assert!(
            answer.contains("fn shop_title  theme/functions.php:2-5"),
            "{answer}"
        );
        let answer = ask(&root, "find suffix settings");
        assert!(answer.contains("Learned (1):"), "{answer}");
        let path = root.path().join("theme/functions.php");
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("shop_title_suffix", "shop_suffix");
        std::fs::write(&path, text).unwrap();
        let answer = ask(&root, "explain theme/functions.php");
        assert!(
            answer.contains("CHECK: theme/functions.php:4 changed since"),
            "{answer}"
        );
        assert!(ask(&root, "impact shop_title").starts_with("Learned (1):"));
        assert_eq!(
            ask(&root, "forget 1 | the option was renamed"),
            "Forgot #1."
        );
        assert!(!ask(&root, "explain shop_title").contains("Learned"));
    }

    #[test]
    fn agents_are_told_what_the_map_does_not_read() {
        let root = project(&[("src/main.rs", "fn main() {}\n")]);
        assert_eq!(coverage(root.path()), "");
        std::fs::write(root.path().join("site.css"), "body {}").unwrap();
        std::fs::write(root.path().join("page.css"), "p {}").unwrap();
        std::fs::write(root.path().join("notes.md"), "# Notes").unwrap();
        let told = coverage(root.path());
        assert!(
            told.contains("understand 1 of this project's 4 text files"),
            "{told}"
        );
        assert!(told.contains("(.css 2, .md 1)"), "{told}");
    }

    #[test]
    fn the_right_name_under_a_wrong_type_is_answered_and_said() {
        let root = project(&[
            (
                "src/main.rs",
                "mod index;\nmod other;\nfn main() { index::refresh(); }\n",
            ),
            ("src/index.rs", "pub fn refresh() {}\npub fn close() {}\n"),
            (
                "src/other.rs",
                "pub fn close() {}\nfn note() { /* refresh */ }\n",
            ),
        ]);
        let answer = ask(&root, "explain other::refresh");
        assert!(
            answer.starts_with(
                "Nothing is called other::refresh. This is the only definition named refresh:\n\n\
                 fn index::refresh  src/index.rs:1"
            ),
            "{answer}"
        );
        assert!(answer.contains("Used by (1):\n  main"), "{answer}");
        let answer = ask(&root, "impact Other.refresh");
        assert!(
            answer.contains("Directly affected (1):\n  main"),
            "{answer}"
        );
        let several = ask(&root, "explain main::close");
        assert!(
            several.starts_with("Nothing is called main::close. 2 definitions match close."),
            "{several}"
        );
        let similar = ask(&root, "explain refres");
        assert!(
            similar.contains("Similar names:\n  fn index::refresh"),
            "{similar}"
        );
    }

    #[test]
    fn a_large_project_is_shown_as_its_folders_in_two_levels() {
        let mut files = vec![
            (
                "app/Main.cs".to_owned(),
                "class Main { Warehouse.Order order; Invoice invoice; }".to_owned(),
            ),
            (
                "app/ui/Panel.cs".into(),
                "namespace Ui { class Panel { Warehouse.Order order; } class Local {} }".into(),
            ),
            (
                "warehouse/Order.cs".into(),
                "namespace Warehouse { public partial class Order { } }".into(),
            ),
            (
                "warehouse/OrderParts.cs".into(),
                "namespace Warehouse { public partial class Order { } }".into(),
            ),
            (
                "warehouse/sales/Invoice.cs".into(),
                "namespace Warehouse { public class Invoice { Order order; } }".into(),
            ),
            (
                "warehouse/returns/Refund.cs".into(),
                "namespace Warehouse { public class Refund { Invoice invoice; } }".into(),
            ),
            (
                "old/archive/Order.cs".into(),
                "namespace Old { class Order { Invoice invoice; } class Twice { } }".into(),
            ),
            ("art/ship.svg".into(), "<svg></svg>".into()),
            ("notes.md".into(), "# Notes".into()),
        ];
        for at in 0..60 {
            files.push((
                format!("tests/more/Check{at}.cs"),
                format!("class Check{at} {{ Warehouse.Refund refund; }}"),
            ));
        }
        let files: Vec<_> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let root = project(&files);
        let answer = ask(&root, "overview");
        let expected = "\
app/  2 files, 2 lines; uses warehouse
  files: Main.cs (1)
  app/ui/  1 files, 1 lines; uses warehouse
old/ (archive)  1 files, 1 lines
tests/ (tests)  60 files, 60 lines
warehouse/  4 files, 4 lines: Order, Invoice
  files: Order.cs (1), OrderParts.cs (1)
  warehouse/returns/  1 files, 1 lines; uses warehouse/sales
  warehouse/sales/  1 files, 1 lines: Invoice; uses warehouse
Without code: art/ (1)
Files directly here (1): notes.md
";
        assert!(answer.contains(expected), "{answer}");
    }

    #[test]
    fn impact_names_the_nearest_tests_first_and_groups_many_users_by_file() {
        let mut far = String::from("use crate::core::step;\npub fn near() { step(); }\n");
        let mut tests = String::from("use crate::far::*;\n");
        for at in 0..30 {
            far.push_str(&format!("pub fn far_{at}() {{ near(); }}\n"));
            tests.push_str(&format!("#[test]\nfn a_far_{at}() {{ far_{at}(); }}\n"));
        }
        let root = project(&[
            (
                "src/main.rs",
                "mod core;\nmod far;\nmod a_tests;\nfn main() {}\n",
            ),
            (
                "src/core.rs",
                "pub fn step() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn z_direct() { super::step(); }\n}\n",
            ),
            ("src/far.rs", &far),
            ("src/a_tests.rs", &tests),
        ]);
        let answer = ask(&root, "impact core::step");
        let tests = answer.split_once("Tests that reach it (20):\n").unwrap().1;
        assert!(tests.starts_with("  core::tests::z_direct"), "{answer}");
        assert!(
            answer.contains("11 more tests in the same files\n"),
            "{answer}"
        );
        assert!(
            answer.contains(
                "Through those, 2 steps away (30, by file):\n  src/far.rs  far_0:3, far_1:4, "
            ),
            "{answer}"
        );
        assert!(answer.contains(" and 25 more\n"), "{answer}");
    }

    #[test]
    fn the_files_of_tests_that_are_not_listed_are_named() {
        let mut files = vec![
            (
                "src/main.rs".to_owned(),
                "mod core;\nfn main() {}\n".to_owned(),
            ),
            ("src/core.rs".to_owned(), "pub fn step() {}\n".to_owned()),
        ];
        let test =
            |name: &str| format!("use crate::core::step;\n#[test]\nfn {name}() {{ step(); }}\n");
        for at in 10..33 {
            files.push((format!("src/checks/t{at}.rs"), test(&format!("t{at}"))));
        }
        files.push(("src/z.rs".into(), test("z")));
        let answer = |files: &[(String, String)]| {
            let files: Vec<_> = files
                .iter()
                .map(|(a, b)| (a.as_str(), b.as_str()))
                .collect();
            ask(&project(&files), "impact core::step")
        };
        let many = answer(&files);
        assert!(many.contains("Tests that reach it (20):"), "{many}");
        assert!(
            many.contains("  4 more tests, also in src/checks/ t30.rs, t31.rs, t32.rs; src/z.rs\n"),
            "{many}"
        );
        // At most 40 files are named.
        for at in 33..70 {
            files.push((format!("src/checks/t{at}.rs"), test(&format!("t{at}"))));
        }
        let more = answer(&files);
        assert!(
            more.contains("  41 more tests, also in src/checks/ t30.rs, "),
            "{more}"
        );
        assert!(more.contains(" and 1 more file\n"), "{more}");
    }

    #[test]
    fn a_test_that_its_own_program_calls_is_a_test_and_not_a_helper() {
        let root = project(&[
            (
                "Shop/Till.cs",
                "class Till { public void Open() { Turn(); } void Turn() { Unlock(); } void Unlock() { Key(); } void Key() {} }",
            ),
            (
                "Checks/OpenTests.cs",
                "static class OpenTests { public static void Run() { Till till = Make(); till.Open(); } static Till Make() => new Till(); }",
            ),
            (
                "Checks/KeyTests.cs",
                "static class KeyTests { public static void Run() { Ready(new Till()); } static void Ready(Till till) { till.Open(); } }",
            ),
            ("Checks/Program.cs", "OpenTests.Run();\nKeyTests.Run();\n"),
            (
                "More/MainTests.cs",
                "static class MainTests { static void Main() { Opens(); } static void Opens() { new Till().Open(); } }",
            ),
        ]);
        // Its helper leads on to the test that calls it.
        let near = ask(&root, "impact Till.Open");
        assert!(near.contains("Tests that reach it (3):"), "{near}");
        for test in ["OpenTests::Run", "KeyTests::Run", "MainTests::Opens"] {
            assert!(near.contains(&format!("  {test}  ")), "{near}");
        }
        // At the last step the helper itself is what is known.
        let far = ask(&root, "impact Till.Key");
        assert!(!far.contains("No tests found"), "{far}");
        for test in ["OpenTests::Run", "KeyTests::Ready", "MainTests::Opens"] {
            assert!(far.contains(&format!("  {test}  ")), "{far}");
        }
    }

    #[test]
    fn each_of_several_targets_is_told_as_much_as_alone() {
        let mut files = vec![(
            "src/main.rs".to_owned(),
            "mod core;\nfn main() {}\n".to_owned(),
        )];
        files.push((
            "src/core.rs".into(),
            "pub fn first() {}\npub fn second() {}\n".into(),
        ));
        for (name, group) in [("first", "a"), ("second", "b")] {
            // Two in each of 20 files, which is more than are named one by one.
            for at in 0..20 {
                files.push((
                    format!("src/{group}{at:02}.rs"),
                    format!(
                        "use crate::core::{name};\npub fn one() {{ {name}(); }}\npub fn two() {{ {name}(); }}\n"
                    ),
                ));
            }
        }
        let files: Vec<_> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let root = project(&files);
        // The rows of one target, by its number in a batch.
        let direct = |answer: &str, number: &str| -> Vec<String> {
            let rows = answer.split_once(", by file):\n").unwrap().1.lines();
            rows.take_while(|line| line.starts_with("  "))
                .filter_map(|line| match line.trim().split_once("] ") {
                    Some((numbers, row)) => numbers.contains(number).then_some(row),
                    None => Some(line.trim()),
                })
                .map(str::to_owned)
                .collect()
        };
        let both = ask(&root, "impact [core::first, core::second]");
        assert!(both.contains("Directly affected (80, by file):"), "{both}");
        for (number, name) in [("1", "core::first"), ("2", "core::second")] {
            let alone = direct(&ask(&root, &format!("impact {name}")), "");
            assert_eq!(alone.len(), 16, "{alone:?}");
            assert_eq!(alone[15], "… and 5 more files");
            assert_eq!(direct(&both, number), alone, "{both}");
        }
        assert!(both.contains("  [1, 2] … and 5 more files\n"), "{both}");
    }

    #[test]
    fn a_copy_in_a_scratch_folder_does_not_pass_for_the_definition() {
        let cart = "class Cart {\n    void Total() {}\n    void Run() { Total(); }\n}\n";
        let root = project(&[(".tmp/Cart.before.cs", cart), ("Cart.cs", cart)]);
        project_search::tests::track(root.path(), &["Cart.cs"]);
        for operation in ["explain", "impact"] {
            let answer = ask(&root, &format!("{operation} Cart.Total"));
            assert!(answer.contains("Cart.cs:2"), "{answer}");
            assert!(!answer.contains(".tmp"), "{answer}");
        }
        let found = ask(&root, "find total");
        let own = found.find("  Cart.cs:3").unwrap();
        assert!(own < found.find(".tmp/Cart.before.cs").unwrap(), "{found}");
        let copy = ask(&root, "overview .tmp/Cart.before.cs");
        assert!(copy.contains("searched only as text"), "{copy}");
    }

    #[test]
    fn unread_scratch_is_named_by_the_overview_and_not_as_missing_code() {
        let root = project(&[("src/main.rs", "fn main() {}\n")]);
        project_search::tests::track(root.path(), &["src"]);
        std::fs::create_dir(root.path().join("temp")).unwrap();
        // More text than scratch may take, in files that would each be read whole.
        let filler = "// zebra\n".repeat(110_000);
        for at in 0..9 {
            std::fs::write(root.path().join(format!("temp/{at}.rs")), &filler).unwrap();
        }
        let overview = ask(&root, "overview");
        assert!(
            overview.contains(
                "past the 8 MB kept for temporary work that Git does not track: temp/8.rs."
            ),
            "{overview}"
        );
        assert!(!overview.contains("not read all code"), "{overview}");
        assert!(!ask(&root, "impact main").contains("not read all code"));
        assert_eq!(coverage(root.path()), "");
        let missing = ask(&root, "find giraffe");
        assert!(missing.contains("plain text: temp/8.rs."), "{missing}");
    }

    #[test]
    fn a_types_name_means_the_type_and_not_its_constructor() {
        let root = tempfile::tempdir().unwrap();
        let world = "class World {\n World(int x) { Tick(); }\n void Tick() {}\n}\n";
        std::fs::write(root.path().join("World.cs"), world).unwrap();
        let ask = |target: &str| {
            let cancel = AtomicBool::new(false);
            query(root.path(), "explain", target, "", "test", &cancel).unwrap()
        };
        assert!(ask("World").starts_with("class World"), "{}", ask("World"));
        let constructor = ask("World.World");
        assert!(constructor.starts_with("method"), "{constructor}");
    }

    #[test]
    fn files_that_are_not_code_are_found_by_name() {
        let root = project(&[("src/main.rs", "fn main() { play(\"gale.ogg\"); }\n")]);
        std::fs::write(root.path().join("gale.ogg"), b"OggS\0\x02\0\0").unwrap();
        std::fs::write(root.path().join("nightingale.txt"), "a bird").unwrap();
        let found = ask(&root, "find gale");
        assert!(
            found.contains("Files so named (1):\n  gale.ogg (not text)"),
            "{found}"
        );
        assert!(found.contains("src/main.rs:1"), "{found}");
        let all = ask(&root, "overview");
        assert!(
            all.contains("Other files (2):\n  gale.ogg (not text)\n  nightingale.txt"),
            "{all}"
        );
        assert!(ask(&root, "overview gale.ogg").starts_with("gale.ogg (not text)."));
        assert!(!coverage(root.path()).contains(".ogg"));
        assert_eq!(
            name_words("SoftShadow-low.fx"),
            ["softshadow-low.fx", "shadow-low.fx", "low.fx", "fx"]
        );
    }

    #[test]
    fn a_name_in_large_data_is_found_in_its_outline() {
        let swords: serde_json::Map<_, _> = (0..9_000)
            .map(|at| {
                (
                    format!("sword_{at}"),
                    serde_json::json!({"Notes":"x".repeat(60)}),
                )
            })
            .collect();
        let root = project(&[("src/main.rs", "fn main() {}\n")]);
        std::fs::write(
            root.path().join("items.json"),
            serde_json::Value::Object(swords).to_string(),
        )
        .unwrap();
        let found = ask(&root, "find sword_1");
        assert!(found.contains("items.json (outline)"), "{found}");
    }

    #[test]
    fn an_empty_answer_names_what_was_not_read() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("main.rs"), "fn main() {}").unwrap();
        let ask = |operation: &str| {
            let cancel = AtomicBool::new(false);
            query(root.path(), operation, "zebra", "", "test", &cancel).unwrap()
        };
        assert!(ask("find").contains("Nothing in the project mentions zebra."));
        // Past the beginning, which is what the outline of such a file holds.
        let filler = "horse\n".repeat(30) + &"zebra ".repeat(100_000);
        std::fs::write(root.path().join("herd.json"), &filler).unwrap();
        let found = ask("find");
        assert!(found.contains("plain text: herd.json."), "{found}");
        assert!(!ask("impact").contains("herd.json"));
        let told = coverage(root.path());
        assert!(told.contains("plain text: herd.json."), "{told}");
        // Code over the file tools' own limit is the only code left out.
        std::fs::write(root.path().join("herd.rs"), filler.repeat(6)).unwrap();
        let found = ask("impact");
        assert!(found.contains("not read all code: herd.rs"), "{found}");
    }

    /// Write what every function uses, for tests/map_accuracy.py and tests/csharp_accuracy.py.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn write_links() {
        let project = std::env::var("SIECODE_MAP_PROJECT").unwrap();
        let cancel = AtomicBool::new(false);
        let index = project_search::sync(Path::new(&project), &cancel).unwrap();
        let map = Map::new(&index, &cancel).unwrap();
        for symbol in map.symbols("s.kind IN ('fn', 'method')", []).unwrap() {
            println!("fn\t{}\t{}:{}", symbol.full(), symbol.path, symbol.line);
            for (used, line, sure) in map.uses(&symbol).unwrap() {
                let what = if used.is_function() { "link" } else { "uses" };
                println!(
                    "{what}\t{}\t{}\t{sure}\t{}:{line}\t{}",
                    symbol.full(),
                    used.full(),
                    symbol.path,
                    used.kind
                );
            }
        }
    }
}
