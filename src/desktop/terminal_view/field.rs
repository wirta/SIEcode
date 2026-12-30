// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The field below a terminal in the panel. It shows the line that is typed at the shell's prompt,
//! in one row that moves sideways when the line is long. The shell still edits the line itself, so
//! completing and earlier commands work as in the terminal, and the keyboard has one way to go.
use super::{Brush, MousePlaces, View, keys};
use crate::desktop::theme;
use crate::terminal::Cell;
use crate::terminal::screen::{Screen, Typed};
use egui::{Color32, Key, Modifiers, Rect, Response, Ui, emath::GuiRounding as _, vec2};

const LINE: f32 = 21.0;

pub struct Field {
    pub rect: Rect,
    /// What stands in it while nothing is typed: the folder, or the command that runs.
    pub hint: String,
}

impl Field {
    /// Draw the field and take in what the mouse does there, which can add to the typed keys.
    /// Returns the cursor's place.
    pub(super) fn show(
        &self,
        ui: &mut Ui,
        view: &mut View,
        response: &Response,
        screen: &Screen,
        typed: Option<&Typed>,
        typing: &mut Vec<u8>,
    ) -> Option<Rect> {
        let bright = typed.is_some() && (view.focused || response.hovered());
        ui.painter().add(theme::field_frame(self.rect, bright));
        let inside = self.rect.shrink(theme::FIELD_MARGIN.into());
        let ui = theme::area(ui, inside, "field", theme::row());
        let brush = Brush::new(&ui, theme::FIELD_TEXT, LINE);

        // Places in the row, counted in characters from where the typed text starts.
        let columns = screen.columns();
        let (rows, start) = typed.map_or((0..0, 0), |typed| (typed.rows.clone(), typed.start));
        let along = |line: usize, column: usize| {
            ((line - rows.start) * columns + column).saturating_sub(start)
        };
        let length = rows.clone().next_back().map_or(0, |last| {
            let (cells, _) = screen.line(last);
            let written = cells.iter().rposition(|cell| !cell.is_empty());
            along(last, written.map_or(0, |last| last + 1))
        });
        let cursor = screen.cursor().filter(|_| typed.is_some());
        let at = cursor.map(|(line, column)| along(line, column));
        // The row moves as little as is needed for the cursor to be seen.
        let fits = ((inside.width() / brush.cell.x) as usize).max(1);
        view.shift = view.shift.min((length + 1).saturating_sub(fits));
        if let Some(at) = at {
            view.shift = view.shift.clamp((at + 1).saturating_sub(fits), at);
        }
        let top = inside.center().y - brush.cell.y / 2.0;
        let left = inside.left() - view.shift as f32 * brush.cell.x;
        let origin = egui::pos2(left, top).round_to_pixels(ui.pixels_per_point());
        let place = |along: f32| origin + vec2(along * brush.cell.x, 0.0);

        if typed.is_some() {
            let mouse = MousePlaces {
                origin,
                cell: brush.cell,
                screen,
                lines: rows.clone(),
                in_a_row: Some(start),
            };
            mouse.select(&ui, response, view);
            // A click moves the cursor there, by the keys that the shell knows.
            if let Some(pos) = response
                .interact_pointer_pos()
                .filter(|_| response.clicked())
            {
                let (line, column) = mouse.at(pos);
                let to = along(line, column as usize).min(length);
                let from = at.unwrap_or(to);
                let key = if to < from {
                    Key::ArrowLeft
                } else {
                    Key::ArrowRight
                };
                let cells = rows.clone().flat_map(|row| screen.line(row).0.into_owned());
                let passed = cells.skip(start + to.min(from)).take(to.abs_diff(from));
                let steps = passed.filter(|cell| cell.character != Cell::NONE).count();
                let key = keys::key(key, Modifiers::NONE, &screen.modes, false);
                typing.extend(key.unwrap_or_default().repeat(steps));
            }
        }
        for (index, line) in rows.clone().enumerate() {
            let at = place((index * columns) as f32 - start as f32);
            brush.line(&ui, at, &screen.line(line).0, view.selected(screen, line));
        }
        let mut under = cursor.and_then(|(line, column)| screen.line(line).0.get(column).copied());
        if length == 0 && at.unwrap_or(0) == 0 {
            let (color, width) = (theme::colors().hint, inside.width());
            let hint = if screen.command.is_some() {
                theme::single_line(ui.painter(), &self.hint, theme::FIELD_TEXT, color, width)
            } else {
                theme::path_tail(ui.painter(), &self.hint, theme::FIELD_TEXT, color, width)
            };
            let at = egui::pos2(inside.left(), inside.center().y - hint.size().y / 2.0);
            under = hint.text().chars().next().map(|character| Cell {
                character,
                ..Cell::BLANK
            });
            ui.painter().galley(at, hint, Color32::PLACEHOLDER);
        }
        let at = place(at.filter(|_| view.focused)? as f32);
        let under = under.unwrap_or(Cell::BLANK);
        brush.cursor(&ui, at, under, screen.shape, true);
        Some(Rect::from_min_size(at, brush.cell))
    }
}
