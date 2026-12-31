// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Colours, type and controls shared by the whole window. The measurements come
//! from the prototype's rendered page and the button fills from docs/SIECode.pdf.
use crate::artwork::Drawing;
use crate::platform::win32::map_file;
use egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Painter, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType,
    emath::GuiRounding as _,
    pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Every colour of the window. Each theme fills all of them.
pub struct Palette {
    pub base: Color32,
    pub text: Color32,
    pub edge: Color32,
    pub muted: Color32,
    pub hint: Color32,
    pub primary: Color32,
    /// Choices and file actions, beside the main actions.
    pub accent: Color32,
    /// The dark fill of an approving action.
    pub accept: Color32,
    pub hover: Color32,
    pub card: Color32,
    pub user: Color32,
    pub code: Color32,
    pub body: Color32,
    pub label: Color32,
    pub notice: Color32,
    pub detail: Color32,
    pub dim: Color32,
    pub rule: Color32,
    pub slate: Color32,
    pub diff: Color32,
    pub good: Color32,
    pub busy: Color32,
    pub bad: Color32,
    pub error: Color32,
    pub warning: Color32,
    /// Keywords in code blocks; strings take `good`.
    pub keyword: Color32,
    /// With the ones above, the colours that programs in a terminal can choose.
    pub blue: Color32,
    pub cyan: Color32,
    /// The logo and the mascot.
    pub mascot: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// Warm browns with peach text, the original look.
    #[default]
    Ember,
    /// Deep forest greens with parchment text and gold lines.
    Forest,
    /// Glowing green on black, like a monochrome terminal screen.
    Phosphor,
}

impl Theme {
    pub const ALL: [Self; 3] = [Self::Ember, Self::Forest, Self::Phosphor];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ember => "Ember",
            Self::Forest => "Forest Green",
            Self::Phosphor => "Phosphor",
        }
    }

    /// How the theme is saved in the settings.
    pub fn key(self) -> &'static str {
        match self {
            Self::Ember => "ember",
            Self::Forest => "forest",
            Self::Phosphor => "phosphor",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|theme| theme.key() == key)
            .unwrap_or_default()
    }

    pub fn palette(self) -> &'static Palette {
        match self {
            Self::Ember => &EMBER,
            Self::Forest => &FOREST,
            Self::Phosphor => &PHOSPHOR,
        }
    }
}

static EMBER: Palette = Palette {
    base: rgb(26, 16, 12),
    text: rgb(255, 218, 198),
    edge: rgb(106, 75, 57),
    muted: rgb(138, 101, 80),
    hint: rgb(116, 81, 63),
    primary: rgb(92, 65, 49),
    accent: rgb(82, 35, 0),
    accept: rgb(26, 25, 22),
    hover: rgb(50, 33, 23),
    card: rgb(33, 21, 15),
    user: rgb(40, 27, 20),
    code: rgb(29, 18, 13),
    body: rgb(240, 223, 215),
    label: rgb(184, 158, 143),
    notice: rgb(163, 134, 117),
    detail: rgb(200, 178, 165),
    dim: rgb(138, 111, 96),
    rule: rgb(56, 37, 28),
    slate: rgb(64, 45, 35),
    diff: rgb(20, 13, 10),
    good: rgb(187, 216, 173),
    busy: rgb(240, 169, 106),
    bad: rgb(179, 90, 65),
    error: rgb(227, 155, 155),
    warning: rgb(232, 201, 152),
    keyword: rgb(197, 165, 232),
    blue: rgb(158, 188, 228),
    cyan: rgb(148, 210, 204),
    mascot: rgb(255, 219, 200),
};

/// Forest Green: near-black green ground, parchment text, gold lines and labels, and two
/// button greens.
static FOREST: Palette = Palette {
    base: rgb(7, 16, 15),
    text: rgb(232, 218, 190),
    edge: rgb(96, 98, 78),
    muted: rgb(138, 140, 124),
    hint: rgb(102, 110, 98),
    primary: rgb(37, 79, 60),
    accent: rgb(84, 68, 36),
    accept: rgb(14, 24, 21),
    hover: rgb(25, 41, 34),
    card: rgb(16, 27, 24),
    user: rgb(20, 31, 28),
    code: rgb(11, 21, 19),
    body: rgb(232, 224, 209),
    label: rgb(201, 177, 138),
    notice: rgb(170, 168, 153),
    detail: rgb(200, 199, 191),
    dim: rgb(140, 140, 128),
    rule: rgb(46, 50, 41),
    slate: rgb(58, 62, 50),
    diff: rgb(5, 10, 9),
    good: rgb(176, 205, 180),
    busy: rgb(224, 186, 120),
    bad: rgb(178, 92, 72),
    error: rgb(227, 155, 155),
    warning: rgb(232, 201, 152),
    keyword: rgb(201, 177, 138),
    blue: rgb(150, 184, 216),
    cyan: rgb(146, 204, 196),
    mascot: rgb(215, 197, 169),
};

