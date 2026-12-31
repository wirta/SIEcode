// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The window: its state, background tasks and their events. The submodules draw it.
mod chat;
mod composer;
mod debug;
mod inspector;
mod mascot;
mod memory_map;
mod overview;
pub mod painter;
mod settings;
mod shell;
mod terminal_view;
mod theme;
mod titlebar;
mod window;
mod zip;

use crate::local_agent::{Entry, Transcript};
use crate::local_model::{Model, Problem, Progress};
use crate::model_settings::{Endpoint, ModelSettings};
use crate::permissions::{self, Permission, Request};
use crate::platform::{Wanted, file_dialog};
use crate::terminal::agents::{self, Access, Found};
use crate::terminal::{self, Terminal};
use crate::tool_servers::{self, client::Connections};
use crate::{
    Agent, Session, agent_bridge, file_review, local_agent, local_model, memory, project_directory,
};
use chat::{Body, Message};
use egui::{self, Rect, pos2, vec2};
use inspector::{Activity, Change, Level};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 64 * 1024;
/// How much of a call's result a step keeps.
const STEP_LIMIT: usize = 16_000;

/// Add text to the end of `kept`, dropping its start beyond `limit` bytes.
fn keep_tail(kept: &mut String, text: &str, limit: usize) {
    kept.push_str(text);
    if kept.len() > limit {
        let extra = kept.ceil_char_boundary(kept.len() - limit);
        kept.drain(..extra);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Provider {
    #[default]
    Local,
    Codex,
    Claude,
}

impl Provider {
    fn key(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "codex" => Self::Codex,
            "claude" => Self::Claude,
            _ => Self::Local,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Local => "Local model",
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
        }
    }

    fn agent(self) -> Agent {
        match self {
            Self::Local => Agent::Local,
            Self::Codex => Agent::Codex,
            Self::Claude => Agent::Claude,
        }
    }
}

enum Output {
    /// The final answer of a local task.
    Answer(String),
    Agent(crate::agent::Inspection),
    Search(String),
    Opened {
        sessions: Vec<memory::DesktopSession>,
        transcript: Transcript,
    },
    Transcript(Transcript),
    Earlier(Transcript),
    Decided(Vec<String>),
    /// A file was saved where the user can find it.
    Saved(PathBuf),
    /// One line for the conversation, such as how far a compaction shrank the context.
    Note(String),
    /// What the map and the project memory know, to show as a network.
    Map(crate::code_map::Graph),
}

enum Event {
    Delta(String),
    Message(String),
    User(String),
    /// An agent's tool call: its id, name, what it works on, and its input. The local agent's
    /// calls have no id, as they run one at a time.
    Call(String, String, String, String),
    /// What the call with this id returned, and the pictures among it.
    Result(String, String, Vec<PathBuf>),
    /// The agent's background commands, by description.
    Tasks(Vec<String>),
    /// A glyph, a line, what the line shows when opened, and its level.
    Activity(&'static str, String, String, Level),
    /// Output of a running command: the id of its call, empty for the newest, and the text.
    Output(String, String),
    Context(Context),
    Compacted(usize),
    Generated(usize, f64),
    Approval(Approval),
    /// An agent looks for a terminal by its name, or for a new one.
    FindTerminal(String, mpsc::SyncSender<Result<Found, String>>),
    /// An agent takes a terminal in use, after ending what runs there if that is wanted.
    LendTerminal(String, bool, mpsc::SyncSender<Result<Access, String>>),
    /// An agent asks where each terminal stands, or has one removed.
    Standings(mpsc::SyncSender<Vec<(String, String)>>),
    RemoveTerminal(String, mpsc::SyncSender<Result<(), String>>),
    /// The pending approval expired or was overtaken by a new instruction.
    Withdrawn,
    Changes(Vec<Change>),
    /// The agent's id for the conversation, told when a turn fails after the agent named it.
    Session(String, Option<i64>),
    Done(Result<Output, String>),
}

#[derive(Clone, Copy)]
struct Context {
    tokens: usize,
    budget: usize,
    compactions: usize,
}

struct Approval {
    title: String,
    details: String,
    /// What a saved rule for this request would allow, when one can cover it.
    rule: Option<String>,
    reply: mpsc::SyncSender<Permission>,
}

/// Shared with the thread that does the work.
struct Control {
    cancelled: AtomicBool,
    client: Option<ureq::Agent>,
    steering: Mutex<Vec<String>>,
}

struct Work {
    receiver: mpsc::Receiver<Event>,
    control: Arc<Control>,
    /// A turn of the conversation, which goes on when the user opens another one. Other work,
    /// such as loading a conversation, belongs to the window.
    turn: bool,
    started: Instant,
    /// Differs between runs, so the mascot does not always start with the same act.
    seed: u64,
    /// Where this work's messages begin in the conversation, for measuring its turn.
    first: usize,
}

#[derive(Default)]
struct Live {
    text: String,
    tokens: usize,
}

/// Watches whether a model server answers, whoever started it.
#[derive(Default)]
struct Probe {
    endpoint: Mutex<Endpoint>,
    /// Ask again now, because the API key changed.
    again: AtomicBool,
    /// What the server last answered; none before the first check.
    found: Mutex<Option<Result<Vec<Model>, Problem>>>,
}

/// How often another computer's server is asked. One on this computer is asked every round.
const EXTERNAL_CHECK: Duration = Duration::from_secs(10);

impl Probe {
    fn start(ctx: &egui::Context) -> Arc<Self> {
        let probe = Arc::new(Self::default());
        let weak: Weak<Self> = Arc::downgrade(&probe);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last: Option<(Endpoint, Instant)> = None;
            while let Some(probe) = weak.upgrade() {
                let endpoint = probe.endpoint.lock().expect("model probe lock").clone();
                let again = probe.again.swap(false, Ordering::Relaxed);
                let recent = last.as_ref().is_some_and(|(asked, at)| {
                    *asked == endpoint && endpoint.external && at.elapsed() < EXTERNAL_CHECK
                });
                if !endpoint.base.is_empty() && (again || !recent) {
                    let answer = Some(local_model::check(&endpoint, None));
                    last = Some((endpoint, Instant::now()));
                    let mut found = probe.found.lock().expect("model probe lock");
                    if *found != answer {
                        *found = answer;
                        ctx.request_repaint();
                    }
                }
                drop(probe);
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        probe
    }

    /// Watch this server from now on. What another one answered does not count for it.
    fn watch(&self, endpoint: Endpoint) {
        let mut watched = self.endpoint.lock().expect("model probe lock");
        if *watched != endpoint {
            *watched = endpoint;
            *self.found.lock().expect("model probe lock") = None;
        }
    }

    fn connected(&self) -> bool {
        matches!(*self.found.lock().expect("model probe lock"), Some(Ok(_)))
    }

    /// Why the server that answers cannot be used; none when it can, or when none answers.
    fn problem(&self) -> Option<Problem> {
        match &*self.found.lock().expect("model probe lock") {
            Some(Err(Problem::Unreachable(_)) | Ok(_)) | None => None,
            Some(Err(problem)) => Some(problem.clone()),
        }
    }

    fn models(&self) -> Vec<String> {
        match &*self.found.lock().expect("model probe lock") {
            Some(Ok(models)) => models.iter().map(|model| model.id.clone()).collect(),
            _ => Vec::new(),
        }
    }
}

/// One conversation, with its agent and the work running in it.
#[derive(Default)]
struct Conversation {
    provider: Provider,
    session: String,
    messages: Vec<Message>,
    earlier: Option<i64>,
    unfinished: bool,
    /// One pending continuation, only while this conversation remains open.
    resume_at: Option<i64>,
    live: Live,
    context: Option<Context>,
    rate: Option<f64>,
    work: Option<Work>,
    /// The user allowed every request in this conversation.
    everything: Arc<AtomicBool>,
    approval: Option<Approval>,
    /// What the running task reported last, shown beside the busy mascot.
    doing: String,
    /// The Codex or Claude Code process of the conversation. It outlives each message, so the
    /// commands it runs in the background keep running.
    agent: Arc<Mutex<Option<agent_bridge::Running>>>,
    /// The tool servers the local agent has open in the conversation. Codex and Claude Code run
    /// theirs themselves.
    servers: Arc<Connections>,
    /// What the agent is doing now and what the conversation has done.
    overview: overview::Overview,
    /// The output of the commands its agent ran, newest last, for ACTIVITY and the debug export.
    output: String,
}

impl Conversation {
    fn fresh(provider: Provider, session: String) -> Self {
        Self {
            provider,
            session,
            ..Self::default()
        }
    }

    /// Whether it still has something going on: a turn, or commands in the background.
    fn going(&self) -> bool {
        self.work.as_ref().is_some_and(|work| work.turn) || self.overview.background() > 0
    }

    /// Stop its turn; its agent ends with it.
    fn stop(&self) {
        if let Some(work) = &self.work {
            work.control.cancelled.store(true, Ordering::Release);
            if let Some(client) = &work.control.client {
                client.clone().shutdown();
            }
        }
    }

    /// The first thing the user said, as its title.
    fn title(&self) -> String {
        let said = self
            .messages
            .iter()
            .find_map(|message| match &message.body {
                Body::User(text, _) => Some(text.chars().take(120).collect()),
                _ => None,
            });
        said.unwrap_or_default()
    }
}

/// The models an agent offers, while they are asked for and once known.
enum Offered {
    Asking(mpsc::Receiver<Result<Vec<agent_bridge::Model>, String>>),
    Known(Vec<agent_bridge::Model>),
    Failed(String),
}

/// Codex and Claude Code name a conversation only when its first turn ends. Until then it is
/// listed under a name that starts with this.
const UNNAMED: &str = "new:";
/// The work that reads a conversation's messages, while which it shows nothing.
const OPENING: &str = "Opening project";
const LOADING: &str = "Loading conversation";

/// The panels beside the chat.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    Conversations,
    Inspector,
}

#[derive(Default)]
struct Workspace {
    /// The open conversation.
    chat: Conversation,
    /// Conversations that go on unseen: a turn still runs, an answer is awaited, or commands
    /// run in the background.
    parked: Vec<Conversation>,
    project: Option<PathBuf>,
    sessions: Vec<memory::DesktopSession>,
    prompt: String,
    images: Vec<PathBuf>,
    /// The image opened from the chat.
    picture: Option<chat::Viewed>,
    composer_height: f32,
    changes: Vec<Change>,
    /// Files waiting for the user to confirm a revert.
    confirm: Option<Vec<String>>,
    /// What closing would end, while the user is asked whether to close.
    closing: Option<Vec<String>>,
    /// The user chose to close: the next request is not asked about.
    leaving: bool,
    activity: Vec<Activity>,
    inspector: inspector::Inspector,
    /// The open project's terminals, in the order the panel shows them.
    terminals: Vec<inspector::Pane>,
    sidebar_hidden: bool,
    /// The ARCHIVE section of the conversation list is open.
    archive_open: bool,
    /// The models Claude Code and Codex offer, by the provider's key, asked once each time
    /// SIECode starts.
    offered: std::collections::HashMap<&'static str, Offered>,
    inspector_hidden: bool,
    /// The window has room for one side panel only, and this is the one it shows.
    narrow: bool,
    narrow_panel: Option<Side>,
    /// Panel widths the user has dragged. Without one the window size decides.
    sidebar_width: Option<f32>,
    inspector_width: Option<f32>,
    settings_open: bool,
    /// The memory map, while it is open.
    memory_map: Option<memory_map::MemoryMap>,
    preferences: settings::Settings,
    probe: Arc<Probe>,
    /// The model server that SIECode started last, in the terminal that shows it. One that
    /// failed stays, as it tells why.
    server: Option<inspector::Pane>,
    starting: Option<mpsc::Receiver<Result<Terminal, String>>>,
    /// The section of the model server that was stopped was open, and so is the next one's.
    server_open: bool,
    approval_height: f32,
    /// Its height without the details, which take what is left.
    approval_rest: f32,
    /// The logo as an image, at the size it was last drawn.
    logo: Option<egui::TextureHandle>,
    toast: Option<(String, Instant)>,
    requested_scale: Option<f32>,
    /// An open dialog for choosing files or a folder, and what they are for.
    dialog: Option<(Purpose, mpsc::Receiver<std::io::Result<Vec<PathBuf>>>)>,
}

/// What files or a folder are chosen for.
enum Purpose {
    Project,
    Images,
    Model(settings::ModelFile),
}

/// Ask the user to confirm an action, listing what it concerns. True to act, false to cancel,
/// None while the question stays open.
fn confirm(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    lines: &[String],
    act: &str,
) -> Option<bool> {
    let mut choice = None;
    let modal = egui::Modal::new(egui::Id::new(id))
        .frame(
            egui::Frame::new()
                .fill(theme::colors().card)
                .stroke(egui::Stroke::new(theme::LINE, theme::colors().text))
                .inner_margin(18),
        )
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(theme::pixel(title, 24.0));
            theme::scroll(
                ui,
                id,
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .auto_shrink([false, true]),
                |ui| {
                    for line in lines {
                        ui.label(theme::pixel(line, 19.0).color(theme::colors().notice));
                    }
                },
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if theme::button(act).fill(theme::colors().accent).clicked(ui) {
                    choice = Some(true);
                }
                if theme::button("Cancel").clicked(ui) {
                    choice = Some(false);
                }
            });
        });
    if modal.should_close() {
        choice = choice.or(Some(false));
    }
    choice
}

