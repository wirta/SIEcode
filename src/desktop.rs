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
mod settings;
mod shell;
mod theme;
mod titlebar;

use crate::local_agent::{Entry, Transcript};
use crate::local_model::{Model, Problem, Progress};
use crate::model_settings::Endpoint;
use crate::permissions::{self, Permission, Request};
use crate::{
    Agent, Session, agent_bridge, file_review, local_agent, local_model, memory, project_directory,
};
use chat::{Body, Message};
use eframe::egui::{self, Rect, pos2, vec2};
use inspector::{Activity, Change, Level};
use native_windows_gui as nwg;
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
    Step {
        name: String,
        reference: String,
        arguments: String,
    },
    /// An agent's tool call: its id, name, what it works on, and its input.
    Call(String, String, String, String),
    /// What a call returned: the call's id, or empty for the local agent's last step.
    Result(String, String),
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
    /// What the agent is doing now and what the conversation has done.
    overview: overview::Overview,
    /// The output of the commands its agent ran, newest last, for the OUTPUT section.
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
    /// Panel widths the user has dragged. Without one the window size decides.
    sidebar_width: Option<f32>,
    inspector_width: Option<f32>,
    settings_open: bool,
    /// The memory map, while it is open.
    memory_map: Option<memory_map::MemoryMap>,
    preferences: settings::Settings,
    probe: Arc<Probe>,
    server: Option<local_model::Server>,
    starting: Option<mpsc::Receiver<Result<local_model::Server, String>>>,
    server_output: String,
    processes: Arc<crate::processes::Processes>,
    approval_height: f32,
    toast: Option<(String, Instant)>,
    requested_scale: Option<f32>,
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
    leave_own_console();
    nwg::init().map_err(|error| error.to_string())?;
    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!(concat!(env!("OUT_DIR"), "/window.png")))
            .map_err(|error| error.to_string())?;
    let title = window_title(project.as_deref());
    let options = |renderer| eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(&title)
            .with_decorations(false)
            .with_icon(icon.clone())
            .with_inner_size([1250.0, 800.0])
            .with_min_inner_size([750.0, 530.0]),
        renderer,
        wgpu_options: direct3d(),
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::windows::EventLoopBuilderExtWindows;
            builder.with_msg_hook(paste_hook);
        })),
        ..Default::default()
    };
    // Direct3D 12 through wgpu draws a frame with a fraction of the processor time OpenGL
    // takes on some drivers. A machine where it cannot start gets OpenGL, as does anyone
    // who sets SIECODE_RENDERER=glow.
    if std::env::var("SIECODE_RENDERER").as_deref() != Ok("glow")
        && open_window(options(eframe::Renderer::Wgpu), project.clone()).is_ok()
    {
        return Ok(());
    }
    open_window(options(eframe::Renderer::Glow), project)
}

/// Set when Ctrl+V or Shift+Insert is pressed. egui hears of a paste only when the clipboard
/// holds text, so the composer checks this for a copied image.
static PASTE: AtomicBool = AtomicBool::new(false);

/// SIECode is a console program, so that its commands print in a terminal. Started from
/// Explorer or a shortcut, it gets a console of its own, which the window leaves empty; it is let
/// go, and closes. A console shared with the terminal SIECode was started from stays. Programs
/// SIECode starts are started without a console window of their own.
fn leave_own_console() {
    use windows_sys::Win32::System::Console::{
        FreeConsole, GetConsoleProcessList, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };
    let mut processes = [0u32; 2];
    // SAFETY: the list has room for the two entries the call is told about.
    let sharing = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 2) };
    if sharing == 1 {
        // SAFETY: SIECode is the console's only process, and nothing of SIECode uses it.
        unsafe { FreeConsole() };
        // The console's handles stay behind, dead. A program started with SIECode's own input
        // and output, such as Explorer for a link, would be given them and not start.
        for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: the handle is only forgotten, which is what having no console means.
            unsafe { SetStdHandle(handle, std::ptr::null_mut()) };
        }
    }
}

/// Sees each window message before winit does, and lets winit handle all of them.
fn paste_hook(message: *const std::ffi::c_void) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_INSERT, VK_SHIFT, VK_V,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, WM_KEYDOWN};
    // SAFETY: winit passes the message it is about to dispatch.
    let message = unsafe { &*message.cast::<MSG>() };
    if message.message == WM_KEYDOWN {
        // SAFETY: GetKeyState only reads the keyboard state of this thread.
        let held = |key| unsafe { GetKeyState(i32::from(key)) } < 0;
        let key = message.wParam as u16;
        if key == VK_V && held(VK_CONTROL) || key == VK_INSERT && held(VK_SHIFT) {
            PASTE.store(true, Ordering::Relaxed);
        }
    }
    false
}

