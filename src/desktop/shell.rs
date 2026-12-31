// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The frame around a conversation: project, conversations, permissions and footer.
use super::chat;
use super::mascot::{self, Busy, Mood};
use super::theme::{self, Icon, button, icon_button, pixel};
use super::{Permission, Provider, Side, Workspace};
use crate::local_model::Problem;
use crate::memory;
use egui::{
    self, Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

const HEADER: f32 = 75.0;
/// How much of a permission request's details at least shows: three lines.
const DETAILS: f32 = 60.0;

impl Workspace {
    pub(super) fn sidebar(&mut self, ui: &mut Ui, rect: Rect) {
        let margin = theme::SECTION;
        // The artwork's own proportions, centred on the header's controls.
        const LOGO: egui::Vec2 = vec2(173.0, 28.0);
        let scale = ((rect.width() - 2.0 * margin) / LOGO.x).min(1.0);
        let place = Rect::from_min_size(
            pos2(
                rect.left() + margin,
                rect.top() + 37.5 - LOGO.y * scale / 2.0,
            ),
            LOGO * scale,
        );
        theme::logo(ui, place, &mut self.logo);
        let head = Rect::from_min_size(
            pos2(rect.left() + margin, rect.top() + HEADER),
            vec2(rect.width() - margin, 47.0),
        );
        theme::heading(ui, head, "CONVERSATIONS");
        // As far from the panel's edge as the inspector's signs are from the window's.
        let plus = pos2(rect.right() - margin - 7.0, head.center().y);
        // Another conversation can be opened while the open one's turn goes on.
        let idle = self.chat.work.as_ref().is_none_or(|work| work.turn);
        let ready = idle && self.project.is_some();
        if theme::bare_icon_button(ui, Icon::Plus, plus, ready, "New conversation").clicked() {
            self.new_conversation(self.chat.provider);
        }
        // ARCHIVE sits at the bottom while closed; open, it takes half of the panel.
        let bottom = theme::sections_bottom(rect);
        let free = bottom - head.bottom() - theme::SECTION_HEAD - 1.0;
        let split = head.bottom() + if self.archive_open { free / 2.0 } else { free };
        // The rows' archive buttons stand under the plus.
        let right = plus.x + theme::BOX / 2.0;
        let list = Rect::from_min_max(head.left_bottom(), pos2(right, split));
        let shown =
            |archived: bool| move |session: &&memory::DesktopSession| session.archived == archived;
        let mut chosen = self.thread_list(ui, list, "conversations", idle, shown(false));
        let inner = Rect::from_min_max(
            pos2(rect.left() + margin, split),
            pos2(rect.right() - margin, bottom),
        );
        theme::rule(ui, inner, split, theme::colors().edge);
        let head = Rect::from_min_size(
            pos2(inner.left(), split + 1.0),
            vec2(inner.width(), theme::SECTION_HEAD),
        );
        let count = self.sessions.iter().filter(shown(true)).count().to_string();
        let toggled = theme::collapsible_heading(ui, head, "ARCHIVE", &count, self.archive_open);
        if self.archive_open {
            let list = Rect::from_min_max(head.left_bottom(), pos2(right, bottom));
            chosen = chosen.or(self.thread_list(ui, list, "archive", idle, shown(true)));
        }
        self.archive_open ^= toggled;
        match chosen {
            Some((index, Row::Open)) => {
                let session = &self.sessions[index];
                let provider = Provider::from_key(&session.provider);
                self.open_conversation(ui.ctx(), provider, session.id.clone());
            }
            Some((index, Row::Archive(archived))) => self.archive(index, archived),
            None => {}
        }
    }

    /// One list of conversations, those `shown` lets through. Returns the row the user chose
    /// and what to do with it.
    fn thread_list(
        &self,
        ui: &mut Ui,
        rect: Rect,
        name: &str,
        idle: bool,
        shown: impl Fn(&&memory::DesktopSession) -> bool,
    ) -> Option<(usize, Row)> {
        let mut ui = theme::area(ui, rect, name, theme::column());
        let mut chosen = None;
        theme::scroll(
            &mut ui,
            name,
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for (index, session) in self.sessions.iter().enumerate() {
                    if !shown(&session) {
                        continue;
                    }
                    let active = self.chat.session == session.id
                        && self.chat.provider.key() == session.provider;
                    let provider = Provider::from_key(&session.provider).label();
                    let state = if active {
                        None
                    } else {
                        self.state_of(&session.provider, &session.id)
                    };
                    // A conversation not yet named by its agent has nothing to keep it under.
                    let named = !session.id.is_empty() && !session.id.starts_with(super::UNNAMED);
                    let archive = named.then_some(session.archived);
                    let row = ui.push_id((&session.provider, &session.id), |ui| {
                        conversation(ui, &session.title, provider, active, state, idle, archive)
                    });
                    match row.inner {
                        Some(Row::Open) if active => {}
                        Some(row) => chosen = Some((index, row)),
                        None => {}
                    }
                }
            },
        );
        chosen
    }

    /// Move a listed conversation into the archive or out of it.
    fn archive(&mut self, index: usize, archived: bool) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let session = &mut self.sessions[index];
        match memory::set_archived(&project, &session.provider, &session.id, archived) {
            Ok(()) => session.archived = archived,
            Err(error) => self.fail(error),
        }
    }

    pub(super) fn main(&mut self, ui: &mut Ui, rect: Rect) {
        self.header(
            ui,
            Rect::from_min_size(rect.min, vec2(rect.width(), HEADER)),
        );
        let footer = Rect::from_min_max(pos2(rect.left(), rect.bottom() - theme::FOOTER), rect.max);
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
        if self.chat.approval.is_some() {
            // The buttons are always whole, however small the window is.
            let room = bottom - top;
            let limit = (room * 0.6)
                .max(self.approval_rest + DETAILS)
                .min(room - 8.0);
            let limit = limit.max(60.0);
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
        if self.shows(Side::Conversations) {
            theme::short_rule(ui, rect.left(), rect.top());
        }
        let inner = Rect::from_min_max(
            pos2(rect.left() + theme::INSET, rect.top()),
            pos2(rect.right() - theme::SECTION, rect.bottom()),
        );
        let mut right = theme::area(ui, inner, "runtime", theme::row_right());
        right.spacing_mut().item_spacing = egui::Vec2::ZERO;
        if icon_button(
            &mut right,
            Icon::Inspector,
            theme::BOX,
            true,
            "Toggle inspector",
        )
        .clicked()
        {
            self.toggle_panel(Side::Inspector);
        }
        right.add_space(theme::SECTION);
        let connected = self.connected();
        let external = self.preferences.model.external;
        let managed = self.manages_server();
        let idle = !self.busy();
        let hint = if (connected || external) && !managed {
            "External server: stop it outside SIECode"
        } else if !idle {
            "Stop the agent first"
        } else {
            "Stop model server"
        };
        let stoppable = self.server_runs() && idle;
        if icon_button(&mut right, Icon::Stop, theme::BOX, stoppable, hint).clicked() {
            self.stop_server();
        }
        right.add_space(theme::GAP);
        let ready = self.startable() && idle;
        if icon_button(
            &mut right,
            Icon::Play,
            theme::BOX,
            ready,
            "Start model server",
        )
        .clicked()
        {
            self.start_server(ui.ctx());
        }
        right.add_space(theme::GAP);
        let (label, color) = match (connected, managed) {
            (true, true) if !external => ("RUNNING", theme::colors().good),
            (true, _) => ("EXTERNAL", theme::colors().good),
            (false, true) if !external => ("STARTING…", theme::colors().busy),
            (false, _) => match self.probe.problem() {
                Some(Problem::Key) => ("KEY REFUSED", theme::colors().bad),
                Some(Problem::Loading) => ("LOADING…", theme::colors().busy),
                _ => ("DISCONNECTED", theme::colors().bad),
            },
        };
        chip(&mut right, label, color, rect.width() > 500.0);
        let limit = right.min_rect().left() - inner.left() - theme::BOX - 2.0 * theme::SECTION;

        let mut left = theme::area(ui, inner, "project", theme::row());
        left.spacing_mut().item_spacing = egui::Vec2::ZERO;
        if icon_button(
            &mut left,
            Icon::Sidebar,
            theme::BOX,
            true,
            "Toggle conversations",
        )
        .clicked()
        {
            self.toggle_panel(Side::Conversations);
        }
        left.add_space(theme::SECTION);
        if self.project_button(&mut left, limit) {
            self.open_project(ui.ctx());
        }
    }

    fn project_button(&self, ui: &mut Ui, limit: f32) -> bool {
        let idle = !self.busy();
        let Some(project) = &self.project else {
            return button("OPEN PROJECT")
                .height(theme::BOX)
                .fill(theme::colors().primary)
                .clicked(ui);
        };
        let path = project.to_string_lossy().replace('\\', "/");
        // The swap mark has its own cell at the end. Without room for a name it remains
        // alone, and the gaps stay as they are.
        let room = limit - theme::BOX - 22.0;
        let name = (room >= 40.0).then(|| {
            theme::path_tail(
                ui.painter(),
                &path,
                19.0,
                theme::colors().text,
                room.min(330.0),
            )
        });
        let text = name.as_ref().map_or(0.0, |galley| galley.size().x + 22.0);
        let size = vec2(text + theme::BOX, theme::BOX);
        let (rect, response, color) =
            theme::framed(ui, size, idle, theme::colors().accent, "Change project");
        let painter = ui.painter();
        let cell = Rect::from_min_max(pos2(rect.right() - theme::BOX, rect.top()), rect.max);
        if let Some(galley) = name {
            let at = pos2(rect.left() + 11.0, rect.center().y - galley.size().y / 2.0);
            painter.galley_with_override_text_color(at, galley, color);
            let line = Rect::from_min_size(
                cell.min + vec2(0.0, 1.0),
                vec2(theme::LINE, cell.height() - 2.0),
            );
            painter.rect_filled(line, 0.0, color);
        }
        theme::icon(painter, Icon::Swap, cell.center(), color);
        response
            .on_hover_text(format!("{path}\nClick to change project"))
            .clicked()
    }

    fn chat(&mut self, ui: &mut Ui, rect: Rect) {
        if self.loading() {
            // A conversation on its way does not flash the empty one's welcome.
            return;
        }
        if self.chat.messages.is_empty() && self.chat.live.text.is_empty() {
            let mut ui = theme::area(ui, rect, "chat", theme::column());
            self.hero(&mut ui, rect);
            return;
        }
        // The scroll bar is as wide as the inspector's divider and continues it downwards.
        let divider = if self.shows(Side::Inspector) {
            theme::LINE
        } else {
            0.0
        };
        let outer = Rect::from_min_max(rect.min, rect.max + vec2(divider, 0.0));
        let mut ui = theme::area(ui, outer, "chat", theme::column());
        let mut earlier = false;
        let mut opened = None;
        let width = rect.width() - 46.0;
        let margin = egui::Margin {
            left: 23,
            // The scroll bar takes the rest of the same margin.
            right: 23 - theme::SCROLL_WIDTH + divider as i8,
            top: 16,
            bottom: 20,
        };
        let agent = match self.chat.provider {
            Provider::Local => "SIECODE",
            Provider::Codex => "CODEX",
            Provider::Claude => "CLAUDE CODE",
        };
        // The mascot acts out the newest call, and dozes while only background work runs.
        let mood = if self.chat.approval.is_some() {
            Mood::Asking
        } else if let Some(kind) = self.chat.overview.current() {
            Mood::Calling(kind)
        } else if !self.chat.live.text.is_empty() {
            Mood::Writing
        } else {
            Mood::Thinking
        };
        let background = format!(
            "In the background · {}",
            self.chat.overview.background_names().join(", ")
        );
        let busy = match &self.chat.work {
            Some(work) => Some(Busy {
                seconds: work.started.elapsed().as_secs_f32(),
                seed: work.seed,
                doing: &self.chat.doing,
                tokens: self.chat.live.tokens,
                mood,
            }),
            None => self.chat.overview.waited().map(|waited| Busy {
                seconds: waited.as_secs_f32(),
                seed: 0,
                doing: &background,
                tokens: 0,
                mood: Mood::Dozing,
            }),
        };
        theme::follow(
            &mut ui,
            &self.chat.session,
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                egui::Frame::new().inner_margin(margin).show(ui, |ui| {
                    ui.set_width(width);
                    if self.chat.earlier.is_some() {
                        earlier = button("Load earlier history")
                            .enabled(self.chat.work.is_none())
                            .clicked(ui);
                        ui.add_space(16.0);
                    }
                    let project = self.project.as_deref();
                    let (messages, live) = (&mut self.chat.messages, &self.chat.live.text);
                    if let Some(path) = chat::messages(ui, agent, project, messages, live, busy) {
                        opened = Some(path);
                    }
                });
            },
        );
        if earlier {
            self.load_earlier(ui.ctx());
        }
        if let Some(path) = opened {
            self.picture = Some(chat::Viewed::open(ui.ctx(), &path));
        }
    }

    fn hero(&mut self, ui: &mut Ui, rect: Rect) {
        // Measured from docs/SIECode.pdf, where this area is 835 by 765 points.
        const AREA: egui::Vec2 = vec2(835.0, 765.0);
        const BLOCK: egui::Vec2 = vec2(342.0, 380.0);
        const MASCOT: egui::Vec2 = vec2(233.0, 146.5);
        let scale = (rect.size() / AREA).min_elem().clamp(0.5, 1.3);
        let free = (rect.size() - BLOCK * scale).max(egui::Vec2::ZERO);
        let origin = rect.min + free * vec2(0.793, 0.724);
        let size = 82.0 * scale;
        let mut job = LayoutJob::default();
        let format = theme::format(size, size, theme::colors().text);
        job.append("BUILD\nWITHOUT\nLOSING\nCONTEXT.", 0.0, format);
        let title = ui.painter().layout_job(job);
        ui.painter().galley(origin, title, theme::colors().text);
        let picture =
            Rect::from_min_size(origin + MASCOT * scale, egui::Vec2::splat(109.0 * scale));
        mascot::still(ui, picture);
        if self.project.is_none() {
            let place = Rect::from_min_size(origin + vec2(3.0, 352.0) * scale, vec2(200.0, 32.0));
            let mut child = theme::area(ui, place, "hero", theme::column());
            if button("OPEN PROJECT")
                .height(theme::BOX)
                .fill(theme::colors().primary)
                .clicked(&mut child)
            {
                self.open_project(ui.ctx());
            }
        }
    }

    fn permission_prompt(&mut self, ui: &mut Ui, rect: Rect, limit: f32) {
        const NOTICE: &str = "Sending a new message or stopping the agent cancels this request.";
        let Some(approval) = &self.chat.approval else {
            return;
        };
        let mut decision = None;
        let mut shown = 0.0;
        let mut child = theme::area(ui, rect, "permission", theme::column());
        let used = egui::Frame::new()
            .fill(theme::colors().hover)
            .stroke(Stroke::new(theme::LINE, theme::colors().edge))
            .inner_margin(12)
            .show(&mut child, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(7.0, 9.0);
                ui.label(pixel("Waiting for your permission", 19.0).color(theme::colors().warning));
                ui.label(pixel(&approval.title, 19.0).color(theme::colors().notice));
                // A tool that is given nothing has no details.
                if !approval.details.is_empty() {
                let left = limit - self.approval_rest.max(190.0);
                let area = egui::ScrollArea::vertical()
                    .min_scrolled_height(DETAILS)
                    .max_height(left.max(DETAILS))
                    .auto_shrink([false, true]);
                let details = ui.scope(|ui| {
                    theme::scroll(ui, "approval", area, |ui| {
                        // Code keeps its indents: a long word is broken instead of moved down.
                        let color = ui.visuals().text_color();
                        let mut details = LayoutJob::default();
                        details.append(
                            &approval.details,
                            0.0,
                            TextFormat::simple(theme::font(19.0), color),
                        );
                        details.wrap.break_anywhere = true;
                        ui.add(theme::selectable(ui, details).wrap());
                    });
                });
                shown = details.response.rect.height();
                }
                ui.horizontal_wrapped(|ui| {
                    if button("Allow once").fill(theme::colors().primary).clicked(ui) {
                        decision = Some(Permission::Once);
                    }
                    if let Some(rule) = &approval.rule {
                        let short: String = rule.chars().take(44).collect();
                        let short = if short.len() < rule.len() {
                            format!("{short}…")
                        } else {
                            short
                        };
                        let hint = format!(
                            "Never ask again about {rule} in this project. Saved rules are listed in Settings, where you can remove them."
                        );
                        let always = button(&format!("Always allow {short}")).show(ui);
                        if always.on_hover_text(hint).clicked() {
                            decision = Some(Permission::Always);
                        }
                    }
                    let hint = "Allow this and every later request in this conversation without asking, until you switch conversations or close SIECode";
                    let all = button("Allow all in conversation").show(ui);
                    if all.on_hover_text(hint).clicked() {
                        decision = Some(Permission::Conversation);
                    }
                    if button("Deny").clicked(ui) {
                        decision = Some(Permission::Deny);
                    }
                });
                ui.add(egui::Label::new(pixel(NOTICE, 19.0).color(theme::colors().notice)).wrap());
            })
            .response
            .rect
            .height();
        let rest = used - shown;
        if (used - self.approval_height).abs() > 0.5 || (rest - self.approval_rest).abs() > 0.5 {
            (self.approval_height, self.approval_rest) = (used, rest);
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
        let place = match self.chat.provider {
            Provider::Local => "LOCAL",
            Provider::Codex => "CODEX",
            Provider::Claude => "CLAUDE",
        };
        let state = if self.chat.work.is_some() {
            "WORKING"
        } else {
            "IDLE"
        };
        let background = match self.chat.overview.background() {
            0 => String::new(),
            1 => " · 1 BACKGROUND TASK".into(),
            count => format!(" · {count} BACKGROUND TASKS"),
        };
        // The row never wraps. The choosers share the room the buttons and the status leave,
        // and give up their text, the widest first, down to a square with only their chevron.
        // The status shortens first so the choosers keep their squares.
        let ctx = ui.ctx().clone();
        let mut labels = vec![self.model_label()];
        if self.chat.provider != Provider::Local {
            labels.push(self.agent_model_label(&ctx));
            labels.extend(self.agent_effort_label());
        }
        let settings = button("SETTINGS").size(20.0).fill(theme::colors().primary);
        let compact = button("COMPACT").size(20.0);
        let painter = ui.painter();
        let buttons = settings.width(painter) + compact.width(painter);
        // Between the two buttons and the choosers.
        let gaps = theme::GAP * (labels.len() + 1) as f32;
        let smallest = buttons + gaps + labels.len() as f32 * theme::BOX;
        let statuses = [
            format!("{place} · {state}{background}"),
            format!("{place} · {state}"),
            state.to_owned(),
        ];
        let status = statuses
            .iter()
            .find(|text| {
                theme::text_width(painter, text, 16.0) + theme::GAP + smallest <= inner.width()
            })
            .unwrap_or(&statuses[2]);
        let status = painter.text(
            inner.right_center(),
            Align2::RIGHT_CENTER,
            status,
            theme::font(16.0),
            theme::colors().muted,
        );
        let natural: Vec<f32> = labels
            .iter()
            .map(|label| theme::text_width(painter, label, 20.0).min(theme::SELECT_TEXT))
            .collect();
        let room = status.left()
            - theme::GAP
            - inner.left()
            - buttons
            - gaps
            - labels.len() as f32 * theme::SELECT_FRAME;
        let widths = shares(&natural, room);
        let mut left = theme::area(ui, inner, "footer", theme::row());
        left.spacing_mut().item_spacing.x = theme::GAP;
        if settings.clicked(&mut left) {
            self.settings_open = !self.settings_open;
            if self.settings_open {
                self.load_rules();
                self.preferences.refresh_index();
                self.preferences.refresh_labels();
            }
        }
        let chosen = self.model_select(&mut left, &labels[0], widths[0]);
        if self.chat.provider != Provider::Local {
            self.agent_model_select(&mut left, &labels[1], widths[1]);
            if let (Some(label), Some(width)) = (labels.get(2), widths.get(2)) {
                self.agent_effort_select(&mut left, label, *width);
            }
        }
        // Between turns, a conversation that has begun can have its context compacted now.
        let compactable = self.chat.work.is_none() && !self.chat.messages.is_empty();
        if compact.enabled(compactable).clicked(&mut left) {
            self.compact(ui.ctx());
        }
        let start = left.min_rect().right() + theme::GAP;
        let width = status.left() - theme::GAP - start;
        if width > 120.0 {
            let mut job = LayoutJob::default();
            let format = TextFormat::simple(theme::font(16.0), theme::colors().muted);
            job.append(&self.context_status(), 0.0, format);
            job.wrap.max_width = width;
            job.wrap.max_rows = 2;
            let galley = ui.painter().layout_job(job);
            let top = inner.center().y - galley.size().y / 2.0;
            ui.painter()
                .galley(pos2(start, top), galley, theme::colors().muted);
        }
        // Only now, since the row was laid out for the conversation it was drawn for.
        if let Some(provider) = chosen {
            self.new_conversation(provider);
        }
    }

    fn context_status(&self) -> String {
        let Some(context) = self.chat.context else {
            return "Persistent context".into();
        };
        let mut text = format!(
            "{} / {} est. input · {} compacts",
            grouped(context.tokens),
            grouped(context.budget),
            context.compactions
        );
        if let Some(rate) = self.chat.rate {
            text.push_str(&format!(" · {rate:.1} tok/s"));
        }
        text
    }

    /// The local model in use: the chosen one, or the one an external server has instead.
    /// Empty while it is not known.
    fn local_model(&self) -> String {
        let settings = &self.preferences.model;
        let chosen = settings.model_name().to_owned();
        let offered = self.probe.models();
        if settings.external && !offered.is_empty() && !offered.contains(&chosen) {
            return offered[0].clone();
        }
        chosen
    }

    /// The name the model chooser shows: the local model's, or the agent.
    fn model_label(&self) -> String {
        let model = self.local_model();
        match self.chat.provider {
            Provider::Local if !model.is_empty() => model,
            provider => provider.label().to_owned(),
        }
    }

    /// The chooser of the local model or an agent. Returns the provider to switch to when the
    /// user chose another one.
    fn model_select(&mut self, ui: &mut Ui, label: &str, text: f32) -> Option<Provider> {
        let alias = self.local_model();
        let idle = self.chat.work.is_none();
        let response = theme::select(ui, label, text, idle, "Active model");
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
                ui.set_min_width(210.0);
                for model in &local {
                    let active = self.chat.provider == Provider::Local && *model == alias;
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
                    if theme::option(ui, provider.label(), self.chat.provider == provider) {
                        choice = Some((provider, None));
                    }
                }
            },
        );
        let (provider, model) = choice?;
        if let Some(model) = model {
            self.preferences.model.set_model_name(model);
        }
        (provider != self.chat.provider).then_some(provider)
    }
}

