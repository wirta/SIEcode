// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Draws the window's frames. The interface comes as triangles with a colour and a picture. The
//! system's graphics card does the drawing (`platform::card`); here is what is the same for all:
//! which pictures there are, and what happens when the card is lost.
use crate::platform::card::Card;
use crate::platform::window::Handle;
use egui::{
    self, Color32, ColorImage, Rect, TextureId, TextureOptions, TexturesDelta,
    epaint::{ClippedPrimitive, ImageData, ImageDelta, Mesh, Primitive},
};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Result;
use std::sync::Arc;

/// Draws one window.
pub struct Painter {
    window: Handle,
    /// None before the first frame, and after the card was lost.
    card: Option<Card>,
    /// The pictures that are shown, besides the text's, which egui keeps itself.
    pictures: HashMap<TextureId, (Arc<ColorImage>, TextureOptions)>,
}

/// What egui wants to be shown.
pub struct Frame<'a> {
    pub ctx: &'a egui::Context,
    /// The window's content in pixels, and how many of them a point of egui's is.
    pub size: [u32; 2],
    pub scale: f32,
    pub parts: &'a [ClippedPrimitive],
    /// The pictures that are new, changed or no longer needed.
    pub changes: &'a TexturesDelta,
}

impl Painter {
    pub fn new(window: Handle) -> Self {
        Self {
            window,
            card: None,
            pictures: HashMap::new(),
        }
    }

    /// Show a frame. False when nobody can see it, as in a minimized window.
    pub fn paint(&mut self, frame: &Frame) -> Result<bool> {
        let mut shown = self.show(frame);
        if shown.is_err() {
            // The system takes the card away when its driver is updated or got stuck.
            // Everything on it is gone then, so the frame is drawn again on a new one.
            self.card = None;
            shown = self.show(frame);
        }
        for id in &frame.changes.free {
            self.pictures.remove(id);
            if let Some(card) = &mut self.card {
                card.forget_picture(*id);
            }
        }
        shown
    }

    fn show(&mut self, frame: &Frame) -> Result<bool> {
        let card = self.draw(frame)?;
        Ok(!frame.size.contains(&0) && card.present()?)
    }

    /// Draw a frame that is not shown yet.
    fn draw(&mut self, frame: &Frame) -> Result<&mut Card> {
        for (id, change) in &frame.changes.set {
            if let ImageData::Color(image) = &change.image {
                let picture = (Arc::clone(image), change.options);
                self.pictures.insert(*id, picture);
            }
        }
        let card = match &mut self.card {
            Some(card) => {
                for (id, change) in &frame.changes.set {
                    card.change_picture(*id, change)?;
                }
                card
            }
            // A new card gets all that egui has, this frame's changes among it.
            none => {
                let mut card = Card::open(self.window)?;
                let text = frame.ctx.fonts(|fonts| fonts.image());
                let text = ImageDelta::full(text, TextureOptions::default());
                card.change_picture(TextureId::default(), &text)?;
                for (id, (image, options)) in &self.pictures {
                    let picture = ImageDelta::full(Arc::clone(image), *options);
                    card.change_picture(*id, &picture)?;
                }
                none.insert(card)
            }
        };
        if !frame.size.contains(&0) {
            let meshes: Vec<(Rect, &Mesh)> = frame
                .parts
                .iter()
                .filter_map(|part| match &part.primitive {
                    Primitive::Mesh(mesh) => Some((part.clip_rect, mesh)),
                    Primitive::Callback(_) => None,
                })
                .collect();
            card.draw(frame.size, frame.scale, &meshes)?;
        }
        Ok(card)
    }
}

/// The pixels of a part of the window that may be drawn on: left, top, right and bottom.
pub fn pixels(clip: Rect, scale: f32, [width, height]: [u32; 2]) -> [i32; 4] {
    let whole = |place: f32, most: u32| (place * scale).round().clamp(0.0, most as f32) as i32;
    [
        whole(clip.min.x, width),
        whole(clip.min.y, height),
        whole(clip.max.x, width),
        whole(clip.max.y, height),
    ]
}

