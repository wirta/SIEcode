// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Code that a commit wrote and that now stands in several places. Two pieces of code that
//! happen to look alike are common. A piece counts only when it is a whole expression or whole
//! statements, and names something in quotes, such as a file, a key or a setting: that is what
//! one function should know.

use super::commit::Changes;
use crate::code_map::Symbol;
use crate::code_parser::{self, Groups, Kind, Token};
use crate::short_text;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

/// Tokens from which a piece counts when it stands in `MANY` places.
const SHORT: usize = 10;
const MANY: usize = 3;

/// Tokens that one function would save. Below that, a call reads no better than the code.
const SAVED: usize = 30;

/// Tokens from which a piece counts when it stands in two.
const LONG: usize = 50;

/// Tokens of the longest piece.
const LONGEST: usize = 400;

/// Characters of a quoted name with its quotes. Shorter ones are units, separators and formats.
const NAME: usize = 6;

/// Characters shown of a piece.
const EXCERPT: usize = 120;

/// A piece of code and where it stands, with the places that the commit wrote first.
pub(super) struct Repeat {
    pub(super) text: String,
    pub(super) places: Vec<(String, usize)>,
}

/// Lines of a file, from the first to the last.
type Span = (String, usize, usize);

/// A file whose code repeats something.
struct Source {
    path: String,
    text: String,
    tokens: Vec<Token>,
    groups: Groups,
    /// Where each line begins.
    lines: Vec<usize>,
}

/// A quoted name: the file and the token.
#[derive(Clone, Copy, PartialEq)]
struct Spot {
    file: usize,
    at: usize,
}

/// Where each quoted name stands.
type Places = BTreeMap<String, Vec<Spot>>;

/// The tokens around a spot that a piece has in common with others.
struct Piece {
    start: usize,
    end: usize,
    /// The same quoted name in every place, the piece's own spot first.
    spots: Vec<Spot>,
}

impl Piece {
    /// How much one function in its place would save.
    fn saves(&self) -> usize {
        (self.spots.len() - 1) * (self.end - self.start)
    }
}

impl Source {
    fn read(path: String, text: String) -> Option<Self> {
        let (tokens, groups) = code_parser::tokens(&path, &text)?;
        let ends = text.match_indices('\n').map(|(at, _)| at + 1);
        let lines = std::iter::once(0).chain(ends).collect();
        Some(Self {
            path,
            text,
            tokens,
            groups,
            lines,
        })
    }

    fn word(&self, at: usize) -> &str {
        &self.text[self.tokens[at].start..self.tokens[at].end]
    }

    fn line(&self, at: usize) -> usize {
        let start = self.tokens[at].start;
        self.lines.partition_point(|line| *line <= start)
    }

    /// The quoted names on lines that are asked for, by token.
    fn names(&self, wanted: impl Fn(usize) -> bool) -> impl Iterator<Item = (usize, &str)> {
        (0..self.tokens.len())
            .filter(|at| self.tokens[*at].kind == Kind::Text)
            .map(|at| (at, self.word(at)))
            .filter(|(_, name)| name.len() >= NAME && name.contains(char::is_alphabetic))
            .filter(move |(at, _)| wanted(self.line(*at)))
    }

    /// Whether an expression or a statement can begin here, and not the rest of one.
    fn begins(&self, at: usize) -> bool {
        matches!(self.tokens[at].kind, Kind::Word | Kind::Text | Kind::Number)
            && !at.checked_sub(1).is_some_and(|before| {
                matches!(
                    self.tokens[before].kind,
                    Kind::Mark(b'.') | Kind::Colons | Kind::Arrow
                )
            })
    }

    /// Where an expression or statements that begin at `start` can end: with every bracket
    /// closed, and before the next argument of a call.
    fn ends(&self, start: usize) -> Vec<usize> {
        let last = self.groups.close[start].min(start + LONGEST);
        let mut ends = Vec::new();
        let mut at = start;
        while at < last && self.tokens[at].kind != Kind::Mark(b',') {
            at = match self.tokens[at].kind {
                Kind::Mark(b'(' | b'[' | b'{') => self.groups.pair[at] + 1,
                _ => at + 1,
            };
            if at > last {
                break;
            }
            let whole = match self.tokens[at - 1].kind {
                // Not the name of a function without what it is given.
                Kind::Word => self.tokens.get(at).map(|next| next.kind) != Some(Kind::Mark(b'(')),
                Kind::Text | Kind::Number | Kind::Mark(b')' | b']' | b'}' | b';') => true,
                _ => false,
            };
            if whole {
                ends.push(at);
            }
        }
        ends
    }
}

