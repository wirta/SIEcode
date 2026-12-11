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
    /// Unique while SIECode runs.
    pub id: u64,
    pub glyph: &'static str,
    pub text: String,
    /// What the row shows when opened, such as a request's details.
    pub detail: String,
    pub time: String,
    pub level: Level,
}

#[derive(Default)]
pub struct Inspector {
    /// The sections start minimized. Their counters tell when something arrives.
    changes_open: bool,
    activity_open: bool,
    /// Shown only while there is output: the model server's, a command's or a process's.
    output_open: bool,
    /// The process whose output is shown instead of everything.
    process: Option<u64>,
    /// Activity rows opened to show their content.
    expanded: HashSet<u64>,
    /// The file whose difference fills the window.
    review: Option<String>,
}

impl Workspace {
    pub(super) fn inspector(&mut self, ui: &mut Ui, rect: Rect) {
        theme::short_rule(ui, rect.left(), rect.top());
        let inner = Rect::from_min_max(
            pos2(rect.left() + theme::INSET, rect.top()),
            pos2(rect.right() - theme::SECTION, rect.bottom()),
        );
        let processes = self.processes.views(&self.chat.session);
        let outputs = processes.len()
            + [&self.server_output, &self.command_output]
                .iter()
                .filter(|text| !text.is_empty())
                .count();
        let view = &self.inspector;
        // The open sections share the height their headings leave.
        let heads = CHANGES_HEAD + SECTION_HEAD + if outputs > 0 { SECTION_HEAD } else { 0.0 };
        let open = [
            view.changes_open,
            view.activity_open,
            view.output_open && outputs > 0,
        ];
        let share =
            (inner.height() - heads) / open.iter().filter(|open| **open).count().max(1) as f32;
        let height = |open: bool| if open { share } else { 0.0 };

        let head = Rect::from_min_size(inner.min, vec2(inner.width(), CHANGES_HEAD));
        let count = self.changes.len().to_string();
        heading(
            ui,
            head,
            "CHANGES",
            &count,
            &mut self.inspector.changes_open,
        );
        let split = head.bottom() + height(open[0]);
        if open[0] {
            let rect = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), split));
            self.change_list(ui, rect);
        }
        theme::rule(ui, inner, split, theme::colors().edge);
        let head = Rect::from_min_size(
            pos2(inner.left(), split + 1.0),
            vec2(inner.width(), SECTION_HEAD),
        );
        let count = self.activity.len().to_string();
        heading(
            ui,
            head,
            "ACTIVITY",
            &count,
            &mut self.inspector.activity_open,
        );
        let split = head.bottom() + height(open[1]);
        if open[1] {
            let list = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), split));
            self.activity_list(ui, list);
        }
        if outputs == 0 {
            return;
        }
        theme::rule(ui, inner, split, theme::colors().edge);
        let head = Rect::from_min_size(
            pos2(inner.left(), split + 1.0),
            vec2(inner.width(), SECTION_HEAD),
        );
        let count = outputs.to_string();
        heading(ui, head, "OUTPUT", &count, &mut self.inspector.output_open);
        if open[2] {
            let rect = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), inner.bottom()));
            self.output(ui, rect, &processes);
        }
    }

    fn change_list(&mut self, ui: &mut Ui, rect: Rect) {
        let mut decision = None;
        let idle = !self.busy();
        let mut ui = theme::area(ui, rect, "changes", theme::column());
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        ui.horizontal_wrapped(|ui| {
            let ready = idle && !self.changes.is_empty();
            for (icon, label, choice, fill) in [
                (
                    Icon::Plus,
                    "APPROVE ALL",
                    Decision::Approve,
                    theme::colors().accept,
                ),
                (
                    Icon::Minus,
                    "REJECT ALL",
                    Decision::Revert,
                    theme::colors().accent,
                ),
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
                    ui.add(
                        egui::Label::new(pixel(text, 19.0).color(theme::colors().notice)).wrap(),
                    );
                }
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for change in &self.changes {
                    ui.push_id(&change.path, |ui| {
                        let (choice, open) = change_row(ui, change, idle);
                        if let Some(choice) = choice {
                            decision = Some((vec![change.path.clone()], choice));
                        }
                        if open || review_link(ui) {
                            self.inspector.review = Some(change.path.clone());
                        }
                        ui.add_space(12.0);
                        let size = vec2(ui.available_width(), theme::LINE);
                        let (line, _) = ui.allocate_exact_size(size, Sense::hover());
                        ui.painter().rect_filled(line, 0.0, theme::colors().slate);
                    });
                }
            },
        );
        if let Some((paths, choice)) = decision {
            self.choose(ui.ctx(), paths, choice);
        }
    }

    /// A revert is confirmed first; an approval is carried out at once.
    fn choose(&mut self, ctx: &egui::Context, paths: Vec<String>, choice: Decision) {
        if choice == Decision::Revert {
            self.confirm = Some(paths);
        } else {
            self.decide(ctx, paths, choice);
        }
    }

    /// The difference of one pending file over the whole window, with its decisions.
    pub(super) fn review(&mut self, ctx: &egui::Context) {
        let Some(path) = &self.inspector.review else {
            return;
        };
        // A decided file leaves the list, and its view closes with it.
        let Some(change) = self.changes.iter().find(|change| &change.path == path) else {
            self.inspector.review = None;
            return;
        };
        let idle = !self.busy();
        let mut decision = None;
        let closed = theme::full_view(
            ctx,
            "review-diff",
            |ui| {
                // The decisions stand as tall as the close button beside them.
                decision = decisions(ui, change, idle, theme::BOX);
                theme::view_title(ui, &format!("{}  ·  {}", change.path, kind(change)));
            },
            |ui| {
                block(
                    ui,
                    "diff",
                    egui::ScrollArea::both().auto_shrink([false, false]),
                    diff(&change.diff),
                    false,
                );
            },
        );
        if closed {
            self.inspector.review = None;
        }
        if let Some(choice) = decision {
            let paths = vec![change.path.clone()];
            self.choose(ctx, paths, choice);
        }
    }

    fn activity_list(&mut self, ui: &mut Ui, rect: Rect) {
        let mut ui = theme::area(ui, rect, "activity", theme::column());
        let working = self
            .chat
            .work
            .as_ref()
            .map(|work| (work.started.elapsed(), self.chat.doing.as_str()));
        if working.is_some() || self.chat.overview.ticking() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        let asking = self
            .chat
            .approval
            .as_ref()
            .map(|approval| approval.title.as_str());
        let now = self
            .chat
            .overview
            .now(working, asking, &self.command_output);
        let context = self
            .chat
            .context
            .map(|context| (context.tokens, context.budget, context.compactions));
        let totals = self.chat.overview.totals(context, self.changes.len());
        let expanded = &mut self.inspector.expanded;
        let activity = &mut self.activity;
        theme::scroll(
            &mut ui,
            "activity",
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                section(ui, "NOW", |_| {});
                for entry in &now {
                    ui.push_id(entry.id, |ui| activity_row(ui, entry, false));
                }
                section(ui, "THIS CONVERSATION", |_| {});
                for entry in &totals {
                    ui.push_id(entry.id, |ui| activity_row(ui, entry, false));
                }
                // Only the log is cleared; the parts above always show the present.
                section(ui, "LOG", |ui| {
                    if button("CLEAR")
                        .icon(Icon::Minus)
                        .size(DECISION_TEXT)
                        .height(DECISION_HEIGHT)
                        .fill(theme::colors().accent)
                        .enabled(!activity.is_empty())
                        .clicked(ui)
                    {
                        activity.clear();
                        expanded.clear();
                    }
                });
                for entry in activity.iter().rev().take(70) {
                    let open = expanded.contains(&entry.id);
                    let toggled = ui.push_id(entry.id, |ui| activity_row(ui, entry, open));
                    if toggled.inner && !expanded.remove(&entry.id) {
                        expanded.insert(entry.id);
                    }
                }
            },
        );
    }

    /// The output section's body: which process to show, then its output.
    fn output(&mut self, ui: &mut Ui, rect: Rect, processes: &[View]) {
        let mut body = rect;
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
                let color = theme::colors().detail;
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
            let _ = self.processes.stop(&self.chat.session, process.id);
        }
        let size = vec2(row.available_width(), 28.0);
        let (select, response, color) = theme::framed(
            &mut row,
            size,
            true,
            theme::colors().accent,
            "Process output",
        );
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

