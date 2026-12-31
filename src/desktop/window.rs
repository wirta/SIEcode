// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! SIECode's window: takes in what the user does, draws a frame when something changed, and
//! otherwise sleeps.
use super::painter::{Frame, Painter};
use crate::platform::{
    card,
    window::{self, Handle},
};
use egui::{self, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

const SIZE: LogicalSize<f64> = LogicalSize::new(1250.0, 800.0);
/// Small enough for half of a common screen, or else a window manager does not snap it there.
const SMALLEST: LogicalSize<f64> = LogicalSize::new(640.0, 500.0);

/// Open a window and run until it closes. `start` makes what draws its frames.
pub fn run<F: FnMut(&egui::Context)>(
    title: &str,
    start: impl FnOnce(&egui::Context) -> F,
) -> Result<(), String> {
    let events = EventLoop::with_user_event()
        .build()
        .map_err(|error| error.to_string())?;
    // Only the mouse over the window matters, not every movement of it.
    events.listen_device_events(DeviceEvents::Never);
    let mut running = Running {
        title,
        proxy: events.create_proxy(),
        start: Some(start),
        open: None,
        next: None,
        result: Ok(()),
    };
    let ended = events.run_app(&mut running);
    running.result?;
    ended.map_err(|error| error.to_string())
}

/// Asks for a frame at a time. It is too late when more frames than `frames` have been drawn,
/// as each asks for what it needs itself.
struct Wanted {
    at: Instant,
    frames: u64,
}

struct Running<'a, S, F> {
    title: &'a str,
    proxy: EventLoopProxy<Wanted>,
    start: Option<S>,
    open: Option<Open<F>>,
    /// When the next frame is to be drawn, if one is.
    next: Option<Instant>,
    result: Result<(), String>,
}

/// The window once it is there.
struct Open<F> {
    draw: F,
    ctx: egui::Context,
    input: egui_winit::State,
    info: ViewportInfo,
    painter: Painter,
    window: Window,
    /// None when the system has no clipboard.
    clipboard: Option<arboard::Clipboard>,
    /// It is hidden until it has something to show, so it does not flash white.
    visible: bool,
}