fn window_title(project: Option<&Path>) -> String {
    let Some(path) = project else {
        return "SIECode".to_owned();
    };
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub fn run(project: Option<PathBuf>) -> Result<(), String> {
    crate::platform::leave_own_console();
    let title = window_title(project.as_deref());
    window::run(&title, move |ctx| {
        let mut workspace = Workspace::open(ctx, project);
        move |ctx: &egui::Context| workspace.update(ctx)
    })
}

/// Set by the window when Ctrl+V or Shift+Insert is pressed. egui hears of a paste only when the
/// clipboard holds text, so the composer checks this for a copied image.
static PASTE: AtomicBool = AtomicBool::new(false);

/// The image files that were copied in a file manager, if there are any.
fn copied_images(clipboard: &mut arboard::Clipboard) -> Option<Vec<PathBuf>> {
    let mut files = clipboard.get().file_list().ok()?;
    files.retain(|path| {
        let extension = path.extension().unwrap_or_default().to_string_lossy();
        ["png", "jpg", "jpeg", "bmp"].contains(&extension.to_ascii_lowercase().as_str())
    });
    Some(files).filter(|files| !files.is_empty())
}

/// Keep a pasted image as a PNG file, which the agents read like an attached one, and the
/// chat shows again when the conversation is reopened. Its name is the hash of its pixels,
/// so pasting the same image twice keeps one file.
fn save_pasted(image: arboard::ImageData, folder: &Path) -> Result<PathBuf, String> {
    let (width, height) = (image.width as u32, image.height as u32);
    let pixels = image::RgbaImage::from_raw(width, height, image.bytes.into_owned())
        .ok_or("the clipboard's image has the wrong size")?;
    let mut png = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    local_model::keep_image(&png.into_inner(), folder, "pasted")
}

impl Workspace {
    fn open(ctx: &egui::Context, project: Option<PathBuf>) -> Self {
        let settings = ModelSettings::load();
        std::thread::spawn(tool_servers::forget_pictures);
        let chosen = settings.as_ref().map(|settings| settings.theme.as_str());
        theme::install(ctx, theme::Theme::from_key(chosen.unwrap_or("")));
        let mut workspace = Self::default();
        workspace.composer_height = composer::HEIGHT;
        workspace.probe = Probe::start(ctx);
        workspace.requested_scale = std::env::var("SIECODE_UI_SCALE")
            .ok()
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| (0.75..=2.5).contains(value));
        match settings {
            Ok(settings) => workspace.preferences.model = settings,
            Err(error) => workspace.fail(error),
        }
        if let Some(project) = project {
            workspace.set_project(ctx, project);
        }
        workspace
    }

    /// Draw a frame.
    fn update(&mut self, ctx: &egui::Context) {
        if let Some(scale) = self.requested_scale
            && let Some(native) = ctx.input(|input| input.viewport().native_pixels_per_point)
        {
            ctx.set_zoom_factor(scale / native);
            self.requested_scale = None;
        }
        self.poll(ctx);
        self.poll_dialog(ctx);
        self.poll_server();
        self.poll_models();
        self.watch_agent(ctx);
        // The terminals that this frame draws are watched again.
        for pane in self.server.iter().chain(&self.terminals) {
            pane.terminal.watch(false);
        }
        let screen = ctx.screen_rect();
        self.fit_panels(screen.width());
        let (sidebar, inspector) = self.panel_widths(screen.width());
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::colors().base))
            .show(ctx, |ui| {
                titlebar::handle(ui, screen);
                let window = screen;
                let mut screen = screen;
                screen.min.y += titlebar::SPACE;
                let start = screen.left() + sidebar;
                let end = screen.right() - inspector;
                if sidebar > 0.0 {
                    let rect = Rect::from_min_max(screen.min, pos2(start, screen.bottom()));
                    self.sidebar(ui, rect);
                }
                if inspector > 0.0 {
                    let rect = Rect::from_min_max(pos2(end, screen.top()), screen.max);
                    self.inspector(ui, rect);
                }
                let rect =
                    Rect::from_min_max(pos2(start, screen.top()), pos2(end, screen.bottom()));
                self.main(ui, rect);
                self.panel_edges(ui, screen, sidebar, inspector);
                titlebar::controls(ui, window);
            });
        if self.settings_open {
            // A narrow window needs its whole width for them.
            let left = if self.narrow { 0.0 } else { sidebar };
            self.settings(ctx, left.max(10.0));
        }
        self.continue_after_reset(ctx, crate::usage_limits::now());
        if let Some(map) = &mut self.memory_map {
            let mut area = screen;
            area.min.y += titlebar::SPACE;
            if !map.draw(ctx, area) {
                self.memory_map = None;
            }
        }
        self.review(ctx);
        self.large_terminal(ctx);
        chat::view(ctx, &mut self.picture);
        self.confirmation(ctx);
        self.closing(ctx);
        self.show_toast(ctx, inspector);
        // A paste the composer did not take in this frame is not kept for a later one.
        PASTE.store(false, Ordering::Relaxed);
    }

    /// Leave one side panel in a window too narrow for both. The user's choice for a wide window
    /// stays and holds again there.
    fn fit_panels(&mut self, screen: f32) {
        const BOTH: f32 = 750.0;
        let narrow = screen < BOTH;
        if narrow && !self.narrow {
            self.narrow_panel = [Side::Conversations, Side::Inspector]
                .into_iter()
                .find(|side| self.shows(*side));
        }
        self.narrow = narrow;
    }

    fn shows(&self, side: Side) -> bool {
        match side {
            _ if self.narrow => self.narrow_panel == Some(side),
            Side::Conversations => !self.sidebar_hidden,
            Side::Inspector => !self.inspector_hidden,
        }
    }

    fn toggle_panel(&mut self, side: Side) {
        let shown = self.shows(side);
        match side {
            _ if self.narrow => self.narrow_panel = (!shown).then_some(side),
            Side::Conversations => self.sidebar_hidden = shown,
            Side::Inspector => self.inspector_hidden = shown,
        }
    }

    /// Widths of the conversation list and the inspector. An open panel always stays
    /// visible, and the chat gives up its width in a small window.
    fn panel_widths(&self, screen: f32) -> (f32, f32) {
        const SIDEBAR: f32 = 192.0;
        const INSPECTOR: f32 = 220.0;
        let wide = screen > 1150.0;
        let reserved = if self.shows(Side::Inspector) {
            INSPECTOR
        } else {
            0.0
        };
        let main = (screen - SIDEBAR - INSPECTOR).clamp(338.0, 440.0);
        let sidebar = if self.shows(Side::Conversations) {
            let most = (screen - main - reserved).clamp(SIDEBAR, 420.0);
            let usual = if wide { 238.0 } else { SIDEBAR };
            self.sidebar_width.unwrap_or(usual).clamp(SIDEBAR, most)
        } else {
            0.0
        };
        let inspector = if self.shows(Side::Inspector) {
            let most = (screen - main - sidebar).max(INSPECTOR);
            let usual = if wide { 315.0 } else { 260.0 };
            self.inspector_width.unwrap_or(usual).clamp(INSPECTOR, most)
        } else {
            0.0
        };
        (sidebar, inspector)
    }

    /// The lines between the panels: drag to resize, double-click to reset.
    fn panel_edges(&mut self, ui: &mut egui::Ui, screen: Rect, sidebar: f32, inspector: f32) {
        let left = screen.left() + sidebar;
        let right = screen.right() - inspector;
        if sidebar > 0.0
            && let Some(x) = panel_edge(ui, screen, left, "sidebar-edge")
        {
            self.sidebar_width = x.map(|x| x - screen.left());
        }
        if inspector > 0.0
            && let Some(x) = panel_edge(ui, screen, right, "inspector-edge")
        {
            self.inspector_width = x.map(|x| screen.right() - x);
        }
    }

    fn connected(&self) -> bool {
        self.probe.connected()
    }

    fn server_runs(&self) -> bool {
        self.server
            .as_ref()
            .is_some_and(|pane| pane.terminal.alive())
    }

    /// Whether SIECode's own server runs or is about to.
    fn manages_server(&self) -> bool {
        self.starting.is_some() || self.server_runs()
    }

    /// Whether SIECode may start its own server: the settings use one and nothing answers.
    fn startable(&self) -> bool {
        !self.preferences.model.external
            && !self.manages_server()
            && !self.connected()
            && self.probe.problem().is_none()
    }

    fn start_server(&mut self, ctx: &egui::Context) {
        if self.manages_server() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let settings = self.preferences.model.clone();
        let wake = waker(ctx);
        // Checking the executable for TurboQuant support can take seconds.
        std::thread::spawn(move || {
            let _ = sender.send(local_model::start_server(&settings, wake.clone()));
            wake();
        });
        self.starting = Some(receiver);
        self.log("Starting llama-server");
    }

    /// The model chosen for Codex or Claude Code; empty for the agent's default.
    fn chosen_model(&self, provider: Provider) -> &str {
        match provider {
            Provider::Claude => &self.preferences.model.claude_model,
            Provider::Codex => &self.preferences.model.codex_model,
            Provider::Local => "",
        }
    }

    /// The reasoning effort chosen for Codex or Claude Code; empty for the agent's default.
    fn chosen_effort(&self, provider: Provider) -> &str {
        match provider {
            Provider::Claude => &self.preferences.model.claude_effort,
            Provider::Codex => &self.preferences.model.codex_effort,
            Provider::Local => "",
        }
    }

    /// The model the agent will use, as it lists it: the chosen one or its default. None
    /// until the agent has listed its models.
    fn active_model(&self, provider: Provider) -> Option<&agent_bridge::Model> {
        let Some(Offered::Known(models)) = self.offered.get(provider.key()) else {
            return None;
        };
        let chosen = self.chosen_model(provider);
        models.iter().find(|model| match chosen {
            "" => model.default,
            chosen => model.id == chosen,
        })
    }

    /// The effort chosen for the model the agent will use; empty for its default, also when
    /// the model is known not to take the chosen one.
    fn effective_effort(&self, provider: Provider) -> &str {
        let effort = self.chosen_effort(provider);
        match self.active_model(provider) {
            Some(model) if !model.efforts.iter().any(|offered| offered == effort) => "",
            _ => effort,
        }
    }

    /// The effort a turn asks for. Codex keeps an effort for the thread's later turns, so the
    /// default is named when the agent said what it is.
    fn turn_effort(&self, provider: Provider) -> &str {
        match self.effective_effort(provider) {
            "" => self
                .active_model(provider)
                .map_or("", |model| model.default_effort.as_str()),
            effort => effort,
        }
    }

    /// Choose the model for Codex or Claude Code. The open conversation takes it with its
    /// next message, as does every later one.
    fn choose_model(&mut self, provider: Provider, model: String) {
        self.choose_setting(provider, model, false);
    }

    /// Choose the reasoning effort for Codex or Claude Code, taken like a model.
    fn choose_effort(&mut self, provider: Provider, effort: String) {
        self.choose_setting(provider, effort, true);
    }

    fn choose_setting(&mut self, provider: Provider, value: String, effort: bool) {
        let model_settings = &mut self.preferences.model;
        let slot = match (provider, effort) {
            (Provider::Claude, false) => &mut model_settings.claude_model,
            (Provider::Codex, false) => &mut model_settings.codex_model,
            (Provider::Claude, true) => &mut model_settings.claude_effort,
            (Provider::Codex, true) => &mut model_settings.codex_effort,
            (Provider::Local, _) => return,
        };
        if *slot == value {
            return;
        }
        *slot = value;
        if let Err(error) = model_settings.save() {
            self.fail(error);
        }
    }

    /// The models the agent offers, asked for in the background the first time they are
    /// needed, and again after a failure when `retry` is set.
    fn offered(
        &mut self,
        ctx: &egui::Context,
        provider: Provider,
        retry: bool,
    ) -> Option<&Offered> {
        let ask = match self.offered.get(provider.key()) {
            None => true,
            Some(Offered::Failed(_)) => retry,
            Some(_) => false,
        };
        if ask && let Some(project) = self.project.clone() {
            let (sender, receiver) = mpsc::channel();
            let agent = provider.agent();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = sender.send(agent_bridge::models(&agent, &project));
                ctx.request_repaint();
            });
            self.offered
                .insert(provider.key(), Offered::Asking(receiver));
        }
        self.offered.get(provider.key())
    }

    fn poll_models(&mut self) {
        for offered in self.offered.values_mut() {
            if let Offered::Asking(receiver) = offered {
                match receiver.try_recv() {
                    Ok(Ok(models)) => *offered = Offered::Known(models),
                    Ok(Err(error)) => *offered = Offered::Failed(error),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        *offered = Offered::Failed("The agent did not list its models".into());
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
        }
    }

    fn poll_server(&mut self) {
        self.probe.watch(self.preferences.model.endpoint());
        if let Some(starting) = &self.starting {
            match starting.try_recv() {
                Ok(Ok(terminal)) => {
                    self.starting = None;
                    let mut pane = inspector::Pane::new(terminal);
                    pane.open = self
                        .server
                        .take()
                        .map_or(self.server_open, |last| last.open);
                    self.server = Some(pane);
                }
                Ok(Err(error)) => {
                    self.starting = None;
                    self.server_lost(error);
                }
                Err(mpsc::TryRecvError::Disconnected) => self.starting = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let ended = self
            .server
            .as_mut()
            .and_then(|pane| pane.terminal.take_end());
        if let Some(code) = ended {
            self.server_lost(format!("llama-server ended with exit code {code}"));
        }
    }

    /// A task that waits for our server cannot succeed once the server is gone.
    fn server_lost(&mut self, error: String) {
        self.fail(error);
        let external = self.preferences.model.external;
        if self.chat.provider == Provider::Local && !external && !self.connected() {
            self.cancel();
        }
    }

    fn stop_server(&mut self) {
        // It ends with its terminal. Stopped on purpose, it has nothing more to say.
        if let Some(pane) = self.server.take_if(|pane| pane.terminal.alive()) {
            self.server_open = pane.open;
            self.log("Model server stopped");
        }
    }

    /// Let the user choose files or a folder with the system's dialog, one at a time. The window
    /// may go on meanwhile, so what was chosen is taken by `poll_dialog`.
    fn pick(&mut self, ctx: &egui::Context, title: &'static str, wanted: Wanted, purpose: Purpose) {
        if self.dialog.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.dialog = Some((purpose, receiver));
        let ctx = ctx.clone();
        file_dialog::choose(title, wanted, move |chosen| {
            let _ = sender.send(chosen);
            ctx.request_repaint();
        });
    }

    /// Use what was chosen in a dialog; nothing when it was cancelled.
    fn poll_dialog(&mut self, ctx: &egui::Context) {
        let answer = match &self.dialog {
            Some((_, receiver)) => receiver.try_recv(),
            None => return,
        };
        let chosen = match answer {
            Ok(chosen) => chosen,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Ok(Vec::new()),
        };
        let Some((purpose, _)) = self.dialog.take() else {
            return;
        };
        let mut paths = chosen.unwrap_or_else(|error| {
            self.fail(error.to_string());
            Vec::new()
        });
        if paths.is_empty() {
            return;
        }
        match purpose {
            Purpose::Images => self.attach(paths),
            Purpose::Model(file) => self.use_model_file(file, paths.remove(0)),
            // The user may have given the agent work while the dialog was open.
            Purpose::Project if self.busy() => {
                self.fail("Work has started meanwhile. Open the project when it has ended.");
            }
            Purpose::Project => match project_directory(paths.remove(0)) {
                Ok(project) => self.set_project(ctx, project),
                Err(error) => self.fail(error),
            },
        }
    }

    fn browse_model_file(&mut self, ctx: &egui::Context, file: settings::ModelFile) {
        use settings::ModelFile;
        let (title, kind, patterns) = match file {
            ModelFile::Executable => (
                "Choose llama-server",
                "Programs",
                crate::platform::PROGRAM_FILES,
            ),
            ModelFile::Model => ("Choose a GGUF model", "GGUF models", "*.gguf"),
            ModelFile::Projector => ("Choose a multimodal projector", "GGUF models", "*.gguf"),
        };
        let wanted = Wanted::Files {
            kind,
            patterns,
            several: false,
        };
        self.pick(ctx, title, wanted, Purpose::Model(file));
    }

    fn use_model_file(&mut self, file: settings::ModelFile, path: PathBuf) {
        use settings::ModelFile;
        let model = &mut self.preferences.model;
        *match file {
            ModelFile::Executable => &mut model.executable,
            ModelFile::Model => &mut model.model_file,
            ModelFile::Projector => &mut model.projector,
        } = path;
    }

    fn attach_images(&mut self, ctx: &egui::Context) {
        let wanted = Wanted::Files {
            kind: "Images",
            patterns: "*.png;*.jpg;*.jpeg;*.bmp",
            several: true,
        };
        let title = "Attach PNG, JPEG, or BMP images";
        self.pick(ctx, title, wanted, Purpose::Images);
    }

    /// Attach the images on the clipboard: a copied picture, or image files copied in a file
    /// manager. Text on the clipboard goes into the prompt as usual, so it attaches nothing.
    fn paste_images(&mut self) {
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return;
        };
        if let Some(images) = copied_images(&mut clipboard) {
            self.attach(images);
            return;
        }
        if clipboard.get_text().is_ok_and(|text| !text.is_empty()) {
            return;
        }
        if let Ok(image) = clipboard.get_image() {
            let folder = crate::model_settings::app_folder().map(|folder| folder.join("pasted"));
            match folder.and_then(|folder| save_pasted(image, &folder)) {
                Ok(path) => self.attach([path]),
                Err(error) => self.fail(format!("Could not keep the pasted image: {error}")),
            }
        }
    }

    /// Add images to the next message, at most four.
    fn attach(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            if self.images.len() >= 4 {
                self.fail("Attach up to four images per message");
                break;
            }
            if !self.images.contains(&path) {
                self.images.push(path);
            }
        }
    }

    fn open_project(&mut self, ctx: &egui::Context) {
        self.pick(
            ctx,
            "Open SIECode project",
            Wanted::Folder,
            Purpose::Project,
        );
    }

    fn set_project(&mut self, ctx: &egui::Context, project: PathBuf) {
        let title = window_title(Some(&project));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        // The terminals belong to the project: the previous one's end with their commands.
        let by_agents = terminal::opened_by_agents(&project);
        self.terminals = terminal::names(&project)
            .iter()
            .map(|name| new_pane(ctx, &project, name, by_agents.contains(name)))
            .collect();
        self.project = Some(project);
        self.sessions.clear();
        self.changes.clear();
        self.activity.clear();
        self.confirm = None;
        for chat in self.parked.drain(..) {
            chat.stop();
        }
        self.chat = Conversation::default();
        self.images.clear();
        self.start(ctx, OPENING, false, |project, _, emit| {
            let sessions = memory::desktop_threads(project)?;
            let transcript = match sessions.first() {
                Some(session) => read_transcript(project, session)?,
                None => Transcript::default(),
            };
            emit_changes(project, emit);
            Ok(Output::Opened {
                sessions,
                transcript,
            })
        });
    }

    /// Leave the open conversation for an empty one of `provider`. One that still has
    /// something going on keeps going unseen; another one's agent ends.
    fn leave_conversation(&mut self, provider: Provider, session: String) {
        self.chat.resume_at = None;
        let left = std::mem::replace(&mut self.chat, Conversation::fresh(provider, session));
        self.images.clear();
        if left.going() {
            self.parked.push(left);
        } else {
            self.forget_unnamed(&left);
        }
    }

    /// A conversation the agent never named, because its first turn failed, has no record to
    /// open again once it ends.
    fn forget_unnamed(&mut self, chat: &Conversation) {
        if chat.session.starts_with(UNNAMED) {
            self.sessions.retain(|session| session.id != chat.session);
        }
    }

    fn new_conversation(&mut self, provider: Provider) {
        let session = match provider {
            Provider::Local => local_agent::new_task(),
            // Codex and Claude Code name their own sessions.
            Provider::Codex | Provider::Claude => String::new(),
        };
        self.leave_conversation(provider, session);
    }

    /// Open a listed conversation: one going on unseen as it is, another from its record.
    fn open_conversation(&mut self, ctx: &egui::Context, provider: Provider, session: String) {
        let parked = self
            .parked
            .iter()
            .position(|chat| chat.provider == provider && chat.session == session);
        self.leave_conversation(provider, session);
        if let Some(index) = parked {
            self.chat = self.parked.remove(index);
            return;
        }
        let session = memory::DesktopSession {
            id: self.chat.session.clone(),
            title: String::new(),
            provider: provider.key().into(),
            archived: false,
        };
        self.start(ctx, LOADING, false, move |project, _, _| {
            read_transcript(project, &session).map(Output::Transcript)
        });
    }

    /// Whether the open conversation's messages are still being read.
    fn loading(&self) -> bool {
        self.chat.work.as_ref().is_some_and(|work| !work.turn)
            && [OPENING, LOADING].contains(&self.chat.doing.as_str())
    }

    /// Whether any conversation, open or not, is working, so project-wide settings wait.
    fn busy(&self) -> bool {
        self.chat.work.is_some() || self.parked.iter().any(|chat| chat.work.is_some())
    }

    /// The state a listed conversation shows: going on unseen, or waiting for an answer.
    fn state_of(&self, provider: &str, session: &str) -> Option<bool> {
        let chat = self
            .parked
            .iter()
            .find(|chat| chat.provider.key() == provider && chat.session == session)?;
        Some(chat.approval.is_some())
    }

    fn load_earlier(&mut self, ctx: &egui::Context) {
        let (session, before) = (self.chat.session.clone(), self.chat.earlier);
        self.start(ctx, "Loading history", false, move |project, _, _| {
            local_agent::transcript(project, &session, before).map(Output::Earlier)
        });
    }

    fn steerable(&self) -> bool {
        self.chat.work.as_ref().is_some_and(|work| {
            (work.control.client.is_some() || self.chat.provider != Provider::Local)
                && !work.control.cancelled.load(Ordering::Relaxed)
        })
    }

    fn send(&mut self, ctx: &egui::Context) {
        let mut prompt = self.prompt.trim().to_owned();
        if prompt.is_empty() && !self.images.is_empty() {
            prompt = "Analyze the attached images.".into();
        }
        if prompt.is_empty() || self.project.is_none() {
            return;
        }
        if prompt == agent_bridge::COMPACT && self.chat.work.is_none() {
            self.prompt.clear();
            self.compact(ctx);
            return;
        }
        if let Some(work) = &self.chat.work {
            if self.steerable() {
                let mut steering = work.control.steering.lock().expect("steering lock");
                steering.push(prompt);
                self.prompt.clear();
            }
            return;
        }
        self.prompt.clear();
        let images = std::mem::take(&mut self.images);
        self.run_task(ctx, Some(prompt), images);
    }

    /// Run one request, or resume the interrupted one when there is no prompt.
    fn run_task(&mut self, ctx: &egui::Context, prompt: Option<String>, images: Vec<PathBuf>) {
        if self.chat.work.is_some() || self.project.is_none() {
            return;
        }
        let shown = prompt.clone().unwrap_or_else(|| "Resume".into());
        let provider = self.chat.provider;
        let pictures = images.iter().cloned().map(chat::Picture::new).collect();
        self.say(Body::User(shown.clone(), pictures));
        self.chat.unfinished = false;
        self.log("New instruction received");
        if provider != Provider::Local {
            self.list_new_conversation(&shown);
            self.run_agent(ctx, Some(shown), images, true);
            return;
        }
        if !self
            .sessions
            .iter()
            .any(|known| known.id == self.chat.session)
        {
            self.sessions.insert(
                0,
                memory::DesktopSession {
                    id: self.chat.session.clone(),
                    title: shown.chars().take(120).collect(),
                    provider: provider.key().into(),
                    archived: false,
                },
            );
        }
        let model = self.preferences.model.clone();
        if model.auto_start && self.startable() && model.can_start() {
            self.start_server(ctx);
        }
        let starting = !model.external && self.manages_server();
        let session = self.chat.session.clone();
        let everything = Arc::clone(&self.chat.everything);
        let servers = Arc::clone(&self.chat.servers);
        self.start(ctx, "Context ready", true, move |project, control, emit| {
            let client = control.client.as_ref().expect("local task client");
            local_agent::run(
                project,
                prompt.as_deref(),
                &session,
                &local_model::Run {
                    cancelled: &control.cancelled,
                    client,
                    images: &images,
                    settings: &model,
                    starting,
                    steering: &control.steering,
                    report: &|progress| report(project, emit, progress),
                    approval: &|request| ask(project, &everything, control, emit, &request),
                    servers: &servers,
                    terminals: Some(&Terminals(emit, project)),
                },
            )
            .map(Output::Answer)
        });
        self.mark_turn();
        self.chat.doing = if starting && !self.connected() {
            "Waiting for the local model to start"
        } else {
            "Reading the context"
        }
        .into();
    }

    /// Compact the open conversation's context now. Codex and Claude Code do it themselves;
    /// the local agent's record is compacted here.
    fn compact(&mut self, ctx: &egui::Context) {
        if self.chat.work.is_some() {
            return;
        }
        if self.chat.provider != Provider::Local {
            self.run_task(ctx, Some(agent_bridge::COMPACT.into()), Vec::new());
            return;
        }
        let session = self.chat.session.clone();
        let settings = self.preferences.model.clone();
        let servers = Arc::clone(&self.chat.servers);
        self.start(
            ctx,
            "Compacting the context",
            false,
            move |project, _, _| {
                let settings = local_model::fitted(&settings)?;
                local_agent::compact(project, &session, &settings, &servers).map(Output::Note)
            },
        );
    }

    /// List a conversation the agent has not named yet at once, under a temporary name, so it
    /// can be opened again while it works unseen.
    fn list_new_conversation(&mut self, said: &str) {
        if !self.chat.session.is_empty() {
            return;
        }
        let count = self.sessions.len() + self.parked.len();
        self.chat.session = format!("{UNNAMED}{count}-{}", clock());
        self.sessions.insert(
            0,
            memory::DesktopSession {
                id: self.chat.session.clone(),
                title: said.chars().take(120).collect(),
                provider: self.chat.provider.key().into(),
                archived: false,
            },
        );
    }

    /// Send the user's message to Codex or Claude Code. Without a message, Claude Code
    /// carries on with the turn it started by itself.
    fn run_agent(
        &mut self,
        ctx: &egui::Context,
        prompt: Option<String>,
        images: Vec<PathBuf>,
        can_resume: bool,
    ) {
        self.chat.resume_at = None;
        let provider = self.chat.provider;
        // The agent starts a new session for a conversation it has not named yet.
        let session = match self.chat.session.starts_with(UNNAMED) {
            true => String::new(),
            false => self.chat.session.clone(),
        };
        let everything = Arc::clone(&self.chat.everything);
        let agent = Arc::clone(&self.chat.agent);
        let project = self.project.as_deref().unwrap_or(Path::new(""));
        let servers = tool_servers::chosen(&self.preferences.model, project);
        let trace = self.trace();
        let repaint = ctx.clone();
        let model = self.chosen_model(provider).to_owned();
        let effort = self.turn_effort(provider).to_owned();
        let status = if prompt.is_some() {
            "Request sent"
        } else {
            "Claude Code continues by itself"
        };
        self.start(ctx, status, false, move |project, control, emit| {
            // What the agent said, kept for the record when the turn fails.
            let said = std::cell::RefCell::new(String::new());
            let turn = agent_bridge::Turn {
                cancelled: &control.cancelled,
                delta: &|text| emit(Event::Delta(text.into())),
                activity: &|text, detail| {
                    emit(Event::Activity(
                        "›",
                        text.into(),
                        detail.into(),
                        Level::Normal,
                    ))
                },
                call: &|id, name, reference, input| {
                    emit(Event::Call(
                        id.into(),
                        name.into(),
                        reference.into(),
                        input.into(),
                    ))
                },
                result: &|id, text, pictures| {
                    emit(Event::Result(id.into(), text.into(), pictures.to_vec()))
                },
                output: &|id, text| emit(Event::Output(id.into(), text.into())),
                approval: &|request| ask(project, &everything, control, emit, &request).allows(),
                terminals: Some(&Terminals(emit, project)),
                message: &|text| {
                    let mut said = said.borrow_mut();
                    said.push_str(text);
                    said.push_str("\n\n");
                    emit(Event::Message(text.into()));
                },
                context: &|tokens, budget, compactions| {
                    emit(Event::Context(Context {
                        tokens,
                        budget,
                        compactions,
                    }))
                },
                tasks: &|tasks| emit(Event::Tasks(tasks.to_vec())),
                warning: &|text| {
                    emit(Event::Activity(
                        "!",
                        text.into(),
                        String::new(),
                        Level::Warning,
                    ))
                },
                images: &images,
                model: &model,
                effort: &effort,
                steer: &|| {
                    let steering = std::mem::take(&mut *control.steering.lock().expect("steering"));
                    for text in &steering {
                        emit(Event::User(text.clone()));
                    }
                    steering
                },
            };
            let mut running = agent.lock().expect("agent lock");
            // Another agent's process does not serve this conversation, nor does one that was
            // started with other tool servers.
            let suits = |running: &mut agent_bridge::Running| {
                running.is(&provider.agent(), &servers) && running.alive()
            };
            if !running.as_mut().is_some_and(suits) {
                *running = None;
            }
            let reminded = prompt.as_deref().and_then(|text| {
                let hint = crate::knowledge::turn_hint(project, text)?;
                (turn.activity)("Related project notes", &hint);
                Some(format!("{text}\n\n[{hint}]"))
            });
            let input = reminded.as_deref().or(prompt.as_deref());
            let result = match running.as_mut() {
                Some(running) => running.turn(input, &turn),
                None => {
                    let notify = Box::new(move || repaint.request_repaint());
                    let agent = provider.agent();
                    agent_bridge::Running::start(
                        &agent,
                        project,
                        &session,
                        &servers,
                        trace.as_deref(),
                        notify,
                    )
                    .and_then(|started| running.insert(started).turn(input, &turn))
                }
            };
            let session = running.as_ref().and_then(agent_bridge::Running::session);
            let reset = running
                .as_ref()
                .and_then(agent_bridge::Running::reset_after_failure);
            // A process that ended is not kept; the next message resumes the conversation.
            if running.as_mut().is_some_and(|running| !running.alive()) {
                *running = None;
                let text = "The agent's process ended; the next message starts it again".into();
                emit(Event::Activity("!", text, String::new(), Level::Warning));
            }
            drop(running);
            emit_changes(project, emit);
            // A turn that failed, such as one stopped by a usage limit, still belongs to the
            // conversation: it is recorded with what the agent said, so it is there after a
            // restart, and the next message continues the same session.
            let result = match (result, session) {
                (Err(error), Some(id)) if prompt.as_deref() != Some(agent_bridge::COMPACT) => {
                    let answer = format!("{}Stopped: {error}", said.borrow());
                    let asked = prompt.as_deref().unwrap_or_default();
                    memory::record_agent_turn(project, provider.key(), &id, asked, &answer)?;
                    emit(Event::Session(id, reset.filter(|_| can_resume)));
                    return Err(error);
                }
                (result, _) => result?,
            };
            // A compaction is not part of what was said; the agent reports its new size with
            // the next turn.
            if prompt.as_deref() == Some(agent_bridge::COMPACT) {
                return Ok(Output::Note("Context compacted".into()));
            }
            if let Some(id) = result.session.as_deref() {
                let prompt = prompt.as_deref().unwrap_or_default();
                memory::record_agent_turn(project, provider.key(), id, prompt, &result.answer)?;
            }
            Ok(Output::Agent(result))
        });
        self.mark_turn();
    }

    /// With debug learning on, keep what SIECode itself saw of the turn's calls and their waste
    /// next to the agents' own reports.
    fn measure_turn(&mut self, first: usize) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let calls: Vec<crate::friction::Call> = self
            .chat
            .messages
            .get(first..)
            .unwrap_or(&[])
            .iter()
            .filter_map(|message| match &message.body {
                Body::Step {
                    name,
                    arguments,
                    result,
                    ..
                } => Some(crate::friction::Call {
                    name: name.clone(),
                    arguments: arguments.clone(),
                    result: result.clone(),
                }),
                _ => None,
            })
            .collect();
        let context = self.chat.context.as_ref().map(|context| context.tokens);
        let agent = self.chat.provider.key();
        if let Err(error) =
            crate::friction::record(&project, agent, &self.chat.session, &calls, context)
        {
            self.note("!", format!("Debug learning: {error}"), Level::Warning);
        }
    }

    /// The work just started is a turn of the open conversation.
    fn mark_turn(&mut self) {
        if let Some(work) = &mut self.chat.work {
            work.turn = true;
        }
    }

    /// Claude Code continues by itself when a background command ends. Its turn is shown
    /// as soon as it starts.
    fn watch_agent(&mut self, ctx: &egui::Context) {
        if self.chat.work.is_some()
            || self.chat.resume_at.is_some()
            || self.chat.provider == Provider::Local
        {
            return;
        }
        let stirring = match self.chat.agent.try_lock() {
            Ok(mut running) => running
                .as_mut()
                .is_some_and(agent_bridge::Running::stirring),
            Err(_) => false,
        };
        if stirring {
            self.run_agent(ctx, None, Vec::new(), true);
        }
    }

    fn continuation_enabled(&self) -> bool {
        match self.chat.provider {
            Provider::Claude => self.preferences.model.claude_continue,
            Provider::Codex => self.preferences.model.codex_continue,
            Provider::Local => false,
        }
    }

    fn continue_after_reset(&mut self, ctx: &egui::Context, now: i64) {
        let Some(reset) = self.chat.resume_at else {
            return;
        };
        if !self.continuation_enabled() {
            self.chat.resume_at = None;
            self.say(Body::Note("Automatic continuation turned off.".into()));
        } else if now < reset {
            ctx.request_repaint_after(Duration::from_secs((reset - now).min(30) as u64));
        } else if self.chat.work.is_none() && self.project.is_some() {
            let prompt = "Continue the task interrupted by the usage limit. Check what already completed before resuming.".to_owned();
            self.say(Body::User(prompt.clone(), Vec::new()));
            self.run_agent(ctx, Some(prompt), Vec::new(), false);
        }
    }

    /// Where agent traffic is recorded, when the user turned recording on.
    fn trace(&self) -> Option<PathBuf> {
        let project = self.project.as_ref()?;
        self.preferences
            .model
            .trace
            .then(|| project.join(".siecode/debug/agent-traffic.log"))
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        status: &str,
        local: bool,
        task: impl FnOnce(&Path, &Control, &dyn Fn(Event)) -> Result<Output, String> + Send + 'static,
    ) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.chat.work.is_some() {
            return;
        }
        self.log(status);
        let (sender, receiver) = mpsc::channel();
        let control = Arc::new(Control {
            cancelled: AtomicBool::new(false),
            client: local.then(local_model::client),
            steering: Mutex::default(),
        });
        self.chat.doing = status.to_owned();
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        self.chat.work = Some(Work {
            receiver,
            control: Arc::clone(&control),
            turn: false,
            started: Instant::now(),
            seed,
            first: self.chat.messages.len(),
        });
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let emit = |event| {
                if sender.send(event).is_ok() {
                    ctx.request_repaint();
                }
            };
            emit(Event::Done(task(&project, &control, &emit)));
        });
    }

    /// Take in what the work of every conversation reported. One going on unseen is handled
    /// as the open one for the moment, so it is told and answered the same way.
    fn poll(&mut self, ctx: &egui::Context) {
        self.poll_chat(ctx);
        for index in (0..self.parked.len()).rev() {
            std::mem::swap(&mut self.chat, &mut self.parked[index]);
            let asked = self.chat.approval.is_some();
            let working = self.chat.work.is_some();
            self.poll_chat(ctx);
            self.chat.resume_at = None;
            self.watch_agent(ctx);
            if self.chat.approval.is_some() && !asked {
                self.toast(format!("Asks for permission · {}", self.chat.title()));
            } else if working && self.chat.work.is_none() {
                self.toast(format!("Finished · {}", self.chat.title()));
            }
            std::mem::swap(&mut self.chat, &mut self.parked[index]);
            // One that has nothing going on any more ends its agent; it opens from its record.
            let chat = &self.parked[index];
            if !chat.going() && chat.approval.is_none() && chat.work.is_none() {
                let chat = self.parked.remove(index);
                self.forget_unnamed(&chat);
            }
        }
    }

    fn poll_chat(&mut self, ctx: &egui::Context) {
        while let Some(work) = &self.chat.work {
            match work.receiver.try_recv() {
                Ok(Event::Done(result)) => self.finish(ctx, result),
                Ok(Event::FindTerminal(name, reply)) => {
                    let _ = reply.send(self.find_terminal(&name));
                }
                Ok(Event::LendTerminal(name, stop, reply)) => {
                    let _ = reply.send(self.lend_terminal(ctx, &name, stop));
                }
                Ok(Event::Standings(reply)) => {
                    let terminals = self.terminals.iter().map(|pane| &pane.terminal);
                    let _ = reply.send(terminals.map(Terminal::standing).collect());
                }
                Ok(Event::RemoveTerminal(name, reply)) => {
                    let removable = self.find_terminal(&name).and_then(|it| it.removable());
                    if removable.is_ok() {
                        self.remove_terminal(&name);
                    }
                    let _ = reply.send(removable);
                }
                Ok(event) => self.receive(event),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.finish(ctx, Err("The background task ended unexpectedly.".into()));
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if !self.chat.live.text.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn receive(&mut self, event: Event) {
        self.chat.overview.heard();
        match event {
            Event::Delta(text) => {
                if self.chat.live.text.is_empty() {
                    self.chat.doing = "Writing the answer".into();
                }
                self.chat.live.tokens += 1;
                self.chat.live.text.push_str(&text);
            }
            Event::Message(text) => {
                self.chat.live = Live::default();
                self.say(Body::Text(text));
            }
            Event::User(text) => {
                self.log("Instruction given to the working agent");
                self.say(Body::User(text, Vec::new()));
            }
            Event::Call(id, name, reference, arguments) => {
                self.chat.doing = overview::call_line(&name, &reference);
                self.chat
                    .overview
                    .called(&id, &name, &reference, &arguments);
                self.say(Body::Step {
                    name,
                    reference,
                    arguments,
                    call: id,
                    result: String::new(),
                    pictures: Vec::new(),
                });
            }
            Event::Result(id, text, returned) => {
                self.chat.overview.returned(&id, &text, clock());
                let shown = &text[..text.floor_char_boundary(STEP_LIMIT)];
                let said =
                    self.chat.messages.iter_mut().rev().find_map(|message| {
                        match &mut message.body {
                            Body::Step {
                                call,
                                result,
                                pictures,
                                ..
                            } if *call == id => Some((result, pictures)),
                            _ => None,
                        }
                    });
                if let Some((result, pictures)) = said {
                    *result = shown.to_owned();
                    *pictures = returned.into_iter().map(chat::Picture::new).collect();
                }
            }
            Event::Activity(glyph, text, detail, level) => {
                if glyph == "›" {
                    self.chat.doing = text.clone();
                }
                // A problem is told in the conversation, where the user looks.
                if level != Level::Normal {
                    self.say(Body::Note(text.clone()));
                }
                self.record(glyph, text, detail, level);
            }
            Event::Output(id, text) => {
                keep_tail(&mut self.chat.output, &text, OUTPUT_LIMIT);
                // The output also goes into its call's step, which shows it when opened,
                // until the call returns its result.
                let step =
                    self.chat.messages.iter_mut().rev().find_map(|message| {
                        match &mut message.body {
                            Body::Step { call, result, .. } if id.is_empty() || *call == id => {
                                Some(result)
                            }
                            _ => None,
                        }
                    });
                if let Some(result) = step {
                    keep_tail(result, &text, STEP_LIMIT);
                }
            }
            Event::Tasks(tasks) => self.chat.overview.tasks(tasks),
            Event::Context(context) => self.chat.context = Some(context),
            Event::Compacted(tokens) => {
                self.say(Body::Note(format!(
                    "CONTEXT COMPACTED · {tokens} estimated tokens"
                )));
                self.note("·", "Context compacted".into(), Level::Normal);
            }
            Event::Generated(tokens, seconds) => {
                self.chat.live = Live::default();
                if tokens > 0 && seconds > 0.0 {
                    self.chat.rate = Some(tokens as f64 / seconds);
                }
                let text = format!("Reply ready · {tokens} text tokens · {seconds:.1} s");
                self.log(text);
            }
            Event::Approval(approval) => {
                self.chat.doing = format!("Asks: {}", approval.title);
                self.chat.approval = Some(approval);
                self.chat.overview.asked(true);
            }
            Event::Withdrawn => {
                self.settle_approval("CANCELLED");
            }
            Event::Changes(changes) => self.changes = changes,
            Event::Session(id, reset) => {
                self.remember_session(id);
                self.chat.resume_at = reset.filter(|_| self.continuation_enabled());
            }
            Event::Done(_)
            | Event::FindTerminal(..)
            | Event::LendTerminal(..)
            | Event::Standings(_)
            | Event::RemoveTerminal(..) => unreachable!("handled by poll"),
        }
    }

    fn finish(&mut self, ctx: &egui::Context, result: Result<Output, String>) {
        self.preferences.map_loading = false;
        self.preferences.refresh_index();
        self.preferences.refresh_labels();
        let work = self.chat.work.take();
        let took = work.as_ref().map(|work| work.started.elapsed());
        let turn = matches!(result, Ok(Output::Agent(_) | Output::Answer(_)) | Err(_));
        self.chat.overview.ended(took.unwrap_or_default(), turn);
        self.chat.approval = None;
        self.chat.live = Live::default();
        let task = work
            .as_ref()
            .is_some_and(|work| work.control.client.is_some());
        match result {
            Ok(Output::Answer(text)) => {
                self.say(Body::Text(text));
                let changed = self.changes.len();
                self.log(format!("Idle · {changed} changed files"));
            }
            Ok(Output::Agent(result)) => {
                self.say(Body::Text(result.answer));
                if let Some(id) = result.session {
                    self.remember_session(id);
                }
            }
            Ok(Output::Search(text)) => self.preferences.archive = text,
            Ok(Output::Map(graph)) => {
                self.settings_open = false;
                self.memory_map = Some(memory_map::MemoryMap::new(graph));
            }
            Ok(Output::Note(text)) => {
                self.log(text.clone());
                self.say(Body::Note(text));
            }
            Ok(Output::Saved(path)) => {
                let text = format!("Saved {}", path.display());
                self.toast(text.clone());
                self.log(text);
            }
            Ok(Output::Opened {
                sessions,
                transcript,
            }) => {
                self.sessions = sessions;
                if let Some(session) = self.sessions.first() {
                    self.chat.provider = Provider::from_key(&session.provider);
                    self.chat.session = session.id.clone();
                    self.show(transcript);
                } else {
                    self.new_conversation(Provider::Local);
                }
                self.log("Project ready");
            }
            Ok(Output::Transcript(transcript)) => self.show(transcript),
            Ok(Output::Earlier(transcript)) => {
                let newer = std::mem::take(&mut self.chat.messages);
                self.show(transcript);
                self.chat.messages.extend(newer);
            }
            Ok(Output::Decided(results)) => {
                for result in results {
                    self.log(result);
                }
            }
            Err(error) => {
                self.chat.unfinished = task;
                self.say(Body::Error(error.clone()));
                self.note("!", error, Level::Error);
            }
        }
        if let Some(work) = &work
            && work.turn
        {
            if self.preferences.model.debug_learning {
                self.measure_turn(work.first);
            }
            if work.control.cancelled.load(Ordering::Acquire) {
                self.chat.resume_at = None;
            } else if let Some(reset) = self.chat.resume_at {
                let time = crate::usage_limits::local_time(reset);
                self.say(Body::Note(format!("Five-hour limit reached. This conversation will continue automatically at {time} if left open.")));
            }
        }
        // An instruction that arrived after the last step still has to be answered.
        let late = work.map_or_else(Vec::new, |work| {
            std::mem::take(&mut *work.control.steering.lock().expect("steering lock"))
        });
        if !late.is_empty() {
            self.run_task(ctx, Some(late.join("\n\n")), Vec::new());
        } else if turn && self.preferences.model.auto_approve {
            self.approve_all(ctx);
        }
    }

    /// Approve the agents' changes for the auto approve setting; `file_review` decides which.
    fn approve_all(&mut self, ctx: &egui::Context) {
        self.start(ctx, "Approving changes", false, move |project, _, emit| {
            let results = file_review::approve_agent_changes(project)?;
            if !results.is_empty() {
                emit_changes(project, emit);
            }
            Ok(Output::Decided(results))
        });
    }

    fn remember_session(&mut self, id: String) {
        if self.chat.session.starts_with(UNNAMED) {
            let unnamed = std::mem::take(&mut self.chat.session);
            self.sessions.retain(|session| session.id != unnamed);
        }
        let known = self
            .sessions
            .iter()
            .any(|session| session.id == id && session.provider == self.chat.provider.key());
        if !known {
            self.sessions.insert(
                0,
                memory::DesktopSession {
                    id: id.clone(),
                    title: self.chat.title(),
                    provider: self.chat.provider.key().into(),
                    archived: false,
                },
            );
        }
        self.chat.session = id;
    }

    fn show(&mut self, transcript: Transcript) {
        self.chat.earlier = transcript.earlier;
        self.chat.unfinished |= transcript.unfinished;
        self.chat.messages = transcript
            .entries
            .into_iter()
            .map(|entry| {
                let body = match entry {
                    Entry::User(text) => Body::User(text, Vec::new()),
                    Entry::Text(text) => Body::Text(text),
                    Entry::Step {
                        name,
                        reference,
                        arguments,
                    } => Body::Step {
                        name,
                        reference,
                        arguments,
                        call: String::new(),
                        result: String::new(),
                        pictures: Vec::new(),
                    },
                    Entry::Compacted => Body::Note("CONTEXT COMPACTED".into()),
                };
                Message::new(body, String::new())
            })
            .collect();
    }

    fn cancel(&mut self) {
        if let Some(work) = &self.chat.work {
            work.control.cancelled.store(true, Ordering::Release);
            if let Some(client) = &work.control.client {
                client.clone().shutdown();
            }
            self.settle_approval("CANCELLED");
            self.log("Stop requested");
        }
    }

    fn answer(&mut self, decision: Permission) {
        let outcome = match decision {
            Permission::Once => "ALLOWED ONCE",
            Permission::Always => "ALWAYS ALLOWED IN PROJECT",
            Permission::Conversation => "EVERYTHING ALLOWED IN CONVERSATION",
            Permission::Deny => "DENIED",
        };
        if let Some(approval) = &self.chat.approval {
            if approval.reply.send(decision).is_ok() {
                self.settle_approval(outcome);
            } else {
                self.settle_approval("EXPIRED");
                self.log("The agent stopped waiting before it received the answer");
            }
        }
    }

    /// Close the open permission request and leave one line about it in the conversation.
    fn settle_approval(&mut self, outcome: &str) {
        let Some(approval) = self.chat.approval.take() else {
            return;
        };
        self.chat.overview.asked(false);
        // A running command may be silent until it finishes.
        self.chat.doing = format!("{} · {outcome}", approval.title);
        let text = decision_line(outcome, &approval.title, &approval.details);
        self.say(Body::Note(text));
    }

    fn decide(&mut self, ctx: &egui::Context, paths: Vec<String>, decision: file_review::Decision) {
        let status = match decision {
            file_review::Decision::Approve => "Approving changes",
            file_review::Decision::Revert => "Reverting changes",
        };
        self.start(ctx, status, false, move |project, _, emit| {
            let results = file_review::decide_files(project, &paths, decision);
            emit_changes(project, emit);
            Ok(Output::Decided(results))
        });
    }

    fn confirmation(&mut self, ctx: &egui::Context) {
        let Some(paths) = self.confirm.clone() else {
            return;
        };
        let title = format!("Revert {} file(s)?", paths.len());
        if let Some(revert) = confirm(ctx, "confirm-revert", &title, &paths, "Revert") {
            self.confirm = None;
            if revert {
                self.decide(ctx, paths, file_review::Decision::Revert);
            }
        }
    }

    /// What closing SIECode would end.
    fn jobs(&self) -> Vec<String> {
        let mut jobs = Vec::new();
        let working = std::iter::once(&self.chat)
            .chain(&self.parked)
            .filter(|chat| chat.going())
            .count();
        if working > 0 {
            jobs.push(format!("{working} conversation(s) with an agent at work"));
        }
        for pane in &self.terminals {
            if let Some(command) = pane.terminal.command() {
                jobs.push(format!("{}: {command}", pane.terminal.name));
            }
        }
        if self.starting.is_some() {
            jobs.push("The local model server, still starting".into());
        }
        jobs
    }

    /// Ask before closing ends work that is going on.
    fn closing(&mut self, ctx: &egui::Context) {
        if self.leaving {
            return;
        }
        if ctx.input(|input| input.viewport().close_requested()) && self.closing.is_none() {
            let jobs = self.jobs();
            if !jobs.is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.closing = Some(jobs);
            }
        }
        let Some(jobs) = &self.closing else {
            return;
        };
        if let Some(close) = confirm(ctx, "confirm-close", "Close SIECode?", jobs, "Close") {
            self.closing = None;
            if close {
                self.leaving = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn settings(&mut self, ctx: &egui::Context, left: f32) {
        use settings::Action;
        let idle = !self.busy();
        let available = settings::Available {
            idle,
            project: self.project.as_deref(),
            terminals: self.terminal_names(),
            start: idle && self.startable(),
            stop: idle && self.server_runs(),
        };
        let open = &mut self.settings_open;
        let action = self.preferences.draw(ctx, open, left, &available);
        match action {
            Some(Action::Save) => match self.preferences.save() {
                Ok(()) => {
                    self.probe.again.store(true, Ordering::Relaxed);
                    self.toast("Settings saved");
                }
                Err(error) => self.fail(error),
            },
            Some(Action::TestServer) => {
                if let Err(error) = self.preferences.test_server(ctx) {
                    self.fail(error);
                }
            }
            Some(Action::ForgetKey) => {
                let server = self.preferences.model.endpoint().base;
                match crate::platform::credentials::delete(&server) {
                    Ok(()) => {
                        self.probe.again.store(true, Ordering::Relaxed);
                        self.toast("API key removed");
                    }
                    Err(error) => self.fail(error),
                }
            }
            Some(Action::Import) => match self.preferences.model.import_legacy() {
                Ok(()) => self.toast("Prototype settings imported. Save to keep them."),
                Err(error) => self.fail(error),
            },
            Some(Action::Browse(file)) => self.browse_model_file(ctx, file),
            Some(Action::Start) => self.start_server(ctx),
            Some(Action::Stop) => self.stop_server(),
            Some(Action::CheckSetup) => {
                let found = Arc::clone(&self.preferences.setup);
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let setup = [
                        Some(crate::Agent::Claude.setup()),
                        Some(crate::Agent::Codex.setup()),
                    ];
                    *found.lock().expect("setup lock") = setup;
                    ctx.request_repaint();
                });
            }
            Some(Action::Install(client)) => {
                if let Err(error) = client.agent().open_installer() {
                    self.fail(error);
                }
            }
            Some(Action::SignIn(client)) => {
                if let Err(error) = client.agent().open_sign_in() {
                    self.fail(error);
                }
            }
            Some(Action::ExportDebug) => self.export_debug(ctx),
            Some(Action::AddTerminal) => {
                let name = terminal::next_name(&self.terminal_names());
                self.add_terminal(ctx, name, false);
            }
            Some(Action::RemoveTerminal(name)) => self.remove_terminal(&name),
            Some(Action::RenameTerminal(old, new)) => {
                if let Err(error) = self.rename_terminal(&old, &new) {
                    self.toast(error);
                }
            }
            Some(Action::SwapTerminals(one, other)) => {
                self.terminals.swap(one, other);
                self.save_terminals();
            }
            Some(Action::MemoryMap) => {
                self.preferences.map_loading = true;
                self.start(
                    ctx,
                    "Reading the memory map",
                    false,
                    |project, control, _| {
                        crate::code_map::graph(project, &control.cancelled).map(Output::Map)
                    },
                );
            }
            Some(Action::Theme(chosen)) => {
                theme::apply(ctx, chosen);
                self.preferences.model.theme = chosen.key().into();
                self.keep_setting(|saved| saved.theme = chosen.key().into());
            }
            Some(Action::ToolServers) => {
                let servers = self.preferences.model.tool_servers.clone();
                self.keep_setting(|saved| saved.tool_servers = servers);
            }
            Some(Action::Terminal) => {
                if let Some(project) = &self.project {
                    let session = if self.chat.session.trim().is_empty() {
                        Session::New
                    } else {
                        Session::Resume(self.chat.session.trim().into())
                    };
                    if let Err(error) = self
                        .chat
                        .provider
                        .agent()
                        .open_console(project, session, None)
                    {
                        self.fail(error);
                    }
                }
            }
            Some(Action::Search(query)) => {
                self.start(ctx, "Searching memory", false, move |project, _, _| {
                    memory::history(project, &query).map(Output::Search)
                });
            }
            Some(Action::SearchSource(query)) => {
                self.start(
                    ctx,
                    "Searching source",
                    false,
                    move |project, control, _| {
                        crate::project_search::search(project, &query, &control.cancelled)
                            .map(Output::Search)
                    },
                );
            }
            Some(Action::ForgetRule(rule)) => {
                if let Some(project) = &self.project
                    && let Err(error) = permissions::forget(project, &rule)
                {
                    self.fail(error);
                }
                self.load_rules();
            }
            Some(Action::ReadIndex) => {
                if let Some(project) = self.project.clone() {
                    self.preferences.read_index(ctx, project);
                }
            }
            Some(Action::Labels(change)) => {
                if let Some(project) = self.project.clone() {
                    self.preferences.read_labels(ctx, project, change);
                    self.preferences.refresh_index();
                }
            }
            Some(Action::RebuildSource) => {
                self.start(ctx, "Indexing project", false, |project, control, _| {
                    crate::project_search::rebuild(project, &control.cancelled).map(Output::Search)
                });
            }
            None => {}
        }
    }

    /// Save one setting at once. Other edits on the pages wait for Save settings.
    fn keep_setting(&mut self, change: impl FnOnce(&mut ModelSettings)) {
        let saved = ModelSettings::load().and_then(|mut saved| {
            change(&mut saved);
            saved.save()
        });
        if let Err(error) = saved {
            self.fail(error);
        }
    }

    fn show_toast(&mut self, ctx: &egui::Context, inspector: f32) {
        const VISIBLE: Duration = Duration::from_millis(5500);
        let Some((text, shown)) = &self.toast else {
            return;
        };
        let Some(left) = VISIBLE.checked_sub(shown.elapsed()) else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left);
        egui::Area::new(egui::Id::new("toast"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-inspector - 37.0, -22.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::colors().hover)
                    .stroke(egui::Stroke::new(theme::LINE, theme::colors().edge))
                    .inner_margin(egui::Margin::symmetric(16, 11))
                    .show(ui, |ui| {
                        ui.set_max_width(440.0);
                        let text = theme::pixel(text, 19.0).color(theme::colors().text);
                        ui.add(egui::Label::new(text).wrap());
                    });
            });
    }

    fn say(&mut self, body: Body) {
        self.chat.messages.push(Message::new(body, clock()));
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    /// Give the project another terminal section, and keep it for the next time.
    fn add_terminal(&mut self, ctx: &egui::Context, name: String, by_agent: bool) {
        if let Some(project) = &self.project {
            self.terminals.push(new_pane(ctx, project, &name, by_agent));
            self.save_terminals();
        }
    }

    /// Take a terminal away. What runs in it ends with it.
    fn remove_terminal(&mut self, name: &str) {
        self.terminals.retain(|pane| pane.terminal.name != name);
        self.save_terminals();
    }

    fn rename_terminal(&mut self, old: &str, new: &str) -> Result<(), String> {
        let mut names = self.terminal_names();
        let place = names.iter().position(|name| name == old);
        let place = place.ok_or("The terminal is gone.")?;
        names.remove(place);
        let name = terminal::checked_name(new, &names)?;
        self.terminals[place].terminal.rename(&name)?;
        self.save_terminals();
        Ok(())
    }

    fn find_terminal(&self, name: &str) -> Result<Found, String> {
        agents::find(self.terminals.iter().map(|pane| &pane.terminal), name)
    }

    /// Open the terminal that an agent found, once the user has allowed it to work there.
    fn lend_terminal(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        stop: bool,
    ) -> Result<Access, String> {
        if self.find_terminal(name)?.new {
            self.add_terminal(ctx, name.to_owned(), true);
        }
        let mut panes = self.terminals.iter_mut();
        let pane = panes.find(|pane| pane.terminal.name == name);
        let pane = pane.ok_or("No project is open.")?;
        pane.open = true;
        if stop {
            pane.terminal.stop();
        }
        pane.terminal.lend()
    }

    /// Keep the terminals' names, their order and who opened them.
    fn save_terminals(&mut self) {
        let Some(project) = &self.project else {
            return;
        };
        let opened = self.terminals.iter().map(|pane| &pane.terminal);
        let opened = opened.filter(|terminal| terminal.by_agent);
        let by_agents: Vec<_> = opened.map(|terminal| terminal.name.clone()).collect();
        let saved = terminal::save_names(project, &self.terminal_names())
            .and_then(|()| terminal::save_opened_by_agents(project, &by_agents));
        if let Err(error) = saved {
            self.fail(error);
        }
    }

    fn terminal_names(&self) -> Vec<String> {
        self.terminals
            .iter()
            .map(|pane| pane.terminal.name.clone())
            .collect()
    }

    /// Read the open project's saved permission rules for the settings.
    fn load_rules(&mut self) {
        self.preferences.rules = match &self.project {
            Some(project) => permissions::rules(project).unwrap_or_default(),
            None => Vec::new(),
        };
    }

    fn fail(&mut self, error: impl Into<String>) {
        let error = error.into();
        self.toast(error.clone());
        self.note("!", error, Level::Error);
    }

    fn log(&mut self, text: impl Into<String>) {
        self.note("·", text.into(), Level::Normal);
    }

    fn note(&mut self, glyph: &'static str, text: String, level: Level) {
        self.record(glyph, text, String::new(), level);
    }

    /// Adds a line to the activity list, with what it shows when opened.
    fn record(&mut self, glyph: &'static str, text: String, detail: String, level: Level) {
        if self.activity.len() >= 500 {
            self.activity.drain(..250);
        }
        // Unique for the whole run, so an opened row never reopens on a later entry.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.activity.push(Activity {
            id,
            glyph,
            text,
            detail,
            time: clock(),
            level,
        });
    }
}

