//! Live, read-only source access for the local agent: listing, paged reads,
//! structural outlines and text search. Outlines are lexical hints, not a compiler.
use crate::{file_review, project_search};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;

const PAGE_LINES: usize = 180;
const PAGE_CHARS: usize = 48_000;
const OUTLINE_THRESHOLD: usize = 24_000;
const LONG_LINE: usize = 2_000;

pub struct Symbol {
    name: String,
    kind: &'static str,
    depth: usize,
    start: usize,
    end: usize,
    start_line: usize,
    end_line: usize,
}

pub fn list(project: &Path, path: &str, offset: usize) -> Result<Value, String> {
    let dir = if matches!(path, "" | ".") {
        project.to_path_buf()
    } else {
        file_review::target(project, path)?
    };
    let mut items = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|error| format!("{path}: {error}"))? {
        let entry = entry.map_err(|error| error.to_string())?;
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if kind.is_symlink() || !file_review::allowed_component(&name, kind.is_file()) {
            continue;
        }
        let name = if matches!(path, "" | ".") {
            name
        } else {
            format!("{path}/{name}")
        };
        items.push((kind.is_file(), name));
    }
    items.sort_by_key(|(file, name)| (*file, name.to_lowercase()));
    let total = items.len();
    let page: Vec<_> = items
        .into_iter()
        .skip(offset)
        .take(120)
        .map(|(file, name)| json!({"name":name, "directory":!file}))
        .collect();
    let next = offset + page.len();
    Ok(json!({
        "path":path, "items":page, "total":total,
        "next_offset":(next < total).then_some(next)
    }))
}

pub struct Read<'a> {
    pub start: Option<usize>,
    pub lines: Option<usize>,
    pub offset: Option<usize>,
    pub mode: &'a str,
    pub symbol: Option<&'a str>,
    pub occurrence: usize,
}

pub fn read(project: &Path, path: &str, request: &Read<'_>) -> Result<Value, String> {
    let text = file_review::read_lossy(project, path)?;
    match request.mode {
        "auto" | "source" => {}
        "outline" => return Ok(outline_page(path, &text, request.offset.unwrap_or(0))),
        other => return Err(format!("Unknown read mode: {other}")),
    }
    if let Some(symbol) = request.symbol {
        return read_symbol(path, &text, symbol, request);
    }
    let whole = request.start.is_none() && request.lines.is_none() && request.offset.is_none();
    if request.mode == "auto" && whole && text.len() > OUTLINE_THRESHOLD {
        let outline = outline_page(path, &text, 0);
        if outline["total_symbols"] != 0 {
            return Ok(outline);
        }
    }
    Ok(page(
        path,
        &text,
        request.start.unwrap_or(1),
        request.lines.unwrap_or(PAGE_LINES),
        request.offset.unwrap_or(0),
    ))
}

/// One numbered page. `offset` counts characters inside the page, so a minified
/// line can be read to its end.
fn page(path: &str, text: &str, start: usize, lines: usize, offset: usize) -> Value {
    let all: Vec<&str> = text.lines().collect();
    let start = start.max(1);
    let lines = lines.clamp(1, PAGE_LINES);
    if start > all.len() && !all.is_empty() {
        return json!({
            "path":path, "total_lines":all.len(), "lines":"", "offset":0, "next_offset":null,
            "notice":format!("Line {start} exceeds the end of the file. Valid range: 1–{}.", all.len())
        });
    }
    let numbered = all
        .iter()
        .enumerate()
        .skip(start - 1)
        .take(lines)
        .map(|(index, line)| format!("{}: {line}", index + 1))
        .collect::<Vec<_>>()
        .join("\n");
    let total = numbered.chars().count();
    let chunk: String = numbered.chars().skip(offset).take(PAGE_CHARS).collect();
    let end = offset + chunk.chars().count();
    let more = end < total;
    let next_line = start + lines;
    json!({
        "path":path, "total_lines":all.len(), "start":start, "requested_lines":lines,
        "lines":chunk, "offset":offset, "next_offset":more.then_some(end),
        "next_start_line":(!more && next_line <= all.len()).then_some(next_line)
    })
}

