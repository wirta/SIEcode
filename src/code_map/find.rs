// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Finding places by words: the answer of `find`, and names like one that is not there.
use super::*;

/// The words of a file's name, such as those of `SoftShadow.fx` or `bell-ring.ogg`, each with
/// what follows it, so that a search for `bell-ring` finds it too.
pub(super) fn name_words(name: &str) -> Vec<String> {
    let mut before = ' ';
    let mut starts = Vec::new();
    for (at, c) in name.char_indices() {
        if c.is_alphanumeric()
            && (!before.is_alphanumeric() || (c.is_uppercase() && before.is_lowercase()))
        {
            starts.push(at);
        }
        before = c;
    }
    starts
        .into_iter()
        .map(|at| name[at..].to_lowercase())
        .collect()
}

/// The words of a file's name or path that a query has too, by their place in the query. A
/// shorter word, such as "in", begins too many names.
fn named_with(name: &str, words: &[String]) -> impl Iterator<Item = usize> {
    let parts = name_words(name);
    let named = move |word: &String| parts.iter().any(|part| part.starts_with(word.as_str()));
    let words = words.iter().enumerate();
    words
        .filter(move |(_, word)| word.len() > 2 && named(word))
        .map(|(at, _)| at)
}

/// The words of a query, each once, and how much each says: a word that many definitions have
/// says little.
struct Query {
    asked: Vec<String>,
    /// The same words without their endings, as names and lines are searched for them.
    words: Vec<String>,
    weights: Vec<usize>,
}

/// What a file's rank adds to its places: this much for the first, and less for each after it.
const FIRST_FILE: usize = 20;

impl Query {
    /// What a file adds to the score of a place in it: how well its whole text matches, and which
    /// of the words its path names. `rank` counts from zero.
    fn file(&self, path: &str, rank: Option<usize>) -> usize {
        // One word finds what is called by it, wherever that is.
        if self.words.len() < 2 {
            return 0;
        }
        let named: usize = named_with(path, &self.words)
            .map(|at| self.weights[at])
            .sum();
        named * 3 / 2 + rank.map_or(0, |rank| FIRST_FILE * 4 / (4 + rank))
    }
}

/// A place that `find` may show.
struct Candidate {
    score: usize,
    /// Of its file among those whose text matches, from one. Zero for a definition that is found
    /// by its name or documentation.
    rank: usize,
    path: String,
    line: usize,
    row: String,
}

/// What a file's text has of a query.
struct Mentions<'a> {
    /// Lines with any of the words: the score, the number and the line.
    lines: Vec<(usize, usize, &'a str)>,
    /// Lines whose code has any of the words: the number, and a bit for each word.
    code: Vec<(usize, u16)>,
}

fn query_words(query: &str) -> Result<Vec<String>, String> {
    if query.len() > 256 {
        return Err("Use at most 256 bytes for a find query.".into());
    }
    let mut seen = HashSet::new();
    let mut words: Vec<_> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .filter(|s| seen.insert(s.clone()))
        .collect();
    // Names have the letters of "in" or "a" in them everywhere.
    if !words.iter().all(|word| project_search::common(word)) {
        words.retain(|word| !project_search::common(word));
    }
    words.truncate(12);
    if words.is_empty() || query == "--more" {
        return Err("find needs words to look for".into());
    }
    Ok(words)
}

/// A word without its ending, so that "restoring" finds `restore` too. Words are searched for as
/// parts of names and lines, so what is left only has to begin them.
fn stem(word: &str) -> &str {
    ["ing", "ied", "ies", "ed", "es", "s", "e"]
        .iter()
        .filter_map(|ending| word.strip_suffix(ending))
        // A "string" is not a `str`, and an "address" has no plural here.
        .find(|rest| rest.len() >= 4 && !rest.ends_with('s'))
        .unwrap_or(word)
}

