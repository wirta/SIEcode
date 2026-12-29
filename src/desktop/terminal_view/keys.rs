// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a terminal sends its program for the keyboard and the mouse, as xterm does.
use crate::terminal::screen::Modes;
use eframe::egui::{Key, Modifiers, PointerButton};

/// Shift, Alt and Ctrl as sequences count them.
fn held(modifiers: Modifiers) -> u8 {
    u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.ctrl)
}

/// What a key sends. None for keys that write text, which comes as text. `in_program` is false
/// while the shell itself reads the keys.
pub fn key(key: Key, modifiers: Modifiers, modes: &Modes, in_program: bool) -> Option<Vec<u8>> {
    let held = held(modifiers);
    let (shift, alt, ctrl) = (modifiers.shift, modifiers.alt, modifiers.ctrl);
    let with_alt = |byte: u8| {
        if alt { vec![0x1b, byte] } else { vec![byte] }
    };
    // ESC [ or ESC O with a letter, or a number and ~.
    let letter = |letter: char, application: bool| {
        match (held, application) {
            (0, true) => format!("\x1bO{letter}"),
            (0, false) => format!("\x1b[{letter}"),
            _ => format!("\x1b[1;{}{letter}", held + 1),
        }
        .into_bytes()
    };
    let number = |number: u8| {
        match held {
            0 => format!("\x1b[{number}~"),
            _ => format!("\x1b[{number};{}~", held + 1),
        }
        .into_bytes()
    };
    let arrows = modes.application_keys;
    Some(match key {
        // A new line without sending the text. The shell knows the key itself; other programs
        // know Alt+Enter, which terminals are usually set up to send for it.
        Key::Enter if shift && in_program => b"\x1b\r".to_vec(),
        Key::Enter if (shift || ctrl) && !alt && modes.windows_keys => {
            let character = if ctrl { '\n' } else { '\r' };
            whole(13, 28, character, modifiers)
        }
        Key::Enter => with_alt(b'\r'),
        Key::Tab if shift => b"\x1b[Z".to_vec(),
        Key::Tab if !ctrl => with_alt(b'\t'),
        // Alone, its character would start a sequence with the key that follows it.
        Key::Escape if held == 0 && modes.windows_keys => whole(27, 1, '\x1b', modifiers),
        Key::Escape => with_alt(0x1b),
        Key::Backspace if ctrl => with_alt(0x08),
        Key::Backspace => with_alt(0x7f),
        Key::ArrowUp => letter('A', arrows),
        Key::ArrowDown => letter('B', arrows),
        Key::ArrowRight => letter('C', arrows),
        Key::ArrowLeft => letter('D', arrows),
        Key::Home => letter('H', arrows),
        Key::End => letter('F', arrows),
        Key::Insert => number(2),
        Key::Delete => number(3),
        Key::PageUp => number(5),
        Key::PageDown => number(6),
        Key::F1 => letter('P', true),
        Key::F2 => letter('Q', true),
        Key::F3 => letter('R', true),
        Key::F4 => letter('S', true),
        Key::F5 => number(15),
        Key::F6 => number(17),
        Key::F7 => number(18),
        Key::F8 => number(19),
        Key::F9 => number(20),
        Key::F10 => number(21),
        Key::F11 => number(23),
        Key::F12 => number(24),
        Key::Space if ctrl => with_alt(0),
        Key::OpenBracket if ctrl => with_alt(0x1b),
        Key::Backslash if ctrl => with_alt(0x1c),
        Key::CloseBracket if ctrl => with_alt(0x1d),
        Key::Slash | Key::Minus if ctrl => with_alt(0x1f),
        key if ctrl => match key.name().as_bytes() {
            [letter @ b'A'..=b'Z'] => with_alt(letter & 0x1f),
            _ => return None,
        },
        _ => return None,
    })
}

/// A key press as Windows' console takes it whole, for keys that no character tells apart: the
/// key's number, its place, its character, down or up, what is held, and how many times.
fn whole(key: u8, place: u8, character: char, modifiers: Modifiers) -> Vec<u8> {
    const SHIFT: u8 = 0x10;
    const CTRL: u8 = 0x08;
    let character = u32::from(character);
    let held = u8::from(modifiers.shift) * SHIFT + u8::from(modifiers.ctrl) * CTRL;
    let press = |down: u8| format!("\x1b[{key};{place};{character};{down};{held};1_");
    (press(1) + &press(0)).into_bytes()
}

