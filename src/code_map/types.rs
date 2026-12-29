// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Following types: what a value is, as far as the source says, and what its members are.
use super::resolve::overrides;
use super::*;

/// What a value is, as far as the source says.
#[derive(Clone, Debug)]
pub(super) enum Type {
    Unknown,
    /// Something that this project does not define.
    External,
    /// A written type, and where it was written.
    Written {
        text: String,
        file: i64,
        scope: String,
    },
}

impl Type {
    /// A part of a written type, which means the same as where the whole was written.
    fn inner(&self, part: Option<String>) -> Self {
        match (self, part) {
            (Self::Written { file, scope, .. }, Some(text)) => Self::Written {
                text,
                file: *file,
                scope: scope.clone(),
            },
            _ => Self::Unknown,
        }
    }
}

/// A step of a value that calls something: `.Read<Order>()`, or `.TryGet#1` for its second
/// argument, which it gives a value.
pub(super) struct Call<'a> {
    pub(super) name: &'a str,
    /// The types that the call names.
    pub(super) types: Vec<String>,
    pub(super) out: Option<usize>,
}

impl<'a> Call<'a> {
    fn read(step: &'a str) -> Self {
        let step = step.trim_start_matches('.').trim_end_matches("()");
        let (step, out) = match step.rsplit_once('#') {
            Some((step, place)) => (step, place.parse().ok()),
            None => (step, None),
        };
        let (name, types) = step.split_once('<').map_or((step, ""), |(name, types)| {
            (name, types.strip_suffix('>').unwrap_or(types))
        });
        let types = split(types, ',')
            .into_iter()
            .filter(|text| !text.is_empty());
        Self {
            name,
            types: types.map(str::to_owned).collect(),
            out,
        }
    }

    /// The type that a definition's own type parameter stands for in this call.
    fn given(&self, symbol: &Symbol) -> Option<String> {
        if self.types.is_empty() || !symbol.is_function() {
            return None;
        }
        let (_, rest) = symbol.signature.split_once(&format!("{}<", symbol.name))?;
        let parameters = rest.split_once('>')?.0.split(',').map(str::trim);
        let result = match self.out {
            Some(place) => parameter(&symbol.signature, &symbol.name, place)?,
            None => last(&symbol.returns).to_owned(),
        };
        let result = result.trim_start_matches(RELATIVE).trim_end_matches('?');
        let place = parameters.into_iter().position(|name| name == result)?;
        self.types.get(place).cloned()
    }

    /// What a library's method gives that is asked for one type, as in `Read<Order>()`.
    fn asked(&self) -> Option<String> {
        let [asked] = &self.types[..] else {
            return None;
        };
        // Methods that set something up give what they are called on.
        let builds = ["Add", "Use", "Map", "With", "Configure", "Register"];
        if builds.iter().any(|start| self.name.starts_with(start)) {
            return None;
        }
        let several = matches!(self.name, "OfType" | "Cast" | "Empty");
        Some(if several {
            format!("IEnumerable<{asked}>")
        } else {
            asked.clone()
        })
    }
}

/// The type of a C# method's parameter, as its signature writes it.
fn parameter(signature: &str, name: &str, place: usize) -> Option<String> {
    let rest = &signature[signature
        .find(&format!("{name}("))
        .or_else(|| signature.find(&format!("{name}<")))?
        + name.len()..];
    let rest = &rest[rest.find('(')? + 1..];
    let mut depth = 1;
    let close = rest.find(|c: char| {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        depth == 0
    })?;
    let written = *split(&rest[..close], ',').get(place)?;
    let written = written.strip_prefix("out ").unwrap_or(written);
    let (kind, _) = written.split(" = ").next()?.rsplit_once(' ')?;
    Some(kind.trim().to_owned())
}