/// The line of an outline with the most of these words, from just before the first of them.
fn outline_place(outline: &str, words: &[String]) -> Option<(usize, String)> {
    let mut best: Option<(usize, String)> = None;
    for line in outline.lines().skip(1) {
        let lower = line.to_lowercase();
        let found: Vec<usize> = words
            .iter()
            .filter_map(|word| lower.find(word.as_str()))
            .collect();
        let Some(&first) = found.iter().min() else {
            continue;
        };
        if best.as_ref().is_none_or(|(most, _)| found.len() > *most) {
            let skipped = lower[..first].chars().count().saturating_sub(40);
            let part: String = line.chars().skip(skipped).take(110).collect();
            best = Some((found.len(), part.trim().to_owned()));
        }
    }
    best
}

/// `with_code` asks for the lines of code too, for [`implementations`].
fn mentions<'a>(body: &'a str, query: &Query, with_code: bool) -> Mentions<'a> {
    let mut lines = Vec::new();
    let mut code = Vec::new();
    for (index, line) in body.lines().enumerate() {
        let lower = line.to_lowercase();
        let mut score = 0;
        let mut mask = 0u16;
        let mut last_match = 0;
        for (i, (word, weight)) in query.words.iter().zip(&query.weights).enumerate() {
            if let Some(position) = lower.find(word.as_str()) {
                score += weight * 2;
                mask |= 1 << i;
                last_match = last_match.max(position + word.len());
            }
        }
        // Terms scattered through long serialized records are weak evidence.
        score /= 1 + line.len() / 360;
        if score == 0 {
            continue;
        }
        lines.push((score, index + 1, line));
        if with_code {
            let mask = in_code(line, last_match, mask, &query.words);
            if mask != 0 {
                code.push((index + 1, mask));
            }
        }
    }
    Mentions { lines, code }
}

/// Which of the words in `mask` a line has before any quoted text or comment. This is a ranking
/// hint, not a parser: an example in quotes must not supply all the evidence for an
/// implementation. `last_match` is where the last of the words ends.
fn in_code(line: &str, last_match: usize, mut mask: u16, words: &[String]) -> u16 {
    let code = line.split(['"', '\'', '`', '#']).next().unwrap_or_default();
    let code = code.split("//").next().unwrap_or_default();
    if last_match > code.len() || !line.is_ascii() {
        let prefix = code.to_lowercase();
        for (i, word) in words.iter().enumerate() {
            if mask & (1 << i) != 0 && !prefix.contains(word.as_str()) {
                mask &= !(1 << i);
            }
        }
    }
    mask
}

/// Functions whose code has at least two of the words, though not on one line.
fn implementations<'a>(
    rank: usize,
    symbols: &'a [Symbol],
    code: &'a [(usize, u16)],
    query: &'a Query,
) -> impl Iterator<Item = Candidate> + 'a {
    let functions = symbols.iter().filter(|s| s.is_function() && !s.test);
    functions.filter_map(move |symbol| {
        let start = code.partition_point(|(line, _)| *line < symbol.line);
        let terms = code[start..]
            .iter()
            .take_while(|(line, _)| *line <= symbol.end_line)
            .fold(0u16, |terms, (_, mask)| terms | mask);
        if terms.count_ones() < 2 {
            return None;
        }
        let weights = query.weights.iter().enumerate();
        let score: usize = weights
            .filter(|(i, _)| terms & (1 << i) != 0)
            .map(|(_, weight)| weight * 3)
            .sum();
        Some(Candidate {
            score: score.min(160) * 100 / (100 + (symbol.end_line - symbol.line) / 2),
            rank,
            path: symbol.path.clone(),
            line: symbol.line,
            row: format!("{} {}  {}", symbol.kind, symbol.label(), symbol.place()),
        })
    })
}