/// How many tokens before and after two spots are the same.
fn alike(sources: &[Source], one: Spot, other: Spot) -> (usize, usize) {
    let (a, b) = (&sources[one.file], &sources[other.file]);
    let same = |(x, y): &(usize, usize)| a.word(*x) == b.word(*y);
    let before = (0..one.at).rev().zip((0..other.at).rev());
    let after = (one.at + 1..a.tokens.len()).zip(other.at + 1..b.tokens.len());
    (
        before.take(LONGEST).take_while(same).count(),
        after.take(LONGEST).take_while(same).count(),
    )
}

/// The piece around a quoted name that saves the most where it stands in several of `spots`.
fn piece(sources: &[Source], own: Spot, spots: &[Spot]) -> Option<Piece> {
    let source = &sources[own.file];
    let alike: Vec<(Spot, usize, usize)> = spots
        .iter()
        .filter(|spot| **spot != own)
        .map(|spot| {
            let (before, after) = alike(sources, own, *spot);
            (*spot, before, after)
        })
        .collect();
    let widest = alike.iter().map(|(_, before, _)| *before).max()?;
    let mut best: Option<Piece> = None;
    for start in (own.at - widest..=own.at).filter(|at| source.begins(*at)) {
        for end in source.ends(start).into_iter().filter(|end| *end > own.at) {
            let size = end - start;
            let others = alike.iter().filter(|(spot, before, after)| {
                own.at - start <= *before
                    && end - own.at <= after + 1
                    // A piece does not repeat itself.
                    && (spot.file != own.file || spot.at.abs_diff(own.at) >= size)
            });
            let spots: Vec<Spot> = std::iter::once(own)
                .chain(others.map(|(spot, ..)| *spot))
                .collect();
            let piece = Piece { start, end, spots };
            let counts = match piece.spots.len() {
                0 | 1 => false,
                2 => size >= LONG,
                _ => size >= SHORT && piece.saves() >= SAVED,
            };
            if counts
                && best
                    .as_ref()
                    .is_none_or(|best| piece.saves() > best.saves())
            {
                best = Some(piece);
            }
        }
    }
    best
}

/// Which lines count: those in the project's functions, and of them those that the commit wrote.
struct Written<'a> {
    functions: HashMap<&'a str, Vec<&'a Symbol>>,
    changes: &'a Changes,
}

impl Written<'_> {
    fn counts(&self, path: &str, line: usize) -> bool {
        let within = |f: &&Symbol| (f.line..=f.end_line).contains(&line);
        let functions = self.functions.get(path);
        functions.is_some_and(|all| all.iter().any(within))
    }

    fn is_new(&self, path: &str, line: usize) -> bool {
        let lines = self.changes.files.get(path);
        lines.is_some_and(|lines| lines.new.contains(&line))
    }

    /// The quoted names in the functions' lines that the commit wrote.
    fn new_names(&self, db: &Connection, late: &AtomicBool) -> Result<HashSet<String>, String> {
        let mut found = HashSet::new();
        let changed = |path: &str| self.changes.files.contains_key(path);
        each_source(db, changed, late, |source| {
            let path = &source.path;
            let names = source.names(|line| self.is_new(path, line) && self.counts(path, line));
            found.extend(names.map(|(_, name)| name.to_owned()));
        })?;
        Ok(found)
    }

    /// Every place of these names in the functions, with the files that have them.
    fn places(
        &self,
        db: &Connection,
        wanted: &HashSet<String>,
        late: &AtomicBool,
    ) -> Result<(Vec<Source>, Places), String> {
        let mut sources = Vec::new();
        let mut places = Places::new();
        let own = |path: &str| self.functions.contains_key(path);
        each_source(db, own, late, |source| {
            let file = sources.len();
            let names = source.names(|line| self.counts(&source.path, line));
            let names: Vec<_> = names.filter(|(_, name)| wanted.contains(*name)).collect();
            for (at, name) in &names {
                let spots = places.entry((*name).to_owned()).or_default();
                spots.push(Spot { file, at: *at });
            }
            if !names.is_empty() {
                sources.push(source);
            }
        })?;
        Ok((sources, places))
    }
}