pub fn read_external(path: &Path, start: usize, lines: usize) -> Result<Value, String> {
    let text = file_review::read_bytes(path)?.ok_or("External file does not exist")?;
    let mut result = page(
        &path.to_string_lossy(),
        &String::from_utf8_lossy(&text),
        start,
        lines,
        0,
    );
    result["external"] = json!(true);
    Ok(result)
}

fn read_symbol(path: &str, text: &str, query: &str, request: &Read<'_>) -> Result<Value, String> {
    let (symbols, parser) = outline(path, text);
    let wanted = query.to_lowercase();
    let mut matches: Vec<&Symbol> = symbols
        .iter()
        .filter(|symbol| symbol.name.to_lowercase() == wanted)
        .collect();
    if matches.is_empty() {
        matches = symbols
            .iter()
            .filter(|symbol| symbol.name.to_lowercase().contains(&wanted))
            .collect();
    }
    if matches.is_empty() {
        return Ok(json!({"path":path, "error":"No matching structural symbol", "parser":parser}));
    }
    let symbol = *request
        .occurrence
        .checked_sub(1)
        .and_then(|index| matches.get(index))
        .ok_or_else(|| format!("Symbol occurrence out of range 1–{}", matches.len()))?;
    let long = text
        .lines()
        .skip(symbol.start_line - 1)
        .take(symbol.end_line + 1 - symbol.start_line)
        .any(|line| line.len() > LONG_LINE);
    let mut result = if long {
        // Minified source: return the structural range, not its whole physical line.
        let span = &text[symbol.start..symbol.end];
        let total = span.chars().count();
        let offset = request.offset.unwrap_or(0);
        let chunk: String = span.chars().skip(offset).take(PAGE_CHARS).collect();
        let end = offset + chunk.chars().count();
        json!({
            "path":path, "start":symbol.start_line, "lines":chunk, "offset":offset,
            "next_offset":(end < total).then_some(end), "next_start_line":null,
            "notice":"Exact source without line labels."
        })
    } else {
        let start = symbol.start_line.saturating_sub(2).max(1);
        page(
            path,
            text,
            start,
            request.lines.unwrap_or(symbol.end_line + 3 - start),
            request.offset.unwrap_or(0),
        )
    };
    result["symbol"] = describe(symbol);
    result["matching_symbols"] = json!(matches.len());
    result["parser"] = json!(parser);
    Ok(result)
}

fn describe(symbol: &Symbol) -> Value {
    json!({
        "name":symbol.name, "kind":symbol.kind, "depth":symbol.depth,
        "start_line":symbol.start_line, "end_line":symbol.end_line
    })
}

fn outline_page(path: &str, text: &str, offset: usize) -> Value {
    let (symbols, parser) = outline(path, text);
    let page: Vec<_> = symbols
        .iter()
        .skip(offset)
        .take(400)
        .map(describe)
        .collect();
    let next = offset + page.len();
    json!({
        "path":path, "kind":"outline", "parser":parser, "total_lines":text.lines().count(),
        "total_symbols":symbols.len(), "offset":offset,
        "next_offset":(next < symbols.len()).then_some(next), "symbols":page,
        "notice":"Use read with start and lines, symbol, or mode=source for exact source. An outline is not source."
    })
}

