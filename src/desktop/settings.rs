// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The settings popover above the footer.
use super::chat;
use super::theme::{self, button, pixel};
use crate::Agent;
use crate::agent::Setup;
use crate::labels::{self, Entry, Label, Survey};
use crate::local_model::{self, Problem};
use crate::model_settings::{Endpoint, ModelSettings, server_address};
use crate::project_search::{Part, Usage};
use eframe::egui::{self, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    Project,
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
    /// The external server's address and key while they are typed. They count from saving, so
    /// a half-typed address is never contacted.
    server: Option<String>,
    key: String,
    /// What the last connection test found. A test fills it from another thread.
    tested: Arc<Mutex<Option<String>>>,
    pub archive: String,
    /// How much of the project the index holds, or why that could not be read. A worker fills
    /// it once the memory page has asked.
    pub index: Arc<Mutex<Option<Result<Usage, String>>>>,
    index_asked: bool,
    /// What the project's folders and files are called. A worker fills it as with the index.
    pub labels: Arc<Mutex<Reading>>,
    labels_asked: bool,
    /// A folder or pattern while it is typed.
    pattern: String,
    /// The pattern whose files are listed.
    listed: Option<String>,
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

/// The labels as last read, and whether a worker is reading or changing them.
#[derive(Default)]
pub(super) struct Reading {
    pub survey: Option<Result<Survey, String>>,
    pub busy: bool,
}

pub(super) enum Action {
    Save,
    Import,
    /// Ask the external server as typed for its models.
    TestServer,
    /// Choose a file of the local model in a file dialog.
    Browse(ModelFile),
    /// Remove the saved key of the external server.
    ForgetKey,
    Start,
    Stop,
    Terminal,
    Search(String),
    SearchSource(String),
    RebuildSource,
    /// Read how much of the project the index holds.
    ReadIndex,
    /// Look through the project's labels, after giving a pattern a label or taking it away.
    Labels(Option<(String, Option<Label>)>),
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

/// The files the local model's settings name.
#[derive(Clone, Copy)]
pub(super) enum ModelFile {
    Executable,
    Model,
    Projector,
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
    /// The external server's address as typed, or as saved.
    fn typed_server(&self) -> &str {
        self.server.as_deref().unwrap_or(&self.model.server_url)
    }

    /// Save the settings, and a newly typed API key in Windows Credential Manager.
    pub fn save(&mut self) -> Result<(), String> {
        let mut model = self.model.clone();
        if model.external {
            model.server_url = server_address(self.typed_server())?;
        }
        model.validate()?;
        let key = self.key.trim();
        if model.external && !key.is_empty() {
            crate::credentials::write(&model.server_url, key)?;
        }
        model.save()?;
        self.model = model;
        self.server = None;
        self.key.clear();
        Ok(())
    }

    /// The index may have changed, so the memory page reads its state again.
    pub fn refresh_index(&mut self) {
        // A slow earlier reading keeps the old place and cannot replace a later one.
        self.index = Arc::default();
        self.index_asked = false;
    }

    /// Another project may be open, or its files may have changed.
    pub fn refresh_labels(&mut self) {
        self.labels = Arc::default();
        self.labels_asked = false;
        self.listed = None;
    }

    /// Look through the labels in a worker, after a change to one of them.
    pub fn read_labels(
        &mut self,
        ctx: &egui::Context,
        project: PathBuf,
        change: Option<(String, Option<Label>)>,
    ) {
        let reading = Arc::clone(&self.labels);
        reading.lock().expect("labels lock").busy = true;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let changed = change.map_or(Ok(()), |(pattern, label)| {
                labels::set(&project, &pattern, label)
            });
            let survey = changed.and_then(|()| labels::survey(&project));
            *reading.lock().expect("labels lock") = Reading {
                survey: Some(survey),
                busy: false,
            };
            ctx.request_repaint();
        });
    }

    /// Try the typed address and key without saving them.
    pub fn test_server(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let endpoint = Endpoint {
            base: server_address(self.typed_server())?,
            external: true,
        };
        let key = Some(self.key.trim().to_owned()).filter(|key| !key.is_empty());
        let settings = ModelSettings {
            external: true,
            server_url: endpoint.base.clone(),
            ..self.model.clone()
        };
        let tested = Arc::new(Mutex::new(Some("Connecting…".to_owned())));
        // A later test has its own result, so a slow earlier one cannot replace it.
        self.tested = Arc::clone(&tested);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match local_model::check(&endpoint, key.as_deref()) {
                Ok(models) => {
                    let models = local_model::with_context(models, &endpoint, key.as_deref());
                    describe_models(models, &settings)
                }
                Err(Problem::Key) => "The server answers, but did not accept the API key.".into(),
                Err(problem) => problem.to_string(),
            };
            *tested.lock().expect("server test lock") = Some(result);
            ctx.request_repaint();
        });
        Ok(())
    }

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
                            Page::Project => self.project(ui, available),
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
            (Page::Project, "PROJECT"),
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

    /// What the parts of the project are for, which decides how the map treats them.
    fn project(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "FOLDERS AND FILES");
        notice(
            ui,
            "Tell SIECode what parts of the project are for. Tests are listed apart from the code they check. An archive stays searchable but is left out of duplicates, impact and edit warnings. Ignored files are not indexed at all. Project code is treated as ordinary code whatever its name says.",
        );
        if !available.project {
            notice(ui, "Open a project to label its folders.");
            return None;
        }
        let mut action = None;
        if !self.labels_asked {
            self.labels_asked = true;
            action = Some(Action::Labels(None));
        }
        let reading = Arc::clone(&self.labels);
        let reading = reading.lock().expect("labels lock");
        let idle = !reading.busy;
        match &reading.survey {
            None => notice(ui, "Reading the project…"),
            Some(Err(error)) => {
                notice(ui, error);
                if button("Try again").enabled(idle).clicked(ui) {
                    action = Some(Action::Labels(None));
                }
            }
            Some(Ok(survey)) => {
                for (heading, entries, change) in [
                    ("Added by you", &survey.saved, Change::Remove),
                    ("Found automatically", &survey.automatic, Change::Exclude),
                    ("Suggested, not in use", &survey.suggested, Change::Add),
                ] {
                    if entries.is_empty() {
                        continue;
                    }
                    ui.add_space(8.0);
                    ui.label(pixel(heading, 19.0).color(theme::colors().label));
                    for entry in entries {
                        let chosen = label_row(ui, entry, change, idle, &mut self.listed);
                        action = action.or(chosen);
                    }
                }
                if !reading.busy && survey.saved.is_empty() && survey.automatic.is_empty() {
                    notice(
                        ui,
                        "Nothing is labelled yet, so every file is ordinary code or text.",
                    );
                }
            }
        }
        ui.add_space(14.0);
        field(
            ui,
            "Folder, file or pattern",
            &mut self.pattern,
            "Tools/Checks/ or *Checks.cs",
        );
        let typed = self.pattern.trim().to_owned();
        ui.horizontal_wrapped(|ui| {
            for (name, label) in [
                ("Add as tests", Label::Tests),
                ("Add as archive", Label::Archive),
                ("Ignore", Label::Ignore),
                ("Project code", Label::Code),
            ] {
                let ready = idle && !typed.is_empty();
                if button(name).enabled(ready).clicked(ui) {
                    action = Some(Action::Labels(Some((typed.clone(), Some(label)))));
                    self.pattern.clear();
                }
            }
        });
        notice(
            ui,
            "Patterns work as in .gitignore. Labels are kept in the project's .siecode folder on this computer.",
        );
        action
    }

    fn general(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "AGENT");
        ui.add_enabled_ui(available.idle, |ui| {
            let model = &mut self.model;
            defaulted(ui, "Step limit", &mut model.step_limit, 0, "No limit");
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
            "Asks Claude Code, Codex and the local agent to report at the end of each turn what in SIECode slowed them down and what would help. SIECode also notes what each turn's tool calls were, such as how many asked the map, and waste it measures itself, such as repeated or failed calls. Both go to .siecode/debug/siecode-feedback.md in the project, not into the conversation. Beside it, edit-check.log records what SIECode checked after each edit and command, how long it took and what it told the agent. Each report costs a little of the agent's usage. Applies to agents started after the change.",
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

    /// The model server someone else runs, on this computer or another one.
    fn external(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        ui.add_enabled_ui(available.idle, |ui| {
            let mut server = self.typed_server().to_owned();
            let hint = "http://192.168.0.10:8792/v1";
            if field(ui, "Server address", &mut server, hint).changed() {
                self.server = Some(server);
            }
            let hint = "Leave empty to keep the saved key";
            secret(ui, "API key", &mut self.key, hint);
            let model = &mut self.model;
            let hint = "As the server reports";
            let label = "Context size in tokens";
            defaulted(ui, label, &mut model.external_context, 0, hint);
            let hint = "The server decides";
            optional(ui, "Temperature", &mut model.external_temperature, hint);
            compaction(ui, model);
        });
        notice(
            ui,
            "For any server with an OpenAI-compatible API, such as Strata or llama-server. SIECode uses the model the server has loaded and fits the prompt and reply to its context. If the server offers several, choose one beside SETTINGS.",
        );
        notice(
            ui,
            "Your prompts, source code, images and the API key go to this server unencrypted over HTTP, so only local network and VPN addresses are accepted. The key is kept in Windows Credential Manager for this address.",
        );
        let mut action = save(ui, available);
        ui.horizontal_wrapped(|ui| {
            if button("Test connection")
                .enabled(available.idle)
                .clicked(ui)
            {
                action = Some(Action::TestServer);
            }
            let saved = self.server.is_none() && !self.model.server_url.is_empty();
            if button("Remove saved key")
                .enabled(available.idle && saved)
                .clicked(ui)
            {
                action = Some(Action::ForgetKey);
            }
        });
        let tested = self.tested.lock().expect("server test lock").clone();
        if let Some(tested) = tested {
            notice(ui, &tested);
        }
        action
    }

    fn model(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        title(ui, "INFERENCE");
        ui.add_enabled_ui(available.idle, |ui| {
            let label = "Connect to a model server";
            check(ui, &mut self.model.external, label);
        });
        ui.add_space(8.0);
        if self.model.external {
            return self.external(ui, available);
        }
        let mut browse = None;
        ui.add_enabled_ui(available.idle, |ui| {
            let model = &mut self.model;
            defaulted(
                ui,
                "Endpoint port (http://127.0.0.1:port/v1)",
                &mut model.port,
                ModelSettings::default().port,
                "8080",
            );
            text(
                ui,
                "Model alias",
                &mut model.alias,
                "Discover automatically",
            );
            for (label, value, hint, file) in [
                (
                    "llama-server executable",
                    &mut model.executable,
                    "Found on PATH",
                    ModelFile::Executable,
                ),
                (
                    "Local GGUF model",
                    &mut model.model_file,
                    "Leave empty to use Hugging Face",
                    ModelFile::Model,
                ),
            ] {
                if path(ui, label, value, hint) {
                    browse = Some(Action::Browse(file));
                }
            }
            text(
                ui,
                "Hugging Face model",
                &mut model.hf_model,
                "owner/repository:quant",
            );
            if path(
                ui,
                "Multimodal projector (.gguf, enables vision)",
                &mut model.projector,
                "Path to compatible mmproj GGUF",
            ) {
                browse = Some(Action::Browse(ModelFile::Projector));
            }
            let hint = "llama-server decides";
            defaulted(
                ui,
                "Server context tokens",
                &mut model.server_context,
                0,
                hint,
            );
            let hint = "Fitted to the context";
            let label = "Active prompt budget (approximate tokens)";
            defaulted(ui, label, &mut model.prompt_budget, 0, hint);
            let hint = "Up to a quarter of the context";
            defaulted(ui, "Max generation tokens", &mut model.max_tokens, 0, hint);
            compaction(ui, model);
            optional(
                ui,
                "Temperature",
                &mut model.temperature,
                "llama-server decides",
            );
        });
        notice(
            ui,
            "Restart the model server after changing its settings. Images are sent only to the local endpoint.",
        );
        let mut action = save(ui, available).or(browse);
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
        title(ui, "PROJECT INDEX");
        action = action.or(self.project_index(ui, available));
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
        });
        ui.add_space(8.0);
        chat::output(ui, &self.archive, theme::colors().detail);
        action
    }

    /// What fills the index that the map and the searches read.
    fn project_index(&mut self, ui: &mut Ui, available: &Available) -> Option<Action> {
        notice(
            ui,
            "The searchable copy of the project's text that agents ask instead of reading every file. It is brought up to date before each question.",
        );
        if !available.project {
            notice(ui, "Open a project to see its index.");
            return None;
        }
        let mut action = None;
        if !self.index_asked {
            self.index_asked = true;
            action = Some(Action::ReadIndex);
        }
        let mut left_out = None;
        match &*self.index.lock().expect("index lock") {
            None => notice(ui, "Reading the index…"),
            Some(Err(error)) => notice(ui, error),
            Some(Ok(usage)) if usage.code.files + usage.data.files == 0 => {
                notice(ui, "This project has not been indexed yet.");
            }
            Some(Ok(usage)) => {
                for (label, value) in index_rows(usage) {
                    fact(ui, label, &value);
                }
                left_out = left_out_text(usage);
            }
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if button("Index project").enabled(available.idle).clicked(ui) {
                action = Some(Action::RebuildSource);
            }
            if button("Show left out")
                .enabled(left_out.is_some())
                .clicked(ui)
            {
                self.archive = left_out.unwrap_or_default();
            }
        });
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