/// Keep a pasted image as a PNG file, which the agents read like an attached one, and the
/// chat shows again when the conversation is reopened. Its name is the hash of its pixels,
/// so pasting the same image twice keeps one file.
fn save_pasted(image: arboard::ImageData, folder: &Path) -> Result<PathBuf, String> {
    use sha2::{Digest, Sha256};
    let (width, height) = (image.width as u32, image.height as u32);
    let pixels = image::RgbaImage::from_raw(width, height, image.bytes.into_owned())
        .ok_or("the clipboard's image has the wrong size")?;
    let mut png = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    let png = png.into_inner();
    let hash = Sha256::digest(&png);
    let name: String = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let path = folder.join(format!("pasted-{name}.png"));
    if !path.exists() {
        std::fs::write(&path, png).map_err(|error| error.to_string())?;
    }
    Ok(path)
}

/// wgpu limited to Direct3D 12. Left to choose, it takes Vulkan where the driver has it: a
/// Vulkan window is not composed with the desktop, so it stutters when moved, and it loads
/// every backend's driver beside it, which tripled the memory in use. The integrated GPU
/// is preferred, as a window needs no more, and one drawn on the other GPU of a laptop is
/// copied to the screen's every frame.
fn direct3d() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let setup = WgpuSetupCreateNew::default();
    WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(WgpuSetupCreateNew {
            instance_descriptor: wgpu::InstanceDescriptor {
                backends: wgpu::Backends::DX12,
                ..setup.instance_descriptor
            },
            power_preference: wgpu::PowerPreference::LowPower,
            // A window's few textures need no large blocks reserved in advance.
            device_descriptor: std::sync::Arc::new(move |adapter| wgpu::DeviceDescriptor {
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..(setup.device_descriptor)(adapter)
            }),
            ..setup
        }),
        ..WgpuConfiguration::default()
    }
}

fn open_window(options: eframe::NativeOptions, project: Option<PathBuf>) -> Result<(), String> {
    eframe::run_native(
        "SIECode",
        options,
        Box::new(move |cc| {
            let settings = crate::model_settings::ModelSettings::load();
            let chosen = settings.as_ref().map(|settings| settings.theme.as_str());
            theme::install(&cc.egui_ctx, theme::Theme::from_key(chosen.unwrap_or("")));
            egui_extras::install_image_loaders(&cc.egui_ctx);
            let mut workspace = Workspace::default();
            workspace.composer_height = composer::HEIGHT;
            workspace.probe = Probe::start(&cc.egui_ctx);
            workspace.requested_scale = std::env::var("SIECODE_UI_SCALE")
                .ok()
                .and_then(|value| value.parse::<f32>().ok())
                .filter(|value| (0.75..=2.5).contains(value));
            match settings {
                Ok(settings) => workspace.preferences.model = settings,
                Err(error) => workspace.fail(error),
            }
            if let Some(project) = project {
                workspace.set_project(&cc.egui_ctx, project);
            }
            Ok(Box::new(workspace))
        }),
    )
    .map_err(|error| error.to_string())
}

impl eframe::App for Workspace {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some(scale) = self.requested_scale
            && let Some(native) = ctx.input(|input| input.viewport().native_pixels_per_point)
        {
            ctx.set_zoom_factor(scale / native);
            self.requested_scale = None;
        }
        self.poll(ctx);
        self.poll_server(ctx);
        self.poll_models();
        self.watch_agent(ctx);
        let screen = ctx.screen_rect();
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
            self.settings(ctx, sidebar.max(10.0));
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
        chat::view(ctx, &mut self.picture);
        self.confirmation(ctx);
        self.closing(ctx);
        self.show_toast(ctx, inspector);
        // A paste the composer did not take in this frame is not kept for a later one.
        PASTE.store(false, Ordering::Relaxed);
    }
}

