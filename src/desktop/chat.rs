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
use std::cell::{Cell, OnceCell};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub enum Body {
    /// The user's message and the images attached to it.
    User(String, Vec<Picture>),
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

/// An image attached to a message.
pub struct Picture {
    pub path: PathBuf,
    /// A small copy for the chat, made when first shown; none when the file cannot be read.
    thumbnail: OnceCell<Option<egui::TextureHandle>>,
}

impl Picture {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            thumbnail: OnceCell::new(),
        }
    }
}

/// An image opened over the whole window.
pub struct Viewed {
    name: String,
    texture: Option<egui::TextureHandle>,
}

impl Viewed {
    pub fn open(ctx: &egui::Context, path: &Path) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Self {
            name: name.into_owned(),
            texture: texture(ctx, path, 4096),
        }
    }
}

/// The height of a picture in the chat.
const THUMBNAIL: f32 = 120.0;

/// Read an image file into a texture of at most `side` pixels on its longer side.
fn texture(ctx: &egui::Context, path: &Path, side: u32) -> Option<egui::TextureHandle> {
    let mut image = image::open(path).ok()?;
    if image.width().max(image.height()) > side {
        image = image.thumbnail(side, side);
    }
    let rgba = image.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    let name = path.to_string_lossy();
    Some(ctx.load_texture(name, color, egui::TextureOptions::LINEAR))
}

/// The pixels a thumbnail is read at.
fn thumbnail_side(ctx: &egui::Context) -> u32 {
    (THUMBNAIL * 3.0 * ctx.pixels_per_point()) as u32
}

/// An attached picture in the chat. True when it is clicked open.
fn thumbnail(ui: &mut Ui, picture: &Picture) -> bool {
    let side = thumbnail_side(ui.ctx());
    let texture = picture
        .thumbnail
        .get_or_init(|| texture(ui.ctx(), &picture.path, side));
    framed(ui, &picture.path, texture.as_ref())
}

/// A picture an answer shows. Answers are drawn from their text each frame, so the
/// thumbnail is kept in egui's memory, read once for each path.
fn shown_picture(ui: &mut Ui, path: &Path) -> bool {
    let id = egui::Id::new(("shown picture", path));
    let texture = match ui.data(|data| data.get_temp::<Option<egui::TextureHandle>>(id)) {
        Some(texture) => texture,
        None => {
            let texture = texture(ui.ctx(), path, thumbnail_side(ui.ctx()));
            ui.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        }
    };
    framed(ui, path, texture.as_ref())
}

/// A thumbnail with its frame and name. True when it is clicked open.
fn framed(ui: &mut Ui, path: &Path, texture: Option<&egui::TextureHandle>) -> bool {
    let size = match texture {
        Some(texture) => {
            let size = texture.size_vec2();
            size * (THUMBNAIL / size.y).min(THUMBNAIL * 3.0 / size.x)
        }
        None => vec2(THUMBNAIL, THUMBNAIL),
    };
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter();
    match texture {
        Some(texture) => {
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            painter.image(texture.id(), rect, uv, Color32::WHITE);
        }
        None => {
            let at = rect.left_center() + vec2(10.0, 0.0);
            theme::text_at(painter, at, "No image", 16.0, theme::colors().dim);
        }
    }
    let hovered = response.hovered() || response.has_focus();
    let color = if hovered {
        theme::colors().text
    } else {
        theme::colors().edge
    };
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(theme::LINE, color),
        egui::StrokeKind::Inside,
    );
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ImageButton, true, &name));
    response.on_hover_text(name).clicked() && texture.is_some()
}

