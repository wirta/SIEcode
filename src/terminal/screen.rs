// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a terminal shows: a grid of characters that the program's output changes, and the lines
//! that have scrolled off it. It behaves as xterm does, as far as the programs people run need.
//! Sequences it does not know are left out, never shown.
use super::line::{Cell, Color, Line, Marks, Style, rewrap, width};
use super::parser::{Number, Parser, Piece, Sequence};
use crate::platform::pty::Size;
use base64::Engine as _;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;
use std::time::Instant;

/// How many lines that left the screen are kept for scrolling back.
const HISTORY: usize = 5_000;
/// How much text for the log may wait to be saved. A program that writes faster loses the
/// oldest of it there.
const UNSAVED: usize = 256 * 1024;
const TAB: usize = 8;

/// What the program has asked of its terminal's input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modes {
    /// The arrow keys send the sequences of an application.
    pub application_keys: bool,
    /// Pasted text is marked as pasted.
    pub marked_paste: bool,
    /// The program wants to know when the terminal has the keyboard.
    pub focus: bool,
    pub mouse: Mouse,
    /// Mouse places are sent as text, which has no limit to its numbers.
    pub mouse_text: bool,
    /// Windows' console takes key presses whole, also those no terminal has a sequence for.
    pub windows_keys: bool,
}

/// Which movements of the mouse the program wants.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub enum Mouse {
    #[default]
    None,
    Buttons,
    Drags,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Shape {
    #[default]
    Block,
    Line,
    Bar,
}

#[derive(Clone)]
struct Row {
    cells: Vec<Cell>,
    /// The text goes on in the next row.
    wrapped: bool,
    marks: Marks,
}

impl Row {
    fn new(columns: usize, blank: Cell) -> Self {
        Self {
            cells: vec![blank; columns],
            wrapped: false,
            marks: Marks::default(),
        }
    }

    fn from_line(line: &Line, columns: usize) -> Self {
        let mut cells = line.cells();
        cells.resize(columns, Cell::BLANK);
        Self {
            cells,
            wrapped: line.wrapped,
            marks: line.marks,
        }
    }

    fn line(&self) -> Line {
        Line::new(self.cells.iter().copied(), self.wrapped, self.marks)
    }

    fn is_blank(&self) -> bool {
        self.cells.iter().all(Cell::is_empty)
    }

    /// Fill places with one cell. A wide character that loses a half goes whole.
    fn fill(&mut self, from: usize, to: usize, with: Cell) {
        for (half, other) in [(from, from.wrapping_sub(1)), (to, to)] {
            if half > 0
                && self
                    .cells
                    .get(half)
                    .is_some_and(|cell| cell.character == Cell::NONE)
            {
                self.cells[other].character = ' ';
            }
        }
        self.cells[from..to].fill(with);
        if to == self.cells.len() {
            self.wrapped = false;
        }
    }
}

/// Where the shell waits for a command. The lines are counted from the first there ever was.
#[derive(Clone, Copy)]
struct Prompt {
    /// The line where the prompt starts, once it is written. Windows' console tells that a
    /// prompt comes before it has moved the cursor there, so only its first character tells.
    line: Option<usize>,
    /// The line and column where the text typed after the prompt starts, once it is written.
    typed: Option<(usize, usize)>,
}

/// The line that is being typed at the shell's prompt.
pub struct Typed {
    /// The line where the prompt starts. Nothing but the prompt and the typed text follows.
    pub prompt: usize,
    /// The rows the typed line takes, and the column where it starts in the first of them.
    pub rows: Range<usize>,
    pub start: usize,
}

#[derive(Clone, Copy, Default)]
struct Cursor {
    row: usize,
    column: usize,
    style: Style,
    /// The last column is written: the next character goes to the next row.
    full: bool,
}

impl Cursor {
    /// The row, and the column where the next character goes: after the last in a full row.
    fn place(&self) -> (usize, usize) {
        (self.row, self.column + usize::from(self.full))
    }
}

struct Grid {
    rows: VecDeque<Row>,
    cursor: Cursor,
    saved: Cursor,
    /// The rows that scroll.
    top: usize,
    bottom: usize,
}

impl Grid {
    fn new(size: Size) -> Self {
        Self {
            rows: vec![Row::new(size.columns.into(), Cell::BLANK); size.rows.into()].into(),
            cursor: Cursor::default(),
            saved: Cursor::default(),
            top: 0,
            bottom: usize::from(size.rows) - 1,
        }
    }

    /// How many rows there are down to the last with something in it.
    fn written(&self) -> usize {
        self.rows
            .iter()
            .rposition(|row| !row.is_blank())
            .map_or(0, |last| last + 1)
    }

    /// As `written`, down to the cursor's row at least.
    fn used(&self) -> usize {
        self.written().max(self.cursor.row + 1)
    }

    /// Give the grid its new size after its rows were laid out for it.
    fn fit(&mut self, size: Size) {
        let (columns, rows) = (usize::from(size.columns), usize::from(size.rows));
        self.rows.resize(rows, Row::new(columns, Cell::BLANK));
        (self.top, self.bottom) = (0, rows - 1);
        for cursor in [&mut self.cursor, &mut self.saved] {
            cursor.row = cursor.row.min(rows - 1);
            cursor.full &= cursor.column >= columns - 1;
            cursor.column = cursor.column.min(columns - 1);
        }
    }
}

pub struct Screen {
    size: Size,
    parser: Parser,
    grid: Grid,
    /// The ordinary screen, while a program shows the other one, which has no history.
    behind: Option<Grid>,
    history: VecDeque<Line>,
    /// How many lines have gone from the start of the history.
    gone: usize,
    /// Empty rows that a taller size added below the text. Older lines are shown in their
    /// place, so the text stays at the bottom.
    spare: usize,
    /// Text for the log that has left the screen since it was last taken.
    left: String,
    /// What the program is to be answered.
    answer: Vec<u8>,
    pub modes: Modes,
    pub shape: Shape,
    cursor_hidden: bool,
    /// Characters go to the next row at the end of one.
    wraps: bool,
    /// New characters push the others on.
    inserts: bool,
    /// Rows are counted from the top of those that scroll.
    from_top: bool,
    last: char,
    /// The shell waits for a command here, as it told.
    prompt: Option<Prompt>,
    /// The command the shell runs now, as it told.
    pub command: Option<String>,
    /// When the last command started.
    pub began: Instant,
    /// How many commands the shell has started.
    pub commands: usize,
    /// The last command has written something. The line where that starts is marked.
    answered: bool,
    /// The exit code of the last command that ended.
    pub code: Option<i32>,
    /// The folder the shell is in, as it told.
    pub folder: Option<String>,
}

