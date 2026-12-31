// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Draws the window with Direct3D 11. The interface comes as triangles with a colour and a
//! picture, which is all that is needed here. The two buffers for them are used again for every
//! frame: Intel's driver keeps some memory for each buffer that is made, also after the buffer is
//! gone, so a buffer for each frame made an open window grow without end.
mod declared;

use crate::platform::win32::{Base, Object, check};
use declared::*;
use egui::{
    self, Color32, ColorImage, Rect, TextureFilter, TextureId, TextureOptions, TextureWrapMode,
    TexturesDelta,
    epaint::{ClippedPrimitive, ImageData, ImageDelta, Mesh, Primitive, Vertex},
};
use std::collections::HashMap;
use std::io::Result;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{HWND, RECT};

/// The longest side of a picture that every graphics card of the last fifteen years takes.
pub const LARGEST: usize = 8192;

/// Draws one window.
pub struct Painter {
    window: HWND,
    /// None before the first frame, and after the card was lost.
    card: Option<Card>,
    /// The pictures that are shown, besides the text's, which egui keeps itself.
    pictures: HashMap<TextureId, (Arc<ColorImage>, TextureOptions)>,
}

impl Painter {
    pub fn new(window: HWND) -> Self {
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
            // Windows takes the card away when its driver is updated or got stuck. Everything
            // on it is gone then, so the frame is drawn again on a new one.
            self.card = None;
            shown = self.show(frame);
        }
        for id in &frame.changes.free {
            self.pictures.remove(id);
            if let Some(card) = &mut self.card {
                card.pictures.remove(id);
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
            card.draw(frame.size, frame.scale, frame.parts)?;
        }
        Ok(card)
    }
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

/// The graphics card with everything SIECode has on it.
struct Card {
    device: Object<Device>,
    context: Object<Context>,
    chain: Object<Chain>,
    /// Where the next frame is drawn, and its size in pixels.
    target: Option<Object<Base>>,
    size: [u32; 2],
    /// What the shader multiplies places by, as the card has it.
    to_clip: Object<Base>,
    vertices: Buffer,
    indices: Buffer,
    pictures: HashMap<TextureId, Picture>,
    samplers: HashMap<TextureOptions, Object<Base>>,
}

struct Picture {
    texture: Object<Base>,
    view: Object<Base>,
    options: TextureOptions,
}

/// Memory that is written anew for each frame. It only grows.
struct Buffer {
    memory: Object<Base>,
    room: usize,
    kind: u32,
}

impl Card {
    /// The card that shows the main screen, or without a working one Windows' own renderer on
    /// the processor. `SIECODE_RENDERER=software` asks for the latter.
    fn open(window: HWND) -> Result<Self> {
        if std::env::var("SIECODE_RENDERER").as_deref() == Ok("software") {
            return Self::start(window, SOFTWARE);
        }
        Self::start(window, HARDWARE).or_else(|_| Self::start(window, SOFTWARE))
    }

    fn start(window: HWND, driver: i32) -> Result<Self> {
        let wanted = ChainDesc {
            format: BGRA8,
            samples: 1,
            usage: RENDER_TARGET_OUTPUT,
            buffers: 2,
            window,
            windowed: 1,
            effect: FLIP_DISCARD,
            ..ChainDesc::default()
        };
        // Direct3D 11.0, 10.1 and 10.0.
        let levels = [0xB000, 0xA100, 0xA000];
        let (mut chain, mut device, mut context) = (null_mut(), null_mut(), null_mut());
        check(unsafe {
            D3D11CreateDeviceAndSwapChain(
                null_mut(),
                driver,
                null_mut(),
                SINGLE_THREADED,
                levels.as_ptr(),
                levels.len() as u32,
                SDK_VERSION,
                &wanted,
                &mut chain,
                &mut device,
                null_mut(),
                &mut context,
            )
        })?;
        let chain = Object::<Chain>::new(chain);
        let device = Object::<Device>::new(device);
        let context = Object::<Context>::new(context);
        // A frame waits for the one before it to be shown and for no others, so what the user
        // does is seen at once.
        let timing = Object::<Timing>::from(|place| unsafe {
            (device.table().base.query)(device.0, &TIMING, place)
        })?;
        check(unsafe { (timing.table().set_maximum_frame_latency)(timing.0, 1) })?;
        // Alt+Enter would take over the whole screen.
        let factory = Object::<Factory>::from(|place| unsafe {
            (chain.table().get_parent)(chain.0, &FACTORY, place)
        })?;
        check(unsafe {
            (factory.table().make_window_association)(factory.0, window, NO_ALT_ENTER)
        })?;

        let to_clip = device.buffer(16, USAGE_DEFAULT, CONSTANTS)?;
        device.prepare(&context, &to_clip)?;
        Ok(Self {
            vertices: Buffer::new(&device, VERTICES)?,
            indices: Buffer::new(&device, INDICES)?,
            device,
            context,
            chain,
            target: None,
            size: [0; 2],
            to_clip,
            pictures: HashMap::new(),
            samplers: HashMap::new(),
        })
    }

