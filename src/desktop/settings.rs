// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The settings popover above the footer.
use super::chat;
use super::theme::{self, button, pixel};
use crate::model_settings::ModelSettings;
use eframe::egui::{self, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::path::PathBuf;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    General,
    Model,
    Memory,
    Permissions,
}

#[derive(Default)]
pub(super) struct Settings {
    page: Page,
    pub model: ModelSettings,
    pub archive: String,
    /// The rules saved for the open project, as `permissions` stores them.
    pub rules: Vec<String>,
    query: String,
}

pub(super) enum Action {
    Save,
    Import,
    Start,
    Stop,
    Terminal,
    Search(String),
    SearchSource(String),
    RebuildSource,
    ForgetRule(String),
}

/// What the buttons may do right now.
pub(super) struct Available {
    pub idle: bool,
    pub project: bool,
    pub start: bool,
    pub stop: bool,
}

impl Settings {
    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        open: &mut bool,
        left: f32,
        available: &Available,
    ) -> Option<Action> {
        let screen = ctx.screen_rect();
        let size = vec2(
            (screen.width() - left - 37.0).min(680.0),
            screen.height() * 0.75,
        );
        let rect = Rect::from_min_size(pos2(left, screen.bottom() - 68.0 - size.y), size);
        let mut action = None;
        egui::Area::new(egui::Id::new("settings"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ctx, |ui| {
                ui.allocate_rect(rect, Sense::click());
                let stroke = Stroke::new(theme::LINE, theme::TEXT);
                ui.painter()
                    .rect(rect, 0.0, theme::CARD, stroke, StrokeKind::Inside);
                let inner = rect.shrink(theme::LINE);
                let nav = Rect::from_min_size(inner.min, vec2(148.0, inner.height()));
                self.navigation(ui, nav);
                let content = Rect::from_min_max(
                    pos2(nav.right() + 18.0, inner.top()),
                    inner.max - vec2(6.0, 0.0),
                );
                let mut ui = theme::area(ui, content, "settings-page", theme::column());
                theme::scroll(
                    &mut ui,
                    self.page as u8,
                    egui::ScrollArea::vertical().auto_shrink([false, false]),
                    |ui| {
                        ui.set_width(content.width() - 14.0);
                        ui.spacing_mut().item_spacing = vec2(7.0, 6.0);
                        ui.add_space(24.0);
                        action = match self.page {
                            Page::General => self.general(ui, available),
                            Page::Model => self.model(ui, available),
                            Page::Memory => self.memory(ui, available),
                            Page::Permissions => self.permissions(ui, available),
                        };
                        ui.add_space(20.0);
                    },
                );
            });
        let outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input.pointer.interact_pos().is_some_and(|at| {
                    // The footer toggles the popover itself.
                    !rect.contains(at) && at.y < screen.bottom() - 60.0
                })
        });
        if outside || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            *open = false;
        }
        action
    }

    fn navigation(&mut self, ui: &mut Ui, rect: Rect) {
        let line = Rect::from_min_size(rect.right_top(), vec2(theme::LINE, rect.height()));
        ui.painter().rect_filled(line, 0.0, theme::EDGE);
        let mut ui = theme::area(ui, rect.shrink(10.0), "settings-nav", theme::column());
        ui.spacing_mut().item_spacing.y = 0.0;
        for (page, label) in [
            (Page::General, "GENERAL"),
            (Page::Model, "MODEL"),
            (Page::Memory, "MEMORY"),
            (Page::Permissions, "PERMISSIONS"),
        ] {
            let active = self.page == page;
            let size = vec2(ui.available_width(), 38.0);
            let (row, response) = ui.allocate_exact_size(size, Sense::click());
            if active {
                let stroke = Stroke::new(theme::LINE, theme::TEXT);
                ui.painter()
                    .rect(row, 0.0, theme::PRIMARY, stroke, StrokeKind::Inside);
            } else if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(row, 0.0, theme::HOVER);
            }
            let color = if active { theme::TEXT } else { theme::MUTED };
            let at = row.left_center() + vec2(10.0, 0.0);
            theme::text_at(ui.painter(), at, label, 22.0, color);
            let kind = egui::WidgetType::SelectableLabel;
            response.widget_info(|| egui::WidgetInfo::selected(kind, true, active, label));
            if response.clicked() {
                self.page = page;
            }
        }
    }

    fn general(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "AGENT");
        ui.add_enabled_ui(available.idle, |ui| {
            let model = &mut self.model;
            number(ui, "Step limit (0 = automatic)", &mut model.step_limit);
            check(ui, &mut model.auto_start, "Auto start local llama-server");
        });
        notice(
            ui,
            "Codex and Claude Code use their own installed and signed-in clients. Choose them beside SETTINGS.",
        );
        let mut action = save(ui, available);
        ui.horizontal_wrapped(|ui| {
            if button("Import prototype settings")
                .enabled(available.idle)
                .clicked(ui)
            {
                action = Some(Action::Import);
            }
            if button("Open agent terminal")
                .enabled(available.idle && available.project)
                .clicked(ui)
            {
                action = Some(Action::Terminal);
            }
        });
        action
    }

    fn model(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "INFERENCE");
        ui.add_enabled_ui(available.idle, |ui| {
            let model = &mut self.model;
            number(
                ui,
                "Endpoint port (http://127.0.0.1:port/v1)",
                &mut model.port,
            );
            text(
                ui,
                "Model alias",
                &mut model.alias,
                "Discover automatically",
            );
            path(
                ui,
                "llama-server executable (TurboQuant build)",
                &mut model.executable,
                r"D:\Apps\turboquant\llama-server.exe",
            );
            path(
                ui,
                "Local GGUF model",
                &mut model.model_file,
                "Leave empty to use Hugging Face",
            );
            text(
                ui,
                "Hugging Face model",
                &mut model.hf_model,
                "owner/repository:quant",
            );
            path(
                ui,
                "Multimodal projector (.gguf, enables vision)",
                &mut model.projector,
                "Path to compatible mmproj GGUF",
            );
            number(ui, "Server context tokens", &mut model.server_context);
            number(
                ui,
                "Active prompt budget (approximate tokens)",
                &mut model.prompt_budget,
            );
            number(ui, "Max generation tokens", &mut model.max_tokens);
            number(
                ui,
                "Compaction threshold (50–95 %)",
                &mut model.compact_percent,
            );
            let mut temperature = model.temperature.unwrap_or(0.6);
            number(ui, "Temperature", &mut temperature);
            if model.temperature != Some(temperature) {
                model.temperature = Some(temperature);
            }
        });
        notice(
            ui,
            "Restart the model server after changing its settings. Images are sent only to the local endpoint.",
        );
        let mut action = save(ui, available);
        ui.horizontal_wrapped(|ui| {
            if button("Start model").enabled(available.start).clicked(ui) {
                action = Some(Action::Start);
            }
            if button("Stop model").enabled(available.stop).clicked(ui) {
                action = Some(Action::Stop);
            }
        });
        action
    }

    fn memory(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        let mut action = None;
        title(ui, "PROJECT KNOWLEDGE");
        notice(
            ui,
            "Search source and archived conversations. Memories are not claims of verified correctness.",
        );
        text(
            ui,
            "Find symbols, decisions, events",
            &mut self.query,
            "e.g. authentication, parser…",
        );
        let ready = available.idle && available.project;
        let search = ready && !self.query.trim().is_empty();
        ui.horizontal_wrapped(|ui| {
            if button("Search memory")
                .fill(theme::PRIMARY)
                .enabled(search)
                .clicked(ui)
            {
                action = Some(Action::Search(self.query.clone()));
            }
            if button("Search source").enabled(search).clicked(ui) {
                action = Some(Action::SearchSource(self.query.clone()));
            }
            if button("Index project").enabled(ready).clicked(ui) {
                action = Some(Action::RebuildSource);
            }
        });
        ui.add_space(8.0);
        chat::output(ui, &self.archive, theme::DETAIL);
        action
    }

    fn permissions(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "PERMISSIONS");
        check(
            ui,
            &mut self.model.commands,
            "Let the local agent ask to run commands",
        );
        notice(
            ui,
            "When off, the local agent's commands are blocked without asking.",
        );
        notice(
            ui,
            "A request can be allowed once, always in this project, or together with everything else in the conversation until you switch conversations or close SIECode.",
        );
        notice(
            ui,
            "Edits are live and backed up for review. Host commands are not sandboxed and their changes are not backed up; allow only commands you trust.",
        );
        let mut action = save(ui, available);
        ui.add_space(22.0);
        title(ui, "ALWAYS ALLOWED IN THIS PROJECT");
        if self.rules.is_empty() {
            notice(
                ui,
                "Nothing yet. Choose Always allow in a permission request to add a rule here.",
            );
        }
        for rule in &self.rules {
            ui.horizontal(|ui| {
                if button("Remove").enabled(available.idle).clicked(ui) {
                    action = Some(Action::ForgetRule(rule.clone()));
                }
                let text = crate::permissions::describe(rule);
                ui.add(egui::Label::new(pixel(&text, 19.0)).truncate());
            });
        }
        action
    }
}

