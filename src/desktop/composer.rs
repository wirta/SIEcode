// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The prompt field, its attachments and the buttons beside it.
use super::theme::{self, Icon, button, icon_button};
use super::{Provider, Workspace};
use eframe::egui::{
    self, Align2, Color32, Galley, Rect, Sense, Stroke, Ui, pos2, text::LayoutJob, vec2,
};
use std::sync::{Arc, atomic::Ordering};
use std::time::Duration;

/// The starting height, and the lowest one the grip allows.
pub(super) const HEIGHT: f32 = 92.0;
const EDITOR: &str = "prompt-editor";
const ATTACHMENTS: f32 = 46.0;
const LINE_HEIGHT: f32 = 31.2;

impl Workspace {
    pub(super) fn composer_space(&self) -> f32 {
        let attachments = if self.images.is_empty() {
            0.0
        } else {
            ATTACHMENTS
        };
        self.composer_height + attachments + 2.0 * theme::LINE
    }

    pub(super) fn composer(&mut self, ui: &mut Ui, rect: Rect) {
        let ctx = ui.ctx().clone();
        theme::rule(ui, rect, rect.top(), theme::colors().edge);
        theme::rule(ui, rect, rect.bottom() - theme::LINE, theme::colors().edge);
        self.grip(ui, rect);
        let inner = Rect::from_min_size(
            rect.min + vec2(0.0, theme::LINE),
            vec2(rect.width(), self.composer_height),
        );
        // The field is lower than its box, so a click anywhere in the box starts typing.
        let space = ui
            .interact(inner, ui.id().with("composer-space"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::Text);
        if space.clicked() {
            ui.memory_mut(|memory| memory.request_focus(egui::Id::new(EDITOR)));
        }
        let running = self.chat.work.is_some();
        let ready = self.project.is_some()
            && (!self.prompt.trim().is_empty() || !self.images.is_empty())
            && (!running || self.steerable() && self.images.is_empty());
        let mut actions = theme::area(ui, inner, "actions", theme::row_right());
        actions.spacing_mut().item_spacing.x = theme::GAP;
        if running && icon_button(&mut actions, Icon::Stop, 34.0, true, "Stop").clicked() {
            self.cancel();
        }
        let hint = if running {
            "Steer at next tool boundary"
        } else {
            "Send (Enter). Shift+Enter starts a new line"
        };
        let mut submit = icon_button(&mut actions, Icon::Send, 34.0, ready, hint).clicked();
        let local = self.chat.provider == Provider::Local;
        if local && !running && self.chat.unfinished {
            let resume = button("RESUME")
                .show(&mut actions)
                .on_hover_text("Resume interrupted run without replaying commands");
            if resume.clicked() {
                self.run_task(&ctx, None, Vec::new());
            }
        }
        if button("IMAGE")
            .icon(Icon::Plus)
            .compact(rect.width() < 390.0)
            .fill(theme::colors().accent)
            .enabled(self.project.is_some() && !running)
            .show(&mut actions)
            .on_hover_text("Attach an image, or paste one with Ctrl+V")
            .clicked()
        {
            self.attach_images();
        }
        let right = actions.min_rect().left() - theme::GAP;
        let area = Rect::from_min_max(
            pos2(inner.left() + 30.0, inner.top() + 33.5),
            pos2(right, inner.bottom()),
        );
        submit |= self.editor(ui, area) && ready;
        // A paste lands in the prompt, or nowhere when no field has the focus.
        let prompt = ui.memory(|memory| {
            memory
                .focused()
                .is_none_or(|id| id == egui::Id::new(EDITOR))
        });
        // A paste that is not for the prompt may be for a terminal.
        if prompt
            && super::PASTE.swap(false, Ordering::Relaxed)
            && self.project.is_some()
            && !running
        {
            self.paste_images();
        }
        if !self.images.is_empty() {
            let top = rect.bottom() - ATTACHMENTS;
            let row = Rect::from_min_max(pos2(rect.left() + 12.0, top), rect.max);
            self.attachments(ui, row);
        }
        if submit {
            self.send(&ctx);
        }
    }

    fn grip(&mut self, ui: &mut Ui, rect: Rect) {
        let grip = Rect::from_min_size(
            pos2(rect.right() - 30.0, rect.top() - 29.0),
            vec2(30.0, 28.0),
        );
        let response = ui
            .interact(grip, ui.id().with("composer-grip"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .on_hover_text("Drag to resize prompt input");
        if response.dragged() {
            let height = self.composer_height - response.drag_delta().y;
            self.composer_height = height.clamp(HEIGHT, 260.0);
        }
        let stroke = Stroke::new(theme::LINE, theme::colors().edge);
        let corner = grip.right_bottom() - vec2(2.0, 4.0);
        for size in [8.0, 18.0] {
            let ends = [corner - vec2(size, 0.0), corner - vec2(0.0, size)];
            ui.painter().line_segment(ends, stroke);
        }
    }

    /// The prompt field with the prototype's block cursor. Returns true for Enter.
    fn editor(&mut self, ui: &mut Ui, rect: Rect) -> bool {
        let mut child = theme::area(ui, rect, "prompt", theme::column());
        let (submit, top) = theme::scroll(
            &mut child,
            "prompt",
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                let width = ui.available_width() - 8.0;
                ui.visuals_mut().text_cursor.stroke = Stroke::NONE;
                let id = egui::Id::new(EDITOR);
                // Enter sends and Shift+Enter starts a new line. The field adds the line itself,
                // so only the Enter presses without Shift are taken from it.
                let submit = ui.memory(|memory| memory.has_focus(id))
                    && ui.input_mut(|input| {
                        let before = input.events.len();
                        input.events.retain(|event| {
                            !matches!(
                                event,
                                egui::Event::Key {
                                    key: egui::Key::Enter,
                                    pressed: true,
                                    modifiers,
                                    ..
                                } if !modifiers.shift
                            )
                        });
                        input.events.len() < before
                    });
                let output = egui::TextEdit::multiline(&mut self.prompt)
                    .id(id)
                    .frame(false)
                    .margin(egui::Margin::ZERO)
                    .desired_width(width)
                    .desired_rows(1)
                    .layouter(&mut |ui, text, width| {
                        layout(ui, text, 0.0, theme::colors().text, width, usize::MAX)
                    })
                    .show(ui);
                if self.prompt.is_empty() {
                    let hint = "Ask SIECode to implement, investigate, or refactor...";
                    let galley = layout(ui, hint, 18.0, theme::colors().hint, width, 1);
                    ui.painter()
                        .galley(output.galley_pos, galley, theme::colors().hint);
                }
                self.block_cursor(ui, &output);
                (submit, output.galley_pos.y)
            },
        );
        let sign = layout(ui, ">", 0.0, theme::colors().text, 20.0, 1);
        let beside = Rect::from_min_max(pos2(rect.left() - 30.0, rect.top()), rect.left_bottom());
        ui.painter().with_clip_rect(beside).galley(
            pos2(rect.left() - 22.0, top),
            sign,
            theme::colors().text,
        );
        submit
    }

    fn block_cursor(&self, ui: &Ui, output: &egui::text_edit::TextEditOutput) {
        const HALF: f64 = 0.525;
        let focused = output.response.has_focus();
        let cursor = match output.cursor_range {
            Some(range) if focused && range.is_empty() => range.primary,
            None | Some(_) if !focused && self.prompt.is_empty() => output.galley.begin(),
            _ => return,
        };
        if focused {
            let phase = ui.input(|input| input.time) % (2.0 * HALF);
            let wait = Duration::from_secs_f64(HALF - phase % HALF);
            theme::animate(ui.ctx(), wait);
            if phase >= HALF {
                return;
            }
        }
        let place = output.galley.pos_from_cursor(&cursor);
        let at = output.galley_pos + vec2(place.left(), place.center().y - 12.0);
        let block = Rect::from_min_size(at, vec2(8.0, 18.0));
        ui.painter().rect_filled(block, 0.0, theme::colors().text);
        if let Some(next) = self.prompt.chars().nth(cursor.ccursor.index)
            && !next.is_control()
        {
            ui.painter().text(
                pos2(block.left(), output.galley_pos.y + place.center().y),
                Align2::LEFT_CENTER,
                next,
                theme::font(24.0),
                theme::colors().base,
            );
        }
    }

    fn attachments(&mut self, ui: &mut Ui, rect: Rect) {
        let mut remove = None;
        let mut child = theme::area(ui, rect, "attachments", theme::row());
        for (index, path) in self.images.iter().enumerate() {
            let name = path.file_name().unwrap_or(path.as_os_str());
            let name: String = name.to_string_lossy().chars().take(28).collect();
            let chip = button(&format!("{name} ×")).height(30.0).show(&mut child);
            if chip.on_hover_text("Remove attachment").clicked() {
                remove = Some(index);
            }
        }
        if let Some(index) = remove {
            self.images.remove(index);
        }
    }
}

/// Text of the prompt row. The sign, the placeholder and the input share it, and with it
/// one baseline.
fn layout(
    ui: &Ui,
    text: &str,
    indent: f32,
    color: Color32,
    width: f32,
    rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.append(text, indent, theme::format(24.0, LINE_HEIGHT, color));
    job.wrap.max_width = width;
    job.wrap.max_rows = rows;
    ui.painter().layout_job(job)
}
