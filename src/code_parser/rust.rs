// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Rust items, patterns and closures.
use super::{Context, Kind, Parser, Variables, join, last, summary};

impl Parser<'_> {
    pub(super) fn items(&mut self, mut at: usize, end: usize, context: &Context) {
        while at < end {
            at = match self.item(at, end, context) {
                Some(next) => next.max(at + 1),
                // The arguments of a macro between items.
                None if self.mark(at, b'{') => self.group(at, end, context, &mut Vec::new()),
                None => at + 1,
            };
        }
    }

    /// Attributes and documentation before an item.
    fn attributes(&self, mut at: usize, end: usize) -> Option<(usize, String, bool)> {
        let mut doc = String::new();
        let mut test = false;
        loop {
            if let Some(text) = self.docs.get(&at) {
                doc.push_str(text);
            }
            if !self.mark(at, b'#') {
                return Some((at, summary(&doc), test));
            }
            let open = at + 1 + usize::from(self.mark(at + 1, b'!'));
            if !self.mark(open, b'[') {
                return None;
            }
            let close = self.closing(open, end);
            let attribute = self.source(open + 1, close);
            test |= attribute == "test"
                || attribute.ends_with("::test")
                || attribute.starts_with("cfg(test")
                || attribute.starts_with("cfg(all(test");
            at = close + 1;
            if at >= end {
                return Some((end, String::new(), test));
            }
        }
    }

    fn visibility(&self, at: usize) -> usize {
        if !self.is(at, "pub") {
            at
        } else if self.mark(at + 1, b'(') {
            self.after(at + 1)
        } else {
            at + 1
        }
    }

    /// One item with its attributes, or nothing if this is an expression.
    fn item(&mut self, start: usize, end: usize, outer: &Context) -> Option<usize> {
        let (head, doc, test) = self.attributes(start, end)?;
        if head >= end {
            return Some(end);
        }
        let mut context = outer.clone();
        context.test |= test;
        let mut at = self.visibility(head);
        loop {
            match self.word(at)? {
                "unsafe" | "async" | "default" => at += 1,
                "const" if matches!(self.word(at + 1), Some("fn" | "unsafe" | "async")) => at += 1,
                "extern" if self.kind(at + 1) == Some(Kind::Text) => at += 2,
                _ => break,
            }
            if self.mark(at, b'{') {
                // `unsafe { ... }` or `extern "C" { ... }`; what is inside is read as usual.
                return None;
            }
        }
        let keyword = self.word(at)?;
        match keyword {
            "use" => {
                let stop = self.find_mark(at, end, b';');
                self.uses(at + 1, stop, "", &context);
                return Some(stop + 1);
            }
            "extern" => return Some(self.find_mark(at, end, b';') + 1),
            "impl" => return Some(self.implementation(head, at, end, &context)),
            "macro_rules" if self.mark(at + 1, b'!') => {
                let name = self.word(at + 2)?;
                let next = self.after(at + 3);
                self.define(&context, name, "macro", (head, at + 3, next), doc);
                return Some(next);
            }
            _ => {}
        }
        let place = at + 1 + usize::from(keyword == "static" && self.is(at + 1, "mut"));
        let name = self.name(place)?;
        match keyword {
            "fn" => Some(self.function(head, place, name, end, &context, doc)),
            "struct" | "enum" | "union" | "trait" => {
                let kind = match keyword {
                    "enum" => "enum",
                    "trait" => "trait",
                    _ => "struct",
                };
                let body = self.find(place, end, |kind| {
                    matches!(kind, Kind::Mark(b'{' | b';' | b'('))
                });
                let close = if self.mark(body, b'{') {
                    self.closing(body, end)
                } else {
                    self.find_mark(body, end, b';')
                };
                let next = (close + 1).min(end);
                let symbol = self.define(&context, name, kind, (head, body, next), doc);
                let inner = context.inside_type(name, symbol);
                self.names.types.insert(inner.home.clone());
                self.names.types.insert(inner.scope.clone());
                self.types(&inner, place + 1, body);
                if keyword == "trait" {
                    self.items(body + 1, close, &inner);
                } else if self.mark(body, b'{') {
                    self.members(body + 1, close, &inner, keyword == "enum");
                } else {
                    self.types(&inner, body, close);
                }
                Some(next)
            }
            "mod" => {
                if !self.mark(place + 1, b'{') {
                    let next = place + 2;
                    self.define(&context, name, "mod", (head, place + 1, next), doc);
                    return Some(next);
                }
                let close = self.closing(place + 1, end);
                let range = (head, place + 1, close + 1);
                let symbol = self.define(&context, name, "mod", range, doc);
                let inner = context.inside(name, symbol);
                self.names.modules.insert(inner.scope.clone());
                self.items(place + 2, close, &inner);
                Some(close + 1)
            }
            "const" | "static" | "type" => {
                let stop = self.find_mark(place, end, b';');
                let equals = self.find_mark(place, stop, b'=');
                let alias = keyword == "type";
                let (kind, signature, from, to) = if alias {
                    ("type", stop, equals + 1, stop)
                } else {
                    ("const", equals, place + 2, equals)
                };
                let symbol = self.define(&context, name, kind, (head, signature, stop + 1), doc);
                let inner = Context {
                    symbol: Some(symbol),
                    ..context
                };
                self.out.definitions[symbol].returns = self.type_text(&inner, from, to);
                self.types(&inner, from, to);
                if !alias {
                    self.scan(equals, stop, &inner, &mut Vec::new());
                }
                Some(stop + 1)
            }
            _ => None,
        }
    }

    fn function(
        &mut self,
        head: usize,
        place: usize,
        name: &str,
        end: usize,
        context: &Context,
        doc: String,
    ) -> usize {
        let open = self.skip_angles(place + 1);
        let close = self.closing(open, end);
        if !self.mark(open, b'(') || close >= end {
            return place + 1;
        }
        let body = self.find(close, end, |kind| matches!(kind, Kind::Mark(b'{' | b';')));
        let next = if self.mark(body, b'{') {
            self.after(body).min(end)
        } else {
            (body + 1).min(end)
        };
        let kind = if context.owner.is_some() {
            "method"
        } else {
            "fn"
        };
        let symbol = self.define(context, name, kind, (head, body, next), doc);
        let inner = context.inside(name, symbol);
        if self.kind(close + 1) == Some(Kind::Arrow) {
            let to = (close + 2..body)
                .find(|at| self.is(*at, "where"))
                .unwrap_or(body);
            self.out.definitions[symbol].returns = self.type_text(&inner, close + 2, to);
        }
        self.types(&inner, place + 1, open);
        self.types(&inner, close + 1, body);
        let mut variables = Vec::new();
        self.parameters((open, close), &inner, &mut variables, (body, next));
        if self.mark(body, b'{') {
            self.scan(body + 1, next - 1, &inner, &mut variables);
        }
        next
    }

    fn implementation(&mut self, head: usize, at: usize, end: usize, context: &Context) -> usize {
        let from = self.skip_angles(at + 1);
        let body = self.find(from, end, |kind| matches!(kind, Kind::Mark(b'{' | b';')));
        if !self.mark(body, b'{') {
            return body + 1;
        }
        let close = self.closing(body, end);
        let (mut split, mut stop) = (None, body);
        let mut index = from;
        while index < body {
            match self.word(index) {
                Some("for") if !self.mark(index + 1, b'<') => split = Some(index),
                Some("where") => {
                    stop = index;
                    break;
                }
                _ => {}
            }
            index = self.skip_angles(index).max(index + 1);
        }
        let place = (split.map_or(from, |split| split + 1)..stop)
            .find(|at| self.name(*at).is_some() || self.is(*at, "crate"));
        let Some(place) = place else {
            return close + 1;
        };
        let (path, after) = self.path(place, stop);
        let name = last(&path);
        // An implementation for a type of another crate still belongs to this module.
        let local = join(&context.scope, name);
        let owner = self
            .names
            .absolute(&context.scope, &path, 0)
            .filter(|owner| owner.starts_with(&self.names.root) && !owner.contains('|'))
            .unwrap_or_else(|| local.clone());
        let outer = Context {
            home: super::parent(&owner).to_owned(),
            ..context.clone()
        };
        let range = (head, body, close + 1);
        let symbol = self.define(&outer, name, "impl", range, String::new());
        self.names.types.insert(owner.clone());
        self.names.types.insert(local.clone());
        let inner = Context {
            scope: local,
            home: owner.clone(),
            owner: Some(owner),
            depth: context.depth + 1,
            test: context.test,
            symbol: Some(symbol),
        };
        if let Some(split) = split {
            let place = from + usize::from(self.mark(from, b'!'));
            let (path, after) = self.path(place, split);
            self.link(&inner, "implements", &path, place);
            self.types(&inner, after, split);
        }
        self.types(&inner, after, body);
        self.items(body + 1, close, &inner);
        close + 1
    }

    /// Fields of a struct or variants of an enum.
    fn members(&mut self, from: usize, end: usize, context: &Context, variants: bool) {
        for (from, to) in self.parts(from, end) {
            let Some((head, doc, _)) = self.attributes(from, to) else {
                continue;
            };
            let at = self.visibility(head);
            let Some(name) = self.word(at).filter(|_| at < to) else {
                continue;
            };
            let kind = if variants { "variant" } else { "field" };
            let symbol = self.define(context, name, kind, (head, to, to), doc);
            if !variants {
                self.out.definitions[symbol].returns = self.type_text(context, at + 2, to);
            }
            self.types(context, at + 1, to);
        }
    }

    /// A `use` tree.
    fn uses(&mut self, from: usize, to: usize, prefix: &str, context: &Context) {
        for (mut at, to) in self.parts(from, to) {
            let mut path = prefix.to_owned();
            let mut alias = last(prefix).to_owned();
            while at < to {
                if let Some(word) = self.word(at) {
                    if word == "as" {
                        alias = self.word(at + 1).unwrap_or("_").to_owned();
                        break;
                    }
                    if word != "self" || path.is_empty() {
                        path = if path.is_empty() {
                            word.to_owned()
                        } else {
                            join(&path, word)
                        };
                        alias = word.to_owned();
                    }
                } else if self.mark(at, b'{') {
                    self.uses(at + 1, self.closing(at, to), &path, context);
                    alias.clear();
                    break;
                } else if self.mark(at, b'*') {
                    alias = "*".to_owned();
                }
                at += 1;
            }
            if !alias.is_empty() && alias != "_" {
                self.import(context, alias, path, false);
            }
        }
    }

    /// `Some(x)` and `Ok(x)` hold what `?` would give, and `x` the value itself.
    fn unwrapped(&self, from: usize, to: usize) -> Option<&'static str> {
        let from = from + usize::from(self.is(from, "mut"));
        if self.word(from).is_some() && from + 1 == to {
            return Some("");
        }
        (matches!(self.word(from), Some("Some" | "Ok"))
            && self.mark(from + 1, b'(')
            && self.closing(from + 1, to) + 1 == to
            && (from + 2..to - 1).all(|at| self.word(at).is_some() || self.mark(at, b'&')))
        .then_some("\t?")
    }

    fn bind_pattern(
        &self,
        variables: &mut Variables,
        (from, to): (usize, usize),
        value: Option<String>,
        visible: (usize, usize),
    ) {
        let names = self.pattern(from, to);
        let wrap = self.unwrapped(from, to).filter(|_| names.len() == 1);
        for name in names {
            let value = value
                .as_ref()
                .zip(wrap)
                .map(|(value, wrap)| format!("{value}{wrap}"));
            self.bind(variables, &name, value, visible);
        }
    }

    pub(super) fn rust_statement(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<usize> {
        match self.tokens[at].kind {
            Kind::Word => match self.word(at)? {
                "fn" | "struct" | "enum" | "trait" | "impl" | "use" | "mod" | "const"
                | "static" | "type" | "macro_rules" | "pub" | "unsafe" | "async" | "union" => {
                    let local = Context {
                        owner: None,
                        ..context.clone()
                    };
                    self.item(at, end, &local)
                }
                "let" => {
                    let equals =
                        self.find(at + 1, end, |kind| matches!(kind, Kind::Mark(b'=' | b';')));
                    let colon = self.find_mark(at + 1, equals, b':');
                    self.types(context, at + 1, equals);
                    let typed = (colon < equals)
                        .then(|| format!("={}", self.type_text(context, colon + 1, equals)));
                    let (next, value) = if self.mark(equals, b'=') {
                        self.value(equals + 1, end, context, variables)
                    } else {
                        (equals + 1, None)
                    };
                    let visible = (next, self.block_end(at));
                    self.bind_pattern(variables, (at + 1, colon), typed.or(value), visible);
                    Some(next)
                }
                "for" => {
                    let split = (at + 1..end).find(|at| self.is(*at, "in"))?;
                    let (next, value) = self.value(split + 1, end, context, variables);
                    let until = if self.mark(next, b'{') {
                        self.after(next)
                    } else {
                        self.block_end(at)
                    };
                    let value = value.map(|value| format!("{value}\t[]"));
                    self.bind_pattern(variables, (at + 1, split), value, (next, until));
                    Some(next)
                }
                "as" => {
                    let (_, next) = self.path(at + 1, end);
                    self.types(context, at + 1, next);
                    Some(next)
                }
                _ => None,
            },
            Kind::Mark(b'#') => self.item(at, end, context),
            Kind::Mark(b'|') if self.closure_start(at) => {
                let close = self.find_mark(at + 1, end, b'|');
                let visible = (close, self.block_end(at));
                self.parameters((at, close), context, variables, visible);
                Some(close + 1)
            }
            Kind::Fat => {
                let from = self.arm_start(at);
                let names = self.pattern(from, at);
                // What looked like a function used as a value was a new name.
                let start = self.tokens[from].start;
                let recent = self
                    .out
                    .links
                    .iter()
                    .rposition(|link| link.position < start)
                    .map_or(0, |index| index + 1);
                let mut tail = self.out.links.split_off(recent);
                tail.retain(|link| link.kind != "use" || !names.contains(&link.name));
                self.out.links.append(&mut tail);
                let until = if self.mark(at + 1, b'{') {
                    self.after(at + 1)
                } else {
                    self.find_mark(at + 1, self.block_end(at), b',')
                };
                self.bind_pattern(variables, (from, at), None, (at, until));
                Some(at + 1)
            }
            _ => None,
        }
    }

    fn closure_start(&self, at: usize) -> bool {
        at == 0
            || match self.tokens[at - 1].kind {
                Kind::Mark(mark) => b"(,={;[:&".contains(&mark),
                Kind::Fat => true,
                Kind::Word => matches!(self.word(at - 1), Some("move" | "return" | "else")),
                _ => false,
            }
    }

    /// The first token of the pattern before `=>`.
    fn arm_start(&self, at: usize) -> usize {
        let mut from = at;
        while from > 0 {
            match self.tokens[from - 1].kind {
                Kind::Mark(b',' | b'{' | b'(' | b'[' | b';') => break,
                Kind::Mark(b'}') => {
                    // The previous arm's block, unless it is a struct pattern.
                    let open = self.groups.pair[from - 1];
                    if from != at || open == 0 || open > from || self.word(open - 1).is_none() {
                        break;
                    }
                    from = open;
                }
                Kind::Mark(b')' | b']') => from = self.groups.pair[from - 1].min(from - 1),
                _ => from -= 1,
            }
        }
        from
    }
}