pub fn search(
    project: &Path,
    query: &str,
    regex: bool,
    scope: Option<&str>,
    offset: usize,
    mode: &str,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    if query.is_empty() || query.chars().count() > 500 {
        return Err("Use a search query of 1–500 characters".into());
    }
    if !matches!(mode, "hybrid" | "text" | "semantic") {
        return Err(format!("Unknown search mode: {mode}"));
    }
    let scope = scope.filter(|scope| !matches!(*scope, "" | "."));
    if let Some(scope) = scope
        && !file_review::target(project, scope)?.exists()
    {
        return Err(format!("Search path does not exist: {scope}"));
    }
    let pattern = if regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let expression = RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .map_err(|error| error.to_string())?;
    let mut matches = Vec::new();
    let mut structural = Vec::new();
    let mut seen = 0;
    let mut next = None;
    let wanted = query.to_lowercase();
    if mode != "semantic" || regex {
        project_search::walk(project, cancel, &mut |name| {
            if scope.is_some_and(|scope| !within(scope, &name)) {
                return Ok(true);
            }
            let Ok(text) = file_review::read_lossy(project, &name) else {
                return Ok(true);
            };
            let mut hit = false;
            'file: for (index, line) in text.lines().enumerate() {
                for found in expression.find_iter(line) {
                    hit = true;
                    seen += 1;
                    if seen <= offset {
                        continue;
                    }
                    if matches.len() >= 40 {
                        next = Some(seen - 1);
                        break 'file;
                    }
                    let before = line[..found.start()].chars().count();
                    let skip = before.saturating_sub(100);
                    let take = (before - skip + found.as_str().chars().count() + 120).min(500);
                    matches.push(json!({
                        "path":name, "line":index + 1, "column":before + 1,
                        "text":line.chars().skip(skip).take(take).collect::<String>()
                    }));
                }
            }
            if hit && !regex && mode == "hybrid" && offset == 0 && structural.len() < 12 {
                structural.extend(
                    outline(&name, &text)
                        .0
                        .iter()
                        .filter(|symbol| symbol.name.to_lowercase().contains(&wanted))
                        .take(12 - structural.len())
                        .map(|symbol| {
                            let mut value = describe(symbol);
                            value["path"] = json!(name);
                            value
                        }),
                );
            }
            Ok(next.is_none())
        })?;
    }
    let mut result = json!({"matches":matches, "offset":offset, "next_offset":next});
    if !structural.is_empty() {
        result["structural_matches"] = json!(structural);
    }
    if !regex
        && offset == 0
        && (mode == "semantic" || (mode == "hybrid" && result["matches"] == json!([])))
    {
        // The index covers the whole project; a scoped search stays literal.
        if scope.is_none() && query.len() <= 256 && query.chars().any(char::is_alphanumeric) {
            result["indexed_code"] = json!(project_search::search(project, query, cancel)?);
        }
    }
    Ok(result)
}