/// The opened picture, over the whole window like a difference.
pub fn view(ctx: &egui::Context, viewed: &mut Option<Viewed>) {
    let Some(shown) = viewed else {
        return;
    };
    let closed = theme::full_view(
        ctx,
        "picture",
        theme::CLOSE,
        |ui| theme::view_title(ui, &shown.name),
        |ui| {
            let rect = ui.available_rect_before_wrap();
            ui.allocate_rect(rect, Sense::hover());
            match &shown.texture {
                // As large as fits, but never larger than its own pixels.
                Some(texture) => {
                    let size = texture.size_vec2() / ui.ctx().pixels_per_point();
                    let scale = (rect.size() / size).min_elem().min(1.0);
                    let at = egui::Rect::from_center_size(rect.center(), size * scale);
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter().image(texture.id(), at, uv, Color32::WHITE);
                }
                None => {
                    let text = "The image can no longer be read";
                    theme::text_at(
                        ui.painter(),
                        rect.left_top() + vec2(0.0, 12.0),
                        text,
                        19.0,
                        theme::colors().dim,
                    );
                }
            }
        },
    );
    if closed {
        *viewed = None;
    }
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
) -> Option<PathBuf> {
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    let mut opened = None;
    let width = ui.available_width();
    // While text is selected, the messages near the view are drawn as if in view, so the
    // selection holds while the view scrolls away from where it started.
    let selecting = egui::text_selection::LabelSelectionState::load(ui.ctx()).has_selection();
    let reach = if selecting { SELECTION_REACH } else { 0.0 };
    let previous_agent = theme::beyond_view(ui, reach, |ui| {
        each_message(ui, agent, messages, &mut opened, width)
    });
    let ended = ending(ui, agent, previous_agent, live, busy);
    opened.or(ended)
}

/// How far beyond the view the messages are drawn while text is selected.
const SELECTION_REACH: f32 = 6000.0;

/// Draw the messages; those far from the view only take their space. Returns whether the last
/// one is the agent's.
fn each_message(
    ui: &mut Ui,
    agent: &str,
    messages: &mut [Message],
    opened: &mut Option<PathBuf>,
    width: f32,
) -> bool {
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
                head(ui, agent, "/ AGENT", theme::colors().text);
            }
            if let Some(path) = show(ui, message) {
                *opened = Some(path);
            }
        });
        message.size.set((width, shown.response.rect.height()));
    }
    previous_agent
}

/// The answer being written and the busy line. Returns the picture the user opened in it.
fn ending(
    ui: &mut Ui,
    agent: &str,
    previous_agent: bool,
    live: &str,
    busy: Option<Busy<'_>>,
) -> Option<PathBuf> {
    let mut opened = None;
    if !live.is_empty() {
        if !previous_agent {
            head(ui, agent, "/ AGENT", theme::colors().text);
        }
        if let Some(path) = markdown(ui, live) {
            opened = Some(path);
        }
    }
    if let Some(busy) = busy {
        mascot::busy(ui, &busy);
    }
    opened
}

/// Draw one message. Returns the picture the user opened in it.
fn show(ui: &mut Ui, message: &mut Message) -> Option<PathBuf> {
    let mut opened = None;
    match &message.body {
        Body::User(text, pictures) => {
            ui.add_space(4.0);
            head(ui, "YOU", &message.time, theme::colors().text);
            egui::Frame::new()
                .fill(theme::colors().user)
                .stroke(Stroke::new(theme::LINE, theme::colors().edge))
                .inner_margin(egui::Margin::symmetric(13, 11))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let mut job = LayoutJob::default();
                    job.append(text, 0.0, format(23.0, 29.9, theme::colors().body));
                    ui.add(
                        egui::Label::new(job)
                            .wrap()
                            .selectable(true)
                            .sense(theme::drag_select(ui)),
                    );
                    if !pictures.is_empty() {
                        ui.add_space(theme::GAP);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(theme::GAP, theme::GAP);
                            for picture in pictures {
                                if thumbnail(ui, picture) {
                                    opened = Some(picture.path.clone());
                                }
                            }
                        });
                    }
                });
            ui.add_space(29.0);
        }
        Body::Text(text) => {
            opened = markdown(ui, text);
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
                .fill(theme::colors().user)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let line = text.replace(['\r', '\n'], " ");
                    let label = pixel(line, 16.0).color(theme::colors().detail);
                    ui.add(egui::Label::new(label).truncate());
                });
            ui.add_space(14.0);
        }
        Body::Error(text) => {
            head(ui, "SIECODE", "/ ERROR", theme::colors().error);
            let mut job = LayoutJob::default();
            job.append(text, 0.0, format(23.0, 29.9, theme::colors().body));
            ui.add(
                egui::Label::new(job)
                    .wrap()
                    .selectable(true)
                    .sense(theme::drag_select(ui)),
            );
            ui.add_space(29.0);
        }
    }
    opened
}