/// The heights of the CHANGES heading, which stands below the panel's top, and of the
/// headings below it.
const CHANGES_HEAD: f32 = 73.0;
const SECTION_HEAD: f32 = 59.0;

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
        theme::colors().muted,
    );
    let toggle = ui.push_id(title, |ui| {
        theme::bare_icon_button(ui, icon, center, true, hint).clicked()
    });
    if toggle.inner {
        *open = !*open;
    }
}

/// The title of a part of the activity list, as tall as a button, which `add` may put at
/// its right end. The rows below bring their own rules.
fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(theme::GAP);
    let (head, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), DECISION_HEIGHT), Sense::hover());
    let galley = theme::single_line(
        ui.painter(),
        title,
        16.0,
        theme::colors().label,
        head.width(),
    );
    let at = head.left_center() - vec2(0.0, galley.size().y / 2.0);
    ui.painter().galley(at, galley, theme::colors().label);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(head)
            .layout(theme::row_right()),
        add,
    );
}

/// One activity line. A line with content opens and closes on a click, and returns true then.
fn activity_row(ui: &mut Ui, entry: &Activity, open: bool) -> bool {
    let width = ui.available_width();
    let expandable = !entry.detail.is_empty();
    let color = match entry.level {
        Level::Normal => theme::colors().detail,
        Level::Warning => theme::colors().warning,
        Level::Error => theme::colors().error,
    };
    let font = theme::font(16.0);
    // The text starts after the glyph and leaves room for the time only when there is one.
    let time = if entry.time.is_empty() { 0.0 } else { 71.0 };
    let galley = ui
        .painter()
        .layout(entry.text.clone(), font.clone(), color, width - 33.0 - time);
    let size = vec2(width, galley.size().y.max(16.0) + 24.0);
    let sense = if expandable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (row, response) = ui.allocate_exact_size(size, sense);
    let response = if expandable {
        let hint = if open {
            "Hide the content"
        } else {
            "Show the content"
        };
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(hint)
    } else {
        response
    };
    let top = row.top() + 11.0;
    let painter = ui.painter();
    if response.hovered() && expandable || open {
        painter.rect_filled(row, 0.0, theme::colors().hover);
    }
    painter.text(
        pos2(row.left() + 4.0, top),
        egui::Align2::LEFT_TOP,
        entry.glyph,
        font.clone(),
        theme::colors().muted,
    );
    painter.galley(pos2(row.left() + 29.0, top), galley, color);
    painter.text(
        pos2(row.right() - 4.0, top),
        egui::Align2::RIGHT_TOP,
        &entry.time,
        font,
        theme::colors().dim,
    );
    if open {
        let format = TextFormat {
            line_height: Some(22.0),
            ..TextFormat::simple(theme::font(16.0), theme::colors().detail)
        };
        let job = LayoutJob::single_section(entry.detail.clone(), format);
        let area = egui::ScrollArea::vertical()
            .max_height(260.0)
            .auto_shrink([false, true]);
        block(ui, "detail", area, job, true);
        ui.add_space(10.0);
        let (line, _) = ui.allocate_exact_size(vec2(width, theme::LINE), Sense::hover());
        ui.painter().rect_filled(line, 0.0, theme::colors().rule);
    } else {
        theme::rule(ui, row, row.bottom() - theme::LINE, theme::colors().rule);
    }
    response.clicked()
}