impl Workspace {
    /// Widths of the conversation list and the inspector. An open panel always stays
    /// visible, and the chat gives up its width in a small window.
    fn panel_widths(&self, screen: f32) -> (f32, f32) {
        const SIDEBAR: f32 = 192.0;
        const INSPECTOR: f32 = 220.0;
        let wide = screen > 1150.0;
        let reserved = if self.inspector_hidden {
            0.0
        } else {
            INSPECTOR
        };
        let main = (screen - SIDEBAR - INSPECTOR).clamp(338.0, 440.0);
        let sidebar = if self.sidebar_hidden {
            0.0
        } else {
            let most = (screen - main - reserved).clamp(SIDEBAR, 420.0);
            let usual = if wide { 238.0 } else { SIDEBAR };
            self.sidebar_width.unwrap_or(usual).clamp(SIDEBAR, most)
        };
        let inspector = if self.inspector_hidden {
            0.0
        } else {
            let most = (screen - main - sidebar).max(INSPECTOR);
            let usual = if wide { 315.0 } else { 260.0 };
            self.inspector_width.unwrap_or(usual).clamp(INSPECTOR, most)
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

    /// Whether SIECode may start its own server: the settings use one and nothing answers.
    fn startable(&self) -> bool {
        !self.preferences.model.external
            && self.server.is_none()
            && self.starting.is_none()
            && !self.connected()
            && self.probe.problem().is_none()
    }

    fn start_server(&mut self) {
        if self.server.is_some() || self.starting.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let settings = self.preferences.model.clone();
        // Checking the executable for TurboQuant support can take seconds.
        std::thread::spawn(move || {
            let _ = sender.send(local_model::start_server(&settings));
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

    fn poll_server(&mut self, ctx: &egui::Context) {
        self.probe.watch(self.preferences.model.endpoint());
        if let Some(starting) = &self.starting {
            match starting.try_recv() {
                Ok(Ok(server)) => {
                    self.server = Some(server);
                    self.starting = None;
                }
                Ok(Err(error)) => {
                    self.starting = None;
                    self.server_lost(error);
                }
                Err(mpsc::TryRecvError::Disconnected) => self.starting = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        let Some(server) = self.server.as_mut() else {
            return;
        };
        self.server_output = server.output();
        match server.status() {
            Ok(None) => ctx.request_repaint_after(Duration::from_millis(250)),
            Ok(Some(status)) => {
                self.server = None;
                self.server_lost(format!("llama-server exited ({status})"));
            }
            Err(error) => {
                self.server = None;
                self.server_lost(error.to_string());
            }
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
        if let Some(mut server) = self.server.take() {
            if let Err(error) = server.stop() {
                self.fail(error.to_string());
            }
            // A server stopped on purpose has nothing more to say; the output of one that
            // failed stays, as it tells why.
            self.server_output.clear();
            self.log("Model server stopped");
        }
    }

    /// Let the user choose files; none when the dialog was cancelled or could not open.
    fn pick_files(&mut self, title: &str, filter: &str, several: bool) -> Option<nwg::FileDialog> {
        let mut picker = nwg::FileDialog::default();
        let result = nwg::FileDialog::builder()
            .action(nwg::FileDialogAction::Open)
            .multiselect(several)
            .title(title)
            .filters(filter)
            .build(&mut picker);
        if let Err(error) = result {
            self.fail(error.to_string());
            return None;
        }
        picker.run(None::<nwg::ControlHandle>).then_some(picker)
    }

    fn browse_model_file(&mut self, file: settings::ModelFile) {
        use settings::ModelFile;
        let (title, filter) = match file {
            ModelFile::Executable => ("Choose llama-server", "Programs(*.exe)"),
            ModelFile::Model => ("Choose a GGUF model", "GGUF models(*.gguf)"),
            ModelFile::Projector => ("Choose a multimodal projector", "GGUF models(*.gguf)"),
        };
        let Some(picker) = self.pick_files(title, filter, false) else {
            return;
        };
        let model = &mut self.preferences.model;
        let slot = match file {
            ModelFile::Executable => &mut model.executable,
            ModelFile::Model => &mut model.model_file,
            ModelFile::Projector => &mut model.projector,
        };
        match picker.get_selected_item() {
            Ok(path) => *slot = path.into(),
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn attach_images(&mut self) {
        let title = "Attach PNG, JPEG, or BMP images";
        let filter = "Images(*.png;*.jpg;*.jpeg;*.bmp)";
        let Some(picker) = self.pick_files(title, filter, true) else {
            return;
        };
        match picker.get_selected_items() {
            Ok(paths) => self.attach(paths.into_iter().map(PathBuf::from)),
            Err(error) => self.fail(error.to_string()),
        }
    }

    /// Attach the images on the clipboard: a copied picture, or image files copied in a file
    /// manager. Text on the clipboard goes into the prompt as usual, so it attaches nothing.
    fn paste_images(&mut self) {
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return;
        };
        if clipboard.get_text().is_ok_and(|text| !text.is_empty()) {
            return;
        }
        if let Ok(files) = clipboard.get().file_list() {
            let images = files.into_iter().filter(|path| {
                let extension = path.extension().unwrap_or_default().to_string_lossy();
                ["png", "jpg", "jpeg", "bmp"].contains(&extension.to_ascii_lowercase().as_str())
            });
            self.attach(images);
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
        let mut picker = nwg::FileDialog::default();
        let result = nwg::FileDialog::builder()
            .action(nwg::FileDialogAction::OpenDirectory)
            .title("Open SIECode project")
            .build(&mut picker);
        if let Err(error) = result {
            self.fail(error.to_string());
            return;
        }
        if !picker.run(None::<nwg::ControlHandle>) {
            return;
        }
        match picker
            .get_selected_item()
            .map_err(|error| error.to_string())
            .and_then(|path| project_directory(PathBuf::from(path)))
        {
            Ok(project) => self.set_project(ctx, project),
            Err(error) => self.fail(error),
        }
    }

    fn set_project(&mut self, ctx: &egui::Context, project: PathBuf) {
        let title = window_title(Some(&project));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        // The terminals belong to the project: the previous one's end with their commands.
        self.terminals = crate::terminal::names(&project)
            .iter()
            .map(|name| inspector::Pane::new(crate::terminal::Terminal::new(&project, name)))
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
            self.start_server();
        }
        let starting = !model.external && (self.server.is_some() || self.starting.is_some());
        let session = self.chat.session.clone();
        let everything = Arc::clone(&self.chat.everything);
        let processes = Arc::clone(&self.processes);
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
                    processes: &processes,
                    report: &|progress| report(project, emit, progress),
                    approval: &|request| ask(project, &everything, control, emit, &request),
                },
            )
            .map(Output::Answer)
        });
        self.mark_turn();
        self.chat.doing = if starting {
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
        self.start(
            ctx,
            "Compacting the context",
            false,
            move |project, _, _| {
                let settings = local_model::fitted(&settings)?;
                local_agent::compact(project, &session, &settings).map(Output::Note)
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
                result: &|id, text| emit(Event::Result(id.into(), text.into())),
                output: &|id, text| emit(Event::Output(id.into(), text.into())),
                approval: &|request| ask(project, &everything, control, emit, &request).allows(),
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
            // Another agent's process does not serve this conversation.
            if running
                .as_mut()
                .is_some_and(|running| !running.is(&provider.agent()) || !running.alive())
            {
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
            Event::Step {
                name,
                reference,
                arguments,
            } => {
                let label = format!("{name} {}", reference.replace(['\r', '\n'], " "));
                self.chat.doing = label.chars().take(160).collect();
                self.chat.overview.called("", &name, &reference, &arguments);
                self.say(Body::Step {
                    name,
                    reference,
                    arguments,
                    call: String::new(),
                    result: String::new(),
                });
            }
            Event::Call(id, name, reference, arguments) => {
                // Shown like the local agent's own steps.
                let label = format!("{name} {}", reference.replace(['\r', '\n'], " "));
                self.chat.doing = label.chars().take(160).collect();
                self.chat
                    .overview
                    .called(&id, &name, &reference, &arguments);
                self.say(Body::Step {
                    name,
                    reference,
                    arguments,
                    call: id,
                    result: String::new(),
                });
            }
            Event::Result(id, text) => {
                self.chat.overview.returned(&id, &text, clock());
                let shown = &text[..text.floor_char_boundary(STEP_LIMIT)];
                let said =
                    self.chat.messages.iter_mut().rev().find_map(|message| {
                        match &mut message.body {
                            Body::Step { call, result, .. } if *call == id => Some(result),
                            _ => None,
                        }
                    });
                if let Some(result) = said {
                    *result = shown.to_owned();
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
            Event::Done(_) => unreachable!("handled by poll"),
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
        let subject = approval.details.lines().next().unwrap_or_default();
        let text = format!("{outcome} · {} · {subject}", approval.title);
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
            if let Some(command) = &pane.terminal.command {
                jobs.push(format!("{}: {command}", pane.terminal.name));
            }
        }
        let processes = self.processes.running();
        if processes > 0 {
            jobs.push(format!("{processes} program(s) an agent started"));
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
            project: self.project.is_some(),
            terminals: self.terminal_names(),
            start: idle && self.startable(),
            stop: idle && self.server.is_some(),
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
                match crate::credentials::delete(&server) {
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
            Some(Action::Browse(file)) => self.browse_model_file(file),
            Some(Action::Start) => self.start_server(),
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
            Some(Action::AddTerminal) => self.add_terminal(),
            Some(Action::RemoveTerminal(name)) => self.remove_terminal(&name),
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
                // Only the theme is kept; other unsaved edits wait for Save settings.
                let saved = crate::model_settings::ModelSettings::load().and_then(|mut saved| {
                    saved.theme = chosen.key().into();
                    saved.save()
                });
                if let Err(error) = saved {
                    self.fail(error);
                }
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
                    let read = Arc::clone(&self.preferences.index);
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let usage = crate::project_search::usage(&project);
                        *read.lock().expect("index lock") = Some(usage);
                        ctx.request_repaint();
                    });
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

    /// Read the open project's saved permission rules for the settings.
    /// Give the project another terminal section, and keep it for the next time.
    fn add_terminal(&mut self) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let mut names = self.terminal_names();
        let name = crate::terminal::next_name(&names);
        names.push(name.clone());
        match crate::terminal::save_names(&project, &names) {
            Ok(()) => {
                let terminal = crate::terminal::Terminal::new(&project, &name);
                self.terminals.push(inspector::Pane::new(terminal));
            }
            Err(error) => self.fail(error),
        }
    }

    /// Take a terminal away; its running command ends with it.
    fn remove_terminal(&mut self, name: &str) {
        let Some(project) = self.project.clone() else {
            return;
        };
        self.terminals.retain(|pane| pane.terminal.name != name);
        if let Err(error) = crate::terminal::save_names(&project, &self.terminal_names()) {
            self.fail(error);
        }
    }

    fn terminal_names(&self) -> Vec<String> {
        self.terminals
            .iter()
            .map(|pane| pane.terminal.name.clone())
            .collect()
    }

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

impl Drop for Workspace {
    fn drop(&mut self) {
        self.cancel();
        for chat in &self.parked {
            chat.stop();
        }
        self.stop_server();
        self.processes.stop_all();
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
        } => Event::Step {
            name: name.into(),
            reference: reference.into(),
            arguments: local_agent::pretty(arguments),
        },
        Progress::Failed(text) => Event::Activity("!", text.into(), String::new(), Level::Warning),
        Progress::Activity(text) => Event::Activity("·", text.into(), String::new(), Level::Normal),
        Progress::Result(text) => Event::Result(String::new(), text.into()),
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
    let subject = request.details.lines().next().unwrap_or_default();
    let allowed = |reason: &str| {
        let text = format!("{reason} · {} · {subject}", request.title);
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

fn clock() -> String {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
    let mut now = SYSTEMTIME::default();
    // SAFETY: the call only writes the structure it is given.
    unsafe { GetLocalTime(&mut now) };
    format!("{:02}:{:02}:{:02}", now.wHour, now.wMinute, now.wSecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As from Explorer, SIECode is started with a console of its own here: by `start`, which
    /// runs this test again in the new console.
    #[test]
    fn programs_start_after_the_own_console_is_gone() {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const RESULT: &str = "SIECODE_TEST_CONSOLE_RESULT";
        if let Some(result) = std::env::var_os(RESULT) {
            leave_own_console();
            let started = Command::new("cmd.exe")
                .args(["/c", "exit 0"])
                .creation_flags(0x08000000) // CREATE_NO_WINDOW
                .status();
            std::fs::write(result, format!("{started:?}")).unwrap();
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let result = folder.path().join("result.txt");
        let test = std::env::current_exe().unwrap();
        Command::new("cmd.exe")
            .raw_arg(format!(
                "/c start \"\" /min /wait \"{}\" --exact {}::programs_start_after_the_own_console_is_gone",
                test.display(),
                module_path!().split_once("::").unwrap().1
            ))
            .env(RESULT, &result)
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        let started = std::fs::read_to_string(&result).unwrap();
        assert!(started.starts_with("Ok("), "{started}");
    }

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
            window_title(Some(Path::new(r"C:\Projects\My Project"))),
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
