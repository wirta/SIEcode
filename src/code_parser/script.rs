// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! JavaScript and TypeScript declarations, imports and exports.
use super::{Context, Kind, Parser, Variables, join, parent};

const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "static",
    "readonly",
    "abstract",
    "override",
    "async",
    "declare",
    "accessor",
    "get",
    "set",
];

impl Parser<'_> {
    pub(super) fn script_statement(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<usize> {
        if let Some(next) = self.arrow(at, end, context, variables) {
            return Some(next);
        }
        // `<Component />`
        if self.mark(at, b'<')
            && let Some(name) = self.name(at + 1)
            && name.starts_with(char::is_uppercase)
            && self.angles(at).is_some()
        {
            let (path, next) = self.path(at + 1, end);
            self.link(context, "use", &path, at + 1);
            return Some(next);
        }
        let word = self.word(at)?;
        // Members and keys may be called anything.
        let previous = at.checked_sub(1).and_then(|before| self.kind(before));
        if self.mark(at + 1, b':')
            && matches!(previous, Some(Kind::Mark(b'{' | b',')))
            && word != "default"
        {
            return Some(at + 2);
        }
        match word {
            "import" if !self.mark(at + 1, b'(') && !self.mark(at + 1, b'.') => {
                Some(self.script_import(at + 1, end, context))
            }
            "export" => Some(self.script_export(at, end, context, variables)),
            "async" if self.is(at + 1, "function") => {
                self.script_statement(at + 1, end, context, variables)
            }
            "abstract" | "declare" if self.word(at + 1).is_some() => Some(at + 1),
            "function" => Some(self.script_function(at, at, None, end, context, variables)),
            "class" => Some(self.script_class(at, None, end, context, variables)),
            "interface" | "enum" if self.name(at + 1).is_some() => {
                Some(self.script_shape(at, end, context))
            }
            "type" if self.name(at + 1).is_some() => {
                let equals = self.skip_angles(at + 2);
                if !self.mark(equals, b'=') {
                    return None;
                }
                let stop = self.script_end(equals + 1, end);
                let name = self.word(at + 1)?;
                let doc = self.doc(at);
                let symbol = self.define(context, name, "type", (at, stop, stop), doc);
                let inner = context.inside(name, symbol);
                self.names.types.insert(inner.home.clone());
                self.out.definitions[symbol].returns = self.type_text(&inner, equals + 1, stop);
                self.types(&inner, equals + 1, stop);
                Some(stop)
            }
            "namespace" if self.name(at + 1).is_some() => {
                let (path, open) = self.path(at + 1, end);
                if !self.mark(open, b'{') {
                    return None;
                }
                let range = (at, open, self.after(open));
                let symbol = self.define(context, &path, "mod", range, self.doc(at));
                let inner = context.inside(&path, symbol);
                Some(self.group(open, end, &inner, variables))
            }
            "const" | "let" | "var" => {
                Some(self.script_variables(at, at + 1, end, context, variables))
            }
            "new" if self.name(at + 1).is_some() => {
                Some(self.construct(at, end, context, variables).0)
            }
            "catch" if self.mark(at + 1, b'(') => {
                let close = self.closing(at + 1, end);
                let visible = (close, self.after(close + 1));
                for name in self.pattern(at + 2, self.find_mark(at + 2, close, b':')) {
                    self.bind(variables, &name, None, visible);
                }
                Some(close + 1)
            }
            "as" | "satisfies" if at > 0 && self.name(at + 1).is_some() => {
                let (path, next) = self.path(at + 1, end);
                self.link(context, "type", &path, at + 1);
                Some(next)
            }
            // An object's method: `name(...) {`
            _ if self.mark(at + 1, b'(')
                && matches!(previous, Some(Kind::Mark(b'{' | b',')))
                && self.name(at).is_some()
                && self.mark(self.after(at + 1), b'{') =>
            {
                Some(self.script_function(at, at - 1, None, end, context, variables))
            }
            _ => None,
        }
    }

    /// The end of a statement whose semicolon may be missing.
    fn script_end(&self, at: usize, end: usize) -> usize {
        let mut next = at;
        while next < end {
            let kind = self.tokens[next].kind;
            if kind == Kind::Mark(b';') {
                return next + 1;
            }
            if next > at && self.starts_line(next) {
                let joins = |kind: Kind| {
                    matches!(
                        kind,
                        Kind::Operator
                            | Kind::Fat
                            | Kind::Mark(
                                b'=' | b'|'
                                    | b'&'
                                    | b'+'
                                    | b'-'
                                    | b'*'
                                    | b'?'
                                    | b':'
                                    | b'.'
                                    | b','
                                    | b'<'
                            )
                    )
                };
                let word = matches!(self.word(next), Some("extends" | "instanceof" | "in"));
                if !joins(kind) && !word && !joins(self.tokens[next - 1].kind) {
                    return next;
                }
            }
            next = match kind {
                Kind::Mark(b'(' | b'[' | b'{') => self.after(next),
                _ => next + 1,
            };
        }
        end
    }

    /// The module that a quoted path names.
    fn script_module(&self, at: usize) -> String {
        let quoted = self.source(at, at + 1).trim_matches(['"', '\'', '`']);
        let mut parts: Vec<&str> = Vec::new();
        let mut base = self.folder.as_str();
        let relative = quoted.starts_with('.');
        for part in quoted.split('/') {
            match part {
                "." | "" => {}
                ".." if parts.is_empty() => base = parent(base),
                ".." => {
                    parts.pop();
                }
                _ => parts.push(part),
            }
        }
        if let Some(name) = parts.last_mut() {
            // Written with or without its extension.
            *name = name
                .rsplit_once('.')
                .filter(|(_, extension)| {
                    matches!(
                        *extension,
                        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "mts" | "cts"
                    )
                })
                .map_or(*name, |(stem, _)| stem);
        }
        if parts.last() == Some(&"index") {
            parts.pop();
        }
        let path = parts.join("::");
        match (relative, path.is_empty()) {
            (true, true) => base.to_owned(),
            (true, false) => join(base, &path),
            // The usual alias for the project's own source.
            (false, _) => match path.strip_prefix("@::").or(path.strip_prefix("~::")) {
                Some(own) => format!("js::src::{own}|js::{own}"),
                None => format!("npm::{path}"),
            },
        }
    }

    fn script_import(&mut self, mut at: usize, end: usize, context: &Context) -> usize {
        let stop = (at..end)
            .find(|at| self.kind(*at) == Some(Kind::Text) || self.mark(*at, b';'))
            .unwrap_or(end);
        if self.kind(stop) != Some(Kind::Text) {
            return stop + 1;
        }
        let module = self.script_module(stop);
        if self.is(at, "type") && !self.is(at + 1, "from") && !self.mark(at + 1, b',') {
            at += 1;
        }
        while at < stop {
            if self.mark(at, b'{') {
                let close = self.closing(at, stop);
                self.script_names(at + 1, close, &module, context, true);
                at = close;
            } else if self.mark(at, b'*') && self.is(at + 1, "as") {
                if let Some(name) = self.word(at + 2) {
                    self.import(context, name.to_owned(), module.clone(), true);
                }
                at += 2;
            } else if let Some(name) = self.name(at).filter(|name| *name != "from") {
                let target = super::extend(&module, Some("default"));
                self.import(context, name.to_owned(), target, true);
            }
            at += 1;
        }
        stop + 1
    }

    /// `{ a, b as c }` of an import or an export.
    fn script_names(
        &mut self,
        from: usize,
        to: usize,
        module: &str,
        context: &Context,
        private: bool,
    ) {
        for (mut from, to) in self.parts(from, to) {
            if self.is(from, "type") && from + 1 < to && !self.is(from + 1, "as") {
                from += 1;
            }
            let Some(name) = self.word(from).filter(|_| from < to) else {
                continue;
            };
            let alias = if self.is(from + 1, "as") {
                self.word(from + 2).unwrap_or(name)
            } else {
                name
            };
            if module.is_empty() {
                // An export under the same name needs no import.
                if alias != name {
                    let target = self.known(context, name);
                    self.import(context, alias.to_owned(), target, private);
                }
            } else {
                let target = super::extend(module, Some(name));
                self.import(context, alias.to_owned(), target, private);
            }
        }
    }

    fn script_export(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let mut next = at + 1;
        if self.is(next, "type") && (self.mark(next + 1, b'{') || self.mark(next + 1, b'*')) {
            next += 1;
        }
        if self.mark(next, b'*') {
            let from = (next..end.min(next + 5)).find(|at| self.kind(*at) == Some(Kind::Text));
            let Some(from) = from else { return next };
            let module = self.script_module(from);
            let alias = if self.is(next + 1, "as") {
                self.word(next + 2).unwrap_or("*")
            } else {
                "*"
            };
            self.import(context, alias.to_owned(), module, false);
            return from + 1;
        }
        if self.mark(next, b'{') {
            let close = self.closing(next, end);
            let from = self.is(close + 1, "from") && self.kind(close + 2) == Some(Kind::Text);
            let module = if from {
                self.script_module(close + 2)
            } else {
                String::new()
            };
            self.script_names(next + 1, close, &module, context, false);
            return close + if from { 3 } else { 1 };
        }
        if !self.is(next, "default") {
            return next;
        }
        next += 1;
        let declaration = next + usize::from(matches!(self.word(next), Some("async" | "abstract")));
        if matches!(self.word(declaration), Some("function" | "class")) {
            let place = declaration + 1 + usize::from(self.mark(declaration + 1, b'*'));
            if let Some(name) = self.name(place) {
                let target = join(&context.home, name);
                self.import(context, "default".into(), target, false);
                return next;
            }
            // Without a name of its own it is called what it is exported as.
            return if self.is(declaration, "class") {
                self.script_class(declaration, Some("default"), end, context, variables)
            } else {
                let name = Some(("default", next));
                self.script_function(declaration, next, name, end, context, variables)
            };
        }
        if let Some(name) = self.name(next)
            && self.kind(next + 1) != Some(Kind::Fat)
            && let Some(target) = self.names.absolute(&context.scope, name, 0)
        {
            self.import(context, "default".into(), target, false);
            return next;
        }
        if let Some((open, close, body)) = self.script_lambda(next, end) {
            let name = ("default", next);
            return self.script_body(name, (open, close, body), end, context, variables);
        }
        next
    }

    /// The parameters and the body of an arrow function or a function expression.
    fn script_lambda(&self, mut at: usize, end: usize) -> Option<(usize, usize, usize)> {
        at += usize::from(self.is(at, "async"));
        if self.is(at, "function") {
            at += 1 + usize::from(self.mark(at + 1, b'*'));
            at += usize::from(self.name(at).is_some());
            let open = self.skip_angles(at);
            let close = self.closing(open, end);
            let body = self.find_mark(close, end, b'{');
            return (self.mark(open, b'(') && body < end).then_some((open, close, body));
        }
        if self.name(at).is_some() && self.kind(at + 1) == Some(Kind::Fat) {
            return Some((at - 1, at + 1, at + 2));
        }
        let open = self.skip_angles(at);
        if !self.mark(open, b'(') {
            return None;
        }
        let close = self.closing(open, end);
        let fat = if self.mark(close + 1, b':') {
            self.find(close + 1, end, |kind| {
                matches!(kind, Kind::Fat | Kind::Mark(b';' | b','))
            })
        } else {
            close + 1
        };
        (self.kind(fat) == Some(Kind::Fat)).then_some((open, close, fat + 1))
    }

    fn script_function(
        &mut self,
        at: usize,
        head: usize,
        name: Option<(&str, usize)>,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let place = at + usize::from(self.is(at, "function"));
        let place = place + usize::from(self.mark(place, b'*'));
        let own = self.word(place).filter(|_| !self.mark(place, b'('));
        let open = self.skip_angles(place + usize::from(own.is_some()));
        if !self.mark(open, b'(') {
            return at + 1;
        }
        let close = self.closing(open, end);
        let body = self.script_body_start(close, end);
        let head = if at > head && self.is(head, "async") {
            head
        } else {
            at
        };
        match name.or(own.map(|name| (name, head))) {
            Some(name) => self.script_body(name, (open, close, body), end, context, variables),
            None => {
                // An anonymous function belongs to whatever contains it.
                let visible = (close, self.after(body));
                self.parameters((open, close), context, variables, visible);
                body
            }
        }
    }

    /// The `{` or `;` after a function's parameters and return type.
    fn script_body_start(&self, close: usize, end: usize) -> usize {
        let mut at = close + 1;
        if self.mark(at, b':') {
            at += 1;
            // An object type also starts with a brace.
            if self.mark(at, b'{') {
                at = self.after(at);
            }
        }
        while at < end && !self.mark(at, b'{') && !self.mark(at, b';') {
            if self.starts_line(at) && self.name(at).is_some() {
                break;
            }
            at = if self.mark(at, b'(') || self.mark(at, b'[') {
                self.after(at)
            } else {
                at + 1
            };
        }
        at
    }

    /// Define a function and follow its body.
    fn script_body(
        &mut self,
        (name, head): (&str, usize),
        (open, close, body): (usize, usize, usize),
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let next = if self.mark(body, b'{') {
            self.after(body)
        } else if body > 0 && self.kind(body - 1) == Some(Kind::Fat) {
            self.find(body, self.block_end(body).min(end), |kind| {
                matches!(kind, Kind::Mark(b';' | b','))
            })
            .min(self.script_end(body, end))
        } else {
            (body + 1).min(end)
        };
        let member = context.symbol.is_some_and(|symbol| {
            matches!(self.out.definitions[symbol].kind, "class" | "interface")
        });
        let kind = if member { "method" } else { "fn" };
        let doc = self.doc(head);
        let symbol = self.define(context, name, kind, (head, body, next), doc);
        let inner = context.inside(name, symbol);
        let stop = if body > 0 && self.kind(body - 1) == Some(Kind::Fat) {
            body - 1
        } else {
            body
        };
        if self.mark(close + 1, b':') {
            self.out.definitions[symbol].returns = self.type_text(&inner, close + 2, stop);
            self.types(&inner, close + 2, stop);
        }
        // Functions see the variables around them.
        let before = variables.len();
        self.parameters((open, close), &inner, variables, (close, next));
        self.scan(body, next, &inner, variables);
        variables.truncate(before);
        next
    }

    fn script_variables(
        &mut self,
        head: usize,
        from: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        // Top-level names are visible to the whole project.
        let shared = context.symbol.is_none() && self.block_end(head) >= self.tokens.len();
        let mut at = from;
        loop {
            let pattern = if self.mark(at, b'{') || self.mark(at, b'[') {
                self.after(at)
            } else if self.name(at).is_some() {
                at + 1
            } else {
                return at;
            };
            let mut equals = pattern;
            let definite = usize::from(self.mark(equals, b'!'));
            let colon = equals + definite;
            if self.mark(colon, b':') {
                equals = self.find(colon, end, |kind| {
                    matches!(kind, Kind::Mark(b'=' | b';')) || kind == Kind::Operator
                });
                equals = equals.min(self.script_end(colon, end));
                self.types(context, colon + 1, equals);
            }
            let typed = (equals > colon)
                .then(|| format!("={}", self.type_text(context, colon + 1, equals)));
            let visible = (at, self.block_end(head));
            if self.is(equals, "of") || self.is(equals, "in") {
                let each = self.is(equals, "of");
                let (next, value) = self.value(equals + 1, end, context, variables);
                let until = self.after(self.block_end(head) + 1);
                for name in self.pattern(at, pattern) {
                    let value = value
                        .clone()
                        .filter(|_| each && pattern == at + 1)
                        .map(|value| format!("{value}\t[]"));
                    self.bind(variables, &name, value, (at, until));
                }
                return next;
            }
            let assigned = self.mark(equals, b'=');
            let required = assigned
                && self.is(equals + 1, "require")
                && self.mark(equals + 2, b'(')
                && self.kind(equals + 3) == Some(Kind::Text);
            let next;
            if required {
                let module = self.script_module(equals + 3);
                if self.mark(at, b'{') {
                    for (from, to) in self.parts(at + 1, pattern - 1) {
                        let Some(name) = self.word(from) else {
                            continue;
                        };
                        let alias = self.word(from + 2).filter(|_| from + 2 < to);
                        let target = super::extend(&module, Some(name));
                        self.import(context, alias.unwrap_or(name).to_owned(), target, true);
                    }
                } else if let Some(name) = self.word(at) {
                    self.import(context, name.to_owned(), module, true);
                }
                next = self.after(equals + 2);
            } else if let Some(name) = self.word(at) {
                let lambda = if assigned {
                    self.script_lambda(equals + 1, end)
                } else {
                    None
                };
                if let Some(range) = lambda {
                    next = self.script_body((name, head), range, end, context, variables);
                } else if assigned && self.is(equals + 1, "class") {
                    next = self.script_class(equals + 1, Some(name), end, context, variables);
                } else if shared {
                    let stop = self.script_end(equals, end);
                    let range = (head, equals.min(stop), stop);
                    let symbol = self.define(context, name, "const", range, self.doc(head));
                    let inner = Context {
                        symbol: Some(symbol),
                        ..context.clone()
                    };
                    let mut value = None;
                    next = if assigned && self.mark(equals + 1, b'{') {
                        self.script_object(name, symbol, equals + 1, end, context, variables)
                    } else if assigned {
                        let (after, found) = self.value(equals + 1, stop, &inner, variables);
                        self.scan(after, stop, &inner, variables);
                        value = found;
                        stop
                    } else {
                        stop
                    };
                    self.out.definitions[symbol].returns = typed.or(value).unwrap_or_default();
                } else {
                    let (after, value) = if assigned {
                        self.value(equals + 1, end, context, variables)
                    } else {
                        (equals, None)
                    };
                    self.bind(variables, name, typed.or(value), visible);
                    next = after;
                }
            } else {
                let names = self.pattern(at, pattern);
                let (after, _) = if assigned {
                    self.value(equals + 1, end, context, variables)
                } else {
                    (equals, None)
                };
                for name in names {
                    if shared {
                        let range = (head, pattern, pattern);
                        self.define(context, &name, "const", range, String::new());
                    } else {
                        self.bind(variables, &name, None, visible);
                    }
                }
                next = after;
            }
            // `let a = 1, b = 2`
            if !self.mark(next, b',') || next >= end {
                return next.max(at + 1);
            }
            at = next + 1;
        }
    }

    /// A top-level object, whose functions are reached through its name.
    fn script_object(
        &mut self,
        name: &str,
        symbol: usize,
        open: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let inner = context.inside_type(name, symbol);
        self.names.types.insert(inner.home.clone());
        let close = self.closing(open, end);
        for (from, to) in self.parts(open + 1, close) {
            let Some(name) = self.word(from) else {
                self.scan(from, to, &inner, variables);
                continue;
            };
            let lambda = if self.mark(from + 1, b':') {
                self.script_lambda(from + 2, to)
            } else {
                None
            };
            if let Some(range) = lambda {
                self.script_body((name, from), range, to, &inner, variables);
            } else if self.mark(from + 1, b':') {
                let symbol = self.define(&inner, name, "field", (from, to, to), self.doc(from));
                let value = self.value(from + 2, to, &inner, &mut Vec::new()).1;
                self.out.definitions[symbol].returns = value.unwrap_or_default();
                self.scan(from + 2, to, &inner, variables);
            } else {
                let place = from + usize::from(self.is(from, "async") && from + 1 < to);
                if self.mark(place + 1, b'(') {
                    self.script_function(place, from, None, to, &inner, variables);
                } else {
                    self.scan(from, to, &inner, variables);
                }
            }
        }
        close + 1
    }

    /// An interface or an enum.
    fn script_shape(&mut self, at: usize, end: usize, context: &Context) -> usize {
        let name = self.word(at + 1).unwrap_or_default();
        let open = self.find_mark(at, end, b'{');
        let close = self.closing(open, end);
        let interface = self.is(at, "interface");
        let kind = if interface { "interface" } else { "enum" };
        let doc = self.doc(at);
        let symbol = self.define(context, name, kind, (at, open, close + 1), doc);
        let inner = context.inside_type(name, symbol);
        self.names.types.insert(inner.home.clone());
        if interface {
            self.script_bases(self.skip_angles(at + 2), open, &inner);
            self.script_members(open + 1, close, &inner);
        } else {
            for (from, to) in self.parts(open + 1, close) {
                if let Some(name) = self.word(from) {
                    self.define(&inner, name, "variant", (from, to, to), self.doc(from));
                }
            }
        }
        close + 1
    }

    /// `extends A implements B, C`
    fn script_bases(&mut self, mut at: usize, to: usize, context: &Context) {
        while at < to {
            if self.name(at).is_none() || self.is(at, "implements") {
                at += 1;
                continue;
            }
            let (path, next) = self.path(at, to);
            self.link(context, "implements", &path, at);
            let after = self.skip_angles(next);
            self.types(context, next, after);
            at = after;
        }
    }

    fn script_class(
        &mut self,
        at: usize,
        name: Option<&str>,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> usize {
        let own = self.name(at + 1).filter(|name| *name != "implements");
        let open = self.find_mark(at, end, b'{');
        let close = self.closing(open, end);
        let Some(name) = name.or(own) else {
            return self.group(open, end, context, variables);
        };
        let doc = self.doc(at);
        let symbol = self.define(context, name, "class", (at, open, close + 1), doc);
        let inner = context.inside_type(name, symbol);
        self.names.types.insert(inner.home.clone());
        let bases = self.skip_angles(at + 1 + usize::from(own.is_some()));
        self.script_bases(bases, open, &inner);
        self.script_members(open + 1, close, &inner);
        close + 1
    }

    fn script_members(&mut self, mut at: usize, end: usize, context: &Context) {
        while at < end {
            let head = at;
            while self.mark(at, b'@') {
                // A decorator.
                let (path, next) = self.path(at + 1, end);
                self.link(context, "use", &path, at + 1);
                at = if self.mark(next, b'(') {
                    self.group(next, end, context, &mut Vec::new())
                } else {
                    next
                };
            }
            while self.word(at).is_some_and(|word| MODIFIERS.contains(&word))
                && (self.word(at + 1).is_some()
                    || matches!(
                        self.kind(at + 1),
                        Some(Kind::Mark(b'[' | b'*') | Kind::Text)
                    ))
            {
                at += 1;
            }
            at += usize::from(self.mark(at, b'*'));
            if at >= end {
                return;
            }
            let Some(name) = self.word(at) else {
                at = match self.kind(at) {
                    // A static block, a computed name or a separator.
                    Some(Kind::Mark(b'{')) => self.group(at, end, context, &mut Vec::new()),
                    Some(Kind::Mark(b'[' | b'(')) => self.after(at),
                    _ => at + 1,
                };
                continue;
            };
            let mut next = at + 1;
            while self.mark(next, b'?') || self.mark(next, b'!') {
                next += 1;
            }
            let open = self.skip_angles(next);
            if self.mark(open, b'(') {
                let close = self.closing(open, end);
                let body = self.script_body_start(close, end);
                if name == "constructor" {
                    self.script_parameter_fields(open, close, context);
                }
                let range = (open, close, body);
                at = self
                    .script_body((name, head), range, end, context, &mut Vec::new())
                    .max(at + 1);
                continue;
            }
            let stop = self.script_end(next, end);
            let equals = self.find_mark(next, stop, b'=');
            if equals < stop
                && let Some(range) = self.script_lambda(equals + 1, stop)
            {
                self.script_body((name, head), range, stop, context, &mut Vec::new());
                at = stop.max(at + 1);
                continue;
            }
            let symbol = self.define(context, name, "field", (head, equals, stop), self.doc(head));
            let inner = Context {
                symbol: Some(symbol),
                ..context.clone()
            };
            let mut returns = None;
            if self.mark(next, b':') {
                let to = equals - usize::from(equals == stop && self.mark(stop - 1, b';'));
                returns = Some(self.type_text(&inner, next + 1, to));
                self.types(&inner, next + 1, to);
            }
            let (after, value) = self.value(equals + 1, stop, &inner, &mut Vec::new());
            self.scan(after, stop, &inner, &mut Vec::new());
            self.out.definitions[symbol].returns = returns.or(value).unwrap_or_default();
            at = stop.max(at + 1);
        }
    }

    /// `constructor(private store: Store)` also declares a field.
    fn script_parameter_fields(&mut self, open: usize, close: usize, context: &Context) {
        for (from, to) in self.parts(open + 1, close) {
            let mut at = from;
            while self.word(at).is_some_and(|word| MODIFIERS.contains(&word)) {
                at += 1;
            }
            if at == from || at >= to {
                continue;
            }
            if let Some(name) = self.name(at) {
                let equals = self.find_mark(at, to, b'=');
                let colon = self.find_mark(at, equals, b':');
                let symbol = self.define(context, name, "field", (from, to, to), String::new());
                self.out.definitions[symbol].returns = self.type_text(context, colon + 1, equals);
            }
        }
    }
}