/// A monochrome green screen: every colour is the one phosphor at another brightness,
/// except problems, which glow amber so they still stand out.
static PHOSPHOR: Palette = Palette {
    base: rgb(4, 12, 6),
    text: rgb(80, 255, 120),
    edge: rgb(30, 110, 50),
    muted: rgb(40, 150, 70),
    hint: rgb(30, 110, 52),
    primary: rgb(14, 70, 30),
    accent: rgb(20, 55, 25),
    accept: rgb(6, 20, 10),
    hover: rgb(12, 40, 20),
    card: rgb(7, 20, 10),
    user: rgb(10, 28, 14),
    code: rgb(5, 16, 8),
    body: rgb(100, 235, 130),
    label: rgb(60, 200, 95),
    notice: rgb(50, 170, 80),
    detail: rgb(80, 210, 110),
    dim: rgb(40, 140, 65),
    rule: rgb(16, 50, 24),
    slate: rgb(22, 66, 32),
    diff: rgb(2, 8, 4),
    good: rgb(150, 255, 170),
    busy: rgb(180, 255, 120),
    bad: rgb(200, 140, 40),
    error: rgb(255, 176, 64),
    warning: rgb(230, 220, 110),
    keyword: rgb(170, 255, 190),
    blue: rgb(60, 200, 130),
    cyan: rgb(110, 240, 190),
    mascot: rgb(80, 255, 120),
};

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Theme {
    Theme::ALL[usize::from(CURRENT.load(Ordering::Relaxed)) % Theme::ALL.len()]
}

pub fn colors() -> &'static Palette {
    current().palette()
}

/// Switch the whole window to `theme`; the next frame draws with it.
pub fn apply(ctx: &egui::Context, theme: Theme) {
    let index = Theme::ALL
        .iter()
        .position(|each| *each == theme)
        .unwrap_or(0);
    CURRENT.store(index as u8, Ordering::Relaxed);
    ctx.set_visuals(visuals());
    ctx.request_repaint();
}

/// Draw the logo in the theme's colour. `kept` holds it as an image of exactly the pixels it
/// takes on the screen, which is made again when that size changes.
pub fn logo(ui: &Ui, place: Rect, kept: &mut Option<egui::TextureHandle>) {
    let scale = ui.pixels_per_point();
    let place = place.round_to_pixels(scale);
    let pixels = |points: f32| (points * scale).round().max(1.0) as usize;
    let size = [pixels(place.width()), pixels(place.height())];
    if kept.as_ref().is_none_or(|image| image.size() != size) {
        let svg = include_str!("../../assets/siecode-logo.svg");
        let covered = Drawing::read(svg)
            .expect("the logo's drawing")
            .coverage(size[0], size[1]);
        let image = egui::ColorImage {
            size,
            pixels: covered.into_iter().map(Color32::from_white_alpha).collect(),
        };
        let options = egui::TextureOptions::LINEAR;
        *kept = Some(ui.ctx().load_texture("logo", image, options));
    }
    if let Some(image) = kept {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter()
            .image(image.id(), place, whole, colors().mascot);
    }
}

/// The room that a scroll bar takes beside the content.
pub const SCROLL_WIDTH: i8 = 6;

/// The text of a field for one line, and the space between its frame and the text.
pub const FIELD_TEXT: f32 = 19.0;
pub const FIELD_MARGIN: i8 = 7;
pub const LINE: f32 = 2.0;
pub const GAP: f32 = 12.0;
pub const SECTION: f32 = 24.0;
pub const INSET: f32 = 26.0;
/// The text size of the panel headings.
const HEADING: f32 = 24.0;
/// The box of every icon button in the header and the panel headings.
pub const BOX: f32 = 32.0;
/// The distance of the panel dividers from the panel's top.
pub const DIVIDER: f32 = 22.5;

pub fn install(ctx: &egui::Context, theme: Theme) {
    apply(ctx, theme);
    install_fonts(ctx);
}

/// egui's own colours for the widgets it draws, from the current theme.
fn visuals() -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = colors().base;
    visuals.window_fill = colors().card;
    visuals.window_stroke = Stroke::new(LINE, colors().text);
    visuals.window_corner_radius = CornerRadius::ZERO;
    visuals.menu_corner_radius = CornerRadius::ZERO;
    visuals.extreme_bg_color = colors().base;
    visuals.override_text_color = Some(colors().text);
    visuals.selection.bg_fill = colors().primary;
    // The composer paints the prototype's block cursor itself.
    visuals.text_cursor.stroke = Stroke::new(LINE, colors().text);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::ZERO;
        widget.bg_fill = colors().card;
        widget.weak_bg_fill = colors().card;
        widget.bg_stroke = Stroke::new(LINE, colors().edge);
        widget.fg_stroke = Stroke::new(1.5_f32, colors().text);
        widget.expansion = 0.0;
    }
    visuals.widgets.hovered.weak_bg_fill = colors().hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(LINE, colors().text);
    visuals
}