/// The best lines of a file, each with the definition around it.
fn best_lines(
    rank: usize,
    path: &str,
    symbols: &[Symbol],
    mut lines: Vec<(usize, usize, &str)>,
    words: &[String],
) -> Vec<Candidate> {
    lines.sort_by_key(|line| std::cmp::Reverse(line.0));
    let mut found = Vec::new();
    // Resolve enclosing functions only for lines that could be displayed.
    for (score, number, line) in lines {
        let around = symbols
            .iter()
            .filter(|s| s.line <= number && number <= s.end_line)
            .min_by_key(|s| s.end_line - s.line);
        if around.is_some_and(|s| s.test) {
            continue;
        }
        let around = around.map_or_else(String::new, |s| format!("in {}: ", s.label()));
        let bonus = if found.is_empty() && words.len() > 1 && is_document(path) {
            let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
            let stem = name.split('.').next().unwrap_or_default();
            if words.iter().any(|word| word == stem) {
                40
            } else {
                10
            }
        } else {
            0
        };
        let line: String = line.trim().chars().take(110).collect();
        found.push(Candidate {
            score: score + bonus,
            rank,
            path: path.to_owned(),
            line: number,
            row: format!("{path}:{number}  {around}{line}"),
        });
        if found.len() == 6 {
            break;
        }
    }
    found
}

/// Whether a file is prose.
fn is_document(path: &str) -> bool {
    matches!(path.rsplit('.').next(), Some("md" | "rst" | "txt" | "adoc"))
}

/// Move the first candidate that fits up to a place, if it comes after it.
fn raise(candidates: &mut [Candidate], to: usize, fits: impl Fn(&Candidate) -> bool) {
    if let Some(at) = candidates.iter().position(fits)
        && at > to
    {
        candidates[to..=at].rotate_right(1);
    }
}

/// The candidates of a description, with two moved up that its words alone rank too low.
fn promoted(
    mut candidates: Vec<Candidate>,
    words: &[String],
    familiar: Option<&str>,
) -> Vec<Candidate> {
    if words.len() >= 3 {
        // History can promote a matching location, never create one.
        raise(&mut candidates, 1, |candidate| {
            candidate.score >= 30 && familiar == Some(candidate.path.as_str())
        });
        // A description can span several modules. Include a strong prose hit
        // alongside definitions even when none of the identifiers names the document.
        raise(&mut candidates, 2, |candidate| {
            candidate.score >= 50 && is_document(&candidate.path)
        });
    }
    candidates
}

/// The rows of the best candidates, not too many from one file.
fn best_matches(candidates: &[Candidate], expanded: bool) -> String {
    let mut text = String::new();
    let mut locations = HashSet::new();
    let mut per_file = HashMap::new();
    let limit = if expanded { 36 } else { 10 };
    for Candidate {
        path, line, row, ..
    } in candidates
    {
        if locations.len() >= limit {
            break;
        }
        let count = per_file.entry(path).or_insert(0);
        if (!expanded && *count >= 3) || !locations.insert((path, line)) {
            continue;
        }
        if text.is_empty() {
            text.push_str("Best matches:\n");
        }
        let _ = writeln!(text, "  {row}");
        *count += 1;
    }
    text
}

