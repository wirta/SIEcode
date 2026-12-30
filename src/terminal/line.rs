// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! A terminal's characters and lines. A line that has left the screen is kept as its text and
//! the lengths of its styles, which takes about a tenth of the cells it stood in.
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Color {
    /// The terminal's own.
    #[default]
    Default,
    /// One of the 256 numbered colours.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub ink: Color,
    pub ground: Color,
    /// The effects that are on, a bit for each.
    pub effects: u8,
}

impl Style {
    pub const BOLD: u8 = 1;
    pub const DIM: u8 = 1 << 1;
    pub const ITALIC: u8 = 1 << 2;
    pub const UNDERLINE: u8 = 1 << 3;
    pub const INVERSE: u8 = 1 << 4;
    pub const HIDDEN: u8 = 1 << 5;
    pub const STRIKE: u8 = 1 << 6;

    pub fn has(self, effect: u8) -> bool {
        self.effects & effect != 0
    }
}

/// One place on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub character: char,
    pub style: Style,
}

impl Cell {
    pub const BLANK: Self = Self {
        character: ' ',
        style: Style {
            ink: Color::Default,
            ground: Color::Default,
            effects: 0,
        },
    };
    /// What stands in a place that has no character of its own: the second half of a wide one,
    /// or the end of a row that a wide one did not fit in.
    pub const NONE: char = '\0';

    /// Whether there is nothing to see here, whatever colour a text would have.
    pub fn is_empty(&self) -> bool {
        self.character == ' '
            && self.style.ground == Color::Default
            && !self
                .style
                .has(Style::UNDERLINE | Style::INVERSE | Style::STRIKE)
    }
}

/// How many cells a character takes: none when it only changes the one before it, and two for
/// East Asian characters and emoji.
pub fn width(character: char) -> usize {
    match u32::from(character) {
        0..0x300 => 1,
        0x300..0x370 | 0x200b..0x2010 | 0x20d0..0x2100 | 0xfe00..0xfe10 | 0xfe20..0xfe30 => 0,
        0x1100..0x1160
        | 0x231a..0x231c
        | 0x23e9..0x23ed
        | 0x23f0
        | 0x23f3
        | 0x25fd..0x25ff
        | 0x2614..0x2616
        | 0x2648..0x2654
        | 0x267f
        | 0x2693
        | 0x26a1
        | 0x26aa..0x26ac
        | 0x26bd..0x26bf
        | 0x26c4..0x26c6
        | 0x26ce
        | 0x26d4
        | 0x26ea
        | 0x26f2..=0x26f3
        | 0x26f5
        | 0x26fa
        | 0x26fd
        | 0x2705
        | 0x270a..0x270c
        | 0x2728
        | 0x274c
        | 0x274e
        | 0x2753..=0x2755
        | 0x2757
        | 0x2795..0x2798
        | 0x27b0
        | 0x27bf
        | 0x2b1b..0x2b1d
        | 0x2b50
        | 0x2b55
        | 0x2e80..0x303f
        | 0x3041..0xa4d0
        | 0xac00..0xd7a4
        | 0xf900..0xfb00
        | 0xfe30..0xfe70
        | 0xff00..0xff61
        | 0xffe0..0xffe7
        | 0x1f300..0x1f650
        | 0x1f680..0x1f700
        | 0x1f7e0..0x1f7ec
        | 0x1f900..0x1fb00
        | 0x20000..0x3fffe => 2,
        0xe0100..0xe01f0 => 0,
        _ => 1,
    }
}

/// What the shell told about the place where a line starts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Marks {
    /// The command that ended just before this line failed with this code.
    pub failed: Option<i32>,
    /// A command's output starts here.
    pub output: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    text: Box<str>,
    /// The styles of the text in order, each with how many characters have it.
    styles: Box<[(usize, Style)]>,
    /// The next line continues this one.
    pub wrapped: bool,
    pub marks: Marks,
}

impl Line {
    pub fn new(cells: impl Iterator<Item = Cell>, wrapped: bool, marks: Marks) -> Self {
        let mut text = String::new();
        let mut styles: Vec<(usize, Style)> = Vec::new();
        // Empty cells are kept only once something follows them.
        let mut blanks = 0;
        let mut add = |cell: Cell| {
            text.push(cell.character);
            match styles.last_mut() {
                Some((count, style)) if *style == cell.style => *count += 1,
                _ => styles.push((1, cell.style)),
            }
        };
        for cell in cells.filter(|cell| cell.character != Cell::NONE) {
            if cell.is_empty() && !wrapped {
                blanks += 1;
                continue;
            }
            (0..std::mem::take(&mut blanks)).for_each(|_| add(Cell::BLANK));
            add(cell);
        }
        Self {
            text: text.into(),
            styles: styles.into(),
            wrapped,
            marks,
        }
    }

    /// The line's characters, without the places that have none.
    fn characters(&self) -> impl Iterator<Item = Cell> {
        let styles = self
            .styles
            .iter()
            .flat_map(|(count, style)| std::iter::repeat_n(*style, *count));
        self.text
            .chars()
            .zip(styles)
            .map(|(character, style)| Cell { character, style })
    }

