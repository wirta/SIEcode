// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Draws a terminal and gives its program the keyboard, the mouse and pasted text. Over the whole
//! window it is a terminal like any other. The section in the right panel is for quick commands:
//! there the line typed at the shell's prompt stands in a field of its own (`field`).
mod field;
mod glyphs;
mod keys;
mod rows;

use super::theme;
use crate::platform::pty::Size;
use crate::terminal::screen::{Modes, Mouse, Screen, Shape};
use crate::terminal::{Cell, Color, Style, Terminal};
use egui::{
    self, Color32, Event, FontId, Modifiers, PointerButton, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, Vec2,
    emath::GuiRounding as _,
    pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
pub use field::Field;
use keys::Click;
use rows::Rows;
use std::ops::Range;
use std::sync::atomic::Ordering;

const TEXT: f32 = 16.0;
const LINE: f32 = 18.0;
/// The smallest terminal a program is given.
const SMALLEST: Size = Size {
    columns: 20,
    rows: 3,
};
/// How many lines one step of the wheel moves in a program that knows no wheel.
const WHEEL: usize = 3;
/// Keys that would otherwise move the keyboard to something else in the window.
const EVERY_KEY: egui::EventFilter = egui::EventFilter {
    tab: true,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

/// What the window keeps of a terminal it shows.
#[derive(Default)]
pub struct View {
    selection: Option<Selection>,
    /// The program was last told that it has the keyboard.
    focused: bool,
    /// Take the keyboard when drawn next, as the user just opened the terminal.
    pub take_keyboard: bool,
    /// The mouse button held down in a program that follows the mouse, and where the mouse was.
    pressed: Option<PointerButton>,
    pointed: Option<(usize, usize)>,
    /// Parts of a wheel step that are not a whole one yet.
    wheel: f32,
    /// How many characters of a long line are hidden before the start of the field.
    shift: usize,
}

impl View {
    /// The columns selected on a line of the screen.
    fn selected(&self, screen: &Screen, line: usize) -> Range<usize> {
        let selection = self.selection.as_ref();
        selection.map_or(0..0, |selection| selection.columns(screen.gone() + line))
    }
}

/// A line, counted from the first there ever was, and a place between its columns.
type Place = (usize, usize);

struct Selection {
    from: Place,
    to: Place,
}

impl Selection {
    /// The columns selected on a line.
    fn columns(&self, line: usize) -> Range<usize> {
        let (first, last) = (self.from.min(self.to), self.from.max(self.to));
        if line < first.0 || line > last.0 {
            return 0..0;
        }
        let start = if line == first.0 { first.1 } else { 0 };
        let end = if line == last.0 { last.1 } else { usize::MAX };
        start..end
    }

    fn text(&self, screen: &Screen) -> String {
        let mut text = String::new();
        let (first, last) = (self.from.min(self.to).0, self.from.max(self.to).0);
        for line in first.max(screen.gone())..=last.min(screen.gone() + screen.lines() - 1) {
            let (cells, wrapped) = screen.line(line - screen.gone());
            let Range { start, end } = self.columns(line);
            let end = end.min(cells.len());
            let part: String = cells[start.min(end)..end]
                .iter()
                .map(|cell| cell.character)
                .filter(|character| *character != Cell::NONE)
                .collect();
            if wrapped && line < last {
                text.push_str(&part);
            } else {
                text.push_str(part.trim_end());
                if line < last {
                    text.push('\n');
                }
            }
        }
        text
    }
}

/// Draw the terminal in `rect` and take in what the user does there. With a field, the prompt
/// and what is typed at it are left out of the terminal and shown in the field.
pub fn show(
    ui: &mut Ui,
    rect: Rect,
    field: Option<Field>,
    terminal: &mut Terminal,
    view: &mut View,
) {
    let brush = Brush::new(ui, TEXT, LINE);
    let fits = (rect.size() - vec2(theme::SCROLL_WIDTH.into(), 0.0)) / brush.cell;
    let size = Size {
        columns: (fits.x as u16).max(SMALLEST.columns),
        rows: (fits.y as u16).max(SMALLEST.rows),
    };
    terminal.show(size);
    terminal.watch(!ui.input(|input| input.viewport().minimized.unwrap_or(false)));
    // Exactly the rows' height, so nothing scrolls before there is something to scroll to.
    let rect = Rect::from_min_size(
        rect.min.round_to_pixels(ui.pixels_per_point()),
        vec2(rect.width(), f32::from(size.rows) * brush.cell.y),
    );
    let id = ui.id().with("terminal");
    let response = text_response(ui, rect, id);
    let field = field.map(|field| (text_response(ui, field.rect, id.with("field")), field));
    let over_field = field.as_ref().map(|(over, _)| over);
    let mut pressed = [Some(&response), over_field].into_iter().flatten();
    if pressed.any(Response::is_pointer_button_down_on) || view.take_keyboard {
        response.request_focus();
    }
    view.take_keyboard = false;
    let modes = terminal.state().screen.modes;
    let in_program = terminal.command().is_some();
    // What the user types, and what the program is told besides.
    let mut typed = Vec::new();
    let mut told = Vec::new();
    let has_keyboard = response.has_focus() && ui.input(|input| input.focused);
    if has_keyboard != view.focused {
        view.focused = has_keyboard;
        if modes.focus {
            told.extend(if has_keyboard { b"\x1b[I" } else { b"\x1b[O" });
        }
    }
    if response.has_focus() {
        if !terminal.only_shows() {
            ui.memory_mut(|memory| memory.set_focus_lock_filter(id, EVERY_KEY));
        }
        let key = |key, held| keys::key(key, held, &modes, in_program);
        keyboard(ui, terminal, view, &modes, key, &mut typed);
    }
    if !typed.is_empty() {
        view.selection = None;
        terminal.send(&typed);
    }
    // Shift leaves the mouse to the window in a program that would take it.
    let shift = ui.input(|input| input.modifiers.shift);
    let follows = modes.mouse != Mouse::None && !shift;
    let wheel = wheel(ui, &response, view, &brush, {
        let state = terminal.state();
        follows || state.screen.full_screen()
    });

    let state = terminal.state();
    let screen = &state.screen;
    let at_prompt = field.as_ref().and_then(|_| screen.typed());
    let (lines, filled) = screen.shown(at_prompt.as_ref());
    let rows = Rows::new(screen, lines, size.columns.into());
    let count = match filled {
        0 => rows.count(),
        filled => rows.count().max(rows.before(screen.top()) + filled),
    };
    let mut area = theme::area(ui, rect, "text", theme::column());
    let mut cursor = theme::stick_to_end(&mut area, "text", |ui| {
        let extent = vec2(ui.available_width(), count as f32 * brush.cell.y);
        let (content, _) = ui.allocate_exact_size(extent, Sense::hover());
        let origin = content.min.round_to_pixels(ui.pixels_per_point());
        if !typed.is_empty() {
            let end = Rect::from_min_size(content.left_bottom(), Vec2::ZERO);
            let at_once = egui::style::ScrollAnimation::none();
            ui.scroll_to_rect_animation(end, Some(egui::Align::BOTTOM), at_once);
        }
        let mouse = MousePlaces {
            origin,
            cell: brush.cell,
            screen,
            rows: &rows,
        };
        let pointed = if follows {
            view.selection = None;
            mouse.report(ui, &response, view, &modes, &mut told);
            let pos = ui.input(|input| input.pointer.latest_pos());
            pos.map(|pos| mouse.cell(pos))
        } else {
            mouse.select(ui, &response, view);
            // Past an edge the text scrolls to follow.
            let dragged = response.dragged_by(PointerButton::Primary);
            if let Some(pos) = response.interact_pointer_pos().filter(|_| dragged) {
                ui.scroll_to_rect(Rect::from_center_size(pos, brush.cell), None);
            }
            None
        };
        told.extend(wheel_keys(wheel, pointed, &modes));
        brush.lines(ui, origin, screen, &rows, view);
        // The cursor tells where typed text goes, so it is left out where none does.
        let elsewhere = at_prompt.is_some() || terminal.only_shows();
        let (line, column) = screen.cursor().filter(|_| !elsewhere)?;
        let (row, across) = rows.place(line, column);
        let at = origin + vec2(across as f32, row as f32) * brush.cell;
        let under = screen.line(line).0.get(column).copied();
        brush.cursor(
            ui,
            at,
            under.unwrap_or(Cell::BLANK),
            screen.shape,
            has_keyboard,
        );
        Some(Rect::from_min_size(at, brush.cell))
    });
    let mut moves = Vec::new();
    let mut pasted = response.secondary_clicked() && !follows;
    if let Some((over, field)) = &field {
        let at_prompt = at_prompt.as_ref();
        let place = field.show(ui, view, over, screen, at_prompt, &mut moves);
        cursor = place.or(cursor);
        pasted |= over.secondary_clicked();
    }
    drop(state);
    if let Some(cursor_rect) = cursor.filter(|_| has_keyboard) {
        ui.output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput { rect, cursor_rect });
        });
    }
    if pasted {
        copy_or_paste(ui, terminal, view);
    }
    if !told.is_empty() {
        terminal.tell(&told);
    }
    if !moves.is_empty() {
        terminal.send(&moves);
    }
}

