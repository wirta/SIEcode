// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What the user says about parts of the project: which files are tests, which are kept only as
//! history, which the index leaves out, and which are ordinary code although their name says
//! otherwise. A label belongs to a pattern as in `.gitignore`. Labels live in the project's
//! memory database.
use crate::code_parser;
use crate::memory;
use crate::project_search::{self, Pattern};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::Path;

/// Where several labels cover a file, the first of these counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Label {
    /// Ordinary project code, whatever its name or another label says.
    Code,
    /// Left out of the index.
    Ignore,
    /// Searchable, but left out of duplicates, impact and the edit check.
    Archive,
    Tests,
}

impl Label {
    const ALL: [Self; 4] = [Self::Code, Self::Ignore, Self::Archive, Self::Tests];

    fn key(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Ignore => "ignore",
            Self::Archive => "archive",
            Self::Tests => "tests",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Code => "Project code",
            Self::Ignore => "Ignored",
            Self::Archive => "Archive",
            Self::Tests => "Tests",
        }
    }
}

/// The project's labels, read once for each question.
#[derive(Default)]
pub struct Labels {
    rules: Vec<(Label, String, Pattern)>,
}

impl Labels {
    /// None are saved until the user adds the first one.
    pub fn read(db: &Connection) -> Self {
        let rows = db
            .prepare("SELECT label, pattern FROM project_labels ORDER BY pattern")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap_or_default();
        let mut rules: Vec<_> = rows
            .into_iter()
            .filter_map(|(key, text)| {
                let label = Label::ALL.into_iter().find(|label| label.key() == key)?;
                let pattern = Pattern::new(&text)?;
                Some((label, text, pattern))
            })
            .collect();
        rules.sort_by_key(|(label, _, _)| *label);
        Self { rules }
    }

    /// What the user calls a file, by its relative path.
    pub fn of(&self, path: &str) -> Option<Label> {
        let mut rules = self.rules.iter();
        let found = rules.find(|(_, _, pattern)| pattern.covers(path, false));
        found.map(|(label, _, _)| *label)
    }

    /// Whether nothing in a folder can be indexed, so that it need not be looked through.
    pub fn ignores_folder(&self, path: &str) -> bool {
        self.rules
            .iter()
            .take_while(|(label, _, _)| *label <= Label::Ignore)
            .try_fold(false, |ignored, (label, _, pattern)| match label {
                // A file inside may be called code.
                Label::Code => None,
                _ => Some(ignored || pattern.covers(path, true)),
            })
            .unwrap_or(false)
    }

    /// Whether the user says that a file holds tests, or that it does not.
    pub fn tests(&self, path: &str) -> Option<bool> {
        match self.of(path)? {
            Label::Tests => Some(true),
            Label::Code => Some(false),
            Label::Archive | Label::Ignore => None,
        }
    }

    pub fn archive(&self, path: &str) -> bool {
        self.of(path) == Some(Label::Archive)
    }

    /// Whether a file only holds history: the user says so, or a folder's name does.
    pub fn history(&self, path: &str) -> bool {
        match self.of(path) {
            Some(label) => label == Label::Archive,
            None => archive_pattern(path).is_some(),
        }
    }
}

/// The folder in a path that is called an archive.
fn archive_pattern(path: &str) -> Option<String> {
    folder_pattern(path, |part| {
        part.eq_ignore_ascii_case("archive") || part.eq_ignore_ascii_case("archives")
    })
}

/// The first folder in a path whose name fits, as a pattern for that folder alone.
pub fn folder_pattern(path: &str, fits: impl Fn(&str) -> bool) -> Option<String> {
    let mut end = 0;
    for part in path.split_inclusive('/') {
        end += part.len();
        if part.strip_suffix('/').is_some_and(&fits) {
            return Some(format!("/{}", &path[..end]));
        }
    }
    None
}

fn database(project: &Path) -> Result<Connection, String> {
    let db = memory::database(project)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_labels(
            pattern TEXT PRIMARY KEY, label TEXT NOT NULL)",
    )
    .map_err(|error| error.to_string())?;
    Ok(db)
}

/// Give a pattern a label, or take it away. The files it covers are read again before the next
/// question, since the index keeps which definitions are tests.
pub fn set(project: &Path, text: &str, label: Option<Label>) -> Result<(), String> {
    let text = text.trim().replace('\\', "/");
    let pattern = Pattern::new(&text).ok_or(
        "Write a folder such as Tools/Checks/ or a pattern such as *Checks.cs. A pattern cannot \
         begin with ! or #.",
    )?;
    let db = database(project)?;
    match label {
        Some(label) => db.execute(
            "INSERT OR REPLACE INTO project_labels VALUES (?1, ?2)",
            [text.as_str(), label.key()],
        ),
        None => db.execute("DELETE FROM project_labels WHERE pattern = ?1", [&text]),
    }
    .map_err(|error| error.to_string())?;
    project_search::read_again(project, |path| pattern.covers(path, false))
}