impl Screen {
    pub fn new(size: Size) -> Self {
        Self {
            size,
            parser: Parser::default(),
            grid: Grid::new(size),
            behind: None,
            history: VecDeque::new(),
            gone: 0,
            spare: 0,
            left: String::new(),
            answer: Vec::new(),
            modes: Modes::default(),
            shape: Shape::default(),
            cursor_hidden: false,
            wraps: true,
            inserts: false,
            from_top: false,
            last: ' ',
            prompt: None,
            command: None,
            began: Instant::now(),
            commands: 0,
            answered: false,
            code: None,
            folder: None,
        }
    }

    /// Make ready for a new program. What the last one showed is scrolled off.
    pub fn restart(&mut self) {
        if let Some(main) = self.behind.take() {
            self.grid = main;
        }
        self.scroll_off();
        let (history, left) = (
            std::mem::take(&mut self.history),
            std::mem::take(&mut self.left),
        );
        *self = Self {
            spare: if history.is_empty() {
                0
            } else {
                usize::from(self.size.rows) - 1
            },
            history,
            left,
            gone: self.gone,
            commands: self.commands,
            folder: self.folder.take(),
            ..Self::new(self.size)
        };
    }

    /// Tell that the program ended and why, on a line of its own.
    pub fn note(&mut self, text: &str) {
        (self.prompt, self.command) = (None, None);
        let start = if self.grid.cursor.column > 0 {
            "\r\n"
        } else {
            ""
        };
        self.read(format!("\x1b[m{start}{text}\r\n").as_bytes());
    }

    /// Take in what the program wrote.
    pub fn read(&mut self, output: &[u8]) {
        let mut parser = std::mem::take(&mut self.parser);
        parser.read(output, &mut |piece| match piece {
            Piece::Character(character) => self.write(character),
            Piece::Control(byte) => self.control(byte),
            Piece::Escape(None, letter) => self.escape(letter),
            Piece::Escape(..) => {}
            Piece::Sequence(sequence) => self.sequence(&sequence),
            Piece::Text(text) => self.told(text),
        });
        self.parser = parser;
        if self.spare > 0 {
            self.spare = self.spare.min(self.unused());
        }
    }