/// A terminal of the project, whose shell starts when its section is opened.
fn new_pane(ctx: &egui::Context, project: &Path, name: &str, by_agent: bool) -> inspector::Pane {
    let mut terminal = Terminal::new(project, name, waker(ctx));
    terminal.by_agent = by_agent;
    inspector::Pane::new(terminal)
}

/// Has the window draw what another thread has got.
fn waker(ctx: &egui::Context) -> impl Fn() + Clone + Send + Sync + 'static {
    let ctx = ctx.clone();
    move || ctx.request_repaint()
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.cancel();
        for chat in &self.parked {
            chat.stop();
        }
    }
}

fn read_transcript(project: &Path, session: &memory::DesktopSession) -> Result<Transcript, String> {
    if Provider::from_key(&session.provider) == Provider::Local {
        return local_agent::transcript(project, &session.id, None);
    }
    let turns = memory::agent_transcript(project, &session.provider, &session.id)?;
    Ok(Transcript {
        entries: turns
            .into_iter()
            .map(|(role, text)| match role.as_str() {
                "user" => Entry::User(text),
                _ => Entry::Text(text),
            })
            .collect(),
        ..Transcript::default()
    })
}

fn emit_changes(project: &Path, emit: &dyn Fn(Event)) {
    match inspector::changes(project) {
        Ok(changes) => emit(Event::Changes(changes)),
        Err(error) => emit(Event::Activity("!", error, String::new(), Level::Error)),
    }
}