fn head(ui: &mut Ui, who: &str, detail: &str, color: Color32) {
    let mut job = LayoutJob::default();
    job.append(who, 0.0, TextFormat::simple(theme::font(18.0), color));
    job.append(
        detail,
        7.0,
        TextFormat::simple(theme::font(18.0), theme::colors().dim),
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
        theme::colors().text
    } else {
        theme::colors().detail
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
        theme::colors().dim,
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
                        .sense(theme::drag_select(ui))
                        .wrap(),
                );
                if !shown.result.is_empty() {
                    ui.add_space(10.0);
                    ui.label(pixel("RESULT", 16.0).color(theme::colors().dim));
                    ui.add(
                        egui::Label::new(pixel(shown.result, 18.0))
                            .selectable(true)
                            .sense(theme::drag_select(ui))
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
    ui.painter().rect_filled(line, 0.0, theme::colors().slate);
    ui.add_space(12.0);
    response.clicked()
}

fn block(ui: &mut Ui, margin: i8, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme::colors().code)
        .stroke(Stroke::new(theme::LINE, theme::colors().edge))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            // A block may sit in a row, but its content always runs downwards.
            ui.vertical(add);
        });
}

/// A pipe in inline code or escaped with a backslash belongs to the cell.
fn cells(line: &str) -> Vec<&str> {
    let line = line.trim();
    let mut start = 0;
    let mut code = false;
    let mut escaped = false;
    let mut cells = Vec::new();
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '`' {
            code = !code;
        } else if c == '|' && !code {
            if i != 0 {
                cells.push(line[start..i].trim());
            }
            start = i + 1;
        }
    }
    if start < line.len() {
        cells.push(line[start..].trim());
    }
    cells
}

fn table_columns(header: &str, divider: &str) -> Option<Vec<egui::Align>> {
    if !header.contains('|') || !divider.contains('|') || !divider.contains('-') {
        return None;
    }
    let marks = cells(divider);
    if marks.is_empty() || cells(header).len() != marks.len() {
        return None;
    }
    marks
        .into_iter()
        .map(|mark| {
            let body = mark.strip_prefix(':').unwrap_or(mark);
            let body = body.strip_suffix(':').unwrap_or(body);
            if body.is_empty() || !body.bytes().all(|c| c == b'-') {
                return None;
            }
            Some(match (mark.starts_with(':'), mark.ends_with(':')) {
                (true, true) => egui::Align::Center,
                (_, true) => egui::Align::Max,
                _ => egui::Align::Min,
            })
        })
        .collect()
}