/// Fonts that Windows has: symbols, then Chinese and Japanese, then Korean.
const WINDOWS_FONTS: [&str; 3] = ["seguisym.ttf", "msyh.ttc", "malgun.ttf"];

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "VT323".into(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../../assets/VT323-Regular.ttf"
        ))),
    );
    // Other fonts only supply the characters that VT323 lacks: egui's own, then Windows'.
    let mut names = vec!["VT323".to_owned()];
    names.extend(fonts.families[&FontFamily::Monospace].iter().cloned());
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    for name in WINDOWS_FONTS {
        let file = std::path::Path::new(&windows).join("Fonts").join(name);
        if let Ok(font) = map_file(&file) {
            let font = Arc::new(egui::FontData::from_static(font));
            fonts.font_data.insert(name.into(), font);
            names.push(name.into());
        }
    }
    fonts.families.insert(family(), names.clone());
    fonts.families.insert(FontFamily::Proportional, names);
    ctx.set_fonts(fonts);
    // A second pass repeats the same clicks, which would run every action twice.
    ctx.options_mut(|options| options.max_passes = std::num::NonZeroUsize::MIN);
    ctx.style_mut(|style| {
        for font in style.text_styles.values_mut() {
            font.size = 19.0;
        }
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.scroll = egui::style::ScrollStyle::thin();
        style.spacing.scroll.bar_width = 7.0;
        style.spacing.scroll.floating_allocated_width = f32::from(SCROLL_WIDTH);
    });
}

fn family() -> FontFamily {
    FontFamily::Name("VT323".into())
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, family())
}

pub fn pixel(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(font(size))
}

pub fn format(size: f32, line: f32, color: Color32) -> TextFormat {
    TextFormat {
        line_height: Some(line),
        ..TextFormat::simple(font(size), color)
    }
}