impl Workspace {
    /// The models the agent lists, or why there are none yet.
    fn agent_models(
        &mut self,
        ctx: &egui::Context,
        provider: Provider,
    ) -> (Vec<crate::agent_bridge::Model>, Option<String>) {
        match self.offered(ctx, provider, false) {
            Some(super::Offered::Known(models)) => (models.clone(), None),
            Some(super::Offered::Failed(error)) => (Vec::new(), Some(error.clone())),
            Some(super::Offered::Asking(_)) | None => {
                (Vec::new(), Some("Asking the agent…".into()))
            }
        }
    }

    /// The name the agent's model chooser shows: the chosen model, or the agent's default.
    fn agent_model_label(&mut self, ctx: &egui::Context) -> String {
        let provider = self.chat.provider;
        let chosen = self.chosen_model(provider).to_owned();
        let (models, _) = self.agent_models(ctx, provider);
        let default = models.iter().find(|model| model.default);
        match models.iter().find(|model| model.id == chosen) {
            Some(model) => model.name.clone(),
            None if !chosen.is_empty() => chosen,
            None => default.map_or("Default model".into(), |model| model.name.clone()),
        }
    }

    /// The model Codex or Claude Code uses, beside the agent's own choice. The agent lists
    /// its models itself, so the list follows its updates.
    fn agent_model_select(&mut self, ui: &mut Ui, label: &str, text: f32) {
        let provider = self.chat.provider;
        let chosen = self.chosen_model(provider).to_owned();
        let ctx = ui.ctx().clone();
        let popup = ui.make_persistent_id("agent-model-popup");
        let (models, problem) = self.agent_models(&ctx, provider);
        let default = models.iter().find(|model| model.default);
        let response = theme::select(ui, label, text, true, "Model");
        if response.clicked() {
            ui.memory_mut(|memory| memory.toggle_popup(popup));
            // A list the agent could not give is asked for again when the user looks.
            self.offered(&ctx, provider, true);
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
                ui.set_min_width(210.0);
                if let Some(problem) = &problem {
                    ui.label(pixel(problem, 16.0).color(theme::colors().muted));
                    return;
                }
                // Claude Code has a default of its own that follows its recommendation.
                if provider == Provider::Claude {
                    let name = default.map_or("Default".into(), |model| {
                        format!("Default · {}", model.name)
                    });
                    if theme::option(ui, &name, chosen.is_empty()) {
                        choice = Some(String::new());
                    }
                }
                for model in &models {
                    let active = model.id == chosen
                        || chosen.is_empty() && model.default && provider == Provider::Codex;
                    if theme::option(ui, &model.name, active) {
                        choice = Some(model.id.clone());
                    }
                }
            },
        );
        if let Some(model) = choice {
            self.choose_model(provider, model);
        }
    }

    /// The name the effort chooser shows, or None when the model offers no efforts.
    fn agent_effort_label(&self) -> Option<String> {
        let provider = self.chat.provider;
        let (_, default) = self.efforts(provider)?;
        Some(match self.effective_effort(provider) {
            "" => default,
            effort => format!("Effort · {effort}"),
        })
    }

    /// The efforts the agent's active model offers, and the name of its default.
    fn efforts(&self, provider: Provider) -> Option<(Vec<String>, String)> {
        let model = self.active_model(provider)?;
        if model.efforts.is_empty() {
            return None;
        }
        let default = match model.default_effort.as_str() {
            "" => "Default effort".to_owned(),
            effort => format!("Default · {effort}"),
        };
        Some((model.efforts.clone(), default))
    }

    /// How hard the agent's model thinks. The levels are the ones the model itself lists;
    /// the default names the level the agent uses when it says which.
    fn agent_effort_select(&mut self, ui: &mut Ui, label: &str, text: f32) {
        let provider = self.chat.provider;
        let Some((efforts, default)) = self.efforts(provider) else {
            return;
        };
        let chosen = self.effective_effort(provider).to_owned();
        let response = theme::select(ui, label, text, true, "Reasoning effort");
        let popup = ui.make_persistent_id("agent-effort-popup");
        if response.clicked() {
            ui.memory_mut(|memory| memory.toggle_popup(popup));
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
                ui.set_min_width(210.0);
                if theme::option(ui, &default, chosen.is_empty()) {
                    choice = Some(String::new());
                }
                for effort in &efforts {
                    if theme::option(ui, effort, *effort == chosen) {
                        choice = Some(effort.clone());
                    }
                }
            },
        );
        if let Some(effort) = choice {
            self.choose_effort(provider, effort);
        }
    }
}

