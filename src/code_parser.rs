// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Reads source into definitions and the links between them, without a compiler.
//!
//! Tokens, brackets, names and expressions are shared. Each language adds a row to
//! `LANGUAGES` and a module that knows its declarations. Paths use `::` in every language and
//! are absolute as far as one file can tell; the code map follows them across files.
mod php;
mod python;
mod rust;
mod script;
mod tokens;
mod typed;

use crate::short_text;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use tokens::tokenize;
pub use tokens::{Groups, Kind, Token};

/// Raise this when the same source starts to give different facts.
pub const VERSION: i64 = 6;
/// Starts a path whose meaning depends on namespaces that other files also fill.
pub const RELATIVE: char = '~';
/// A value that is certainly not from this project.
pub const EXTERNAL: &str = "=!";
/// Starts the path of an installed JavaScript package.
const PACKAGE: &str = "npm::";
const MAX_STEPS: usize = 300;
const MAX_NESTING: usize = 150;
/// Minified source has no structure worth keeping.
const MAX_LINE_AVERAGE: usize = 400;

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Rust,
    /// The type comes before the name, as in C#.
    Typed,
    /// JavaScript and TypeScript.
    Script,
    Python,
    Php,
}

struct Language {
    extensions: &'static [&'static str],
    style: Style,
    /// The first part of every absolute path.
    root: &'static str,
    keywords: &'static [&'static str],
    /// Names that are always in scope and never worth a link.
    builtin: &'static [&'static str],
}

const LANGUAGES: &[Language] = &[
    Language {
        extensions: &["rs"],
        style: Style::Rust,
        root: "crate",
        keywords: &[
            "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern",
            "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
            "pub", "ref", "return", "static", "struct", "trait", "true", "type", "unsafe", "use",
            "where", "while", "yield",
        ],
        builtin: &[
            "Some", "None", "Ok", "Err", "Self", "String", "Vec", "Option", "Result", "Box", "_",
        ],
    },
    Language {
        extensions: &["cs"],
        style: Style::Typed,
        root: "cs",
        keywords: &[
            "as",
            "await",
            "break",
            "case",
            "catch",
            "checked",
            "const",
            "continue",
            "default",
            "do",
            "else",
            "false",
            "finally",
            "fixed",
            "for",
            "foreach",
            "goto",
            "if",
            "in",
            "is",
            "lock",
            "new",
            "null",
            "out",
            "params",
            "ref",
            "return",
            "sizeof",
            "stackalloc",
            "static",
            "switch",
            "throw",
            "true",
            "try",
            "typeof",
            "unchecked",
            "unsafe",
            "using",
            "when",
            "while",
            "with",
            "yield",
            "nameof",
            "and",
            "or",
            "not",
            "async",
        ],
        builtin: &[
            "bool", "byte", "char", "decimal", "double", "dynamic", "float", "int", "long", "nint",
            "nuint", "object", "sbyte", "short", "string", "uint", "ulong", "ushort", "var",
            "void", "_",
        ],
    },
    Language {
        extensions: &["js", "mjs", "cjs", "jsx", "ts", "tsx", "mts", "cts"],
        style: Style::Script,
        root: "js",
        keywords: &[
            "as",
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "let",
            "new",
            "null",
            "of",
            "return",
            "satisfies",
            "static",
            "switch",
            "throw",
            "true",
            "try",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "with",
            "yield",
            "keyof",
            "readonly",
            "infer",
        ],
        builtin: &[
            "any", "bigint", "boolean", "never", "number", "object", "string", "symbol", "unknown",
        ],
    },
    Language {
        extensions: &["py", "pyi"],
        style: Style::Python,
        root: "py",
        keywords: &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
            "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise",
            "return", "try", "while", "with", "yield",
        ],
        builtin: &[
            "bool", "bytes", "dict", "float", "int", "list", "set", "str", "tuple",
        ],
    },
    Language {
        extensions: &["php"],
        style: Style::Php,
        root: "php",
        keywords: &[
            "abstract",
            "and",
            "array",
            "as",
            "break",
            "callable",
            "case",
            "catch",
            "class",
            "clone",
            "const",
            "continue",
            "declare",
            "default",
            "die",
            "do",
            "echo",
            "else",
            "elseif",
            "empty",
            "enddeclare",
            "endfor",
            "endforeach",
            "endif",
            "endswitch",
            "endwhile",
            "eval",
            "exit",
            "extends",
            "false",
            "final",
            "finally",
            "fn",
            "for",
            "foreach",
            "function",
            "global",
            "goto",
            "if",
            "implements",
            "include",
            "include_once",
            "instanceof",
            "insteadof",
            "interface",
            "isset",
            "list",
            "match",
            "namespace",
            "new",
            "null",
            "or",
            "print",
            "private",
            "protected",
            "public",
            "readonly",
            "require",
            "require_once",
            "return",
            "static",
            "switch",
            "throw",
            "trait",
            "true",
            "try",
            "unset",
            "use",
            "var",
            "while",
            "xor",
            "yield",
            "TRUE",
            "FALSE",
            "NULL",
            "__CLASS__",
            "__DIR__",
            "__FILE__",
            "__FUNCTION__",
            "__LINE__",
            "__METHOD__",
            "__NAMESPACE__",
        ],
        builtin: &[
            "bool", "float", "int", "iterable", "mixed", "never", "object", "string", "void",
        ],
    },
];

pub struct Definition {
    pub body_hash: Option<[u8; 32]>,
    pub scope: String,
    pub name: String,
    pub kind: &'static str,
    pub depth: usize,
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub doc: String,
    /// The type of a field or constant, what a function returns, or what an alias names.
    /// Steps to a value's type are also allowed.
    pub returns: String,
    pub test: bool,
}

/// One place where a definition refers to something by name.
pub struct Link {
    pub from: Option<usize>,
    /// `call`, `use`, `type`, `implements` and `macro` name a path. `method` and `field`
    /// have a receiver.
    pub kind: &'static str,
    /// A path, with alternatives in order of precedence separated by `|`, or the steps to the
    /// receiver's type separated by tabs. An unknown receiver is empty.
    pub target: String,
    pub name: String,
    pub position: usize,
}

pub struct Import {
    pub scope: String,
    /// `*` imports everything.
    pub alias: String,
    pub target: String,
    /// Only this file sees it.
    pub private: bool,
}