/// The colours of a picture, row by row and as many as its size says. The card reads that many.
pub fn colours(image: &ImageData) -> Cow<'_, [Color32]> {
    let colours = match image {
        ImageData::Color(image) => Cow::from(&image.pixels),
        ImageData::Font(image) => image.srgba_pixels(None).collect(),
    };
    assert_eq!(colours.len(), image.width() * image.height());
    colours
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::card::{TEST_SIZE as SIZE, test_window};
    use egui::{Pos2, Stroke, pos2, vec2};

    const SCALE: f32 = 2.0;

    struct Shown {
        ctx: egui::Context,
        painter: Painter,
    }

    impl Shown {
        fn new() -> Self {
            Self {
                ctx: egui::Context::default(),
                painter: Painter::new(test_window()),
            }
        }

        /// The pixels of a frame, as red, green and blue.
        fn frame(&mut self, content: impl Fn(&egui::Painter)) -> Vec<[u8; 3]> {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(100.0, 50.0))),
                ..Default::default()
            };
            self.ctx.set_pixels_per_point(SCALE);
            let output = self.ctx.run(input, |ctx| content(&ctx.debug_painter()));
            let parts = self.ctx.tessellate(output.shapes, SCALE);
            let frame = Frame {
                ctx: &self.ctx,
                size: SIZE,
                scale: SCALE,
                parts: &parts,
                changes: &output.textures_delta,
            };
            self.painter.draw(&frame).unwrap().pixels()
        }
    }

    fn at(pixels: &[[u8; 3]], x: usize, y: usize) -> [u8; 3] {
        pixels[y * SIZE[0] as usize + x]
    }

    #[test]
    fn colours_pictures_and_clips_come_out_right() {
        let mut shown = Shown::new();
        let two = ColorImage {
            size: [2, 1],
            pixels: vec![Color32::RED, Color32::BLUE],
        };
        let picture = shown.ctx.load_texture("two", two, TextureOptions::NEAREST);
        let pixels = shown.frame(|painter| {
            let square = |x: f32| Rect::from_min_size(pos2(x, 10.0), vec2(20.0, 20.0));
            let green = Color32::from_rgb(10, 200, 30);
            // Only the left half of the first square may be drawn on.
            let half = Rect::from_min_max(pos2(0.0, 0.0), pos2(20.0, 50.0));
            painter
                .with_clip_rect(half)
                .rect_filled(square(10.0), 0.0, green);
            painter.rect_filled(square(40.0), 0.0, green);
            painter.rect_filled(square(40.0), 0.0, Color32::from_black_alpha(128));
            let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(picture.id(), square(70.0), whole, Color32::WHITE);
        });
        assert_eq!(at(&pixels, 30, 40), [10, 200, 30]);
        assert_eq!(at(&pixels, 39, 40), [10, 200, 30]);
        assert_eq!(at(&pixels, 40, 40), [0, 0, 0]);
        assert_eq!(at(&pixels, 30, 10), [0, 0, 0]);
        // Exactly it is 4.98, 99.6 and 14.9, which each card may round its own way.
        let half = at(&pixels, 100, 40);
        let near = |(found, exact): (u8, f32)| (f32::from(found) - exact).abs() < 1.0;
        assert!(
            half.into_iter().zip([4.98, 99.6, 14.94]).all(near),
            "{half:?}"
        );
        assert_eq!(at(&pixels, 145, 40), [255, 0, 0]);
        assert_eq!(at(&pixels, 175, 40), [0, 0, 255]);
    }

    #[test]
    fn a_lost_card_is_replaced_with_all_that_was_on_it() {
        let mut shown = Shown::new();
        let image = ColorImage::new([4, 4], Color32::GOLD);
        let picture = shown
            .ctx
            .load_texture("gold", image, TextureOptions::LINEAR);
        let content = |painter: &egui::Painter| {
            let font = egui::FontId::monospace(16.0);
            let middle = egui::Align2::LEFT_CENTER;
            painter.text(pos2(5.0, 25.0), middle, "SIE", font, Color32::WHITE);
            let place = Rect::from_min_size(pos2(60.0, 10.0), vec2(30.0, 30.0));
            let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(picture.id(), place, whole, Color32::WHITE);
            painter.line_segment(
                [pos2(0.0, 5.0), pos2(99.0, 5.0)],
                Stroke::new(2.0_f32, Color32::RED),
            );
        };
        let before = shown.frame(content);
        // Drawn again without any changes, and then on a new card.
        assert!(shown.frame(content) == before);
        shown.painter.card = None;
        assert!(shown.frame(content) == before);
        assert_eq!(at(&before, 150, 50), [255, 215, 0]);
        let white = before.iter().filter(|pixel| **pixel == [255; 3]).count();
        assert!(white > 50, "{white}");
    }
}
