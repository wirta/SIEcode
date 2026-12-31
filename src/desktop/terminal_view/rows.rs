// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Which rows of the view a terminal's lines take. The console is often wider than the panel. A
//! line that does not fit goes on in the next row, and a line that the console itself wrapped goes
//! on right where it was, so the text follows the panel's width without the program's help.
use crate::terminal::screen::Screen;
use std::ops::Range;

pub struct Rows {
    /// The first of the lines.
    first: usize,
    /// Where each line starts, in cells from the start of the first row, and where the last ends.
    starts: Vec<usize>,
    columns: usize,
    /// How many cells at the start of the first line are left out.
    skipped: usize,
}

impl Rows {
    /// The first `lines` of the screen, in rows of so many columns.
    pub fn new(screen: &Screen, lines: usize, columns: usize) -> Self {
        let cursor = screen.cursor();
        let mut starts = Vec::with_capacity(lines + 1);
        let mut at = 0_usize;
        for line in 0..lines {
            starts.push(at);
            let (length, goes_on) = screen.length(line);
            let cursor = cursor.map_or(0, |cursor| match cursor {
                (row, column) if row == line => column + 1,
                _ => 0,
            });
            at += length.max(cursor).max(1);
            if !goes_on {
                at = at.next_multiple_of(columns);
            }
        }
        starts.push(at.next_multiple_of(columns));
        Self {
            first: 0,
            starts,
            columns,
            skipped: 0,
        }
    }

    /// Lines of the screen one after another in a single row, without the first cells.
    pub fn in_one(screen: &Screen, lines: Range<usize>, skipped: usize) -> Self {
        let starts = (0..lines.len()).map(|line| line * screen.columns());
        Self {
            first: lines.start,
            starts: starts.chain([usize::MAX]).collect(),
            columns: usize::MAX,
            skipped,
        }
    }

    pub fn lines(&self) -> Range<usize> {
        self.first..self.first + self.starts.len() - 1
    }

    pub fn count(&self) -> usize {
        self.before(self.lines().end)
    }

    /// How many rows there are before a line.
    pub fn before(&self, line: usize) -> usize {
        self.starts[line - self.first] / self.columns
    }

    /// The row and the column of a place in a line.
    pub fn place(&self, line: usize, column: usize) -> (usize, usize) {
        let at = (self.starts[line - self.first] + column).saturating_sub(self.skipped);
        (at / self.columns, at % self.columns)
    }

    /// The line at a place in the rows, and the column in it as a fraction. A place beyond the
    /// rows is held to them.
    pub fn at(&self, row: usize, column: f32) -> (usize, f32) {
        let row = row.min(self.count().saturating_sub(1)) * self.columns + self.skipped;
        let line = self.line(row + (column as usize).min(self.columns - 1));
        let before = row as isize - self.starts[line] as isize;
        let column = before as f32 + column.min(self.columns as f32);
        (self.first + line, column)
    }

    /// The lines that have something in these rows.
    pub fn within(&self, rows: Range<usize>) -> Range<usize> {
        if self.lines().is_empty() || rows.is_empty() {
            return self.first..self.first;
        }
        let first = self.line(rows.start.saturating_mul(self.columns));
        let last = self.line(rows.end.saturating_mul(self.columns) - 1);
        self.first + first..self.first + last + 1
    }

    /// The parts of a line with so many cells: the row and column where each starts, and its cells.
    pub fn parts(
        &self,
        line: usize,
        cells: usize,
    ) -> impl Iterator<Item = (usize, usize, Range<usize>)> {
        let index = line - self.first;
        let cells = cells.min(self.starts[index + 1] - self.starts[index]);
        let start = if index == 0 { self.skipped } else { 0 };
        let mut from = start;
        std::iter::from_fn(move || {
            // An empty line has a part too, which can be selected.
            if from > start && from >= cells {
                return None;
            }
            let (row, column) = self.place(line, from);
            let end = from.saturating_add(self.columns - column);
            let part = from..end.min(cells).max(from);
            from = part.end.max(from + 1);
            Some((row, column, part))
        })
    }

    /// Which of the lines has a cell, counted from the first row's start.
    fn line(&self, cell: usize) -> usize {
        let starts = &self.starts[..self.starts.len() - 1];
        starts
            .partition_point(|start| *start <= cell)
            .saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::pty::Size;

    fn screen(text: &str) -> Screen {
        let mut screen = Screen::new(Size {
            columns: 10,
            rows: 6,
        });
        screen.read(text.as_bytes());
        screen
    }

    #[test]
    fn lines_follow_the_views_width_and_a_wrapped_one_goes_on_where_it_was() {
        // The first line takes two of the console's rows, and the third is empty.
        let screen = screen("abcdefghijklm\r\n\r\nxy");
        let rows = Rows::new(&screen, 4, 4);
        assert_eq!((rows.count(), rows.before(3)), (6, 5));
        let parts = |line| rows.parts(line, 10).collect::<Vec<_>>();
        assert_eq!(parts(0), [(0, 0, 0..4), (1, 0, 4..8), (2, 0, 8..10)]);
        assert_eq!(parts(1), [(2, 2, 0..2), (3, 0, 2..6)]);
        assert_eq!(rows.parts(2, 0).collect::<Vec<_>>(), [(4, 0, 0..0)]);
        assert_eq!(rows.within(2..3), 0..2);
        assert_eq!(rows.within(3..9), 1..4);
        // A place on the view and the cell there, both ways, and held to the rows.
        for (line, column) in [(0, 0), (0, 9), (1, 0), (1, 2), (3, 1)] {
            let (row, across) = rows.place(line, column);
            assert_eq!(
                rows.at(row, across as f32 + 0.5),
                (line, column as f32 + 0.5)
            );
        }
        assert_eq!(rows.at(1, 9.0), (0, 8.0));
        assert_eq!(rows.at(90, 0.0), (3, 0.0));
        // As wide as the console, each of its rows is one here.
        assert_eq!(Rows::new(&screen, 4, 10).count(), 4);
        assert_eq!(Rows::new(&screen, 0, 4).count(), 0);
        assert_eq!(Rows::new(&screen, 0, 4).at(3, 2.0), (0, 2.0));
        // The cursor after a full row has a row to stand on.
        assert_eq!(Rows::new(&super::tests::screen("abcd"), 1, 4).count(), 2);
    }

    #[test]
    fn a_typed_line_stands_in_one_row_without_its_prompt() {
        let screen = screen("x\r\nPS> abcdefghijk");
        let rows = Rows::in_one(&screen, 1..3, 4);
        assert_eq!(rows.count(), 1);
        assert_eq!(rows.place(1, 4), (0, 0));
        assert_eq!(rows.place(2, 5), (0, 11));
        assert_eq!(rows.at(0, 0.0), (1, 4.0));
        assert_eq!(rows.at(7, 8.25), (2, 2.25));
        assert_eq!(rows.within(0..1), 1..3);
        let parts = |line| rows.parts(line, 10).collect::<Vec<_>>();
        assert_eq!(parts(1), [(0, 0, 4..10)]);
        assert_eq!(parts(2), [(0, 6, 0..10)]);
    }
}