/// Turn the agent's progress into window events on the worker thread.
fn report(project: &Path, emit: &dyn Fn(Event), progress: Progress<'_>) {
    emit(match progress {
        Progress::Delta(text) => Event::Delta(text.into()),
        Progress::Message(text) => Event::Message(text.into()),
        Progress::Steered(text) => Event::User(text.into()),
        Progress::Action {
            name,
            reference,
            arguments,
        } => Event::Call(
            String::new(),
            name.into(),
            reference.into(),
            local_agent::pretty(arguments),
        ),
        Progress::Failed(text) => Event::Activity("!", text.into(), String::new(), Level::Warning),
        Progress::Activity(text) => Event::Activity("›", text.into(), String::new(), Level::Normal),
        Progress::Result(text, pictures) => {
            Event::Result(String::new(), text.into(), pictures.to_vec())
        }
        Progress::Output(text) => Event::Output(String::new(), text.into()),
        Progress::Context {
            tokens,
            budget,
            compactions,
        } => Event::Context(Context {
            tokens,
            budget,
            compactions,
        }),
        Progress::Compacted(tokens) => Event::Compacted(tokens),
        Progress::Generated { tokens, seconds } => Event::Generated(tokens, seconds),
        Progress::Edited => return emit_changes(project, emit),
    });
}