fn table(ui: &mut Ui, index: usize, columns: &[egui::Align], rows: &[Vec<&str>]) {
    let colors = theme::colors();
    let available = ui.available_width();
    // Reserve room for every column, then give longer values more of the remaining width.
    let weights: Vec<f32> = (0..columns.len())
        .map(|i| {
            rows.iter()
                .filter_map(|row| row.get(i))
                .map(|cell| cell.chars().take(48).count())
                .max()
                .unwrap_or(1)
                .max(1) as f32
        })
        .collect();
    let total: f32 = weights.iter().sum();
    let extra = (available - 112.0 * columns.len() as f32).max(0.0);
    let widths: Vec<_> = weights.iter().map(|w| 112.0 + extra * w / total).collect();
    let width: f32 = widths.iter().sum();
    ui.add_space(6.0);
    theme::scroll(
        ui,
        ("table", index),
        egui::ScrollArea::horizontal().auto_shrink([false, true]),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let stroke = Stroke::new(theme::LINE, colors.edge);
            let mut bounds = egui::Rect::NOTHING;
            for (r, row) in rows.iter().enumerate() {
                let top = ui.cursor().min;
                let background = ui.painter().add(egui::Shape::Noop);
                let mut height = 30.0_f32;
                let mut x = top.x;
                for (c, (&align, &w)) in columns.iter().zip(&widths).enumerate() {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(x + 10.0, top.y + 6.0),
                        vec2(w - 20.0, 0.0),
                    );
                    let mut cell = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt((r, c))
                            .max_rect(rect)
                            .layout(egui::Layout::top_down(align)),
                    );
                    if let Some(value) = row.get(c) {
                        let color = if r == 0 { colors.text } else { colors.body };
                        inline(&mut cell, &value.replace("\\|", "|"), 0.0, color);
                        height = height.max(cell.min_rect().height());
                    }
                    x += w;
                }
                let (rect, _) = ui.allocate_exact_size(vec2(width, height + 12.0), Sense::hover());
                let fill = if r == 0 {
                    colors.slate
                } else if r % 2 == 1 {
                    colors.code
                } else {
                    colors.card
                };
                ui.painter()
                    .set(background, egui::Shape::rect_filled(rect, 0.0, fill));
                bounds = bounds.union(rect);
                if r > 0 {
                    ui.painter().hline(rect.x_range(), rect.top(), stroke);
                }
            }
            ui.painter()
                .rect_stroke(bounds, 0.0, stroke, egui::StrokeKind::Inside);
            let mut x = bounds.left();
            for w in widths.iter().take(widths.len() - 1) {
                x += w;
                ui.painter().vline(x, bounds.y_range(), stroke);
            }
        },
    );
    ui.add_space(10.0);
}

/// Draw an answer. Returns the picture the user opened in it.
pub fn markdown(ui: &mut Ui, text: &str) -> Option<PathBuf> {
    let mut opened = None;
    let mut lines = text.lines().peekable();
    let mut blocks = 0;
    while let Some(line) = lines.next() {
        if !line.trim_start().starts_with("```")
            && let Some(columns) = lines.peek().and_then(|next| table_columns(line, next))
        {
            lines.next();
            let mut rows = vec![cells(line)];
            while let Some(row) =
                lines.next_if(|row| row.contains('|') && !row.trim_start().starts_with("```"))
            {
                rows.push(cells(row));
            }
            table(ui, blocks, &columns, &rows);
            blocks += 1;
            continue;
        }
        let (line, pictures) = pictures(line);
        let line = line.as_ref();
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
            inline(ui, heading, 0.0, theme::colors().text);
            ui.add_space(6.0);
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            ui.horizontal_top(|ui| {
                ui.add_space(5.0);
                let (dot, _) = ui.allocate_exact_size(vec2(17.0, 29.9), Sense::hover());
                let dot = dot.left_center() + vec2(3.0, 0.0);
                ui.painter().circle_filled(dot, 3.0, theme::colors().body);
                inline(ui, item, 0.0, theme::colors().body);
            });
            ui.add_space(4.0);
        } else if !line.trim().is_empty() {
            inline(ui, line, 1.0, theme::colors().body);
            ui.add_space(8.0);
        }
        if !pictures.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(theme::GAP, theme::GAP);
                for path in &pictures {
                    if shown_picture(ui, path) {
                        opened = Some(path.clone());
                    }
                }
            });
            ui.add_space(10.0);
        }
    }
    opened
}

/// Markdown images, `![text](target)`. Those on this computer are taken out of the line to
/// be shown under it. Others stay as links: the chat does not fetch from the web.
fn pictures(line: &str) -> (std::borrow::Cow<'_, str>, Vec<PathBuf>) {
    static IMAGE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"!\[([^\]\n]*)\]\(([^)\s]+)\)").expect("valid image pattern")
    });
    if !line.contains("![") {
        return (line.into(), Vec::new());
    }
    let mut found = Vec::new();
    let line = IMAGE.replace_all(line, |image: &regex::Captures| {
        match local_path(&image[2]) {
            Some(path) => {
                found.push(path);
                String::new()
            }
            None => format!("[{}]({})", &image[1], &image[2]),
        }
    });
    (line, found)
}

