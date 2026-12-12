// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The memory map: what the project map and the project memory know, drawn as a living
//! network. Files are cells, the uses between them are the connections, and the facts agents
//! learned are bright points tied to the files they cite.

use super::settings;
use super::theme::{self, button, pixel};
use crate::code_map::Graph;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

/// The distance the layout keeps between cells.
const SPACING: f32 = 46.0;
/// How far a cell may move in one step at the start; it cools down from there.
const START_HEAT: f32 = 60.0;
const HEADER: f32 = 74.0;
const CARD: f32 = 360.0;

pub(super) struct MemoryMap {
    graph: Graph,
    nodes: Vec<Node>,
    links: Vec<(usize, usize, Link)>,
    /// The nodes each node is linked to.
    neighbours: Vec<Vec<usize>>,
    /// The folders, in the order of their colours.
    folders: Vec<String>,
    heat: f32,
    /// The point of the layout in the middle of the view, and the view's scale.
    camera: Pos2,
    zoom: f32,
    /// Keep the whole network in view until the user moves or zooms it.
    follow: bool,
    selected: Option<usize>,
    dragging: Option<usize>,
    search: String,
}

struct Node {
    at: Vec2,
    kind: Kind,
    radius: f32,
    folder: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    File(usize),
    Fact(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Link {
    Uses,
    Cites,
}

impl MemoryMap {
    pub fn new(graph: Graph) -> Self {
        let mut folders: Vec<String> = Vec::new();
        let mut nodes = Vec::new();
        for (index, file) in graph.files.iter().enumerate() {
            let folder = folder(&file.path).to_owned();
            let folder = match folders.iter().position(|known| *known == folder) {
                Some(position) => position,
                None => {
                    folders.push(folder);
                    folders.len() - 1
                }
            };
            nodes.push(Node {
                at: Vec2::ZERO,
                kind: Kind::File(index),
                radius: (2.5 + (file.lines as f32).sqrt() / 5.0).clamp(3.0, 14.0),
                folder,
            });
        }
        // Each folder starts in its own direction, so the folders grow into lobes.
        let count = folders.len().max(1) as f32;
        for (index, node) in nodes.iter_mut().enumerate() {
            let angle = node.folder as f32 / count * std::f32::consts::TAU;
            let centre = Vec2::angled(angle) * SPACING * 4.0 * count.sqrt();
            node.at = centre + jitter(index) * SPACING * 2.0;
        }
        let mut links: Vec<(usize, usize, Link)> = graph
            .uses
            .iter()
            .map(|&(from, to)| (from, to, Link::Uses))
            .collect();
        for (index, fact) in graph.facts.iter().enumerate() {
            let id = nodes.len();
            let cited: Vec<Vec2> = fact.files.iter().map(|&file| nodes[file].at).collect();
            let centre = if cited.is_empty() {
                Vec2::ZERO
            } else {
                cited.iter().fold(Vec2::ZERO, |sum, at| sum + *at) / cited.len() as f32
            };
            nodes.push(Node {
                at: centre + jitter(id) * SPACING,
                kind: Kind::Fact(index),
                radius: 7.0,
                folder: 0,
            });
            links.extend(fact.files.iter().map(|&file| (id, file, Link::Cites)));
        }
        let mut neighbours = vec![Vec::new(); nodes.len()];
        for &(from, to, _) in &links {
            neighbours[from].push(to);
            neighbours[to].push(from);
        }
        Self {
            graph,
            nodes,
            links,
            neighbours,
            folders,
            heat: START_HEAT,
            camera: Pos2::ZERO,
            zoom: 1.0,
            follow: true,
            selected: None,
            dragging: None,
            search: String::new(),
        }
    }

    /// Draw the map over `rect`. False when the user closed it.
    pub fn draw(&mut self, ctx: &egui::Context, rect: Rect) -> bool {
        let mut open = true;
        egui::Area::new(egui::Id::new("memory-map"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ctx, |ui| {
                ui.painter().rect_filled(rect, 0.0, theme::colors().base);
                let header = Rect::from_min_size(rect.min, vec2(rect.width(), HEADER));
                let canvas = Rect::from_min_max(pos2(rect.left(), header.bottom()), rect.max);
                self.settle(ctx);
                self.canvas(ui, canvas);
                open = self.header(ui, header);
                if let Some(selected) = self.selected {
                    let card = Rect::from_min_max(
                        pos2(canvas.right() - CARD - 16.0, canvas.top() + 16.0),
                        canvas.max - vec2(16.0, 16.0),
                    );
                    self.card(ui, card, selected);
                }
                self.legend(ui, canvas);
            });
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if self.selected.is_some() {
                self.selected = None;
            } else {
                open = false;
            }
        }
        open
    }

    /// Let the network find its shape: cells push each other apart and connections pull them
    /// together, less and less, until it rests.
    fn settle(&mut self, ctx: &egui::Context) {
        if self.heat < 0.4 {
            return;
        }
        // Larger networks take fewer steps a frame, so the window stays responsive.
        let steps = (60_000 / self.nodes.len().max(1).pow(2)).clamp(1, 4);
        for _ in 0..steps {
            self.step();
        }
        ctx.request_repaint();
    }

    fn step(&mut self) {
        let count = self.nodes.len();
        let mut moves = vec![Vec2::ZERO; count];
        for a in 0..count {
            for b in a + 1..count {
                let apart = self.nodes[a].at - self.nodes[b].at;
                let distance = apart.length().max(1.0);
                let push = apart / distance * (SPACING * SPACING / distance);
                moves[a] += push;
                moves[b] -= push;
            }
        }
        for &(from, to, link) in &self.links {
            let apart = self.nodes[from].at - self.nodes[to].at;
            let distance = apart.length().max(1.0);
            // A fact stays close to what it cites.
            let strength = if link == Link::Cites { 2.0 } else { 1.0 };
            let pull = apart / distance * (distance * distance / SPACING) * strength;
            moves[from] -= pull;
            moves[to] += pull;
        }
        for (index, node) in self.nodes.iter_mut().enumerate() {
            if self.dragging == Some(index) {
                continue;
            }
            // A light pull to the middle keeps parts without connections near.
            let total = moves[index] - node.at * 0.03;
            let length = total.length();
            if length > 0.0 {
                node.at += total / length * length.min(self.heat);
            }
        }
        self.heat *= 0.985;
    }

    fn canvas(&mut self, ui: &mut Ui, canvas: Rect) {
        let response = ui.interact(
            canvas,
            ui.id().with("memory-map-canvas"),
            Sense::click_and_drag(),
        );
        if self.follow {
            self.fit(canvas);
        }
        let centre = canvas.center();
        let hovered = ui
            .input(|input| input.pointer.hover_pos())
            .filter(|at| canvas.contains(*at))
            .and_then(|at| self.node_at(at, centre));
        // Moving and zooming.
        if response.drag_started() {
            self.dragging = hovered;
        }
        if response.dragged() {
            let delta = response.drag_delta() / self.zoom;
            match self.dragging {
                Some(node) => {
                    self.nodes[node].at += delta;
                    self.heat = self.heat.max(3.0);
                }
                None => {
                    self.camera -= delta;
                    self.follow = false;
                }
            }
        }
        if response.drag_stopped() {
            self.dragging = None;
        }
        if response.clicked() {
            self.selected = hovered;
        }
        if response.hovered() {
            let (scroll, pinch) = ui.input(|input| (input.raw_scroll_delta.y, input.zoom_delta()));
            let factor = (scroll * 0.0018).exp() * pinch;
            if (factor - 1.0).abs() > f32::EPSILON
                && let Some(at) = response.hover_pos()
            {
                let before = self.world(at, centre);
                self.zoom = (self.zoom * factor).clamp(0.05, 6.0);
                self.camera += before - self.world(at, centre);
                self.follow = false;
            }
        }
        if hovered.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let painter = ui.painter_at(canvas);
        let colors = theme::colors();
        // A faint glow behind the network.
        painter.circle_filled(
            self.screen(Vec2::ZERO, centre),
            canvas.width().min(canvas.height()) * 0.45,
            colors.primary.gamma_multiply(0.12),
        );
        let focus = self.focus(hovered);
        // Focused nodes are shown brightly with their names; with no focus, all are bright.
        let focused = |node: usize| focus.as_ref().is_some_and(|focus| focus.contains(&node));
        let lit = |node: usize| focus.is_none() || focused(node);
        for &(from, to, link) in &self.links {
            let (a, b) = (
                self.screen(self.nodes[from].at, centre),
                self.screen(self.nodes[to].at, centre),
            );
            let both = focused(from) && focused(to);
            let base = if link == Link::Cites {
                colors.keyword
            } else {
                colors.edge
            };
            let (color, width) = match (&focus, both) {
                (_, true) => (base.lerp_to_gamma(colors.text, 0.4), 1.6_f32),
                (Some(_), false) => (base.gamma_multiply(0.12), 1.0),
                (None, _) => (base.gamma_multiply(0.55), 1.0),
            };
            painter.line_segment([a, b], Stroke::new(width, color));
        }
        let mut labels = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let at = self.screen(node.at, centre);
            let radius = (node.radius * self.zoom.sqrt()).max(2.0);
            if !canvas.expand(radius * 3.0).contains(at) {
                continue;
            }
            let fade = if lit(index) { 1.0 } else { 0.18 };
            let color = self.color(node).gamma_multiply(fade);
            painter.circle_filled(at, radius * 2.4, color.gamma_multiply(0.16));
            match node.kind {
                Kind::File(_) => {
                    painter.circle_filled(at, radius, color);
                }
                Kind::Fact(_) => diamond(&painter, at, radius * 1.3, color),
            }
            if Some(index) == self.selected || Some(index) == hovered {
                painter.circle_stroke(at, radius + 4.0, Stroke::new(theme::LINE, colors.text));
            }
            labels.push((index, at, radius));
        }
        // Every visible node is named, as far as the names fit: what is pointed at or chosen and
        // its links first, then facts, then larger files. A name that would cover one already
        // placed waits until zooming in makes room for it.
        let rank = |index: usize| {
            let fact = matches!(self.nodes[index].kind, Kind::Fact(_));
            (!focused(index), !fact)
        };
        labels.sort_by(|a, b| rank(a.0).cmp(&rank(b.0)).then(b.2.total_cmp(&a.2)));
        let mut placed: Vec<Rect> = Vec::new();
        for (index, at, radius) in labels {
            let color = if lit(index) {
                colors.detail
            } else {
                colors.dim
            };
            let galley = painter.layout_no_wrap(self.name(index).into(), theme::font(15.0), color);
            let rect = Rect::from_min_size(
                at + vec2(radius + 5.0, -galley.size().y / 2.0),
                galley.size(),
            );
            if !focused(index)
                && placed
                    .iter()
                    .any(|other| other.expand(2.0).intersects(rect))
            {
                continue;
            }
            placed.push(rect);
            painter.galley(rect.min, galley, color);
        }
        if self.nodes.is_empty() {
            painter.text(
                canvas.center(),
                egui::Align2::CENTER_CENTER,
                "The map has no files in a language it reads yet.",
                theme::font(19.0),
                colors.notice,
            );
        }
    }

    /// The nodes to show brightly: those matching the search, or the one pointed at or chosen
    /// and what it is linked to. None shows everything brightly.
    fn focus(&self, hovered: Option<usize>) -> Option<Vec<usize>> {
        let words = self.search.trim().to_lowercase();
        if !words.is_empty() {
            return Some(
                (0..self.nodes.len())
                    .filter(|&index| self.matches(index, &words))
                    .collect(),
            );
        }
        let node = hovered.or(self.selected)?;
        let mut focus = self.neighbours[node].clone();
        focus.push(node);
        Some(focus)
    }

    fn matches(&self, index: usize, words: &str) -> bool {
        let text = match self.nodes[index].kind {
            Kind::File(file) => {
                let file = &self.graph.files[file];
                format!("{} {}", file.path, file.doc)
            }
            Kind::Fact(fact) => {
                let fact = &self.graph.facts[fact];
                format!("{} {}", fact.subject, fact.text)
            }
        };
        let text = text.to_lowercase();
        words.split_whitespace().all(|word| text.contains(word))
    }

    fn color(&self, node: &Node) -> Color32 {
        match node.kind {
            Kind::Fact(fact) => fact_color(self.graph.facts[fact].changed),
            Kind::File(_) => folder_color(node.folder),
        }
    }

    /// A node's name in the network: a file's name, or a fact's subject.
    fn name(&self, index: usize) -> &str {
        match self.nodes[index].kind {
            Kind::File(_) => {
                let path = self.full_name(index);
                path.rsplit('/').next().unwrap_or(path)
            }
            Kind::Fact(_) => self.full_name(index),
        }
    }

    /// A node's name on the card: a file's whole path, or a fact's subject.
    fn full_name(&self, index: usize) -> &str {
        match self.nodes[index].kind {
            Kind::File(file) => &self.graph.files[file].path,
            Kind::Fact(fact) => &self.graph.facts[fact].subject,
        }
    }

    fn screen(&self, at: Vec2, centre: Pos2) -> Pos2 {
        centre + (at - self.camera.to_vec2()) * self.zoom
    }

    fn world(&self, at: Pos2, centre: Pos2) -> Pos2 {
        self.camera + (at - centre) / self.zoom
    }

    fn node_at(&self, at: Pos2, centre: Pos2) -> Option<usize> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let distance = self.screen(node.at, centre).distance(at);
                let reach = (node.radius * self.zoom.sqrt()).max(2.0) + 5.0;
                (index, distance, reach)
            })
            .filter(|(_, distance, reach)| distance <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _, _)| index)
    }

    /// Bring the whole network into view.
    fn fit(&mut self, canvas: Rect) {
        let Some(first) = self.nodes.first() else {
            return;
        };
        let mut bounds = Rect::from_min_max(first.at.to_pos2(), first.at.to_pos2());
        for node in &self.nodes {
            bounds.extend_with(node.at.to_pos2());
        }
        let space = canvas.shrink(60.0).size();
        let size = bounds.size().max(vec2(1.0, 1.0));
        self.zoom = (space.x / size.x).min(space.y / size.y).clamp(0.05, 2.0);
        self.camera = bounds.center();
    }

    fn header(&mut self, ui: &mut Ui, header: Rect) -> bool {
        let colors = theme::colors();
        let line = Rect::from_min_size(header.left_bottom(), vec2(header.width(), theme::LINE));
        ui.painter().rect_filled(line, 0.0, colors.edge);
        let inner = header.shrink2(vec2(24.0, 10.0));
        let mut ui = theme::area(ui, inner, "memory-map-header", theme::row());
        ui.vertical(|ui| {
            ui.label(pixel("MEMORY MAP", 24.0));
            let changed = self.graph.facts.iter().filter(|fact| fact.changed).count();
            let mut about = format!(
                "{} files · {} connections · {} learned facts",
                self.graph.files.len(),
                self.graph.uses.len(),
                self.graph.facts.len()
            );
            if changed > 0 {
                about.push_str(&format!(", {changed} to check"));
            }
            if self.graph.left_out > 0 {
                about.push_str(&format!(
                    " · the {} smallest files are left out",
                    self.graph.left_out
                ));
            }
            ui.label(pixel(about, 17.0).color(colors.notice));
        });
        let mut open = true;
        ui.with_layout(theme::row_right(), |ui| {
            if button("Close").clicked(ui) {
                open = false;
            }
            ui.add_space(12.0);
            ui.allocate_ui(vec2(300.0, inner.height()), |ui| {
                settings::search_field(ui, &mut self.search, "Search files and facts");
            });
        });
        open
    }

    /// What the chosen node is, and what it is linked to; each linked name can be chosen.
    fn card(&mut self, ui: &mut Ui, card: Rect, selected: usize) {
        let colors = theme::colors();
        ui.painter().rect(
            card,
            0.0,
            colors.card,
            Stroke::new(theme::LINE, colors.edge),
            StrokeKind::Inside,
        );
        // The card takes the pointer from the canvas below it.
        ui.interact(card, ui.id().with("memory-map-card"), Sense::click());
        let mut ui = theme::area(
            ui,
            card.shrink(16.0),
            "memory-map-card-text",
            theme::column(),
        );
        let mut choose = None;
        theme::scroll(
            &mut ui,
            selected as u8,
            egui::ScrollArea::vertical().auto_shrink([false, false]),
            |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                let wrap = |ui: &mut Ui, text: &str, size: f32, color: Color32| {
                    ui.add(egui::Label::new(pixel(text, size).color(color)).wrap());
                };
                let heading = |ui: &mut Ui, text: &str| {
                    ui.add_space(10.0);
                    ui.label(pixel(text, 17.0).color(colors.label));
                };
                match self.nodes[selected].kind {
                    Kind::File(file) => {
                        let file = &self.graph.files[file];
                        wrap(ui, &file.path, 21.0, colors.text);
                        let mut about = format!("{} lines", file.lines);
                        if file.test {
                            about.push_str(" · tests");
                        }
                        wrap(ui, &about, 17.0, colors.notice);
                        if !file.doc.is_empty() {
                            wrap(ui, &file.doc, 17.0, colors.body);
                        }
                    }
                    Kind::Fact(fact) => {
                        let fact = &self.graph.facts[fact];
                        wrap(ui, &fact.subject, 21.0, colors.text);
                        wrap(ui, &fact.text, 17.0, colors.body);
                        let date = &fact.learned[..fact.learned.len().min(10)];
                        let state = if fact.cited.is_empty() {
                            "It cites no file, so it cannot be checked."
                        } else if fact.changed {
                            "Check it: lines it cites changed since it was learned."
                        } else {
                            "The lines it cites are unchanged."
                        };
                        let about = format!("#{} · taught by {}, {date}", fact.id, fact.source);
                        wrap(ui, &about, 17.0, colors.notice);
                        let color = if fact.changed {
                            colors.warning
                        } else {
                            colors.notice
                        };
                        wrap(ui, state, 17.0, color);
                    }
                }
                // What the chosen node is linked to, by how.
                let (mut uses, mut used_by, mut facts, mut cites) =
                    (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                for &(from, to, link) in &self.links {
                    let (other, outgoing) = match (from == selected, to == selected) {
                        (true, _) => (to, true),
                        (_, true) => (from, false),
                        _ => continue,
                    };
                    let group = match (link, outgoing) {
                        (Link::Uses, true) => &mut uses,
                        (Link::Uses, false) => &mut used_by,
                        (Link::Cites, false) => &mut facts,
                        (Link::Cites, true) => &mut cites,
                    };
                    group.push(other);
                }
                let groups = [
                    ("USES", uses),
                    ("USED BY", used_by),
                    ("LEARNED ABOUT IT", facts),
                    ("CITES", cites),
                ];
                for (title, nodes) in groups {
                    if nodes.is_empty() {
                        continue;
                    }
                    heading(ui, title);
                    let mut nodes = nodes;
                    nodes.sort_by_key(|&node| self.full_name(node).to_lowercase());
                    nodes.dedup();
                    for node in nodes {
                        let text = self.full_name(node);
                        let label = egui::Label::new(pixel(text, 17.0).color(colors.detail))
                            .wrap()
                            .sense(Sense::click());
                        let response = ui.add(label);
                        if response.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if response.clicked() {
                            choose = Some(node);
                        }
                    }
                }
                if let Kind::Fact(fact) = self.nodes[selected].kind {
                    let fact = &self.graph.facts[fact];
                    // The files it cites that the network leaves out.
                    let shown: Vec<&str> = fact
                        .files
                        .iter()
                        .map(|&file| self.graph.files[file].path.as_str())
                        .collect();
                    let hidden: Vec<&String> = fact
                        .cited
                        .iter()
                        .filter(|path| !shown.contains(&path.as_str()))
                        .collect();
                    if !hidden.is_empty() {
                        heading(ui, "ALSO CITES");
                        for path in hidden {
                            wrap(ui, path, 17.0, colors.dim);
                        }
                    }
                }
            },
        );
        if let Some(node) = choose {
            self.selected = Some(node);
        }
    }

    fn legend(&self, ui: &mut Ui, canvas: Rect) {
        let colors = theme::colors();
        let painter = ui.painter_at(canvas);
        let mut at = canvas.left_bottom() + vec2(24.0, -24.0);
        let hint = "Drag to move · scroll to zoom · click for details";
        painter.text(
            at,
            egui::Align2::LEFT_BOTTOM,
            hint,
            theme::font(15.0),
            colors.dim,
        );
        at.y -= 30.0;
        let row = |label: &str, color: Color32, fact: bool, at: &mut Pos2| {
            let dot = *at + vec2(6.0, -8.0);
            if fact {
                diamond(&painter, dot, 7.0, color);
            } else {
                painter.circle_filled(dot, 5.0, color);
            }
            painter.text(
                *at + vec2(20.0, 0.0),
                egui::Align2::LEFT_BOTTOM,
                label,
                theme::font(15.0),
                colors.notice,
            );
            at.y -= 22.0;
        };
        row("learned fact to check", fact_color(true), true, &mut at);
        row("learned fact", fact_color(false), true, &mut at);
        for (index, folder) in self.folders.iter().enumerate().take(FOLDER_COLORS).rev() {
            let name = if folder.is_empty() {
                "project root"
            } else {
                folder
            };
            row(name, folder_color(index), false, &mut at);
        }
    }
}