fn within(scope: &str, name: &str) -> bool {
    let (scope, name) = (
        scope.trim_end_matches('/').to_lowercase(),
        name.to_lowercase(),
    );
    name.strip_prefix(&scope)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub fn outline(path: &str, text: &str) -> (Vec<Symbol>, &'static str) {
    let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
    let lines = LineMap::new(text);
    match extension.to_ascii_lowercase().as_str() {
        "py" => (python(text, &lines), "Python indentation outline"),
        "html" | "htm" => (html(text, &lines), "HTML tags with CSS and script outlines"),
        "css" | "scss" => {
            let mut symbols = Vec::new();
            css(text, 0, text.len(), 0, &lines, &mut symbols);
            (symbols, "CSS brace outline")
        }
        "md" => (markdown(text, &lines), "Markdown headings"),
        extension @ ("rs" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "cs" | "go" | "java"
        | "c" | "cpp" | "h" | "hpp" | "sh" | "ps1") => {
            let mut symbols = Vec::new();
            lexical(
                text,
                0,
                text.len(),
                0,
                extension == "rs",
                &lines,
                &mut symbols,
            );
            (symbols, "Lexical declaration hints")
        }
        _ => (Vec::new(), "No structural parser for this file type"),
    }
}

struct LineMap(Vec<usize>);

impl LineMap {
    fn new(text: &str) -> Self {
        Self(
            std::iter::once(0)
                .chain(text.match_indices('\n').map(|(index, _)| index + 1))
                .collect(),
        )
    }

    fn line(&self, position: usize) -> usize {
        self.0.partition_point(|start| *start <= position)
    }

    fn symbol(
        &self,
        name: &str,
        kind: &'static str,
        depth: usize,
        start: usize,
        end: usize,
    ) -> Symbol {
        Symbol {
            name: name
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(200)
                .collect(),
            kind,
            depth,
            start,
            end,
            start_line: self.line(start),
            end_line: self.line(end.saturating_sub(1).max(start)),
        }
    }
}

fn python(text: &str, lines: &LineMap) -> Vec<Symbol> {
    static DECLARATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:async\s+)?(def|class)\s+(\w+)").unwrap());
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut position = 0;
    let mut content_end = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let indent = line.len() - line.trim_start().len();
            // A closing bracket at column zero still belongs to the open signature.
            if !trimmed.starts_with([')', ']', '}']) {
                while let Some((_, symbol)) = open.pop_if(|(level, _)| *level >= indent) {
                    symbols[symbol].end = content_end;
                }
            }
            if let Some(found) = DECLARATION.captures(line) {
                let kind = if &found[1] == "class" {
                    "class"
                } else {
                    "function"
                };
                open.push((indent, symbols.len()));
                symbols.push(lines.symbol(
                    &found[2],
                    kind,
                    open.len() - 1,
                    position + indent,
                    text.len(),
                ));
            }
            content_end = position + line.trim_end().len();
        }
        position += line.len();
    }
    for (_, symbol) in open {
        symbols[symbol].end = content_end;
    }
    for symbol in &mut symbols {
        symbol.end_line = lines.line(symbol.end.saturating_sub(1).max(symbol.start));
    }
    symbols
}

fn markdown(text: &str, lines: &LineMap) -> Vec<Symbol> {
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut position = 0;
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced
            && let Some((marks, title)) = line.split_once(' ')
            && (1..=6).contains(&marks.len())
            && marks.bytes().all(|byte| byte == b'#')
        {
            let depth = marks.len() - 1;
            for open in symbols.iter_mut().rev() {
                if open.end == text.len() && open.depth >= depth {
                    open.end = position;
                }
            }
            symbols.push(lines.symbol(title.trim(), "heading", depth, position, text.len()));
        }
        position += line.len();
    }
    for symbol in &mut symbols {
        symbol.end_line = lines.line(symbol.end.saturating_sub(1).max(symbol.start));
    }
    symbols
}

/// Hide comments and strings without moving any byte position.
fn mask(text: &str, rust: bool) -> Vec<u8> {
    let source = text.as_bytes();
    let mut out = source.to_vec();
    let mut index = 0;
    while index < source.len() {
        let rest = &source[index..];
        let end = if rest.starts_with(b"//") {
            index
                + rest
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .unwrap_or(rest.len())
        } else if rest.starts_with(b"/*") {
            text[index + 2..]
                .find("*/")
                .map_or(source.len(), |end| index + 2 + end + 2)
        } else if rest[0] == b'\'' && rust {
            // Distinguish a character literal from a lifetime.
            let mut chars = text[index + 1..].char_indices();
            match chars.next() {
                Some((_, '\\')) => text[index + 3..]
                    .find('\'')
                    .filter(|length| *length < 12)
                    .map_or(index + 1, |length| index + 3 + length + 1),
                Some((_, character))
                    if text[index + 1 + character.len_utf8()..].starts_with('\'') =>
                {
                    index + 2 + character.len_utf8()
                }
                _ => index + 1,
            }
        } else if matches!(rest[0], b'"' | b'\'') || (rest[0] == b'`' && !rust) {
            let quote = rest[0];
            let mut end = index + 1;
            while end < source.len() && source[end] != quote {
                if source[end] == b'\n' && quote == b'\'' {
                    break;
                }
                end += if source[end] == b'\\' { 2 } else { 1 };
            }
            (end + 1).min(source.len())
        } else {
            index += 1;
            continue;
        };
        for byte in &mut out[index..end.min(source.len())] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        index = end.max(index + 1);
    }
    // Non-ASCII identifiers are irrelevant to the hints; keep one byte per byte.
    for byte in &mut out {
        if !byte.is_ascii() {
            *byte = b'_';
        }
    }
    out
}