/// A link's target on this computer: a `file:` URL or an absolute path.
fn local_path(target: &str) -> Option<PathBuf> {
    let path = match target.strip_prefix("file:") {
        Some(rest) => {
            let rest = rest.trim_start_matches('/');
            let mut bytes = Vec::with_capacity(rest.len());
            let mut iter = rest.bytes();
            while let Some(byte) = iter.next() {
                let hex = |byte: Option<u8>| (byte? as char).to_digit(16);
                if byte == b'%' {
                    let mut ahead = iter.clone();
                    if let (Some(high), Some(low)) = (hex(ahead.next()), hex(ahead.next())) {
                        bytes.push((high * 16 + low) as u8);
                        iter = ahead;
                        continue;
                    }
                }
                bytes.push(byte);
            }
            PathBuf::from(String::from_utf8(bytes).ok()?)
        }
        None => PathBuf::from(target),
    };
    path.is_absolute().then_some(path)
}

/// Links in an answer: markdown links, web and file URLs, and absolute Windows paths.
static LINK: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r#"\[([^\]\n]+)\]\(((?:[^()\s]|\([^()\s]*\))+)\)|(?:https?|file)://[^\s<>"'`]+|\b[A-Za-z]:[\\/][^\s<>"'`|*?]*"#,
    )
    .expect("valid link pattern")
});

/// Trim the punctuation a sentence puts after a bare link. A closing bracket stays when the
/// link opened one, as web addresses sometimes do.
fn bare_link(link: &str) -> &str {
    let mut link = link.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    for (open, close) in [('(', ')'), ('[', ']')] {
        if link.ends_with(close) && !link.contains(open) {
            link = &link[..link.len() - 1];
        }
    }
    link
}

/// Append text to a line, with its links underlined. Each link is a section of its own, and
/// `links` gets its section's index and target. Markdown links are taken only outside code.
fn append_linked(
    job: &mut LayoutJob,
    links: &mut Vec<(u32, String)>,
    text: &str,
    mut space: f32,
    format: &TextFormat,
    code: bool,
) {
    let mut rest = text;
    while let Some(found) = LINK.captures(rest) {
        let whole = found.get(0).expect("a whole match");
        let (shown, target, end) = match (found.get(1), found.get(2)) {
            (Some(_), Some(_)) if code => (whole.as_str(), "", whole.end()),
            (Some(shown), Some(target)) => (shown.as_str(), target.as_str(), whole.end()),
            _ => {
                let link = bare_link(whole.as_str());
                (link, link, whole.start() + link.len())
            }
        };
        let before = &rest[..whole.start()];
        if !before.is_empty() {
            job.append(before, space, format.clone());
            space = 0.0;
        }
        if target.is_empty() {
            job.append(shown, space, format.clone());
        } else {
            let mut link = format.clone();
            link.color = theme::colors().text;
            link.underline = Stroke::new(theme::LINE, theme::colors().dim);
            links.push((job.sections.len() as u32, target.to_owned()));
            job.append(shown, space, link);
        }
        space = 0.0;
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        job.append(rest, space, format.clone());
    }
}

/// The link under the pointer in a line drawn at `at`.
fn hovered_link<'a>(
    galley: &egui::Galley,
    at: egui::Pos2,
    pointer: egui::Pos2,
    links: &'a [(u32, String)],
) -> Option<&'a str> {
    let pointer = pointer - at.to_vec2();
    let row = galley
        .rows
        .iter()
        .find(|row| row.rect.y_range().contains(pointer.y))?;
    let glyph = row
        .glyphs
        .iter()
        .find(|glyph| (glyph.pos.x..glyph.pos.x + glyph.advance_width).contains(&pointer.x))?;
    links
        .iter()
        .find(|(section, _)| *section == glyph.section_index)
        .map(|(_, target)| target.as_str())
}

/// Files the chat opens with their own program. Anything else on this computer, such as a
/// program or a script an answer names, is shown in Explorer instead of being run.
const OPENED: [&str; 18] = [
    "htm", "html", "pdf", "png", "jpg", "jpeg", "gif", "bmp", "svg", "webp", "txt", "md", "log",
    "csv", "json", "xml", "yaml", "toml",
];