/// What the button of a label's row does.
#[derive(Clone, Copy)]
enum Change {
    Remove,
    Exclude,
    Add,
}

impl Change {
    fn name(self) -> &'static str {
        match self {
            Self::Remove => "Remove",
            Self::Exclude => "Exclude",
            Self::Add => "Add",
        }
    }

    /// The label that the entry's pattern has afterwards.
    fn label(self, entry: &Entry) -> Option<Label> {
        match self {
            Self::Remove => None,
            Self::Exclude => Some(Label::Code),
            Self::Add => Some(entry.label),
        }
    }
}

/// What a pattern covers, on one line.
fn describe_entry(entry: &Entry) -> String {
    let pattern = entry.pattern.trim_start_matches('/');
    let title = entry.label.title();
    match entry.files.len() {
        0 if entry.label == Label::Ignore => format!("{pattern} · {title}"),
        1 => format!("{pattern} · {title} · 1 file"),
        files => format!("{pattern} · {title} · {files} files"),
    }
}

/// One pattern with its label and buttons, and its files below it while they are listed.
fn label_row(
    ui: &mut Ui,
    entry: &Entry,
    change: Change,
    idle: bool,
    listed: &mut Option<String>,
) -> Option<Action> {
    const SHOWN: usize = 100;
    let mut action = None;
    let open = listed.as_deref() == Some(&entry.pattern);
    ui.horizontal(|ui| {
        if button(change.name()).enabled(idle).clicked(ui) {
            let changed = (entry.pattern.clone(), change.label(entry));
            action = Some(Action::Labels(Some(changed)));
        }
        let name = if open { "Hide" } else { "Show" };
        let files = !entry.files.is_empty();
        if button(name).enabled(files).clicked(ui) {
            *listed = (!open).then(|| entry.pattern.clone());
        }
        ui.add(egui::Label::new(pixel(describe_entry(entry), 19.0)).truncate());
    });
    if open {
        // One file can be taken out of what already counts as something else.
        let taken = !matches!(change, Change::Add) && entry.label != Label::Code;
        for path in entry.files.iter().take(SHOWN) {
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                if taken && button("Exclude").enabled(idle).clicked(ui) {
                    let changed = (format!("/{path}"), Some(Label::Code));
                    action = Some(Action::Labels(Some(changed)));
                }
                ui.add(egui::Label::new(pixel(path, 17.0)).truncate());
            });
        }
        if entry.files.len() > SHOWN {
            let more = format!("… and {} more", entry.files.len() - SHOWN);
            notice(ui, &more);
        }
    }
    action
}