impl Map<'_> {
    /// From words to code: definitions named or documented with them, and the definitions
    /// whose source mentions them.
    pub(super) fn words(&self, project: &Path, target: &str) -> Result<String, String> {
        let expanded = target.starts_with("--more ");
        let words = query_words(target.strip_prefix("--more ").unwrap_or(target).trim())?;
        let (query, candidates) = self.defined_with(words)?;
        let candidates = self.with_text(&query, candidates, expanded)?;
        let words = &query.asked;
        let worked = agent_history::worked_in(project, &words.join(" ")).unwrap_or_default();
        let candidates = promoted(candidates, words, worked.familiar.as_deref());
        let mut text = best_matches(&candidates, expanded);
        text.push_str(&self.files_named(words, expanded)?);
        if text.is_empty() {
            let words = words.join(" or ");
            text = match self.skipped.len() {
                0 => format!("Nothing in the project mentions {words}.\n"),
                _ => format!(
                    "Nothing the map has read mentions {words}. Of large files it holds only the \
                     name or an outline, so search these as plain text: {}.\n",
                    named(self.skipped)
                ),
            };
        }
        if !expanded {
            text.push_str("For more results use find with target \"--more <your query>\".\n");
        }
        let learned = knowledge::for_search(self.db, project, words, expanded)?;
        if !learned.is_empty() {
            text.push('\n');
            text.push_str(&learned);
        }
        if !worked.summary.is_empty() {
            text.push('\n');
            for line in worked
                .summary
                .lines()
                .take(if expanded { usize::MAX } else { 4 })
            {
                let _ = writeln!(text, "{line}");
            }
        }
        Ok(text)
    }

    /// The definitions named or documented with the words, and what each word is worth.
    fn defined_with(&self, asked: Vec<String>) -> Result<(Query, Vec<Candidate>), String> {
        let words: Vec<String> = match asked.as_slice() {
            [_] => asked.clone(),
            asked => asked.iter().map(|word| stem(word).to_owned()).collect(),
        };
        let mut ranked: HashMap<i64, (usize, Symbol)> = HashMap::new();
        let mut weights = Vec::new();
        for (word, asked) in words.iter().zip(&asked) {
            let found = self.symbols(
                "NOT s.test AND s.kind NOT IN ('impl', 'field') AND
                 (instr(lower(s.name), ?1) > 0 OR instr(lower(s.doc), ?1) > 0)",
                [word],
            )?;
            // Discount frequent matches without maintaining a second vocabulary.
            let weight = 16 - found.len().max(1).ilog2().min(12) as usize;
            weights.push(weight);
            for symbol in found {
                let name = symbol.name.to_lowercase();
                let score = if name == *asked && words.len() == 1 {
                    10_000
                } else if name == *asked {
                    5 * weight
                } else if name.contains(word.as_str()) {
                    4 * weight
                } else {
                    weight
                };
                ranked.entry(symbol.id).or_insert((0, symbol)).0 += score;
            }
        }
        let pairs = asked.iter().zip(&words[1..]);
        let pairs: Vec<_> = pairs.map(|(one, next)| format!("{one}{next}")).collect();
        let candidates = ranked.into_values().map(|(mut score, symbol)| {
            let name = symbol.name.to_lowercase().replace('_', "");
            if let Some(position) = pairs.iter().position(|pair| name.contains(pair)) {
                // In a description, a compound identifier often names the feature.
                score += if position == 0 { 60 } else { 30 };
            }
            let doc: String = symbol.doc.chars().take(80).collect();
            let mut row = format!("{} {}  {}", symbol.kind, symbol.label(), symbol.place());
            if !doc.is_empty() {
                let _ = write!(row, "  // {doc}");
            }
            Candidate {
                score,
                rank: 0,
                path: symbol.path,
                line: symbol.line,
                row,
            }
        });
        let candidates = candidates.collect();
        let query = Query {
            asked,
            words,
            weights,
        };
        Ok((query, candidates))
    }

    /// The candidates with those from the files whose text has the words, the best first.
    fn with_text(
        &self,
        query: &Query,
        mut candidates: Vec<Candidate>,
        expanded: bool,
    ) -> Result<Vec<Candidate>, String> {
        let words = &query.words;
        let files = project_search::best_files(self.db, &query.asked.join(" "), 40)?;
        let mut bodies = Vec::new();
        for (rank, file) in (1..).zip(&files) {
            let path = &file.path;
            if self.test_files.contains(&file.id) {
                continue;
            }
            if file.outline {
                let place = outline_place(&file.body, words);
                candidates.extend(place.map(|(score, line)| Candidate {
                    score,
                    rank,
                    path: path.clone(),
                    line: 0,
                    row: format!("{path} (outline)  {line}"),
                }));
                continue;
            }
            let symbols = self.symbols(
                "s.file = ?1 AND s.kind NOT IN ('impl', 'field', 'variant', 'const')",
                [file.id],
            )?;
            let with_code = words.len() >= 2 && symbols.iter().any(Symbol::is_function);
            let Mentions { lines, code } = mentions(&file.body, query, with_code);
            bodies.extend(implementations(rank, &symbols, &code, query));
            candidates.extend(best_lines(rank, path, &symbols, lines, &query.asked));
        }
        let scratch = files.iter().filter(|file| file.scratch);
        let scratch: HashSet<&str> = scratch.map(|file| file.path.as_str()).collect();
        let ranks: HashMap<&str, usize> = files.iter().map(|f| f.path.as_str()).zip(0..).collect();
        let mut worth: HashMap<String, usize> = HashMap::new();
        for candidate in candidates.iter_mut().chain(&mut bodies) {
            let path = &candidate.path;
            candidate.score += *worth
                .entry(path.clone())
                .or_insert_with(|| query.file(path, ranks.get(path.as_str()).copied()));
            if scratch.contains(candidate.path.as_str()) {
                candidate.score /= 4;
            } else if self.labels.history(&candidate.path) {
                candidate.score /= 2;
            }
        }
        // A broad description can match the bodies of many callers. Reserve
        // at most one new spot among name, line and documentation hits.
        bodies.sort_by_key(|body| (std::cmp::Reverse(body.score), body.rank, body.line));
        candidates.extend(bodies.into_iter().take(if expanded { 12 } else { 1 }));
        candidates.sort_by(|a, b| {
            let score = b.score.cmp(&a.score).then(a.rank.cmp(&b.rank));
            score.then_with(|| (&a.path, a.line, &a.row).cmp(&(&b.path, b.line, &b.row)))
        });
        Ok(candidates)
    }

    /// Files outside the map named with these words: images, sounds, data and documents.
    fn files_named(&self, words: &[String], expanded: bool) -> Result<String, String> {
        let files = self.rows(
            "SELECT f.path, f.held FROM source_files f
             LEFT JOIN code_files c ON c.file = f.id WHERE c.file IS NULL",
            [],
            |row| Ok((row.get::<_, String>(0)?, Held::from(row.get::<_, i64>(1)?))),
        )?;
        let mut named: Vec<(usize, String)> = files
            .into_iter()
            .filter_map(|(path, held)| {
                let name = path.rsplit('/').next().unwrap_or(&path);
                let matched = named_with(name, words).count();
                (matched > 0
                    && (expanded || words.len() < 3 || matched >= 2 || held == Held::Whole))
                    .then(|| (matched, path + held_as(held)))
            })
            .collect();
        named.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut text = String::new();
        if !named.is_empty() {
            let _ = writeln!(text, "\nFiles so named ({}):", named.len());
            let limit = if expanded { 10 } else { 3 };
            for (_, file) in named.iter().take(limit) {
                let _ = writeln!(text, "  {file}");
            }
            more(&mut text, named.len(), limit);
        }
        Ok(text)
    }

    pub(super) fn suggest(&self, target: &str) -> Result<String, String> {
        let name = target.rsplit(['.', ':']).next().unwrap_or(target);
        let mut similar = self.symbols(
            "instr(lower(s.name), lower(?1)) > 0 AND s.kind <> 'impl' AND NOT s.test",
            [name],
        )?;
        // The closest names add the least to what was asked.
        similar.sort_by_key(|symbol| symbol.name.len());
        if similar.is_empty()
            && !name.is_empty()
            && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            && name.len() <= 256
        {
            let mut matches = Vec::new();
            for found in project_search::best_files(self.db, name, 12)? {
                let (path, body) = (found.path, found.body);
                if let Some((line, text)) = body.lines().enumerate().find(|(_, s)| s.contains(name))
                {
                    matches.push(format!(
                        "  {path}:{}  {}",
                        line + 1,
                        text.trim().chars().take(120).collect::<String>()
                    ));
                }
            }
            if !matches.is_empty() {
                matches.truncate(5);
                return Ok(format!(
                    "Could not resolve {target}. Indexed text matches only; dependencies and tests are unknown.\n{}",
                    matches.join("\n")
                ));
            }
        }
        if similar.is_empty() || name.is_empty() {
            return Ok(format!(
                "Nothing in the map is called {target}. The map covers Rust, C#, JavaScript, \
                 TypeScript, Python and PHP; use search for other files."
            ));
        }
        let mut text = format!("Nothing is called {target}. Similar names:\n");
        for symbol in similar.iter().take(10) {
            let _ = writeln!(
                text,
                "  {} {}  {}",
                symbol.kind,
                symbol.label(),
                symbol.place()
            );
        }
        more(&mut text, similar.len(), 10);
        Ok(text)
    }
}