/// Open a link's target: a web page in the browser, a folder or a document with its
/// program, and any other file selected in Explorer.
fn open_link(ctx: &egui::Context, target: &str) {
    if target.starts_with("http://") || target.starts_with("https://") {
        ctx.open_url(egui::OpenUrl::new_tab(target));
        return;
    }
    let Some(path) = local_path(target) else {
        return;
    };
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let opened = path.is_dir() || OPENED.contains(&extension.to_ascii_lowercase().as_str());
    let mut explorer = std::process::Command::new("explorer.exe");
    if opened {
        explorer.arg(&path);
    } else {
        use std::os::windows::process::CommandExt;
        explorer.raw_arg(format!("/select,\"{}\"", path.display()));
    }
    // Explorer hands the file on and returns; its exit code says nothing about that.
    let _ = explorer.spawn();
}

fn inline(ui: &mut Ui, mut input: &str, indent: f32, color: Color32) {
    let plain = format(23.0, 29.9, color);
    let mut job = LayoutJob::default();
    let mut links = Vec::new();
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
            append_linked(&mut job, &mut links, input, space, &plain, false);
            break;
        };
        if start > 0 {
            append_linked(&mut job, &mut links, &input[..start], space, &plain, false);
            space = 0.0;
        }
        let mut emphasis = plain.clone();
        if *marker == "`" {
            emphasis.font_id = egui::FontId::monospace(17.5);
        }
        emphasis.color = theme::colors().text;
        let code = *marker == "`";
        append_linked(
            &mut job,
            &mut links,
            &input[body..end],
            space,
            &emphasis,
            code,
        );
        space = 0.0;
        input = &input[end + marker.len()..];
    }
    job.wrap.max_width = ui.available_width();
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let response = ui.add(
        egui::Label::new(galley.clone())
            .selectable(true)
            .sense(theme::drag_select(ui)),
    );
    let at = response.rect.left_top();
    let pointer = response.hover_pos();
    if let Some(target) = pointer.and_then(|pointer| hovered_link(&galley, at, pointer, &links)) {
        let target = target.to_owned();
        let clicked = response.clicked();
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(&target);
        if clicked {
            open_link(ui.ctx(), &target);
        }
    }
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
                ui.add(
                    egui::Label::new(highlight(code))
                        .selectable(true)
                        .sense(theme::drag_select(ui))
                        .extend(),
                );
                ui.add_space(8.0);
            },
        );
        let size = vec2(54.0, 34.0);
        let rect =
            egui::Rect::from_min_size(egui::pos2(top.x + width - size.x - 3.0, top.y + 3.0), size);
        let mut corner = theme::area(ui, rect, "copy", theme::row());
        corner
            .painter()
            .rect_filled(rect, 0.0, theme::colors().code);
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
        job.append(&code[last..token.start()], 0.0, style(theme::colors().text));
        let color = if token.as_str().starts_with(['"', '\'']) {
            theme::colors().good
        } else {
            theme::colors().keyword
        };
        job.append(token.as_str(), 0.0, style(color));
        last = token.end();
    }
    job.append(&code[last..], 0.0, style(theme::colors().text));
    job
}