#[derive(Default)]
pub struct Parsed {
    pub module: String,
    pub doc: String,
    pub test: bool,
    pub definitions: Vec<Definition>,
    pub links: Vec<Link>,
    pub imports: Vec<Import>,
}

fn language(path: &str) -> Option<&'static Language> {
    let extension = path.rsplit_once('.')?.1;
    LANGUAGES
        .iter()
        .find(|language| language.extensions.contains(&extension))
}

pub fn supports(path: &str) -> bool {
    language(path).is_some()
}

/// The same for files whose names can refer to each other.
pub fn family(path: &str) -> &'static str {
    language(path).map_or("", |language| language.root)
}

/// The part of a file that is code, with the same positions: outside its tags a PHP file is the
/// page it prints.
fn code(text: &str, style: Style) -> Cow<'_, str> {
    match style {
        Style::Php => Cow::Owned(php::code(text)),
        _ => Cow::Borrowed(text),
    }
}

fn minified(text: &str) -> bool {
    text.len() / text.lines().count().max(1) >= MAX_LINE_AVERAGE
}

/// The tokens of a file's code, without comments, and its matching brackets. None for a file that
/// the parser does not read.
pub fn tokens(path: &str, text: &str) -> Option<(Vec<Token>, Groups)> {
    let style = language(path)?.style;
    let code = code(text, style);
    if minified(&code) {
        return None;
    }
    let (tokens, _) = tokenize(&code, style);
    let groups = Groups::new(&tokens);
    Some((tokens, groups))
}

pub fn parse(path: &str, text: &str) -> Parsed {
    parse_as(path, text, None)
}

/// As [`parse`], where the user may have said whether the file holds tests.
pub fn parse_as(path: &str, text: &str, tests: Option<bool>) -> Parsed {
    let Some(language) = language(path) else {
        return Parsed::default();
    };
    let style = language.style;
    let (root, module) = module_path(path, language);
    let code = code(text, style);
    let text = code.as_ref();
    let mut parsed = Parsed {
        test: tests.unwrap_or_else(|| test_pattern(path).is_some()),
        ..Parsed::default()
    };
    if !minified(text) {
        let (tokens, docs) = tokenize(text, style);
        let mut parser = Parser {
            final_pass: false,
            text,
            style,
            keywords: language.keywords,
            builtin: language.builtin,
            folder: match path.rsplit_once('/') {
                Some((folder, _)) => format!("{root}::{}", folder.replace('/', "::")),
                None => root.clone(),
            },
            groups: Groups::new(&tokens),
            tokens,
            docs,
            names: Names {
                style,
                root,
                modules: HashSet::from([module.clone()]),
                definitions: HashSet::new(),
                types: HashSet::new(),
                imports: HashMap::new(),
                globs: HashMap::new(),
                fields: HashMap::new(),
            },
            nesting: 0,
            item: None,
            call: None,
            out: Parsed::default(),
        };
        let top = Context {
            scope: module.clone(),
            home: module.clone(),
            owner: None,
            depth: 0,
            test: parsed.test,
            symbol: None,
        };
        // The first pass learns the names, so the second knows what each path means.
        for final_pass in [false, true] {
            parser.final_pass = final_pass;
            parser.out = Parsed::default();
            let end = parser.tokens.len();
            match style {
                Style::Rust => parser.items(0, end, &top),
                Style::Typed => parser.typed_members(0, end, &top),
                Style::Script => parser.scan(0, end, &top, &mut Vec::new()),
                Style::Python => parser.python_block(0, end, &top, &mut Vec::new()),
                Style::Php => parser.php_file(0, end, &top),
            }
        }
        for import in &mut parser.out.imports {
            import.target = parser.names.import(&import.scope, &import.target, 0);
        }
        parsed.definitions = parser.out.definitions;
        parsed.links = parser.out.links;
        parsed.imports = parser.out.imports;
    }
    parsed.module = module;
    parsed.doc = module_doc(text, style);
    parsed
}

/// The folder or the kind of name that makes a code file a test file, as a pattern like those
/// of `.gitignore`. None for other files.
pub fn test_pattern(path: &str) -> Option<String> {
    let style = language(path)?.style;
    let folder = crate::labels::folder_pattern(path, |part| {
        matches!(part, "tests" | "test" | "__tests__")
            || style == Style::Typed && (part.ends_with("Tests") || part.ends_with(".Test"))
    });
    if folder.is_some() {
        return folder;
    }
    let name = path.rsplit('/').next()?;
    let (stem, extension) = name.rsplit_once('.')?;
    let kind = match style {
        Style::Python if stem.starts_with("test_") => "test_*",
        Style::Python if stem.ends_with("_test") => "*_test",
        Style::Script if stem.ends_with(".test") => "*.test",
        Style::Script if stem.ends_with(".spec") => "*.spec",
        Style::Php if stem.ends_with("Test") => "*Test",
        Style::Typed if stem.ends_with("Tests") => "*Tests",
        Style::Typed if stem.split('.').any(|part| part.ends_with("Tests")) => "*Tests.*",
        _ => return None,
    };
    Some(format!("{kind}.{extension}"))
}

/// The crate or package root, and the file's module below it.
fn module_path(path: &str, language: &Language) -> (String, String) {
    let stem = path.rsplit_once('.').map_or(path, |(stem, _)| stem);
    let root = language.root.to_owned();
    let (root, rest) = match language.style {
        // Namespaces name the modules of C# and PHP, not files.
        Style::Typed | Style::Php => return (root.clone(), root),
        Style::Python | Style::Script => (root, stem),
        Style::Rust => {
            let source = stem
                .strip_prefix("src/")
                .map(|rest| ("crate", rest))
                .or_else(|| stem.rsplit_once("/src/"));
            match source {
                Some((unit, rest)) => match rest.strip_prefix("bin/") {
                    Some(program) => {
                        let program = program.trim_end_matches("/main");
                        (format!("{unit}/bin/{program}"), "")
                    }
                    None => (unit.to_owned(), rest),
                },
                None => (stem.to_owned(), ""),
            }
        }
    };
    let mut module = root.clone();
    let parts: Vec<_> = rest.split('/').filter(|part| !part.is_empty()).collect();
    for (index, part) in parts.iter().enumerate() {
        let entry = match language.style {
            Style::Python => *part == "__init__",
            Style::Script => *part == "index",
            _ => *part == "mod" || (parts.len() == 1 && matches!(*part, "main" | "lib")),
        };
        if !entry || index + 1 < parts.len() {
            module = join(&module, part);
        }
    }
    (root, module)
}

