// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The right-hand side: pending changes, activity and raw output.
use super::theme::{self, Icon, button, pixel};
use super::{Workspace, chat};
use crate::file_review::{self, Decision};
use crate::processes::View;
use eframe::egui::{
    self, Rect, Sense, Stroke, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
use std::collections::HashSet;

pub struct Change {
    pub path: String,
    pub status: &'static str,
    pub diff: String,
}

/// Pending files with their differences, read outside the UI thread.
pub fn changes(project: &std::path::Path) -> Result<Vec<Change>, String> {
    Ok(file_review::pending_files(project)?
        .into_iter()
        .map(|file| {
            let mut diff = file_review::preview(project, &file.path).unwrap_or_else(|error| error);
            if diff.len() > 100_000 {
                diff.truncate(diff.floor_char_boundary(100_000));
                diff.push_str("\n… difference shortened");
            }
            Change {
                path: file.path,
                status: file.status,
                diff,
            }
        })
        .collect())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Normal,
    Warning,
    Error,
}

pub struct Activity {
    pub glyph: &'static str,
    pub text: String,
    pub time: String,
    pub level: Level,
}

#[derive(Default)]
pub struct Inspector {
    /// Both sections start minimized. Their counters tell when something arrives.
    changes_open: bool,
    activity_open: bool,
    /// The process whose output is shown instead of everything.
    process: Option<u64>,
    open: HashSet<String>,
}

impl Workspace {
    pub(super) fn inspector(&mut self, ui: &mut Ui, rect: Rect) {
        theme::short_rule(ui, rect.left(), rect.top());
        let inner = Rect::from_min_max(
            pos2(rect.left() + theme::INSET, rect.top()),
            pos2(rect.right() - theme::SECTION, rect.bottom()),
        );
        let head = Rect::from_min_size(inner.min, vec2(inner.width(), 73.0));
        let count = self.changes.len().to_string();
        let view = &mut self.inspector;
        heading(ui, head, "CHANGES", &count, &mut view.changes_open);
        let body = inner.bottom() - head.bottom();
        let changes = match (view.changes_open, view.activity_open) {
            (false, _) => 0.0,
            (true, false) => body - 60.0,
            (true, true) => body / 2.0,
        };
        let split = head.bottom() + changes;
        if changes > 0.0 {
            let rect = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), split));
            self.change_list(ui, rect);
        }
        theme::rule(ui, inner, split, theme::EDGE);
        let head = Rect::from_min_size(pos2(inner.left(), split + 1.0), vec2(inner.width(), 59.0));
        let count = self.activity.len().to_string();
        let open = &mut self.inspector.activity_open;
        heading(ui, head, "ACTIVITY", &count, open);
        if !*open {
            return;
        }
        let processes = self.processes.views(&self.session);
        let silent =
            processes.is_empty() && self.server_output.is_empty() && self.command_output.is_empty();
        let terminal = if silent {
            0.0
        } else {
            ((inner.bottom() - split) * 0.4).max(105.0)
        };
        let top = (inner.bottom() - terminal).max(head.bottom());
        let list = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), top));
        self.activity_list(ui, list);
        if !silent {
            let output = Rect::from_min_max(pos2(inner.left(), top), inner.right_bottom());
            self.output(ui, output, &processes);
        }
    }

    fn change_list(&mut self, ui: &mut Ui, rect: Rect) {
        let mut decision = None;
        let idle = self.work.is_none();
        let mut ui = theme::area(ui, rect, "changes", theme::column());
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        ui.horizontal_wrapped(|ui| {
            let ready = idle && !self.changes.is_empty();
            for (icon, label, choice, fill) in [
                (Icon::Plus, "APPROVE ALL", Decision::Approve, theme::ACCEPT),
                (Icon::Minus, "REJECT ALL", Decision::Revert, theme::ACCENT),
            ] {
                if button(label)
                    .icon(icon)
                    .size(DECISION_TEXT)
                    .height(DECISION_HEIGHT)
                    .fill(fill)
                    .enabled(ready)
                    .clicked(ui)
                {
                    let paths = self.changes.iter().map(|change| change.path.clone());
                    decision = Some((paths.collect::<Vec<_>>(), choice));
                }
            }
        });
        ui.add_space(5.0);
        theme::scroll(
            &mut ui,
            "changes",
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                if self.changes.is_empty() {
                    ui.add_space(13.0);
                    let text = "No pending changes. Agent edits are live.";
                    ui.add(egui::Label::new(pixel(text, 19.0).color(theme::NOTICE)).wrap());
                }
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for change in &self.changes {
                    ui.push_id(&change.path, |ui| {
                        if let Some(choice) = change_row(ui, change, idle) {
                            decision = Some((vec![change.path.clone()], choice));
                        }
                        let open = self.inspector.open.contains(&change.path);
                        if review_toggle(ui, open) {
                            if open {
                                self.inspector.open.remove(&change.path);
                            } else {
                                self.inspector.open.insert(change.path.clone());
                            }
                        }
                        if open {
                            ui.add_space(10.0);
                            diff(ui, &change.diff);
                        }
                        ui.add_space(12.0);
                        let size = vec2(ui.available_width(), theme::LINE);
                        let (line, _) = ui.allocate_exact_size(size, Sense::hover());
                        ui.painter().rect_filled(line, 0.0, theme::SLATE);
                    });
                }
            },
        );
        if let Some((paths, choice)) = decision {
            if choice == Decision::Revert {
                self.confirm = Some(paths);
            } else {
                self.decide(ui.ctx(), paths, choice);
            }
        }
    }

    fn activity_list(&self, ui: &mut Ui, rect: Rect) {
        let mut ui = theme::area(ui, rect, "activity", theme::column());
        theme::scroll(
            &mut ui,
            "activity",
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.add_space(3.0);
                for entry in self.activity.iter().rev().take(70) {
                    activity_row(ui, entry);
                }
            },
        );
    }

    fn output(&mut self, ui: &mut Ui, rect: Rect, processes: &[View]) {
        theme::rule(ui, rect, rect.top(), theme::EDGE);
        let start = rect.min + vec2(0.0, theme::LINE);
        let head = Rect::from_min_size(start, vec2(rect.width(), 29.0));
        let title = ">_  MODEL SERVER / COMMAND OUTPUT";
        let galley = theme::single_line(ui.painter(), title, 16.0, theme::LABEL, head.width());
        let at = head.left_center() - vec2(0.0, galley.size().y / 2.0);
        ui.painter().galley(at, galley, theme::LABEL);
        theme::rule(ui, head, head.bottom() - theme::LINE, theme::SLATE);
        let mut body = Rect::from_min_max(head.left_bottom() + vec2(0.0, 7.0), rect.max);
        let mut shown = None;
        if !processes.is_empty() {
            let row = Rect::from_min_size(body.min, vec2(body.width(), 30.0));
            body.min.y = row.bottom() + 7.0;
            shown = self.process_row(ui, row, processes);
            if processes.iter().any(|process| process.running) {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
        let mut ui = theme::area(ui, body, "output", theme::column());
        theme::scroll(
            &mut ui,
            "output",
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true),
            |ui| {
                let color = theme::DETAIL;
                if let Some(process) = shown {
                    chat::output(ui, process.output.trim_end(), color);
                    return;
                }
                for text in [&self.server_output, &self.command_output] {
                    if !text.is_empty() {
                        chat::output(ui, text.trim_end(), color);
                    }
                }
            },
        );
    }
}

