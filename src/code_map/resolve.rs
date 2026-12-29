// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Following names and links: which definitions a written path or a link means.
use super::*;

/// Whether C# methods are all of one type. If not, only their parameters tell which is called.
fn one_owner(methods: &[Symbol]) -> bool {
    let mut methods = methods
        .iter()
        .filter(|s| s.kind == "method" && s.path.ends_with(".cs"));
    let first = methods.next();
    first.is_none_or(|first| methods.all(|s| s.scope == first.scope))
}

/// Whether C# methods replace those of a base type.
pub(super) fn overrides(methods: &[Symbol]) -> bool {
    let mut methods = methods.iter().filter(|s| s.path.ends_with(".cs"));
    methods.any(|s| s.signature.contains("override "))
}

/// Methods that libraries have on many types. On an unknown value they are almost never ours.
const COMMON: &[&str] = &[
    "add",
    "all",
    "any",
    "append",
    "apply",
    "as_str",
    "ask",
    "bind",
    "body",
    "build",
    "call",
    "chars",
    "clear",
    "clone",
    "close",
    "collect",
    "connect",
    "contains",
    "copy",
    "count",
    "create",
    "data",
    "delete",
    "display",
    "end",
    "entry",
    "enumerate",
    "error",
    "execute",
    "exists",
    "extend",
    "fill",
    "filter",
    "find",
    "first",
    "flush",
    "format",
    "get",
    "has",
    "id",
    "index",
    "info",
    "insert",
    "into",
    "is_empty",
    "items",
    "iter",
    "join",
    "key",
    "keys",
    "kill",
    "label",
    "last",
    "len",
    "line",
    "lines",
    "load",
    "lock",
    "log",
    "map",
    "match",
    "max",
    "min",
    "name",
    "new",
    "next",
    "open",
    "parse",
    "path",
    "pop",
    "pos",
    "position",
    "push",
    "put",
    "query",
    "read",
    "recv",
    "remove",
    "render",
    "replace",
    "reset",
    "row",
    "run",
    "save",
    "scan",
    "search",
    "send",
    "set",
    "size",
    "sort",
    "source",
    "split",
    "start",
    "state",
    "status",
    "step",
    "stop",
    "strip",
    "submit",
    "take",
    "test",
    "text",
    "then",
    "to_string",
    "trim",
    "type",
    "update",
    "value",
    "values",
    "wait",
    "width",
    "write",
];