/// What a file says of itself at its beginning, after a license notice and other comment lines.
fn module_doc(text: &str, style: Style) -> String {
    let text = text.replace("\r\n", "\n");
    let mut text = text.trim_start_matches('\u{feff}').trim_start();
    let line = if style == Style::Python { "#" } else { "//" };
    loop {
        let rest = if text.starts_with(line) && !(style == Style::Rust && text.starts_with("//!")) {
            text.split_once('\n').map_or("", |(_, rest)| rest)
        } else if let Some((_, rest)) = text
            .strip_prefix("/*")
            .and_then(|text| text.split_once("*/"))
            .filter(|(comment, _)| license(comment))
        {
            rest
        } else {
            break;
        };
        text = rest.trim_start();
    }
    match style {
        Style::Rust => {
            let lines: Vec<_> = text
                .lines()
                .map_while(|line| line.strip_prefix("//!"))
                .map(str::trim)
                .collect();
            summary(&lines.join("\n"))
        }
        Style::Python => ["\"\"\"", "'''"]
            .iter()
            .find_map(|quote| text.strip_prefix(quote)?.split(quote).next())
            .map_or(String::new(), summary),
        // A file comment, unless it documents the first definition.
        _ => text
            .strip_prefix("/*")
            .and_then(|text| text.split_once("*/"))
            .filter(|(_, after)| after.starts_with("\n\n"))
            .map_or(String::new(), |(comment, _)| {
                let lines: Vec<_> = comment
                    .lines()
                    .map(|line| line.trim().trim_start_matches('*').trim())
                    .collect();
                summary(&lines.join("\n"))
            }),
    }
}

fn license(comment: &str) -> bool {
    let comment = comment.to_lowercase();
    ["copyright", "@license", "spdx-license"]
        .iter()
        .any(|word| comment.contains(word))
}

/// The first paragraph, shortened.
fn summary(text: &str) -> String {
    short_text(text.trim().split("\n\n").next().unwrap_or_default(), 240)
}

pub fn join(scope: &str, name: &str) -> String {
    format!("{scope}::{name}")
}

/// The path above, or the path itself at the root.
pub fn parent(path: &str) -> &str {
    path.rsplit_once("::").map_or(path, |(parent, _)| parent)
}

pub fn last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// Every alternative of a path with the same rest after it.
fn extend(base: &str, rest: Option<&str>) -> String {
    match rest {
        Some(rest) => base
            .split('|')
            .map(|base| join(base, rest))
            .collect::<Vec<_>>()
            .join("|"),
        None => base.to_owned(),
    }
}

/// What the names in one file mean.
struct Names {
    style: Style,
    root: String,
    modules: HashSet<String>,
    definitions: HashSet<String>,
    types: HashSet<String>,
    imports: HashMap<(String, String), String>,
    globs: HashMap<String, Vec<String>>,
    /// The types of C# fields and properties.
    fields: HashMap<String, String>,
}

impl Names {
    fn module_of<'a>(&self, mut scope: &'a str) -> &'a str {
        while !self.modules.contains(scope) {
            match scope.rsplit_once("::") {
                Some((parent, _)) => scope = parent,
                None => break,
            }
        }
        scope
    }

    /// Nothing means that a single name is not defined or imported in this file.
    fn absolute(&self, scope: &str, path: &str, level: usize) -> Option<String> {
        self.find(scope, path, level, false)
    }

    /// With `types`, a C# property or constructor does not hide the type it is named like.
    fn find(&self, scope: &str, path: &str, level: usize, types: bool) -> Option<String> {
        if level > 8 {
            return None;
        }
        if path.starts_with(RELATIVE) {
            return Some(path.to_owned());
        }
        let (first, rest) = match path.split_once("::") {
            Some((first, rest)) => (first, Some(rest)),
            None => (path, None),
        };
        let module = self.module_of(scope);
        if rest.is_some() && first == self.root {
            return Some(path.to_owned());
        }
        if self.style == Style::Rust {
            match first {
                "crate" => return Some(extend(&self.root, rest)),
                "self" => return Some(extend(module, rest)),
                "super" => {
                    let mut base = parent(module);
                    let mut rest = rest;
                    while let Some(after) = rest.and_then(|rest| rest.strip_prefix("super")) {
                        base = parent(base);
                        rest = after.strip_prefix("::");
                    }
                    return Some(extend(base, rest));
                }
                "std" | "core" | "alloc" => return rest.map(|_| path.to_owned()),
                _ => {}
            }
        }
        let members = self.style == Style::Typed;
        // A name this file does not know may come from the namespaces around it.
        let relative = members || self.style == Style::Php;
        let mut alternatives = Vec::new();
        let mut current = scope;
        loop {
            // Only C# sees the members of a type by their bare name.
            if members || !self.types.contains(current) {
                let local = join(current, first);
                if self.definitions.contains(&local)
                    && (!types || !members || self.types.contains(&local))
                {
                    return Some(extend(&local, rest));
                }
                let key = (current.to_owned(), first.to_owned());
                if let Some(target) = self.imports.get(&key) {
                    return Some(extend(&self.import(current, target, level + 1), rest));
                }
                for target in self.globs.get(current).into_iter().flatten() {
                    let base = self.import(current, target, level + 1);
                    if members || base == current {
                        continue;
                    }
                    if self.modules.contains(&base) {
                        if let Some(found) = self.absolute(&base, first, level + 1) {
                            return Some(extend(&found, rest));
                        }
                    } else if base.starts_with(&self.root) {
                        alternatives.push(extend(&join(&base, first), rest));
                    }
                }
            }
            if current == module && !members || !current.contains("::") {
                break;
            }
            current = parent(current);
        }
        if relative {
            return Some(format!("{RELATIVE}{path}"));
        }
        if alternatives.is_empty() {
            rest.map(|_| path.to_owned())
        } else {
            Some(alternatives.join("|"))
        }
    }

    /// The absolute form of what an import names.
    fn import(&self, scope: &str, target: &str, level: usize) -> String {
        let rooted = target.split("::").next() == Some(self.root.as_str());
        if target.contains('|') || rooted {
            return target.to_owned();
        }
        let first = target.split("::").next().unwrap_or(target);
        // `use egui;` and `use egui::{self}` name the crate, not themselves.
        let own = self
            .imports
            .get(&(scope.to_owned(), first.to_owned()))
            .is_some_and(|known| known.split("::").next() == Some(first));
        if own {
            let module = self.module_of(scope);
            return if self.definitions.contains(&join(module, first)) {
                join(module, target)
            } else {
                target.to_owned()
            };
        }
        self.absolute(scope, target, level + 1)
            .unwrap_or_else(|| target.to_owned())
    }
}