    /// How many cells the line takes on the screen.
    pub fn length(&self) -> usize {
        if self.text.is_ascii() {
            return self.text.len();
        }
        self.text.chars().map(width).sum()
    }

    /// The line as it stands on the screen, up to its last character.
    pub fn cells(&self) -> Vec<Cell> {
        let mut cells = Vec::with_capacity(self.text.len());
        for cell in self.characters() {
            cells.push(cell);
            if width(cell.character) == 2 {
                cells.push(Cell {
                    character: Cell::NONE,
                    ..cell
                });
            }
        }
        cells
    }

    /// Add the line to a text for reading. A failed command's exit code stands after its output.
    pub fn write(&self, text: &mut String) {
        if let Some(code) = self.marks.failed {
            let _ = writeln!(text, "Exit code {code}.");
        }
        text.push_str(&self.text);
        if !self.wrapped {
            text.push('\n');
        }
    }
}

/// Lay lines out for another width. The places in them are given as a line and how many
/// characters stand before it there, and become the line and column they have afterwards.
pub fn rewrap(
    lines: impl IntoIterator<Item = Line>,
    columns: usize,
    places: &mut [(usize, usize)],
) -> Vec<Line> {
    let mut laid = Vec::new();
    let given = places.to_vec();
    let mut lines = lines.into_iter().enumerate();
    while let Some((number, first)) = lines.next() {
        // The whole line, from the rows it was wrapped to, and how many characters stand before
        // each place in it.
        let mut whole: Vec<Cell> = Vec::new();
        let mut wanted: Vec<(usize, usize)> = Vec::new();
        let mut add = |number: usize, line: &Line| {
            let here = given.iter().enumerate().filter(|(_, at)| at.0 == number);
            wanted.extend(here.map(|(place, at)| (place, whole.len() + at.1)));
            whole.extend(line.characters());
        };
        add(number, &first);
        let mut wrapped = first.wrapped;
        while wrapped && let Some((number, next)) = lines.next() {
            add(number, &next);
            wrapped = next.wrapped;
        }
        let mut marks = first.marks;
        let mut start = 0;
        let mut used = 0;
        for (index, cell) in whole.iter().enumerate() {
            let width = width(cell.character);
            if used + width > columns {
                let row = whole[start..index].iter().copied();
                laid.push(Line::new(row, true, std::mem::take(&mut marks)));
                (start, used) = (index, 0);
            }
            for (place, _) in wanted.iter().filter(|(_, before)| *before == index) {
                places[*place] = (laid.len(), used);
            }
            used += width;
        }
        for (place, before) in &wanted {
            if let Some(beyond) = before.checked_sub(whole.len()) {
                places[*place] = (laid.len(), used + beyond);
            }
        }
        let row = whole[start..].iter().copied();
        laid.push(Line::new(row, wrapped, marks));
    }
    laid
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, wrapped: bool) -> Line {
        let cells = text.chars().map(|character| Cell {
            character,
            ..Cell::BLANK
        });
        Line::new(cells, wrapped, Marks::default())
    }

    fn texts(lines: &[Line]) -> Vec<(&str, bool)> {
        lines
            .iter()
            .map(|line| (&*line.text, line.wrapped))
            .collect()
    }

    #[test]
    fn a_line_keeps_its_characters_and_styles() {
        let red = Style {
            ink: Color::Indexed(1),
            ..Style::default()
        };
        let mut cells: Vec<Cell> = line("a 日b", false).cells();
        assert_eq!(cells.len(), 5);
        assert_eq!(cells[3].character, Cell::NONE);
        cells[4].style = red;
        let trailing = [Cell::BLANK; 9];
        let kept = Line::new(
            cells.iter().copied().chain(trailing),
            false,
            Marks {
                failed: Some(2),
                output: false,
            },
        );
        assert_eq!(kept.cells(), cells);
        assert_eq!(kept.styles.len(), 2);
        let mut text = String::new();
        kept.write(&mut text);
        assert_eq!(text, "Exit code 2.\na 日b\n");
        // A coloured blank is something to see.
        let coloured = Cell {
            style: Style {
                ground: Color::Indexed(4),
                ..Style::default()
            },
            ..Cell::BLANK
        };
        assert_eq!(
            Line::new([coloured; 3].into_iter(), false, Marks::default())
                .cells()
                .len(),
            3
        );
    }

    #[test]
    fn lines_wrap_again_and_a_place_in_them_is_found() {
        let lines = [line("abcdef", true), line("gh", false), line("x", false)];
        // The last is after the text, as a cursor waiting for input is.
        let mut places = [(1, 1), (0, 0), (2, 2)];
        let narrow = rewrap(lines, 3, &mut places);
        assert_eq!(
            texts(&narrow),
            [("abc", true), ("def", true), ("gh", false), ("x", false)]
        );
        assert_eq!(places, [(2, 1), (0, 0), (3, 2)]);
        let wide = rewrap(narrow, 20, &mut places);
        assert_eq!(texts(&wide), [("abcdefgh", false), ("x", false)]);
        assert_eq!(places, [(0, 7), (0, 0), (1, 2)]);
        // A wide character does not split, and a last line that goes on still does.
        let cut = rewrap([line("ab日c", true)], 3, &mut []);
        assert_eq!(texts(&cut), [("ab", true), ("日c", true)]);
    }
}