/// One line that ends in an ellipsis when it does not fit.
pub fn single_line(
    painter: &Painter,
    text: &str,
    size: f32,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.into(), font(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    painter.layout_job(job)
}

/// One line at the left of `rect` and in the middle of its height, shortened to its width.
fn line_in(painter: &Painter, rect: Rect, text: &str, size: f32, color: Color32) {
    let galley = single_line(painter, text, size, color, rect.width());
    let top = rect.center().y - galley.size().y / 2.0;
    painter.galley(pos2(rect.left(), top), galley, color);
}

pub fn text_at(painter: &Painter, pos: Pos2, text: &str, size: f32, color: Color32) {
    painter.text(pos, Align2::LEFT_CENTER, text, font(size), color);
}

/// One line that keeps the end of a path, which tells projects and files apart.
pub fn path_tail(
    painter: &Painter,
    path: &str,
    size: f32,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    let line = |text: String| painter.layout_no_wrap(text, font(size), color);
    let full = line(path.into());
    if full.size().x <= width {
        return full;
    }
    // Whole folders go first, then the start of a name that is too long by itself.
    let folders = path.match_indices('/').map(|(at, _)| &path[at..]);
    let name = path.rsplit('/').next().unwrap_or(path);
    let letters = name.char_indices().map(|(at, _)| &name[at..]);
    folders
        .chain(letters)
        .map(|tail| line(format!("…{tail}")))
        .find(|galley| galley.size().x <= width)
        .unwrap_or_else(|| line("…".into()))
}

/// A child area at an exact position, clipped to it.
pub fn area(ui: &mut Ui, rect: Rect, salt: &str, layout: egui::Layout) -> Ui {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(layout)
            .id_salt(salt),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}

/// The frame of a field for one line, bright under the mouse and while it has the keyboard.
pub fn field_frame(rect: Rect, bright: bool) -> egui::Shape {
    let edge = if bright { colors().text } else { colors().edge };
    let stroke = Stroke::new(LINE, edge);
    egui::epaint::RectShape::new(rect, 0.0, colors().card, stroke, StrokeKind::Inside).into()
}

/// How selectable text senses the pointer. egui stops drag-selecting text once it has seen a
/// touch screen, so that a finger scrolls instead; a mouse still selects by dragging there.
pub fn drag_select(ui: &Ui) -> Sense {
    if ui.input(|input| input.any_touches()) {
        Sense::click()
    } else {
        Sense::click_and_drag()
    }
}

/// A text that can be selected with the mouse. The caller tells whether its lines wrap.
pub fn selectable(ui: &Ui, text: impl Into<egui::WidgetText>) -> egui::Label {
    egui::Label::new(text)
        .selectable(true)
        .sense(drag_select(ui))
}

/// Show a scroll area whose bar appears while the content moves and then fades out. The
/// bar also appears under the pointer, so it can be dragged.
pub fn scroll<R>(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    area: egui::ScrollArea,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    scroll_output(ui, salt, area, add).inner
}

/// A vertical [`scroll`] that keeps its end in view while content grows below it, gliding
/// to the new end instead of jumping. Scrolling up stops the following, and scrolling back
/// to the end starts it again. A new area starts at its end.
pub fn follow<R>(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    area: egui::ScrollArea,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    /// How fast the view closes the distance to the end, per second.
    const SPEED: f32 = 12.0;
    let key = ui.id().with(("scroll follow", &salt));
    // The offset this frame set, the end of the last frame, and whether it follows.
    let state: Option<(f32, f32, bool)> = ui.data(|data| data.get_temp(key));
    let (set, area) = match state {
        // A new area opens at its end.
        None => (f32::INFINITY, area.stick_to_bottom(true)),
        Some((offset, end, true)) => {
            let step = 1.0 - (-SPEED * ui.input(|input| input.stable_dt).min(0.1)).exp();
            let mut next = offset + (end - offset) * step;
            if (end - next).abs() < 0.5 {
                next = end;
            }
            (next, area.vertical_scroll_offset(next))
        }
        Some((_, _, false)) => (f32::NAN, area),
    };
    let output = scroll_output(ui, salt, area, add);
    let end = (output.content_size.y - output.inner_rect.height()).max(0.0);
    let offset = output.state.offset.y;
    let following = match state {
        // The wheel or the bar moved the view up from where this frame put it.
        Some((_, _, true)) => offset >= set.min(end) - 0.5,
        Some((_, _, false)) => offset >= end - 2.0,
        None => true,
    };
    ui.data_mut(|data| data.insert_temp(key, (offset, end, following)));
    if following && offset < end - 0.5 {
        ui.ctx().request_repaint();
    }
    output.inner
}

/// A vertical [`scroll`] that stays at its end while it is there, also in the frame its height
/// changes: egui moves a stuck area to its end only after placing the content, which would show
/// the old place for a frame. Scrolling up leaves the end, and scrolling back returns to it.
pub fn stick_to_end<R>(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let key = ui.id().with(("scroll end", &salt));
    // The content's height in the last frame, while the view was at its end.
    let content: Option<f32> = ui.data(|data| data.get_temp(key)).flatten();
    let mut area = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(true);
    if let Some(content) = content {
        area = area.vertical_scroll_offset((content - ui.available_height()).max(0.0));
    }
    let output = scroll_output(ui, salt, area, add);
    let end = (output.content_size.y - output.inner_rect.height()).max(0.0);
    let at_end = output.state.offset.y >= end - 1.0;
    ui.data_mut(|data| data.insert_temp(key, at_end.then_some(output.content_size.y)));
    output.inner
}

/// Scroll the area while text selected in it is dragged past its top or bottom, faster the
/// further the pointer goes, so a selection can grow beyond what the view shows.
fn scroll_while_selecting(ui: &mut Ui) {
    /// How close to an edge the scrolling starts, and how fast it gets, per point past it.
    const EDGE: f32 = 24.0;
    const PER_POINT: f32 = 14.0;
    let clip = ui.clip_rect();
    let (down, origin, pointer, dt) = ui.input(|input| {
        let pointer = &input.pointer;
        let dt = input.stable_dt.min(0.1);
        (
            pointer.primary_down(),
            pointer.press_origin(),
            pointer.latest_pos(),
            dt,
        )
    });
    let (true, Some(origin), Some(pointer)) = (down, origin, pointer) else {
        return;
    };
    // A drag on the scroll bar moves the view itself.
    let text = Rect::from_min_max(
        clip.min,
        pos2(clip.right() - f32::from(SCROLL_WIDTH), clip.bottom()),
    );
    let selecting = egui::text_selection::LabelSelectionState::load(ui.ctx()).has_selection();
    if !selecting || !text.contains(origin) {
        return;
    }
    let past = if pointer.y < clip.top() + EDGE {
        clip.top() + EDGE - pointer.y
    } else if pointer.y > clip.bottom() - EDGE {
        clip.bottom() - EDGE - pointer.y
    } else {
        return;
    };
    let speed = (past * PER_POINT).clamp(-2400.0, 2400.0);
    ui.scroll_with_delta(vec2(0.0, speed * dt));
    ui.ctx().request_repaint();
}

/// Draw `add` as if `reach` points above and below the view were in view too, but show only
/// what falls in the view. egui keeps a text selection only while the text where it started
/// is drawn, so this lets a selection reach beyond the view.
pub fn beyond_view<R>(ui: &mut Ui, reach: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let clip = ui.clip_rect();
    let layer = ui.layer_id();
    let next = |ctx: &egui::Context| {
        ctx.graphics_mut(|layers| layers.get_mut(layer).map_or(0, |list| list.next_idx().0))
    };
    let first = next(ui.ctx());
    ui.set_clip_rect(clip.expand2(vec2(0.0, reach)));
    let inner = add(ui);
    ui.set_clip_rect(clip);
    ui.ctx().graphics_mut(|layers| {
        if let Some(list) = layers.get_mut(layer) {
            for index in first..list.next_idx().0 {
                list.mutate_shape(egui::layers::ShapeIdx(index), |shape| {
                    shape.clip_rect = shape.clip_rect.intersect(clip);
                });
            }
        }
    });
    inner
}

fn scroll_output<R>(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    area: egui::ScrollArea,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::scroll_area::ScrollAreaOutput<R> {
    const HOLD: f64 = 0.8;
    const FADE: f64 = 0.4;
    let key = ui.id().with(("scroll motion", &salt));
    let now = ui.input(|input| input.time);
    let last: Option<(Vec2, f64)> = ui.data(|data| data.get_temp(key));
    let still = last.map_or(f64::INFINITY, |(_, moved)| now - moved);
    let opacity = (1.0 - (still - HOLD) / FADE).clamp(0.0, 1.0) as f32;

    let style = ui.style().clone();
    let scroll = &mut ui.spacing_mut().scroll;
    scroll.dormant_handle_opacity = opacity;
    scroll.active_handle_opacity = opacity;
    scroll.interact_handle_opacity = 1.0;
    scroll.dormant_background_opacity = 0.0;
    scroll.active_background_opacity = 0.0;
    scroll.interact_background_opacity = 0.0;
    let widgets = &mut ui.visuals_mut().widgets;
    for widget in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        widget.bg_fill = colors().edge;
    }
    let content = style.clone();
    let touch = ui.input(|input| input.any_touches());
    let output = area.id_salt(salt).drag_to_scroll(touch).show(ui, |ui| {
        ui.set_style(content);
        let inner = add(ui);
        scroll_while_selecting(ui);
        inner
    });
    ui.set_style(style);

    let offset = output.state.offset;
    if last.is_none_or(|(before, _)| before != offset) {
        // The first position is not a movement.
        let moved = if last.is_some() {
            now
        } else {
            f64::NEG_INFINITY
        };
        ui.data_mut(|data| data.insert_temp(key, (offset, moved)));
        ui.ctx().request_repaint();
    } else if still < HOLD {
        let wait = std::time::Duration::from_secs_f64(HOLD - still);
        ui.ctx().request_repaint_after(wait);
    } else if opacity > 0.0 {
        ui.ctx().request_repaint();
    }
    output
}

/// Ask for the next frame of an animation after `wait`. egui wakes one predicted frame
/// early, which would double the frame rate of an animation, so that much is added back.
/// A minimized window does not animate; restoring it draws it again.
pub fn animate(ctx: &egui::Context, wait: std::time::Duration) {
    let (minimized, early) = ctx.input(|input| {
        let minimized = input.viewport().minimized == Some(true);
        (minimized, input.predicted_dt)
    });
    if !minimized {
        ctx.request_repaint_after(wait + std::time::Duration::from_secs_f32(early.max(0.0)));
    }
}

pub fn column() -> egui::Layout {
    egui::Layout::top_down(egui::Align::Min)
}

pub fn row() -> egui::Layout {
    egui::Layout::left_to_right(egui::Align::Center)
}

pub fn row_right() -> egui::Layout {
    egui::Layout::right_to_left(egui::Align::Center)
}

#[derive(Clone, Copy)]
pub enum Icon {
    Sidebar,
    Inspector,
    Play,
    Stop,
    Send,
    Up,
    Down,
    Swap,
    Plus,
    Minus,
    Minimize,
    Maximize,
    Restore,
    /// Four corners: show over the whole window.
    FullView,
    Close,
    /// A box with its lid: put a conversation away.
    Archive,
    /// An arrow out of an open box: bring a conversation back.
    Unarchive,
}

fn frame(ui: &Ui, rect: Rect, response: &Response, enabled: bool, fill: Color32) -> Color32 {
    let fade = if enabled { 1.0 } else { 0.38 };
    let hovered = response.hovered() && enabled;
    let fill = match fill {
        Color32::TRANSPARENT if hovered => colors().hover,
        _ if hovered => fill.lerp_to_gamma(colors().text, 0.12),
        _ => fill.gamma_multiply(fade),
    };
    let color = colors().text.gamma_multiply(fade);
    let stroke = Stroke::new(LINE, color);
    ui.painter()
        .rect(rect, 0.0, fill, stroke, StrokeKind::Inside);
    if response.has_focus() {
        let outline = Stroke::new(1.0_f32, colors().text);
        ui.painter()
            .rect_stroke(rect.expand(3.0), 0.0, outline, StrokeKind::Inside);
    }
    color
}

fn sense(enabled: bool) -> Sense {
    if enabled {
        Sense::click()
    } else {
        Sense::hover()
    }
}

/// Draw an icon around a point. The point snaps to whole pixels, so one icon looks the
/// same everywhere.
pub fn icon(painter: &Painter, icon: Icon, center: Pos2, color: Color32) {
    draw_icon(painter, icon, center, color, HEADING);
}

/// A length of the plus and minus beside text of the given size. Even lengths keep the
/// signs symmetric around their two-pixel lines.
fn sign_length(length: f32, text: f32) -> f32 {
    (length * text / HEADING / 2.0).round() * 2.0
}

fn draw_icon(painter: &Painter, icon: Icon, center: Pos2, color: Color32, text: f32) {
    let center = center.round_to_pixels(painter.pixels_per_point());
    let at = |x: f32, y: f32| center + vec2(x, y);
    let stroke = Stroke::new(1.5_f32, color);
    let line = |from: Pos2, to: Pos2| {
        painter.line_segment([from, to], stroke);
    };
    let outline = |from: Pos2, to: Pos2| {
        let rect = Rect::from_two_pos(from, to);
        painter.rect_stroke(rect, 0.0, stroke, StrokeKind::Middle);
    };
    let block = |width: f32, height: f32| {
        let rect = Rect::from_center_size(center, vec2(width, height));
        painter.rect_filled(rect, 0.0, color);
    };
    match icon {
        Icon::Sidebar | Icon::Inspector => {
            outline(at(-7.5, -6.5), at(7.5, 6.5));
            let x = if matches!(icon, Icon::Sidebar) {
                -2.5
            } else {
                2.5
            };
            line(at(x, -6.5), at(x, 6.5));
        }
        Icon::Play => {
            let corners = vec![at(-4.0, -6.0), at(6.0, 0.0), at(-4.0, 6.0)];
            painter.add(egui::Shape::convex_polygon(corners, color, Stroke::NONE));
        }
        Icon::Stop => block(11.0, 11.0),
        Icon::Send | Icon::Up | Icon::Down => {
            let tip = if matches!(icon, Icon::Down) {
                6.0
            } else {
                -6.0
            };
            line(at(0.0, -6.0), at(0.0, 6.0));
            line(at(-6.0, 0.0), at(0.0, tip));
            line(at(6.0, 0.0), at(0.0, tip));
        }
        Icon::Swap => {
            line(at(0.0, -6.0), at(0.0, 6.0));
            for side in [-3.5, 3.5] {
                line(at(0.0, -6.0), at(side, -2.5));
                line(at(0.0, 6.0), at(side, 2.5));
            }
        }
        // The signs have the mockup's measures beside a heading and follow smaller text.
        Icon::Plus => {
            block(sign_length(10.0, text), LINE);
            block(LINE, sign_length(14.0, text));
        }
        Icon::Minus => block(sign_length(14.0, text), LINE),
        Icon::Minimize => line(at(-5.0, 0.0), at(5.0, 0.0)),
        Icon::Maximize => outline(at(-5.0, -5.0), at(5.0, 5.0)),
        Icon::Restore => {
            outline(at(-6.0, -2.0), at(2.0, 6.0));
            line(at(-2.0, -2.0), at(-2.0, -6.0));
            line(at(-2.0, -6.0), at(6.0, -6.0));
            line(at(6.0, -6.0), at(6.0, 2.0));
            line(at(6.0, 2.0), at(2.0, 2.0));
        }
        // As wide as the minus it stands beside, with its line; a corner is a third of a side.
        Icon::FullView => {
            let side = sign_length(14.0, text);
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = center + vec2(x, y) * (side / 2.0);
                for arm in [vec2(side / 3.0, LINE), vec2(LINE, side / 3.0)] {
                    let rect = Rect::from_two_pos(corner, corner - vec2(x, y) * arm);
                    painter.rect_filled(rect, 0.0, color);
                }
            }
        }
        Icon::Close => {
            line(at(-5.0, -5.0), at(5.0, 5.0));
            line(at(-5.0, 5.0), at(5.0, -5.0));
        }
        Icon::Archive => {
            outline(at(-7.5, -6.5), at(7.5, -2.5));
            outline(at(-6.0, -2.5), at(6.0, 6.5));
            line(at(-2.5, 1.5), at(2.5, 1.5));
        }
        Icon::Unarchive => {
            line(at(-6.0, 0.0), at(-6.0, 6.5));
            line(at(-6.0, 6.5), at(6.0, 6.5));
            line(at(6.0, 6.5), at(6.0, 0.0));
            line(at(0.0, 3.5), at(0.0, -6.5));
            line(at(0.0, -6.5), at(-3.5, -3.0));
            line(at(0.0, -6.5), at(3.5, -3.0));
        }
    }
}

