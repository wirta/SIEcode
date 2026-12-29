// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! PHP namespaces, classes and functions, and the WordPress hooks that connect code by name.
//!
//! A hook is a definition named after the hook, one for each place that registers a callback
//! for it, in the module `php::hook`. The definition uses the callback, and the code that runs
//! the hook calls the definition, so the map leads from `do_action('init')` to every handler.
use super::{Context, Kind, Parser, Variables, extend, join, last};

const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "static",
    "abstract",
    "final",
    "readonly",
    "var",
];
/// WordPress calls that register a callback for a hook by its name.
const REGISTER: &[&str] = &["add_action", "add_filter", "add_shortcode"];
/// WordPress calls that run the callbacks registered for a hook.
const RUN: &[&str] = &[
    "do_action",
    "do_action_ref_array",
    "do_action_deprecated",
    "apply_filters",
    "apply_filters_ref_array",
    "apply_filters_deprecated",
];
/// The module the hooks are defined in, below the root.
const HOOKS: &str = "hook";

/// The code of a PHP file with the same byte positions: the text outside its tags becomes
/// spaces, and a closing tag ends a statement, as it does in PHP.
pub fn code(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let blank = |out: &mut Vec<u8>, part: &[u8]| {
        out.extend(part.iter().map(|byte| match byte {
            b'\n' | b'\r' => *byte,
            _ => b' ',
        }));
    };
    let mut at = 0;
    while at < bytes.len() {
        // Outside the tags.
        let open = text[at..]
            .find("<?")
            .map_or(bytes.len(), |found| at + found);
        blank(&mut out, &bytes[at..open]);
        if open >= bytes.len() {
            break;
        }
        // Compared as bytes, since any character can follow a short tag.
        let tag = &bytes[open..];
        let length = if tag.len() >= 5 && tag[..5].eq_ignore_ascii_case(b"<?php") {
            5
        } else if tag.starts_with(b"<?=") {
            3
        } else {
            2
        };
        blank(&mut out, &bytes[open..open + length]);
        at = open + length;
        // Inside: find the closing tag outside strings and block comments.
        let mut quote = None;
        let mut close = bytes.len();
        let mut index = at;
        while index < bytes.len() {
            let byte = bytes[index];
            match quote {
                Some(_) if byte == b'\\' => index += 1,
                Some(open) if byte == open => quote = None,
                Some(_) => {}
                None if byte == b'"' || byte == b'\'' => quote = Some(byte),
                None if bytes[index..].starts_with(b"/*") => {
                    index = text[index + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |end| index + 2 + end + 1);
                }
                None if bytes[index..].starts_with(b"?>") => {
                    close = index;
                    break;
                }
                // A line comment ends with its line or with a closing tag.
                None if bytes[index..].starts_with(b"//")
                    || byte == b'#' && bytes.get(index + 1) != Some(&b'[') =>
                {
                    let line = text[index..]
                        .find('\n')
                        .map_or(bytes.len(), |end| index + end);
                    match text[index..line].find("?>") {
                        Some(found) => {
                            close = index + found;
                            break;
                        }
                        None => index = line,
                    }
                }
                None => {}
            }
            index += 1;
        }
        let close = close.min(bytes.len());
        out.extend_from_slice(&bytes[at..close]);
        if close >= bytes.len() {
            break;
        }
        out.extend_from_slice(b"; ");
        at = close + 2;
    }
    // Only ASCII bytes were replaced, by ASCII, and whole characters were kept.
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

impl Parser<'_> {
    /// A file, whose namespaces either hold the rest of it or a braced block each.
    pub(super) fn php_file(&mut self, mut at: usize, end: usize, top: &Context) {
        let mut context = top.clone();
        while at < end {
            let found = (at..end)
                .find(|index| self.php_namespace(*index))
                .unwrap_or(end);
            self.scan(at, found, &context, &mut Vec::new());
            if found >= end {
                return;
            }
            let (path, next) = if self.mark(found + 1, b'{') {
                (String::new(), found + 1)
            } else {
                self.path(found + 1, end)
            };
            let scope = match path.as_str() {
                "" => self.names.root.clone(),
                path => join(&self.names.root, path),
            };
            let inner = Context {
                scope: scope.clone(),
                home: scope,
                ..top.clone()
            };
            if self.mark(next, b'{') {
                let close = self.closing(next, end);
                self.scan(next + 1, close, &inner, &mut Vec::new());
                at = close + 1;
            } else {
                context = inner;
                at = next + 1;
            }
        }
    }

    /// A namespace declaration, which only stands outside every bracket.
    fn php_namespace(&self, at: usize) -> bool {
        self.is(at, "namespace")
            && self.groups.close.get(at) == Some(&self.tokens.len())
            && (self.word(at + 1).is_some() || self.mark(at + 1, b'{'))
    }

    pub(super) fn php_statement(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<usize> {
        let word = self.word(at)?;
        match word {
            "function" => {
                let place = at + 1 + usize::from(self.mark(at + 1, b'&'));
                if self.mark(place, b'(') {
                    return Some(self.php_closure(place, end, context, variables));
                }
                if self.word(place).is_some() && self.mark(place + 1, b'(') {
                    let doc = self.doc(at);
                    return Some(self.php_function(at, place, end, context, doc, false));
                }
                Some(at + 1)
            }
            "fn" if self.mark(at + 1, b'(') => {
                let close = self.closing(at + 1, end);
                let fat = self.find(close + 1, end, |kind| {
                    matches!(kind, Kind::Fat | Kind::Mark(b';' | b','))
                });
                if self.kind(fat) != Some(Kind::Fat) {
                    return Some(at + 1);
                }
                self.types(context, close + 1, fat);
                let visible = (close, self.arrow_end(fat));
                self.parameters((at + 1, close), context, variables, visible);
                Some(fat + 1)
            }
            "abstract" | "final" | "readonly" => {
                let mut keyword = at;
                while matches!(self.word(keyword), Some("abstract" | "final" | "readonly")) {
                    keyword += 1;
                }
                let doc = self.doc(at);
                self.is(keyword, "class")
                    .then(|| self.php_class(at, keyword, end, context, doc))
            }
            "class" | "interface" | "trait" | "enum"
                if self.name(at + 1).is_some()
                    && at.checked_sub(1).and_then(|before| self.kind(before))
                        != Some(Kind::Colons) =>
            {
                let doc = self.doc(at);
                Some(self.php_class(at, at, end, context, doc))
            }
            "use" if context.symbol.is_none() => Some(self.php_use(at, end, context)),
            "const" if context.owner.is_none() => {
                let stop = self.find_mark(at, end, b';');
                let doc = self.doc(at);
                self.php_constants(at, at + 1, stop, context, doc);
                Some(stop + 1)
            }
            "define" if self.mark(at + 1, b'(') => {
                let close = self.closing(at + 1, end);
                let parts = self.parts(at + 2, close);
                if let Some(&(from, to)) = parts.first()
                    && let Some(name) = self.php_literal(from, to)
                {
                    // Constants are global, whichever namespace defines them.
                    let root = self.names.root.clone();
                    let global = Context {
                        scope: root.clone(),
                        home: root,
                        owner: None,
                        ..context.clone()
                    };
                    let doc = self.doc(at);
                    self.define(&global, &name, "field", (at, close + 1, close + 1), doc);
                }
                None
            }
            "new" => {
                let place = at + usize::from(self.mark(at + 1, b'\\'));
                if self.name(place + 1).is_none() {
                    return Some(at + 1);
                }
                Some(self.construct(place, end, context, variables).0)
            }
            "static" if self.kind(at + 1) == Some(Kind::Colons) => Some(
                self.postfix(at + 1, end, context.own(), context, variables)
                    .0,
            ),
            "instanceof" => {
                let place = at + 1 + usize::from(self.mark(at + 1, b'\\'));
                if self.name(place).is_none() {
                    return Some(at + 1);
                }
                let (path, next) = self.path(place, end);
                self.link(context, "type", &path, place);
                Some(next)
            }
            "catch" if self.mark(at + 1, b'(') => {
                let close = self.closing(at + 1, end);
                let visible = (close, self.after(close + 1));
                self.parameters((at + 1, close), context, variables, visible);
                Some(close + 1)
            }
            _ if REGISTER.contains(&word) && self.mark(at + 1, b'(') => {
                self.php_hook(at, end, context, variables)
            }
            _ if RUN.contains(&word) && self.mark(at + 1, b'(') => {
                let close = self.closing(at + 1, end);
                if let Some(&(from, to)) = self.parts(at + 2, close).first()
                    && let Some(hook) = self.php_literal(from, to)
                {
                    let target = join(&join(&self.names.root, HOOKS), &hook);
                    self.push_link(context, "call", target, &hook, from);
                }
                // The call itself and its arguments are read as usual.
                None
            }
            _ if word.starts_with('$') && self.mark(at + 1, b'=') => {
                let (next, value) = self.value(at + 2, end, context, variables);
                let visible = (at + 1, self.block_end(at));
                self.bind(variables, word, value, visible);
                Some(next)
            }
            _ => None,
        }
    }

    /// The text of a string written as one literal, without variables in it.
    fn php_literal(&self, from: usize, to: usize) -> Option<String> {
        if to != from + 1 || self.kind(from) != Some(Kind::Text) {
            return None;
        }
        let source = self.source(from, to);
        let quote = source.chars().next()?;
        let inner = source.get(1..source.len().checked_sub(1)?)?;
        let variable = quote == '"' && (inner.contains('$') || inner.contains('{'));
        (matches!(quote, '"' | '\'') && !variable && !inner.is_empty()).then(|| inner.to_owned())
    }

    /// `add_action('hook', callback, ...)`: a definition of the hook that uses the callback.
    fn php_hook(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<usize> {
        let close = self.closing(at + 1, end);
        let parts = self.parts(at + 2, close);
        let &(from, to) = parts.first()?;
        let hook = self.php_literal(from, to)?;
        let module = join(&self.names.root, HOOKS);
        let place = Context {
            scope: module.clone(),
            home: module,
            owner: None,
            ..context.clone()
        };
        let stop = close + 1 + usize::from(self.mark(close + 1, b';'));
        let doc = self.doc(at);
        let symbol = self.define(&place, &hook, "hook", (at, close + 1, stop), doc);
        let inner = Context {
            symbol: Some(symbol),
            ..context.clone()
        };
        if let Some(&(from, to)) = parts.get(1) {
            self.php_callback(from, to, &inner, variables);
        }
        for &(from, to) in parts.iter().skip(2) {
            self.scan(from, to, &inner, variables);
        }
        Some(stop)
    }

    /// What a callback names: `'function'`, `'Class::method'`, `[$this, 'method']`,
    /// `[Class::class, 'method']` or a closure.
    fn php_callback(
        &mut self,
        from: usize,
        to: usize,
        context: &Context,
        variables: &mut Variables,
    ) {
        // A name in a string is always from the global namespace.
        if let Some(name) = self.php_literal(from, to) {
            let path = name.trim_start_matches('\\').replace('\\', "::");
            let target = join(&self.names.root, &path);
            let called = last(&target).to_owned();
            self.push_link(context, "call", target, &called, from);
            return;
        }
        let open = if self.mark(from, b'[') {
            from
        } else if self.is(from, "array") && self.mark(from + 1, b'(') {
            from + 1
        } else {
            return self.scan(from, to, context, variables);
        };
        let close = self.closing(open, to);
        let items = self.parts(open + 1, close);
        let method = match items.as_slice() {
            [_, (from, to)] => self.php_literal(*from, *to).map(|name| (name, *from)),
            _ => None,
        };
        let Some((method, place)) = method else {
            return self.scan(from, to, context, variables);
        };
        let (start, stop) = items[0];
        let own = matches!(self.word(start), Some("$this" | "__CLASS__"))
            || matches!(self.word(start), Some("self" | "static"))
                && self.kind(start + 1) == Some(Kind::Colons);
        if own {
            let receiver = context.own();
            return self.member(context, "method", receiver.as_deref(), &method, place);
        }
        if let Some(class) = self.php_literal(start, stop) {
            let path = class.trim_start_matches('\\').replace('\\', "::");
            let target = join(&join(&self.names.root, &path), &method);
            return self.push_link(context, "call", target, &method, place);
        }
        let first = start + usize::from(self.mark(start, b'\\'));
        if let Some(word) = self.word(first) {
            if word.starts_with('$') {
                let receiver = self
                    .variable(variables, word, first)
                    .and_then(|variable| variable.value.clone());
                return self.member(context, "method", receiver.as_deref(), &method, place);
            }
            let (path, _) = self.path(first, stop);
            if let Some(class) = path.strip_suffix("::class") {
                let target = extend(&self.known(context, class), Some(&method));
                return self.push_link(context, "call", target, &method, place);
            }
        }
        self.scan(from, to, context, variables);
    }

    /// A class, an interface, a trait or an enum, from its modifiers at `head`.
    fn php_class(
        &mut self,
        head: usize,
        at: usize,
        end: usize,
        context: &Context,
        doc: String,
    ) -> usize {
        let place = at + 1;
        let Some(name) = self.word(place) else {
            return at + 1;
        };
        let kind = match self.word(at) {
            Some("interface") => "interface",
            Some("trait") => "trait",
            Some("enum") => "enum",
            _ => "class",
        };
        let body = self.find(place, end, |kind| matches!(kind, Kind::Mark(b'{' | b';')));
        let close = if self.mark(body, b'{') {
            self.closing(body, end)
        } else {
            body
        };
        let next = (close + 1).min(end);
        let symbol = self.define(context, name, kind, (head, body, next), doc);
        let inner = context.inside_type(name, symbol);
        self.names.types.insert(inner.home.clone());
        // `extends` and `implements`, and the type an enum is backed by.
        let mut index = place + 1;
        while index < body {
            if self.name(index).is_some() {
                let (path, after) = self.path(index, body);
                self.link(&inner, "implements", &path, index);
                index = after;
            } else {
                index += 1;
            }
        }
        if self.mark(body, b'{') {
            self.php_members(body + 1, close, &inner);
        }
        next
    }

    /// The members of a class: methods, properties, constants, cases and used traits.
    fn php_members(&mut self, mut at: usize, end: usize, context: &Context) {
        while at < end {
            let start = at;
            let doc = self.doc(start);
            let mut head = at;
            while self.mark(head, b'#') && self.mark(head + 1, b'[') {
                head = self.after(head + 1);
            }
            while self
                .word(head)
                .is_some_and(|word| MODIFIERS.contains(&word))
            {
                head += 1;
            }
            if head >= end {
                return;
            }
            let stop = self.find(head, end, |kind| matches!(kind, Kind::Mark(b';' | b'{')));
            match self.word(head) {
                Some("function") => {
                    let place = head + 1 + usize::from(self.mark(head + 1, b'&'));
                    if self.word(place).is_some() && self.mark(place + 1, b'(') {
                        at = self.php_function(start, place, end, context, doc, true);
                    } else {
                        at = stop + 1;
                    }
                    continue;
                }
                Some("use") => {
                    let mut index = head + 1;
                    while index < stop {
                        if self.name(index).is_some() {
                            let (path, after) = self.path(index, stop);
                            self.link(context, "implements", &path, index);
                            index = after;
                        } else {
                            index += 1;
                        }
                    }
                    at = if self.mark(stop, b'{') {
                        self.after(stop)
                    } else {
                        stop + 1
                    };
                    continue;
                }
                Some("const") => {
                    self.php_constants(start, head + 1, stop, context, doc);
                    at = stop + 1;
                    continue;
                }
                Some("case") => {
                    if let Some(name) = self.word(head + 1) {
                        let symbol =
                            self.define(context, name, "variant", (start, stop, stop + 1), doc);
                        let inner = Context {
                            symbol: Some(symbol),
                            ..context.clone()
                        };
                        self.scan(head + 2, stop, &inner, &mut Vec::new());
                    }
                    at = stop + 1;
                    continue;
                }
                _ => {}
            }
            // Properties: `?Type $name = value, $other;`
            let stop = self.find_mark(head, end, b';');
            for (index, (from, to)) in self.parts(head, stop).into_iter().enumerate() {
                let Some(place) = (from..to).find(|at| self.php_variable(*at)) else {
                    continue;
                };
                let name = self.word(place).unwrap_or_default().trim_start_matches('$');
                let first = if index == 0 { start } else { from };
                let symbol =
                    self.define(context, name, "field", (first, place + 1, to), doc.clone());
                let inner = Context {
                    symbol: Some(symbol),
                    ..context.clone()
                };
                if from < place {
                    self.out.definitions[symbol].returns = self.type_text(&inner, from, place);
                    self.types(&inner, from, place);
                }
                self.scan(place + 1, to, &inner, &mut Vec::new());
            }
            at = stop + 1;
        }
    }

    fn php_variable(&self, at: usize) -> bool {
        self.word(at).is_some_and(|word| word.starts_with('$'))
    }

    /// `const A = 1, B = 2` from `from` to the semicolon; the first starts at `head`.
    fn php_constants(
        &mut self,
        head: usize,
        from: usize,
        stop: usize,
        context: &Context,
        doc: String,
    ) {
        for (index, (part, to)) in self.parts(from, stop).into_iter().enumerate() {
            let equals = self.find_mark(part, to, b'=');
            let Some(name) = equals.checked_sub(1).and_then(|place| self.word(place)) else {
                continue;
            };
            if equals <= part {
                continue;
            }
            let first = if index == 0 { head } else { part };
            let symbol = self.define(context, name, "field", (first, equals, to), doc.clone());
            let inner = Context {
                symbol: Some(symbol),
                ..context.clone()
            };
            self.scan(equals + 1, to, &inner, &mut Vec::new());
        }
    }

    /// A function or a method whose name is at `place`; its declaration starts at `head`.
    fn php_function(
        &mut self,
        head: usize,
        place: usize,
        end: usize,
        context: &Context,
        doc: String,
        method: bool,
    ) -> usize {
        let name = self.word(place).unwrap_or_default();
        let open = place + 1;
        let close = self.closing(open, end);
        let body = self.find(close + 1, end, |kind| {
            matches!(kind, Kind::Mark(b'{' | b';'))
        });
        let next = if self.mark(body, b'{') {
            self.after(body)
        } else {
            body + 1
        }
        .min(end);
        let kind = if method { "method" } else { "fn" };
        let symbol = self.define(context, name, kind, (head, body, next), doc);
        let inner = context.inside(name, symbol);
        if let Some(colon) = (close + 1..body).find(|at| self.mark(*at, b':')) {
            self.out.definitions[symbol].returns = self.type_text(&inner, colon + 1, body);
            self.types(&inner, colon + 1, body);
        }
        let mut variables = Vec::new();
        self.parameters((open, close), &inner, &mut variables, (close, next));
        // Constructor parameters with a visibility are also properties.
        if method && name == "__construct" {
            for (from, to) in self.parts(open + 1, close) {
                let promoted = (from..to)
                    .any(|at| matches!(self.word(at), Some("public" | "protected" | "private")));
                let Some(place) = (from..to).find(|at| self.php_variable(*at)) else {
                    continue;
                };
                if !promoted {
                    continue;
                }
                let name = self.word(place).unwrap_or_default().trim_start_matches('$');
                let field =
                    self.define(context, name, "field", (from, place + 1, to), String::new());
                let mut start = from;
                while self.mark(start, b'#')
                    || matches!(
                        self.word(start),
                        Some("public" | "protected" | "private" | "readonly")
                    )
                {
                    start = if self.mark(start, b'#') {
                        self.after(start + 1)
                    } else {
                        start + 1
                    };
                }
                if start < place {
                    self.out.definitions[field].returns = self.type_text(context, start, place);
                }
            }
        }
        if self.mark(body, b'{') {
            self.scan(body + 1, next, &inner, &mut variables);
        }
        next
    }

    /// `function (...) use (...) { ... }`, whose parameters are visible in its body.
    fn php_closure(
        &mut self,
        open: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let close = self.closing(open, end);
        let body = self.find(close + 1, end, |kind| {
            matches!(kind, Kind::Mark(b'{' | b';'))
        });
        if !self.mark(body, b'{') {
            return close + 1;
        }
        let next = self.after(body);
        if let Some(colon) = (close + 1..body).find(|at| self.mark(*at, b':')) {
            self.types(context, colon + 1, body);
        }
        self.parameters((open, close), context, variables, (close, next));
        self.scan(body + 1, next, context, variables);
        next
    }

    /// `use Name\Space\Type;`, `use Name\Space\{A, B as C};` and `use function name;`.
    fn php_use(&mut self, at: usize, end: usize, context: &Context) -> usize {
        let stop = self.find_mark(at, end, b';');
        let mut from = at + 1;
        if matches!(self.word(from), Some("function" | "const")) {
            from += 1;
        }
        let group = (from..stop).find(|index| self.mark(*index, b'{'));
        let (prefix, items) = match group {
            Some(open) => {
                let prefix = if self.word(from).is_some() {
                    self.path(from, open).0
                } else {
                    String::new()
                };
                (prefix, self.parts(open + 1, self.closing(open, stop)))
            }
            None => (String::new(), self.parts(from, stop)),
        };
        for (start, to) in items {
            let start = start + usize::from(self.mark(start, b'\\'));
            if self.word(start).is_none() {
                continue;
            }
            let (path, after) = self.path(start, to);
            let full = if prefix.is_empty() {
                path
            } else {
                join(&prefix, &path)
            };
            let alias = match self.word(after + 1) {
                Some(alias) if self.is(after, "as") => alias.to_owned(),
                _ => last(&full).to_owned(),
            };
            let target = join(&self.names.root, &full);
            self.import(context, alias, target, true);
        }
        stop + 1
    }
}