/// Each part of the index: its name, and how full and how complete it is.
fn index_rows(usage: &Usage) -> Vec<(&'static str, String)> {
    const MB: f64 = 1024.0 * 1024.0;
    let row = |part: &Part, limited: bool| {
        let bytes = part.bytes as f64;
        // A small project's part would otherwise read 0.0 MB, as if nothing were indexed.
        let mut size = if part.bytes > 0 && bytes < 0.1 * MB {
            format!("{:.0} KB", (bytes / 1024.0).ceil())
        } else {
            format!("{:.1} MB", bytes / MB)
        };
        if limited {
            size = format!("{size} of {:.0} MB", part.limit as f64 / MB);
        }
        match part.left_out.len() {
            0 => format!("{size} · all indexed"),
            1 => format!("{size} · 1 file left out"),
            more => format!("{size} · {more} files left out"),
        }
    };
    let mut rows = vec![
        ("Project code", row(&usage.code, false)),
        ("Project data", row(&usage.data, true)),
    ];
    if usage.scratch.files + usage.scratch.left_out.len() > 0 {
        rows.push(("Scratch", row(&usage.scratch, true)));
    }
    rows
}

/// The files the index knows only by name, for the page's output. None when it has them all.
fn left_out_text(usage: &Usage) -> Option<String> {
    const SHOWN: usize = 200;
    let mut text = String::new();
    for (part, title) in [
        (&usage.code, "Project code"),
        (&usage.data, "Project data"),
        (
            &usage.scratch,
            "Scratch, in folders for temporary work that Git does not track",
        ),
    ] {
        if part.left_out.is_empty() {
            continue;
        }
        let _ = writeln!(text, "{title}:");
        for path in part.left_out.iter().take(SHOWN) {
            let _ = writeln!(text, "  {path}");
        }
        if part.left_out.len() > SHOWN {
            let _ = writeln!(text, "  … and {} more", part.left_out.len() - SHOWN);
        }
    }
    (!text.is_empty()).then_some(text)
}