fn lexical(
    text: &str,
    from: usize,
    to: usize,
    depth: usize,
    rust: bool,
    lines: &LineMap,
    symbols: &mut Vec<Symbol>,
) {
    static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:class|interface|struct|enum|trait|namespace|mod|impl|function|fn|func|def)\s+([A-Za-z_$][\w$]*)",
            r"|\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=",
            r"|\b([A-Za-z_$][\w$]*)\s*\([^;{}\n]*\)\s*(?:=>\s*)?\{",
        ))
        .unwrap()
    });
    const CONTROL: &[&str] = &[
        "if", "for", "while", "switch", "catch", "with", "else", "try", "finally", "do", "return",
        "new", "match", "loop",
    ];
    let masked = mask(&text[from..to], rust);
    let masked = std::str::from_utf8(&masked).expect("masked source is ASCII");
    let bytes = masked.as_bytes();
    let mut pairs = std::collections::HashMap::new();
    let mut stack = Vec::new();
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => stack.push((*byte, index)),
            b')' | b']' | b'}' => {
                let opening = match byte {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                match stack.pop() {
                    Some((kind, start)) if kind == opening => {
                        pairs.insert(start, index + 1);
                    }
                    _ => stack.clear(),
                }
            }
            _ => {}
        }
    }
    let mut parents: Vec<usize> = Vec::new();
    for found in DECLARATION.captures_iter(masked) {
        let whole = found.get(0).expect("whole match");
        let name = (1..=3).find_map(|group| found.get(group)).expect("name");
        // Rust locals would drown the outline; keep items and blocks.
        if CONTROL.contains(&name.as_str()) || (rust && found.get(2).is_some()) {
            continue;
        }
        let mut end = None;
        if found.get(3).is_some() {
            end = pairs.get(&(whole.end() - 1)).copied();
        } else {
            let variable = found.get(2).is_some();
            let mut tail = whole.end();
            let stop = bytes
                .len()
                .min(tail + if variable { 48_000 } else { 2_000 });
            while tail < stop {
                match bytes[tail] {
                    b';' => {
                        end = variable.then_some(tail + 1);
                        break;
                    }
                    b'{' if !variable => {
                        end = pairs.get(&tail).copied();
                        break;
                    }
                    b'(' | b'[' | b'{' => match pairs.get(&tail) {
                        Some(after) => tail = *after,
                        None => break,
                    },
                    b'}' => break,
                    b',' | b'\n' if variable => break,
                    _ => tail += 1,
                }
            }
        }
        while parents.pop_if(|parent| *parent <= whole.start()).is_some() {}
        // A bare call followed by a block inside Rust code is not a declaration.
        if rust && found.get(3).is_some() {
            continue;
        }
        symbols.push(lines.symbol(
            &text[from + name.start()..from + name.end()],
            "declaration",
            depth + parents.len(),
            from + whole.start(),
            from + end.unwrap_or(whole.end()),
        ));
        if let Some(end) = end
            && masked[whole.start()..end].contains('{')
        {
            parents.push(end);
        }
    }
}

