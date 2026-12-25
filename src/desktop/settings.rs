// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The settings popover above the footer.
use super::chat;
use super::theme::{self, button, pixel};
use crate::Agent;
use crate::agent::Setup;
use crate::model_settings::ModelSettings;
use eframe::egui::{self, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    General,
    Appearance,
    Model,
    Claude,
    Codex,
    Memory,
    Permissions,
    Terminals,
    Debug,
}

/// The agents whose clients SIECode runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Client {
    Claude,
    Codex,
}

impl Client {
    pub fn agent(self) -> Agent {
        match self {
            Self::Claude => Agent::Claude,
            Self::Codex => Agent::Codex,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

#[derive(Default)]
pub(super) struct Settings {
    page: Page,
    pub model: ModelSettings,
    pub archive: String,
    /// The rules saved for the open project, as `permissions` stores them.
    pub rules: Vec<String>,
    /// What the last check found for Claude Code and Codex, in that order. Empty until a
    /// check ends; a check fills it from another thread.
    pub setup: Arc<Mutex<[Option<Setup>; 2]>>,
    checking: bool,
    query: String,
    /// The memory map is being read for opening.
    pub map_loading: bool,
    /// Keep the last reading visible while a worker checks Codex session files.
    limits: [Option<crate::usage_limits::Limits>; 2],
    limits_read: [Option<std::time::Instant>; 2],
    codex_read: Option<std::thread::JoinHandle<Option<crate::usage_limits::Limits>>>,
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
    /// Find Claude Code and Codex and ask whether they are signed in.
    CheckSetup,
    Install(Client),
    SignIn(Client),
    /// Save the open conversation and its logs for analysing a problem.
    ExportDebug,
    /// Switch to a colour theme and keep it.
    Theme(theme::Theme),
    /// Show what the map and the project memory know as a network.
    MemoryMap,
    /// Give the project another terminal, or take one away.
    AddTerminal,
    RemoveTerminal(String),
}

/// What the buttons may do right now.
pub(super) struct Available {
    pub idle: bool,
    pub project: bool,
    /// The open project's terminals, by name.
    pub terminals: Vec<String>,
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
                let stroke = Stroke::new(theme::LINE, theme::colors().text);
                ui.painter()
                    .rect(rect, 0.0, theme::colors().card, stroke, StrokeKind::Inside);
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
                            Page::Appearance => appearance(ui),
                            Page::Model => self.model(ui, available),
                            Page::Claude => self.client(ui, Client::Claude).or(save(ui, available)),
                            Page::Codex => self.codex(ui, available),
                            Page::Memory => self.memory(ui, available),
                            Page::Permissions => self.permissions(ui, available),
                            Page::Terminals => terminals(ui, available),
                            Page::Debug => self.debug(ui, available),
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
        ui.painter().rect_filled(line, 0.0, theme::colors().edge);
        let mut ui = theme::area(ui, rect.shrink(10.0), "settings-nav", theme::column());
        ui.spacing_mut().item_spacing.y = 0.0;
        for (page, label) in [
            (Page::General, "GENERAL"),
            (Page::Appearance, "APPEARANCE"),
            (Page::Model, "LOCAL MODEL"),
            (Page::Claude, "CLAUDE CODE"),
            (Page::Codex, "CODEX"),
            (Page::Memory, "MEMORY"),
            (Page::Permissions, "PERMISSIONS"),
            (Page::Terminals, "TERMINALS"),
            (Page::Debug, "DEBUG"),
        ] {
            let active = self.page == page;
            let size = vec2(ui.available_width(), 38.0);
            let (row, response) = ui.allocate_exact_size(size, Sense::click());
            if active {
                let stroke = Stroke::new(theme::LINE, theme::colors().text);
                ui.painter().rect(
                    row,
                    0.0,
                    theme::colors().primary,
                    stroke,
                    StrokeKind::Inside,
                );
            } else if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(row, 0.0, theme::colors().hover);
            }
            let color = if active {
                theme::colors().text
            } else {
                theme::colors().muted
            };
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
            "Codex and Claude Code use their own installed and signed-in clients. Set them up on their pages and choose them beside SETTINGS.",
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

    /// The Codex client, and where the output of the commands it runs is shown.
    fn codex(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        let action = self.client(ui, Client::Codex);
        ui.add_space(22.0);
        title(ui, "COMMAND OUTPUT");
        ui.add_enabled_ui(available.idle, |ui| {
            check(
                ui,
                &mut self.model.output_panel,
                "Show command output in the OUTPUT section",
            );
        });
        notice(
            ui,
            "Codex and the local agent show a command's output while it runs. It always goes into the command's step in the conversation; this also shows the open conversation's output beside it. Claude Code gives a command's output only when it ends, in its step.",
        );
        action.or(save(ui, available))
    }

    /// Whether the agent's client is installed and signed in, and buttons that set it up.
    fn client(&mut self, ui: &mut Ui, client: Client) -> Option<Action> {
        title(ui, &client.name().to_uppercase());
        let index = client as usize;
        let found = self.setup.lock().expect("setup lock")[index]
            .as_ref()
            .map(|setup| {
                (
                    setup.program.clone(),
                    setup.version.clone(),
                    setup.signed_in,
                    setup.problem.clone(),
                )
            });
        let mut action = None;
        let Some((program, version, signed_in, problem)) = found else {
            notice(ui, "Checking…");
            if !self.checking {
                self.checking = true;
                action = Some(Action::CheckSetup);
            }
            return action;
        };
        self.checking = false;
        match &program {
            Some(program) => {
                notice(ui, &format!("Installed: {} {version}", program.display()));
                if signed_in {
                    notice(ui, "Signed in.");
                } else {
                    notice(
                        ui,
                        "Not signed in. Sign in once; SIECode then uses that account.",
                    );
                }
            }
            None => {
                notice(ui, &format!("Not installed: {problem}"));
                notice(
                    ui,
                    &format!(
                        "The installer runs in PowerShell:  {}",
                        client.agent().installer()
                    ),
                );
            }
        }
        if !problem.is_empty() && program.is_some() {
            notice(ui, &problem);
        }
        if program.is_some() {
            self.limits(ui, client);
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if program.is_none()
                && button(&format!("Install {}", client.name()))
                    .fill(theme::colors().primary)
                    .clicked(ui)
            {
                action = Some(Action::Install(client));
            }
            // A sign-in that expired still counts as signed in, so signing in again stays offered.
            let sign_in = match (program.is_some(), signed_in) {
                (false, _) => None,
                (true, false) => Some(button("Sign in").fill(theme::colors().primary)),
                (true, true) => Some(button("Sign in again")),
            };
            if sign_in.is_some_and(|button| button.clicked(ui)) {
                action = Some(Action::SignIn(client));
            }
            if button("Check again").clicked(ui) {
                *self.setup.lock().expect("setup lock") = Default::default();
                self.checking = false;
            }
        });
        notice(
            ui,
            "Installing and signing in open their own windows. Choose Check again when they finish.",
        );
        ui.add_space(16.0);
        let enabled = match client {
            Client::Claude => &mut self.model.claude_continue,
            Client::Codex => &mut self.model.codex_continue,
        };
        check(ui, enabled, "Continue automatically when possible.");
        notice(
            ui,
            "If the five-hour limit interrupts work, continue once after the reported reset. Keep this conversation open. Turn this off to cancel. Normal permissions still apply.",
        );
        action
    }

    /// The five-hour and weekly limits of the agent's account, as the agent last reported them.
    fn limits(&mut self, ui: &mut Ui, client: Client) {
        let index = client as usize;
        if client == Client::Codex
            && let Some(worker) = self.codex_read.take()
        {
            if worker.is_finished() {
                if let Ok(result) = worker.join() {
                    self.limits[index] = result;
                }
            } else {
                self.codex_read = Some(worker);
            }
        }
        if self.limits_read[index]
            .is_none_or(|read| read.elapsed() >= std::time::Duration::from_secs(5))
        {
            match client {
                Client::Claude => self.limits[index] = crate::usage_limits::claude(),
                Client::Codex if self.codex_read.is_none() => {
                    self.codex_read = Some(std::thread::spawn(crate::usage_limits::codex));
                }
                Client::Codex => {}
            }
            self.limits_read[index] = Some(std::time::Instant::now());
        }
        let checking = client == Client::Codex && self.codex_read.is_some();
        ui.ctx().request_repaint_after(if checking {
            std::time::Duration::from_millis(100)
        } else {
            std::time::Duration::from_secs(5)
        });
        ui.add_space(18.0);
        title(ui, "USAGE LIMITS");
        let Some(limits) = &self.limits[index] else {
            notice(
                ui,
                match client {
                    Client::Claude => {
                        "Claude Code reports its limits with every turn. They show here after its first turn in SIECode."
                    }
                    Client::Codex if checking => "Checking Codex usage…",
                    Client::Codex => "Usage appears after Codex reports its first limits.",
                },
            );
            return;
        };
        let now = crate::usage_limits::now();
        for (name, window) in [("5 HOURS", &limits.five_hours), ("WEEK", &limits.week)] {
            let Some(window) = window else {
                continue;
            };
            limit_bar(ui, name, window, now);
        }
        let seen = crate::usage_limits::local_time(limits.seen_at);
        let about = match client {
            Client::Claude => format!(
                "As Claude Code reported at {seen}. It updates with every Claude Code turn in SIECode; use elsewhere counts but shows after the next turn here."
            ),
            Client::Codex => {
                format!("Last reported by Codex at {seen}. Includes usage outside SIECode.")
            }
        };
        notice(ui, &about);
    }

    fn debug(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "DEBUG");
        // A problem report names the version, so it can be matched to its source.
        let version = concat!("This is SIECode ", env!("CARGO_PKG_VERSION"), ".");
        notice(ui, version);
        ui.add_enabled_ui(available.idle, |ui| {
            check(ui, &mut self.model.trace, "Record agent traffic");
        });
        notice(
            ui,
            "Writes everything SIECode and Codex or Claude Code say to each other to .siecode/debug/agent-traffic.log in the project. It holds source code and command output, and stays on this computer.",
        );
        ui.add_enabled_ui(available.idle, |ui| {
            check(ui, &mut self.model.debug_learning, "Debug learning");
        });
        notice(
            ui,
            "Asks Claude Code, Codex and the local agent to report at the end of each turn what in SIECode slowed them down and what would help. SIECode also notes what each turn's tool calls were, such as how many asked the map, and waste it measures itself, such as repeated or failed calls. Both go to .siecode/debug/siecode-feedback.md in the project, not into the conversation. Each report costs a little of the agent's usage. Applies to agents started after the change.",
        );
        let mut action = save(ui, available);
        ui.add_space(18.0);
        title(ui, "SESSION FOR ANALYSIS");
        notice(
            ui,
            "Saves the open conversation, the activity, the recorded traffic and the agent's own session log as a zip on the Desktop, for analysing what went wrong.",
        );
        ui.add_space(6.0);
        if button("Save session for analysis")
            .enabled(available.idle && available.project)
            .clicked(ui)
        {
            action = Some(Action::ExportDebug);
        }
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
        title(ui, "MEMORY MAP");
        notice(
            ui,
            "See what SIECode knows about the project: its files and how they use each other, and the facts agents have learned, with the files each one cites.",
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if button("Open memory map")
                .fill(theme::colors().primary)
                .enabled(available.idle && available.project)
                .clicked(ui)
            {
                action = Some(Action::MemoryMap);
            }
            if self.map_loading {
                ui.add_space(10.0);
                ui.label(
                    pixel("Reading the project map and learned facts…", 19.0)
                        .color(theme::colors().busy),
                );
            }
        });
        ui.add_space(18.0);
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
                .fill(theme::colors().primary)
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
        chat::output(ui, &self.archive, theme::colors().detail);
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
        ui.add_space(22.0);
        title(ui, "CHANGES");
        check(ui, &mut self.model.auto_approve, "Auto approve changes");
        notice(
            ui,
            "When on, the agent's changes are approved as each of its turns ends, so long sessions do not wait for your review. An approved change can no longer be reverted from the Changes list; a change that conflicts with your own edits still waits for you.",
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

/// The project's terminals. Each is a section of the right panel; the first is always there.
fn terminals(ui: &mut Ui, available: &Available) -> Option<Action> {
    title(ui, "TERMINALS");
    notice(
        ui,
        "Each terminal is a section of the right panel with its own shell in the project: PowerShell, in the project folder. A folder you change to stays for the next command, and a line typed while a command runs goes to that command. Agents can read what the terminals show, so you can ask them about an error you see there.",
    );
    notice(
        ui,
        "Programs write into the terminal as into a file: full-screen programs and single key presses do not work yet. The stop button beside the line ends the running command and everything it started.",
    );
    if !available.project {
        notice(ui, "Open a project to give it terminals.");
        return None;
    }
    let mut action = None;
    ui.add_space(6.0);
    for name in &available.terminals {
        ui.horizontal(|ui| {
            let removable = name != crate::terminal::FIRST;
            if button("Remove").enabled(removable).clicked(ui) {
                action = Some(Action::RemoveTerminal(name.clone()));
            }
            ui.add(egui::Label::new(pixel(name, 19.0)).truncate());
        });
    }
    ui.add_space(6.0);
    if button("Add terminal")
        .fill(theme::colors().primary)
        .clicked(ui)
    {
        action = Some(Action::AddTerminal);
    }
    action
}

/// The themes, each with its own colours beside its name. Choosing one applies it at once.
fn appearance(ui: &mut Ui) -> Option<Action> {
    title(ui, "THEME");
    let mut chosen = None;
    let current = theme::current();
    let colors = theme::colors();
    for each in theme::Theme::ALL {
        let active = each == current;
        let size = vec2(ui.available_width(), 46.0);
        let (row, response) = ui.allocate_exact_size(size, Sense::click());
        if active {
            let stroke = Stroke::new(theme::LINE, colors.text);
            ui.painter()
                .rect(row, 0.0, colors.primary, stroke, StrokeKind::Inside);
        } else if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(row, 0.0, colors.hover);
        }
        // A strip of the theme's own colours: ground, panel, actions and text.
        let own = each.palette();
        let swatches = [own.base, own.card, own.primary, own.accent, own.text];
        let mut at = row.left_center() + vec2(12.0, -11.0);
        for color in swatches {
            let swatch = Rect::from_min_size(at, vec2(22.0, 22.0));
            ui.painter().rect(
                swatch,
                0.0,
                color,
                Stroke::new(1.0_f32, colors.edge),
                StrokeKind::Inside,
            );
            at.x += 22.0;
        }
        let color = if active { colors.text } else { colors.muted };
        let name = row.left_center() + vec2(12.0 + 22.0 * 5.0 + 16.0, 0.0);
        theme::text_at(ui.painter(), name, each.name(), 22.0, color);
        let kind = egui::WidgetType::RadioButton;
        response.widget_info(|| egui::WidgetInfo::selected(kind, true, active, each.name()));
        if response.clicked() && !active {
            chosen = Some(Action::Theme(each));
        }
        ui.add_space(6.0);
    }
    notice(
        ui,
        "The theme changes at once and is kept for the next start.",
    );
    chosen
}

fn save(ui: &mut Ui, available: &Available) -> Option<Action> {
    ui.add_space(11.0);
    button("Save settings")
        .fill(theme::colors().primary)
        .enabled(available.idle)
        .clicked(ui)
        .then_some(Action::Save)
}

/// One limit window as a bar: how much is used and when it starts again.
fn limit_bar(ui: &mut Ui, name: &str, window: &crate::usage_limits::Window, now: i64) {
    let colors = theme::colors();
    let reset = window.resets_at <= now;
    let used = if reset {
        0.0
    } else {
        window.used.clamp(0.0, 100.0)
    };
    let when = crate::usage_limits::local_time(window.resets_at);
    let text = if reset {
        format!("reset at {when}; no use reported since")
    } else {
        format!("{used:.0}% used · resets {when}")
    };
    // The name and numbers first, wrapping in a narrow window, and the bar under them.
    ui.horizontal_wrapped(|ui| {
        ui.label(pixel(name, 19.0).color(colors.label));
        ui.add_space(8.0);
        ui.label(pixel(text, 19.0).color(colors.notice));
    });
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
    ui.painter().rect(
        bar,
        0.0,
        colors.card,
        Stroke::new(theme::LINE, colors.edge),
        StrokeKind::Inside,
    );
    let fill = if used >= 90.0 {
        colors.bad
    } else if used >= 70.0 {
        colors.busy
    } else {
        colors.good
    };
    let filled = Rect::from_min_size(bar.min, vec2(bar.width() * used / 100.0, bar.height()));
    ui.painter().rect_filled(filled.shrink(2.0), 0.0, fill);
    ui.add_space(10.0);
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(pixel(text, 24.0));
    ui.add_space(16.0);
}

fn notice(ui: &mut Ui, text: &str) {
    ui.add_space(5.0);
    ui.add(egui::Label::new(pixel(text, 19.0).color(theme::colors().notice)).wrap());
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
        theme::colors().text
    } else {
        theme::colors().edge
    };
    ui.painter().rect(
        mark,
        0.0,
        theme::colors().card,
        Stroke::new(theme::LINE, edge),
        StrokeKind::Inside,
    );
    if *value {
        ui.painter()
            .rect_filled(mark.shrink(5.0), 0.0, theme::colors().text);
    }
    let at = row.left_center() + vec2(28.0, 0.0);
    theme::text_at(ui.painter(), at, label, 19.0, theme::colors().text);
    let kind = egui::WidgetType::Checkbox;
    response.widget_info(|| egui::WidgetInfo::selected(kind, ui.is_enabled(), *value, label));
}

fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> egui::Response {
    let name = ui.label(pixel(label, 19.0).color(theme::colors().label));
    let response = search_field(ui, value, hint);
    ui.add_space(8.0);
    response.labelled_by(name.id)
}

/// The one-line input box of the settings, also used where a view takes a search.
pub(super) fn search_field(ui: &mut Ui, value: &mut String, hint: &str) -> egui::Response {
    ui.scope(|ui| {
        // TextEdit draws its frame with the general edge colours.
        ui.visuals_mut().extreme_bg_color = theme::colors().card;
        ui.visuals_mut().selection.stroke = Stroke::new(theme::LINE, theme::colors().text);
        ui.add(
            egui::TextEdit::singleline(value)
                .font(theme::font(19.0))
                .margin(egui::Margin::symmetric(7, 7))
                .desired_width(f32::INFINITY)
                // As high as a button, so the two line up in a row.
                .min_size(egui::vec2(0.0, theme::BUTTON_HEIGHT))
                .vertical_align(egui::Align::Center)
                .hint_text(pixel(hint, 19.0).color(theme::colors().hint)),
        )
    })
    .inner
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
