// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Draws the window with Direct3D 11. The interface comes as triangles with a colour and a
//! picture, which is all that is needed here. The two buffers for them are used again for every
//! frame: Intel's driver keeps some memory for each buffer that is made, also after the buffer is
//! gone, so a buffer for each frame made an open window grow without end.
mod declared;

use crate::desktop::painter::pixels;
use crate::platform::win32::{Base, Object, check};
use declared::*;
use egui::{
    Color32, Rect, TextureFilter, TextureId, TextureOptions, TextureWrapMode,
    epaint::{ImageData, ImageDelta, Mesh, Vertex},
};
use std::collections::HashMap;
use std::io::Result;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, RECT};

/// The longest side of a picture that every graphics card of the last fifteen years takes.
pub const LARGEST: usize = 8192;

/// The graphics card with everything SIECode has on it.
pub struct Card {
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
    pub fn open(window: HWND) -> Result<Self> {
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

    pub fn forget_picture(&mut self, id: TextureId) {
        self.pictures.remove(&id);
    }

    /// Put a picture on the card, or a part of one that is there.
    pub fn change_picture(&mut self, id: TextureId, change: &ImageDelta) -> Result<()> {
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

    pub fn draw(&mut self, size: [u32; 2], scale: f32, meshes: &[(Rect, &Mesh)]) -> Result<()> {
        if self.target.is_none() || self.size != size {
            self.resize(size)?;
        }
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
            let [left, top, right, bottom] = pixels(*clip, scale, size);
            let clip = RECT {
                left,
                top,
                right,
                bottom,
            };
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
    pub fn present(&self) -> Result<bool> {
        let presented = unsafe { (self.chain.table().present)(self.chain.0, 1, 0) };
        check(presented)?;
        Ok(presented != OCCLUDED)
    }

    /// Bring what the card has drawn to the processor, as red, green and blue.
    #[cfg(test)]
    pub fn pixels(&self) -> Vec<[u8; 3]> {
        const STAGING: u32 = 3;
        const READ: u32 = 0x2_0000;
        let [width, height] = self.size;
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
        let (device, context) = (self.device.table(), self.context.table());
        let copy = Object::<Base>::from(|place| unsafe {
            (device.create_texture)(self.device.0, &wanted, null(), place)
        })
        .unwrap();
        let frame = Object::<Base>::from(|place| unsafe {
            (self.chain.table().get_buffer)(self.chain.0, 0, &TEXTURE, place)
        })
        .unwrap();
        let mut mapped = Mapped::default();
        let mut pixels = Vec::new();
        unsafe {
            (context.copy_resource)(self.context.0, copy.0, frame.0);
            check((context.map)(self.context.0, copy.0, 0, 1, 0, &mut mapped)).unwrap();
            for row in 0..height as usize {
                let row = mapped.data.cast::<u8>().add(row * mapped.row as usize);
                let row = std::slice::from_raw_parts(row, width as usize * 4);
                pixels.extend(row.chunks(4).map(|pixel| [pixel[2], pixel[1], pixel[0]]));
            }
            (context.unmap)(self.context.0, copy.0, 0);
        }
        pixels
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
pub const TEST_SIZE: [u32; 2] = [200, 100];

/// A window for the tests, which is never shown. Windows destroys it when the test's thread ends.
#[cfg(test)]
pub fn test_window() -> HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_TOOLWINDOW};
    let class = crate::platform::win32::wide("STATIC");
    let (class, title, none) = (class.as_ptr(), null(), null_mut());
    let [width, height] = TEST_SIZE.map(|side| side as i32);
    let style = WS_EX_TOOLWINDOW;
    // The class exists in every process.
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
    window
}