/// A place with text that the mouse selects.
fn text_response(ui: &Ui, rect: Rect, id: egui::Id) -> Response {
    ui.interact(rect, id, theme::drag_select(ui))
        .on_hover_cursor(egui::CursorIcon::Text)
}

/// Take the keys and the text typed while the terminal has the keyboard, so nothing else in the
/// window acts on them. One that only shows its program takes just the copying.
fn keyboard(
    ui: &Ui,
    terminal: &Terminal,
    view: &mut View,
    modes: &Modes,
    in_key: impl Fn(egui::Key, Modifiers) -> Option<Vec<u8>>,
    send: &mut Vec<u8>,
) {
    let (events, held) = ui.input_mut(|input| {
        let mut taken = Vec::new();
        input.events.retain(|event| {
            let ours = match event {
                Event::Copy => true,
                Event::Text(_)
                | Event::Key { .. }
                | Event::Cut
                | Event::Paste(_)
                | Event::Ime(_) => !terminal.only_shows(),
                _ => false,
            };
            if ours {
                taken.push(event.clone());
            }
            !ours
        });
        (taken, input.modifiers)
    });
    // Ctrl+V with something else than text on the clipboard: programs that take images look
    // there themselves when they get the key.
    let pasted = super::PASTE.swap(false, Ordering::Relaxed);
    if pasted && !events.iter().any(|event| matches!(event, Event::Paste(_))) {
        send.push(0x16);
    }
    for event in events {
        match event {
            Event::Text(text) => {
                if held.alt {
                    send.push(0x1b);
                }
                send.extend(text.as_bytes());
            }
            Event::Ime(egui::ImeEvent::Commit(text)) => send.extend(text.as_bytes()),
            Event::Paste(text) => send.extend(keys::paste(&text, modes)),
            // Ctrl+C copies what is selected, and otherwise interrupts the program.
            Event::Copy => match selected(terminal, view) {
                Some(text) => {
                    ui.ctx().copy_text(text);
                    view.selection = None;
                }
                None if !held.shift => send.push(0x03),
                None => {}
            },
            Event::Cut => send.push(0x18),
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => send.extend(in_key(key, modifiers).unwrap_or_default()),
            _ => {}
        }
    }
}