/// The type of a tuple's part: `Order` for the first of `(Order first, int count)`.
fn tuple_part(text: &str, place: usize) -> Option<String> {
    let inside = text
        .trim_end_matches('?')
        .strip_prefix('(')?
        .strip_suffix(')')?;
    let part = *split(inside, ',').get(place)?;
    let mut depth = 0;
    let named = part.rfind(|c: char| {
        depth += match c {
            '>' | ')' | ']' => 1,
            '<' | '(' | '[' => -1,
            _ => 0,
        };
        c == ' ' && depth == 0
    });
    Some(part[..named.unwrap_or(part.len())].to_owned())
}

/// A type from C# source text, whose names are to be looked up where it stands.
fn as_written(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for character in text.chars() {
        let word = character.is_alphanumeric() || character == '_';
        if word && !inside {
            out.push(RELATIVE);
        }
        inside = word || inside && character == '.';
        if character == '.' {
            out.push_str("::");
        } else {
            out.push(character);
        }
    }
    out
}

/// What an undefined name is: part of the language or a library, or something not understood.
fn unresolved(path: &str) -> Type {
    const KNOWN: &[&str] = &[
        "String", "Vec", "Option", "Result", "Array", "Map", "Set", "Date", "Error", "Promise",
    ];
    let own = ["crate::", "js::"]
        .iter()
        .any(|root| path.starts_with(root));
    let lowercase = path.starts_with(|first: char| !first.is_uppercase());
    if !own
        && (path.contains("::")
            || path.starts_with(RELATIVE)
            || KNOWN.contains(&path)
            || lowercase && !path.is_empty())
    {
        Type::External
    } else {
        Type::Unknown
    }
}