/// A pattern with its label and the files it covers now.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub pattern: String,
    pub label: Label,
    /// None are known where the index leaves them out.
    pub files: Vec<String>,
}

/// What the project's files are called, for the user to look through and correct.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Survey {
    pub saved: Vec<Entry>,
    /// What SIECode takes for tests or an archive by itself.
    pub automatic: Vec<Entry>,
    /// What a name suggests. It counts only after the user adds it.
    pub suggested: Vec<Entry>,
}

/// Look through the project as it is on disk now.
pub fn survey(project: &Path) -> Result<Survey, String> {
    let (paths, scratch) = project_search::paths(project)?;
    let labels = Labels::read(&database(project)?);
    let mut automatic = BTreeSet::new();
    let mut suggested: BTreeSet<_> = scratch
        .into_iter()
        .map(|folder| (Label::Ignore, folder))
        .collect();
    for path in paths.iter().filter(|path| labels.of(path).is_none()) {
        if let Some(pattern) = code_parser::test_pattern(path) {
            automatic.insert((Label::Tests, pattern));
        } else if let Some(pattern) = archive_pattern(path) {
            automatic.insert((Label::Archive, pattern));
        } else if let Some(pattern) = checks_pattern(path) {
            suggested.insert((Label::Tests, pattern));
        }
    }
    let entry = |(label, text): (Label, String)| {
        let pattern = Pattern::new(&text)?;
        let covered = paths.iter().filter(|path| pattern.covers(path, false));
        let files = covered.cloned().collect();
        Some(Entry {
            pattern: text,
            label,
            files,
        })
    };
    let saved = labels.rules.iter();
    Ok(Survey {
        saved: saved
            .filter_map(|(label, text, _)| entry((*label, text.clone())))
            .collect(),
        automatic: automatic.into_iter().filter_map(entry).collect(),
        suggested: suggested.into_iter().filter_map(entry).collect(),
    })
}