fn selected(terminal: &Terminal, view: &View) -> Option<String> {
    let text = view.selection.as_ref()?.text(&terminal.state().screen);
    Some(text).filter(|text| !text.is_empty())
}

/// The right mouse button copies the selection, or pastes when nothing is selected, as in
/// Windows' own terminal.
fn copy_or_paste(ui: &Ui, terminal: &Terminal, view: &mut View) {
    if let Some(text) = selected(terminal, view) {
        ui.ctx().copy_text(text);
        view.selection = None;
    } else if !terminal.only_shows() {
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
}

/// The whole steps the wheel turned over a program that takes them; up is positive. Otherwise
/// the wheel scrolls the text.
fn wheel(ui: &Ui, response: &Response, view: &mut View, brush: &Brush, taken: bool) -> i32 {
    if !taken || !response.contains_pointer() {
        view.wheel = 0.0;
        return 0;
    }
    view.wheel += ui.input_mut(|input| {
        input.smooth_scroll_delta = Vec2::ZERO;
        input
            .events
            .iter()
            .map(|event| match event {
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    ..
                } => delta.y / (brush.cell.y * WHEEL as f32),
                Event::MouseWheel { delta, .. } => delta.y,
                _ => 0.0,
            })
            .sum::<f32>()
    });
    let steps = view.wheel.trunc();
    view.wheel -= steps;
    steps as i32
}