/// When SIECode compacts the context, whichever server runs the model.
fn compaction(ui: &mut Ui, model: &mut ModelSettings) {
    defaulted(
        ui,
        "Compaction threshold (50–95 %)",
        &mut model.compact_percent,
        ModelSettings::default().compact_percent,
        "80",
    );
}

/// What a tested server offers, and whether the settings can use it.
fn describe_models(models: Vec<local_model::Model>, settings: &ModelSettings) -> String {
    let names: Vec<_> = models.iter().map(|model| model.id.as_str()).collect();
    let offered = format!("Connected. Models: {}.", names.join(", "));
    let fitted = local_model::choose(models, settings).and_then(|model| {
        let fitted = settings.fitted(model.context)?;
        Ok(format!(
            "{offered} {} runs with {} tokens: up to {} for the prompt and {} for the reply.",
            model.id, fitted.server_context, fitted.prompt_budget, fitted.max_tokens
        ))
    });
    fitted.unwrap_or_else(|error| format!("{offered} {error}"))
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

/// A name and its value on one line.
fn fact(ui: &mut Ui, label: &str, value: &str) {
    let size = vec2(ui.available_width(), 24.0);
    let (row, response) = ui.allocate_exact_size(size, Sense::hover());
    let colors = theme::colors();
    theme::text_at(ui.painter(), row.left_center(), label, 19.0, colors.label);
    let at = row.left_center() + vec2(130.0, 0.0);
    theme::text_at(ui.painter(), at, value, 19.0, colors.text);
    let said = format!("{label}: {value}");
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), &said));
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
    labelled(ui, label, value, hint, false)
}