/// The new position of a dragged edge, or an inner `None` to restore the usual width.
fn panel_edge(ui: &mut egui::Ui, screen: Rect, x: f32, id: &str) -> Option<Option<f32>> {
    // The chat's scroll bar ends where the strip begins.
    let strip = Rect::from_min_max(pos2(x, screen.top()), pos2(x + 11.0, screen.bottom()));
    let response = ui
        .interact(strip, ui.id().with(id), egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if response.hovered() || response.dragged() {
        // As far from both window borders as the short dividers are from the upper one.
        let gap = titlebar::SPACE + theme::DIVIDER;
        let top = pos2(x, screen.top() + theme::DIVIDER);
        let line = Rect::from_min_max(top, pos2(x + theme::LINE, screen.bottom() - gap));
        ui.painter().rect_filled(line, 0.0, theme::colors().edge);
    }
    if response.double_clicked() {
        return Some(None);
    }
    let moved = response
        .dragged()
        .then(|| response.interact_pointer_pos())?;
    ui.ctx().request_repaint();
    moved.map(|at| Some(at.x))
}

/// The window's terminals for an agent's thread, which asks the window by events.
struct Terminals<'a>(&'a dyn Fn(Event), &'a Path);

impl Terminals<'_> {
    fn ask<T>(&self, event: impl FnOnce(mpsc::SyncSender<T>) -> Event) -> Result<T, String> {
        let (reply, answer) = mpsc::sync_channel(1);
        (self.0)(event(reply));
        let answer = answer.recv();
        answer.map_err(|_| "The conversation was closed.".to_owned())
    }
}

