// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The right-hand side: pending changes, activity, the model server and the user's terminals.
use super::theme::{self, Icon, button, pixel};
use super::{Workspace, terminal_view};
use crate::file_review::{self, Decision};
use crate::terminal::Terminal;
use egui::{
    self, Rect, Sense, Stroke, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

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

/// A terminal as the panel shows it: one of the project's, or the model server's.
pub struct Pane {
    pub terminal: Terminal,
    pub open: bool,
    view: terminal_view::View,
}

impl Pane {
    pub fn new(terminal: Terminal) -> Self {
        Self {
            terminal,
            open: false,
            view: terminal_view::View::default(),
        }
    }
}

#[derive(Default)]
pub struct Inspector {
    /// The sections start minimized. Their counters tell when something arrives.
    changes_open: bool,
    activity_open: bool,
    /// The file whose difference fills the window.
    review: Option<String>,
    /// The terminal that fills the window, by its name.
    large: Option<String>,
}

impl Workspace {
    pub(super) fn inspector(&mut self, ui: &mut Ui, rect: Rect) {
        theme::short_rule(ui, rect.left(), rect.top());
        let inner = Rect::from_min_max(
            pos2(rect.left() + theme::INSET, rect.top()),
            pos2(rect.right() - theme::SECTION, theme::sections_bottom(rect)),
        );
        let now = self.now(ui.ctx());
        // The open sections share the height their headings leave. With none open, the
        // terminals sit at the bottom, as ARCHIVE does in the conversation list.
        let view = &self.inspector;
        let servers = usize::from(self.server.is_some());
        let head_of = |sections: usize| (theme::SECTION_HEAD + 1.0) * sections as f32;
        let heads = CHANGES_HEAD + head_of(1 + servers + self.terminals.len());
        let open = [view.changes_open, view.activity_open];
        let panes = self.server.iter().chain(&self.terminals);
        let opened =
            open.iter().filter(|open| **open).count() + panes.filter(|pane| pane.open).count();
        let share = (inner.height() - heads) / opened.max(1) as f32;
        let height = |open: bool| if open { share } else { 0.0 };

        let head = Rect::from_min_size(inner.min, vec2(inner.width(), CHANGES_HEAD));
        let count = self.changes.len().to_string();
        // A clicked sign takes effect after its section is drawn as the panel was laid out.
        let changes_toggled = theme::collapsible_heading(ui, head, "CHANGES", &count, open[0]);
        let mut split = head.bottom() + height(open[0]);
        if open[0] {
            let rect = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), split));
            self.change_list(ui, rect);
        }
        let head = next_head(ui, inner, split);
        // What is going on: the agent's own work counts, its idle state does not.
        let idle = usize::from(self.chat.work.is_none());
        let count = (now.len() - idle).to_string();
        let activity_toggled = theme::collapsible_heading(ui, head, "ACTIVITY", &count, open[1]);
        split = head.bottom() + height(open[1]);
        if open[1] {
            let list = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), split));
            self.activity_list(ui, list, &now);
        }
        self.inspector.changes_open ^= changes_toggled;
        self.inspector.activity_open ^= activity_toggled;
        let terminals = self.terminals.len();
        let panes = self.server.iter_mut().chain(&mut self.terminals);
        for (index, pane) in panes.enumerate() {
            if opened == 0 && index == servers {
                split = inner.bottom() - head_of(terminals);
            }
            let head = next_head(ui, inner, split);
            let count = if pane.terminal.command().is_some() {
                "1"
            } else {
                ""
            };
            let signs = [
                theme::toggle_sign(pane.open),
                (Icon::FullView, "Show over the whole window"),
            ];
            let clicked = ui.push_id(("terminal", index), |ui| {
                theme::section_heading(ui, head, &pane.terminal.name, count, &signs)
            });
            if clicked.inner == Some(1) {
                pane.view.take_keyboard = true;
                self.inspector.large = Some(pane.terminal.name.clone());
            }
            split = head.bottom() + height(pane.open);
            let large = self.inspector.large.as_ref() == Some(&pane.terminal.name);
            if pane.open && !large {
                let rect = Rect::from_min_max(head.left_bottom(), pos2(inner.right(), split));
                let mut ui = theme::area(ui, rect, &pane.terminal.name, theme::column());
                terminal_section(&mut ui, rect, pane);
            }
            if clicked.inner == Some(0) {
                pane.open ^= true;
                pane.view.take_keyboard = pane.open && !pane.terminal.only_shows();
            }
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
            theme::CLOSE,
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

    /// A terminal over the whole window. Escape goes to its program, so only the button closes it,
    /// unless the terminal takes no keys.
    pub(super) fn large_terminal(&mut self, ctx: &egui::Context) {
        let Some(name) = &self.inspector.large else {
            return;
        };
        let mut panes = self.server.iter_mut().chain(&mut self.terminals);
        let pane = panes.find(|pane| &pane.terminal.name == name);
        // It may have been removed, or belong to the project that was open before.
        let Some(Pane { terminal, view, .. }) = pane else {
            self.inspector.large = None;
            return;
        };
        let title = format!("{name}  ·  {}", at_work(terminal));
        let takes_keys = !terminal.only_shows();
        let mut stop = false;
        let closed = theme::full_view(
            ctx,
            "large-terminal",
            "Back to the panel",
            |ui| {
                stop = takes_keys && stop_button(ui, theme::BOX);
                theme::view_title(ui, &title);
            },
            |ui| {
                let rect = ui.available_rect_before_wrap();
                terminal_view::show(ui, rect, None, terminal, view);
            },
        );
        if stop {
            terminal.stop();
        }
        if closed || stop {
            view.take_keyboard = takes_keys;
        }
        if closed {
            self.inspector.large = None;
        }
    }

    /// What happens now in the open conversation; its first row is the agent's state.
    fn now(&self, ctx: &egui::Context) -> Vec<Activity> {
        let working = self
            .chat
            .work
            .as_ref()
            .map(|work| (work.started.elapsed(), self.chat.doing.as_str()));
        if working.is_some() || self.chat.overview.ticking() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        let asking = self
            .chat
            .approval
            .as_ref()
            .map(|approval| approval.title.as_str());
        self.chat.overview.now(working, asking, &self.chat.output)
    }

    /// What happens now and what the conversation has done. Problems are told in the
    /// conversation itself, and the rest of the record is in the debug export.
    fn activity_list(&mut self, ui: &mut Ui, rect: Rect, now: &[Activity]) {
        let mut ui = theme::area(ui, rect, "activity", theme::column());
        let context = self
            .chat
            .context
            .map(|context| (context.tokens, context.budget, context.compactions));
        let totals = self.chat.overview.totals(context, self.changes.len());
        theme::scroll(
            &mut ui,
            "activity",
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                section(ui, "NOW");
                for entry in now {
                    ui.push_id(entry.id, |ui| activity_row(ui, entry));
                }
                section(ui, "THIS CONVERSATION");
                for entry in &totals {
                    ui.push_id(entry.id, |ui| activity_row(ui, entry));
                }
            },
        );
    }
}

