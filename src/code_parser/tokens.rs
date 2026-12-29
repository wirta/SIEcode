// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Splits source into tokens and matches its brackets.
use super::Style;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Word,
    Text,
    Number,
    Lifetime,
    /// `::`
    Colons,
    /// `->`
    Arrow,
    /// `=>`
    Fat,
    /// `==`, `+=` and similar, which are not assignments.
    Operator,
    Mark(u8),
}

#[derive(Clone, Copy)]
pub struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
    /// The column of the first token on a line. Python's bracketed lines continue the first.
    pub column: Option<usize>,
}

/// A string whose `{...}` holes contain code.
#[derive(Clone, Copy)]
struct Template {
    quote: u8,
    /// How many quotes open and close it.
    quotes: usize,
    /// `${` instead of `{`.
    dollar: bool,
    /// A backslash does not escape.
    verbatim: bool,
    multiline: bool,
}

struct Tokenizer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    style: Style,
    tokens: Vec<Token>,
    docs: HashMap<usize, String>,
    at: usize,
    line: usize,
    depth: usize,
    fresh: bool,
    /// Open holes and the bracket depth around each.
    holes: Vec<(usize, Template)>,
}

/// Comments are left out. Documentation is kept by the token that follows it.
pub fn tokenize(text: &str, style: Style) -> (Vec<Token>, HashMap<usize, String>) {
    let mut tokenizer = Tokenizer {
        text,
        bytes: text.as_bytes(),
        style,
        tokens: Vec::new(),
        docs: HashMap::new(),
        // Visual Studio begins its files with a byte order mark.
        at: text.len() - text.trim_start_matches('\u{feff}').len(),
        line: 0,
        depth: 0,
        fresh: true,
        holes: Vec::new(),
    };
    while tokenizer.at < text.len() {
        tokenizer.next();
    }
    (tokenizer.tokens, tokenizer.docs)
}