#[derive(Clone)]
struct Context {
    /// Where names are looked up.
    scope: String,
    /// The path that definitions get. It differs when a type is implemented elsewhere.
    home: String,
    /// The type that `Self`, `self` and `this` mean.
    owner: Option<String>,
    depth: usize,
    test: bool,
    symbol: Option<usize>,
}

impl Context {
    fn inside(&self, name: &str, symbol: usize) -> Self {
        Self {
            scope: join(&self.scope, name),
            home: join(&self.home, name),
            owner: self.owner.clone(),
            depth: self.depth + 1,
            test: self.test,
            symbol: Some(symbol),
        }
    }

    fn inside_type(&self, name: &str, symbol: usize) -> Self {
        let inner = self.inside(name, symbol);
        Self {
            owner: Some(inner.home.clone()),
            ..inner
        }
    }

    fn own(&self) -> Option<String> {
        self.owner.as_ref().map(|owner| format!("={owner}"))
    }
}

/// A local variable: the steps to its type, and the tokens between which it is visible.
struct Variable {
    name: String,
    value: Option<String>,
    from: usize,
    until: usize,
}

type Variables = Vec<Variable>;

struct Parser<'a> {
    final_pass: bool,
    text: &'a str,
    style: Style,
    keywords: &'static [&'static str],
    builtin: &'static [&'static str],
    /// The module path of the file's folder.
    folder: String,
    tokens: Vec<Token>,
    docs: HashMap<usize, String>,
    groups: Groups,
    names: Names,
    nesting: usize,
    /// The end of a call's arguments, and what a lambda directly in them is given.
    item: Option<(usize, String)>,
    /// The parentheses of the C# call whose arguments are read, and its steps.
    call: Option<(usize, usize, String)>,
    out: Parsed,
}

impl<'a> Parser<'a> {
    fn kind(&self, at: usize) -> Option<Kind> {
        self.tokens.get(at).map(|token| token.kind)
    }

    fn mark(&self, at: usize, mark: u8) -> bool {
        self.kind(at) == Some(Kind::Mark(mark))
    }