pub fn icon_button(ui: &mut Ui, kind: Icon, size: f32, enabled: bool, hint: &str) -> Response {
    let (rect, response, color) =
        framed(ui, Vec2::splat(size), enabled, Color32::TRANSPARENT, hint);
    icon(ui.painter(), kind, rect.center(), color);
    response.on_hover_text(hint)
}

/// The hint of a button that closes what Esc closes too.
pub const CLOSE: &str = "Close (Esc)";

/// A view over the whole window, closed by its close button, or by Esc when nothing in it takes
/// the key. `head` fills the header row from the right, beside the close button, and `body` the
/// rest. True when it closes.
pub fn full_view(
    ctx: &egui::Context,
    id: &str,
    close_hint: &str,
    head: impl FnOnce(&mut Ui),
    body: impl FnOnce(&mut Ui),
) -> bool {
    let size = ctx.screen_rect().shrink(SECTION).size() - vec2(36.0, 36.0);
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new(id))
        .frame(
            egui::Frame::new()
                .fill(colors().card)
                .stroke(Stroke::new(LINE, colors().text))
                .inner_margin(18),
        )
        .show(ctx, |ui| {
            ui.set_min_size(size);
            ui.set_max_size(size);
            ui.spacing_mut().item_spacing = vec2(8.0, 12.0);
            ui.allocate_ui_with_layout(vec2(size.x, BOX), row_right(), |ui| {
                close = icon_button(ui, Icon::Close, BOX, true, close_hint).clicked();
                head(ui);
            });
            body(ui);
        });
    close || modal.should_close()
}