    /// Put a picture on the card, or a part of one that is there.
    fn change_picture(&mut self, id: TextureId, change: &ImageDelta) -> Result<()> {
        let [width, height] = change.image.size().map(|side| side as u32);
        let made: Vec<Color32>;
        let pixels = match &change.image {
            ImageData::Color(image) => &image.pixels,
            ImageData::Font(image) => {
                made = image.srgba_pixels(None).collect();
                &made
            }
        };
        assert_eq!(pixels.len(), width as usize * height as usize);
        let row = width * size_of::<Color32>() as u32;
        if let Some([x, y]) = change.pos {
            let Some(picture) = self.pictures.get(&id) else {
                return Ok(());
            };
            let (x, y) = (x as u32, y as u32);
            let place = Block {
                left: x,
                top: y,
                front: 0,
                right: x + width,
                bottom: y + height,
                back: 1,
            };
            let (texture, pixels) = (picture.texture.0, pixels.as_ptr().cast());
            let update = self.context.table().update_subresource;
            unsafe { update(self.context.0, texture, 0, &place, pixels, row, 0) };
            return Ok(());
        }
        let wanted = TextureDesc {
            width,
            height,
            levels: 1,
            count: 1,
            format: RGBA8,
            samples: 1,
            quality: 0,
            usage: USAGE_DEFAULT,
            bind: SHADER_RESOURCE,
            access: 0,
            misc: 0,
        };
        let content = Content {
            data: pixels.as_ptr().cast(),
            row,
            slice: 0,
        };
        let table = self.device.table();
        let texture = Object::<Base>::from(|place| unsafe {
            (table.create_texture)(self.device.0, &wanted, &content, place)
        })?;
        let view = Object::from(|place| unsafe {
            (table.create_shader_resource_view)(self.device.0, texture.0, null(), place)
        })?;
        let options = change.options;
        if !self.samplers.contains_key(&options) {
            let sampler = self.device.sampler(options)?;
            self.samplers.insert(options, sampler);
        }
        let picture = Picture {
            texture,
            view,
            options,
        };
        self.pictures.insert(id, picture);
        Ok(())
    }

    /// Make the frame as large as the window's content.
    fn resize(&mut self, size: [u32; 2]) -> Result<()> {
        let (context, chain) = (self.context.table(), self.chain.table());
        // The old frame is let go of everywhere before Windows makes the new one.
        self.target = None;
        unsafe {
            (context.set_render_targets)(self.context.0, 0, null(), null_mut());
            check((chain.resize_buffers)(
                self.chain.0,
                0,
                size[0],
                size[1],
                0,
                0,
            ))?;
        }
        let frame = Object::<Base>::from(|place| unsafe {
            (chain.get_buffer)(self.chain.0, 0, &TEXTURE, place)
        })?;
        self.target = Some(Object::from(|place| unsafe {
            let create = self.device.table().create_render_target_view;
            create(self.device.0, frame.0, null(), place)
        })?);
        self.size = size;
        Ok(())
    }