impl agents::Window for Terminals<'_> {
    fn find(&self, name: &str) -> Result<Found, String> {
        self.ask(|reply| Event::FindTerminal(name.into(), reply))?
    }

    fn lend(&self, name: &str, stop: bool) -> Result<Access, String> {
        self.ask(|reply| Event::LendTerminal(name.into(), stop, reply))?
    }

    fn read(&self, name: &str) -> Result<String, String> {
        terminal::read(self.1, name, &self.ask(Event::Standings)?)
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        self.ask(|reply| Event::RemoveTerminal(name.into(), reply))?
    }
}

/// Decide one request of an agent: allowed in this conversation, covered by a rule saved for
/// the project, or put to the user, whose answer can save a rule or allow the rest of the
/// conversation.
fn ask(
    project: &Path,
    everything: &AtomicBool,
    control: &Control,
    emit: &dyn Fn(Event),
    request: &Request<'_>,
) -> Permission {
    let allowed = |reason: &str| {
        let text = decision_line(reason, request.title, request.details);
        emit(Event::Activity(
            "+",
            text,
            request.details.into(),
            Level::Normal,
        ));
        Permission::Once
    };
    if everything.load(Ordering::Acquire) {
        return allowed("Allowed in this conversation");
    }
    if permissions::allowed(project, &request.kind) {
        return allowed("Allowed by a project rule");
    }
    let decision = request_approval(control, emit, request);
    match decision {
        Permission::Always => match permissions::remember(project, &request.kind) {
            Ok(rule) => {
                let text = format!("Saved for this project: always allow {}", rule.label);
                emit(Event::Activity("+", text, String::new(), Level::Normal));
            }
            Err(error) => emit(Event::Activity("!", error, String::new(), Level::Warning)),
        },
        Permission::Conversation => everything.store(true, Ordering::Release),
        Permission::Once | Permission::Deny => {}
    }
    decision
}

