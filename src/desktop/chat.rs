// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The conversation: messages, tool steps and the reply being written.
use super::mascot::{self, Busy};
use super::theme::{self, format, pixel};
use eframe::egui::{
    self, Color32, RichText, Sense, Stroke, Ui,
    text::{LayoutJob, TextFormat},
    vec2,
};
use std::cell::Cell;
use std::sync::LazyLock;

pub enum Body {
    User(String),
    Text(String),
    Step {
        name: String,
        reference: String,
        arguments: String,
        /// The agent's id for the call, which its result names; empty for the local agent.
        call: String,
        /// What the call returned, once it has.
        result: String,
    },
    /// Permission decisions and context compaction, shown on one line.
    Note(String),
    Error(String),
}

pub struct Message {
    pub body: Body,
    time: String,
    open: bool,
    /// Width and height of the last layout, so hidden messages cost nothing.
    size: Cell<(f32, f32)>,
}

impl Message {
    pub fn new(body: Body, time: String) -> Self {
        Self {
            body,
            time,
            open: false,
            size: Cell::default(),
        }
    }

    pub fn time(&self) -> &str {
        &self.time
    }

    fn is_agent(&self) -> bool {
        matches!(self.body, Body::Text(_) | Body::Step { .. })
    }
}

pub fn messages(
    ui: &mut Ui,
    agent: &str,
    messages: &mut [Message],
    live: &str,
    busy: Option<Busy<'_>>,
) {
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    let width = ui.available_width();
    let clip = ui.clip_rect();
    let mut previous_agent = false;
    for (index, message) in messages.iter_mut().enumerate() {
        let is_agent = message.is_agent();
        let starts = is_agent && !previous_agent;
        let ends_group = previous_agent && !is_agent;
        previous_agent = is_agent;
        if ends_group {
            ui.add_space(19.0);
        }
        let (old_width, height) = message.size.get();
        let top = ui.cursor().top();
        if old_width == width && (top > clip.bottom() + 200.0 || top + height < clip.top() - 200.0)
        {
            ui.allocate_space(vec2(width, height));
            continue;
        }
        let shown = ui.push_id(index, |ui| {
            if starts {
                head(ui, agent, "/ AGENT", theme::TEXT);
            }
            show(ui, message);
        });
        message.size.set((width, shown.response.rect.height()));
    }
    if !live.is_empty() {
        if !previous_agent {
            head(ui, agent, "/ AGENT", theme::TEXT);
        }
        markdown(ui, live);
    }
    if let Some(busy) = busy {
        mascot::busy(ui, &busy);
    }
}

fn show(ui: &mut Ui, message: &mut Message) {
    match &message.body {
        Body::User(text) => {
            ui.add_space(4.0);
            head(ui, "YOU", &message.time, theme::TEXT);
            egui::Frame::new()
                .fill(theme::USER)
                .stroke(Stroke::new(theme::LINE, theme::EDGE))
                .inner_margin(egui::Margin::symmetric(13, 11))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let mut job = LayoutJob::default();
                    job.append(text, 0.0, format(23.0, 29.9, theme::BODY));
                    ui.add(egui::Label::new(job).wrap().selectable(true));
                });
            ui.add_space(29.0);
        }
        Body::Text(text) => {
            markdown(ui, text);
            ui.add_space(10.0);
        }
        Body::Step {
            name,
            reference,
            arguments,
            result,
            ..
        } => {
            let shown = Shown { arguments, result };
            if step(ui, name, reference, &message.time, &shown, message.open) {
                message.open = !message.open;
            }
        }
        Body::Note(text) => {
            egui::Frame::new()
                .fill(theme::USER)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let line = text.replace(['\r', '\n'], " ");
                    let label = pixel(line, 16.0).color(theme::DETAIL);
                    ui.add(egui::Label::new(label).truncate());
                });
            ui.add_space(14.0);
        }
        Body::Error(text) => {
            head(ui, "SIECODE", "/ ERROR", theme::ERROR);
            let mut job = LayoutJob::default();
            job.append(text, 0.0, format(23.0, 29.9, theme::BODY));
            ui.add(egui::Label::new(job).wrap().selectable(true));
            ui.add_space(29.0);
        }
    }
}

fn head(ui: &mut Ui, who: &str, detail: &str, color: Color32) {
    let mut job = LayoutJob::default();
    job.append(who, 0.0, TextFormat::simple(theme::font(18.0), color));
    job.append(
        detail,
        7.0,
        TextFormat::simple(theme::font(18.0), theme::DIM),
    );
    ui.add(egui::Label::new(job));
    ui.add_space(9.0);
}

/// What an opened step shows.
struct Shown<'a> {
    arguments: &'a str,
    result: &'a str,
}

fn step(ui: &mut Ui, name: &str, reference: &str, time: &str, shown: &Shown, open: bool) -> bool {
    ui.add_space(6.0);
    let top = ui.cursor().top();
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
    let color = if response.hovered() || response.has_focus() {
        theme::TEXT
    } else {
        theme::DETAIL
    };
    let left = rect.left_center() + vec2(16.0, 0.0);
    let painter = ui.painter();
    let mark = if open { "v" } else { ">" };
    theme::text_at(painter, left, mark, 18.0, color);
    let label = format!("{name}  {}", reference.replace(['\r', '\n'], " "));
    let galley = theme::single_line(painter, &label, 18.0, color, rect.width() - 120.0);
    painter.galley(left + vec2(16.0, -galley.size().y / 2.0), galley, color);
    painter.text(
        rect.right_center(),
        egui::Align2::RIGHT_CENTER,
        time,
        theme::font(18.0),
        theme::DIM,
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, true, &label)
    });
    if open {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            block(ui, 12, |ui| {
                ui.add(
                    egui::Label::new(pixel(shown.arguments, 18.0))
                        .selectable(true)
                        .wrap(),
                );
                if !shown.result.is_empty() {
                    ui.add_space(10.0);
                    ui.label(pixel("RESULT", 16.0).color(theme::DIM));
                    ui.add(
                        egui::Label::new(pixel(shown.result, 18.0))
                            .selectable(true)
                            .wrap(),
                    );
                }
            });
        });
    }
    let line = egui::Rect::from_min_max(
        egui::pos2(rect.left(), top),
        egui::pos2(rect.left() + theme::LINE, ui.cursor().top()),
    );
    ui.painter().rect_filled(line, 0.0, theme::SLATE);
    ui.add_space(12.0);
    response.clicked()
}