impl Workspace {
    /// Choose whose output is shown, and stop a running process.
    fn process_row<'a>(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        processes: &'a [View],
    ) -> Option<&'a View> {
        let mut row = theme::area(ui, rect, "process", theme::row_right());
        row.spacing_mut().item_spacing.x = 8.0;
        let chosen = self.inspector.process;
        let shown = processes.iter().find(|process| Some(process.id) == chosen);
        let running = shown.is_some_and(|process| process.running);
        if button("Stop")
            .size(16.0)
            .height(28.0)
            .enabled(running)
            .clicked(&mut row)
            && let Some(process) = shown
        {
            let _ = self.processes.stop(&self.session, process.id);
        }
        let size = vec2(row.available_width(), 28.0);
        let (select, response, color) =
            theme::framed(&mut row, size, true, theme::ACCENT, "Process output");
        let label = shown.map_or("Model server / all commands", |process| &process.label);
        let galley = theme::single_line(row.painter(), label, 16.0, color, select.width() - 34.0);
        let top = select.center().y - galley.size().y / 2.0;
        row.painter()
            .galley(pos2(select.left() + 8.0, top), galley, color);
        theme::chevron(&row, select, color);
        let popup = row.make_persistent_id("process-popup");
        if response.clicked() {
            row.memory_mut(|memory| memory.toggle_popup(popup));
        }
        egui::popup_below_widget(
            &row,
            popup,
            &response,
            egui::PopupCloseBehavior::CloseOnClick,
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if theme::option(ui, "Model server / all commands", shown.is_none()) {
                    self.inspector.process = None;
                }
                for process in processes {
                    if theme::option(ui, &process.label, Some(process.id) == chosen) {
                        self.inspector.process = Some(process.id);
                    }
                }
            },
        );
        shown
    }
}