/// What a program is told when the wheel turns over it: the wheel at the mouse's place, or arrow
/// keys if the program does not follow the mouse.
fn wheel_keys(steps: i32, pointed: Option<(usize, usize)>, modes: &Modes) -> Vec<u8> {
    let up = steps > 0;
    let steps = steps.unsigned_abs() as usize;
    if let Some((column, row)) = pointed {
        let click = Click::Wheel { up };
        return keys::mouse(click, column, row, Modifiers::NONE, modes).repeat(steps);
    }
    let arrow = if up {
        egui::Key::ArrowUp
    } else {
        egui::Key::ArrowDown
    };
    let key = keys::key(arrow, Modifiers::NONE, modes, true).unwrap_or_default();
    key.repeat(steps * WHEEL)
}

/// Where the mouse is in the text.
struct MousePlaces<'a> {
    origin: Pos2,
    cell: Vec2,
    screen: &'a Screen,
    rows: &'a Rows,
}

impl MousePlaces<'_> {
    /// The line, and the column as a fraction, held to the text.
    fn at(&self, pos: Pos2) -> (usize, f32) {
        let at = ((pos - self.origin) / self.cell).max(Vec2::ZERO);
        let (line, column) = self.rows.at(at.y as usize, at.x);
        (line, column.min(self.screen.columns() as f32))
    }

    /// The nearest place between two columns.
    fn between(&self, pos: Pos2) -> Place {
        let (line, column) = self.at(pos);
        (self.screen.gone() + line, column.round() as usize)
    }

    /// The column and row of the screen.
    fn cell(&self, pos: Pos2) -> (usize, usize) {
        let (line, column) = self.at(pos);
        let last = self.screen.columns() - 1;
        (
            (column as usize).min(last),
            line.saturating_sub(self.screen.top()),
        )
    }

    /// Select text: by dragging, a word with two clicks, and a line with three.
    fn select(&self, ui: &Ui, response: &Response, view: &mut View) {
        let lines = self.rows.lines();
        let Some(pos) = response
            .interact_pointer_pos()
            .filter(|_| !lines.is_empty())
        else {
            return;
        };
        if response.triple_clicked() {
            let line = self.at(pos).0;
            let mut last = line;
            while self.screen.length(last).1 && last + 1 < lines.end {
                last += 1;
            }
            let mut first = line;
            while first > lines.start && self.screen.length(first - 1).1 {
                first -= 1;
            }
            let gone = self.screen.gone();
            view.selection = Some(Selection {
                from: (gone + first, 0),
                to: (gone + last, self.screen.columns()),
            });
        } else if response.double_clicked() {
            let (line, column) = self.at(pos);
            let word = word(&self.screen.line(line).0, column as usize);
            let line = self.screen.gone() + line;
            view.selection = Some(Selection {
                from: (line, word.start),
                to: (line, word.end),
            });
        } else if response.drag_started_by(PointerButton::Primary) {
            let from = ui
                .input(|input| input.pointer.press_origin())
                .unwrap_or(pos);
            view.selection = Some(Selection {
                from: self.between(from),
                to: self.between(pos),
            });
        } else if response.dragged_by(PointerButton::Primary) {
            let to = self.between(pos);
            if let Some(selection) = &mut view.selection {
                selection.to = to;
            }
        } else if response.clicked() {
            view.selection = None;
        }
    }

    /// Tell the program what the mouse does.
    fn report(
        &self,
        ui: &Ui,
        response: &Response,
        view: &mut View,
        modes: &Modes,
        send: &mut Vec<u8>,
    ) {
        for event in ui.input(|input| input.events.clone()) {
            let (pos, click, modifiers) = match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers,
                } if response.contains_pointer() => {
                    view.pressed = Some(button);
                    (pos, Click::Press(button), modifiers)
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers,
                } if view.pressed == Some(button) => {
                    view.pressed = None;
                    (pos, Click::Release(button), modifiers)
                }
                Event::PointerMoved(pos) if view.pressed.is_some() || response.hovered() => {
                    (pos, Click::Move(view.pressed), Modifiers::NONE)
                }
                _ => continue,
            };
            let at = self.cell(pos);
            let wanted = match click {
                Click::Move(button) => {
                    let least = if button.is_some() {
                        Mouse::Drags
                    } else {
                        Mouse::All
                    };
                    modes.mouse >= least && view.pointed != Some(at)
                }
                _ => true,
            };
            view.pointed = Some(at);
            if wanted {
                send.extend(keys::mouse(click, at.0, at.1, modifiers, modes));
            }
        }
    }
}