    fn draw(&mut self, size: [u32; 2], scale: f32, parts: &[ClippedPrimitive]) -> Result<()> {
        if self.target.is_none() || self.size != size {
            self.resize(size)?;
        }
        let meshes: Vec<(Rect, &Mesh)> = parts
            .iter()
            .filter_map(|part| match &part.primitive {
                Primitive::Mesh(mesh) => Some((part.clip_rect, mesh)),
                Primitive::Callback(_) => None,
            })
            .collect();
        let vertices = meshes.iter().map(|(_, mesh)| &mesh.vertices[..]);
        self.vertices.fill(&self.device, &self.context, vertices)?;
        let indices = meshes.iter().map(|(_, mesh)| &mesh.indices[..]);
        self.indices.fill(&self.device, &self.context, indices)?;

        let (context, this) = (self.context.table(), self.context.0);
        let [width, height] = size.map(|side| side as f32);
        let to_clip = [2.0 * scale / width, 2.0 * scale / height, 0.0, 0.0];
        let view = Viewport {
            left: 0.0,
            top: 0.0,
            width,
            height,
            nearest: 0.0,
            farthest: 1.0,
        };
        let stride = size_of::<Vertex>() as u32;
        let target = self.target.as_ref().map_or(null_mut(), |target| target.0);
        unsafe {
            (context.update_subresource)(
                this,
                self.to_clip.0,
                0,
                null(),
                to_clip.as_ptr().cast(),
                0,
                0,
            );
            (context.set_viewports)(this, 1, &view);
            (context.set_render_targets)(this, 1, &target, null_mut());
            (context.clear_render_target_view)(this, target, &[0.0, 0.0, 0.0, 1.0]);
            (context.set_vertex_buffers)(this, 0, 1, &self.vertices.memory.0, &stride, &0);
            (context.set_index_buffer)(this, self.indices.memory.0, INDEX_U32, 0);
        }
        let mut shown = None;
        let (mut first_index, mut first_vertex) = (0, 0);
        for (clip, mesh) in meshes {
            let count = mesh.indices.len() as u32;
            let (index, vertex) = (first_index, first_vertex);
            first_index += count;
            first_vertex += mesh.vertices.len() as i32;
            let clip = pixels(clip, scale, size);
            if clip.left >= clip.right || clip.top >= clip.bottom {
                continue;
            }
            if shown != Some(mesh.texture_id) {
                let Some(picture) = self.pictures.get(&mesh.texture_id) else {
                    continue;
                };
                let sampler = &self.samplers[&picture.options];
                unsafe {
                    (context.set_pixel_shader_resources)(this, 0, 1, &picture.view.0);
                    (context.set_pixel_samplers)(this, 0, 1, &sampler.0);
                }
                shown = Some(mesh.texture_id);
            }
            unsafe {
                (context.set_scissor_rects)(this, 1, &clip);
                (context.draw_indexed)(this, count, index, vertex);
            }
        }
        Ok(())
    }

    /// Show what was drawn once the screen is ready for it. False when nobody can see it.
    fn present(&self) -> Result<bool> {
        let presented = unsafe { (self.chain.table().present)(self.chain.0, 1, 0) };
        check(presented)?;
        Ok(presented != OCCLUDED)
    }
}

/// The pixels of a part of the window that may be drawn on.
fn pixels(clip: Rect, scale: f32, [width, height]: [u32; 2]) -> RECT {
    let whole = |place: f32, most: u32| (place * scale).round().clamp(0.0, most as f32) as i32;
    RECT {
        left: whole(clip.min.x, width),
        top: whole(clip.min.y, height),
        right: whole(clip.max.x, width),
        bottom: whole(clip.max.y, height),
    }
}

impl Buffer {
    fn new(device: &Object<Device>, kind: u32) -> Result<Self> {
        let room = 64 * 1024;
        Ok(Self {
            memory: device.buffer(room, USAGE_DYNAMIC, kind)?,
            room,
            kind,
        })
    }