/// A folder or file of code called checks. Many projects call their tests so, but in others,
/// such as ASP.NET's health checks, they are part of the program. So this is only suggested.
fn checks_pattern(path: &str) -> Option<String> {
    if !code_parser::supports(path) {
        return None;
    }
    let checks = |name: &str| name.ends_with("Checks") || name == "checks";
    folder_pattern(path, checks).or_else(|| {
        let name = path.rsplit('/').next()?;
        let (stem, extension) = name.rsplit_once('.')?;
        checks(stem.split('.').next()?).then(|| match stem.contains('.') {
            true => format!("*Checks.*.{extension}"),
            false => format!("*Checks.{extension}"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_map;
    use crate::project_search::tests::{project, track};
    use std::sync::atomic::AtomicBool;

    fn ask(root: &Path, operation: &str, target: &str) -> String {
        let cancel = AtomicBool::new(false);
        code_map::query(root, operation, target, "", "test", &cancel).unwrap()
    }

    #[test]
    fn a_label_changes_what_is_a_test_until_it_is_removed() {
        let root = project(&[
            ("Shop/Cart.cs", "class Cart { public void Total() {} }"),
            (
                "Tools/CartChecks/Run.cs",
                "class Run { void All(Cart cart) { cart.Total(); } }",
            ),
            (
                "Tools/CartChecks/Real.cs",
                "class Real { void Play(Cart cart) { cart.Total(); } }",
            ),
        ]);
        let root = root.path();
        assert!(ask(root, "impact", "Cart.Total").contains("No tests found"));
        set(root, "Tools\\CartChecks/", Some(Label::Tests)).unwrap();
        let answer = ask(root, "impact", "Cart.Total");
        let tests = answer.split_once("Tests that reach it (2):").unwrap().1;
        assert!(
            tests.contains("Run::All") && tests.contains("Real::Play"),
            "{answer}"
        );
        // One file in the folder can be taken back.
        set(root, "Tools/CartChecks/Real.cs", Some(Label::Code)).unwrap();
        let answer = ask(root, "impact", "Cart.Total");
        assert!(answer.contains("Tests that reach it (1):"), "{answer}");
        assert!(
            answer.contains("Directly affected (1):\n  Real::Play"),
            "{answer}"
        );
        set(root, "Tools/CartChecks/", None).unwrap();
        assert!(ask(root, "impact", "Cart.Total").contains("No tests found"));
        for wrong in ["", "  ", "!Tools/", "# note"] {
            assert!(set(root, wrong, Some(Label::Tests)).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn an_archive_is_searchable_but_out_of_duplicates_and_impact() {
        let body = "{ let total = units * rate; let taxed = total + fee(4); taxed }";
        let copy = |name: &str| format!("pub fn {name}(units: i32, rate: i32) -> i32 {body}\n");
        let root = project(&[
            (
                "src/main.rs",
                "mod cart;\nmod old;\nfn main() { cart::price(1, 2); }\n",
            ),
            ("src/cart.rs", &copy("price")),
            (
                "src/old.rs",
                &(copy("amount") + "fn again() { crate::cart::price(3, 4); }\n"),
            ),
        ]);
        let root = root.path();
        assert!(ask(root, "duplicates", "").contains("(1 groups)"));
        assert!(ask(root, "impact", "cart::price").contains("old::again"));
        set(root, "src/old.rs", Some(Label::Archive)).unwrap();
        let answer = ask(root, "duplicates", "");
        assert!(answer.contains("No matching"), "{answer}");
        assert!(answer.contains("1 group in archives left out"), "{answer}");
        let answer = ask(root, "impact", "cart::price");
        assert!(!answer.contains("old::again"), "{answer}");
        assert!(
            answer.contains("1 use in folders labelled Archive left out"),
            "{answer}"
        );
        assert!(ask(root, "find", "again").contains("src/old.rs:2"));
    }

    #[test]
    fn an_ignored_folder_leaves_the_index_except_what_is_called_code() {
        let root = project(&[
            ("src/main.rs", "fn main() {}"),
            ("trial/idea.rs", "fn unique_idea() {}"),
            ("trial/kept.rs", "fn unique_kept() {}"),
        ]);
        let root = root.path();
        assert!(ask(root, "find", "unique_idea").contains("trial/idea.rs:1"));
        set(root, "/trial/", Some(Label::Ignore)).unwrap();
        assert!(!ask(root, "find", "unique_idea").contains("trial/idea.rs"));
        assert!(ask(root, "overview", "").starts_with("1 files"));
        set(root, "trial/kept.rs", Some(Label::Code)).unwrap();
        assert!(ask(root, "find", "unique_kept").contains("trial/kept.rs:1"));
        assert!(!ask(root, "find", "unique_idea").contains("trial/idea.rs"));
        set(root, "/trial/", None).unwrap();
        assert!(ask(root, "find", "unique_idea").contains("trial/idea.rs:1"));
    }

    #[test]
    fn the_survey_tells_saved_automatic_and_suggested_labels_apart() {
        let root = project(&[
            ("Shop/Cart.cs", "class Cart {}"),
            ("Shop/PriceChecks.cs", "class PriceChecks {}"),
            ("Shop/OldTests.cs", "class OldTests {}"),
            ("Tools/PageChecks/Run.cs", "class Run {}"),
            ("docs/Archive/plan.md", "# Plan"),
            ("tests/one.py", "one = 1"),
            ("tmp/idea.py", "idea = 1"),
        ]);
        let root = root.path();
        track(root, &["Shop", "Tools", "docs", "tests"]);
        set(root, "Shop/Cart.cs", Some(Label::Tests)).unwrap();
        let found = survey(root).unwrap();
        let named = |entries: &[Entry]| {
            entries
                .iter()
                .map(|entry| format!("{:?} {} {}", entry.label, entry.pattern, entry.files.len()))
                .collect::<Vec<_>>()
        };
        assert_eq!(named(&found.saved), ["Tests Shop/Cart.cs 1"]);
        assert_eq!(
            named(&found.automatic),
            [
                "Archive /docs/Archive/ 1",
                "Tests *Tests.cs 1",
                "Tests /tests/ 1"
            ]
        );
        assert_eq!(
            named(&found.suggested),
            [
                "Ignore /tmp/ 1",
                "Tests *Checks.cs 1",
                "Tests /Tools/PageChecks/ 1"
            ]
        );
        // Each pattern works as it is shown.
        for entry in found.automatic.iter().chain(&found.suggested) {
            set(root, &entry.pattern, Some(Label::Code)).unwrap();
        }
        let after = survey(root).unwrap();
        assert!(
            after.automatic.is_empty() && after.suggested.is_empty(),
            "{after:?}"
        );
        assert_eq!(after.saved.len(), 7);
    }
}