/// The title of a full view, in what is left of its header row.
pub fn view_title(ui: &Ui, text: &str) {
    let row = ui.max_rect();
    let left = row.with_max_x(row.left() + ui.available_width());
    line_in(ui.painter(), left, text, 19.0, colors().body);
}

/// An icon button without a border, in the same box as the framed ones.
pub fn bare_icon_button(
    ui: &mut Ui,
    kind: Icon,
    center: Pos2,
    enabled: bool,
    hint: &str,
) -> Response {
    let enabled = enabled && ui.is_enabled();
    let rect = Rect::from_center_size(center, Vec2::splat(BOX));
    let response = ui.interact(rect, ui.id().with(hint), sense(enabled));
    if response.hovered() && enabled || response.has_focus() {
        ui.painter().rect_filled(rect, 0.0, colors().hover);
    }
    let color = colors()
        .text
        .gamma_multiply(if enabled { 1.0 } else { 0.38 });
    icon(ui.painter(), kind, center, color);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, hint));
    response.on_hover_text(hint)
}

/// The title of a side panel section: conversations, changes, activity or a terminal's name.
pub fn heading(ui: &Ui, rect: Rect, title: &str) {
    line_in(ui.painter(), rect, title, HEADING, colors().text);
}

pub struct Button<'a> {
    text: &'a str,
    icon: Option<Icon>,
    compact: bool,
    size: f32,
    height: f32,
    fill: Color32,
    enabled: bool,
}

