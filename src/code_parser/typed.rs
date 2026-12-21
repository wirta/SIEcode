// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! C# namespaces, types and members, whose declarations start with a type.
use super::{Context, Kind, Parser, Variables, join, summary};

const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "readonly",
    "sealed",
    "abstract",
    "virtual",
    "override",
    "async",
    "partial",
    "extern",
    "unsafe",
    "new",
    "volatile",
    "const",
    "required",
    "file",
    "ref",
    "fixed",
    "scoped",
];
/// Query words that stand before a name without being its type.
const QUERY: &[&str] = &[
    "from",
    "where",
    "select",
    "orderby",
    "group",
    "into",
    "join",
    "let",
    "on",
    "equals",
    "by",
    "ascending",
    "descending",
    "get",
    "set",
    "init",
    "add",
    "remove",
];

impl Parser<'_> {
    /// The members of a file, a namespace or a type.
    pub(super) fn typed_members(&mut self, mut at: usize, end: usize, outer: &Context) {
        let mut context = outer.clone();
        let mut variables = Vec::new();
        while at < end {
            let next = self.typed_member(at, end, &mut context, &mut variables);
            at = next.max(at + 1);
        }
    }

    fn typed_member(
        &mut self,
        start: usize,
        end: usize,
        context: &mut Context,
        variables: &mut Variables,
    ) -> usize {
        let mut doc = self.docs.get(&start).cloned().unwrap_or_default();
        let mut head = start;
        let mut test = false;
        while self.mark(head, b'[') {
            let close = self.closing(head, end);
            for (from, to) in self.parts(head + 1, close) {
                let (path, next) = self.path(from, to);
                let name = super::last(&path);
                test |= matches!(name, "Fact" | "Theory" | "Test" | "TestCase" | "TestMethod");
                self.link(context, "type", &path, from);
                self.scan(next, to, context, variables);
            }
            head = close + 1;
            doc.push_str(self.docs.get(&head).map_or("", String::as_str));
        }
        let doc = summary(&doc);
        let mut at = head;
        while self.word(at).is_some_and(|word| MODIFIERS.contains(&word)) {
            at += 1;
        }
        if at >= end {
            return end;
        }
        let mut own = context.clone();
        own.test |= test;
        match self.word(at) {
            Some("global") if self.is(at + 1, "using") => {
                return self.using(at + 2, end, context, false);
            }
            Some("using") if !self.mark(at + 1, b'(') && context.owner.is_none() => {
                return self.using(at + 1, end, context, true);
            }
            Some("namespace") => {
                let (path, next) = self.path(at + 1, end);
                let mut inner = context.clone();
                inner.scope = join(&context.scope, &path);
                inner.home = inner.scope.clone();
                if self.mark(next, b'{') {
                    let close = self.closing(next, end);
                    self.typed_members(next + 1, close, &inner);
                    return close + 1;
                }
                // It holds the rest of the file.
                *context = inner;
                return next + 1;
            }
            Some("class" | "struct" | "interface" | "enum" | "record")
                if self.name(at + 1).is_some() =>
            {
                return self.typed_type(head, at, end, &own, doc);
            }
            Some("delegate") => {
                let stop = self.find_mark(at, end, b';');
                let open = self.find_mark(at, stop, b'(');
                if let Some(name) = open.checked_sub(1).and_then(|place| self.word(place)) {
                    let symbol = self.define(&own, name, "type", (head, stop, stop + 1), doc);
                    let inner = own.inside(name, symbol);
                    self.names.types.insert(inner.home.clone());
                    self.types(&inner, at + 1, stop);
                }
                return stop + 1;
            }
            Some("event") => at += 1,
            _ => {}
        }
        let Some(owner) = context.owner.clone() else {
            // A statement of a program without a class.
            let stop = self.typed_end(at, end);
            self.scan(at, stop, context, variables);
            return stop;
        };
        if self.is(at, super::last(&owner)) && self.mark(at + 1, b'(') {
            return self.typed_function(head, (at, at), end, &own, doc);
        }
        if let Some(place) = self.typed_type_end(at, end) {
            return self.typed_named(head, (at, place), end, &own, doc);
        }
        self.typed_end(at, end)
    }

    /// The end of a member that needs no closer look.
    fn typed_end(&self, at: usize, end: usize) -> usize {
        let stop = self.find(at, end, |kind| matches!(kind, Kind::Mark(b';' | b'{')));
        if self.mark(stop, b'{') {
            let after = self.after(stop);
            // `var x = new Foo { ... };`
            if self.mark(after, b';') || self.mark(after, b'.') || self.mark(after, b')') {
                return self.find_mark(after, end, b';') + 1;
            }
            return after;
        }
        stop + 1
    }

    fn using(&mut self, mut at: usize, end: usize, context: &Context, private: bool) -> usize {
        let stop = self.find_mark(at, end, b';');
        at += usize::from(self.is(at, "static"));
        let alias = self.word(at).filter(|_| self.mark(at + 1, b'='));
        let place = if alias.is_some() { at + 2 } else { at };
        if self.word(place).is_some() && place < stop {
            let (path, _) = self.path(place, stop);
            let path = path.strip_prefix("cs::").unwrap_or(&path);
            let target = join("cs", path);
            self.import(context, alias.unwrap_or("*").to_owned(), target, private);
        }
        stop + 1
    }

    fn typed_type(
        &mut self,
        head: usize,
        at: usize,
        end: usize,
        context: &Context,
        doc: String,
    ) -> usize {
        let keyword = self.word(at).unwrap_or_default();
        let place = at + 1 + usize::from(matches!(self.word(at + 1), Some("class" | "struct")));
        let Some(name) = self.name(place) else {
            return at + 1;
        };
        let kind = match keyword {
            "interface" => "interface",
            "enum" => "enum",
            "struct" => "struct",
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
        let mut after = self.skip_angles(place + 1);
        if self.mark(after, b'(') {
            // A record's or a class's own parameters are visible in its whole body.
            let close = self.closing(after, body);
            for (from, to) in self.parts(after + 1, close) {
                let stop = self.find_mark(from, to, b'=');
                if let Some(place) = (from..stop).rev().find(|at| self.word(*at).is_some()) {
                    self.typed_field(from, (from, place), to, &inner, String::new());
                }
            }
            after = close + 1;
        }
        let bounds = (after..body)
            .find(|at| self.is(*at, "where"))
            .unwrap_or(body);
        if self.mark(after, b':') {
            for (from, to) in self.parts(after + 1, bounds) {
                if self.word(from).is_some() && keyword != "enum" {
                    let (path, next) = self.path(from, to);
                    self.link(&inner, "implements", &path, from);
                    self.types(&inner, next, to);
                    let open = self.skip_angles(next);
                    if self.mark(open, b'(') {
                        self.scan(open, to, &inner, &mut Vec::new());
                    }
                }
            }
        }
        self.types(&inner, bounds, body);
        if keyword != "enum" {
            self.typed_members(body + 1, close, &inner);
            return next;
        }
        for (from, to) in self.parts(body + 1, close) {
            let mut place = from;
            while self.mark(place, b'[') {
                place = self.after(place);
            }
            if let Some(name) = self.word(place).filter(|_| place < to) {
                let doc = self.doc(from);
                self.define(&inner, name, "variant", (place, to, to), doc);
            }
        }
        next
    }

    /// The token after a type, if one starts here and a name follows it.
    fn typed_type_end(&self, at: usize, end: usize) -> Option<usize> {
        let mut next = if self.mark(at, b'(') {
            // A tuple.
            self.after(at)
        } else {
            let word = self.name(at)?;
            if QUERY.contains(&word) {
                return None;
            }
            self.path(at, end).1
        };
        loop {
            next = match self.kind(next)? {
                Kind::Mark(b'<') => self.angles(next)?,
                Kind::Mark(b'?' | b'*') => next + 1,
                Kind::Mark(b'.') => self.path(next + 1, end).1,
                Kind::Mark(b'[') => {
                    let close = self.closing(next, end);
                    if (next + 1..close).any(|at| !self.mark(at, b',')) {
                        return None;
                    }
                    close + 1
                }
                _ => break,
            };
        }
        let named = self.name(next).is_some() || matches!(self.word(next), Some("this"));
        (named && next < end).then_some(next)
    }

    /// A method, a property or fields, after their type.
    fn typed_named(
        &mut self,
        head: usize,
        (kind, mut place): (usize, usize),
        end: usize,
        context: &Context,
        doc: String,
    ) -> usize {
        // `IFace.Name` implements the interface's member.
        let (_, after) = self.path(place, end);
        place = after - 1;
        let Some(name) = self.word(place) else {
            return self.typed_end(place, end);
        };
        let next = self.skip_angles(place + 1);
        if name == "operator" || self.mark(next, b'[') {
            return self.typed_end(next, end);
        }
        if self.mark(next, b'(') {
            return self.typed_function(head, (kind, place), end, context, doc);
        }
        let stop = if self.mark(next, b'{') {
            let close = self.after(next);
            // `{ get; } = value;`
            if self.mark(close, b'=') {
                self.find_mark(close, end, b';') + 1
            } else {
                close
            }
        } else {
            self.find_mark(next, end, b';') + 1
        };
        // `int a = 1, b = 2;`
        let parts = if self.mark(next, b'{') || self.kind(next) == Some(Kind::Fat) {
            vec![(head, stop)]
        } else {
            self.parts(head, stop)
        };
        let count = parts.len();
        for (index, (from, to)) in parts.into_iter().enumerate() {
            let place = if index == 0 { place } else { from };
            let to = if index + 1 == count { stop } else { to };
            self.typed_field(from, (kind, place), to, context, doc.clone());
        }
        stop
    }

    fn typed_field(
        &mut self,
        head: usize,
        (kind, place): (usize, usize),
        to: usize,
        context: &Context,
        doc: String,
    ) {
        let Some(name) = self.word(place) else { return };
        let signature = (place + 1).max(head + 1);
        let symbol = self.define(context, name, "field", (head, signature, to), doc);
        let type_end = self.typed_type_end(kind, to).unwrap_or(place).min(place);
        let inner = Context {
            symbol: Some(symbol),
            ..context.clone()
        };
        self.out.definitions[symbol].returns = self.type_text(&inner, kind, type_end);
        self.types(&inner, kind, type_end);
        let mut variables = Vec::new();
        self.bind(&mut variables, "value", None, (place, to));
        self.scan(place + 1, to, &inner, &mut variables);
    }

    /// A method, a constructor or a local function. The type is empty for a constructor.
    fn typed_function(
        &mut self,
        head: usize,
        (kind, place): (usize, usize),
        end: usize,
        context: &Context,
        doc: String,
    ) -> usize {
        let name = self.word(place).unwrap_or_default();
        let open = self.skip_angles(place + 1);
        let close = self.closing(open, end);
        let body = self.find(close, end, |kind| {
            matches!(kind, Kind::Mark(b'{' | b';') | Kind::Fat)
        });
        let next = match self.kind(body) {
            Some(Kind::Mark(b'{')) => self.after(body),
            Some(Kind::Fat) => self.find_mark(body, end, b';') + 1,
            _ => body + 1,
        }
        .min(end);
        let local = context.symbol.is_some_and(|symbol| {
            matches!(self.out.definitions[symbol].kind, "method" | "fn" | "field")
        });
        let symbol_kind = if context.owner.is_some() && !local {
            "method"
        } else {
            "fn"
        };
        let symbol = self.define(context, name, symbol_kind, (head, body, next), doc);
        let inner = context.inside(name, symbol);
        if kind < place {
            self.out.definitions[symbol].returns = self.type_text(&inner, kind, place);
            self.types(&inner, kind, place);
        }
        self.types(&inner, place + 1, open);
        let mut variables = Vec::new();
        self.parameters((open, close), &inner, &mut variables, (close, next));
        // `: base(...)` and `where T : Base`.
        let bounds = (close..body)
            .find(|at| self.is(*at, "where"))
            .unwrap_or(body);
        self.scan(close + 1, bounds, &inner, &mut variables);
        self.types(&inner, bounds, body);
        self.scan(body + 1, next, &inner, &mut variables);
        next
    }

    pub(super) fn typed_statement(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<usize> {
        if let Some(next) = self.arrow(at, end, context, variables) {
            return Some(next);
        }
        match self.word(at) {
            Some("new") if self.name(at + 1).is_some() => {
                return Some(self.construct(at, end, context, variables).0);
            }
            Some("new") if at > 0 && self.mark(at + 1, b'(') => {
                // Target-typed new in a declaration, return or expression body.
                // Leave argument inference to the compiler.
                let owner = context.symbol.map(|id| &self.out.definitions[id]);
                let target = if self.mark(at - 1, b'=') && at >= 2 {
                    self.word(at - 2)
                        .and_then(|name| self.variable(variables, name, at))
                        .and_then(|v| v.value.as_deref()?.strip_prefix('='))
                        .or_else(|| {
                            owner
                                .filter(|s| s.kind == "field")
                                .map(|s| s.returns.as_str())
                        })
                } else if self.is(at - 1, "return") || self.kind(at - 1) == Some(Kind::Fat) {
                    owner.map(|s| s.returns.as_str())
                } else {
                    None
                };
                if let Some(target) = target.filter(|s| !s.is_empty()) {
                    let path = target
                        .split('<')
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches('?');
                    let name = super::last(path)
                        .trim_start_matches(super::RELATIVE)
                        .to_owned();
                    self.push_link(context, "call", path.to_owned(), &name, at);
                }
                return Some(at + 1);
            }
            Some("from" | "let" | "into" | "join") if self.name(at + 1).is_some() => {
                // A query's own names.
                let visible = (at, self.block_end(at).min(self.find_mark(at, end, b';')));
                let name = self.word(at + 1).unwrap_or_default();
                self.bind(variables, name, None, visible);
                return Some(at + 2);
            }
            Some("get" | "set" | "init" | "add" | "remove")
                if matches!(self.kind(at + 1), Some(Kind::Mark(b';' | b'{') | Kind::Fat)) =>
            {
                return Some(at + 1);
            }
            Some("as" | "is") => {
                // A type test may also name the value: `is Type name`.
                if self.typed_type_end(at + 1, end).is_none() && self.name(at + 1).is_some() {
                    let (path, next) = self.path(at + 1, end);
                    self.link(context, "type", &path, at + 1);
                    return Some(next);
                }
                return Some(at + 1);
            }
            Some("static" | "async") => return Some(at + 1),
            // The name of an argument.
            Some(_)
                if self.mark(at + 1, b':')
                    && at > 0
                    && matches!(self.kind(at - 1), Some(Kind::Mark(b'(' | b','))) =>
            {
                return Some(at + 2);
            }
            _ => {}
        }
        // `Type name = value`, `out Type name` and the other places that declare a variable.
        let place = self.typed_type_end(at, end)?;
        let after = place + 1;
        let previous = at.checked_sub(1).and_then(|before| self.kind(before));
        let starts = match previous {
            None | Some(Kind::Mark(b';' | b'{' | b'}' | b'(' | b',' | b')' | b':')) => true,
            Some(Kind::Word) => self.name(at - 1).is_none() || self.is(at - 1, "else"),
            Some(Kind::Operator | Kind::Fat) => true,
            _ => false,
        };
        if !starts {
            return None;
        }
        if self.mark(self.skip_angles(after), b'(') {
            let close = self.after(self.skip_angles(after));
            if matches!(self.kind(close), Some(Kind::Mark(b'{') | Kind::Fat))
                || self.is(close, "where")
            {
                return Some(self.typed_function(at, (at, place), end, context, String::new()));
            }
            return None;
        }
        self.types(context, at, place);
        let name = self.word(place)?;
        let typed = format!("={}", self.type_text(context, at, place));
        let implicit = self.is(at, "var") || self.is(at, "dynamic");
        let until = self.block_end(at);
        // What a `foreach` or a pattern in a condition names is also visible in the block.
        let until = if self.mark(until, b')') && self.mark(until + 1, b'{') {
            self.after(until + 1)
        } else if self.mark(until, b')') {
            self.block_end(until)
        } else {
            until
        };
        if self.mark(after, b'=') {
            let (next, value) = self.value(after + 1, end, context, variables);
            let value = if implicit { value } else { Some(typed) };
            self.bind(variables, name, value, (after, until));
            return Some(next);
        }
        if self.is(after, "in") {
            let (next, value) = self.value(after + 1, end, context, variables);
            let value = if implicit {
                value.map(|value| format!("{value}\t[]"))
            } else {
                Some(typed)
            };
            self.bind(variables, name, value, (after, until));
            return Some(next);
        }
        self.bind(
            variables,
            name,
            (!implicit).then_some(typed),
            (place, until),
        );
        Some(after)
    }

    /// `x => ...` and `(a, b) => ...` in C# and JavaScript. The body is read as usual.
    pub(super) fn arrow(
        &mut self,
        at: usize,
        end: usize,
        context: &Context,
        variables: &mut Variables,
    ) -> Option<usize> {
        if let Some(name) = self.name(at) {
            if self.kind(at + 1) != Some(Kind::Fat) {
                return None;
            }
            let visible = (at, self.arrow_end(at + 1));
            self.bind(variables, name, None, visible);
            return Some(at + 2);
        }
        if !self.mark(at, b'(') {
            return None;
        }
        let close = self.closing(at, end);
        let mut fat = close + 1;
        // A TypeScript return type.
        if self.mark(fat, b':') && self.style == super::Style::Script {
            fat = self.find(fat, end, |kind| {
                matches!(kind, Kind::Fat | Kind::Mark(b';' | b',' | b'='))
            });
        }
        if self.kind(fat) != Some(Kind::Fat) || fat >= end {
            return None;
        }
        self.types(context, close + 1, fat);
        let visible = (close, self.arrow_end(fat));
        // Without types, C# lists only names.
        let untyped = self
            .parts(at + 1, close)
            .iter()
            .all(|(from, to)| from + 1 == *to);
        if untyped {
            for name in self.pattern(at + 1, close) {
                self.bind(variables, &name, None, visible);
            }
        } else {
            self.parameters((at, close), context, variables, visible);
        }
        Some(fat + 1)
    }

    pub(super) fn arrow_end(&self, fat: usize) -> usize {
        if self.mark(fat + 1, b'{') {
            self.after(fat + 1)
        } else {
            let close = self.block_end(fat);
            self.find(fat + 1, close, |kind| {
                matches!(kind, Kind::Mark(b',' | b';'))
            })
        }
    }
}