impl Map<'_> {
    pub(super) fn defined(&self, scope: &str, name: &str) -> Result<Vec<Symbol>, String> {
        self.symbols(
            "s.name = ?1 AND s.scope = ?2 AND s.kind <> 'impl'",
            params![name, scope],
        )
    }

    /// The definitions that an absolute path means, through re-exports, base types and values.
    pub(super) fn lookup(&self, path: &str, level: usize) -> Result<Symbols, String> {
        if let Some(known) = self.paths.borrow().get(path) {
            return Ok(known.clone());
        }
        let Some((scope, name)) = path.rsplit_once("::").filter(|_| level < MAX_LEVEL) else {
            return Ok(Rc::default());
        };
        // Imports may go in circles.
        self.paths
            .borrow_mut()
            .insert(path.to_owned(), Rc::default());
        let found = Rc::new(self.search(scope, name, level)?);
        self.paths
            .borrow_mut()
            .insert(path.to_owned(), found.clone());
        Ok(found)
    }

    pub(super) fn search(
        &self,
        scope: &str,
        name: &str,
        level: usize,
    ) -> Result<Vec<Symbol>, String> {
        let direct = self.defined(scope, name)?;
        if !direct.is_empty() {
            if overrides(&direct) {
                let holders = self.lookup(scope, level + 1)?;
                if let Some(holder) = holders.iter().find(|holder| holder.is_type()) {
                    return self.member(holder, name, level + 1);
                }
            }
            return Ok(direct);
        }
        // Nothing has this name, also under an alias: no need to look further.
        if !self.exists(name)? {
            return Ok(direct);
        }
        for alias in [name, "*"] {
            let targets: Vec<String> = self.rows(
                "SELECT target FROM code_imports WHERE scope = ?1 AND alias = ?2 AND NOT private",
                params![scope, alias],
                |row| row.get(0),
            )?;
            for target in targets.iter().flat_map(|target| target.split('|')) {
                let path = if alias == "*" {
                    if target == scope {
                        continue;
                    }
                    join(target, name)
                } else {
                    target.to_owned()
                };
                let found = self.lookup(&path, level + 1)?;
                if !found.is_empty() {
                    return Ok(found.to_vec());
                }
            }
        }
        for holder in self.lookup(scope, level + 1)?.iter() {
            let full = holder.full();
            let found = if holder.is_type() {
                self.member(holder, name, level + 1)?
            } else if full != scope {
                self.lookup(&join(&full, name), level + 1)?.to_vec()
            } else if holder.kind != "mod" {
                let value = self.value(holder, level + 1)?;
                self.member_of(&value, name, level + 1)?.unwrap_or_default()
            } else {
                Vec::new()
            };
            if !found.is_empty() {
                return Ok(found);
            }
        }
        // Another package of the same project, by the name in its manifest.
        let path = join(scope, name);
        if let Some((first, rest)) = path.split_once("::") {
            for (package, root) in &self.packages {
                if package == first && root != first {
                    let found = self.lookup(&join(root, rest), level + 1)?;
                    if !found.is_empty() {
                        return Ok(found.to_vec());
                    }
                }
            }
        }
        Ok(Vec::new())
    }

    fn exists(&self, name: &str) -> Result<bool, String> {
        if let Some(known) = self.names.borrow().get(name) {
            return Ok(*known);
        }
        let found = !self
            .rows(
                "SELECT 1 FROM code_symbols WHERE name = ?1 UNION ALL
                 SELECT 1 FROM code_imports WHERE alias = ?1 LIMIT 1",
                [name],
                |_| Ok(()),
            )?
            .is_empty();
        self.names.borrow_mut().insert(name.to_owned(), found);
        Ok(found)
    }

    /// The definitions that a written path means: the first alternative that exists.
    pub(super) fn resolve(
        &self,
        target: &str,
        file: i64,
        scope: &str,
        level: usize,
    ) -> Result<Symbols, String> {
        for path in target.split('|') {
            let found = match path.strip_prefix(RELATIVE) {
                Some(path) => self.relative(path, file, scope, level, false)?,
                None => self.lookup(path, level)?,
            };
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Rc::default())
    }

    /// The definitions of a name that stands where only a type can. A C# property is often
    /// named like its type, and does not hide it there.
    pub(super) fn resolve_type(
        &self,
        target: &str,
        file: i64,
        scope: &str,
        level: usize,
    ) -> Result<Symbols, String> {
        if let Some(path) = target.strip_prefix(RELATIVE) {
            let found = self.relative(path, file, scope, level, true)?;
            if !found.is_empty() {
                return Ok(found);
            }
        }
        self.resolve(target, file, scope, level)
    }

    /// A C# name: in the types and namespaces around it, then in what the file uses.
    pub(super) fn relative(
        &self,
        path: &str,
        file: i64,
        scope: &str,
        level: usize,
        types: bool,
    ) -> Result<Symbols, String> {
        let first = path.split("::").next().unwrap_or(path);
        if level >= MAX_LEVEL || !(self.exists(first)? || self.exists(last(path))?) {
            return Ok(Rc::default());
        }
        let key = (file, scope.to_owned(), path.to_owned(), types);
        if let Some(known) = self.relative.borrow().get(&key) {
            return Ok(known.clone());
        }
        self.relative
            .borrow_mut()
            .insert(key.clone(), Rc::default());
        let mut scopes = vec![scope.to_owned()];
        while let Some((above, _)) = scopes[scopes.len() - 1].rsplit_once("::") {
            let above = above.to_owned();
            scopes.push(above);
        }
        // What the file itself names comes before the usings of all the files of a program.
        let root = scopes.pop().unwrap_or_default();
        let known = self.usings.borrow().get(&file).cloned();
        let usings = match known {
            Some(known) => known,
            None => {
                let mut read = self.rows(
                    "SELECT DISTINCT i.target, i.file <> ?1, f.path,
                        (SELECT path FROM source_files WHERE id = ?1)
                     FROM code_imports i JOIN source_files f ON f.id = i.file
                     WHERE i.alias = '*' AND (i.file = ?1 OR (i.scope = 'cs' AND NOT i.private))",
                    [file],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, bool>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    },
                )?;
                // A repository can hold several programs. The nearest one's usings are meant.
                read.sort_by_key(|(_, elsewhere, path, own)| {
                    let shared = path.split('/').zip(own.split('/'));
                    let shared = shared.take_while(|(a, b)| a == b).count();
                    (*elsewhere, std::cmp::Reverse(shared))
                });
                let read = Rc::new(read.into_iter().map(|(target, ..)| target).collect());
                self.usings.borrow_mut().insert(file, Rc::clone(&read));
                read
            }
        };
        let first = scopes.len();
        scopes.push(root.clone());
        scopes.extend(usings.iter().cloned());
        scopes.push(root);
        let mut found = Symbols::default();
        for (index, scope) in scopes.iter().enumerate() {
            found = if index != first {
                self.lookup(&join(scope, path), level + 1)?
            } else if path.contains("::") {
                continue;
            } else {
                // Without the usings of other files, which a lookup here goes through.
                Rc::new(self.defined(scope, path)?)
            };
            if types && !found.is_empty() {
                let named = found.iter().filter(|s| s.is_type() || s.kind == "type");
                found = Rc::new(named.cloned().collect());
            }
            if !found.is_empty() {
                break;
            }
        }
        self.relative.borrow_mut().insert(key, found.clone());
        Ok(found)
    }

    /// Where a link's names are looked up.
    pub(super) fn scope(&self, link: &Link, from: Option<&Symbol>) -> Result<String, String> {
        match from {
            Some(symbol) => Ok(symbol.full()),
            None => Ok(self
                .rows(
                    "SELECT module FROM code_files WHERE file = ?1",
                    [link.file],
                    |row| row.get(0),
                )?
                .pop()
                .unwrap_or_default()),
        }
    }

    /// What a link leads to, and whether that is certain.
    pub(super) fn follow(
        &self,
        link: &Link,
        from: Option<&Symbol>,
    ) -> Result<(Vec<Symbol>, bool), String> {
        let scope = self.scope(link, from)?;
        if matches!(link.kind.as_str(), "method" | "field") {
            let holder = self.evaluate(&link.target, link.file, &scope, 0)?;
            if let Some(mut found) = self.member_of(&holder, &link.name, 0)? {
                let called = link.kind == "method";
                if found.iter().any(|found| found.is_function() == called) {
                    found.retain(|found| found.is_function() == called);
                }
                if found.is_empty() && called && link.path.ends_with(".cs") {
                    found = self.extensions(&holder, &link.name, 0)?.to_vec();
                }
                let sure = one_owner(&found);
                return Ok((found, sure));
            }
            let mut found = self.candidates(link)?;
            if found.len() > MAX_CANDIDATES {
                found.clear();
            }
            return Ok((found, false));
        }
        if link.target.is_empty() {
            let found = self.symbols("s.name = ?1 AND s.kind = 'macro'", [&link.name])?;
            return Ok((found, true));
        }
        let named = if matches!(link.kind.as_str(), "type" | "implements") {
            self.resolve_type(&link.target, link.file, &scope, 0)?
        } else {
            self.resolve(&link.target, link.file, &scope, 0)?
        };
        let mut found = named.to_vec();
        if link.kind == "through" {
            found.retain(|found| matches!(found.kind.as_str(), "field" | "const"));
            return Ok((found, true));
        }
        if link.path.ends_with(".cs") {
            // `new Coin(...)` where a property is called Coin, too.
            if link.kind == "call" && found.iter().all(|s| s.kind == "field") {
                found = self
                    .resolve_type(&link.target, link.file, &scope, 0)?
                    .to_vec();
            }
            // Inside a nested type an unqualified reference to its name can
            // resolve to its own constructor. A type annotation never calls it.
            if link.kind == "call" {
                let mut constructors = Vec::new();
                for ty in found.iter().filter(|s| s.is_type()) {
                    constructors.extend(self.defined(&ty.full(), &ty.name)?);
                }
                found.extend(constructors);
            } else {
                found.retain(|s| !(s.kind == "method" && last(&s.scope) == s.name));
            }
        }
        // `format!` is not a function called `format`.
        found.retain(|found| (found.kind == "macro") == (link.kind == "macro"));
        let sure = one_owner(&found);
        Ok((found, sure))
    }

    /// Members that a link through an unknown value could mean.
    pub(super) fn candidates(&self, link: &Link) -> Result<Vec<Symbol>, String> {
        if COMMON.contains(&link.name.as_str()) {
            return Ok(Vec::new());
        }
        let family = code_parser::family(&link.path);
        let mut found = self.symbols(
            "s.name = ?1 AND s.kind IN ('method', 'field')",
            [&link.name],
        )?;
        found.retain(|symbol| {
            code_parser::family(&symbol.path) == family
                && (symbol.kind == "method") == (link.kind == "method")
                && (!symbol.test || self.test_files.contains(&link.file))
        });
        Ok(found)
    }
}