/// Text from the clipboard, as if it was typed. A program that knows marked paste can tell it
/// from typing, so nothing in it runs by itself.
pub fn paste(text: &str, modes: &Modes) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    // Text cannot end the mark itself.
    let text = text.replace('\x1b', "");
    if modes.marked_paste {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Click {
    Press(PointerButton),
    Release(PointerButton),
    /// The mouse moved, with the button that is held.
    Move(Option<PointerButton>),
    Wheel {
        up: bool,
    },
}

/// What a movement of the mouse sends, at a column and row that count from zero.
pub fn mouse(
    click: Click,
    column: usize,
    row: usize,
    modifiers: Modifiers,
    modes: &Modes,
) -> Vec<u8> {
    const MOVED: u8 = 32;
    const WHEEL: u8 = 64;
    const NO_BUTTON: u8 = 3;
    let number = |button: PointerButton| match button {
        PointerButton::Middle => 1,
        PointerButton::Secondary => 2,
        _ => 0,
    };
    let code = 4 * held(modifiers)
        + match click {
            Click::Press(button) => number(button),
            // Without text places a release does not tell its button.
            Click::Release(_) if !modes.mouse_text => NO_BUTTON,
            Click::Release(button) => number(button),
            Click::Move(button) => MOVED + button.map_or(NO_BUTTON, number),
            Click::Wheel { up } => WHEEL + u8::from(!up),
        };
    if modes.mouse_text {
        let end = if matches!(click, Click::Release(_)) {
            'm'
        } else {
            'M'
        };
        return format!("\x1b[<{code};{};{}{end}", column + 1, row + 1).into_bytes();
    }
    let place = |place: usize| (place + 33).min(255) as u8;
    vec![0x1b, b'[', b'M', code + 32, place(column), place(row)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(pressed: Key, modifiers: Modifiers, modes: &Modes) -> String {
        String::from_utf8(key(pressed, modifiers, modes, false).unwrap_or_default()).unwrap()
    }

    #[test]
    fn keys_send_what_xterm_sends() {
        let plain = Modes::default();
        let ctrl = Modifiers::CTRL;
        let shift = Modifiers::SHIFT;
        for (key, modifiers, wanted) in [
            (Key::Enter, Modifiers::NONE, "\r"),
            (Key::Enter, Modifiers::ALT, "\x1b\r"),
            (Key::Tab, shift, "\x1b[Z"),
            (Key::Backspace, Modifiers::NONE, "\x7f"),
            (Key::Escape, Modifiers::NONE, "\x1b"),
            (Key::ArrowUp, Modifiers::NONE, "\x1b[A"),
            (Key::ArrowLeft, ctrl, "\x1b[1;5D"),
            (Key::ArrowRight, ctrl | shift, "\x1b[1;6C"),
            (Key::Delete, Modifiers::NONE, "\x1b[3~"),
            (Key::PageUp, shift, "\x1b[5;2~"),
            (Key::F1, Modifiers::NONE, "\x1bOP"),
            (Key::F5, ctrl, "\x1b[15;5~"),
            (Key::R, ctrl, "\x12"),
            (Key::D, ctrl | Modifiers::ALT, "\x1b\x04"),
            (Key::Space, ctrl, "\0"),
            // Letters come as text.
            (Key::A, Modifiers::NONE, ""),
            (Key::A, shift, ""),
            (Key::Num1, ctrl, ""),
        ] {
            assert_eq!(
                sent(key, modifiers, &plain),
                wanted,
                "{key:?} {modifiers:?}"
            );
        }
        let modes = Modes {
            application_keys: true,
            windows_keys: true,
            ..plain
        };
        assert_eq!(sent(Key::ArrowUp, Modifiers::NONE, &modes), "\x1bOA");
        assert_eq!(sent(Key::ArrowUp, shift, &modes), "\x1b[1;2A");
        assert_eq!(
            sent(Key::Enter, shift, &modes),
            "\x1b[13;28;13;1;16;1_\x1b[13;28;13;0;16;1_"
        );
        assert_eq!(sent(Key::Enter, shift, &plain), "\r");
        assert_eq!(key(Key::Enter, shift, &modes, true).unwrap(), b"\x1b\r");
        assert_eq!(
            sent(Key::Escape, Modifiers::NONE, &modes),
            "\x1b[27;1;27;1;0;1_\x1b[27;1;27;0;0;1_"
        );
    }

    #[test]
    fn pasted_text_and_the_mouse_are_sent_as_the_program_asked() {
        let mut modes = Modes::default();
        assert_eq!(paste("a\r\nb\nc", &modes), b"a\rb\rc");
        modes.marked_paste = true;
        assert_eq!(
            paste("a\x1b[201~\nb", &modes),
            b"\x1b[200~a[201~\rb\x1b[201~"
        );
        let send = |click, modes: &Modes| mouse(click, 4, 9, Modifiers::NONE, modes);
        let left = PointerButton::Primary;
        assert_eq!(send(Click::Press(left), &modes), b"\x1b[M %*");
        modes.mouse_text = true;
        for (click, wanted) in [
            (Click::Press(left), "\x1b[<0;5;10M"),
            (Click::Release(PointerButton::Secondary), "\x1b[<2;5;10m"),
            (Click::Move(None), "\x1b[<35;5;10M"),
            (Click::Move(Some(left)), "\x1b[<32;5;10M"),
            (Click::Wheel { up: false }, "\x1b[<65;5;10M"),
        ] {
            assert_eq!(send(click, &modes), wanted.as_bytes());
        }
    }
}
