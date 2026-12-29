// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Python blocks, imports and assignments.
use super::{Context, Kind, Parser, Style, Variables, join, parent, summary};

impl Parser<'_> {
    /// The statements up to `end`.
    pub(super) fn python_block(
        &mut self,
        mut at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) {
        let mut decorated = None;
        while at < end {
            let stop = self.line_end(at, end);
            if self.mark(at, b'@') {
                decorated.get_or_insert(at);
                self.scan(at + 1, stop, context, variables);
                at = stop;
                continue;
            }
            let head = decorated.take().unwrap_or(at);
            let place = at + usize::from(self.is(at, "async"));
            at = match self.word(place) {
                Some("def" | "class") if self.name(place + 1).is_some() => {
                    self.python_definition(head, place, end, context, variables)
                }
                Some("import") => {
                    self.python_import(place + 1, stop, context);
                    stop
                }
                Some("from") => {
                    self.python_from(place + 1, stop, context);
                    stop
                }
                _ => {
                    self.python_statement(at, stop, context, variables);
                    stop
                }
            };
        }
    }

    /// The end of a logical line, or of one statement on it.
    fn line_end(&self, at: usize, end: usize) -> usize {
        let mut next = at + 1;
        while next < end && !self.starts_line(next) {
            if self.mark(next, b';') {
                return next + 1;
            }
            next += 1;
        }
        next
    }

    fn python_definition(
        &mut self,
        head: usize,
        place: usize,
        end: usize,
        context: &Context,
        outside: &mut Variables,
    ) -> usize {
        let class = self.is(place, "class");
        let name = self.word(place + 1).unwrap_or_default();
        let colon = self.find_mark(place, end, b':');
        let indent = self.tokens[head].column.unwrap_or(0);
        let mut next = (colon + 1).min(end);
        while next < end
            && self.tokens[next]
                .column
                .is_none_or(|column| column > indent)
        {
            next += 1;
        }
        let doc = match self.kind(colon + 1) {
            Some(Kind::Text) if colon + 1 < next => {
                summary(self.source(colon + 1, colon + 2).trim_matches(['"', '\'']))
            }
            _ => String::new(),
        };
        let mut outer = context.clone();
        outer.test |= name.starts_with("test_") || class && name.starts_with("Test");
        let kind = match (class, &context.owner) {
            (true, _) => "class",
            (false, Some(_)) => "method",
            (false, None) => "fn",
        };
        let symbol = self.define(&outer, name, kind, (head, colon, next), doc);
        if class {
            let inner = outer.inside_type(name, symbol);
            self.names.types.insert(inner.home.clone());
            if self.mark(place + 2, b'(') {
                for (from, to) in self.parts(place + 3, self.closing(place + 2, end)) {
                    if !self.mark(from + 1, b'=') && self.name(from).is_some() {
                        let (base, after) = self.path(from, to);
                        self.link(&inner, "implements", &base, from);
                        self.types(&inner, after, to);
                    }
                }
            }
            self.python_block(colon + 1, next, &inner, &mut Vec::new());
            return next;
        }
        let inner = outer.inside(name, symbol);
        // A nested function sees the variables around it.
        let before = outside.len();
        if self.mark(place + 2, b'(') {
            let close = self.closing(place + 2, end);
            if self.kind(close + 1) == Some(Kind::Arrow) {
                self.out.definitions[symbol].returns = self.type_text(&inner, close + 2, colon);
                self.types(&inner, close + 2, colon);
            }
            let visible = (colon, next);
            self.parameters((place + 2, close), &inner, outside, visible);
            let own = matches!(self.word(place + 3), Some("self" | "cls"));
            if own && context.owner.is_some() {
                let name = self.word(place + 3).unwrap_or_default();
                let value = context.own();
                self.bind(outside, name, value, visible);
            }
        }
        // Functions inside a method are not methods themselves.
        let body = Context {
            owner: None,
            ..inner
        };
        self.python_block(colon + 1, next, &body, outside);
        outside.truncate(before);
        next
    }

    fn python_import(&mut self, from: usize, to: usize, context: &Context) {
        for (from, to) in self.parts(from, to) {
            if self.name(from).is_none() {
                continue;
            }
            let (path, next) = self.path(from, to);
            let (alias, path) = if self.is(next, "as") {
                (self.word(next + 1).unwrap_or_default(), path.as_str())
            } else {
                let first = path.split("::").next().unwrap_or(&path);
                (first, first)
            };
            let target = self.python_module(path);
            self.import(context, alias.to_owned(), target, false);
        }
    }

    fn python_from(&mut self, mut at: usize, to: usize, context: &Context) {
        let mut dots = 0;
        while self.mark(at, b'.') {
            dots += 1;
            at += 1;
        }
        let mut base = String::new();
        if self.name(at).is_some() {
            (base, at) = self.path(at, to);
        }
        let targets = if dots == 0 {
            self.python_module(&base)
        } else {
            let mut folder = self.folder.as_str();
            for _ in 1..dots {
                folder = parent(folder);
            }
            if base.is_empty() {
                folder.to_owned()
            } else {
                join(folder, &base)
            }
        };
        if !self.is(at, "import") {
            return;
        }
        at += 1;
        let to = if self.mark(at, b'(') {
            at += 1;
            self.closing(at - 1, to)
        } else {
            to
        };
        for (from, to) in self.parts(at, to) {
            if self.mark(from, b'*') {
                // Keep each place it may come from as its own import.
                for target in targets.split('|') {
                    self.import(context, "*".into(), target.to_owned(), false);
                }
                continue;
            }
            let Some(name) = self.name(from).filter(|_| from < to) else {
                continue;
            };
            let alias = if self.is(from + 1, "as") {
                self.word(from + 2).unwrap_or(name)
            } else {
                name
            };
            let target = super::extend(&targets, Some(name));
            self.import(context, alias.to_owned(), target, false);
        }
    }

    /// A script finds modules beside itself, and a package from the project root.
    fn python_module(&self, path: &str) -> String {
        let root = join(&self.names.root, path);
        if self.folder == self.names.root {
            root
        } else {
            format!("{}|{root}", join(&self.folder, path))
        }
    }

    fn python_statement(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) {
        let everywhere = (at, self.tokens.len());
        // Names bound by loops and comprehensions, also before the loop in the text.
        for start in at..end {
            if self.is(start, "for") {
                let split = (start + 1..end).find(|at| self.is(*at, "in"));
                for name in self.pattern(start + 1, split.unwrap_or(start)) {
                    self.bind(variables, &name, None, everywhere);
                }
            }
        }
        let equals = self.find_mark(at, end, b'=');
        let colon = self.find_mark(at, equals, b':');
        // `self.name = value` gives the class a field, whichever method does it first.
        if let Some(own) = self.word(at)
            && self.mark(at + 1, b'.')
            && let Some(name) = self.word(at + 2)
            && (equals == at + 3 || colon == at + 3)
            && equals < end
            && let Some(value) = self.variable(variables, own, at)
            && let Some(owner) = value.value.clone().filter(|value| {
                value.starts_with('=')
                    && !value.contains('\t')
                    && self.names.types.contains(&value[1..])
            })
        {
            let found = self.python_value(colon, equals, end, context, variables);
            self.member(context, "field", Some(&owner), name, at + 2);
            let holder = Context {
                home: owner[1..].to_owned(),
                scope: owner[1..].to_owned(),
                ..context.clone()
            };
            return self.python_constant(name, "field", (at, end), &holder, found);
        }
        let single = self
            .name(at)
            .filter(|_| equals == at + 1 || colon == at + 1);
        if let Some(name) = single
            && (equals < end || colon < end)
        {
            let found = self.python_value(colon, equals, end, context, variables);
            if context.owner.is_some() {
                self.python_constant(name, "field", (at, end), context, found);
            } else if context.symbol.is_none() {
                self.python_constant(name, "const", (at, end), context, found);
            } else {
                self.bind(variables, name, found, (equals, self.tokens.len()));
            }
            return;
        }
        // `a, b = value`
        let names = (at..equals).all(|at| self.word(at).is_some() || self.mark(at, b','));
        if equals < end && names {
            for name in self.pattern(at, equals) {
                if context.owner.is_some() {
                    self.python_constant(&name, "field", (at, end), context, None);
                } else if context.symbol.is_none() {
                    self.python_constant(&name, "const", (at, end), context, None);
                } else {
                    self.bind(variables, &name, None, (equals, self.tokens.len()));
                }
            }
        }
        self.scan(at, end, context, variables);
    }

    fn python_value(
        &mut self,
        colon: usize,
        equals: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<String> {
        self.types(context, colon + 1, equals);
        let typed =
            (colon < equals).then(|| format!("={}", self.type_text(context, colon + 1, equals)));
        let (next, value) = self.value(equals + 1, end, context, variables);
        self.scan(next, end, context, variables);
        typed.or(value)
    }

    fn python_constant(
        &mut self,
        name: &str,
        kind: &'static str,
        (at, end): (usize, usize),
        context: &Context,
        value: Option<String>,
    ) {
        let known = self
            .out
            .definitions
            .iter()
            .position(|known| known.name == name && known.scope == context.home);
        let symbol = known
            .unwrap_or_else(|| self.define(context, name, kind, (at, end, end), String::new()));
        let definition = &mut self.out.definitions[symbol];
        if definition.returns.is_empty() {
            definition.returns = value.unwrap_or_default();
        }
    }

    pub(super) fn python_expression(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<usize> {
        debug_assert!(self.style == Style::Python);
        match self.word(at)? {
            "lambda" => {
                let colon = self.find_mark(at, end, b':');
                let visible = (colon, self.block_end(at));
                for (from, to) in self.parts(at + 1, colon) {
                    let equals = self.find_mark(from, to, b'=');
                    self.scan(equals + 1, to, context, variables);
                    for name in self.pattern(from, equals) {
                        self.bind(variables, &name, None, visible);
                    }
                }
                Some(colon + 1)
            }
            "as" => {
                let name = self.name(at + 1)?;
                self.bind(variables, name, None, (at, self.tokens.len()));
                Some(at + 2)
            }
            // The name of a keyword argument.
            _ if self.mark(at + 1, b'=') && self.block_end(at) < self.tokens.len() => Some(at + 2),
            _ => None,
        }
    }
}