/// Widths for texts that want `natural` and share `room`: the widest give way first, so the
/// narrow ones keep their whole text the longest.
fn shares(natural: &[f32], room: f32) -> Vec<f32> {
    if natural.iter().sum::<f32>() <= room {
        return natural.to_vec();
    }
    let mut wants = natural.to_vec();
    wants.sort_by(f32::total_cmp);
    let (mut left, mut count) = (room.max(0.0), wants.len());
    let mut cap = 0.0;
    for want in wants {
        let even = left / count as f32;
        if want > even {
            cap = even;
            break;
        }
        left -= want;
        count -= 1;
    }
    natural.iter().map(|want| want.min(cap)).collect()
}

/// What the user did with a listed conversation.
enum Row {
    Open,
    /// Put it in the archive, or with false take it out.
    Archive(bool),
}

/// One listed conversation. `state` is set for one going on unseen: true while it waits for
/// the user's answer. `archived` is set when it can be archived, and tells whether it is.
fn conversation(
    ui: &mut Ui,
    title: &str,
    provider: &str,
    active: bool,
    state: Option<bool>,
    idle: bool,
    archived: Option<bool>,
) -> Option<Row> {
    let size = vec2(ui.available_width(), 34.0);
    let sense = if idle { Sense::click() } else { Sense::hover() };
    let (row, response) = ui.allocate_exact_size(size, sense);
    let pointed = response.hovered() && idle || response.has_focus();
    let (prefix, color) = match (active, state, pointed) {
        (true, _, _) => (">_ ", theme::colors().body),
        (false, Some(true), _) => ("? ", theme::colors().warning),
        (false, Some(false), _) => ("* ", theme::colors().busy),
        (false, None, true) => ("", theme::colors().detail),
        (false, None, false) => ("", theme::colors().muted),
    };
    let title = title.replace(['\r', '\n'], " ");
    let text = format!("{prefix}{}", title.to_uppercase());
    let button = if archived.is_some() { theme::BOX } else { 0.0 };
    let galley = theme::single_line(ui.painter(), &text, 22.0, color, row.width() - 8.0 - button);
    let top = row.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(row.left(), top), galley, color);
    let kind = egui::WidgetType::SelectableLabel;
    response.widget_info(|| egui::WidgetInfo::selected(kind, idle, active, &title));
    let opened = response
        .on_hover_text(format!("{provider} · {title}"))
        .clicked();
    if let Some(archived) = archived {
        let (icon, hint) = if archived {
            (Icon::Unarchive, "Restore from archive")
        } else {
            (Icon::Archive, "Archive")
        };
        let center = pos2(row.right() - theme::BOX / 2.0, row.center().y);
        if theme::bare_icon_button(ui, icon, center, true, hint).clicked() {
            return Some(Row::Archive(!archived));
        }
    }
    opened.then_some(Row::Open)
}

