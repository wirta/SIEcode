//! The frame around a conversation: project, conversations, permissions and footer.
use super::chat::{self, Live};
use super::theme::{self, Icon, button, icon_button, pixel};
use super::{Permission, Provider, Workspace};
use eframe::egui::{
    self, Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

const HEADER: f32 = 75.0;
const FOOTER: f32 = 82.0;

impl Workspace {
    pub(super) fn sidebar(&mut self, ui: &mut Ui, rect: Rect) {
        let margin = if rect.width() > 200.0 { 24.0 } else { 14.0 };
        let logo = Rect::from_min_size(rect.min + vec2(margin - 1.0, 16.0), vec2(90.0, 43.0));
        egui::Image::new(egui::include_image!("../../assets/siecode-logo.svg")).paint_at(ui, logo);
        let at = pos2(logo.right() + 1.0, rect.top() + 37.5);
        theme::text_at(ui.painter(), at, "Code", 33.0, theme::TEXT);
        let head = Rect::from_min_size(
            pos2(rect.left() + margin, rect.top() + HEADER),
            vec2(rect.width() - margin, 47.0),
        );
        let title = theme::text_at(
            ui.painter(),
            head.left_center(),
            "CONVERSATIONS",
            24.0,
            theme::TEXT,
        );
        let plus = Rect::from_center_size(
            pos2(title.right() + 21.0, head.center().y),
            egui::Vec2::splat(32.0),
        );
        let idle = self.work.is_none();
        let mut corner = theme::area(ui, plus, "new", theme::row());
        let ready = idle && self.project.is_some();
        if theme::text_button(&mut corner, "+", 29.0, ready, "New conversation").clicked() {
            self.new_conversation();
        }
        let list = Rect::from_min_max(
            head.left_bottom(),
            pos2(rect.right() - theme::GAP, rect.bottom() - 20.0),
        );
        let mut ui = theme::area(ui, list, "threads", theme::column());
        let mut selected = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut ui, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for (index, session) in self.sessions.iter().enumerate() {
                    let active =
                        self.session == session.id && self.provider.key() == session.provider;
                    let provider = Provider::from_key(&session.provider).label();
                    if conversation(ui, &session.title, provider, active, idle) && !active {
                        selected = Some(index);
                    }
                }
            });
        if let Some(index) = selected {
            let session = &self.sessions[index];
            self.provider = Provider::from_key(&session.provider);
            self.session = session.id.clone();
            self.load_transcript(ui.ctx());
        }
    }

    pub(super) fn main(&mut self, ui: &mut Ui, rect: Rect) {
        self.header(
            ui,
            Rect::from_min_size(rect.min, vec2(rect.width(), HEADER)),
        );
        let footer = Rect::from_min_max(pos2(rect.left(), rect.bottom() - FOOTER), rect.max);
        self.footer(ui, footer);
        let composer = Rect::from_min_max(
            pos2(
                rect.left() + theme::INSET,
                footer.top() - self.composer_space(),
            ),
            pos2(rect.right() - theme::INSET, footer.top()),
        );
        let top = rect.top() + HEADER;
        let mut bottom = composer.top();
        if self.approval.is_some() {
            let limit = ((bottom - top) * 0.6).max(60.0);
            let height = self.approval_height.clamp(60.0, limit);
            let prompt = Rect::from_min_max(
                pos2(rect.left() + 23.0, bottom - height - 8.0),
                pos2(rect.right() - 23.0, bottom - 8.0),
            );
            self.permission_prompt(ui, prompt, limit);
            bottom = prompt.top() - 8.0;
        }
        let chat = Rect::from_min_max(
            pos2(rect.left(), top),
            pos2(rect.right(), bottom.max(top + 1.0)),
        );
        self.chat(ui, chat);
        self.composer(ui, composer);
    }

    fn header(&mut self, ui: &mut Ui, rect: Rect) {
        if !self.sidebar_hidden {
            theme::short_rule(ui, rect.left(), rect.top());
        }
        let inner = Rect::from_min_max(
            pos2(rect.left() + theme::INSET, rect.top()),
            pos2(rect.right() - theme::SECTION, rect.bottom()),
        );
        let mut right = theme::area(ui, inner, "runtime", theme::row_right());
        right.spacing_mut().item_spacing = egui::Vec2::ZERO;
        if icon_button(&mut right, Icon::Inspector, 32.0, true, "Toggle inspector").clicked() {
            self.inspector_hidden = !self.inspector_hidden;
        }
        right.add_space(theme::SECTION);
        let connected = self.connected();
        let managed = self.server.is_some() || self.starting.is_some();
        let idle = self.work.is_none();
        let hint = if connected && !managed {
            "External server: stop it outside SIECode"
        } else if !idle {
            "Stop the agent first"
        } else {
            "Stop model server"
        };
        let stoppable = self.server.is_some() && idle;
        if icon_button(&mut right, Icon::Stop, 32.0, stoppable, hint).clicked() {
            self.stop_server();
        }
        right.add_space(theme::GAP);
        let ready = !managed && !connected && idle;
        if icon_button(&mut right, Icon::Play, 32.0, ready, "Start model server").clicked() {
            self.start_server();
        }
        right.add_space(theme::GAP);
        if rect.width() > 500.0 {
            let (label, color) = match (connected, managed) {
                (true, true) => ("RUNNING", theme::GOOD),
                (true, false) => ("EXTERNAL", theme::GOOD),
                (false, true) => ("STARTING…", theme::BUSY),
                (false, false) => ("DISCONNECTED", theme::BAD),
            };
            chip(&mut right, label, color);
        }
        let limit = right.min_rect().left() - inner.left() - 32.0 - 2.0 * theme::SECTION;

        let mut left = theme::area(ui, inner, "project", theme::row());
        left.spacing_mut().item_spacing = egui::Vec2::ZERO;
        if icon_button(&mut left, Icon::Sidebar, 32.0, true, "Toggle conversations").clicked() {
            self.sidebar_hidden = !self.sidebar_hidden;
        }
        left.add_space(theme::SECTION);
        if self.project_button(&mut left, limit) {
            self.open_project(ui.ctx());
        }
    }

    fn project_button(&self, ui: &mut Ui, limit: f32) -> bool {
        let idle = self.work.is_none();
        let Some(project) = &self.project else {
            return button("OPEN PROJECT")
                .height(32.0)
                .fill(theme::PRIMARY)
                .clicked(ui);
        };
        let path = project.to_string_lossy();
        let path = path
            .strip_prefix(r"\\?\")
            .unwrap_or(&path)
            .replace('\\', "/");
        // The swap mark has its own cell at the end.
        const SWAP: f32 = 32.0;
        let room = (limit - SWAP - 22.0).clamp(20.0, 330.0);
        let galley = theme::path_tail(ui.painter(), &path, 19.0, theme::TEXT, room);
        let width = galley.size().x + SWAP + 22.0;
        let (rect, response, color) = theme::framed(ui, vec2(width, 32.0), idle, "Change project");
        let painter = ui.painter();
        let y = rect.center().y;
        let at = pos2(rect.left() + 11.0, y - galley.size().y / 2.0);
        painter.galley_with_override_text_color(at, galley, color);
        let cell = Rect::from_min_max(pos2(rect.right() - SWAP, rect.top()), rect.max);
        let line = Rect::from_min_size(
            cell.min + vec2(0.0, 1.0),
            vec2(theme::LINE, cell.height() - 2.0),
        );
        painter.rect_filled(line, 0.0, color);
        // VT323 has no vertical double arrow.
        let x = cell.center().x;
        let stroke = Stroke::new(1.5_f32, color);
        painter.line_segment([pos2(x, y - 6.0), pos2(x, y + 6.0)], stroke);
        for side in [-3.5, 3.5] {
            for end in [-1.0, 1.0] {
                painter.line_segment(
                    [pos2(x, y + end * 6.0), pos2(x + side, y + end * 2.5)],
                    stroke,
                );
            }
        }
        response
            .on_hover_text(format!("{path}\nClick to change project"))
            .clicked()
    }

    fn chat(&mut self, ui: &mut Ui, rect: Rect) {
        let mut ui = theme::area(ui, rect, "chat", theme::column());
        if self.messages.is_empty() && self.live.text.is_empty() {
            self.hero(&mut ui, rect);
            return;
        }
        let mut earlier = false;
        let width = rect.width() - 46.0;
        let margin = egui::Margin {
            left: 23,
            right: 23,
            top: 16,
            bottom: 20,
        };
        let agent = match self.provider {
            Provider::Local => "SIECODE",
            Provider::Codex => "CODEX",
            Provider::Claude => "CLAUDE CODE",
        };
        let live = (!self.live.text.is_empty()).then(|| Live {
            text: &self.live.text,
            tokens: self.live.tokens,
            seconds: self
                .live
                .started
                .map_or(0, |started| started.elapsed().as_secs()),
        });
        egui::ScrollArea::vertical()
            .id_salt(&self.session)
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(&mut ui, |ui| {
                egui::Frame::new().inner_margin(margin).show(ui, |ui| {
                    ui.set_width(width);
                    if self.earlier.is_some() {
                        earlier = button("Load earlier history")
                            .enabled(self.work.is_none())
                            .clicked(ui);
                        ui.add_space(16.0);
                    }
                    chat::messages(ui, agent, &mut self.messages, live);
                });
            });
        if earlier {
            self.load_earlier(ui.ctx());
        }
    }

    fn hero(&mut self, ui: &mut Ui, rect: Rect) {
        let screen = ui.ctx().screen_rect().size();
        let (size, mascot) = match screen.x {
            x if x <= 850.0 => (58.0, 66.0),
            x if x <= 1150.0 => (62.0, 95.0),
            x => ((x * 0.054).clamp(55.0, 83.0), 95.0),
        };
        let shift = if screen.x <= 850.0 {
            vec2(0.0, 22.0)
        } else {
            vec2(
                (screen.x * 0.08).clamp(0.0, 135.0),
                (screen.y * 0.07).clamp(28.0, 82.0),
            )
        };
        // A widened side panel can leave less room than the window size suggests.
        let size = size.min(((rect.width() - 56.0 - mascot) / 3.5).max(24.0));
        let mut job = LayoutJob::default();
        let format = TextFormat {
            extra_letter_spacing: 1.5,
            ..theme::format(size, size * 0.97, theme::TEXT)
        };
        job.append("BUILD\nWITHOUT\nLOSING\nCONTEXT.", 0.0, format);
        let title = ui.painter().layout_job(job);
        let text = title.size();
        let total = vec2(text.x + 24.0 + mascot, text.y + 60.5);
        let mut origin = rect.center() - total / 2.0 + shift;
        origin.x = origin
            .x
            .min(rect.right() - total.x - 16.0)
            .max(rect.left() + 16.0);
        origin.y = origin.y.min(rect.bottom() - total.y).max(rect.top());
        let picture = Rect::from_min_size(
            origin + vec2(text.x + 24.0, (text.y - mascot) / 2.0),
            egui::Vec2::splat(mascot),
        );
        ui.painter().galley(origin, title, theme::TEXT);
        egui::Image::new(egui::include_image!("../../assets/siecode-mascot.svg"))
            .paint_at(ui, picture);
        if self.project.is_none() {
            let place = Rect::from_min_size(origin + vec2(0.0, text.y + 22.0), vec2(200.0, 38.5));
            let mut child = theme::area(ui, place, "hero", theme::column());
            if button("OPEN PROJECT")
                .height(38.5)
                .fill(theme::PRIMARY)
                .clicked(&mut child)
            {
                self.open_project(ui.ctx());
            }
        }
    }

    fn permission_prompt(&mut self, ui: &mut Ui, rect: Rect, limit: f32) {
        const NOTICE: &str = "Sending a new message or stopping the agent cancels this request. Unanswered requests expire after five minutes.";
        let Some(approval) = &self.approval else {
            return;
        };
        let mut decision = None;
        let mut child = theme::area(ui, rect, "permission", theme::column());
        let used = egui::Frame::new()
            .fill(theme::HOVER)
            .stroke(Stroke::new(theme::LINE, theme::EDGE))
            .inner_margin(12)
            .show(&mut child, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(7.0, 9.0);
                ui.label(pixel("Waiting for your permission", 19.0).color(theme::WARNING));
                ui.label(pixel(&approval.title, 19.0).color(theme::NOTICE));
                egui::ScrollArea::vertical()
                    .max_height((limit - 190.0).max(40.0))
                    .show(ui, |ui| {
                        let details = pixel(&approval.details, 19.0);
                        ui.add(egui::Label::new(details).selectable(true).wrap());
                    });
                ui.horizontal(|ui| {
                    if button("Allow once").fill(theme::PRIMARY).clicked(ui) {
                        decision = Some(Permission::Once);
                    }
                    if approval.reusable && button("Allow thread").clicked(ui) {
                        decision = Some(Permission::Thread);
                    }
                    if button("Deny").clicked(ui) {
                        decision = Some(Permission::Deny);
                    }
                });
                ui.add(egui::Label::new(pixel(NOTICE, 19.0).color(theme::NOTICE)).wrap());
            })
            .response
            .rect
            .height();
        if (used - self.approval_height).abs() > 0.5 {
            self.approval_height = used;
            ui.ctx().request_repaint();
        }
        if let Some(decision) = decision {
            self.answer(decision);
        }
    }

    fn footer(&mut self, ui: &mut Ui, rect: Rect) {
        let inner = Rect::from_min_size(
            rect.min + vec2(theme::INSET, theme::SECTION),
            vec2(rect.width() - 2.0 * theme::INSET, 34.0),
        );
        let place = match self.provider {
            Provider::Local => "LOCAL",
            Provider::Codex => "CODEX",
            Provider::Claude => "CLAUDE",
        };
        let state = if self.work.is_some() {
            "WORKING"
        } else {
            "IDLE"
        };
        let status = ui.painter().text(
            inner.right_center(),
            Align2::RIGHT_CENTER,
            format!("{place} · {state}"),
            theme::font(16.0),
            theme::MUTED,
        );
        let mut left = theme::area(ui, inner, "footer", theme::row());
        left.spacing_mut().item_spacing.x = theme::GAP;
        if button("SETTINGS")
            .size(20.0)
            .fill(theme::PRIMARY)
            .clicked(&mut left)
        {
            self.settings_open = !self.settings_open;
        }
        self.model_select(&mut left);
        let start = left.min_rect().right() + theme::GAP;
        let width = status.left() - theme::GAP - start;
        if width > 120.0 {
            let mut job = LayoutJob::default();
            let format = TextFormat::simple(theme::font(16.0), theme::MUTED);
            job.append(&self.context_status(), 0.0, format);
            job.wrap.max_width = width;
            job.wrap.max_rows = 2;
            let galley = ui.painter().layout_job(job);
            let top = inner.center().y - galley.size().y / 2.0;
            ui.painter().galley(pos2(start, top), galley, theme::MUTED);
        }
    }

    fn context_status(&self) -> String {
        let Some(context) = self.context else {
            return "Persistent context".into();
        };
        let mut text = format!(
            "{} / {} est. input · {} compacts",
            grouped(context.tokens),
            grouped(context.budget),
            context.compactions
        );
        if let Some(rate) = self.rate {
            text.push_str(&format!(" · {rate:.1} tok/s"));
        }
        text
    }

    fn model_select(&mut self, ui: &mut Ui) {
        let alias = self.preferences.model.alias.trim().to_owned();
        let label = match self.provider {
            Provider::Local if !alias.is_empty() => &alias,
            provider => provider.label(),
        };
        let idle = self.work.is_none();
        let (rect, response, color) = theme::framed(ui, vec2(205.0, 34.0), idle, "Active model");
        let galley = theme::single_line(ui.painter(), label, 20.0, color, 164.0);
        let top = rect.center().y - galley.size().y / 2.0;
        let at = pos2(rect.left() + 11.0, top);
        ui.painter()
            .galley_with_override_text_color(at, galley, color);
        theme::chevron(ui, rect, color);
        let popup = ui.make_persistent_id("model-popup");
        if response.clicked() {
            ui.memory_mut(|memory| memory.toggle_popup(popup));
        }
        let mut local = self.probe.models();
        if !alias.is_empty() && !local.contains(&alias) {
            local.insert(0, alias.clone());
        }
        if local.is_empty() {
            local.push(String::new());
        }
        let mut choice = None;
        egui::popup_above_or_below_widget(
            ui,
            popup,
            &response,
            egui::AboveOrBelow::Above,
            egui::PopupCloseBehavior::CloseOnClick,
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for model in &local {
                    let active = self.provider == Provider::Local && *model == alias;
                    let name = if model.is_empty() {
                        Provider::Local.label()
                    } else {
                        model
                    };
                    if theme::option(ui, name, active) {
                        choice = Some((Provider::Local, Some(model.clone())));
                    }
                }
                for provider in [Provider::Codex, Provider::Claude] {
                    if theme::option(ui, provider.label(), self.provider == provider) {
                        choice = Some((provider, None));
                    }
                }
            },
        );
        if let Some((provider, model)) = choice {
            if let Some(model) = model {
                self.preferences.model.alias = model;
            }
            if provider != self.provider {
                self.provider = provider;
                self.new_conversation();
            }
        }
    }
}

