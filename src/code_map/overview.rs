// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a project, a folder or a file holds: the answer of `overview`.
use super::*;

/// A list of files is useful up to here; folders are shown beyond it.
const MAX_FILES: usize = 60;

/// A file as a folder's overview lists it.
pub(super) struct Listed {
    pub(super) id: i64,
    pub(super) path: String,
    /// None when its language is not in the map.
    pub(super) lines: Option<usize>,
    pub(super) doc: String,
    pub(super) held: Held,
    pub(super) test: bool,
}

impl Map<'_> {
    pub(super) fn overview(&self, target: &str) -> Result<String, String> {
        if let Some((id, path, held)) = self.file(target)? {
            return self.file_overview(id, &path, held);
        }
        let mut text = self.folder_overview(target)?;
        if matches!(target, "" | ".") {
            let usage = self.usage;
            for (part, what) in [
                (&usage.data, "data and documents"),
                (&usage.scratch, "temporary work that Git does not track"),
            ] {
                if !part.left_out.is_empty() {
                    let _ = writeln!(
                        text,
                        "Not read, for size or past the {} MB kept for {what}: {}.",
                        part.limit / (1024 * 1024),
                        named(&part.left_out)
                    );
                }
            }
        }
        Ok(text)
    }

    fn folder_overview(&self, target: &str) -> Result<String, String> {
        let folder = target.replace('\\', "/");
        let folder = folder.trim_matches('/').trim_start_matches("./");
        let prefix = if matches!(folder, "" | ".") {
            String::new()
        } else {
            format!("{folder}/")
        };
        let files = self.rows(
            "SELECT f.id, f.path, c.lines, c.doc, f.held, c.test FROM source_files f
             LEFT JOIN code_files c ON c.file = f.id
             WHERE substr(f.path, 1, length(?1)) = ?1 ORDER BY f.path",
            [&prefix],
            |row| {
                Ok(Listed {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    lines: row.get(2)?,
                    doc: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    held: row.get::<_, i64>(4)?.into(),
                    test: row.get::<_, Option<bool>>(5)?.unwrap_or_default(),
                })
            },
        )?;
        if files.is_empty() {
            return self.suggest(target);
        }
        let mapped: Vec<_> = files.iter().filter(|file| file.lines.is_some()).collect();
        let mut text = format!(
            "{} files, {} of them code in the map, {} lines.\n",
            files.len(),
            mapped.len(),
            mapped.iter().filter_map(|file| file.lines).sum::<usize>()
        );
        if mapped.len() > MAX_FILES {
            text.push_str(&self.tree_overview(&prefix, &files)?);
            return Ok(text);
        }
        let others: Vec<_> = files.iter().filter(|file| file.lines.is_none()).collect();
        for file in mapped {
            let _ = write!(text, "{} ({})", file.path, file.lines.unwrap_or(0));
            if !file.doc.is_empty() {
                let _ = write!(text, " {}", file.doc);
            }
            let used = self.file_uses(file.id)?;
            if !used.is_empty() {
                let names: Vec<_> = used
                    .iter()
                    .map(|path| path.strip_prefix(&prefix).unwrap_or(path))
                    .collect();
                let _ = write!(text, "\n  uses {}", names.join(", "));
            }
            text.push('\n');
        }
        if !others.is_empty() {
            let _ = writeln!(text, "Other files ({}):", others.len());
            for file in others.iter().take(40) {
                let _ = writeln!(text, "  {}{}", file.path, held_as(file.held));
            }
            more(&mut text, others.len(), 40);
        }
        Ok(text)
    }

    fn file_overview(&self, id: i64, path: &str, held: Held) -> Result<String, String> {
        let about = self.rows(
            "SELECT lines, doc FROM code_files WHERE file = ?1",
            [id],
            |row| Ok((row.get::<_, usize>(0)?, row.get::<_, String>(1)?)),
        )?;
        let Some((lines, doc)) = about.into_iter().next() else {
            return Ok(match held {
                Held::Whole => format!(
                    "{path} is indexed for search, but its language is not in the map. Use read."
                ),
                _ => format!(
                    "{path}{}. find with its name shows what mentions it.",
                    held_as(held)
                ),
            });
        };
        let mut text = format!("{path}, {lines} lines. {doc}\n");
        let mut symbols = self.symbols(
            "s.file = ?1 AND s.kind NOT IN ('field', 'variant') AND NOT s.test",
            [id],
        )?;
        // Values inside a function matter only there.
        let functions: HashSet<String> = symbols
            .iter()
            .filter(|symbol| symbol.is_function())
            .map(Symbol::full)
            .collect();
        symbols.retain(|symbol| symbol.kind != "const" || !functions.contains(&symbol.scope));
        let used = self.file_uses(id)?;
        if !used.is_empty() {
            let _ = writeln!(text, "Uses {}", used.join(", "));
        }
        // Files that name something defined here.
        let names: HashSet<&str> = symbols.iter().map(|symbol| symbol.name.as_str()).collect();
        let others: Vec<(i64, String)> = self.rows(
            "SELECT DISTINCT l.file, f.path FROM code_symbols s JOIN code_links l ON l.name = s.name
             JOIN source_files f ON f.id = l.file
             WHERE s.file = ?1 AND l.file <> ?1 ORDER BY f.path",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut users = Vec::new();
        if !names.is_empty() {
            for (file, name) in others {
                if self.uses_file(file, id)? {
                    users.push(name);
                }
            }
        }
        if !users.is_empty() {
            let _ = writeln!(text, "Used by {}", users.join(", "));
        }
        text.push('\n');
        for symbol in symbols {
            let indent = if symbol.kind == "method" { "  " } else { "" };
            let _ = write!(text, "{indent}{}: {}", symbol.line, symbol.signature);
            if !symbol.doc.is_empty() {
                let _ = write!(text, "  // {}", symbol.doc);
            }
            text.push('\n');
        }
        Ok(text)
    }

    /// What a file names, and the scope it names it in. With `defined`, only names that file
    /// defines.
    fn named_in(&self, file: i64, defined: Option<i64>) -> Result<Vec<(String, String)>, String> {
        self.rows(
            "SELECT DISTINCT l.target, coalesce(s.scope || '::' || s.name, c.module)
             FROM code_links l JOIN code_files c ON c.file = l.file
             LEFT JOIN code_symbols s ON s.id = l.symbol
             WHERE l.file = ?1 AND l.kind NOT IN ('method', 'field', 'through') AND l.target <> ''
               AND (s.id IS NULL OR NOT s.test OR c.test)
               AND (?2 IS NULL OR l.name IN (SELECT name FROM code_symbols WHERE file = ?2))",
            params![file, defined],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    /// Whether a file names something another one defines.
    fn uses_file(&self, file: i64, other: i64) -> Result<bool, String> {
        for (target, scope) in self.named_in(file, Some(other))? {
            let found = self.resolve(&target, file, &scope, 0)?;
            if found.first().is_some_and(|symbol| symbol.file == other) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The other files whose definitions a file names.
    pub(super) fn file_uses(&self, file: i64) -> Result<Vec<String>, String> {
        let mut used = HashSet::new();
        for (target, scope) in self.named_in(file, None)? {
            for symbol in self.resolve(&target, file, &scope, 0)?.iter().take(1) {
                if symbol.file != file {
                    used.insert(symbol.path.clone());
                }
            }
        }
        let mut used: Vec<_> = used.into_iter().collect();
        used.sort();
        Ok(used)
    }
}
