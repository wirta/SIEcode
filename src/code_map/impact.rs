// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a change could reach: the answer of `impact`.
use super::*;

/// Rows in one evidence category, in the order they were found. Identical locations at
/// different distances or certainty levels must stay separate. Numbers refer to the input order.
#[derive(Default)]
struct ImpactRows {
    pub(super) rows: Vec<(String, Vec<usize>)>,
    pub(super) places: HashMap<String, usize>,
    /// Who uses the targets, since a row may stand for a whole file of them.
    pub(super) users: HashSet<String>,
    by_file: bool,
}

impl ImpactRows {
    fn add(&mut self, number: usize, row: String) {
        let next = self.rows.len();
        let at = *self.places.entry(row.clone()).or_insert(next);
        if at == next {
            self.rows.push((row, Vec::new()));
        }
        let targets = &mut self.rows[at].1;
        if targets.last() != Some(&number) {
            targets.push(number);
        }
    }

    /// One row for each user, or for each file when there are more than `limit`, at most
    /// `most` files. The limits are for one target, so that each of several is told as much as
    /// when it is asked alone.
    fn add_users(&mut self, number: usize, users: &[User], limit: usize, most: usize) {
        self.users.extend(users.iter().map(User::label));
        if users.len() <= limit {
            for user in users {
                self.add(number, user.label());
            }
            return;
        }
        let mut files: Vec<(&str, Vec<&User>)> = Vec::new();
        for user in users {
            match files.iter_mut().find(|(path, _)| *path == user.path) {
                Some((_, users)) => users.push(user),
                None => files.push((&user.path, vec![user])),
            }
        }
        self.by_file = true;
        // The files with most of it first, and otherwise the nearest.
        files.sort_by_key(|(_, users)| std::cmp::Reverse(users.len()));
        for (path, users) in files.iter().take(most) {
            let names: Vec<_> = users.iter().take(5).map(|user| user.brief()).collect();
            let rest = match users.len().saturating_sub(5) {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            self.add(number, format!("{path}  {}{rest}", names.join(", ")));
        }
        if files.len() > most {
            self.add(number, format!("… and {}", more_files(files.len() - most)));
        }
    }

    fn write(mut self, text: &mut String, title: &str, batch: bool) {
        // What is left out comes after the rows of every target.
        self.rows.sort_by_key(|(row, _)| row.starts_with('…'));
        if !self.rows.is_empty() {
            let count = match self.by_file {
                true => format!("{}, by file", self.users.len()),
                false => self.rows.len().to_string(),
            };
            let _ = writeln!(text, "\n{title} ({count}):");
        }
        for (row, numbers) in self.rows {
            if batch {
                let _ = writeln!(text, "  {numbers:?} {row}");
            } else {
                let _ = writeln!(text, "  {row}");
            }
        }
    }
}

#[derive(Default)]
struct ImpactReport {
    pub(super) callers: [ImpactRows; 4],
    pub(super) possible: ImpactRows,
    pub(super) tests: ImpactRows,
    pub(super) outside: ImpactRows,
    pub(super) mentions: ImpactRows,
    pub(super) summary: ImpactRows,
}

/// How many tests are not listed, and the files that hold them and none of the listed ones, so
/// that nobody has to look for them. Files of one folder follow its name.
fn more_tests(named: &[User], rest: &[User]) -> String {
    let mut seen: HashSet<&str> = named.iter().map(|test| test.path.as_str()).collect();
    let mut folders: Vec<(&str, Vec<&str>)> = Vec::new();
    let (mut files, mut left_out) = (0, 0);
    for test in rest.iter().filter(|test| seen.insert(&test.path)) {
        if files == 40 {
            left_out += 1;
            continue;
        }
        files += 1;
        let at = test.path.rfind('/').map_or(0, |at| at + 1);
        let (folder, file) = test.path.split_at(at);
        match folders.iter_mut().find(|(name, _)| *name == folder) {
            Some((_, names)) => names.push(file),
            None => folders.push((folder, vec![file])),
        }
    }
    let mut text = format!("{} more tests", rest.len());
    if files == 0 {
        text.push_str(" in the same files");
        return text;
    }
    let folders: Vec<_> = folders
        .iter()
        .map(|(folder, names)| match names.as_slice() {
            [name] => format!("{folder}{name}"),
            names => format!("{folder} {}", names.join(", "))
                .trim_start()
                .to_owned(),
        })
        .collect();
    let _ = write!(text, ", also in {}", folders.join("; "));
    if left_out > 0 {
        let _ = write!(text, " and {}", more_files(left_out));
    }
    text
}

impl Map<'_> {
    /// Resolve all targets against a single synchronized map. Keep each
    /// traversal independent, including its visit budget and test reachability.
    pub(super) fn impact_targets(&self, project: &Path, target: &str) -> Result<String, String> {
        let targets = batch("impact", target)?;
        let batch = targets.len() > 1;
        let mut report = ImpactReport::default();
        let mut headings = String::new();
        let mut notes = Vec::new();
        let mut references = BTreeMap::<i64, Vec<usize>>::new();
        for (index, name) in targets.into_iter().enumerate() {
            let number = index + 1;
            for fact in self.learned(project, name)? {
                let ids = references.entry(fact.id).or_default();
                if ids.is_empty() {
                    notes.push(fact);
                }
                ids.push(number);
            }
            let result = self.about(name, |map, parts| {
                map.impact(parts, number, &mut report)?;
                Ok(heading(parts))
            })?;
            if batch {
                let _ = writeln!(headings, "[{number}] {name} — {}", result.trim_end());
            } else {
                headings = result;
            }
        }
        let mut text = knowledge::describe(&notes);
        if batch && !notes.is_empty() {
            for (note, ids) in references {
                let _ = writeln!(text, "  #{note} applies to {ids:?}");
            }
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&headings);
        for (i, rows) in report.callers.into_iter().enumerate() {
            let title = if i == 0 {
                "Directly affected".into()
            } else {
                format!("Through those, {} steps away", i + 1)
            };
            rows.write(&mut text, &title, batch);
        }
        report.possible.write(&mut text, "Possibly affected", batch);
        report.tests.write(&mut text, "Tests that reach it", batch);
        report.outside.write(&mut text, OUTSIDE, batch);
        report
            .mentions
            .write(&mut text, "Possible uses by name (verify manually)", batch);
        report.summary.write(&mut text, "Summary", batch);
        if batch && text.chars().nth(MAX_OUTPUT).is_some() {
            text.insert_str(
                0,
                "[Incomplete batch. Split the target list to see omitted evidence.]\n",
            );
        }
        Ok(text)
    }