/// The height of a button and of a field in a row with buttons.
pub const BUTTON_HEIGHT: f32 = 34.0;

pub fn button(text: &str) -> Button<'_> {
    Button {
        text,
        icon: None,
        compact: false,
        size: 19.0,
        height: BUTTON_HEIGHT,
        fill: Color32::TRANSPARENT,
        enabled: true,
    }
}

impl Button<'_> {
    /// Put an icon before the text.
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Show only the icon, in a square box.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub fn fill(mut self, fill: Color32) -> Self {
        self.fill = fill;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// How wide the button is drawn, so a row can share its room before drawing it.
    pub fn width(&self, painter: &Painter) -> f32 {
        if self.compact {
            self.height
        } else {
            self.before() + text_width(painter, self.text, self.size) + 2.0 * BUTTON_PAD
        }
    }

    /// The room the icon takes before the text.
    fn before(&self) -> f32 {
        match self.icon {
            Some(_) => sign_length(14.0, self.size) + 6.0,
            None => 0.0,
        }
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let sign = sign_length(14.0, self.size);
        let before = self.before();
        let size = vec2(self.width(ui.painter()), self.height);
        let (rect, response, color) = framed(ui, size, self.enabled, self.fill, self.text);
        if let Some(kind) = self.icon {
            let x = if self.compact {
                rect.center().x
            } else {
                rect.left() + BUTTON_PAD + sign / 2.0
            };
            let center = pos2(x, rect.center().y);
            draw_icon(ui.painter(), kind, center, color, self.size);
        }
        if !self.compact {
            let at = pos2(rect.left() + BUTTON_PAD + before, rect.center().y);
            text_at(ui.painter(), at, self.text, self.size, color);
        }
        response
    }

    pub fn clicked(self, ui: &mut Ui) -> bool {
        self.show(ui).clicked()
    }
}

/// The room between a button's frame and its content.
const BUTTON_PAD: f32 = 11.0;

/// What a chooser's frame adds to its text: the margin before it and its chevron.
pub const SELECT_FRAME: f32 = 43.0;
/// The widest text a chooser shows.
pub const SELECT_TEXT: f32 = 160.0;
/// Less room than this shows no text: the chooser is a square with its chevron.
const SELECT_MIN_TEXT: f32 = 24.0;

/// A framed button that opens a choice, such as the model, showing the current value in at
/// most `text` of width. Without room for its text it is a square with only its chevron, and
/// tells its value when pointed at.
pub fn select(ui: &mut Ui, label: &str, text: f32, enabled: bool, hint: &str) -> Response {
    let height = BUTTON_HEIGHT;
    let shown = (text >= SELECT_MIN_TEXT).then(|| {
        single_line(
            ui.painter(),
            label,
            20.0,
            colors().text,
            text.min(SELECT_TEXT),
        )
    });
    let width = shown
        .as_ref()
        .map_or(height, |galley| galley.size().x + SELECT_FRAME);
    let (rect, response, color) = framed(ui, vec2(width, height), enabled, colors().accent, hint);
    if let Some(galley) = shown {
        let at = pos2(
            rect.left() + BUTTON_PAD,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter()
            .galley_with_override_text_color(at, galley, color);
        chevron(ui, rect, color);
        response
    } else {
        chevron_at(ui, rect.center().x, rect.center().y, color);
        response.on_hover_text(label)
    }
}

pub fn text_width(painter: &Painter, text: &str, size: f32) -> f32 {
    painter
        .layout_no_wrap(text.into(), font(size), colors().text)
        .size()
        .x
}

/// A bordered control whose content the caller draws in the returned colour.
pub fn framed(
    ui: &mut Ui,
    size: Vec2,
    enabled: bool,
    fill: Color32,
    label: &str,
) -> (Rect, Response, Color32) {
    let enabled = enabled && ui.is_enabled();
    let (rect, response) = ui.allocate_exact_size(size, sense(enabled));
    let color = frame(ui, rect, &response, enabled, fill);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    (rect, response, color)
}

/// The short vertical rule beside the headings.
pub fn short_rule(ui: &Ui, left: f32, top: f32) {
    let rect = Rect::from_min_size(pos2(left, top + DIVIDER), vec2(LINE, 30.0));
    ui.painter().rect_filled(rect, 0.0, colors().edge);
}

pub fn rule(ui: &Ui, rect: Rect, top: f32, color: Color32) {
    let line = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), LINE));
    ui.painter().rect_filled(line, 0.0, color);
}