fn save(ui: &mut Ui, available: &Available) -> Option<Action> {
    ui.add_space(11.0);
    button("Save settings")
        .fill(theme::PRIMARY)
        .enabled(available.idle)
        .clicked(ui)
        .then_some(Action::Save)
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(pixel(text, 24.0));
    ui.add_space(16.0);
}

fn notice(ui: &mut Ui, text: &str) {
    ui.add_space(5.0);
    ui.add(egui::Label::new(pixel(text, 19.0).color(theme::NOTICE)).wrap());
    ui.add_space(5.0);
}

fn check(ui: &mut Ui, value: &mut bool, label: &str) {
    let size = vec2(ui.available_width(), 30.0);
    let (row, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() && ui.is_enabled() {
        *value = !*value;
        response.mark_changed();
    }
    let mark = Rect::from_center_size(row.left_center() + vec2(9.0, 0.0), vec2(18.0, 18.0));
    let edge = if response.hovered() || response.has_focus() {
        theme::TEXT
    } else {
        theme::EDGE
    };
    ui.painter().rect(
        mark,
        0.0,
        theme::CARD,
        Stroke::new(theme::LINE, edge),
        StrokeKind::Inside,
    );
    if *value {
        ui.painter().rect_filled(mark.shrink(5.0), 0.0, theme::TEXT);
    }
    let at = row.left_center() + vec2(28.0, 0.0);
    theme::text_at(ui.painter(), at, label, 19.0, theme::TEXT);
    let kind = egui::WidgetType::Checkbox;
    response.widget_info(|| egui::WidgetInfo::selected(kind, ui.is_enabled(), *value, label));
}

fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> egui::Response {
    let name = ui.label(pixel(label, 19.0).color(theme::LABEL));
    ui.scope(|ui| {
        // TextEdit draws its frame with the general edge colours.
        ui.visuals_mut().extreme_bg_color = theme::CARD;
        ui.visuals_mut().selection.stroke = Stroke::new(theme::LINE, theme::TEXT);
        let response = ui.add(
            egui::TextEdit::singleline(value)
                .font(theme::font(19.0))
                .margin(egui::Margin::symmetric(7, 7))
                .desired_width(f32::INFINITY)
                .hint_text(pixel(hint, 19.0).color(theme::HINT)),
        );
        ui.add_space(8.0);
        response
    })
    .inner
    .labelled_by(name.id)
}

fn text(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    field(ui, label, value, hint);
}

fn path(ui: &mut Ui, label: &str, value: &mut PathBuf, hint: &str) {
    let mut shown = value.to_string_lossy().into_owned();
    if field(ui, label, &mut shown, hint).changed() {
        // Explorer's "Copy as path" adds quotation marks.
        *value = shown.trim().trim_matches('"').into();
    }
}

/// Keeps unfinished input while the field is edited, and only accepts valid numbers.
fn number<T: FromStr + ToString + Copy>(ui: &mut Ui, label: &str, value: &mut T) {
    let id = ui.id().with(("number", label));
    let mut shown = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_else(|| value.to_string());
    let response = field(ui, label, &mut shown, "");
    if response.changed()
        && let Ok(parsed) = shown.trim().replace(',', ".").parse()
    {
        *value = parsed;
    }
    // Asking for focus inside data_mut would lock the context twice.
    let editing = response.has_focus();
    ui.data_mut(|data| {
        if editing {
            data.insert_temp(id, shown);
        } else {
            data.remove::<String>(id);
        }
    });
}