    /// Write the parts one after another, over what the last frame had.
    fn fill<'a, T: Copy + 'a>(
        &mut self,
        device: &Object<Device>,
        context: &Object<Context>,
        parts: impl Iterator<Item = &'a [T]> + Clone,
    ) -> Result<()> {
        let needed: usize = parts.clone().map(size_of_val).sum();
        if needed > self.room {
            let room = needed.next_power_of_two();
            self.memory = device.buffer(room, USAGE_DYNAMIC, self.kind)?;
            self.room = room;
        }
        let mut mapped = Mapped::default();
        let (table, memory) = (context.table(), self.memory.0);
        check(unsafe { (table.map)(context.0, memory, 0, WRITE_DISCARD, 0, &mut mapped) })?;
        let mut to = mapped.data.cast::<T>();
        for part in parts {
            // The room was made above for all of the parts.
            unsafe {
                to.copy_from_nonoverlapping(part.as_ptr(), part.len());
                to = to.add(part.len());
            }
        }
        unsafe { (table.unmap)(context.0, memory, 0) };
        Ok(())
    }
}

impl Object<Device> {
    fn buffer(&self, bytes: usize, usage: u32, bind: u32) -> Result<Object<Base>> {
        let wanted = BufferDesc {
            bytes: bytes as u32,
            usage,
            bind,
            access: if usage == USAGE_DYNAMIC { WRITE } else { 0 },
            misc: 0,
            stride: 0,
        };
        Object::from(|place| unsafe {
            (self.table().create_buffer)(self.0, &wanted, null(), place)
        })
    }

    /// Set what is the same for everything that is drawn.
    fn prepare(&self, context: &Object<Context>, to_clip: &Object<Base>) -> Result<()> {
        const CORNER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/corner.dxbc"));
        const PIXEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pixel.dxbc"));
        let (table, this) = (self.table(), self.0);
        let corner = Object::<Base>::from(|place| unsafe {
            let create = table.create_vertex_shader;
            create(this, CORNER.as_ptr(), CORNER.len(), null_mut(), place)
        })?;
        let pixel = Object::<Base>::from(|place| unsafe {
            let create = table.create_pixel_shader;
            create(this, PIXEL.as_ptr(), PIXEL.len(), null_mut(), place)
        })?;
        // How `Vertex` is laid out.
        let part = |name: &'static std::ffi::CStr, format, offset: usize| InputPart {
            name: name.as_ptr().cast(),
            index: 0,
            format,
            slot: 0,
            offset: offset as u32,
            class: 0,
            step: 0,
        };
        let parts = [
            part(c"POSITION", FLOAT2, std::mem::offset_of!(Vertex, pos)),
            part(c"TEXCOORD", FLOAT2, std::mem::offset_of!(Vertex, uv)),
            part(c"COLOR", RGBA8, std::mem::offset_of!(Vertex, color)),
        ];
        let layout = Object::<Base>::from(|place| unsafe {
            let (create, count) = (table.create_input_layout, parts.len() as u32);
            create(
                this,
                parts.as_ptr(),
                count,
                CORNER.as_ptr(),
                CORNER.len(),
                place,
            )
        })?;
        // The colours have been multiplied by how much they cover.
        let over = TargetBlend {
            enabled: 1,
            source: BLEND_ONE,
            under: BLEND_REST_OF_SOURCE,
            operation: BLEND_ADD,
            source_alpha: BLEND_REST_OF_UNDER,
            under_alpha: BLEND_ONE,
            operation_alpha: BLEND_ADD,
            written: 0xF,
        };
        let blending = BlendDesc {
            alpha_to_coverage: 0,
            independent: 0,
            targets: [over; 8],
        };
        let blending = Object::<Base>::from(|place| unsafe {
            (table.create_blend_state)(this, &blending, place)
        })?;
        let filling = RasterizerDesc {
            fill: FILL_SOLID,
            cull: CULL_NONE,
            depth_clip: 1,
            scissor: 1,
            ..RasterizerDesc::default()
        };
        let filling = Object::<Base>::from(|place| unsafe {
            (table.create_rasterizer_state)(this, &filling, place)
        })?;
        // The context keeps what it is given.
        let (table, this) = (context.table(), context.0);
        unsafe {
            (table.set_vertex_shader)(this, corner.0, null(), 0);
            (table.set_pixel_shader)(this, pixel.0, null(), 0);
            (table.set_vertex_constants)(this, 0, 1, &to_clip.0);
            (table.set_input_layout)(this, layout.0);
            (table.set_topology)(this, TRIANGLES);
            (table.set_blend_state)(this, blending.0, null(), u32::MAX);
            (table.set_rasterizer_state)(this, filling.0);
        }
        Ok(())
    }