/// Whether a commit made code stand in several places by adding `more` of its `places`. Where it
/// stood in many before, the commit only did as the project does.
fn spreads(places: usize, more: usize) -> bool {
    let before = places - more;
    more > 0 && (before < MANY || more >= before)
}

/// The code of `functions` that the commit wrote and that stands in several places, what saves
/// the most first. What stands in `copies`, functions that are equal as a whole, is left out.
pub(super) fn find(
    db: &Connection,
    functions: &[Symbol],
    copies: &[Vec<Symbol>],
    changes: &Changes,
    late: &AtomicBool,
) -> Result<Vec<Repeat>, String> {
    let mut written = Written {
        functions: HashMap::new(),
        changes,
    };
    for function in functions {
        let all = written.functions.entry(&function.path).or_default();
        all.push(function);
    }
    let wanted = written.new_names(db, late)?;
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let (sources, places) = written.places(db, &wanted, late)?;
    let is_new = |spot: &Spot| {
        let source = &sources[spot.file];
        written.is_new(&source.path, source.line(spot.at))
    };
    let mut pieces = Vec::new();
    for (name, spots) in places.iter().filter(|(_, spots)| spots.len() > 1) {
        let removed = changes.removed.iter().filter(|line| line.contains(name));
        let removed = removed.count();
        for own in spots.iter().filter(|spot| is_new(spot)) {
            if late.load(Ordering::Acquire) {
                return Err("The commit was too large to compare in time".into());
            }
            pieces.extend(piece(&sources, *own, spots).filter(|piece| {
                // Code that the commit only rewrote stood in as many places before.
                let new = piece.spots.iter().filter(|spot| is_new(spot)).count();
                spreads(piece.spots.len(), new.saturating_sub(removed))
            }));
        }
    }
    pieces.sort_by_key(|piece| std::cmp::Reverse(piece.saves()));
    let told = copies.iter().flatten();
    let told = told.map(|copy| (copy.path.clone(), copy.line, copy.end_line));
    Ok(distinct(&sources, pieces, told.collect(), is_new))
}

/// The pieces that do not mostly lie in places that `told` or an earlier piece covers.
fn distinct(
    sources: &[Source],
    pieces: Vec<Piece>,
    mut told: Vec<Span>,
    is_new: impl Fn(&Spot) -> bool,
) -> Vec<Repeat> {
    let mut repeats = Vec::new();
    for mut piece in pieces {
        let own = piece.spots[0];
        let (before, after) = (own.at - piece.start, piece.end - 1 - own.at);
        piece.spots.sort_by_key(|spot| !is_new(spot));
        let spans: Vec<Span> = piece
            .spots
            .iter()
            .map(|spot| {
                let source = &sources[spot.file];
                let (first, last) = (spot.at - before, spot.at + after);
                (source.path.clone(), source.line(first), source.line(last))
            })
            .collect();
        let covered = |(path, first, last): &&Span| {
            told.iter()
                .any(|(other, from, to)| other == path && from <= last && to >= first)
        };
        if spans.iter().filter(covered).count() * 2 > spans.len() {
            continue;
        }
        let source = &sources[own.file];
        let (from, to) = (&source.tokens[piece.start], &source.tokens[piece.end - 1]);
        repeats.push(Repeat {
            text: short_text(&source.text[from.start..to.end], EXCERPT),
            places: spans
                .iter()
                .map(|(path, line, _)| (path.clone(), *line))
                .collect(),
        });
        told.extend(spans);
    }
    repeats
}

/// Visit the project's own code files that are asked for, as the index has them.
fn each_source(
    db: &Connection,
    wanted: impl Fn(&str) -> bool,
    late: &AtomicBool,
    mut visit: impl FnMut(Source),
) -> Result<(), String> {
    let error = |error: rusqlite::Error| error.to_string();
    let mut statement = db
        .prepare(
            "SELECT f.path, t.body FROM source_files f JOIN source_text t ON t.rowid = f.id
             JOIN code_files c ON c.file = f.id WHERE f.held = 0 ORDER BY f.path",
        )
        .map_err(error)?;
    let mut rows = statement.query([]).map_err(error)?;
    while let Some(row) = rows.next().map_err(error)? {
        if late.load(Ordering::Acquire) {
            return Err("The project was too large to compare in time".into());
        }
        let path: String = row.get(0).map_err(error)?;
        if wanted(&path)
            && let Some(source) = Source::read(path, row.get(1).map_err(error)?)
        {
            visit(source);
        }
    }
    Ok(())
}