    /// What the program asked and is to be sent.
    pub fn take_answer(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.answer)
    }

    /// The text that has left the screen since the last call.
    pub fn take_left(&mut self) -> String {
        std::mem::take(&mut self.left)
    }

    /// The text on the screen: the ordinary one's, then that of a program over it.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for grid in self.behind.iter().chain([&self.grid]) {
            for row in grid.rows.iter().take(grid.used()) {
                row.line().write(&mut text);
            }
        }
        text
    }

    /// How many lines there are to look at, with those that can be scrolled back to.
    pub fn lines(&self) -> usize {
        let hidden = if self.behind.is_some() { 0 } else { self.spare };
        self.top() + self.grid.rows.len() - hidden
    }

    /// The first line of the screen itself. The history's lines come before it, unless a program
    /// shows the other screen.
    pub fn top(&self) -> usize {
        if self.behind.is_some() {
            0
        } else {
            self.history.len()
        }
    }

    /// How many lines have gone from the start. Added to a line's place, it tells the line
    /// apart also after others have gone.
    pub fn gone(&self) -> usize {
        self.gone
    }

    /// Whether a program fills the screen, so there is nothing to scroll back to.
    pub fn full_screen(&self) -> bool {
        self.behind.is_some()
    }

    /// The line's cells, up to its last character or beyond, and whether it goes on.
    pub fn line(&self, index: usize) -> (Cow<'_, [Cell]>, bool) {
        let top = self.top();
        if index < top {
            let line = &self.history[index];
            return (Cow::Owned(line.cells()), line.wrapped);
        }
        let row = &self.grid.rows[index - top];
        (Cow::Borrowed(&row.cells), row.wrapped)
    }

    /// How many cells of a line there are to see, and whether it goes on.
    pub fn length(&self, index: usize) -> (usize, bool) {
        let top = self.top();
        if index < top {
            let line = &self.history[index];
            return (line.length(), line.wrapped);
        }
        let row = &self.grid.rows[index - top];
        let last = if row.wrapped {
            Some(row.cells.len() - 1)
        } else {
            row.cells.iter().rposition(|cell| !cell.is_empty())
        };
        (last.map_or(0, |last| last + 1), row.wrapped)
    }

    /// Where the cursor is, as a line and a column, unless the program hides it.
    pub fn cursor(&self) -> Option<(usize, usize)> {
        let cursor = self.grid.cursor;
        (!self.cursor_hidden).then_some((self.top() + cursor.row, cursor.column))
    }

    /// The line being typed at the shell's prompt: the one with the cursor, if there are more.
    /// None while a command runs, and when the shell does not tell where its prompt ends.
    pub fn typed(&self) -> Option<Typed> {
        let prompt = self.prompt.filter(|_| !self.full_screen())?;
        let ((line, column), shown) = (prompt.typed?, prompt.line?);
        let first = line.checked_sub(self.gone)?;
        let cursor = self.top() + self.grid.cursor.row;
        let goes_on = |line: usize| self.line(line).1;
        // After a full row the cursor waits at the start of the next, which nothing ties to it.
        let waits = cursor > first && self.grid.cursor.column == 0;
        let mut start = cursor.checked_sub(usize::from(waits))?;
        while start > first && goes_on(start - 1) {
            start -= 1;
        }
        let mut end = cursor + 1;
        while end < self.lines() && goes_on(end - 1) {
            end += 1;
        }
        (start >= first).then(|| Typed {
            prompt: shown.saturating_sub(self.gone).min(first),
            rows: start..end,
            start: if start == first { column } else { 0 },
        })
    }

    /// The text of the line being typed.
    pub fn typed_text(&self, typed: &Typed) -> String {
        let cells = typed
            .rows
            .clone()
            .flat_map(|row| self.line(row).0.into_owned());
        let characters = cells.skip(typed.start).map(|cell| cell.character);
        let text: String = characters.filter(|it| *it != Cell::NONE).collect();
        text.trim_end().to_owned()
    }

    /// What the last command has written, or what it shows when it fills the screen.
    pub fn output(&self) -> String {
        let written = self.top() + self.grid.written();
        let end = self.prompt.and_then(|prompt| prompt.line);
        let end = end.map_or(written, |line| line.saturating_sub(self.gone).min(written));
        let line = |index: usize| {
            let row = |row: usize| self.grid.rows[row].line();
            index
                .checked_sub(self.top())
                .map_or_else(|| self.history[index].clone(), row)
        };
        let start = if self.full_screen() {
            0
        } else if self.answered {
            // The start of long output may have gone from the history.
            let marked = |index: &usize| line(*index).marks.output;
            (0..end).rev().find(marked).unwrap_or(0)
        } else {
            end
        };
        let mut text = String::new();
        (start..end).for_each(|index| line(index).write(&mut text));
        text
    }

    /// How many lines there are to look at, down to the last with something in it, and how many
    /// rows are filled at least from the top of the screen itself. What is typed can be left
    /// out when it is shown elsewhere. The empty lines before the prompt go then too, unless
    /// the screen was cleared and has to look so.
    pub fn shown(&self, without: Option<&Typed>) -> (usize, usize) {
        let rows = self.lines() - self.top();
        match without {
            None => (self.top() + self.grid.used().min(rows), rows),
            Some(typed) if self.unused() > self.spare => (typed.prompt, rows),
            Some(typed) => {
                let last = (0..typed.prompt)
                    .rev()
                    .find(|line| self.length(*line).0 > 0);
                (last.map_or(0, |last| last + 1), 0)
            }
        }
    }

    /// Whether the program that runs draws the screen itself, by the keys and the screen it asked
    /// for. Only such a program needs to know the size at which it is looked at.
    pub fn is_drawn(&self) -> bool {
        let modes = self.modes;
        let asked = modes.application_keys || modes.marked_paste || modes.mouse != Mouse::None;
        self.full_screen() || self.command.is_some() && asked
    }

    /// Change the size. The lines are wrapped again as Windows' console does, since it goes on
    /// from there: the first row stays the first, and rows that no longer fit leave the top.
    pub fn resize(&mut self, size: Size) {
        if size == self.size {
            return;
        }
        let columns = usize::from(size.columns);
        // The prompt's places among the screen's rows, unless it has left them.
        let first = self.gone + self.history.len();
        let row = |line: usize| line.checked_sub(first);
        let prompt = self.prompt.take().and_then(|prompt| {
            let typed = prompt.typed?;
            Some([(row(prompt.line?)?, 0), (row(typed.0)?, typed.1)])
        });
        if size.columns != self.size.columns {
            let history = std::mem::take(&mut self.history);
            self.history = rewrap(history, columns, &mut []).into();
            self.forget();
        }
        self.size = size;
        let main = self.behind.as_mut().unwrap_or(&mut self.grid);
        // Text that reached the bottom stays there.
        let at_bottom = main.rows.len() - main.used() == self.spare;
        let mut places = vec![main.cursor.place()];
        places.extend(prompt.into_iter().flatten());
        for (row, column) in &mut places {
            let before = main.rows[*row].cells[..*column].iter();
            *column = before.filter(|cell| cell.character != Cell::NONE).count();
        }
        let used = main.used();
        let lines = main.rows.drain(..).take(used).map(|row| row.line());
        let mut lines = rewrap(lines, columns, &mut places);
        let (row, column) = places[0];
        let first = self.gone + self.history.len();
        if let [_, prompt, typed] = places[..] {
            self.prompt = Some(Prompt {
                line: Some(first + prompt.0),
                typed: Some((first + typed.0, typed.1.min(columns))),
            });
        }
        let over = lines.len().saturating_sub(size.rows.into()).min(row);
        let kept = lines.split_off(over);
        main.rows = kept
            .iter()
            .map(|line| Row::from_line(line, columns))
            .collect();
        main.cursor.row = row - over;
        main.cursor.column = column;
        main.cursor.full = column >= columns;
        main.fit(size);
        if self.behind.is_some() {
            // The program over it draws its screen again itself.
            for row in &mut self.grid.rows {
                row.cells.resize(columns, Cell::BLANK);
            }
            self.grid.fit(size);
        }
        lines.into_iter().for_each(|line| self.leave(line));
        self.spare = if at_bottom && !self.history.is_empty() {
            self.unused()
        } else {
            0
        };
    }

    /// The empty rows below the ordinary screen's text.
    fn unused(&self) -> usize {
        let main = self.behind.as_ref().unwrap_or(&self.grid);
        main.rows.len() - main.used()
    }

    /// A line leaves the ordinary screen for the history and the log.
    fn leave(&mut self, line: Line) {
        line.write(&mut self.left);
        if self.left.len() > 2 * UNSAVED {
            let from = self.left.ceil_char_boundary(self.left.len() - UNSAVED);
            let line = self.left[from..]
                .find('\n')
                .map_or(from, |at| from + at + 1);
            self.left.drain(..line);
        }
        self.history.push_back(line);
        self.forget();
    }

    fn forget(&mut self) {
        let over = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..over);
        self.gone += over;
    }

    /// Every written row of the ordinary screen leaves it.
    fn scroll_off(&mut self) {
        let written = self.grid.written();
        if written > 0 {
            self.spare = 0;
        }
        for row in 0..written {
            let line = self.grid.rows[row].line();
            self.leave(line);
        }
        self.grid.rows.iter_mut().for_each(|row| {
            row.marks = Marks::default();
            row.wrapped = false;
            row.cells.fill(Cell::BLANK);
        });
    }

    /// An empty place, with the background the program has chosen.
    fn blank(&self) -> Cell {
        Cell {
            style: Style {
                ground: self.grid.cursor.style.ground,
                ..Style::default()
            },
            ..Cell::BLANK
        }
    }

    pub fn columns(&self) -> usize {
        self.size.columns.into()
    }

    fn row(&mut self) -> &mut Row {
        let row = self.grid.cursor.row;
        &mut self.grid.rows[row]
    }

    fn write(&mut self, character: char) {
        let width = width(character);
        if width == 0 {
            // Accents that stand apart from their letter are left out.
            return;
        }
        let columns = self.columns();
        if self.grid.cursor.full && self.wraps {
            self.next_row();
        }
        if self.grid.cursor.column + width > columns {
            if self.wraps {
                let column = self.grid.cursor.column;
                let none = Cell {
                    character: Cell::NONE,
                    ..Cell::BLANK
                };
                self.row().fill(column, columns, none);
                self.next_row();
            } else {
                self.grid.cursor.column = columns - width;
            }
        }
        let line = self.gone + self.history.len() + self.grid.cursor.row;
        if let Some(prompt) = &mut self.prompt {
            prompt.line.get_or_insert(line);
        } else if !self.answered && self.command.is_some() {
            self.answered = true;
            self.row().marks.output = true;
        }
        if self.inserts {
            self.insert(width);
        }
        let Cursor { column, style, .. } = self.grid.cursor;
        let wrapped = self.row().wrapped;
        let row = self.row();
        row.fill(column, column + width, Cell { character, style });
        row.wrapped = wrapped;
        if width == 2 {
            row.cells[column + 1].character = Cell::NONE;
        }
        let cursor = &mut self.grid.cursor;
        cursor.full = column + width >= columns;
        cursor.column = (column + width).min(columns - 1);
        self.last = character;
    }

    /// Go on in the next row, as the same line.
    fn next_row(&mut self) {
        self.row().wrapped = true;
        self.go(self.grid.cursor.row, 0);
        self.line_feed();
    }

    fn go(&mut self, row: usize, column: usize) {
        let cursor = &mut self.grid.cursor;
        cursor.row = row.min(self.grid.rows.len() - 1);
        cursor.column = column.min(self.size.columns as usize - 1);
        cursor.full = false;
    }

    fn line_feed(&mut self) {
        let row = self.grid.cursor.row;
        if row == self.grid.bottom {
            self.scroll_up(self.grid.top, 1);
        } else if row + 1 < self.grid.rows.len() {
            self.grid.cursor.row += 1;
        }
    }

    /// The rows from `top` to the end of the part that scrolls go up, and empty ones follow.
    fn scroll_up(&mut self, top: usize, count: usize) {
        let bottom = self.grid.bottom;
        let blank = Row::new(self.columns(), self.blank());
        for _ in 0..count.min(bottom + 1 - top) {
            if let Some(row) = self.grid.rows.remove(top)
                && top == 0
                && self.behind.is_none()
            {
                self.leave(row.line());
            }
            self.grid.rows.insert(bottom, blank.clone());
        }
    }

    /// The other way: empty rows come in at `top`.
    fn scroll_down(&mut self, top: usize, count: usize) {
        let bottom = self.grid.bottom;
        let blank = Row::new(self.columns(), self.blank());
        for _ in 0..count.min(bottom + 1 - top) {
            self.grid.rows.remove(bottom);
            self.grid.rows.insert(top, blank.clone());
        }
    }

    fn insert(&mut self, count: usize) {
        let blank = self.blank();
        let columns = self.columns();
        let column = self.grid.cursor.column;
        let row = self.row();
        let count = count.min(columns - column);
        // A wide character at the cut, or pushed half over the end, goes whole.
        if row.cells[column].character == Cell::NONE {
            row.fill(column, column + 1, blank);
        }
        row.fill(columns - count, columns, blank);
        row.cells[column..].rotate_right(count);
    }

    fn delete(&mut self, count: usize) {
        let blank = self.blank();
        let columns = self.columns();
        let column = self.grid.cursor.column;
        let row = self.row();
        let count = count.min(columns - column);
        row.fill(column, column + count, blank);
        row.cells[column..].rotate_left(count);
        row.wrapped = false;
    }

    fn control(&mut self, byte: u8) {
        let Cursor { row, column, .. } = self.grid.cursor;
        match byte {
            0x08 => self.go(row, column.saturating_sub(1)),
            b'\t' => self.go(row, (column / TAB + 1) * TAB),
            b'\n' | 0x0b | 0x0c => {
                self.grid.cursor.full = false;
                self.line_feed();
            }
            b'\r' => self.go(row, 0),
            _ => {}
        }
    }

    fn escape(&mut self, letter: u8) {
        match letter {
            b'7' => self.grid.saved = self.grid.cursor,
            b'8' => self.grid.cursor = self.grid.saved,
            b'D' => self.line_feed(),
            b'E' => {
                self.go(self.grid.cursor.row, 0);
                self.line_feed();
            }
            b'M' => {
                let row = self.grid.cursor.row;
                if row == self.grid.top {
                    self.scroll_down(row, 1);
                } else {
                    self.go(row.saturating_sub(1), self.grid.cursor.column);
                }
            }
            b'c' => self.restart(),
            _ => {}
        }
    }

    fn sequence(&mut self, sequence: &Sequence) {
        let numbers = sequence.numbers;
        let given = |index: usize| {
            numbers
                .get(index)
                .and_then(|number| number.value)
                .map_or(0, usize::from)
        };
        let count = given(0).max(1);
        let Cursor { row, column, .. } = self.grid.cursor;
        let (top, bottom) = (self.grid.top, self.grid.bottom);
        match (sequence.mark, sequence.between, sequence.letter) {
            (Some(b'?'), None, letter @ (b'h' | b'l')) => {
                for number in numbers {
                    self.set_mode(number.value.unwrap_or(0), letter == b'h');
                }
            }
            (None, Some(b' '), b'q') => {
                self.shape = match given(0) {
                    3 | 4 => Shape::Line,
                    5 | 6 => Shape::Bar,
                    _ => Shape::Block,
                }
            }
            (None, Some(b'!'), b'p') => {
                self.modes = Modes::default();
                (self.wraps, self.inserts, self.from_top) = (true, false, false);
                self.cursor_hidden = false;
                self.grid.cursor.style = Style::default();
                (self.grid.top, self.grid.bottom) = (0, self.grid.rows.len() - 1);
            }
            (None, None, letter) => match letter {
                // A cursor among the rows that scroll stays among them.
                b'A' | b'F' => {
                    let first = if row >= top { top } else { 0 };
                    let column = if letter == b'F' { 0 } else { column };
                    self.go(row.saturating_sub(count).max(first), column);
                }
                b'B' | b'E' | b'e' => {
                    let last = if row <= bottom { bottom } else { usize::MAX };
                    let column = if letter == b'E' { 0 } else { column };
                    self.go((row + count).min(last), column);
                }
                b'C' | b'a' => self.go(row, column + count),
                b'D' => self.go(row, column.saturating_sub(count)),
                b'G' | b'`' => self.go(row, count - 1),
                b'd' => self.go(self.counted(count), column),
                b'H' | b'f' => self.go(self.counted(count), given(1).max(1) - 1),
                b'I' => (0..count.min(self.columns())).for_each(|_| self.control(b'\t')),
                b'Z' => {
                    let stop = column.div_ceil(TAB).saturating_sub(count) * TAB;
                    self.go(row, stop);
                }
                b'J' => self.erase_screen(given(0)),
                b'K' => {
                    let end = self.columns();
                    let (from, to) = match given(0) {
                        0 => (column, end),
                        1 => (0, column + 1),
                        _ => (0, end),
                    };
                    self.erase(row, from, to);
                }
                b'X' => self.erase(row, column, (column + count).min(self.columns())),
                b'@' => self.insert(count),
                b'P' => self.delete(count),
                b'L' if (top..=bottom).contains(&row) => self.scroll_down(row, count),
                // Deleted rows are gone; only scrolled ones go to the history.
                b'M' if (top..=bottom).contains(&row) => self.delete_rows(row, count),
                b'S' => self.scroll_up(top, count),
                b'T' => self.scroll_down(top, count),
                b'b' => {
                    for _ in 0..count.min(self.columns() * self.grid.rows.len()) {
                        self.write(self.last);
                    }
                }
                b'r' => {
                    let last = self.grid.rows.len();
                    let bottom = match given(1) {
                        0 => last,
                        bottom => bottom.min(last),
                    };
                    if count < bottom {
                        (self.grid.top, self.grid.bottom) = (count - 1, bottom - 1);
                        self.go(self.counted(1), 0);
                    }
                }
                b's' => self.grid.saved = self.grid.cursor,
                b'u' => self.grid.cursor = self.grid.saved,
                b'm' => self.style(numbers),
                b'h' | b'l' if given(0) == 4 => self.inserts = letter == b'h',
                b'n' if given(0) == 5 => self.answer.extend(b"\x1b[0n"),
                b'n' if given(0) == 6 => {
                    let place = format!("\x1b[{};{}R", row + 1, column + 1);
                    self.answer.extend(place.as_bytes());
                }
                b'c' => self.answer.extend(b"\x1b[?62;22c"),
                _ => {}
            },
            _ => {}
        }
    }

    /// The row that a sequence means by a number.
    fn counted(&self, number: usize) -> usize {
        if self.from_top {
            (self.grid.top + number - 1).min(self.grid.bottom)
        } else {
            number - 1
        }
    }

    fn delete_rows(&mut self, row: usize, count: usize) {
        let bottom = self.grid.bottom;
        let count = count.min(bottom + 1 - row);
        for row in row..row + count {
            self.erase(row, 0, self.columns());
        }
        self.grid.rows.make_contiguous()[row..=bottom].rotate_left(count);
    }

    fn erase(&mut self, row: usize, from: usize, to: usize) {
        let blank = self.blank();
        let columns = self.columns();
        let row = &mut self.grid.rows[row];
        row.fill(from, to, blank);
        if from == 0 && to == columns {
            row.marks = Marks::default();
        }
    }

    fn erase_screen(&mut self, what: usize) {
        let Cursor { row, column, .. } = self.grid.cursor;
        let columns = self.columns();
        let rows = match what {
            0 => {
                self.erase(row, column, columns);
                row + 1..self.grid.rows.len()
            }
            1 => {
                self.erase(row, 0, column + 1);
                0..row
            }
            3 => {
                self.gone += self.history.len();
                self.history.clear();
                self.spare = 0;
                return;
            }
            _ => {
                // A cleared screen can still be scrolled back to.
                if self.behind.is_none() {
                    self.scroll_off();
                }
                0..self.grid.rows.len()
            }
        };
        rows.for_each(|row| self.erase(row, 0, columns));
    }

    fn set_mode(&mut self, number: u16, on: bool) {
        let mouse = |mouse| if on { mouse } else { Mouse::None };
        match number {
            1 => self.modes.application_keys = on,
            6 => {
                self.from_top = on;
                self.go(self.counted(1), 0);
            }
            7 => self.wraps = on,
            25 => self.cursor_hidden = !on,
            1000 => self.modes.mouse = mouse(Mouse::Buttons),
            1002 => self.modes.mouse = mouse(Mouse::Drags),
            1003 => self.modes.mouse = mouse(Mouse::All),
            1004 => self.modes.focus = on,
            1006 => self.modes.mouse_text = on,
            2004 => self.modes.marked_paste = on,
            9001 => self.modes.windows_keys = on,
            47 | 1047 | 1049 => {
                if on && self.behind.is_none() {
                    let mut other = Grid::new(self.size);
                    other.cursor = self.grid.cursor;
                    self.behind = Some(std::mem::replace(&mut self.grid, other));
                } else if !on && let Some(main) = self.behind.take() {
                    self.grid = main;
                }
            }
            _ => {}
        }
    }

    fn style(&mut self, numbers: &[Number]) {
        let mut style = self.grid.cursor.style;
        if numbers.is_empty() {
            style = Style::default();
        }
        let mut rest = numbers;
        while let [number, after @ ..] = rest {
            rest = after;
            let mut set = |effect: u8, on: bool| {
                style.effects = style.effects & !effect | if on { effect } else { 0 };
            };
            match number.value.unwrap_or(0) {
                // What a colon refines and this does not know.
                _ if number.detail => {}
                0 => style = Style::default(),
                1 => set(Style::BOLD, true),
                2 => set(Style::DIM, true),
                3 => set(Style::ITALIC, true),
                4 => {
                    let none = after
                        .first()
                        .is_some_and(|n| n.detail && n.value == Some(0));
                    set(Style::UNDERLINE, !none);
                }
                7 => set(Style::INVERSE, true),
                8 => set(Style::HIDDEN, true),
                9 => set(Style::STRIKE, true),
                21 => set(Style::UNDERLINE, true),
                22 => set(Style::BOLD | Style::DIM, false),
                23 => set(Style::ITALIC, false),
                24 => set(Style::UNDERLINE, false),
                27 => set(Style::INVERSE, false),
                28 => set(Style::HIDDEN, false),
                29 => set(Style::STRIKE, false),
                value @ 30..=37 => style.ink = Color::Indexed(value as u8 - 30),
                38 => rest = color(rest, &mut style.ink),
                39 => style.ink = Color::Default,
                value @ 40..=47 => style.ground = Color::Indexed(value as u8 - 40),
                48 => rest = color(rest, &mut style.ground),
                49 => style.ground = Color::Default,
                // An underline's own colour is read past.
                58 => rest = color(rest, &mut Color::Default),
                value @ 90..=97 => style.ink = Color::Indexed(value as u8 - 82),
                value @ 100..=107 => style.ground = Color::Indexed(value as u8 - 92),
                _ => {}
            }
        }
        self.grid.cursor.style = style;
    }

    /// What was typed at the prompt when Enter has moved the cursor below it, for a shell that
    /// does not tell the command itself.
    fn entered(&self) -> String {
        let typed = self.prompt.and_then(|prompt| prompt.typed);
        let first = typed.and_then(|(line, column)| Some((line.checked_sub(self.gone)?, column)));
        let Some((first, column)) = first else {
            return String::new();
        };
        let mut text = String::new();
        for index in first..self.top() + self.grid.cursor.row {
            let (cells, goes_on) = self.line(index);
            let skipped = if index == first { column } else { 0 };
            let cells = cells.iter().skip(skipped).map(|cell| cell.character);
            text.extend(cells.filter(|it| *it != Cell::NONE));
            if !goes_on {
                text.truncate(text.trim_end().len());
                text.push('\n');
            }
        }
        text
    }

    /// What the shell tells of itself through its prompt, as other terminals' shells do.
    fn told(&mut self, text: &str) {
        let (row, column) = self.grid.cursor.place();
        let here = (self.gone + self.history.len() + row, column);
        if let Some(folder) = text.strip_prefix("9;9;") {
            self.folder = Some(folder.trim_matches('"').to_owned());
        } else if let Some(line) = text.strip_prefix("133;C;") {
            let line = match line {
                "" => self.entered(),
                line => {
                    let line = base64::engine::general_purpose::STANDARD.decode(line);
                    String::from_utf8_lossy(&line.unwrap_or_default()).into_owned()
                }
            };
            self.command = Some(line.trim().to_owned());
            self.began = Instant::now();
            self.commands += 1;
            self.answered = false;
            self.prompt = None;
        } else if let Some(code) = text.strip_prefix("133;D;") {
            if self.command.take().is_some() {
                self.code = code.parse().ok();
                self.row().marks.failed = self.code.filter(|code| *code != 0);
            }
            self.prompt = Some(Prompt {
                line: None,
                typed: None,
            });
        } else if text == "133;B" {
            self.prompt = Some(Prompt {
                line: self.prompt.and_then(|prompt| prompt.line).or(Some(here.0)),
                typed: Some(here),
            });
        }
    }
}