impl Tokenizer<'_> {
    fn byte(&self, offset: usize) -> u8 {
        self.bytes.get(self.at + offset).copied().unwrap_or(0)
    }

    fn rest(&self) -> &[u8] {
        &self.bytes[self.at..]
    }

    fn push(&mut self, kind: Kind, start: usize) {
        self.tokens.push(Token {
            kind,
            start,
            end: self.at,
            column: self.fresh.then(|| start.saturating_sub(self.line)),
        });
        self.fresh = false;
    }

    fn next(&mut self) {
        let python = self.style == Style::Python;
        let (byte, next) = (self.byte(0), self.byte(1));
        match byte {
            b'\n' => {
                self.at += 1;
                self.line = self.at;
                self.fresh = !python || self.depth == 0;
                return;
            }
            b'\\' if python && matches!(next, b'\n' | b'\r') => {
                self.at += if next == b'\r' { 3 } else { 2 };
                return;
            }
            _ if byte.is_ascii_whitespace() => {
                self.at += 1;
                return;
            }
            // A preprocessor line, or a PHP comment that is not an attribute.
            b'#' if python || (self.style == Style::Typed && self.fresh) => return self.comment(),
            b'#' if self.style == Style::Php && next != b'[' => return self.comment(),
            b'/' if !python && next == b'/' => return self.comment(),
            b'/' if !python && next == b'*' => return self.block_comment(),
            _ => {}
        }
        let start = self.at;
        if let Some((open, template)) = self.template() {
            self.at = open;
            return self.piece(start, template);
        }
        if let Some(end) = self.string() {
            self.at = end;
            return self.push(Kind::Text, start);
        }
        if byte == b'}'
            && let Some((depth, template)) = self.holes.last().copied()
            && depth + 1 == self.depth
        {
            self.holes.pop();
            self.depth -= 1;
            self.at += 1;
            self.push(Kind::Mark(b'}'), start);
            return self.piece(self.at, template);
        }
        if byte == b'/'
            && self.style == Style::Script
            && self.value_expected()
            && let Some(end) = self.expression()
        {
            self.at = end;
            return self.push(Kind::Text, start);
        }
        if byte == b'\'' && self.style == Style::Rust {
            self.at = self.word_end(self.at + 1);
            return self.push(Kind::Lifetime, start);
        }
        if byte.is_ascii_digit() {
            self.at = self.word_end(self.at);
            // `1.5` is one number, but `pair.0.1` is two.
            let member = self
                .tokens
                .last()
                .is_some_and(|last| last.kind == Kind::Mark(b'.'));
            if self.byte(0) == b'.' && self.byte(1).is_ascii_digit() && !member {
                self.at = self.word_end(self.at + 1);
            }
            return self.push(Kind::Number, start);
        }
        let prefix = match (self.style, byte) {
            (Style::Rust, b'r') if next == b'#' => 2,
            (Style::Typed, b'@') if word_byte(next) => 1,
            (Style::Script, b'#') if word_byte(next) => 1,
            _ => 0,
        };
        if prefix > 0 || word_byte(byte) {
            self.at = self.word_end(self.at + prefix);
            return self.push(Kind::Word, start);
        }
        let pair = match (byte, next) {
            (b':', b':') if !python => Some(Kind::Colons),
            (b'-', b'>') => Some(Kind::Arrow),
            (b'=', b'>') if !python => Some(Kind::Fat),
            // `List<int>= x` does not occur, but `Option<T>=` would only lose one link.
            (
                b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'&' | b'|',
                b'=',
            ) => Some(Kind::Operator),
            (b'&', b'&') | (b'?', b'?') => Some(Kind::Operator),
            (b'.', b'=') if self.style == Style::Php => Some(Kind::Operator),
            (b'|', b'|') if self.style != Style::Rust => Some(Kind::Operator),
            _ => None,
        };
        self.at += if pair.is_some() { 2 } else { 1 };
        match byte {
            b'(' | b'[' | b'{' => self.depth += 1,
            b')' | b']' | b'}' => self.depth = self.depth.saturating_sub(1),
            _ => {}
        }
        self.push(pair.unwrap_or(Kind::Mark(byte)), start);
    }

    fn comment(&mut self) {
        let end = self.text[self.at..]
            .find('\n')
            .map_or(self.text.len(), |end| self.at + end);
        let comment = &self.text[self.at..end];
        if let Some(text) = comment.strip_prefix("///")
            && !text.starts_with('/')
        {
            let doc = self.docs.entry(self.tokens.len()).or_default();
            // C# documentation is XML.
            let mut tag = false;
            doc.extend(text.trim().chars().filter(|character| match character {
                '<' if self.style == Style::Typed => {
                    tag = true;
                    false
                }
                '>' if tag => {
                    tag = false;
                    false
                }
                _ => !tag,
            }));
            doc.push('\n');
        }
        self.at = end;
    }

    fn block_comment(&mut self) {
        let start = self.at;
        let mut nested = 1;
        self.at += 2;
        while self.at < self.bytes.len() && nested > 0 {
            if self.style == Style::Rust && self.rest().starts_with(b"/*") {
                nested += 1;
                self.at += 2;
            } else if self.rest().starts_with(b"*/") {
                nested -= 1;
                self.at += 2;
            } else {
                self.at += 1;
            }
        }
        // The text after the last comment byte is always on a character boundary.
        let comment = &self.text[start..self.at];
        if matches!(self.style, Style::Script | Style::Php) && comment.starts_with("/**") {
            let text: Vec<_> = comment
                .trim_end_matches("*/")
                .lines()
                .map(|line| line.trim().trim_start_matches(['/', '*']).trim())
                .take_while(|line| !line.starts_with('@'))
                .collect();
            self.docs.insert(self.tokens.len(), text.join("\n"));
        }
    }

    fn word_end(&self, mut at: usize) -> usize {
        while self.bytes.get(at).is_some_and(|byte| word_byte(*byte)) {
            at += 1;
        }
        at
    }

    /// Whether a `/` here starts a regular expression rather than divides.
    fn value_expected(&self) -> bool {
        let Some(last) = self.tokens.last() else {
            return true;
        };
        match last.kind {
            Kind::Text | Kind::Number | Kind::Mark(b')' | b']' | b'}') => false,
            // A closing JSX tag.
            Kind::Mark(b'<') => false,
            Kind::Word => matches!(
                &self.text[last.start..last.end],
                "return" | "typeof" | "case" | "in" | "of" | "delete" | "void" | "throw" | "else"
            ),
            _ => true,
        }
    }

    fn expression(&self) -> Option<usize> {
        let mut at = self.at + 1;
        let mut class = false;
        while let Some(byte) = self.bytes.get(at) {
            match byte {
                b'\n' => return None,
                b'\\' => at += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => return Some(self.word_end(at + 1)),
                _ => {}
            }
            at += 1;
        }
        None
    }

    /// The content of an interpolated string that starts here.
    fn template(&self) -> Option<(usize, Template)> {
        let letters = self
            .rest()
            .iter()
            .take(3)
            .take_while(|byte| byte.is_ascii_alphabetic() || matches!(byte, b'$' | b'@'))
            .count();
        let quote = self.byte(letters);
        let prefix = &self.rest()[..letters];
        let count = |quote| {
            self.rest()[letters..]
                .iter()
                .take_while(|byte| **byte == quote)
                .count()
        };
        let plain = Template {
            quote,
            quotes: 1,
            dollar: false,
            verbatim: false,
            multiline: false,
        };
        let template = match (self.style, quote) {
            (Style::Script, b'`') if letters == 0 => Template {
                dollar: true,
                multiline: true,
                ..plain
            },
            (Style::Typed, b'"') if prefix.contains(&b'$') => {
                let quotes = if count(quote) >= 3 { count(quote) } else { 1 };
                Template {
                    quotes,
                    verbatim: quotes > 1 || prefix.contains(&b'@'),
                    multiline: quotes > 1 || prefix.contains(&b'@'),
                    ..plain
                }
            }
            (Style::Python, b'"' | b'\'')
                if matches!(prefix.to_ascii_lowercase().as_slice(), b"f" | b"rf" | b"fr") =>
            {
                let quotes = if count(quote) >= 3 { 3 } else { 1 };
                Template {
                    quotes,
                    multiline: quotes > 1,
                    ..plain
                }
            }
            _ => return None,
        };
        Some((self.at + letters + template.quotes, template))
    }

    /// The text of an interpolated string up to its next hole or its end.
    fn piece(&mut self, start: usize, template: Template) {
        while self.at < self.bytes.len() {
            let byte = self.byte(0);
            if byte == b'\\' && !template.verbatim {
                self.at += 2;
            } else if byte == template.quote
                && self
                    .rest()
                    .iter()
                    .take(template.quotes)
                    .filter(|byte| **byte == template.quote)
                    .count()
                    == template.quotes
            {
                if template.verbatim && template.quotes == 1 && self.byte(1) == template.quote {
                    self.at += 2;
                    continue;
                }
                self.at += template.quotes;
                break;
            } else if byte == b'\n' && !template.multiline {
                break;
            } else if !template.dollar && byte == b'{' && self.byte(1) == b'{' {
                self.at += 2;
            } else if template.dollar && byte == b'$' && self.byte(1) == b'{'
                || !template.dollar && byte == b'{'
            {
                self.at += usize::from(template.dollar);
                self.push(Kind::Text, start);
                let open = self.at;
                self.at += 1;
                self.push(Kind::Mark(b'{'), open);
                self.holes.push((self.depth, template));
                self.depth += 1;
                return;
            } else {
                self.at += 1;
            }
        }
        self.at = self.at.min(self.bytes.len());
        self.push(Kind::Text, start);
    }

    /// The end of an ordinary string or character literal that starts here.
    fn string(&self) -> Option<usize> {
        let letters = self
            .rest()
            .iter()
            .take(3)
            .take_while(|byte| byte.is_ascii_alphabetic() || **byte == b'@')
            .count();
        let prefix = &self.rest()[..letters];
        let open = self.at + letters;
        let quote = *self.bytes.get(open)?;
        match self.style {
            Style::Rust => self.rust_string(prefix, open),
            Style::Python => {
                let known = prefix
                    .iter()
                    .all(|byte| b"rbu".contains(&byte.to_ascii_lowercase()));
                if !known || !matches!(quote, b'"' | b'\'') {
                    return None;
                }
                let triple = [quote; 3];
                if self.bytes[open..].starts_with(&triple) {
                    return Some(self.closing(open + 3, &triple));
                }
                // An unclosed string ends with its line.
                Some(self.line_string(open).unwrap_or_else(|| {
                    self.text[open..]
                        .find('\n')
                        .map_or(self.text.len(), |end| open + end)
                }))
            }
            Style::Typed => {
                if prefix == b"@" && quote == b'"' {
                    let mut at = open + 1;
                    while at < self.bytes.len() {
                        if self.bytes[at] == b'"' {
                            if self.bytes.get(at + 1) != Some(&b'"') {
                                return Some(at + 1);
                            }
                            at += 1;
                        }
                        at += 1;
                    }
                    return Some(self.bytes.len());
                }
                if letters > 0 {
                    return None;
                }
                let quotes = self.rest().iter().take_while(|byte| **byte == b'"').count();
                if quotes >= 3 {
                    return Some(self.closing(open + quotes, &vec![b'"'; quotes]));
                }
                self.line_string(open)
            }
            // An apostrophe in JSX text does not close on its line.
            Style::Script if letters == 0 => self.line_string(open),
            Style::Script => None,
            Style::Php if letters > 0 => None,
            Style::Php if self.rest().starts_with(b"<<<") => self.heredoc(),
            // PHP strings go on over lines.
            Style::Php if matches!(quote, b'"' | b'\'') => {
                let mut at = open + 1;
                while let Some(byte) = self.bytes.get(at) {
                    match byte {
                        b'\\' => at += 2,
                        _ if *byte == quote => return Some(at + 1),
                        _ => at += 1,
                    }
                }
                Some(self.bytes.len())
            }
            Style::Php => None,
        }
    }

    /// The end of a PHP heredoc or nowdoc: the line that starts with its label.
    fn heredoc(&self) -> Option<usize> {
        let line_end = |at: usize| {
            self.text[at..]
                .find('\n')
                .map_or(self.text.len(), |end| at + end)
        };
        let first = line_end(self.at);
        let label = self.text[self.at + 3..first]
            .trim()
            .trim_matches(['"', '\'']);
        if label.is_empty() || !label.bytes().all(word_byte) {
            return None;
        }
        let mut at = first + 1;
        while at < self.bytes.len() {
            let end = line_end(at);
            let line = &self.text[at..end];
            let indent = line.len() - line.trim_start().len();
            if let Some(rest) = line.trim_start().strip_prefix(label)
                && !rest.bytes().next().is_some_and(word_byte)
            {
                return Some(at + indent + label.len());
            }
            at = end + 1;
        }
        Some(self.bytes.len())
    }

    fn closing(&self, mut at: usize, close: &[u8]) -> usize {
        while at < self.bytes.len() {
            if self.bytes[at..].starts_with(close) {
                return at + close.len();
            }
            // Raw C# strings have no escapes, but a backslash before their end is rare.
            at += if self.bytes[at] == b'\\' && self.style == Style::Python {
                2
            } else {
                1
            };
        }
        self.bytes.len()
    }

    fn line_string(&self, open: usize) -> Option<usize> {
        let quote = *self.bytes.get(open)?;
        if !matches!(quote, b'"' | b'\'') {
            return None;
        }
        let mut at = open + 1;
        while let Some(byte) = self.bytes.get(at) {
            match byte {
                b'\n' => return None,
                b'\\' if self.bytes.get(at + 1) == Some(&b'\r') => at += 3,
                b'\\' => at += 2,
                _ if *byte == quote => return Some(at + 1),
                _ => at += 1,
            }
        }
        None
    }

    fn rust_string(&self, prefix: &[u8], open: usize) -> Option<usize> {
        if matches!(prefix, b"r" | b"br" | b"cr") {
            let marks = self.bytes[open..]
                .iter()
                .take_while(|byte| **byte == b'#')
                .count();
            if self.bytes.get(open + marks) != Some(&b'"') {
                return None;
            }
            let close = format!("\"{}", "#".repeat(marks));
            return Some(self.closing(open + marks + 1, close.as_bytes()));
        }
        if !matches!(prefix, b"" | b"b" | b"c") {
            return None;
        }
        match self.bytes.get(open)? {
            b'"' => {
                let mut at = open + 1;
                while at < self.bytes.len() && self.bytes[at] != b'"' {
                    at += if self.bytes[at] == b'\\' { 2 } else { 1 };
                }
                Some((at + 1).min(self.bytes.len()))
            }
            // A character literal closes; a lifetime does not.
            b'\'' if prefix != b"c" => {
                let mut characters = self.text[open + 1..].chars();
                let first = characters.next()?;
                let mut rest = open + 1 + first.len_utf8();
                if first != '\\' {
                    return (characters.next() == Some('\'')).then_some(rest + 1);
                }
                // The escaped character may itself be a quote.
                rest += characters.next()?.len_utf8();
                self.text[rest..]
                    .find('\'')
                    .filter(|length| *length < 12)
                    .map(|length| rest + length + 1)
            }
            _ => None,
        }
    }
}

fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
}

/// Matching brackets, and the bracket that closes the group around each token.
pub struct Groups {
    pub pair: Vec<usize>,
    pub close: Vec<usize>,
}

impl Groups {
    pub fn new(tokens: &[Token]) -> Self {
        let end = tokens.len();
        let mut pair = vec![end; end];
        let mut open: Vec<(u8, usize)> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            match token.kind {
                Kind::Mark(mark @ (b'(' | b'[' | b'{')) => open.push((mark, index)),
                Kind::Mark(mark @ (b')' | b']' | b'}')) => {
                    let wanted = match mark {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    // Skip unclosed brackets instead of losing the rest of a broken file.
                    if let Some(position) = open.iter().rposition(|(mark, _)| *mark == wanted) {
                        let (_, start) = open[position];
                        open.truncate(position);
                        pair[start] = index;
                        pair[index] = start;
                    }
                }
                _ => {}
            }
        }
        let mut close = vec![end; end];
        let mut around: Vec<usize> = Vec::new();
        for index in 0..end {
            while around.last().is_some_and(|last| *last <= index) {
                around.pop();
            }
            close[index] = around.last().copied().unwrap_or(end);
            let opens = matches!(tokens[index].kind, Kind::Mark(b'(' | b'[' | b'{'));
            if opens && pair[index] < end {
                around.push(pair[index]);
            }
        }
        Self { pair, close }
    }
}
