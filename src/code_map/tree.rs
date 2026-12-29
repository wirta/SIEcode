// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The folders of a large part of a project in two levels: how much code each holds, what the
//! rest of the code uses from it most, and the folders it uses itself.
use super::overview::Listed;
use super::*;

/// About one screen.
const ROWS: usize = 40;

/// A definition that other files can use: its id, its name and its file.
type Place<'a> = (i64, String, &'a str);

#[derive(Default)]
struct Folder<'a> {
    files: usize,
    code: usize,
    lines: usize,
    tests: usize,
    archived: usize,
    /// Code files that lie in it directly.
    own: Vec<&'a Listed>,
    /// The users of each definition, by its id.
    used: HashMap<i64, (String, HashSet<i64>)>,
    uses: HashMap<&'a str, HashSet<i64>>,
}

impl Folder<'_> {
    fn kind(&self) -> &'static str {
        if self.archived == self.code {
            " (archive)"
        } else if self.tests * 2 > self.code {
            " (tests)"
        } else {
            ""
        }
    }
}

struct Tree<'a> {
    /// What the paths of all its files begin with.
    prefix: &'a str,
    folders: BTreeMap<&'a str, Folder<'a>>,
    /// Files that lie in none of the folders.
    here: Vec<&'a Listed>,
}

impl<'a> Tree<'a> {
    fn new(prefix: &'a str, files: &'a [Listed], labels: &Labels) -> Self {
        let mut tree = Self {
            prefix,
            folders: BTreeMap::new(),
            here: Vec::new(),
        };
        for file in files {
            for level in 0..2 {
                let Some(folder) = tree.at(&file.path, level) else {
                    let above = tree.at(&file.path, 0);
                    match above.and_then(|folder| tree.folders.get_mut(folder)) {
                        None => tree.here.push(file),
                        Some(folder) if file.lines.is_some() => folder.own.push(file),
                        Some(_) => {}
                    }
                    break;
                };
                let entry = tree.folders.entry(folder).or_default();
                entry.files += 1;
                if let Some(lines) = file.lines {
                    entry.code += 1;
                    entry.lines += lines;
                    entry.tests += usize::from(file.test);
                    entry.archived += usize::from(labels.history(&file.path));
                }
            }
        }
        tree
    }

    /// The folder of a file at a level below the prefix, without the file's own name.
    fn at<'p>(&self, path: &'p str, level: usize) -> Option<&'p str> {
        let rest = path.strip_prefix(self.prefix)?;
        let (end, _) = rest.match_indices('/').nth(level)?;
        Some(&path[..self.prefix.len() + end + 1])
    }

    /// Whether a folder is of the first level.
    fn first(&self, folder: &str) -> bool {
        folder[self.prefix.len()..].matches('/').count() == 1
    }

    /// Keep that a file, which may lie outside, uses a definition of another folder.
    fn connect(&mut self, from: Option<&'a str>, user: i64, (id, name, path): &Place<'a>) {
        for level in 0..2 {
            let from = from.and_then(|from| self.at(from, level));
            let to = self.at(path, level);
            if from == to {
                continue;
            }
            if let Some(folder) = to.and_then(|to| self.folders.get_mut(to)) {
                let known = folder.used.entry(*id);
                let known = known.or_insert_with(|| (name.clone(), HashSet::new()));
                known.1.insert(user);
            }
            // What lies directly in a first level is named by that.
            let to = to.or_else(|| self.at(path, 0));
            if let Some((to, folder)) = to.zip(from.and_then(|from| self.folders.get_mut(from))) {
                folder.uses.entry(to).or_default().insert(user);
            }
        }
    }

    /// The folders of the second level that are shown, and how many are not. Whole first levels
    /// are shown; the rest of the screen goes to the largest below them.
    fn below(&self) -> (HashSet<&'a str>, usize) {
        let mut below: Vec<_> = self
            .folders
            .iter()
            .filter(|(folder, about)| !self.first(folder) && about.code > about.archived)
            // A folder that holds all of the one above says nothing more.
            .filter(|(folder, about)| {
                let above = self.at(folder, 0);
                above.is_none_or(|above| self.folders[above].code > about.code)
            })
            .map(|(folder, about)| (about.lines, *folder))
            .collect();
        below.sort_by_key(|(lines, folder)| (std::cmp::Reverse(*lines), *folder));
        let top = self.folders.iter();
        let top = top.filter(|(folder, about)| self.first(folder) && about.code > 0);
        let room = ROWS.saturating_sub(top.count()).max(10);
        let hidden = below.split_off(below.len().min(room));
        (
            below.into_iter().map(|(_, folder)| folder).collect(),
            hidden.len(),
        )
    }

    /// One folder with code.
    fn row(&self, text: &mut String, folder: &str, about: &Folder) {
        let (indent, shown) = if self.first(folder) {
            ("", 5)
        } else {
            ("  ", 3)
        };
        let kind = about.kind();
        let _ = write!(
            text,
            "{indent}{folder}{kind}  {} files, {} lines",
            about.code, about.lines
        );
        let used = about.used.values();
        let used = used.map(|(name, users)| (users.len(), name.as_str()));
        let used = most(used.collect(), shown);
        if !used.is_empty() {
            let _ = write!(text, ": {used}");
        }
        let uses = about.uses.iter();
        let uses = uses.map(|(to, users)| (users.len(), to.trim_end_matches('/')));
        let uses = most(uses.collect(), shown);
        if !uses.is_empty() {
            let _ = write!(text, "; uses {uses}");
        }
        text.push('\n');
        if kind.is_empty() && !about.own.is_empty() {
            let _ = writeln!(text, "  files: {}", largest(&about.own, 6));
        }
    }

    fn write(&self) -> String {
        let (below, hidden) = self.below();
        let mut text = String::from(
            "Each folder: its size, what other folders use from it most, and what it uses. \
             Ask for an overview of one for all its files.\n",
        );
        let mut plain = Vec::new();
        for (folder, about) in &self.folders {
            if about.code > 0 && (self.first(folder) || below.contains(folder)) {
                self.row(&mut text, folder, about);
            } else if about.code == 0 && self.first(folder) {
                plain.push(format!("{folder} ({})", about.files));
            }
        }
        if hidden > 0 {
            let _ = writeln!(text, "  … and {hidden} smaller folders below these");
        }
        if !plain.is_empty() {
            let _ = writeln!(text, "Without code: {}", plain.join(", "));
        }
        if !self.here.is_empty() {
            let files = largest(&self.here, 12);
            let _ = writeln!(text, "Files directly here ({}): {files}", self.here.len());
        }
        text
    }
}