/// Block the worker until the user answers, steers or stops the task. A request waits for
/// as long as the user is away: expiring it would tell the agent the user declined.
fn request_approval(control: &Control, emit: &dyn Fn(Event), request: &Request<'_>) -> Permission {
    let (reply, result) = mpsc::sync_channel(1);
    emit(Event::Approval(Approval {
        title: request.title.into(),
        details: request.details.into(),
        rule: permissions::rule(&request.kind).map(|rule| rule.label),
        reply,
    }));
    while !control.cancelled.load(Ordering::Acquire)
        && control.steering.lock().expect("steering lock").is_empty()
    {
        match result.recv_timeout(Duration::from_millis(100)) {
            Ok(choice) => return choice,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Permission::Deny,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    emit(Event::Withdrawn);
    Permission::Deny
}

/// What was decided about a request, on one line with the first line of its details.
fn decision_line(outcome: &str, title: &str, details: &str) -> String {
    match details.lines().next() {
        Some(subject) => format!("{outcome} · {title} · {subject}"),
        None => format!("{outcome} · {title}"),
    }
}

fn clock() -> String {
    let now = crate::platform::local_time();
    format!("{:02}:{:02}:{:02}", now.hour, now.minute, now.second)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turn of the open conversation whose events the test sends.
    fn turn(workspace: &mut Workspace) -> mpsc::Sender<Event> {
        let (sender, receiver) = mpsc::channel();
        workspace.chat.work = Some(Work {
            receiver,
            control: Arc::new(Control {
                cancelled: AtomicBool::new(false),
                client: None,
                steering: Mutex::default(),
            }),
            turn: true,
            started: Instant::now(),
            seed: 0,
            first: workspace.chat.messages.len(),
        });
        sender
    }

    #[test]
    fn window_title_is_only_the_project_folder_when_open() {
        assert_eq!(window_title(None), "SIECode");
        assert_eq!(
            window_title(Some(Path::new("/Projects/My Project"))),
            "My Project"
        );
        assert_eq!(window_title(Some(Path::new(r"C:\"))), r"C:\");
    }

    #[test]
    fn only_the_open_conversation_can_wait_for_a_reset() {
        let ctx = egui::Context::default();
        let mut workspace = Workspace::default();
        workspace.new_conversation(Provider::Claude);
        workspace.preferences.model.codex_continue = true;
        workspace.receive(Event::Session("session".into(), Some(20)));
        assert_eq!(workspace.chat.resume_at, None);
        workspace.preferences.model.claude_continue = true;
        workspace.receive(Event::Session("session".into(), Some(20)));
        workspace.continue_after_reset(&ctx, 19);
        assert_eq!(workspace.chat.resume_at, Some(20));
        workspace.preferences.model.claude_continue = false;
        workspace.continue_after_reset(&ctx, 20);
        assert_eq!(workspace.chat.resume_at, None);
        workspace.new_conversation(Provider::Codex);
        workspace.receive(Event::Session("thread".into(), Some(20)));
        assert_eq!(workspace.chat.resume_at, Some(20));
        workspace.new_conversation(Provider::Codex);
        assert_eq!(workspace.chat.resume_at, None);
    }

    #[test]
    fn command_approval_resumes_the_waiting_turn_without_steering() {
        let mut workspace = Workspace::default();
        let events = turn(&mut workspace);
        let control = workspace.chat.work.as_ref().unwrap().control.clone();
        let worker = std::thread::spawn(move || {
            request_approval(
                &control,
                &|event| events.send(event).unwrap(),
                &Request {
                    title: "Codex command approval",
                    details: "cargo test",
                    kind: permissions::Kind::Command("cargo test"),
                },
            )
        });
        let event = workspace
            .chat
            .work
            .as_ref()
            .unwrap()
            .receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        workspace.receive(event);
        workspace.answer(Permission::Once);
        assert!(worker.join().unwrap().allows());
        assert!(workspace.chat.approval.is_none());
        assert!(workspace.chat.doing.contains("ALLOWED ONCE"));
    }

    #[test]
    fn a_conversation_goes_on_unseen_while_another_is_open() {
        let ctx = egui::Context::default();
        let mut workspace = Workspace::default();
        workspace.project = Some(PathBuf::from("."));
        workspace.chat.provider = Provider::Claude;
        workspace.say(Body::User("Fix the build".into(), Vec::new()));
        workspace.list_new_conversation("Fix the build");
        let first = workspace.chat.session.clone();
        assert!(first.starts_with(UNNAMED));
        let events = turn(&mut workspace);

        // Opening a new conversation leaves the first one working.
        workspace.new_conversation(Provider::Claude);
        assert_eq!(workspace.parked.len(), 1);
        assert!(workspace.chat.messages.is_empty());
        events
            .send(Event::Delta("Half of an answer".into()))
            .unwrap();
        workspace.poll(&ctx);
        assert!(workspace.chat.live.text.is_empty());
        assert_eq!(workspace.parked[0].live.text, "Half of an answer");
        assert_eq!(workspace.state_of("claude", &first), Some(false));

        // It opens as it is, and the empty one is let go.
        workspace.open_conversation(&ctx, Provider::Claude, first.clone());
        assert!(workspace.parked.is_empty());
        assert_eq!(workspace.chat.live.text, "Half of an answer");

        // Left again and ended there, it is let go, and its unnamed listing with it.
        workspace.new_conversation(Provider::Claude);
        events.send(Event::Done(Err("stopped".into()))).unwrap();
        workspace.poll(&ctx);
        assert!(workspace.parked.is_empty());
        assert!(workspace.sessions.iter().all(|session| session.id != first));
        assert!(workspace.toast.is_some());
    }

    #[test]
    fn command_output_goes_into_its_step_and_stays_with_its_conversation() {
        let ctx = egui::Context::default();
        let mut workspace = Workspace::default();
        workspace.project = Some(PathBuf::from("."));
        workspace.chat.provider = Provider::Codex;
        workspace.say(Body::User("Run the tests".into(), Vec::new()));
        workspace.list_new_conversation("Run the tests");
        let events = turn(&mut workspace);
        for (id, name) in [("a", "run"), ("b", "run")] {
            let call = Event::Call(id.into(), name.into(), "cargo test".into(), String::new());
            events.send(call).unwrap();
        }
        events
            .send(Event::Output("a".into(), "first ".into()))
            .unwrap();
        events
            .send(Event::Output("b".into(), "second".into()))
            .unwrap();
        events
            .send(Event::Output("a".into(), "done".into()))
            .unwrap();
        // A problem the agent reports is told in the conversation.
        let warning = Event::Activity(
            "!",
            "Codex error · retrying".into(),
            String::new(),
            Level::Warning,
        );
        events.send(warning).unwrap();
        workspace.poll(&ctx);
        let results: Vec<_> = workspace
            .chat
            .messages
            .iter()
            .filter_map(|message| match &message.body {
                Body::Step { call, result, .. } => Some((call.as_str(), result.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(results, [("a", "first done"), ("b", "second")]);
        assert!(matches!(
            &workspace.chat.messages.last().unwrap().body,
            Body::Note(text) if text == "Codex error · retrying"
        ));
        assert_eq!(workspace.chat.output, "first seconddone");
        // Another conversation has none of it.
        workspace.new_conversation(Provider::Claude);
        assert!(workspace.chat.output.is_empty());
        assert_eq!(workspace.parked[0].output, "first seconddone");
    }

    #[test]
    fn a_pasted_image_is_kept_once_as_a_png() {
        let folder = tempfile::tempdir().unwrap();
        let pixels = [255u8, 0, 0, 255].repeat(6);
        let pasted = || arboard::ImageData {
            width: 3,
            height: 2,
            bytes: pixels.as_slice().into(),
        };
        let path = save_pasted(pasted(), folder.path()).unwrap();
        assert_eq!(save_pasted(pasted(), folder.path()).unwrap(), path);
        let image = image::open(&path).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (3, 2));
        assert_eq!(image.get_pixel(2, 1).0, [255, 0, 0, 255]);
        let wrong = arboard::ImageData {
            width: 4,
            height: 4,
            bytes: pixels.as_slice().into(),
        };
        assert!(save_pasted(wrong, folder.path()).is_err());
    }
}