/// The approve and reject buttons, for one file and for all of them.
const DECISION_TEXT: f32 = 16.0;
const DECISION_HEIGHT: f32 = 26.0;

fn kind(change: &Change) -> &'static str {
    match change.status {
        "conflict" => "external change",
        "proposed" => "proposed",
        _ => "modified",
    }
}

/// A pending file and its decisions. Returns the decision, and true when the file was
/// clicked to open its difference.
fn change_row(ui: &mut Ui, change: &Change, idle: bool) -> (Option<Decision>, bool) {
    ui.add_space(10.0);
    let text = format!("{}  ·  {}", change.path, kind(change));
    let color = theme::colors().body;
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
    let (mut row, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    // The buttons are added later and so take their own clicks.
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Open the difference");
    if response.hovered() {
        ui.painter()
            .rect_filled(row.expand2(vec2(4.0, 4.0)), 0.0, theme::colors().hover);
    }
    let mut top = row.center().y - galley.size().y / 2.0;
    if stacked {
        top = row.top();
        row = Rect::from_min_max(pos2(row.left(), row.bottom() - 31.0), row.max);
    }
    ui.painter().galley(pos2(row.left(), top), galley, color);
    let mut buttons = theme::area(ui, row, "decide", theme::row_right());
    (
        decisions(&mut buttons, change, idle, DECISION_HEIGHT),
        response.clicked(),
    )
}

/// Revert and approve for one file, laid out from the right.
fn decisions(ui: &mut Ui, change: &Change, idle: bool, height: f32) -> Option<Decision> {
    let mut decision = None;
    ui.spacing_mut().item_spacing.x = 8.0;
    if button("Revert")
        .size(DECISION_TEXT)
        .height(height)
        .fill(theme::colors().accent)
        .enabled(idle && change.status != "conflict")
        .clicked(ui)
    {
        decision = Some(Decision::Revert);
    }
    if button("Approve")
        .size(DECISION_TEXT)
        .height(height)
        .fill(theme::colors().accept)
        .enabled(idle)
        .clicked(ui)
    {
        decision = Some(Decision::Approve);
    }
    decision
}

/// Opens the difference over the whole window, like clicking the file.
fn review_link(ui: &mut Ui) -> bool {
    let text = "> Open diff";
    ui.add(egui::Label::new(pixel(text, 16.0).color(theme::colors().muted)).sense(Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// A difference coloured by its added, removed and header lines.
fn diff(text: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    for line in text.split_inclusive('\n') {
        let color = match line.as_bytes() {
            [b'+', b'+', b'+', ..] | [b'-', b'-', b'-', ..] => theme::colors().notice,
            [b'+', ..] => theme::colors().good,
            [b'-', ..] => theme::colors().error,
            _ => theme::colors().detail,
        };
        let format = TextFormat {
            line_height: Some(22.0),
            ..TextFormat::simple(theme::font(16.0), color)
        };
        job.append(line, 0.0, format);
    }
    job
}

/// Selectable code-like text on the dark background, scrolled within `area`.
fn block(ui: &mut Ui, salt: &str, area: egui::ScrollArea, job: LayoutJob, wrap: bool) {
    egui::Frame::new()
        .fill(theme::colors().diff)
        .stroke(Stroke::new(theme::LINE, theme::colors().slate))
        .inner_margin(10)
        .show(ui, |ui| {
            theme::scroll(ui, salt, area, |ui| {
                let label = egui::Label::new(job)
                    .selectable(true)
                    .sense(theme::drag_select(ui));
                ui.add(if wrap { label.wrap() } else { label.extend() });
                ui.add_space(8.0);
            });
        });
}
