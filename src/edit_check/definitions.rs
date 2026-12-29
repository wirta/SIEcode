// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a file defines that other files can name, and which part of it an edit changed.
use super::places::extension;
use crate::code_parser;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::LazyLock;

/// What a file defines under one name.
#[derive(Default)]
pub(super) struct Defined {
    /// Each function's parameter lists; none for other kinds.
    pub(super) lists: Option<BTreeSet<String>>,
    /// Where each function's header, up to the end of its parameters, lies in the text.
    pub(super) headers: Vec<(usize, usize)>,
    /// The types or modules that hold the definitions, such as `Renderer` for its field.
    pub(super) owners: BTreeSet<String>,
    /// Whether one of the definitions is a function or a macro.
    pub(super) callable: bool,
    /// Whether all of them stand in a module, not in a type.
    pub(super) free: bool,
}

/// Whether a definition of this kind stands in a type rather than in a module.
pub(super) fn in_type(kind: &str) -> bool {
    matches!(kind, "method" | "field" | "variant")
}

/// The type or module that a scope ends with, such as `Renderer` in `Drizzle::Renderer`.
pub(super) fn owner(scope: &str) -> &str {
    let last = scope
        .rsplit(['.', ':', '/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or_default();
    last.split(['<', '[', '(']).next().unwrap_or_default()
}

/// Whether the check reads what a file of this name defines.
pub fn defines(path: &str) -> bool {
    code_parser::supports(path) || shader(path)
}

/// The names a file defines, with each function's parameter lists. `tests` is what the user says
/// of whether it holds tests.
pub(super) fn definitions(
    path: &str,
    text: &str,
    tests: Option<bool>,
) -> BTreeMap<String, Defined> {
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
pub(super) fn changed_lines(before: &str, after: &str) -> (Range<usize>, Range<usize>) {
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
pub(super) fn parameters<'a>(signature: &'a str, name: &str) -> &'a str {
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

pub(super) fn shader(path: &str) -> bool {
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
pub(super) fn shader_names(text: &str) -> BTreeSet<String> {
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