/// Plain command or server output.
pub fn output(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(
        egui::Label::new(RichText::new(text).font(theme::font(16.0)).color(color))
            .selectable(true)
            .sense(theme::drag_select(ui))
            .wrap(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opened_step_shows_its_result_below_its_input() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Theme::Ember);
        let mut said = vec![Message::new(
            Body::Step {
                name: "Bash".into(),
                reference: "ls".into(),
                arguments: format!("{{\"command\": \"{}\"}}", "tail -3 output; ".repeat(30)),
                call: "a".into(),
                result: "Command running in background with ID: b1".into(),
            },
            "10:00".into(),
        )];
        said[0].open = true;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                    theme::follow(ui, "chat", area, |ui| {
                        ui.set_width(700.0);
                        messages(ui, "AGENT", &mut said, "", None);
                    });
                });
            });
        }
        let height = said[0].size.get().1;
        // Squeezed into a column beside the input, the result took a line for each letter.
        assert!(height < 300.0, "{height}");
    }

    #[test]
    fn a_picture_in_a_message_opens_on_a_click() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        image::RgbImage::new(300, 200).save(&path).unwrap();
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Theme::Ember);
        let mut said = vec![Message::new(
            Body::User("Look".into(), vec![Picture::new(path.clone())]),
            "10:00".into(),
        )];
        let mut opened = None;
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(path) = messages(ui, "AGENT", &mut said, "", None) {
                        opened = Some(path);
                    }
                });
            });
        };
        frame(vec![]);
        // Below the head and the text, inside the 180 by 120 picture.
        let at = egui::pos2(60.0, 160.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
        assert_eq!(opened, Some(path.clone()));
        let viewed = Viewed::open(&ctx, &path);
        assert_eq!(viewed.texture.unwrap().size(), [300, 200]);
    }

    #[test]
    fn a_selection_dragged_past_the_bottom_scrolls_and_holds() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Theme::Ember);
        let mut said: Vec<Message> = (0..40)
            .map(|n| Message::new(Body::Text(format!("Line {n} of a long answer.")), "".into()))
            .collect();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 300.0));
        // Each frame returns the text it copied.
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                    theme::scroll(ui, "chat", area, |ui| {
                        messages(ui, "AGENT", &mut said, "", None);
                    });
                });
            });
            let mut copied = String::new();
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = text;
                }
            }
            copied
        };
        let at = egui::pos2(30.0, 50.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![button(at, true)]);
        // Held just past the bottom edge for five seconds of frames.
        let below = egui::pos2(200.0, 296.0);
        for _ in 0..300 {
            frame(vec![egui::Event::PointerMoved(below)]);
        }
        frame(vec![button(below, false)]);
        let copied = frame(vec![egui::Event::Copy]);
        // The press landed inside the first word.
        assert!(copied.starts_with("ne 0 of"), "{copied}");
        // Far beyond the eight lines the view shows.
        assert!(copied.contains("Line 20"), "{copied}");
    }

    #[test]
    fn chat_text_can_be_selected() {
        let text = "Some words to select in the chat, long enough to drag across them.";
        let mut said = vec![
            Message::new(Body::Text(text.repeat(3)), "10:00".into()),
            Message::new(Body::User(text.into(), Vec::new()), "10:01".into()),
        ];
        for touch_screen in [false, true] {
            let mut draw = |ui: &mut Ui| {
                messages(ui, "AGENT", &mut said, "", None);
            };
            assert!(
                theme::drag_selects(touch_screen, &mut draw),
                "touch screen: {touch_screen}"
            );
        }
    }

    /// Draw an answer in an 800 by 600 window for each list of events, and return what the
    /// last frame asked the platform to open.
    fn answer_frames(text: &str, frames: Vec<Vec<egui::Event>>) -> (Option<PathBuf>, Vec<String>) {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Theme::Ember);
        let mut opened = None;
        let mut urls = Vec::new();
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(path) = markdown(ui, text) {
                        opened = Some(path);
                    }
                });
            });
            for command in output.platform_output.commands {
                if let egui::OutputCommand::OpenUrl(open) = command {
                    urls.push(open.url);
                }
            }
        }
        (opened, urls)
    }

    fn click(at: egui::Pos2) -> Vec<Vec<egui::Event>> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![
            vec![],
            vec![egui::Event::PointerMoved(at)],
            vec![button(true)],
            vec![button(false)],
        ]
    }

    #[test]
    fn table_draws_each_shared_edge_once() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Theme::Ember);
        let frame = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                markdown(ui, "Name | Count\n--- | ---:\nFirst | 1\nSecond | 2");
            });
        });
        let edge = Stroke::new(theme::LINE, theme::colors().edge);
        let (mut frames, mut rows, mut columns) = (0, 0, 0);
        for shape in frame.shapes {
            match shape.shape {
                egui::Shape::Rect(rect) if rect.stroke == edge => frames += 1,
                egui::Shape::LineSegment {
                    points: [a, b],
                    stroke,
                } if stroke == edge => {
                    if a.y == b.y {
                        rows += 1;
                    } else if a.x == b.x {
                        columns += 1;
                    }
                }
                _ => {}
            }
        }
        assert_eq!((frames, rows, columns), (1, 2, 1));
    }

    #[test]
    fn tables_keep_inline_code_escaped_pipes_and_clickable_links() {
        assert_eq!(
            cells(r"| one \| two | `a|b` | |"),
            [r"one \| two", "`a|b`", ""]
        );
        assert_eq!(
            table_columns("A | B | C", ":---|:---:|---:").unwrap(),
            [egui::Align::Min, egui::Align::Center, egui::Align::Max]
        );
        assert!(table_columns("x | y", "a | b").is_none());
        assert!(table_columns("x | y", "| --- |").is_none());
        let text = "| Site | Value |\n| --- | ---: |\n| [example](https://example.com) | **42** |\n\nAfter";
        let (_, urls) = answer_frames(text, click(egui::pos2(32.0, 76.0)));
        assert_eq!(urls, ["https://example.com"]);
        let fenced = format!("```\n{text}\n```");
        assert!(
            answer_frames(&fenced, click(egui::pos2(32.0, 76.0)))
                .1
                .is_empty()
        );
    }

    #[test]
    fn a_web_link_in_an_answer_opens_on_a_click() {
        // The link starts the line, so its first letters are under the pointer.
        let text = "https://example.com/page. Read it.";
        let (_, urls) = answer_frames(text, click(egui::pos2(20.0, 20.0)));
        assert_eq!(urls, ["https://example.com/page"]);
        let (_, urls) = answer_frames(text, click(egui::pos2(700.0, 20.0)));
        assert!(urls.is_empty());
        let (_, urls) = answer_frames(
            "[the page](https://example.com) here",
            click(egui::pos2(20.0, 20.0)),
        );
        assert_eq!(urls, ["https://example.com"]);
    }

    #[test]
    fn links_are_found_in_text_and_code() {
        let mut job = LayoutJob::default();
        let mut links = Vec::new();
        let plain = format(23.0, 29.9, Color32::WHITE);
        let text = "See [docs](https://a.io/x_(y)), file:///D:/My%20Work/a.html, (https://b.io). Or D:\\out\\log.txt";
        append_linked(&mut job, &mut links, text, 0.0, &plain, false);
        let targets: Vec<_> = links.iter().map(|(_, target)| target.as_str()).collect();
        assert_eq!(
            targets,
            [
                "https://a.io/x_(y)",
                "file:///D:/My%20Work/a.html",
                "https://b.io",
                "D:\\out\\log.txt"
            ]
        );
        assert_eq!(
            job.text,
            "See docs, file:///D:/My%20Work/a.html, (https://b.io). Or D:\\out\\log.txt"
        );
        let mut code = LayoutJob::default();
        let mut links = Vec::new();
        append_linked(
            &mut code,
            &mut links,
            "[a](https://c.io)",
            0.0,
            &plain,
            true,
        );
        assert!(links.is_empty());
        assert_eq!(code.text, "[a](https://c.io)");
    }

    #[test]
    fn file_links_become_paths() {
        assert_eq!(
            local_path("file:///D:/My%20Work/a.html"),
            Some(PathBuf::from("D:/My Work/a.html"))
        );
        assert_eq!(
            local_path("C:\\x\\y.png"),
            Some(PathBuf::from("C:\\x\\y.png"))
        );
        assert_eq!(local_path("docs/a.png"), None);
        assert_eq!(
            local_path("file:///D:/100%"),
            Some(PathBuf::from("D:/100%"))
        );
    }

    #[test]
    fn a_picture_in_an_answer_is_shown_and_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chart.png");
        image::RgbImage::new(300, 200).save(&path).unwrap();
        let text = format!(
            "Here: ![chart]({}) and ![web](https://x.io/a.png)",
            path.display()
        );
        let (line, found) = pictures(&text);
        assert_eq!(found, std::slice::from_ref(&path));
        assert_eq!(line, "Here:  and [web](https://x.io/a.png)");
        // The line of text, then the 180 by 120 picture under it.
        let (opened, _) = answer_frames(&text, click(egui::pos2(60.0, 100.0)));
        assert_eq!(opened, Some(path));
    }
}
