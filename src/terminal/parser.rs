// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Turns what a program writes to its terminal into characters and control sequences. Output
//! comes in pieces that may end anywhere, so the parser remembers where it was. It knows how
//! sequences are written, not what they mean; `screen` does.

/// The most numbers a sequence can have. The rest are left out.
const PARAMETERS: usize = 32;
/// The longest text in a sequence, such as a folder. A longer one is skipped whole.
const TEXT: usize = 64 * 1024;

const ESCAPE: u8 = 0x1b;
const BELL: u8 = 0x07;

#[derive(Debug, PartialEq)]
pub enum Piece<'a> {
    Character(char),
    /// A control character, such as a line feed.
    Control(u8),
    /// ESC and a letter, and the character between them when there is one.
    Escape(Option<u8>, u8),
    /// ESC `[`, numbers and a letter.
    Sequence(Sequence<'a>),
    /// ESC `]` and text.
    Text(&'a str),
}

#[derive(Debug, PartialEq)]
pub struct Sequence<'a> {
    /// The mark that makes a sequence a terminal's own: `?`, `>`, `<` or `=`.
    pub mark: Option<u8>,
    pub numbers: &'a [Number],
    /// The character before the letter in a few sequences.
    pub between: Option<u8>,
    pub letter: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Number {
    /// None when the sequence leaves it out.
    pub value: Option<u16>,
    /// It follows a colon, so it only tells more of the number before it.
    pub detail: bool,
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Escape,
    Sequence,
    /// The text of an ESC `]`.
    Text,
    /// A text no terminal of ours understands: read to its end and left out.
    Skip,
    /// An ESC inside a text, which ends it. True when the text is to be told.
    TextEnd(bool),
}

#[derive(Default)]
pub struct Parser {
    state: State,
    /// A character whose bytes have not all come, or the text of a sequence.
    bytes: Vec<u8>,
    mark: Option<u8>,
    between: Option<u8>,
    numbers: Vec<Number>,
}

impl Parser {
    /// Read a part of the output, and tell each piece in it.
    pub fn read(&mut self, output: &[u8], tell: &mut impl FnMut(Piece)) {
        for &byte in output {
            match self.state {
                State::Ground => self.ground(byte, tell),
                State::Escape => self.escape(byte, tell),
                State::Sequence => self.sequence(byte, tell),
                State::Text | State::Skip => self.text(byte, tell),
                State::TextEnd(told) => {
                    if told {
                        self.tell_text(tell);
                    }
                    self.start(State::Escape);
                    // The backslash that closes a text means nothing else.
                    if byte == b'\\' {
                        self.state = State::Ground;
                    } else {
                        self.escape(byte, tell);
                    }
                }
            }
        }
    }

    fn start(&mut self, state: State) {
        self.state = state;
        self.bytes.clear();
        self.numbers.clear();
        self.mark = None;
        self.between = None;
    }

    fn ground(&mut self, byte: u8, tell: &mut impl FnMut(Piece)) {
        if !self.bytes.is_empty() {
            self.bytes.push(byte);
            match std::str::from_utf8(&self.bytes) {
                Ok(text) => tell(Piece::Character(
                    text.chars().next().expect("one character"),
                )),
                Err(error) if error.error_len().is_none() => return,
                Err(_) => {
                    // What came was no character, but this byte may start something.
                    self.bytes.clear();
                    tell(Piece::Character(char::REPLACEMENT_CHARACTER));
                    self.ground(byte, tell);
                    return;
                }
            }
            self.bytes.clear();
            return;
        }
        match byte {
            ESCAPE => self.start(State::Escape),
            0x00..0x20 => tell(Piece::Control(byte)),
            0x20..0x7f => tell(Piece::Character(char::from(byte))),
            0x7f => {}
            0xc2..0xf5 => self.bytes.push(byte),
            _ => tell(Piece::Character(char::REPLACEMENT_CHARACTER)),
        }
    }

    fn escape(&mut self, byte: u8, tell: &mut impl FnMut(Piece)) {
        match byte {
            ESCAPE => self.start(State::Escape),
            b'[' if self.between.is_none() => self.state = State::Sequence,
            b']' if self.between.is_none() => self.state = State::Text,
            b'P' | b'X' | b'^' | b'_' if self.between.is_none() => self.state = State::Skip,
            0x20..0x30 => self.between = Some(byte),
            0x30..0x7f => {
                tell(Piece::Escape(self.between, byte));
                self.start(State::Ground);
            }
            0x00..0x20 => tell(Piece::Control(byte)),
            _ => self.start(State::Ground),
        }
    }

    fn sequence(&mut self, byte: u8, tell: &mut impl FnMut(Piece)) {
        match byte {
            ESCAPE => self.start(State::Escape),
            b'0'..=b'9' => {
                let number = self.number();
                let value = number.value.unwrap_or(0);
                number.value = Some(
                    value
                        .saturating_mul(10)
                        .saturating_add((byte - b'0').into()),
                );
            }
            b';' | b':' => {
                self.number();
                // One more than is told, for the digits of all that are left out.
                self.numbers.truncate(PARAMETERS);
                self.numbers.push(Number {
                    value: None,
                    detail: byte == b':',
                });
            }
            b'<'..=b'?' => self.mark = Some(byte),
            0x20..0x30 => self.between = Some(byte),
            0x40..0x7f => {
                self.numbers.truncate(PARAMETERS);
                tell(Piece::Sequence(Sequence {
                    mark: self.mark,
                    numbers: &self.numbers,
                    between: self.between,
                    letter: byte,
                }));
                self.start(State::Ground);
            }
            0x00..0x20 => tell(Piece::Control(byte)),
            _ => self.start(State::Ground),
        }
    }

    /// The number being read.
    fn number(&mut self) -> &mut Number {
        if self.numbers.is_empty() {
            self.numbers.push(Number::default());
        }
        self.numbers.last_mut().expect("added above")
    }

    fn text(&mut self, byte: u8, tell: &mut impl FnMut(Piece)) {
        let told = matches!(self.state, State::Text);
        match byte {
            ESCAPE => self.state = State::TextEnd(told),
            BELL => {
                if told {
                    self.tell_text(tell);
                }
                self.start(State::Ground);
            }
            _ if told && self.bytes.len() == TEXT => {
                self.bytes.clear();
                self.state = State::Skip;
            }
            _ if told => self.bytes.push(byte),
            _ => {}
        }
    }

    fn tell_text(&self, tell: &mut impl FnMut(Piece)) {
        if let Ok(text) = std::str::from_utf8(&self.bytes) {
            tell(Piece::Text(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every piece as text, with the output given in parts of `size` bytes.
    fn pieces(output: &[u8], size: usize) -> String {
        let mut parser = Parser::default();
        let mut all = String::new();
        for part in output.chunks(size) {
            parser.read(part, &mut |piece| match piece {
                Piece::Character(c) => all.push(c),
                Piece::Control(byte) => all.push_str(&format!("<{byte}>")),
                Piece::Escape(between, letter) => {
                    all.push_str(&format!(
                        "<E{:?}{}>",
                        between.map(char::from),
                        letter as char
                    ));
                }
                Piece::Sequence(sequence) => {
                    all.push('<');
                    all.extend(sequence.mark.map(char::from));
                    for number in sequence.numbers {
                        let sign = if number.detail { ":" } else { " " };
                        all.push_str(sign);
                        if let Some(value) = number.value {
                            all.push_str(&value.to_string());
                        }
                    }
                    all.extend(sequence.between.map(char::from));
                    all.push(sequence.letter.into());
                    all.push('>');
                }
                Piece::Text(text) => all.push_str(&format!("<T{text}>")),
            });
        }
        all
    }

    #[test]
    fn output_reads_the_same_wherever_it_is_cut() {
        let output = "aä€😀\r\n\x1b[1;31mred\x1b[m\x1b[?1049h\x1b[;5H\x1b[38:2::1:2:3m\x1b[2 q\
            \x1b7\x1b(B\x1b]0;title ä\x07\x1b]9;9;C:\\a\x1b\\b\x1bPskipped\x1b\\c\x1b]8;;x\x1b[Kd"
            .as_bytes();
        let whole = pieces(output, output.len());
        assert_eq!(
            whole,
            "aä€😀<13><10>< 1 31m>red<m><? 1049h><  5H>< 38:2::1:2:3m>< 2 q><ENone7>\
             <ESome('(')B><T0;title ä><T9;9;C:\\a>bc<T8;;x><K>d"
        );
        for size in 1..8 {
            assert_eq!(pieces(output, size), whole, "in parts of {size}");
        }
    }

    #[test]
    fn broken_output_harms_nothing_after_it() {
        assert_eq!(
            pieces(b"a\xffb\xc3c\xe2\x82\x1b[Kd", 1),
            "a\u{fffd}b\u{fffd}c\u{fffd}<K>d"
        );
        // A new sequence ends one that never did, and an endless text is not kept.
        assert_eq!(pieces(b"\x1b[12\x1b[3Ax", 9), "< 3A>x");
        let mut long = b"\x1b]0;".to_vec();
        long.extend(std::iter::repeat_n(b'x', TEXT * 2));
        long.extend(b"\x07after");
        assert_eq!(pieces(&long, 4096), "after");
        assert_eq!(pieces(b"\x1b[99999999999A", 3), "< 65535A>");
        let many = format!("\x1b[{}m", "1;".repeat(500));
        assert_eq!(pieces(many.as_bytes(), 7).matches('1').count(), PARAMETERS);
    }
}