/// The columns of the word at a column: letters and what file names and addresses are made of.
fn word(cells: &[Cell], column: usize) -> Range<usize> {
    let part = |index: usize| {
        cells.get(index).is_some_and(|cell| {
            let character = cell.character;
            character.is_alphanumeric()
                || character == Cell::NONE
                || "_-./\\:~@%+#?&=".contains(character)
        })
    };
    if !part(column) {
        return column..(column + 1).min(cells.len());
    }
    let start = (0..column).rev().take_while(|index| part(*index)).last();
    let end = (column..cells.len())
        .take_while(|index| part(*index))
        .last();
    start.unwrap_or(column)..end.map_or(column, |end| end + 1)
}

/// Draws lines of cells.
struct Brush {
    font: FontId,
    /// The size of a cell, in whole pixels.
    cell: Vec2,
    /// The width of the characters that fit the cells as they are.
    regular: f32,
    /// How far below a cell's top its text starts.
    drop: f32,
}

impl Brush {
    fn new(ui: &Ui, size: f32, line: f32) -> Self {
        let font = theme::font(size);
        let scale = ui.pixels_per_point();
        let (regular, height) =
            ui.fonts(|fonts| (fonts.glyph_width(&font, '0'), fonts.row_height(&font)));
        // Text is laid out with each character's width in whole pixels.
        let cell = vec2(regular, line).round_to_pixels(scale);
        Self {
            drop: ((cell.y - height) / 2.0).round_to_pixels(scale),
            font,
            cell,
            regular,
        }
    }

    /// Whether a character comes from the window's own font, whose characters all have the
    /// cell's width.
    fn is_regular(&self, ui: &Ui, character: char) -> bool {
        character.is_ascii()
            || ui.fonts(|fonts| fonts.glyph_width(&self.font, character)) == self.regular
    }

    /// Those of the lines that can be seen.
    fn lines(&self, ui: &Ui, origin: Pos2, screen: &Screen, rows: &Rows, view: &View) {
        let clip = ui.clip_rect();
        let first = ((clip.top() - origin.y) / self.cell.y).max(0.0) as usize;
        let last = ((clip.bottom() - origin.y) / self.cell.y).ceil().max(0.0) as usize;
        for line in rows.within(first..last) {
            let cells = screen.line(line).0;
            let selected = view.selected(screen, line);
            for (row, column, part) in rows.parts(line, cells.len()) {
                let at = origin + vec2(column as f32, row as f32) * self.cell;
                let within = |place: usize| place.saturating_sub(part.start);
                let selected = within(selected.start)..within(selected.end);
                self.line(ui, at, &cells[part], selected);
            }
        }
    }