    fn sampler(&self, options: TextureOptions) -> Result<Object<Base>> {
        let linear = |filter, bit| match filter {
            TextureFilter::Linear => bit,
            TextureFilter::Nearest => 0,
        };
        let outside = match options.wrap_mode {
            TextureWrapMode::Repeat => 1,
            TextureWrapMode::MirroredRepeat => 2,
            TextureWrapMode::ClampToEdge => 3,
        };
        let wanted = SamplerDesc {
            filter: linear(options.minification, 0x10) | linear(options.magnification, 0x4),
            outside: [outside; 3],
            bias: 0.0,
            anisotropy: 1,
            comparison: COMPARE_NEVER,
            border: [0.0; 4],
            lowest: 0.0,
            highest: f32::MAX,
        };
        Object::from(|place| unsafe { (self.table().create_sampler_state)(self.0, &wanted, place) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, Stroke, pos2, vec2};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW,
    };

    const SIZE: [u32; 2] = [200, 100];
    const SCALE: f32 = 2.0;

    struct Shown {
        ctx: egui::Context,
        painter: Painter,
    }

    impl Shown {
        fn new() -> Self {
            let class = crate::platform::win32::wide("STATIC");
            let (class, title, none) = (class.as_ptr(), null(), null_mut());
            let [width, height] = SIZE.map(|side| side as i32);
            let style = WS_EX_TOOLWINDOW;
            // The class exists in every process. The window is never shown.
            let window = unsafe {
                CreateWindowExW(
                    style,
                    class,
                    title,
                    0,
                    0,
                    0,
                    width,
                    height,
                    none,
                    none,
                    none,
                    null(),
                )
            };
            assert!(!window.is_null());
            Self {
                ctx: egui::Context::default(),
                painter: Painter::new(window),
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
            pixels_of(self.painter.draw(&frame).unwrap())
        }
    }

    impl Drop for Shown {
        fn drop(&mut self) {
            self.painter.card = None;
            unsafe { DestroyWindow(self.painter.window) };
        }
    }

    /// Bring what the card has drawn to the processor.
    fn pixels_of(card: &Card) -> Vec<[u8; 3]> {
        const STAGING: u32 = 3;
        const READ: u32 = 0x2_0000;
        let [width, height] = card.size;
        let wanted = TextureDesc {
            width,
            height,
            levels: 1,
            count: 1,
            format: BGRA8,
            samples: 1,
            quality: 0,
            usage: STAGING,
            bind: 0,
            access: READ,
            misc: 0,
        };
        let (device, context) = (card.device.table(), card.context.table());
        let copy = Object::<Base>::from(|place| unsafe {
            (device.create_texture)(card.device.0, &wanted, null(), place)
        })
        .unwrap();
        let frame = Object::<Base>::from(|place| unsafe {
            (card.chain.table().get_buffer)(card.chain.0, 0, &TEXTURE, place)
        })
        .unwrap();
        let mut mapped = Mapped::default();
        let mut pixels = Vec::new();
        unsafe {
            (context.copy_resource)(card.context.0, copy.0, frame.0);
            check((context.map)(card.context.0, copy.0, 0, 1, 0, &mut mapped)).unwrap();
            for row in 0..height as usize {
                let row = mapped.data.cast::<u8>().add(row * mapped.row as usize);
                let row = std::slice::from_raw_parts(row, width as usize * 4);
                pixels.extend(row.chunks(4).map(|pixel| [pixel[2], pixel[1], pixel[0]]));
            }
            (context.unmap)(card.context.0, copy.0, 0);
        }
        pixels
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
        assert_eq!(at(&pixels, 100, 40), [5, 100, 15]);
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