impl<S, F> Running<'_, S, F>
where
    S: FnOnce(&egui::Context) -> F,
    F: FnMut(&egui::Context),
{
    fn open(&mut self, events: &ActiveEventLoop, start: S) -> Result<Open<F>, String> {
        let monitor = events.primary_monitor();
        let scale = monitor
            .as_ref()
            .map_or(1.0, |monitor| monitor.scale_factor());
        // A window larger than the screen would not show its edges.
        let screen = monitor.map_or(SIZE, |monitor| monitor.size().to_logical(scale));
        let size = LogicalSize::new(SIZE.width.min(screen.width), SIZE.height.min(screen.height));
        let wanted = Window::default_attributes()
            .with_title(self.title)
            .with_decorations(false)
            .with_inner_size(size)
            .with_min_inner_size(SMALLEST)
            .with_visible(false);
        let window = events
            .create_window(window::dress(wanted, scale))
            .map_err(|error| error.to_string())?;
        let handle: Handle = window::opened(&window)?;

        let ctx = egui::Context::default();
        // egui may lay a frame out a second time, when the first found new sizes.
        ctx.options_mut(|options| options.max_passes = 2.try_into().unwrap());
        // Threads ask for frames too, but one of them at a time.
        let proxy = Mutex::new(self.proxy.clone());
        ctx.set_request_repaint_callback(move |asked| {
            let Some(at) = Instant::now().checked_add(asked.delay) else {
                return;
            };
            let frames = asked.current_cumulative_pass_nr;
            // It fails once the window has closed, which leaves nothing to draw.
            let _ = proxy.lock().unwrap().send_event(Wanted { at, frames });
        });
        let input = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            events,
            Some(window.scale_factor() as f32),
            events.system_theme(),
            Some(card::LARGEST),
        );
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &ctx, &window, true);
        Ok(Open {
            draw: start(&ctx),
            ctx,
            input,
            info,
            painter: Painter::new(handle),
            window,
            clipboard: arboard::Clipboard::new().ok(),
            visible: false,
        })
    }

    /// Draw a frame now, and end when the window was closed in it.
    fn frame(&mut self, events: &ActiveEventLoop) {
        let Some(open) = &mut self.open else {
            return;
        };
        self.next = None;
        match open.frame() {
            Ok(true) => {}
            Ok(false) => events.exit(),
            Err(error) => self.fail(events, error),
        }
    }

    fn fail(&mut self, events: &ActiveEventLoop, error: String) {
        self.result = Err(error);
        events.exit();
    }

    /// Ask the system for the next frame if its time has come, or else sleep until then.
    fn plan(&mut self, events: &ActiveEventLoop) {
        let due = self.next.take_if(|at| *at <= Instant::now()).is_some();
        if due && let Some(open) = &self.open {
            open.window.request_redraw();
        }
        events.set_control_flow(match self.next {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn want(&mut self, at: Instant) {
        self.next = Some(self.next.map_or(at, |next| next.min(at)));
    }
}

impl<S, F> ApplicationHandler<Wanted> for Running<'_, S, F>
where
    S: FnOnce(&egui::Context) -> F,
    F: FnMut(&egui::Context),
{
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if let Some(start) = self.start.take() {
            match self.open(events, start) {
                Ok(open) => self.open = Some(open),
                Err(error) => self.fail(events, error),
            }
        }
        self.frame(events);
        self.plan(events);
    }

    fn new_events(&mut self, events: &ActiveEventLoop, _: StartCause) {
        self.plan(events);
    }

    fn user_event(&mut self, events: &ActiveEventLoop, wanted: Wanted) {
        let drawn = self
            .open
            .as_ref()
            .map_or(0, |open| open.ctx.cumulative_pass_nr_for(ViewportId::ROOT));
        if drawn <= wanted.frames + 1 {
            self.want(wanted.at);
        }
        self.plan(events);
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(open) = &mut self.open else {
            return;
        };
        let wanted = match &event {
            WindowEvent::RedrawRequested => {
                self.frame(events);
                self.plan(events);
                return;
            }
            WindowEvent::CloseRequested => {
                open.info.events.push(ViewportEvent::Close);
                true
            }
            WindowEvent::KeyboardInput { event: key, .. }
                if pastes(key, open.input.egui_input().modifiers) =>
            {
                super::PASTE.store(true, Ordering::Relaxed);
                open.paste();
                true
            }
            _ => open.input.on_window_event(&open.window, &event).repaint,
        };
        match event {
            // The system shows the new size once this returns, so the frame has to be there.
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => self.frame(events),
            _ if wanted => self.want(Instant::now()),
            _ => {}
        }
        self.plan(events);
    }
}

impl<F: FnMut(&egui::Context)> Open<F> {
    /// Draw a frame. False when the window is to close.
    fn frame(&mut self) -> Result<bool, String> {
        egui_winit::update_viewport_info(&mut self.info, &self.ctx, &self.window, false);
        let mut input = self.input.take_egui_input(&self.window);
        input.viewports = [(ViewportId::ROOT, self.info.clone())]
            .into_iter()
            .collect();
        let closing = self.info.close_requested();
        self.info.events.clear();
        let mut output = self.ctx.run(input, &mut self.draw);
        for command in std::mem::take(&mut output.platform_output.commands) {
            self.carry_out(command);
        }
        self.input
            .handle_platform_output(&self.window, output.platform_output);

        let scale = output.pixels_per_point;
        let frame = Frame {
            ctx: &self.ctx,
            size: self.window.inner_size().into(),
            scale,
            parts: &self.ctx.tessellate(output.shapes, scale),
            changes: &output.textures_delta,
        };
        let shown = self.painter.paint(&frame);
        let shown = shown.map_err(|error| format!("The window can't be drawn: {error}"))?;
        if !std::mem::replace(&mut self.visible, true) {
            self.window.set_visible(true);
        }
        if !shown || self.info.minimized == Some(true) {
            // Nothing waited for the screen, so an animation would keep the processor busy.
            std::thread::sleep(Duration::from_millis(10));
        }

        let commands = output
            .viewport_output
            .remove(&ViewportId::ROOT)
            .map_or_else(Vec::new, |window| window.commands);
        let stays = commands.contains(&ViewportCommand::CancelClose);
        let dragged = commands.iter().any(|command| {
            matches!(
                command,
                ViewportCommand::StartDrag | ViewportCommand::BeginResize(_)
            )
        });
        let mut asked = HashSet::default();
        egui_winit::process_viewport_commands(
            &self.ctx,
            &mut self.info,
            commands,
            &self.window,
            &mut asked,
        );
        if dragged {
            self.let_go();
        }
        if asked.contains(&egui_winit::ActionRequested::Paste) {
            self.paste();
            self.ctx.request_repaint();
        }
        Ok(!closing || stays)
    }

    /// Tell the interface that the button is up. The system moves or resizes the window from here
    /// on and may keep the release to itself, and the interface would then take no other drag.
    fn let_go(&mut self) {
        let Some(pos) = self.ctx.input(|input| input.pointer.latest_pos()) else {
            return;
        };
        let up = egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.input.egui_input_mut().events.push(up);
        self.ctx.request_repaint();
    }

    /// Give the interface the text on the clipboard. Copied image files have their names there
    /// as text too, which nobody means to paste.
    fn paste(&mut self) {
        let Some(clipboard) = &mut self.clipboard else {
            return;
        };
        if super::copied_images(clipboard).is_some() {
            return;
        }
        if let Some(text) = clipboard.get_text().ok().filter(|text| !text.is_empty()) {
            let paste = egui::Event::Paste(text.replace("\r\n", "\n"));
            self.input.egui_input_mut().events.push(paste);
        }
    }

    /// Do what the interface asks of the system. What fails here has nobody to tell.
    fn carry_out(&mut self, command: egui::OutputCommand) {
        match command {
            egui::OutputCommand::CopyText(text) => {
                if let Some(clipboard) = &mut self.clipboard {
                    let _ = clipboard.set_text(text);
                }
            }
            egui::OutputCommand::OpenUrl(link) => {
                let _ = crate::platform::open_page(&link.url);
            }
            // The interface copies no pictures.
            egui::OutputCommand::CopyImage(_) => {}
        }
    }
}

/// Whether a key asks to paste: Ctrl+V, Shift+Insert or a key made for it. In a keyboard layout
/// without Latin letters it is the key where V is.
fn pastes(key: &KeyEvent, held: egui::Modifiers) -> bool {
    key.state == ElementState::Pressed
        && match &key.logical_key {
            Key::Named(NamedKey::Paste) => true,
            Key::Named(NamedKey::Insert) => held.shift,
            Key::Character(text) if text.is_ascii() => {
                held.command && text.eq_ignore_ascii_case("v")
            }
            _ => held.command && key.physical_key == PhysicalKey::Code(KeyCode::KeyV),
        }
}