    fn line(&self, ui: &Ui, at: Pos2, cells: &[Cell], selected: Range<usize>) {
        let painter = ui.painter();
        let place = |columns: Range<usize>| {
            let left = at.x + columns.start as f32 * self.cell.x;
            let width = columns.len() as f32 * self.cell.x;
            Rect::from_min_size(pos2(left, at.y), vec2(width, self.cell.y))
        };
        let mut start = 0;
        for run in cells.chunk_by(|a, b| ground(a.style) == ground(b.style)) {
            let end = start + run.len();
            if let Some(color) = ground(run[0].style) {
                painter.rect_filled(place(start..end), 0.0, color);
            }
            start = end;
        }
        if !selected.is_empty() {
            let columns = usize::from(u16::MAX).min(cells.len().max(1));
            let selected = selected.start.min(columns)..selected.end.min(columns);
            let color = ui.visuals().selection.bg_fill;
            painter.rect_filled(place(selected), 0.0, color);
        }

        // Characters of the window's font are laid out together, from `from` on.
        let mut job = LayoutJob::default();
        let mut from = 0;
        let flush = |job: &mut LayoutJob, from: usize| {
            if !job.is_empty() {
                let galley = painter.layout_job(std::mem::take(job));
                let place = place(from..from).min + vec2(0.0, self.drop);
                painter.galley(place, galley, Color32::PLACEHOLDER);
            }
        };
        let written = cells.iter().rposition(|cell| !cell.is_empty());
        let mut column = 0;
        let cells = &cells[..written.map_or(0, |last| last + 1)];
        while column < cells.len() {
            let cell = cells[column];
            let same = |other: &&Cell| {
                other.style == cell.style
                    && other.character != Cell::NONE
                    && self.is_regular(ui, other.character)
            };
            let count = cells[column..].iter().take_while(same).count();
            if count > 0 {
                if job.is_empty() {
                    from = column;
                    job.wrap.max_width = f32::INFINITY;
                }
                let run = cells[column..column + count].iter();
                let text: String = run.map(|cell| cell.character).collect();
                job.append(&text, 0.0, self.format(cell.style));
                column += count;
                continue;
            }
            flush(&mut job, from);
            let wide = cells
                .get(column + 1)
                .is_some_and(|next| next.character == Cell::NONE);
            let next = column + 1 + usize::from(wide);
            if cell.character != Cell::NONE {
                self.alone(ui, place(column..next), cell);
            }
            column = next;
        }
        flush(&mut job, from);
    }

    fn format(&self, style: Style) -> TextFormat {
        let color = ink(style);
        let line = |effect: u8| {
            if style.has(effect) {
                Stroke::new(1.0_f32, color)
            } else {
                Stroke::NONE
            }
        };
        TextFormat {
            underline: line(Style::UNDERLINE),
            strikethrough: line(Style::STRIKE),
            italics: style.has(Style::ITALIC),
            ..TextFormat::simple(self.font.clone(), color)
        }
    }

    /// A character that does not come from the window's font, in the middle of its place. Wide
    /// ones reach a little over it, as they would be too small to read otherwise.
    fn alone(&self, ui: &Ui, place: Rect, cell: Cell) {
        let color = ink(cell.style);
        let painter = ui.painter();
        if glyphs::draw(painter, place, cell.character, color) {
            return;
        }
        const REACH: f32 = 1.5;
        let width = ui.fonts(|fonts| fonts.glyph_width(&self.font, cell.character));
        let size = self.font.size * (place.width() * REACH / width).min(1.0);
        // In the first column nothing may reach over the edge, where it would be cut.
        let left = place.center().x - width * size / self.font.size / 2.0;
        let edge = ui.clip_rect().left();
        let left = if place.right() > edge {
            left.max(edge)
        } else {
            left
        };
        painter.text(
            pos2(left, place.center().y),
            egui::Align2::LEFT_CENTER,
            cell.character,
            theme::font(size),
            color,
        );
    }