fn heading(ui: &mut Ui, rect: Rect, title: &str, count: &str, open: &mut bool) {
    let rect = rect.translate(vec2(0.0, 1.0));
    theme::heading(ui, rect, title);
    let (icon, hint) = if *open {
        (Icon::Minus, "Collapse")
    } else {
        (Icon::Plus, "Expand")
    };
    // The minus, the wider sign, ends where the panel's content ends.
    let center = pos2(rect.right() - 7.0, rect.center().y);
    // Counted from the button, so the headings' lengths do not move the numbers.
    ui.painter().text(
        pos2(center.x - theme::BOX / 2.0 - 8.0, center.y),
        egui::Align2::RIGHT_CENTER,
        count,
        theme::font(19.0),
        theme::MUTED,
    );
    let toggle = ui.push_id(title, |ui| {
        theme::bare_icon_button(ui, icon, center, true, hint).clicked()
    });
    if toggle.inner {
        *open = !*open;
    }
}

fn activity_row(ui: &mut Ui, entry: &Activity) {
    let width = ui.available_width();
    let color = match entry.level {
        Level::Normal => theme::DETAIL,
        Level::Warning => theme::WARNING,
        Level::Error => theme::ERROR,
    };
    let font = theme::font(16.0);
    let galley = ui
        .painter()
        .layout(entry.text.clone(), font.clone(), color, width - 100.0);
    let size = vec2(width, galley.size().y.max(16.0) + 24.0);
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = row.top() + 11.0;
    let painter = ui.painter();
    painter.text(
        pos2(row.left() + 4.0, top),
        egui::Align2::LEFT_TOP,
        entry.glyph,
        font.clone(),
        theme::MUTED,
    );
    painter.galley(pos2(row.left() + 29.0, top), galley, color);
    painter.text(
        pos2(row.right() - 4.0, top),
        egui::Align2::RIGHT_TOP,
        &entry.time,
        font,
        theme::DIM,
    );
    theme::rule(ui, row, row.bottom() - theme::LINE, theme::RULE);
}

/// The approve and reject buttons, for one file and for all of them.
const DECISION_TEXT: f32 = 16.0;
const DECISION_HEIGHT: f32 = 26.0;

fn change_row(ui: &mut Ui, change: &Change, idle: bool) -> Option<Decision> {
    let mut decision = None;
    ui.add_space(10.0);
    let kind = match change.status {
        "conflict" => "external change",
        "proposed" => "proposed",
        _ => "modified",
    };
    let text = format!("{}  ·  {kind}", change.path);
    let color = theme::BODY;
    let width = ui.available_width();
    let galley = ui.painter().layout(
        text,
        theme::font(16.0),
        color,
        if width < 250.0 { width } else { width - 147.0 },
    );
    // A narrow inspector puts the buttons below the name.
    let stacked = width < 250.0;
    let height = if stacked {
        galley.size().y + 35.0
    } else {
        galley.size().y.max(32.0)
    };
    let (mut row, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let mut top = row.center().y - galley.size().y / 2.0;
    if stacked {
        top = row.top();
        row = Rect::from_min_max(pos2(row.left(), row.bottom() - 31.0), row.max);
    }
    ui.painter().galley(pos2(row.left(), top), galley, color);
    let mut buttons = theme::area(ui, row, "decide", theme::row_right());
    buttons.spacing_mut().item_spacing.x = 8.0;
    if button("Revert")
        .size(DECISION_TEXT)
        .height(DECISION_HEIGHT)
        .fill(theme::ACCENT)
        .enabled(idle && change.status != "conflict")
        .clicked(&mut buttons)
    {
        decision = Some(Decision::Revert);
    }
    if button("Approve")
        .size(DECISION_TEXT)
        .height(DECISION_HEIGHT)
        .fill(theme::ACCEPT)
        .enabled(idle)
        .clicked(&mut buttons)
    {
        decision = Some(Decision::Approve);
    }
    decision
}

fn review_toggle(ui: &mut Ui, open: bool) -> bool {
    let text = if open { "v Hide diff" } else { "> Review diff" };
    ui.add(egui::Label::new(pixel(text, 16.0).color(theme::MUTED)).sense(Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn diff(ui: &mut Ui, text: &str) {
    let mut job = LayoutJob::default();
    for line in text.split_inclusive('\n') {
        let color = match line.as_bytes() {
            [b'+', b'+', b'+', ..] | [b'-', b'-', b'-', ..] => theme::NOTICE,
            [b'+', ..] => theme::GOOD,
            [b'-', ..] => theme::ERROR,
            _ => theme::DETAIL,
        };
        let format = TextFormat {
            line_height: Some(22.0),
            ..TextFormat::simple(theme::font(16.0), color)
        };
        job.append(line, 0.0, format);
    }
    egui::Frame::new()
        .fill(theme::DIFF)
        .stroke(Stroke::new(theme::LINE, theme::SLATE))
        .inner_margin(10)
        .show(ui, |ui| {
            theme::scroll(
                ui,
                "diff",
                egui::ScrollArea::both()
                    .max_height(300.0)
                    .min_scrolled_height(300.0)
                    .auto_shrink([false, true]),
                |ui| {
                    ui.add(egui::Label::new(job).selectable(true).extend());
                    ui.add_space(8.0);
                },
            );
        });
}