/// Split at a character outside brackets.
pub(super) fn split(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (index, character) in text.char_indices() {
        match character {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            _ if character == separator && depth == 0 => {
                parts.push(text[start..index].trim());
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

/// The name of a written type and its arguments. An array's argument is its element.
fn written_parts(text: &str) -> (String, Vec<String>) {
    let mut text = text.trim().trim_end_matches('?').trim();
    for _ in 0..8 {
        if let Some(element) = text.strip_suffix("[]") {
            return ("Array".into(), vec![element.to_owned()]);
        }
        if let Some(inner) = text.strip_prefix('[') {
            let inner = inner.trim_end_matches(']');
            return ("Array".into(), vec![split(inner, ';')[0].to_owned()]);
        }
        let Some((head, rest)) = text.split_once('<') else {
            return (text.to_owned(), Vec::new());
        };
        let arguments = split(rest.strip_suffix('>').unwrap_or(rest), ',');
        let name = last(head).trim_start_matches(RELATIVE);
        if !TRANSPARENT.contains(&name) {
            let arguments = arguments.into_iter().map(str::to_owned).collect();
            return (head.to_owned(), arguments);
        }
        text = arguments[0].trim_end_matches('?');
    }
    (text.to_owned(), Vec::new())
}

/// Methods that give the same value, its copy or another view of the same elements.
const SAME: &[&str] = &[
    "clone",
    "cloned",
    "copied",
    "to_owned",
    "as_ref",
    "as_mut",
    "as_deref",
    "as_deref_mut",
    "by_ref",
    "iter",
    "iter_mut",
    "into_iter",
    "rev",
    "skip",
    "filter",
    "or_else",
    "to_vec",
    "slice",
    "sort",
    "AsEnumerable",
    "Concat",
    "DefaultIfEmpty",
    "Distinct",
    "DistinctBy",
    "Except",
    "FindAll",
    "Intersect",
    "Reverse",
    "Skip",
    "SkipWhile",
    "Take",
    "TakeLast",
    "TakeWhile",
    "ThenBy",
    "ThenByDescending",
    "ToHashSet",
    "Union",
    "Where",
    "OrderBy",
    "OrderByDescending",
    "ToList",
    "ToArray",
    "ToListAsync",
    "ConfigureAwait",
];

/// Types that are used as if they were what they contain.
const TRANSPARENT: &[&str] = &[
    "Box",
    "Rc",
    "Arc",
    "Ref",
    "RefMut",
    "MutexGuard",
    "Cow",
    "Pin",
    "LazyLock",
    "OnceLock",
    "Task",
    "ValueTask",
    "Nullable",
    "Lazy",
    "Promise",
    "Awaitable",
    "Awaited",
    "Readonly",
    "Partial",
    "Required",
    "Optional",
    "Annotated",
    "ClassVar",
    "Final",
];

/// What a step gives on a type of a library, whose collections and wrappers are known by name.
fn library_step(current: &Type, head: &str, arguments: &[String], call: &Call) -> Type {
    let name = call.name;
    let first = arguments.first().cloned();
    let element = || current.inner(arguments.last().cloned());
    if call.out.is_some() {
        // `TryGetValue(key, out var value)` and the like of a library's collections.
        return if name.starts_with("Try") {
            element()
        } else {
            Type::External
        };
    }
    match name {
        "Key" => current.inner(first.filter(|_| {
            let kind = last(head).trim_start_matches(RELATIVE);
            matches!(kind, "KeyValuePair" | "IGrouping")
        })),
        "Keys" | "Values" if arguments.len() == 2 => {
            let wanted = usize::from(name == "Values");
            current.inner(Some(format!("{}[]", arguments[wanted])))
        }
        _ if SAME.contains(&name) => current.clone(),
        "unwrap" | "expect" | "unwrap_or_default" | "unwrap_or_else" | "unwrap_or" | "borrow"
        | "borrow_mut" => current.inner(first),
        "lock" | "read" | "write" => {
            current.inner(first.filter(|_| matches!(last(head), "Mutex" | "RwLock")))
        }
        "ok" | "ok_or" | "ok_or_else" | "map_err" => {
            current.inner(first.map(|first| format!("Option<{first}>")))
        }
        "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut" | "pop" | "next"
        | "remove" | "pop_front" | "pop_back" | "take" => {
            current.inner(arguments.last().map(|element| format!("Option<{element}>")))
        }
        "First"
        | "FirstOrDefault"
        | "Last"
        | "LastOrDefault"
        | "Single"
        | "SingleOrDefault"
        | "ElementAt"
        | "FirstAsync"
        | "FirstOrDefaultAsync"
        | "SingleOrDefaultAsync"
        | "Find"
        | "FindLast"
        | "MinBy"
        | "MaxBy"
        | "Dequeue"
        | "Peek"
        | "Pop"
        | "Value"
        | "Result"
        | "find"
        | "at"
        | "shift"
        | "current" => element(),
        _ => Type::External,
    }
}

impl Map<'_> {
    /// A member of a type or of what it is based on.
    pub(super) fn member(
        &self,
        holder: &Symbol,
        name: &str,
        level: usize,
    ) -> Result<Vec<Symbol>, String> {
        let mut direct = self.defined(&holder.full(), name)?;
        if level < MAX_LEVEL && overrides(&direct) {
            // The bases may have other methods of the name, which are not hidden.
            for base in self.bases(holder, level)? {
                let above = self.member(&base, name, level + 1)?;
                if above.len() > direct.len() {
                    direct.extend(above);
                    break;
                }
            }
        }
        if !direct.is_empty() || level >= MAX_LEVEL {
            return Ok(direct);
        }
        for base in self.bases(holder, level)? {
            let found = self.member(&base, name, level + 1)?;
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    /// The members of a type and the C# methods that extend it.
    fn members_of(&self, current: &Type, name: &str, level: usize) -> Result<Vec<Symbol>, String> {
        let mut found = self.member_of(current, name, level)?.unwrap_or_default();
        found.extend(self.extensions(current, name, level)?.iter().cloned());
        Ok(found)
    }

    /// Members of a type by name. Nothing means that the type is unknown.
    pub(super) fn member_of(
        &self,
        current: &Type,
        name: &str,
        level: usize,
    ) -> Result<Option<Vec<Symbol>>, String> {
        let Some(holders) = self.holders(current, level)? else {
            return Ok(None);
        };
        for holder in &holders {
            let found = self.member(holder, name, level)?;
            if !found.is_empty() {
                return Ok(Some(found));
            }
        }
        Ok(Some(Vec::new()))
    }

    pub(super) fn bases(&self, holder: &Symbol, level: usize) -> Result<Vec<Symbol>, String> {
        let links = self.rows(
            "SELECT l.target, l.file FROM code_symbols s JOIN code_links l ON l.symbol = s.id
             WHERE s.name = ?1 AND s.scope = ?2 AND l.kind = 'implements'",
            params![holder.name, holder.scope],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
        )?;
        let mut bases = Vec::new();
        for (target, file) in links {
            let found = self.resolve_type(&target, file, &holder.scope, level + 1)?;
            bases.extend(
                found
                    .iter()
                    .filter(|base| base.is_type() && base.full() != holder.full())
                    .cloned(),
            );
        }
        Ok(bases)
    }

    /// C# methods that a value has from outside its type. Their first parameter says for what.
    pub(super) fn extensions(
        &self,
        current: &Type,
        name: &str,
        level: usize,
    ) -> Result<Symbols, String> {
        let known = self.extensions.borrow().get(name).cloned();
        let named = match known {
            Some(known) => known,
            None => {
                let found = Rc::new(self.symbols(
                    "s.name = ?1 AND s.kind = 'method' AND instr(s.signature, '(this ') > 0",
                    [name],
                )?);
                let mut extensions = self.extensions.borrow_mut();
                extensions.insert(name.to_owned(), found.clone());
                found
            }
        };
        if named.is_empty() || !matches!(current, Type::Written { .. }) {
            return Ok(Rc::default());
        }
        let (head, _) = self.parts(current);
        let mut types = vec![last(&head).trim_start_matches(RELATIVE).to_owned()];
        let mut holders = self.holders(current, level)?.unwrap_or_default();
        while let Some(holder) = holders.pop().filter(|_| types.len() < 32) {
            if !types.contains(&holder.name) {
                types.push(holder.name.clone());
            }
            let bases = self.bases(&holder, level)?;
            holders.extend(bases.into_iter().filter(|base| !types.contains(&base.name)));
        }
        let fits = |symbol: &&Symbol| {
            let receiver = symbol.signature.split_once("(this ").map_or("", |(_, r)| r);
            let mut words = receiver.split([' ', '<', '?', '[', ',', ')']);
            let written = words.find(|word| !matches!(*word, "in" | "ref" | "scoped"));
            let written = written.and_then(|word| word.rsplit('.').next());
            types.iter().any(|name| Some(name.as_str()) == written)
        };
        Ok(Rc::new(named.iter().filter(fits).cloned().collect()))
    }

    /// What a definition gives when it is used as a value, or called if it is a function.
    pub(super) fn value(&self, symbol: &Symbol, level: usize) -> Result<Type, String> {
        let written = |text: String| Type::Written {
            text,
            file: symbol.file,
            scope: symbol.full(),
        };
        if symbol.is_type() {
            return Ok(written(symbol.full()));
        }
        if symbol.kind == "variant" {
            return Ok(written(symbol.scope.clone()));
        }
        if symbol.returns.is_empty() {
            return Ok(if symbol.path.ends_with(".rs") && symbol.is_function() {
                Type::External
            } else {
                Type::Unknown
            });
        }
        if symbol.returns.starts_with('=')
            || symbol.returns.contains('\t')
            || symbol.returns.ends_with("()")
        {
            return self.evaluate(&symbol.returns, symbol.file, &symbol.full(), level + 1);
        }
        Ok(written(symbol.returns.clone()))
    }

    /// The type that the steps to a value lead to.
    pub(super) fn evaluate(
        &self,
        steps: &str,
        file: i64,
        scope: &str,
        level: usize,
    ) -> Result<Type, String> {
        if level >= MAX_LEVEL || steps.is_empty() {
            return Ok(Type::Unknown);
        }
        let mut steps = steps.split('\t');
        let first = steps.next().unwrap_or_default();
        let written = |text: String| Type::Written {
            text,
            file,
            scope: scope.to_owned(),
        };
        let mut current = if first == EXTERNAL {
            Type::External
        } else if let Some(text) = first.strip_prefix('=') {
            written(text.to_owned())
        } else {
            let call = Call::read(first);
            match self.resolve(call.name, file, scope, level + 1)?.first() {
                Some(symbol) if symbol.is_function() && call.name == first => Type::Unknown,
                Some(symbol) => match call.given(symbol) {
                    Some(given) => written(given),
                    None => self.result(symbol, &call, level + 1)?,
                },
                None => match (unresolved(call.name), call.asked()) {
                    (Type::External, Some(asked)) => written(asked),
                    (unknown, _) => unknown,
                },
            }
        };
        for step in steps {
            let call = Call::read(step);
            // The types that a call names are known where the call is, not where the method is.
            let given = match &current {
                Type::Written { .. } if !call.types.is_empty() => self
                    .members_of(&current, call.name, level + 1)?
                    .iter()
                    .find_map(|member| call.given(member)),
                _ => None,
            };
            let next = match given {
                Some(given) => written(given),
                None => self.step(&current, step, level + 1)?,
            };
            current = match (&next, call.asked()) {
                (Type::External, Some(asked)) => written(asked),
                _ => next,
            };
        }
        Ok(current)
    }

    /// What a call of a definition gives: its value, or its `out` argument at a place.
    pub(super) fn result(
        &self,
        symbol: &Symbol,
        call: &Call,
        level: usize,
    ) -> Result<Type, String> {
        let Some(place) = call.out else {
            return self.value(symbol, level);
        };
        let extends = symbol.signature.contains("(this ");
        let written = parameter(
            &symbol.signature,
            &symbol.name,
            place + usize::from(extends),
        );
        Ok(written.map_or(Type::Unknown, |written| Type::Written {
            text: as_written(&written),
            file: symbol.file,
            scope: symbol.full(),
        }))
    }

    /// The library collection that a type of the project is based on, such as
    /// `IReadOnlyList<Order>`, which says what its items are.
    pub(super) fn collection(
        &self,
        holders: &[Symbol],
        level: usize,
    ) -> Result<Option<Type>, String> {
        for holder in holders {
            let bases = holder.signature.split_once(" : ").map_or("", |(_, b)| b);
            let bases = bases.split(" where ").next().unwrap_or_default();
            for base in split(bases, ',') {
                let (head, arguments) = written_parts(base);
                let known = [
                    "Enumerable",
                    "List",
                    "Collection",
                    "Set",
                    "Dictionary",
                    "Queue",
                ];
                if !arguments.is_empty() && known.iter().any(|name| head.contains(name)) {
                    return Ok(Some(Type::Written {
                        text: as_written(base),
                        file: holder.file,
                        scope: holder.full(),
                    }));
                }
            }
        }
        if level < MAX_LEVEL {
            for holder in holders {
                let bases = self.bases(holder, level)?;
                if !bases.is_empty()
                    && let Some(found) = self.collection(&bases, level + 1)?
                {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }

    /// What a value becomes by one step: a member, a call, an item or a part of it.
    fn step(&self, current: &Type, step: &str, level: usize) -> Result<Type, String> {
        let Type::Written { text, .. } = current else {
            return Ok(current.clone());
        };
        let holders = self.holders(current, level)?.unwrap_or_default();
        let (head, arguments) = self.parts(current);
        if step == "base" {
            let base = match holders.first() {
                Some(holder) => self.bases(holder, level)?.into_iter().next(),
                None => None,
            };
            return base.map_or(Ok(Type::External), |base| self.value(&base, level));
        }
        if step == "?" {
            let first = arguments.into_iter().next();
            return Ok(current.inner(first.filter(|_| matches!(last(&head), "Result" | "Option"))));
        }
        if let Some(place) = step.strip_prefix("part:") {
            let place: usize = place.parse().unwrap_or_default();
            return Ok(current.inner(if text.starts_with('(') {
                tuple_part(text, place)
            } else {
                arguments.get(place).cloned()
            }));
        }
        if matches!(step, "[]" | "each") {
            if arguments.is_empty()
                && level < MAX_LEVEL
                && let Some(collection) = self.collection(&holders, level + 1)?
            {
                return self.step(&collection, step, level + 1);
            }
            return Ok(current.inner(match (&arguments[..], last(&head)) {
                // The items of a dictionary are pairs.
                ([key, value], name) if step == "each" && name.contains("Dictionary") => {
                    Some(format!("KeyValuePair<{key}, {value}>"))
                }
                (_, name) if step == "each" && name.contains("Lookup") => None,
                _ => arguments.last().cloned(),
            }));
        }
        let call = Call::read(step);
        if !holders.is_empty() {
            return self.member_step(current, &holders, step, level);
        }
        match self.extensions(current, call.name, level)?.first() {
            Some(found) => self.result(found, &call, level + 1),
            None => Ok(library_step(current, &head, &arguments, &call)),
        }
    }

    /// A step to a member of a type of the project, which `holders` define.
    fn member_step(
        &self,
        current: &Type,
        holders: &[Symbol],
        step: &str,
        level: usize,
    ) -> Result<Type, String> {
        let call = Call::read(step);
        let name = call.name;
        for holder in holders {
            let members = self.member(holder, name, level)?;
            let called = name.len() + 1 < step.len();
            let member = members
                .iter()
                .find(|member| member.is_function() == called)
                .or(members.first());
            if let Some(member) = member {
                return self.result(member, &call, level + 1);
            }
        }
        if let Some(found) = self.extensions(current, name, level)?.first() {
            return self.result(found, &call, level + 1);
        }
        if level < MAX_LEVEL
            && let Some(collection) = self.collection(holders, level + 1)?
        {
            return self.step(&collection, step, level + 1);
        }
        Ok(if SAME.contains(&name) {
            current.clone()
        } else {
            Type::Unknown
        })
    }

    /// The definitions of a written type. Nothing means that it is unknown.
    pub(super) fn holders(
        &self,
        current: &Type,
        level: usize,
    ) -> Result<Option<Vec<Symbol>>, String> {
        let Type::Written { text, file, scope } = current else {
            return Ok(matches!(current, Type::External).then(Vec::new));
        };
        let mut unknown = true;
        for part in split(text, '|') {
            if matches!(part, "None" | "null" | "undefined") {
                continue;
            }
            let (head, _) = written_parts(part);
            let found = self.resolve_type(&head, *file, scope, level + 1)?;
            for symbol in found.iter() {
                if symbol.is_type() {
                    return Ok(Some(
                        found.iter().filter(|s| s.is_type()).cloned().collect(),
                    ));
                }
                // An alias, or a value whose type is its own.
                if !symbol.is_function() && symbol.kind != "mod" && level < MAX_LEVEL {
                    let value = self.value(symbol, level + 1)?;
                    return self.holders(&value, level + 2);
                }
            }
            if matches!(unresolved(&head), Type::External) {
                unknown = false;
            }
        }
        Ok((!unknown).then(Vec::new))
    }

    pub(super) fn parts(&self, current: &Type) -> (String, Vec<String>) {
        let Type::Written { text, .. } = current else {
            return Default::default();
        };
        split(text, '|')
            .into_iter()
            .find(|part| !matches!(*part, "None" | "null" | "undefined"))
            .map_or_else(Default::default, written_parts)
    }
}