/// Read a colour that follows 38 or 48, and return the numbers after it.
fn color<'a>(numbers: &'a [Number], color: &mut Color) -> &'a [Number] {
    // Written with colons the colour ends with them, and RGB may have a colour space first.
    let details = numbers.iter().take_while(|number| number.detail).count();
    let (own, rest) = match details {
        0 => match numbers.first().and_then(|number| number.value) {
            Some(5) => numbers.split_at(numbers.len().min(2)),
            Some(2) => numbers.split_at(numbers.len().min(4)),
            _ => return numbers,
        },
        count => numbers.split_at(count),
    };
    let values: Vec<u8> = own
        .iter()
        .map(|number| number.value.unwrap_or(0).min(255) as u8)
        .collect();
    match values[..] {
        [5, index] => *color = Color::Indexed(index),
        [2, r, g, b] | [2, _, r, g, b, ..] => *color = Color::Rgb(r, g, b),
        _ => {}
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(columns: u16, rows: u16) -> Size {
        Size { columns, rows }
    }

    fn screen(columns: u16, rows: u16, output: &str) -> Screen {
        let mut screen = Screen::new(size(columns, rows));
        screen.read(output.as_bytes());
        screen
    }

    /// The lines as they are looked at, without the blanks at their ends.
    fn shown(screen: &Screen) -> Vec<String> {
        (0..screen.lines())
            .map(|index| {
                let (cells, _) = screen.line(index);
                let line = Line::new(cells.iter().copied(), false, Marks::default());
                let mut text = String::new();
                line.write(&mut text);
                text.trim_end().to_owned()
            })
            .collect()
    }

    #[test]
    fn text_wraps_scrolls_and_stays_readable() {
        let mut screen = screen(5, 3, "abcdefg\r\nx\r\n1\r\n2");
        assert_eq!(shown(&screen), ["abcde", "fg", "x", "1", "2"]);
        assert_eq!(screen.cursor(), Some((4, 1)));
        // For the log the wrapped line is one again.
        assert_eq!(screen.take_left() + &screen.text(), "abcdefg\nx\n1\n2\n");
        assert_eq!(screen.take_left(), "");
        // A full row does not start the next one before there is something for it.
        screen.read(b"\r\n12345\r67\r\n");
        assert_eq!(shown(&screen)[5..], ["67345", ""]);
        screen.read("ab日本c".as_bytes());
        assert_eq!(shown(&screen)[6..], ["ab日", "本c"]);
        assert_eq!(screen.text(), "67345\nab日本c\n");
        // Writing over half of a wide character takes the other half too.
        screen.read(b"\r\x1b[Cx");
        assert_eq!(shown(&screen)[7], " xc");
    }

    #[test]
    fn sequences_move_the_cursor_and_change_the_text() {
        let check = |output: &str, lines: [&str; 4]| {
            let screen = screen(6, 4, &format!("abcdef\r\nghi\r\njkl\r\nmno{output}"));
            assert_eq!(shown(&screen), lines, "{output:?}");
        };
        check("\x1b[H12\x1b[3;2Hx", ["12cdef", "ghi", "jxl", "mno"]);
        check(
            "\x1b[2A\x1b[K\x1b[B\x1b[1K-",
            ["abcdef", "ghi", "   -", "mno"],
        );
        check(
            "\x1b[H\x1b[2P\x1b[2;1H\x1b[2@",
            ["cdef", "  ghi", "jkl", "mno"],
        );
        check("\x1b[2;2H\x1b[X\x1b[3G!", ["abcdef", "g !", "jkl", "mno"]);
        check("\x1b[2;1H\x1b[L", ["abcdef", "", "ghi", "jkl"]);
        check("\x1b[2;1H\x1b[M", ["abcdef", "jkl", "mno", ""]);
        check("\x1b[2;3r\x1b[3;1H\r\nx", ["abcdef", "jkl", "x", "mno"]);
        check("\x1b[2;3r\x1b[2;1H\x1bMx", ["abcdef", "x", "ghi", "mno"]);
        check(
            "\x1b[2;3r\x1b[?6h\x1b[9;1Hx",
            ["abcdef", "ghi", "xkl", "mno"],
        );
        check("\x1b[2;2H\x1b[J", ["abcdef", "g", "", ""]);
        check("\x1b7\x1b[Hx\x1b8y", ["xbcdef", "ghi", "jkl", "mnoy"]);
        check("\r-\x1b[2b\tx", ["abcdef", "ghi", "jkl", "---  x"]);
        check("\x1b[?7l\x1b[1;5Hxyz", ["abcdxz", "ghi", "jkl", "mno"]);
        check("\x1b[H\x1b[4h1", ["1abcde", "ghi", "jkl", "mno"]);
        // What is not known is not shown.
        check(
            "\x1b[>4;2m\x1b[?u\x1b(B\x1b[8;9;9t\x07",
            ["abcdef", "ghi", "jkl", "mno"],
        );
    }

    #[test]
    fn colours_and_effects_are_kept() {
        let screen = screen(
            20,
            2,
            "\x1b[1;31ma\x1b[22;92;44mb\x1b[38;5;200mc\x1b[38;2;1;2;3;4md\x1b[38:2::4:5:6;4:0me\x1b[0;7mf\x1b[mg",
        );
        let (cells, _) = screen.line(0);
        let style = |ink, ground, effects| Style {
            ink,
            ground,
            effects,
        };
        let blue = Color::Indexed(4);
        let wanted = [
            style(Color::Indexed(1), Color::Default, Style::BOLD),
            style(Color::Indexed(10), blue, 0),
            style(Color::Indexed(200), blue, 0),
            style(Color::Rgb(1, 2, 3), blue, Style::UNDERLINE),
            style(Color::Rgb(4, 5, 6), blue, 0),
            style(Color::Default, Color::Default, Style::INVERSE),
            Style::default(),
        ];
        for (cell, wanted) in cells.iter().zip(wanted) {
            assert_eq!(cell.style, wanted, "{}", cell.character);
        }
    }

    #[test]
    fn a_full_screen_program_leaves_the_text_as_it_was() {
        let mut screen = screen(6, 3, "a\r\nb\r\nc\r\nd");
        let before = shown(&screen);
        screen.read(b"\x1b[?1049h\x1b[?1002;1006;2004;1h\x1b[2J\x1b[H1\r\n2\r\n3\r\n4");
        assert_eq!(shown(&screen), ["2", "3", "4"]);
        assert!(screen.full_screen() && screen.is_drawn() && screen.modes.marked_paste);
        assert_eq!(screen.modes.mouse, Mouse::Drags);
        // Its rows are no history, and both screens are there to read.
        assert_eq!(screen.take_left(), "a\n");
        assert_eq!(screen.text(), "b\nc\nd\n2\n3\n4\n");
        screen.resize(size(4, 2));
        assert_eq!(shown(&screen), ["2", "3"]);
        screen.resize(size(6, 3));
        screen.read(b"\x1b[?1002l\x1b[?1049l");
        assert_eq!(screen.modes.mouse, Mouse::None);
        assert_eq!(shown(&screen), before);
    }

    #[test]
    fn a_new_size_wraps_the_lines_again() {
        let mut screen = screen(8, 4, "0\r\n1\r\n2\r\nabcdefghij\r\nPS> ");
        assert_eq!(shown(&screen), ["0", "1", "2", "abcdefgh", "ij", "PS>"]);
        assert_eq!(screen.cursor(), Some((5, 4)));
        screen.resize(size(5, 4));
        assert_eq!(shown(&screen), ["0", "1", "2", "abcde", "fghij", "PS>"]);
        assert_eq!(screen.cursor(), Some((5, 4)));
        // Windows' console now writes its whole screen again, from the row it has at the top.
        screen.read(
            b"\x1b[?25l\x1b[8;4;5t\x1b[H2\x1b[K\r\nabcdefghij\r\nPS>\x1b[K\x1b[4;5H\x1b[?25h",
        );
        assert_eq!(shown(&screen), ["0", "1", "2", "abcde", "fghij", "PS>"]);
        assert_eq!(screen.cursor(), Some((5, 4)));
        // A taller one leaves empty rows below, and older lines are shown in their place.
        screen.resize(size(20, 8));
        assert_eq!(shown(&screen), ["0", "1", "2", "abcdefghij", "PS>"]);
        assert_eq!(screen.top(), 2);
        screen.read(b"x\r\ny");
        assert_eq!(shown(&screen)[4..], ["PS> x", "y"]);
        // Cleared, the text starts from the top, with what was there above it.
        screen.read(b"\x1b[2J\x1b[Hz");
        assert_eq!(screen.lines(), screen.top() + 8);
        assert_eq!(
            shown(&screen)[..7],
            ["0", "1", "2", "abcdefghij", "PS> x", "y", "z"]
        );
        screen.read(b"\x1b[3J");
        assert_eq!((screen.top(), screen.gone()), (0, 6));
    }

    #[test]
    fn the_shell_tells_its_commands_folder_and_failures() {
        let mut screen = screen(20, 4, "\x1b]133;D;1\x07\x1b]9;9;C:\\a b\x07PS> ");
        assert_eq!(screen.folder.as_deref(), Some("C:\\a b"));
        let line = base64::engine::general_purpose::STANDARD.encode("build ä");
        screen.read(format!("build ä\r\n\x1b]133;C;{line}\x07").as_bytes());
        assert_eq!(screen.command.as_deref(), Some("build ä"));
        screen.read(b"broken\r\n\x1b]133;D;3\x07PS> ");
        assert_eq!(screen.command, None);
        assert_eq!(screen.text(), "PS> build ä\nbroken\nExit code 3.\nPS>\n");
        // A shell that does not tell the command: it is what was typed, here over two rows.
        screen.read(b"\x1b]133;B\x07echo 123456789 abc\r\n\x1b]133;C;\x07");
        assert_eq!(screen.command.as_deref(), Some("echo 123456789 abc"));
        screen.read(b"\x1b]133;D;0\x07PS> ");
        // An empty line at the prompt ran nothing.
        screen.read(b"\r\n\x1b]133;D;3\x07PS> ");
        assert_eq!(screen.text().matches("Exit").count(), 1);
    }

    #[test]
    fn the_last_commands_output_is_read_alone_also_in_a_new_width() {
        let command = "\x1b]133;C;eA==\x07";
        let mut screen = screen(10, 4, "old\r\nPS> \x1b]133;B\x07a b");
        let typed = screen.typed().unwrap();
        assert_eq!(screen.typed_text(&typed), "a b");
        // Until it writes something there is no output, also not that of the one before.
        screen.read(format!("\r\n{command}").as_bytes());
        assert_eq!((screen.output().as_str(), screen.commands), ("", 1));
        screen.read(b"one\r\n\r\nabcdefghijkl");
        assert_eq!(screen.output(), "one\n\nabcdefghijkl\n");
        screen.read(b"\r\n\x1b]133;D;4\x07PS> \x1b]133;B\x07next");
        for columns in [6, 30, 10] {
            assert_eq!(screen.output(), "one\n\nabcdefghijkl\n", "{columns}");
            screen.resize(size(columns, 4));
        }
        assert_eq!(screen.code, Some(4));
        screen.read(format!("\r\n{command}\x1b]133;D;0\x07PS> ").as_bytes());
        assert_eq!((screen.output().as_str(), screen.code), ("", Some(0)));
        // A program that fills the screen is read as it stands there.
        screen.read(format!("\r\n{command}\x1b[?1049h\x1b[Htop").as_bytes());
        assert_eq!(screen.output(), "top\n");
    }

    #[test]
    fn the_typed_line_is_found_also_wrapped_and_after_a_new_size() {
        let check = |screen: &Screen, prompt, rows: Range<usize>, start| {
            let typed = screen.typed().unwrap();
            assert_eq!((typed.prompt, typed.start), (prompt, start));
            assert_eq!(typed.rows, rows);
            screen.shown(Some(&typed))
        };
        // The console may tell of a prompt before it moves the cursor there.
        let mark = "\x1b]133;D;0\x07PS> \x1b]133;B\x07";
        let mut screen = screen(10, 4, "a\x1b]133;D;0\x07\r\nPS> ");
        assert!(screen.typed().is_none());
        screen.read(b"\x1b]133;B\x07ab");
        // Below the prompt there are empty rows still, as after the screen was cleared.
        assert_eq!(check(&screen, 1, 1..2, 4), (1, 4));
        // A full row ends with the cursor on it, or on the next one.
        screen.read(b"cdef");
        check(&screen, 1, 1..2, 4);
        screen.read(b"\x1b[3;1H");
        check(&screen, 1, 1..3, 4);
        screen.read(b"\x1b[2;5Habcdefghi");
        check(&screen, 1, 1..3, 4);
        // A command of several lines shows the one with the cursor.
        screen.read(b"\r\n>> xy");
        assert_eq!(check(&screen, 1, 3..4, 0), (1, 0));
        // At the bottom what was typed pushes the output up, and its lines keep their place.
        screen.read(format!("\r\nb\r\n\r\n{mark}abcdefghijk").as_bytes());
        assert_eq!(check(&screen, 6, 6..8, 4), (5, 0));
        for columns in [6, 30, 10] {
            screen.resize(size(columns, 4));
            let typed = screen.typed().unwrap();
            let (cells, _) = screen.line(typed.rows.start);
            assert_eq!(cells[typed.start].character, 'a', "{columns}");
            assert_eq!(screen.line(typed.prompt).0[0].character, 'P', "{columns}");
        }
        // A command that runs has the terminal to itself.
        screen.read(b"\r\n\x1b]133;C;eA==\x07");
        assert!(screen.typed().is_none());
        screen.read(mark.as_bytes());
        assert!(screen.typed().is_some());
        screen.note("Stopped.");
        assert!(screen.typed().is_none());
    }

    #[test]
    fn a_new_program_starts_on_an_empty_screen_with_the_old_text_above() {
        let mut screen = screen(9, 4, "a\r\nb\x1b[?1049h\x1b[?1003h\x1b[1mtop");
        screen.restart();
        screen.note("Stopped.");
        assert_eq!(screen.modes, Modes::default());
        assert_eq!(shown(&screen), ["a", "b", "Stopped.", ""]);
        assert_eq!(screen.line(2).0[0].style, Style::default());
        assert_eq!(screen.take_left(), "a\nb\n");
    }

    #[test]
    fn long_output_keeps_the_newest_lines() {
        let mut screen = Screen::new(size(20, 3));
        for number in 0..HISTORY + 100 {
            screen.read(format!("line {number}\r\n").as_bytes());
        }
        assert_eq!(screen.lines(), HISTORY + 3);
        assert_eq!(screen.gone(), 98);
        assert_eq!(shown(&screen)[0], "line 98");
        let many = "x".repeat(19) + "\r\n";
        (0..UNSAVED / 5).for_each(|_| screen.read(many.as_bytes()));
        let left = screen.take_left();
        assert!(left.len() <= 2 * UNSAVED && left.len() >= UNSAVED / 2);
        assert!(left.starts_with("xxx") && left.ends_with("x\n"));
        // Any order of anything leaves a screen that can be drawn.
        let mut seed = 7_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        for _ in 0..20_000 {
            let letter = char::from(b'@' + next(64) as u8);
            let (a, b) = (next(30), next(30));
            let output = match next(8) {
                0 => format!("\x1b[{a};{b}{letter}"),
                1 => format!(
                    "\x1b[?{}{}",
                    [6, 7, 1049][next(3) as usize],
                    ["h", "l"][next(2) as usize]
                ),
                2 => "日本x".into(),
                3 => "\r\n".into(),
                4 => format!("\x1b{letter}"),
                5 => "\x1b]133;D;0\x07PS> \x1b]133;B\x07".into(),
                6 => "\x1b]133;B\x07".into(),
                _ => "word ".into(),
            };
            screen.read(output.as_bytes());
            if next(50) == 0 {
                screen.resize(size(10 + next(30) as u16, 2 + next(20) as u16));
            }
            let columns = usize::from(screen.size.columns);
            assert!(
                screen
                    .grid
                    .rows
                    .iter()
                    .all(|row| row.cells.len() == columns)
            );
            assert_eq!(screen.grid.rows.len(), usize::from(screen.size.rows));
            assert!(screen.grid.cursor.column < columns);
            let _ = screen.line(screen.lines() - 1);
            if let Some(typed) = screen.typed() {
                assert!(typed.prompt <= typed.rows.start && typed.start <= columns);
                assert!(typed.rows.end <= screen.lines());
                assert!(screen.shown(Some(&typed)).0 <= screen.lines());
            }
            let (lines, filled) = screen.shown(None);
            assert!(lines <= screen.lines() && screen.top() + filled == screen.lines());
        }
    }
}