/// How many folders have a colour of their own; more folders repeat them.
const FOLDER_COLORS: usize = 8;

fn folder_color(folder: usize) -> Color32 {
    let colors = theme::colors();
    let shades: [Color32; FOLDER_COLORS] = [
        colors.label,
        colors.good,
        colors.busy,
        colors.detail,
        colors.error,
        colors.notice,
        colors.body,
        colors.muted,
    ];
    shades[folder % FOLDER_COLORS]
}

/// A fact needing checking stands out from the rest.
fn fact_color(changed: bool) -> Color32 {
    if changed {
        theme::colors().warning
    } else {
        theme::colors().keyword
    }
}

/// A learned fact's mark, in the network and in its legend.
fn diamond(painter: &egui::Painter, at: Pos2, size: f32, color: Color32) {
    let points = vec![
        at + vec2(0.0, -size),
        at + vec2(size, 0.0),
        at + vec2(0.0, size),
        at + vec2(-size, 0.0),
    ];
    painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

/// The folder a file is in, which gives it its colour.
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// A direction and distance that differ for every node but stay the same between runs.
fn jitter(index: usize) -> Vec2 {
    let mut seed = (index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    seed ^= seed >> 29;
    let angle = (seed % 6283) as f32 / 1000.0;
    let length = 0.3 + ((seed >> 16) % 1000) as f32 / 1000.0;
    Vec2::angled(angle) * length
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_map::{GraphFact, GraphFile};

    fn file(path: &str, lines: usize) -> GraphFile {
        GraphFile {
            path: path.into(),
            lines,
            doc: String::new(),
            test: false,
        }
    }

    #[test]
    fn the_network_settles_with_connected_files_closer_than_others() {
        let graph = Graph {
            files: vec![
                file("src/a.rs", 100),
                file("src/b.rs", 100),
                file("web/c.ts", 100),
                file("web/d.ts", 100),
            ],
            uses: vec![(0, 1), (2, 3)],
            facts: vec![GraphFact {
                id: 1,
                subject: "orders".into(),
                text: "Kept by save.".into(),
                source: "Claude Code".into(),
                learned: "2026-12-12 10:00:00".into(),
                changed: false,
                files: vec![0],
                cited: vec!["src/a.rs".into()],
            }],
            left_out: 0,
        };
        let mut map = MemoryMap::new(graph);
        assert_eq!(map.folders, ["src", "web"]);
        while map.heat >= 0.4 {
            map.step();
        }
        let distance = |a: usize, b: usize| (map.nodes[a].at - map.nodes[b].at).length();
        assert!(
            distance(0, 1) < distance(0, 2),
            "{} {}",
            distance(0, 1),
            distance(0, 2)
        );
        assert!(distance(4, 0) < distance(4, 3));
        assert!(map.nodes.iter().all(|node| node.at.x.is_finite()));
        map.search = "orders".into();
        assert_eq!(map.focus(None), Some(vec![4]));
        map.search.clear();
        let mut focus = map.focus(Some(0)).unwrap();
        focus.sort();
        assert_eq!(focus, [0, 1, 4]);
    }
}