    /// What a change could reach, nearest first.
    fn impact(
        &self,
        parts: &[Symbol],
        number: usize,
        report: &mut ImpactReport,
    ) -> Result<(), String> {
        let symbol = &parts[0];
        let mut frontier = parts.to_vec();
        if symbol.is_type() {
            frontier.extend(self.members(symbol)?);
        }
        let mut seen: HashSet<i64> = frontier.iter().map(|symbol| symbol.id).collect();
        let mut files = HashSet::new();
        // In the order they are reached, so the most direct ones are shown.
        let mut tests = Vec::new();
        let mut possible = Vec::new();
        let mut archived = 0;
        for depth in 1..=4 {
            let mut reached = Vec::new();
            let mut next = Vec::new();
            let mut helpers = Vec::new();
            for symbol in &frontier {
                for user in self.users(symbol)? {
                    let id = user
                        .symbol
                        .as_ref()
                        .map_or(-user.lines[0].cast_signed() as i64, |s| s.id);
                    if !seen.insert(id) {
                        continue;
                    }
                    if self.labels.archive(&user.path) {
                        archived += 1;
                        continue;
                    }
                    if self.is_test(&user) {
                        if !user.sure {
                            possible.push(user);
                            continue;
                        }
                        // A helper that other tests call leads on to those tests.
                        match &user.symbol {
                            Some(helper) if self.serves_tests(helper)? => {
                                next.push(helper.clone());
                                helpers.push(user);
                            }
                            _ => tests.push(user),
                        }
                        continue;
                    }
                    files.insert(user.path.clone());
                    if !user.sure {
                        // What is only possible is named, but not followed further.
                        possible.push(user);
                        continue;
                    }
                    next.extend(user.symbol.clone());
                    reached.push(user);
                }
            }
            let (limit, most) = if depth == 1 { (25, 15) } else { (8, 6) };
            report.callers[depth - 1].add_users(number, &reached, limit, most);
            if depth == 4 || seen.len() > MAX_VISITED {
                // The tests that call these helpers are not looked for any more.
                tests.append(&mut helpers);
                break;
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        if archived > 0 {
            let uses = if archived == 1 { "use" } else { "uses" };
            report.summary.add(
                number,
                format!("{archived} {uses} in folders labelled Archive left out"),
            );
        }
        for user in possible.iter().take(15) {
            report.possible.add(number, user.label());
        }
        if possible.len() > 15 {
            report.summary.add(
                number,
                format!("{} more possible callers", possible.len() - 15),
            );
        }
        if tests.is_empty() {
            report.summary.add(number,"No tests found through resolved references within four steps. Coverage is incomplete.".into());
        }
        let (named, rest) = tests.split_at(tests.len().min(20));
        for test in named {
            report.tests.add(number, test.label());
        }
        if !rest.is_empty() {
            report.summary.add(number, more_tests(named, rest));
        }
        let (outside, ambiguous) = self.outside_code(parts);
        let (shown, hidden) = outside_rows(&outside);
        for (_, row) in &shown {
            report.outside.add(number, (*row).clone());
        }
        if !hidden.is_empty() {
            report
                .summary
                .add(number, format!("{OUTSIDE}: {}", hidden_places(&hidden)));
        }
        if ambiguous {
            report.summary.add(number, shared_note(&symbol.name));
        }
        let listed: HashSet<&str> = shown.iter().map(|(place, _)| place.as_str()).collect();
        if symbol.path.ends_with(".cs") {
            // Reflection can reach private code without a static call. Keep
            // literal and nameof evidence out of the definite call graph.
            let literal = format!("\"{}\"", symbol.name);
            let query = format!("\"{}\"", symbol.name.replace('"', "\"\""));
            let hits = self.rows(
                "SELECT f.path, c.test, source_text.body FROM source_text
                 JOIN source_files f ON f.id = source_text.rowid
                 JOIN code_files c ON c.file = f.id
                 WHERE source_text MATCH ?1 AND f.path LIKE '%.cs'
                 AND (c.test OR instr(source_text.body, ?2) OR instr(source_text.body, 'nameof'))",
                params![query, literal],
                |row| {
                    let path: String = row.get(0)?;
                    let test: bool = row.get(1)?;
                    let body: String = row.get(2)?;
                    let line = body.lines().enumerate().find(|(_, s)| {
                        s.contains(&literal)
                            || ((test && tests.is_empty() || s.contains("nameof"))
                                && s.split(|c: char| !c.is_alphanumeric() && c != '_')
                                    .any(|w| w == symbol.name))
                    });
                    Ok(line.map(|(i, _)| (test, format!("{path}:{}", i + 1))))
                },
            )?;
            let mut mentions: Vec<_> = hits.into_iter().flatten().collect();
            mentions.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            if !mentions.is_empty() {
                let count = mentions.iter().filter(|(test, _)| *test).count();
                // Custom test runners can live anywhere. An unclassified file
                // is evidence to inspect even when no path looks like a test.
                let summary = if count > 0 {
                    format!("Possible uses by name in recognized test files: {count}")
                } else {
                    format!(
                        "Name matches in {} file(s). Verify whether these are tests.",
                        mentions.len()
                    )
                };
                report.summary.add(number, summary);
                // A place already shown with its line needs no second row.
                let unlisted: Vec<_> = mentions
                    .iter()
                    .filter(|(_, place)| !listed.contains(place.as_str()))
                    .collect();
                for (_, place) in unlisted.iter().take(10) {
                    report.mentions.add(number, place.clone());
                }
                if unlisted.len() > 10 {
                    report
                        .summary
                        .add(number, format!("{} more uses by name", unlisted.len() - 10));
                }
            }
        }
        report.summary.add(
            number,
            format!(
                "Potentially affected files outside tests found within four steps: {}.",
                files.len()
            ),
        );
        Ok(())
    }

    /// Whether other tests call a function of a test file. A project's own test program may call
    /// each of its tests from its main function or its top-level code, which makes none of them
    /// a helper.
    fn serves_tests(&self, helper: &Symbol) -> Result<bool, String> {
        Ok(self.users(helper)?.iter().any(|user| {
            let test = user.symbol.as_ref().filter(|symbol| {
                symbol.id != helper.id && !symbol.name.eq_ignore_ascii_case("main")
            });
            user.sure && test.is_some() && self.is_test(user)
        }))
    }
}