fn css(
    text: &str,
    from: usize,
    to: usize,
    depth: usize,
    lines: &LineMap,
    symbols: &mut Vec<Symbol>,
) {
    let bytes = text.as_bytes();
    let mut stack = Vec::new();
    let mut header = from;
    let mut index = from;
    while index < to {
        match bytes[index] {
            b'/' if text[index..to].starts_with("/*") => {
                let after = text[index + 2..to]
                    .find("*/")
                    .map_or(to, |end| index + 2 + end + 2);
                if text[header..index].trim().is_empty() {
                    header = after;
                }
                index = after;
                continue;
            }
            quote @ (b'"' | b'\'') => {
                index += 1;
                while index < to && bytes[index] != quote {
                    index += if bytes[index] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' => {
                let title = &text[header..index];
                let start = header + title.len() - title.trim_start().len();
                stack.push(symbols.len());
                symbols.push(lines.symbol(
                    title.trim(),
                    "css_rule",
                    depth + stack.len() - 1,
                    start.min(index),
                    to,
                ));
                header = index + 1;
            }
            b'}' => {
                if let Some(open) = stack.pop() {
                    symbols[open].end = index + 1;
                    symbols[open].end_line = lines.line(index);
                }
                header = index + 1;
            }
            b';' => header = index + 1,
            _ => {}
        }
        index += 1;
    }
}

fn html(text: &str, lines: &LineMap) -> Vec<Symbol> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)<!--.*?-->|<(/?)([A-Za-z][A-Za-z0-9:-]*)((?:"[^"]*"|'[^']*'|[^"'>])*)>"#)
            .unwrap()
    });
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:^|\s)(id|class)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).unwrap()
    });
    const VOID: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];
    let mut symbols = Vec::new();
    let mut stack: Vec<(String, usize)> = Vec::new();
    let mut position = 0;
    while let Some(found) = TAG.captures_at(text, position) {
        let whole = found.get(0).expect("whole match");
        position = whole.end();
        let Some(tag) = found.get(2) else { continue };
        let tag = tag.as_str().to_ascii_lowercase();
        if &found[1] == "/" {
            if let Some(open) = stack.iter().rposition(|(name, _)| *name == tag) {
                for (_, symbol) in stack.drain(open..) {
                    let symbol: &mut Symbol = &mut symbols[symbol];
                    symbol.end = whole.end();
                    symbol.end_line = lines.line(whole.end() - 1);
                }
            }
            continue;
        }
        let mut name = tag.clone();
        for wanted in ["id", "class"] {
            for attribute in ATTRIBUTE.captures_iter(&found[3]) {
                if !attribute[1].eq_ignore_ascii_case(wanted) {
                    continue;
                }
                let value = (2..=4)
                    .find_map(|group| attribute.get(group))
                    .map_or("", |value| value.as_str());
                if wanted == "id" {
                    name.push('#');
                    name.push_str(value);
                } else {
                    for class in value.split_whitespace().take(4) {
                        name.push('.');
                        name.push_str(class);
                    }
                }
            }
        }
        symbols.push(lines.symbol(
            &name,
            "html_element",
            stack.len(),
            whole.start(),
            whole.end(),
        ));
        if VOID.contains(&tag.as_str()) || found[3].ends_with('/') {
            continue;
        }
        stack.push((tag.clone(), symbols.len() - 1));
        if matches!(tag.as_str(), "script" | "style") {
            let close = format!("</{tag}");
            let end = text[position..]
                .to_ascii_lowercase()
                .find(&close)
                .map_or(text.len(), |end| position + end);
            if tag == "style" {
                css(text, position, end, stack.len(), lines, &mut symbols);
            } else {
                lexical(text, position, end, stack.len(), false, lines, &mut symbols);
            }
            position = end;
        }
    }
    symbols
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(path: &str, text: &str) -> Vec<(String, usize, usize)> {
        outline(path, text)
            .0
            .into_iter()
            .map(|symbol| (symbol.name, symbol.start_line, symbol.end_line))
            .collect()
    }

    fn request(symbol: Option<&str>) -> Read<'_> {
        Read {
            start: None,
            lines: None,
            offset: None,
            mode: "auto",
            symbol,
            occurrence: 1,
        }
    }

    #[test]
    fn outlines_cover_supported_languages() {
        assert_eq!(
            names(
                "a.py",
                "class A:\n    def one(self):\n        return 1\n\n    def two(self):\n        pass\n\nx = 1\n"
            ),
            [
                ("A".into(), 1, 6),
                ("one".into(), 2, 3),
                ("two".into(), 5, 6)
            ]
        );
        assert_eq!(
            names(
                "a.rs",
                "impl Foo {\n    fn a<'x>(b: &'x str) -> char {\n        '}'\n    }\n}\nfn c() {}\n"
            ),
            [("Foo".into(), 1, 5), ("a".into(), 2, 4), ("c".into(), 6, 6)]
        );
        assert_eq!(
            names(
                "a.html",
                "<html>\n<style>.x{color:red}</style>\n<button id=\"go\" class=\"a b\">x</button>\n<script>function run(){\n}</script>\n</html>"
            ),
            [
                ("html".into(), 1, 6),
                ("style".into(), 2, 2),
                (".x".into(), 2, 2),
                ("button#go.a.b".into(), 3, 3),
                ("script".into(), 4, 5),
                ("run".into(), 4, 5),
            ]
        );
        assert_eq!(
            names("a.md", "# A\ntext\n## B\nmore\n# C\n"),
            [("A".into(), 1, 4), ("B".into(), 3, 4), ("C".into(), 5, 5)]
        );
        // Multi-byte text must not break byte positions.
        assert_eq!(
            names("a.js", "// ääö\nconst työ = 'ä';\nfunction ok(){}\n")[0].0,
            "työ"
        );
    }

    #[test]
    fn large_files_are_outlined_and_fully_readable() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().canonicalize().unwrap();
        let body: String = (0..900)
            .map(|index| format!("fn item_{index}() {{\n    work({index});\n}}\n"))
            .collect();
        std::fs::write(project.join("big.rs"), &body).unwrap();
        let first = read(&project, "big.rs", &request(None)).unwrap();
        assert_eq!(first["kind"], "outline");
        assert_eq!(first["total_symbols"], 900);
        assert_eq!(first["next_offset"], 400);
        let symbol = read(&project, "big.rs", &request(Some("item_850"))).unwrap();
        assert!(symbol["lines"].as_str().unwrap().contains("work(850);"));
        let mut start = 1;
        let mut count = 0;
        loop {
            let page = read(
                &project,
                "big.rs",
                &Read {
                    start: Some(start),
                    ..request(None)
                },
            )
            .unwrap();
            count += page["lines"].as_str().unwrap().lines().count();
            match page["next_start_line"].as_u64() {
                Some(next) => start = next as usize,
                None => break,
            }
        }
        assert_eq!(count, 2700);
        assert!(read(&project, "../outside.rs", &request(None)).is_err());
    }

    #[test]
    fn search_paginates_scopes_and_reports_structure() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().canonicalize().unwrap();
        std::fs::create_dir(project.join("src")).unwrap();
        std::fs::write(project.join("src/a.rs"), "fn needle() {}\n".repeat(50)).unwrap();
        std::fs::write(project.join("b.py"), "needle = 1\n").unwrap();
        std::fs::write(project.join(".env"), "needle=secret\n").unwrap();
        let cancel = AtomicBool::new(false);
        let find = |query, regex, scope, offset| {
            search(&project, query, regex, scope, offset, "hybrid", &cancel)
        };
        let first = find("needle", false, Some("src"), 0).unwrap();
        assert_eq!(first["matches"].as_array().unwrap().len(), 40);
        assert_eq!(first["next_offset"], 40);
        assert_eq!(first["structural_matches"][0]["name"], "needle");
        let rest = find("needle", false, Some("src"), 40).unwrap();
        assert_eq!(rest["matches"].as_array().unwrap().len(), 10);
        let exact = find(r"^needle\s=", true, None, 0).unwrap();
        assert_eq!(exact["matches"][0]["path"], "b.py");
        assert!(
            !find("secret", false, None, 0)
                .unwrap()
                .to_string()
                .contains(".env")
        );
        assert!(find("x", false, Some("../"), 0).is_err());
    }
}