/// A field that shows dots instead of its text.
fn secret(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    labelled(ui, label, value, hint, true);
}

fn labelled(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    hidden: bool,
) -> egui::Response {
    let name = ui.label(pixel(label, 19.0).color(theme::colors().label));
    let response = input(ui, value, hint, hidden);
    ui.add_space(8.0);
    response.labelled_by(name.id)
}

/// The one-line input box of the settings, also used where a view takes a search.
pub(super) fn search_field(ui: &mut Ui, value: &mut String, hint: &str) -> egui::Response {
    input(ui, value, hint, false)
}

fn input(ui: &mut Ui, value: &mut String, hint: &str, hidden: bool) -> egui::Response {
    ui.scope(|ui| {
        // TextEdit draws its frame with the general edge colours.
        ui.visuals_mut().extreme_bg_color = theme::colors().card;
        ui.visuals_mut().selection.stroke = Stroke::new(theme::LINE, theme::colors().text);
        ui.add(
            egui::TextEdit::singleline(value)
                .password(hidden)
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

/// A path with a button that chooses it in a file dialog. Returns whether it was pressed.
fn path(ui: &mut Ui, label: &str, value: &mut PathBuf, hint: &str) -> bool {
    let mut shown = value.to_string_lossy().into_owned();
    let name = ui.label(pixel(label, 19.0).color(theme::colors().label));
    let browse = button("Browse").enabled(ui.is_enabled());
    let pressed = ui
        .horizontal(|ui| {
            let taken = browse.width(ui.painter()) + ui.spacing().item_spacing.x;
            let room = vec2(ui.available_width() - taken, theme::BUTTON_HEIGHT);
            let input = ui.allocate_ui(room, |ui| input(ui, &mut shown, hint, false));
            if input.inner.labelled_by(name.id).changed() {
                // Explorer's "Copy as path" adds quotation marks.
                *value = shown.trim().trim_matches('"').into();
            }
            browse.clicked(ui)
        })
        .inner;
    ui.add_space(8.0);
    pressed
}

/// A number whose default is shown as the hint of an empty field.
fn defaulted<T: FromStr + ToString + Copy + PartialEq>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    default: T,
    hint: &str,
) {
    let mut chosen = Some(*value).filter(|value| *value != default);
    optional(ui, label, &mut chosen, hint);
    *value = chosen.unwrap_or(default);
}

/// A number field that may be left empty; the hint says what that means. Keeps unfinished input
/// while the field is edited, and only accepts valid numbers.
fn optional<T: FromStr + ToString + Copy>(
    ui: &mut Ui,
    label: &str,
    value: &mut Option<T>,
    hint: &str,
) {
    let id = ui.id().with(("number", label));
    let mut shown = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_else(|| value.map_or_else(String::new, |value| value.to_string()));
    let response = field(ui, label, &mut shown, hint);
    if response.changed() {
        let typed = shown.trim();
        if typed.is_empty() {
            *value = None;
        } else if let Ok(parsed) = typed.replace(',', ".").parse() {
            *value = Some(parsed);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_row_tells_what_a_pattern_covers_and_what_its_button_does() {
        let entry = |pattern: &str, label, files: usize| Entry {
            pattern: pattern.into(),
            label,
            files: vec!["a.cs".into(); files],
        };
        let checks = entry("/Tools/Checks/", Label::Tests, 2);
        assert_eq!(describe_entry(&checks), "Tools/Checks/ · Tests · 2 files");
        assert_eq!(
            describe_entry(&entry("/.tmp/", Label::Ignore, 0)),
            ".tmp/ · Ignored"
        );
        assert_eq!(Change::Add.label(&checks), Some(Label::Tests));
        assert_eq!(Change::Exclude.label(&checks), Some(Label::Code));
        assert_eq!(Change::Remove.label(&checks), None);
    }

    #[test]
    fn the_index_page_tells_what_was_left_out_and_hides_absent_scratch() {
        const MB: u64 = 1024 * 1024;
        let part = |files, bytes, limit, left_out: &[&str]| Part {
            files,
            bytes,
            limit,
            left_out: left_out.iter().map(|path| (*path).to_owned()).collect(),
        };
        let mut usage = Usage {
            code: part(9, 12 * MB + MB / 2, 256 * MB, &[]),
            data: part(4, 44 * MB, 64 * MB, &["map.json"]),
            scratch: part(0, 0, 8 * MB, &[]),
        };
        assert_eq!(
            index_rows(&usage),
            [
                ("Project code", "12.5 MB · all indexed".to_owned()),
                (
                    "Project data",
                    "44.0 MB of 64 MB · 1 file left out".to_owned()
                ),
            ]
        );
        assert_eq!(
            left_out_text(&usage).unwrap(),
            "Project data:\n  map.json\n"
        );
        usage.scratch.left_out = vec!["trial/a.py".into(), "trial/b.py".into()];
        assert_eq!(
            index_rows(&usage)[2],
            ("Scratch", "0.0 MB of 8 MB · 2 files left out".to_owned())
        );
        usage.code.bytes = 1500;
        assert_eq!(index_rows(&usage)[0].1, "2 KB · all indexed");
        usage.data.left_out.clear();
        usage.scratch.left_out.clear();
        assert_eq!(left_out_text(&usage), None);
    }
}