/// The height of a side panel section's heading below the first, and of ARCHIVE's.
pub const SECTION_HEAD: f32 = 59.0;

/// The height of the row of buttons below the message field.
pub const FOOTER: f32 = 82.0;

/// Where a side panel's sections end. A closed last section's rule then lines up with the
/// message field's lower border, and its open content ends with the buttons below that field.
pub fn sections_bottom(panel: Rect) -> f32 {
    panel.bottom() - FOOTER - LINE + 1.0 + SECTION_HEAD
}

/// A side panel section's heading with its count and the sign that opens and closes it. True
/// when the sign was clicked. The caller opens or closes the section after drawing the whole
/// panel, which was laid out for the state before the click, so a frame is never shown half
/// moved; the next frame shows the new state.
pub fn collapsible_heading(ui: &mut Ui, rect: Rect, title: &str, count: &str, open: bool) -> bool {
    section_heading(ui, rect, title, count, &[toggle_sign(open)]) == Some(0)
}

/// The sign that opens and closes a section, with its hint.
pub fn toggle_sign(open: bool) -> (Icon, &'static str) {
    if open {
        (Icon::Minus, "Collapse")
    } else {
        (Icon::Plus, "Expand")
    }
}

/// A section's heading with its count and its signs: the first at the right edge, the count
/// beside it, then the others. The title gets the room that is left. Tells which sign was clicked.
pub fn section_heading(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    count: &str,
    signs: &[(Icon, &str)],
) -> Option<usize> {
    let rect = rect.translate(vec2(0.0, 1.0));
    // The minus, the widest sign, ends where the panel's content ends.
    let mut center = pos2(rect.right() - 7.0, rect.center().y);
    let mut clicked = None;
    ui.push_id(title, |ui| {
        for (index, (icon, hint)) in signs.iter().enumerate() {
            if bare_icon_button(ui, *icon, center, true, hint).clicked() {
                clicked = Some(index);
                ui.ctx().request_repaint();
            }
            center.x -= BOX;
            if index == 0 {
                // In every heading at the same place, whatever other signs it has.
                let counted = ui.painter().text(
                    pos2(center.x + BOX / 2.0 - 8.0, center.y),
                    egui::Align2::RIGHT_CENTER,
                    count,
                    font(19.0),
                    colors().muted,
                );
                center.x = counted.left() - 8.0 - BOX / 2.0;
            }
        }
    });
    // A sign is smaller than its box, so the title may reach a little into the last one's.
    heading(ui, rect.with_max_x(center.x + BOX / 2.0 + 4.0), title);
    clicked
}

/// One choice in an open list.
pub fn option(ui: &mut Ui, text: &str, active: bool) -> bool {
    let (row, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    let fill = if active {
        colors().primary
    } else if response.hovered() || response.has_focus() {
        colors().hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(row, 0.0, fill);
    let inside = row.shrink2(vec2(6.0, 0.0));
    line_in(ui.painter(), inside, text, 20.0, colors().text);
    let kind = WidgetType::SelectableLabel;
    response.widget_info(|| WidgetInfo::selected(kind, true, active, text));
    response.clicked()
}

/// The mark of a control that opens a list.
fn chevron(ui: &Ui, rect: Rect, color: Color32) {
    chevron_at(ui, rect.right() - 18.0, rect.center().y, color);
}

/// A chevron whose middle is at `x` and centred on `y`.
fn chevron_at(ui: &Ui, x: f32, y: f32, color: Color32) {
    let tip = pos2(x, y + 3.0);
    for side in [-6.0, 6.0] {
        let stroke = Stroke::new(LINE, color);
        ui.painter()
            .line_segment([tip, tip + vec2(side, -6.0)], stroke);
    }
}

/// Drag across the top of what `add` draws in a following scroll area, as a mouse would, and
/// tell whether text was selected.
#[cfg(test)]
pub fn drag_selects(touch_screen: bool, add: &mut dyn FnMut(&mut Ui)) -> bool {
    let ctx = egui::Context::default();
    install(&ctx, Theme::Ember);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
    let mut frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut ui = area(ui, screen, "chat", column());
                let scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
                follow(&mut ui, "session", scroll, |ui| add(ui));
            });
        });
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let y = 40.0;
    frame(vec![]);
    if touch_screen {
        // A finger that touched the screen once makes egui treat it as a touch screen.
        let touch = |phase| egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos: egui::pos2(700.0, 500.0),
            force: None,
        };
        frame(vec![touch(egui::TouchPhase::Start)]);
        frame(vec![touch(egui::TouchPhase::End)]);
    }
    frame(vec![egui::Event::PointerMoved(egui::pos2(30.0, y))]);
    frame(vec![button(egui::pos2(30.0, y), true)]);
    for x in [60.0, 100.0, 140.0, 180.0] {
        frame(vec![egui::Event::PointerMoved(egui::pos2(x, y))]);
    }
    frame(vec![button(egui::pos2(180.0, y), false)]);
    frame(vec![]);
    egui::text_selection::LabelSelectionState::load(&ctx).has_selection()
}
