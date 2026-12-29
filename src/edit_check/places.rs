// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! How a line of a file names something: as code, in a string, in data, in a comment or in a
//! document, and whether it can mean the definition that is asked about.
use super::definitions::Defined;
use crate::{code_parser, short_text};
use regex::Regex;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

/// Characters of a line shown for a place.
pub(super) const EXCERPT: usize = 110;

/// How a place names something, in the order the notice lists them: what fails only when
/// the program runs comes before what is only out of date.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum How {
    String,
    Data,
    Code,
    Comment,
    Document,
}

impl How {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::String => "in a string",
            Self::Data => "in data",
            Self::Comment => "in a comment",
            Self::Document => "in documentation",
        }
    }
}

pub(super) struct Place {
    pub(super) how: How,
    pub(super) path: String,
    pub(super) line: usize,
    pub(super) text: String,
    /// Whether the line writes the name after its type or module, as in
    /// `project_search::walk`, which names the definition as plainly as a distinctive name.
    pub(super) qualified: bool,
    /// Whether the line writes the name as a member of something: after a dot.
    pub(super) member: bool,
    /// Whether the line gives the name to something that reaches a member by its name, or
    /// names the definition's type too.
    pub(super) reaches: bool,
}

impl Place {
    pub(super) fn row(&self) -> String {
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
pub(super) fn order(places: &mut [Place]) {
    places.sort_by_cached_key(|place| (place.how, place.path.clone(), place.line));
}

/// Whether a file names one of the owners as a whole word, or none are known. Where other
/// files define a name too, a string in such a file more likely means this definition.
pub(super) fn names_owner(text: &str, owners: &BTreeSet<String>) -> bool {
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
pub(super) fn may_name(
    place: &Place,
    family: &str,
    name: &str,
    defined: &Defined,
    body: &str,
) -> bool {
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

pub(super) fn word_char(c: char) -> bool {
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

pub(super) fn count(text: &str, name: &str) -> usize {
    text.lines()
        .map(|line| occurrences(line, name).count())
        .sum()
}

/// How often each word stands whole in a text: for a name of word characters, the same as
/// `count`.
pub(super) fn words(text: &str) -> HashMap<&str, usize> {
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
pub(super) fn distinctive(name: &str) -> bool {
    name.contains('_')
        || name.chars().any(|c| c.is_ascii_digit())
        || name.chars().skip(1).any(char::is_uppercase) && name.chars().any(char::is_lowercase)
}

pub(super) fn extension(path: &str) -> String {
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
pub(super) fn scan(path: &str, text: &str, name: &str, defined: &Defined) -> Vec<Place> {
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

pub(super) enum Position<'a> {
    Code,
    Comment,
    /// Inside a string literal, with the literal's text.
    String(&'a str),
}

/// Whether the text at byte `at` of a line is code, a comment or inside a string. Only the
/// line itself is read, so this is a guess, and good enough for a notice.
pub(super) fn position<'a>(extension: &str, line: &'a str, at: usize) -> Position<'a> {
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