fn block(ui: &mut Ui, margin: i8, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme::CODE)
        .stroke(Stroke::new(theme::LINE, theme::EDGE))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

pub fn markdown(ui: &mut Ui, text: &str) {
    let mut lines = text.lines();
    let mut blocks = 0;
    while let Some(line) = lines.next() {
        if line.trim_start().starts_with("```") {
            let code: Vec<_> = lines
                .by_ref()
                .take_while(|line| !line.trim_start().starts_with("```"))
                .collect();
            code_block(ui, blocks, &code.join("\n"));
            blocks += 1;
        } else if let Some((hashes, heading)) = line.split_once(' ')
            && (1..=6).contains(&hashes.len())
            && hashes.bytes().all(|byte| byte == b'#')
        {
            ui.add_space(6.0);
            inline(ui, heading, 0.0, theme::TEXT);
            ui.add_space(6.0);
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            ui.horizontal_top(|ui| {
                ui.add_space(5.0);
                let (dot, _) = ui.allocate_exact_size(vec2(17.0, 29.9), Sense::hover());
                let dot = dot.left_center() + vec2(3.0, 0.0);
                ui.painter().circle_filled(dot, 3.0, theme::BODY);
                inline(ui, item, 0.0, theme::BODY);
            });
            ui.add_space(4.0);
        } else if !line.trim().is_empty() {
            inline(ui, line, 1.0, theme::BODY);
            ui.add_space(8.0);
        }
    }
}

fn inline(ui: &mut Ui, mut input: &str, indent: f32, color: Color32) {
    let plain = format(23.0, 29.9, color);
    let mut job = LayoutJob::default();
    let mut space = indent;
    while !input.is_empty() {
        let span = ["`", "**"]
            .iter()
            .filter_map(|marker| {
                let start = input.find(marker)?;
                let body = start + marker.len();
                let end = input[body..].find(marker)? + body;
                (end > body).then_some((start, body, end, marker))
            })
            .min_by_key(|(start, ..)| *start);
        let Some((start, body, end, marker)) = span else {
            job.append(input, space, plain);
            break;
        };
        if start > 0 {
            job.append(&input[..start], space, plain.clone());
            space = 0.0;
        }
        let mut emphasis = plain.clone();
        if *marker == "`" {
            emphasis.font_id = egui::FontId::monospace(17.5);
        }
        emphasis.color = theme::TEXT;
        job.append(&input[body..end], space, emphasis);
        space = 0.0;
        input = &input[end + marker.len()..];
    }
    ui.add(egui::Label::new(job).wrap().selectable(true));
}

/// The index tells the blocks of one message apart, so each scrolls by itself.
fn code_block(ui: &mut Ui, index: usize, code: &str) {
    ui.add_space(6.0);
    block(ui, 12, |ui| {
        let top = ui.cursor().min;
        let width = ui.available_width();
        theme::scroll(
            ui,
            ("code", index),
            egui::ScrollArea::both()
                .max_height(416.0)
                .min_scrolled_height(416.0)
                .auto_shrink([false, true]),
            |ui| {
                ui.add(egui::Label::new(highlight(code)).selectable(true).extend());
                ui.add_space(8.0);
            },
        );
        let size = vec2(54.0, 34.0);
        let rect =
            egui::Rect::from_min_size(egui::pos2(top.x + width - size.x - 3.0, top.y + 3.0), size);
        let mut corner = theme::area(ui, rect, "copy", theme::row());
        corner.painter().rect_filled(rect, 0.0, theme::CODE);
        if theme::button("Copy").clicked(&mut corner) {
            ui.ctx().copy_text(code.into());
        }
    });
    ui.add_space(10.0);
}

fn highlight(code: &str) -> LayoutJob {
    static TOKENS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#""(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|\b(?:def|class|return|if|else|function|const|let|var|import|from|async|await|for|while|true|false|None|null|fn|pub|struct|enum|impl|match|use|mod|mut)\b"#,
        )
        .expect("valid syntax pattern")
    });
    let style = |color| TextFormat {
        line_height: Some(25.0),
        ..TextFormat::simple(egui::FontId::monospace(17.0), color)
    };
    let mut job = LayoutJob::default();
    let mut last = 0;
    for token in TOKENS.find_iter(code) {
        job.append(&code[last..token.start()], 0.0, style(theme::TEXT));
        let color = if token.as_str().starts_with(['"', '\'']) {
            theme::GOOD
        } else {
            Color32::from_rgb(197, 165, 232)
        };
        job.append(token.as_str(), 0.0, style(color));
        last = token.end();
    }
    job.append(&code[last..], 0.0, style(theme::TEXT));
    job
}

/// Plain command or server output.
pub fn output(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(
        egui::Label::new(RichText::new(text).font(theme::font(16.0)).color(color))
            .selectable(true)
            .wrap(),
    );
}