/// The model server's state. Without room for the text only its colour remains.
fn chip(ui: &mut Ui, label: &str, color: Color32, full: bool) {
    let width = if full {
        theme::text_width(ui.painter(), label, 19.0) + 33.0
    } else {
        theme::BOX
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, theme::BOX), Sense::hover());
    let stroke = Stroke::new(theme::LINE, theme::colors().text);
    ui.painter()
        .rect_stroke(rect, 0.0, stroke, StrokeKind::Inside);
    let (dot, size) = if full {
        (pos2(rect.left() + 13.5, rect.center().y), 5.0)
    } else {
        (rect.center(), 8.0)
    };
    let dot = Rect::from_center_size(dot, egui::Vec2::splat(size));
    ui.painter().rect_filled(dot, 0.0, color);
    if full {
        let at = pos2(rect.left() + 22.0, rect.center().y);
        theme::text_at(ui.painter(), at, label, 19.0, theme::colors().text);
    }
    response.on_hover_text(format!("Model server: {}", label.to_lowercase()));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Draw the footer in one frame with these events.
    fn frame(ctx: &egui::Context, workspace: &mut Workspace, rect: Rect, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| workspace.footer(ui, rect));
        });
    }

    fn click(ctx: &egui::Context, workspace: &mut Workspace, rect: Rect, at: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, workspace, rect, vec![egui::Event::PointerMoved(at)]);
        frame(ctx, workspace, rect, vec![button(true)]);
        frame(ctx, workspace, rect, vec![button(false)]);
        frame(ctx, workspace, rect, Vec::new());
    }

    #[test]
    fn a_narrow_window_shows_one_side_panel_at_a_time() {
        let mut workspace = Workspace::default();
        let mut open = |width: f32, toggled: Option<Side>| {
            workspace.fit_panels(width);
            if let Some(side) = toggled {
                workspace.toggle_panel(side);
            }
            let (left, right) = workspace.panel_widths(width);
            assert!(width - left - right >= 330.0, "{width}: {left} {right}");
            (left > 0.0, right > 0.0)
        };
        assert_eq!(open(1000.0, None), (true, true));
        assert_eq!(open(640.0, None), (true, false));
        assert_eq!(open(640.0, Some(Side::Inspector)), (false, true));
        assert_eq!(open(640.0, Some(Side::Inspector)), (false, false));
        // What was chosen in the narrow window does not change the wide one.
        assert_eq!(open(750.0, None), (true, true));
        assert_eq!(open(750.0, Some(Side::Conversations)), (false, true));
        assert_eq!(open(640.0, None), (false, true));
    }

    /// The row has more choosers for an agent than for the local model, so a choice must not
    /// change the conversation while the row is being drawn.
    #[test]
    fn the_model_chooser_switches_between_the_local_model_and_the_agents() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Theme::Ember);
        let mut workspace = Workspace::default();
        let rect = Rect::from_min_max(pos2(0.0, 700.0), pos2(1200.0, 700.0 + theme::FOOTER));
        frame(&ctx, &mut workspace, rect, Vec::new());
        let settings = ctx.fonts(|fonts| {
            let text = "SETTINGS".to_owned();
            fonts
                .layout_no_wrap(text, theme::font(20.0), Color32::WHITE)
                .size()
                .x
        });
        let row = rect.top() + theme::SECTION + theme::BUTTON_HEIGHT / 2.0;
        let chooser = pos2(theme::INSET + settings + 22.0 + theme::GAP + 15.0, row);
        for wanted in [
            Provider::Codex,
            Provider::Local,
            Provider::Claude,
            Provider::Codex,
            Provider::Local,
        ] {
            // Each click closes the list, so it is opened again for the next place above it.
            let found = (1..12).any(|step| {
                click(&ctx, &mut workspace, rect, chooser);
                let option = pos2(chooser.x, rect.top() + 24.0 - 16.0 * step as f32);
                click(&ctx, &mut workspace, rect, option);
                workspace.chat.provider == wanted
            });
            assert!(found, "{} was not chosen", wanted.label());
        }
    }

    #[test]
    fn the_widest_choosers_give_way_first() {
        // Room for everything: each keeps its text.
        assert_eq!(shares(&[100.0, 40.0], 200.0), [100.0, 40.0]);
        // The wider ones give way evenly; the narrow one keeps its whole text.
        assert_eq!(shares(&[100.0, 40.0, 60.0], 150.0), [55.0, 40.0, 55.0]);
        assert_eq!(shares(&[100.0, 40.0, 60.0], 180.0), [80.0, 40.0, 60.0]);
        // Too little room: they share it evenly, and with none they are squares.
        assert_eq!(shares(&[100.0, 120.0], 60.0), [30.0, 30.0]);
        assert_eq!(shares(&[100.0, 120.0], -20.0), [0.0, 0.0]);
    }
}