    fn cursor(&self, ui: &Ui, at: Pos2, cell: Cell, shape: Shape, has_keyboard: bool) {
        const THIN: f32 = theme::LINE;
        let place = Rect::from_min_size(at, self.cell);
        let color = theme::colors().text;
        let painter = ui.painter();
        match shape {
            _ if !has_keyboard => {
                let stroke = Stroke::new(1.0_f32, color);
                painter.rect_stroke(place, 0.0, stroke, StrokeKind::Inside);
            }
            Shape::Block => {
                painter.rect_filled(place, 0.0, color);
                let under = Cell {
                    style: Style {
                        ink: base(),
                        ..Style::default()
                    },
                    ..cell
                };
                self.line(ui, at, &[under], 0..0);
            }
            Shape::Line => {
                let top = pos2(place.left(), place.bottom() - THIN);
                painter.rect_filled(Rect::from_min_max(top, place.max), 0.0, color);
            }
            Shape::Bar => {
                let bar = Rect::from_min_size(at, vec2(THIN, place.height()));
                painter.rect_filled(bar, 0.0, color);
            }
        }
    }
}

/// The window's background, as a terminal's colour.
fn base() -> Color {
    let [r, g, b, _] = theme::colors().base.to_array();
    Color::Rgb(r, g, b)
}

fn ink(style: Style) -> Color32 {
    let colors = theme::colors();
    let bold = style.has(Style::BOLD);
    let own = if bold { colors.text } else { colors.body };
    let back = ground_color(style.ground);
    let front = match style.ink {
        // Bold text in one of the eight colours takes its bright one, as is usual.
        Color::Indexed(index @ 1..8) if bold => color(Color::Indexed(index + 8), own),
        // Black is meant for a coloured ground. On the window's own it would not be seen.
        Color::Indexed(0) if style.ground != Color::Default => colors.base,
        ink => color(ink, own),
    };
    let ink = if style.has(Style::INVERSE) {
        back
    } else {
        front
    };
    if style.has(Style::HIDDEN) {
        Color32::TRANSPARENT
    } else if style.has(Style::DIM) {
        ink.lerp_to_gamma(colors.base, 0.45)
    } else {
        ink
    }
}

/// The colour behind the text, unless it is the terminal's own.
fn ground(style: Style) -> Option<Color32> {
    let colors = theme::colors();
    if style.has(Style::INVERSE) {
        Some(color(style.ink, colors.body))
    } else if style.ground == Color::Default {
        None
    } else {
        Some(ground_color(style.ground))
    }
}

/// The colours that stand out as text are darker as a ground, so text stands out from them.
fn ground_color(ground: Color) -> Color32 {
    let base = theme::colors().base;
    match ground {
        Color::Indexed(1..7 | 9..15) => color(ground, base).lerp_to_gamma(base, 0.45),
        _ => color(ground, base),
    }
}

/// A terminal's colour in the window's theme. The first sixteen take the theme's own.
fn color(color: Color, own: Color32) -> Color32 {
    let colors = theme::colors();
    let index = match color {
        Color::Default => return own,
        Color::Rgb(r, g, b) => return Color32::from_rgb(r, g, b),
        Color::Indexed(index) => index,
    };
    let eight = [
        colors.slate,
        colors.error,
        colors.good,
        colors.warning,
        colors.blue,
        colors.keyword,
        colors.cyan,
        colors.detail,
    ];
    match index {
        0..8 => eight[usize::from(index)],
        8 => colors.dim,
        9..15 => eight[usize::from(index) - 8].lerp_to_gamma(colors.text, 0.35),
        15 => colors.text,
        // A cube with six steps for each of red, green and blue, then greys.
        16..232 => {
            let step = |part: u8| if part == 0 { 0 } else { 55 + part * 40 };
            let index = index - 16;
            Color32::from_rgb(step(index / 36), step(index / 6 % 6), step(index % 6))
        }
        232.. => Color32::from_gray(8 + (index - 232) * 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that crashed can leave the mouse with the terminal, and with a field below it
    /// the terminal has no lines once the screen is cleared.
    #[test]
    fn the_mouse_has_a_place_without_any_lines() {
        let screen = Screen::new(SMALLEST);
        let cell = |lines| {
            let places = MousePlaces {
                origin: Pos2::ZERO,
                cell: vec2(8.0, 18.0),
                screen: &screen,
                rows: &Rows::new(&screen, lines, screen.columns()),
            };
            places.cell(pos2(20.0, 50.0))
        };
        assert_eq!(cell(0), (2, 0));
        assert_eq!(cell(2), (2, 1));
    }
}