    fn word(&self, at: usize) -> Option<&'a str> {
        let token = self.tokens.get(at)?;
        let word = &self.text[token.start..token.end];
        (token.kind == Kind::Word).then(|| match self.style {
            Style::Rust => word.strip_prefix("r#").unwrap_or(word),
            Style::Typed => word.strip_prefix('@').unwrap_or(word),
            _ => word,
        })
    }

    fn is(&self, at: usize, word: &str) -> bool {
        self.word(at) == Some(word)
    }

    /// A word that can name something.
    fn name(&self, at: usize) -> Option<&'a str> {
        self.word(at).filter(|word| !self.keywords.contains(word))
    }

    fn starts_line(&self, at: usize) -> bool {
        self.tokens
            .get(at)
            .is_none_or(|token| token.column.is_some())
    }

    /// Documentation, which may stand before words such as `export`.
    fn doc(&self, mut at: usize) -> String {
        while at > 0
            && !self.docs.contains_key(&at)
            && matches!(
                self.word(at - 1),
                Some("export" | "default" | "async" | "abstract" | "declare")
            )
        {
            at -= 1;
        }
        self.docs.get(&at).map_or(String::new(), |doc| summary(doc))
    }

    /// The bracket that closes the group opening here.
    fn closing(&self, at: usize, end: usize) -> usize {
        self.groups.pair.get(at).copied().unwrap_or(end).min(end)
    }

    /// The token after the group that opens here.
    fn after(&self, at: usize) -> usize {
        match self.groups.pair.get(at) {
            Some(close) if *close < self.tokens.len() && *close > at => close + 1,
            _ => at + 1,
        }
    }

    /// The token after a `<...>` of type arguments, or nothing if this is a comparison.
    fn angles(&self, at: usize) -> Option<usize> {
        if matches!(self.style, Style::Python | Style::Php) || !self.mark(at, b'<') {
            return None;
        }
        let mut depth = 0;
        let mut index = at;
        while let Some(kind) = self.kind(index) {
            match kind {
                Kind::Mark(b'<') => depth += 1,
                Kind::Mark(b'>') => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(index + 1);
                    }
                }
                Kind::Mark(b'(' | b'[' | b'{') => {
                    index = self.after(index);
                    continue;
                }
                Kind::Mark(b';' | b')' | b']' | b'}') => return None,
                Kind::Operator if self.style != Style::Rust => return None,
                _ => {}
            }
            index += 1;
        }
        None
    }

    fn skip_angles(&self, at: usize) -> usize {
        self.angles(at).unwrap_or(at)
    }

    /// Type arguments before a call, which need no `::` outside Rust.
    fn call_angles(&self, at: usize) -> usize {
        match self.angles(at) {
            Some(next) if self.style != Style::Rust && self.mark(next, b'(') => next,
            _ => at,
        }
    }

    /// The first token at this level for which `stop` is true.
    fn find(&self, mut at: usize, end: usize, stop: impl Fn(Kind) -> bool) -> usize {
        while at < end {
            let kind = self.tokens[at].kind;
            if stop(kind) {
                return at;
            }
            at = match kind {
                Kind::Mark(b'(' | b'[' | b'{') => self.after(at),
                _ => at + 1,
            };
        }
        end
    }

    fn find_mark(&self, at: usize, end: usize, mark: u8) -> usize {
        self.find(at, end, |kind| kind == Kind::Mark(mark))
    }

    /// The pieces between commas at this level, outside type arguments.
    fn parts(&self, from: usize, end: usize) -> Vec<(usize, usize)> {
        let mut parts = Vec::new();
        let mut start = from;
        let mut at = from;
        while at < end {
            match self.tokens[at].kind {
                Kind::Mark(b',') => {
                    parts.push((start, at));
                    start = at + 1;
                    at += 1;
                }
                Kind::Mark(b'(' | b'[' | b'{') => at = self.after(at),
                Kind::Mark(b'<') => at = self.skip_angles(at).max(at + 1),
                _ => at += 1,
            }
        }
        if start < end {
            parts.push((start, end));
        }
        parts
    }

    fn source(&self, from: usize, to: usize) -> &'a str {
        let to = to.min(self.tokens.len());
        if from >= to {
            return "";
        }
        &self.text[self.tokens[from].start..self.tokens[to - 1].end]
    }

    /// Recognize copied bodies after simple parameter and local renames.
    /// Keep operators, literal values, member names and called functions.
    fn body_hash(&self, from: usize, head: usize, to: usize) -> Option<[u8; 32]> {
        use sha2::{Digest, Sha256};
        let to = to.min(self.tokens.len());
        if head < from || to.saturating_sub(head) < 12 {
            return None;
        }
        let mut digest = Sha256::new();
        digest.update([self.style as u8]);
        let mut bindings = HashMap::new();
        let open = (from..head).find(|&at| self.mark(at, b'('))?;
        // Bind parameters in declaration order, so swapping two operands
        // isn't confused with renaming their parameters.
        let close = self.closing(open, head).min(head);
        for at in open + 1..close {
            if let Some(word) = self.word(at)
                && !self.keywords.contains(&word)
                && !self.builtin.contains(&word)
            {
                let id = bindings.len() as u32;
                bindings.entry(word).or_insert(id);
            }
        }
        for at in head..to {
            if self.style == Style::Python
                && let Some(column) = self.tokens[at].column
            {
                digest.update(b"\n");
                digest.update((column as u32).to_le_bytes());
            }
            if let Some(word) = self.word(at)
                && !self.mark(at + 1, b'(')
                && !matches!(
                    self.kind(at.saturating_sub(1)),
                    Some(Kind::Mark(b'.') | Kind::Colons)
                )
            {
                if self.mark(at + 1, b'=') {
                    let id = bindings.len() as u32;
                    bindings.entry(word).or_insert(id);
                }
                if let Some(id) = bindings.get(word) {
                    digest.update(u32::MAX.to_le_bytes());
                    digest.update(id.to_le_bytes());
                    continue;
                }
            }
            let token = self.source(at, at + 1);
            digest.update((token.len() as u32).to_le_bytes());
            digest.update(token.as_bytes());
        }
        Some(digest.finalize().into())
    }

    /// Record a definition whose signature is `from..head` and whose source ends at `to`.
    fn define(
        &mut self,
        context: &Context,
        name: &str,
        kind: &'static str,
        (from, head, to): (usize, usize, usize),
        doc: String,
    ) -> usize {
        if kind != "impl" {
            self.names.definitions.insert(join(&context.home, name));
            self.names.definitions.insert(join(&context.scope, name));
        }
        let from = from.min(self.tokens.len() - 1);
        let body_hash = if self.final_pass && !context.test && matches!(kind, "fn" | "method") {
            self.body_hash(from, head, to)
        } else {
            None
        };
        self.out.definitions.push(Definition {
            body_hash,
            scope: context.home.clone(),
            name: name.to_owned(),
            kind,
            depth: context.depth,
            start: self.tokens[from].start,
            end: self.tokens[to.clamp(from + 1, self.tokens.len()) - 1].end,
            signature: short_text(self.source(from, head), 220)
                .replace("( ", "(")
                .replace(", )", ")"),
            doc,
            returns: String::new(),
            test: context.test,
        });
        self.out.definitions.len() - 1
    }

    fn push_link(
        &mut self,
        context: &Context,
        kind: &'static str,
        target: String,
        name: &str,
        at: usize,
    ) {
        self.out.links.push(Link {
            from: context.symbol,
            kind,
            target,
            name: name.to_owned(),
            position: self.tokens[at].start,
        });
    }

    /// A link to a path. Names that mean nothing in this file are left out.
    fn link(&mut self, context: &Context, kind: &'static str, path: &str, at: usize) {
        let types = matches!(kind, "type" | "implements");
        self.link_to(context, kind, path, at, types);
    }

    /// With `types`, the path stands where only a type can.
    fn link_to(
        &mut self,
        context: &Context,
        kind: &'static str,
        path: &str,
        at: usize,
        types: bool,
    ) {
        if self.builtin.contains(&path) {
            return;
        }
        match self.names.find(&context.scope, path, 0, types) {
            Some(target) => {
                let standard = ["std::", "core::", "alloc::"]
                    .iter()
                    .any(|start| target.starts_with(start));
                let package = target.starts_with(PACKAGE);
                if !package && (self.style != Style::Rust || !standard) {
                    let name = last(&target).trim_start_matches(RELATIVE).to_owned();
                    self.push_link(context, kind, target, &name, at);
                }
            }
            // Macros are visible without an import.
            None if kind == "macro" => self.push_link(context, kind, String::new(), path, at),
            None => {}
        }
    }

    /// A link to a method or a field through a receiver.
    fn member(
        &mut self,
        context: &Context,
        kind: &'static str,
        receiver: Option<&str>,
        name: &str,
        at: usize,
    ) {
        if receiver != Some(EXTERNAL) {
            let target = receiver.unwrap_or_default().to_owned();
            self.push_link(context, kind, target, name, at);
        }
    }

    fn import(&mut self, context: &Context, alias: String, target: String, private: bool) {
        let scope = context.scope.clone();
        if alias == "*" {
            let globs = self.names.globs.entry(scope.clone()).or_default();
            if !globs.contains(&target) {
                globs.push(target.clone());
            }
        } else {
            let key = (scope.clone(), alias.clone());
            self.names.imports.insert(key, target.clone());
        }
        if !target.starts_with("std::") && !target.starts_with(PACKAGE) {
            self.out.imports.push(Import {
                scope,
                alias,
                target,
                private,
            });
        }
    }

    fn known(&self, context: &Context, path: &str) -> String {
        self.known_as(context, path, false)
    }

    fn known_as(&self, context: &Context, path: &str, types: bool) -> String {
        if self.builtin.contains(&path) {
            return path.to_owned();
        }
        self.names
            .find(&context.scope, path, 0, types)
            .unwrap_or_else(|| path.to_owned())
    }

    /// A path such as `a::b::<T>::c` or `a.b.c`, without its type arguments.
    fn path(&self, at: usize, end: usize) -> (String, usize) {
        let mut path = self.word(at).unwrap_or_default().to_owned();
        let mut next = at + 1;
        while next + 1 < end {
            let separator = match self.style {
                Style::Rust => self.kind(next) == Some(Kind::Colons),
                // `global::A.B` in C#.
                Style::Typed => self.mark(next, b'.') || self.kind(next) == Some(Kind::Colons),
                // `Name\Space\Type::member`
                Style::Php => self.mark(next, b'\\') || self.kind(next) == Some(Kind::Colons),
                _ => self.mark(next, b'.'),
            };
            if !separator {
                break;
            }
            if let Some(word) = self.word(next + 1) {
                path = if path == "global" {
                    join(&self.names.root, word)
                } else {
                    join(&path, word)
                };
                next += 2;
            } else if let Some(after) = self.angles(next + 1) {
                next = after;
            } else {
                break;
            }
        }
        (path, next)
    }

    /// A type as text with absolute names and without references and lifetimes.
    fn type_text(&self, context: &Context, from: usize, to: usize) -> String {
        let mut text = String::new();
        let mut at = from;
        let to = to.min(self.tokens.len());
        while at < to {
            let mut next = at + 1;
            match self.tokens[at].kind {
                Kind::Word
                    if matches!(
                        self.word(at),
                        Some("mut" | "dyn" | "impl" | "const" | "readonly" | "ref" | "params")
                    ) => {}
                Kind::Word => {
                    let (path, after) = self.path(at, to);
                    next = after;
                    if text.ends_with(|last: char| last.is_alphanumeric()) {
                        text.push(' ');
                    }
                    text.push_str(&match (path.as_str(), &context.owner) {
                        ("Self" | "this", Some(owner)) => owner.clone(),
                        _ => self.known_as(context, &path, true),
                    });
                }
                Kind::Lifetime | Kind::Mark(b'&' | b'*') => {}
                // A nullable or fully qualified PHP type means the type itself.
                Kind::Mark(b'?' | b'\\') if self.style == Style::Php => {}
                Kind::Text if self.style == Style::Python => {
                    // A quoted annotation.
                    let quoted = self.source(at, at + 1).trim_matches(['"', '\'']);
                    text.push_str(&self.known(context, &quoted.replace('.', "::")));
                }
                Kind::Mark(b'[') if self.style == Style::Python => text.push('<'),
                Kind::Mark(b']') if self.style == Style::Python => text.push('>'),
                _ => text.push_str(self.source(at, at + 1)),
            }
            at = next;
        }
        short_text(&text, MAX_STEPS)
    }

    /// Link the types that a signature or an annotation names.
    fn types(&mut self, context: &Context, from: usize, to: usize) {
        let mut at = from;
        while at < to.min(self.tokens.len()) {
            // A parameter's or a field's own name is not a type.
            let label = self.mark(at + 1, b':') && self.style != Style::Python;
            if self.name(at).is_none() || label {
                at += 1;
                continue;
            }
            let (path, next) = self.path(at, to);
            if path.contains("::") || path.starts_with(char::is_uppercase) {
                let path = self.own_path(context, path);
                self.link(context, "type", &path, at);
            }
            at = next;
        }
    }

    fn own_path(&self, context: &Context, path: String) -> String {
        match (&context.owner, path.strip_prefix("Self::")) {
            (Some(owner), Some(rest)) if self.style == Style::Rust => join(owner, rest),
            (Some(owner), None) if path == "Self" => owner.clone(),
            _ => path,
        }
    }

    fn variable<'v>(
        &self,
        variables: &'v Variables,
        name: &str,
        at: usize,
    ) -> Option<&'v Variable> {
        variables
            .iter()
            .rev()
            .find(|variable| variable.name == name && variable.from <= at && at < variable.until)
    }

    fn bind(
        &self,
        variables: &mut Variables,
        name: &str,
        value: Option<String>,
        (from, until): (usize, usize),
    ) {
        variables.push(Variable {
            name: name.to_owned(),
            value: value.filter(|value| value.len() <= MAX_STEPS),
            from,
            until,
        });
    }

    /// Where a variable declared here stops being visible.
    fn block_end(&self, at: usize) -> usize {
        self.groups.close.get(at).copied().unwrap_or(at)
    }

    /// Follow expressions, with each language's own declarations and bindings.
    fn scan(&mut self, mut at: usize, end: usize, context: &Context, variables: &mut Variables) {
        let end = end.min(self.tokens.len());
        while at < end {
            let special = match self.style {
                Style::Rust => self.rust_statement(at, end, context, variables),
                Style::Typed => self.typed_statement(at, end, context, variables),
                Style::Script => self.script_statement(at, end, context, variables),
                Style::Python => self.python_expression(at, end, context, variables),
                Style::Php => self.php_statement(at, end, context, variables),
            };
            let next = match special {
                Some(next) => next,
                None if self.name(at).is_some() => self.chain(at, end, context, variables).0,
                None if self.mark(at, b'.') && self.word(at + 1).is_some() => {
                    self.postfix(at, end, None, context, variables).0
                }
                None => at + 1,
            };
            at = next.max(at + 1);
        }
    }

    /// Scan the inside of a bracketed group and give the token after it.
    fn group(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let close = self.closing(at, end);
        if self.nesting < MAX_NESTING {
            self.nesting += 1;
            self.scan(at + 1, close, context, variables);
            self.nesting -= 1;
        }
        close + 1
    }

    /// The value that follows `=`, if it is one chain up to the end of its statement.
    fn value(
        &mut self,
        mut at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> (usize, Option<String>) {
        while self.mark(at, b'&') || self.mark(at, b'*') || self.is(at, "mut") {
            at += 1;
        }
        // Waiting does not change what is inside, as the map looks through tasks.
        at += usize::from(self.is(at, "await"));
        let (next, value) = if self.is(at, "new") && self.name(at + 1).is_some() {
            self.construct(at, end, context, variables)
        } else if self.name(at).is_some() && self.kind(at + 1) != Some(Kind::Fat) {
            self.chain(at, end, context, variables)
        } else {
            return (at, None);
        };
        let whole = next >= end
            || matches!(
                self.kind(next),
                Some(Kind::Mark(b';' | b'{' | b',' | b')'))
            )
            || self.is(next, "else")
            // `a ?? b` is what `a` is.
            || self.style == Style::Typed && self.source(next, next + 1) == "??"
            // Let chains continue after the value.
            || self.style == Style::Rust && self.source(next, next + 1) == "&&"
            || matches!(self.style, Style::Script | Style::Python) && self.starts_line(next);
        (next, value.filter(|_| whole))
    }

    /// `new Type(...) { Name = value }`
    fn construct(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> (usize, Option<String>) {
        let place = at + 1;
        let (path, after) = self.path(place, end);
        let mut next = self.skip_angles(after);
        self.link_to(context, "call", &path, place, true);
        self.types(context, after, next);
        let value = Some(format!("={}", self.known_as(context, &path, true)));
        if self.mark(next, b'(') {
            next = self.group(next, end, context, variables);
        }
        if self.style == Style::Typed && self.mark(next, b'{') {
            next = self.initializer(next, end, value.as_deref(), context, variables);
        }
        self.postfix(next, end, value, context, variables)
    }

    /// `{ Name = value }` after what it gives its values to.
    fn initializer(
        &mut self,
        open: usize,
        end: usize,
        value: Option<&str>,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let close = self.closing(open, end);
        for (mut from, to) in self.parts(open + 1, close) {
            if let Some(name) = self.name(from)
                && self.mark(from + 1, b'=')
            {
                self.member(context, "field", value, name, from);
                from += 2;
            }
            self.scan(from, to, context, variables);
        }
        close + 1
    }

    /// The arguments of a call, whose steps are `call`.
    fn arguments(
        &mut self,
        open: usize,
        end: usize,
        call: Option<&str>,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let call = call.filter(|_| self.style == Style::Typed);
        let call = call.map(|call| (open, self.closing(open, end), call.to_owned()));
        let outer = std::mem::replace(&mut self.call, call);
        let next = self.group(open, end, context, variables);
        self.call = outer;
        next
    }

    /// The types that a C# call gives a generic method, as in `Read<Order>()`.
    fn given_types(&self, context: &Context, from: usize, to: usize) -> String {
        if self.style == Style::Typed && from < to {
            self.type_text(context, from, to)
        } else {
            String::new()
        }
    }

    /// A path, a call or a variable with everything that follows it by dots. Gives the next
    /// token and the steps that tell the value's type.
    fn chain(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> (usize, Option<String>) {
        let Some(word) = self.name(at).filter(|_| at < end) else {
            return (at + 1, None);
        };
        let path_follows = self.style == Style::Rust && self.kind(at + 1) == Some(Kind::Colons);
        if !path_follows {
            let own = match self.style {
                Style::Rust => word == "self",
                Style::Typed | Style::Script => word == "this",
                // Python names it as an ordinary parameter.
                Style::Python => false,
                Style::Php => word == "$this" || word == "self",
            };
            if own {
                return self.postfix(at + 1, end, context.own(), context, variables);
            }
            let above = matches!(
                (self.style, word),
                (Style::Typed, "base")
                    | (Style::Script | Style::Python, "super")
                    | (Style::Php, "parent")
            );
            if above {
                let mut next = at + 1;
                if self.mark(next, b'(') {
                    next = self.group(next, end, context, variables);
                }
                let value = context.own().map(|value| format!("{value}\tbase"));
                return self.postfix(next, end, value, context, variables);
            }
            let called = self.mark(at + 1, b'!') && self.style == Style::Rust;
            if !called && let Some(variable) = self.variable(variables, word, at) {
                let value = variable.value.clone();
                return self.postfix(at + 1, end, value, context, variables);
            }
            // A PHP variable this reader did not see bound has an unknown value.
            if self.style == Style::Php && word.starts_with('$') {
                return self.postfix(at + 1, end, None, context, variables);
            }
        }
        let (path, mut next) = self.path(at, end);
        let path = self.own_path(context, path);
        if self.style == Style::Rust
            && self.mark(next, b'!')
            && matches!(self.kind(next + 1), Some(Kind::Mark(b'(' | b'[' | b'{')))
        {
            self.link(context, "macro", &path, at);
            return (next + 1, None);
        }
        if self.style != Style::Rust {
            let Some(target) = self.names.absolute(&context.scope, word, 0) else {
                // A name that nothing here defines belongs to the language or its runtime.
                let value = Some(EXTERNAL.to_owned());
                return self.postfix(at + 1, end, value, context, variables);
            };
            // A value of this file rather than a module or a type that contains the rest.
            if path.contains("::")
                && self.names.definitions.contains(&target)
                && !self.names.types.contains(&target)
            {
                self.link(context, "use", word, at);
                return self.postfix(at + 1, end, Some(target), context, variables);
            }
        }
        let angles = next;
        next = self.call_angles(next);
        self.types(context, angles, next);
        // Fields on the way of a path, such as those that another part of the type defines.
        if self.style == Style::Typed {
            let mut above = path.as_str();
            while let Some((shorter, _)) = above.rsplit_once("::") {
                above = shorter;
                self.link(context, "through", above, at);
            }
        }
        let name = last(&path);
        if self.mark(next, b'(') {
            self.link(context, "call", &path, at);
            let given = self.given_types(context, angles, next);
            let value = format!("{}{given}()", self.known(context, &path));
            next = self.arguments(next, end, Some(&value), context, variables);
            return self.postfix(next, end, Some(value), context, variables);
        }
        if self.style == Style::Rust {
            if name.starts_with(char::is_uppercase) && self.mark(next, b'{') {
                self.link(context, "type", &path, at);
                return (next, Some(format!("={}", self.known(context, &path))));
            }
            // A single lowercase name is usually a variable that was bound in a way this
            // reader does not follow, unless it stands where a function can be passed.
            let argument = at > 0
                && matches!(self.kind(at - 1), Some(Kind::Mark(b'(' | b',' | b':')))
                && matches!(self.kind(next), Some(Kind::Mark(b')' | b',' | b'}')));
            if path.contains("::") || path.starts_with(char::is_uppercase) || argument {
                self.link(context, "use", &path, at);
            }
        } else {
            self.link(context, "use", &path, at);
        }
        let value = Some(self.known(context, &path));
        self.postfix(next, end, value, context, variables)
    }

    /// Everything that follows a value by dots.
    fn postfix(
        &mut self,
        mut at: usize,
        end: usize,
        mut value: Option<String>,
        context: &Context,
        variables: &mut Variables,
    ) -> (usize, Option<String>) {
        let step = |value: Option<String>, step: &str| {
            value
                .map(|value| {
                    // A library's method tells its result only by the types it is given.
                    if value == EXTERNAL && !step.contains('<') {
                        value
                    } else {
                        format!("{value}\t{step}")
                    }
                })
                .filter(|value| value.len() <= MAX_STEPS)
        };
        while at < end {
            match self.tokens[at].kind {
                Kind::Mark(b'?') if self.style == Style::Rust => {
                    value = step(value, "?");
                    at += 1;
                }
                // `a?.b` and `a!.b` have the same members as `a.b`.
                Kind::Mark(b'?' | b'!')
                    if matches!(self.style, Style::Script | Style::Typed)
                        && matches!(self.kind(at + 1), Some(Kind::Mark(b'.' | b'[')))
                        && self.tokens[at].end == self.tokens[at + 1].start =>
                {
                    at += 1;
                }
                // `a?->b` has the same members as `a->b`.
                Kind::Mark(b'?')
                    if self.style == Style::Php && self.kind(at + 1) == Some(Kind::Arrow) =>
                {
                    at += 1;
                }
                // PHP joins text with a dot and reaches members with `->` and `::`.
                Kind::Mark(b'.') if self.style == Style::Php => break,
                kind if kind == Kind::Mark(b'.')
                    || self.style == Style::Php && matches!(kind, Kind::Arrow | Kind::Colons) =>
                {
                    let Some(name) = self.word(at + 1) else {
                        if self.kind(at + 1) != Some(Kind::Number) {
                            break;
                        }
                        value = value.filter(|value| value == EXTERNAL);
                        at += 2;
                        continue;
                    };
                    let place = at + 1;
                    at += 2;
                    if name == "await" {
                        continue;
                    }
                    let angles = at;
                    if self.kind(at) == Some(Kind::Colons) && self.style != Style::Php {
                        at = self.skip_angles(at + 1);
                    }
                    at = self.call_angles(at);
                    self.types(context, angles, at);
                    if self.mark(at, b'(') {
                        self.member(context, "method", value.as_deref(), name, place);
                        let item = (self.style == Style::Typed && typed::PER_ITEM.contains(&name))
                            .then(|| step(value.clone(), "each"))
                            .flatten()
                            .map(|item| (self.closing(at, end), item));
                        let given = self.given_types(context, angles, at);
                        value = step(value, &format!(".{name}{given}()"));
                        let outer = std::mem::replace(&mut self.item, item);
                        at = self.arguments(at, end, value.as_deref(), context, variables);
                        self.item = outer;
                    } else {
                        self.member(context, "field", value.as_deref(), name, place);
                        value = step(value, &format!(".{name}"));
                    }
                }
                // On a new line this starts something else where semicolons are optional.
                Kind::Mark(b'[' | b'(') if self.style == Style::Script && self.starts_line(at) => {
                    break;
                }
                Kind::Mark(b'[') => {
                    value = step(value, "[]");
                    at = self.group(at, end, context, variables);
                }
                Kind::Mark(b'(') => {
                    value = value.filter(|value| value == EXTERNAL);
                    at = self.group(at, end, context, variables);
                }
                // `value with { Name = other }` in C#.
                Kind::Word
                    if self.style == Style::Typed
                        && self.is(at, "with")
                        && self.mark(at + 1, b'{') =>
                {
                    at = self.initializer(at + 1, end, value.as_deref(), context, variables);
                }
                _ => break,
            }
        }
        (at, value)
    }

    /// Parameters of a function: `name: Type = default`, or `Type name = default` in C#.
    fn parameters(
        &mut self,
        (open, close): (usize, usize),
        context: &Context,
        variables: &mut Variables,
        visible: (usize, usize),
    ) {
        for (from, to) in self.parts(open + 1, close) {
            let equals = self.find_mark(from, to, b'=');
            self.scan(equals + 1, to, context, variables);
            if matches!(self.style, Style::Typed | Style::Php) {
                let Some(name) = (from..equals).rev().find(|at| self.word(*at).is_some()) else {
                    continue;
                };
                let mut start = from;
                while self.mark(start, b'[')
                    || self.mark(start, b'#')
                    || matches!(
                        self.word(start),
                        Some("this" | "ref" | "out" | "in" | "params" | "scoped" | "readonly")
                    )
                    || self.style == Style::Php
                        && matches!(self.word(start), Some("public" | "protected" | "private"))
                {
                    start = if self.mark(start, b'[') {
                        self.after(start)
                    } else {
                        start + 1
                    };
                }
                // `&$name` and `...$names` are still of the type before them.
                let mut type_end = name;
                while type_end > start
                    && matches!(self.kind(type_end - 1), Some(Kind::Mark(b'&' | b'.')))
                {
                    type_end -= 1;
                }
                self.types(context, start, type_end);
                let value = (start < type_end)
                    .then(|| format!("={}", self.type_text(context, start, type_end)));
                let name = self.word(name).unwrap_or_default();
                self.bind(variables, name, value, visible);
                continue;
            }
            let colon = self.find_mark(from, equals, b':');
            self.types(context, colon + 1, equals);
            let value = (colon < equals)
                .then(|| format!("={}", self.type_text(context, colon + 1, equals)));
            let names = self.pattern(from, colon);
            let single = names.len() == 1 && !self.mark(from, b'{');
            for name in names {
                let value = value.clone().filter(|_| single);
                self.bind(variables, &name, value, visible);
            }
        }
    }

    /// The names that a pattern binds.
    fn pattern(&self, from: usize, to: usize) -> Vec<String> {
        let mut names = Vec::new();
        for at in from..to.min(self.tokens.len()) {
            let Some(word) = self.word(at) else { continue };
            if word == "if" {
                break;
            }
            let part = match self.kind(at + 1) {
                Some(Kind::Colons | Kind::Mark(b'(' | b'!')) => true,
                Some(Kind::Mark(b'{')) => at + 1 < to,
                Some(Kind::Mark(b':')) => at + 1 < to,
                _ => false,
            } || (at > from && self.kind(at - 1) == Some(Kind::Colons));
            let constant =
                self.style == Style::Rust && word.starts_with(|first: char| first.is_uppercase());
            if !part && !constant && !self.keywords.contains(&word) && word != "self" {
                names.push(word.to_owned());
            }
        }
        names
    }
}

#[cfg(test)]
mod tests;