/// The rule below a section and the heading of the next one.
fn next_head(ui: &Ui, inner: Rect, split: f32) -> Rect {
    theme::rule(ui, inner, split, theme::colors().edge);
    Rect::from_min_size(
        pos2(inner.left(), split + 1.0),
        vec2(inner.width(), theme::SECTION_HEAD),
    )
}

/// A terminal in its section, and below it the field for the next command. While one runs, the
/// field names it. The button beside it stops what runs. One that takes no keys has neither.
fn terminal_section(ui: &mut Ui, rect: Rect, pane: &mut Pane) {
    const ROW: f32 = theme::BUTTON_HEIGHT;
    if pane.terminal.only_shows() {
        let body = rect.with_max_y(rect.bottom() - theme::GAP);
        terminal_view::show(ui, body, None, &mut pane.terminal, &mut pane.view);
        return;
    }
    let row = Rect::from_min_max(
        pos2(rect.left(), rect.bottom() - ROW - theme::GAP),
        pos2(rect.right(), rect.bottom() - theme::GAP),
    );
    let body = Rect::from_min_max(rect.min, pos2(rect.right(), row.top() - theme::GAP));
    let field = terminal_view::Field {
        rect: row.with_max_x(row.right() - ROW - theme::GAP),
        hint: at_work(&pane.terminal),
    };
    terminal_view::show(ui, body, Some(field), &mut pane.terminal, &mut pane.view);
    let mut row = theme::area(ui, row, "row", theme::row_right());
    if stop_button(&mut row, ROW) {
        pane.terminal.stop();
        pane.view.take_keyboard = true;
    }
}

fn stop_button(ui: &mut Ui, size: f32) -> bool {
    let hint = "End everything that runs here and start the shell again";
    theme::icon_button(ui, Icon::Stop, size, true, hint).clicked()
}

/// What a terminal does: the command that runs, or the folder its shell waits in.
fn at_work(terminal: &Terminal) -> String {
    let waits = || match terminal.only_shows() {
        true => "ended".into(),
        false => terminal.folder().to_string_lossy().replace('\\', "/"),
    };
    terminal.command().unwrap_or_else(waits)
}

/// The height of the CHANGES heading, which stands below the panel's top.
const CHANGES_HEAD: f32 = 73.0;

/// An activity row's text starts this far below the row's top, and the row ends this far
/// below the text.
const ROW_ABOVE: f32 = 11.0;
const ROW_BELOW: f32 = 13.0;

/// The title of a part of the activity list. It ends as far below its text as a row does, so
/// the first row is as far from the title as the rows are from each other.
fn section(ui: &mut Ui, title: &str) {
    ui.add_space(theme::GAP);
    let color = theme::colors().label;
    let galley = theme::single_line(ui.painter(), title, 16.0, color, ui.available_width());
    let size = vec2(ui.available_width(), galley.size().y + ROW_BELOW);
    let (head, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().galley(head.left_top(), galley, color);
}

/// One activity line. A line with content opens and closes on a click, and returns true then.
fn activity_row(ui: &mut Ui, entry: &Activity) {
    let width = ui.available_width();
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
    let size = vec2(width, galley.size().y.max(16.0) + ROW_ABOVE + ROW_BELOW);
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = row.top() + ROW_ABOVE;
    let painter = ui.painter();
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
    theme::rule(ui, row, row.bottom() - theme::LINE, theme::colors().rule);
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