fn conversation(ui: &mut Ui, title: &str, provider: &str, active: bool, idle: bool) -> bool {
    let size = vec2(ui.available_width(), 34.0);
    let sense = if idle { Sense::click() } else { Sense::hover() };
    let (row, response) = ui.allocate_exact_size(size, sense);
    let pointed = response.hovered() && idle || response.has_focus();
    let (prefix, color) = match (active, pointed) {
        (true, _) => (">_ ", theme::TEXT),
        (false, true) => ("", theme::DETAIL),
        (false, false) => ("", theme::MUTED),
    };
    let title = title.replace(['\r', '\n'], " ");
    let text = format!("{prefix}{}", title.to_uppercase());
    let galley = theme::single_line(ui.painter(), &text, 22.0, color, row.width() - 8.0);
    let top = row.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(row.left(), top), galley, color);
    let kind = egui::WidgetType::SelectableLabel;
    response.widget_info(|| egui::WidgetInfo::selected(kind, idle, active, &title));
    response
        .on_hover_text(format!("{provider} · {title}"))
        .clicked()
}

fn chip(ui: &mut Ui, label: &str, color: Color32) {
    let width = theme::text_width(ui.painter(), label, 19.0) + 33.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
    let stroke = Stroke::new(theme::LINE, theme::TEXT);
    ui.painter()
        .rect_stroke(rect, 0.0, stroke, StrokeKind::Inside);
    let dot = pos2(rect.left() + 13.5, rect.center().y);
    let dot = Rect::from_center_size(dot, egui::Vec2::splat(5.0));
    ui.painter().rect_filled(dot, 0.0, color);
    let at = pos2(rect.left() + 22.0, rect.center().y);
    theme::text_at(ui.painter(), at, label, 19.0, theme::TEXT);
}

fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(' ');
        }
        text.push(digit);
    }
    text
}