/// The names that count the most.
fn most(mut counted: Vec<(usize, &str)>, shown: usize) -> String {
    counted.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    counted.truncate(shown);
    let names: Vec<_> = counted.into_iter().map(|(_, name)| name).collect();
    names.join(", ")
}

/// The largest files by name, with their lines, and how many more there are.
fn largest(files: &[&Listed], shown: usize) -> String {
    let mut files = files.to_vec();
    files.sort_by_key(|file| std::cmp::Reverse(file.lines));
    let names: Vec<_> = files
        .iter()
        .take(shown)
        .map(|file| {
            let name = file.path.rsplit('/').next().unwrap_or_default();
            let lines = file.lines.map(|lines| format!(" ({lines})"));
            format!("{name}{}", lines.unwrap_or_default())
        })
        .collect();
    let mut text = names.join(", ");
    if files.len() > shown {
        let _ = write!(text, " and {} more", files.len() - shown);
    }
    text
}

/// The definitions of some files, to find by what a link writes. Written paths are compared as
/// they are, and a C# type by its name where only one has it. Following every name of a large
/// project would take a minute.
struct Places<'a> {
    paths: HashMap<String, Place<'a>>,
    /// The full path of each C# type, by its name. None where several have the name.
    types: HashMap<String, Option<String>>,
}

impl<'a> Places<'a> {
    fn find(&self, target: &str) -> Option<&Place<'a>> {
        target.split('|').find_map(|path| {
            if let Some(path) = path.strip_prefix(RELATIVE) {
                let known = path.split("::").find_map(|part| self.types.get(part));
                return self.paths.get(known?.as_deref()?);
            }
            // A method is known by its type.
            let mut path = path;
            loop {
                if let Some(place) = self.paths.get(path) {
                    return Some(place);
                }
                path = path.rsplit_once("::")?.0;
            }
        })
    }
}

impl Map<'_> {
    pub(super) fn tree_overview(&self, prefix: &str, files: &[Listed]) -> Result<String, String> {
        let mut tree = Tree::new(prefix, files, self.labels);
        let own: HashMap<i64, &str> = files.iter().map(|f| (f.id, f.path.as_str())).collect();
        let places = self.places(&own)?;
        // What tests and old copies use says little of how the program is built.
        let named = self.rows(
            "SELECT DISTINCT l.target, l.file FROM code_links l
             JOIN code_files c ON c.file = l.file LEFT JOIN code_symbols s ON s.id = l.symbol
             WHERE l.kind NOT IN ('method', 'field', 'through') AND NOT c.test
             AND (s.id IS NULL OR NOT s.test)",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
        for (target, user) in named {
            let from = own.get(&user).copied();
            if let Some(place) = places.find(&target)
                && !from.is_some_and(|from| self.labels.history(from))
            {
                tree.connect(from, user, place);
            }
        }
        Ok(tree.write())
    }

    /// The definitions of the files, by id, and the types of the whole project.
    fn places<'f>(&self, files: &HashMap<i64, &'f str>) -> Result<Places<'f>, String> {
        let mut paths = HashMap::new();
        let mut csharp = BTreeMap::new();
        for symbol in self.symbols(
            "s.kind IN ('struct', 'enum', 'trait', 'class', 'interface', 'fn') AND NOT s.test",
            [],
        )? {
            if self.labels.history(&symbol.path) {
                continue;
            }
            let full = symbol.full();
            if symbol.is_type() && full.starts_with("cs::") {
                csharp.insert(full.clone(), symbol.name.clone());
            }
            if let Some(file) = files.get(&symbol.file) {
                let place = (symbol.id, symbol.name, *file);
                paths.entry(full).or_insert(place);
            }
        }
        // Parts of one type in several files are one. A type inside another is named mostly there,
        // and elsewhere its name often means something of a library.
        let mut types = HashMap::new();
        for (full, name) in &csharp {
            if !csharp.contains_key(code_parser::parent(full)) {
                types
                    .entry(name.clone())
                    .and_modify(|known| *known = None)
                    .or_insert_with(|| Some(full.clone()));
            }
        }
        Ok(Places { paths, types })
    }
}
