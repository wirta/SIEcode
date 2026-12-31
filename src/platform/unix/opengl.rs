// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Draws the window with OpenGL ES 3.0, which every graphics card of the last ten years has, and
//! Mesa's renderer on the processor too. Its library is looked for when a window opens, so the
//! command line works on a computer without one. `LIBGL_ALWAYS_SOFTWARE=1` asks Mesa to draw on
//! the processor.
use super::window::Handle;
use crate::desktop::painter::pixels;
use egui::{
    Color32, Rect, TextureFilter, TextureId, TextureWrapMode,
    epaint::{ImageData, ImageDelta, Mesh, Vertex},
};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::io::{Error, Result};
use std::mem::offset_of;
use std::ptr::{null, null_mut};

/// The longest side of a picture that every graphics card of the last ten years takes.
pub const LARGEST: usize = 8192;

/// A table of functions that are found by their names when the program runs.
macro_rules! functions {
    ($table:ident { $($name:ident = $symbol:literal ($($given:ty),*) $(-> $back:ty)?;)* }) => {
        struct $table {
            $($name: unsafe extern "C" fn($($given),*) $(-> $back)?,)*
        }

        impl $table {
            /// `find` returns the address of a function, or null.
            fn load(find: impl Fn(&CStr) -> *mut c_void) -> Result<Self> {
                Ok(Self {
                    $($name: {
                        let found = find($symbol);
                        if found.is_null() {
                            return Err(failure(&format!("{:?} is missing", $symbol)));
                        }
                        // SAFETY: the library declares the function of this name so.
                        unsafe {
                            std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn($($given),*) $(-> $back)?,
                            >(found)
                        }
                    },)*
                })
            }
        }
    };
}

/// A display, a context, a surface or a configuration of EGL's.
type Object = *mut c_void;

functions!(Egl {
    display = c"eglGetPlatformDisplay" (c_uint, *mut c_void, *const isize) -> Object;
    initialize = c"eglInitialize" (Object, *mut c_int, *mut c_int) -> c_uint;
    bind_api = c"eglBindAPI" (c_uint) -> c_uint;
    choose = c"eglChooseConfig" (Object, *const c_int, *mut Object, c_int, *mut c_int) -> c_uint;
    attribute = c"eglGetConfigAttrib" (Object, Object, c_int, *mut c_int) -> c_uint;
    create_context = c"eglCreateContext" (Object, Object, Object, *const c_int) -> Object;
    destroy_context = c"eglDestroyContext" (Object, Object) -> c_uint;
    window_surface = c"eglCreateWindowSurface" (Object, Object, usize, *const c_int) -> Object;
    memory_surface = c"eglCreatePbufferSurface" (Object, Object, *const c_int) -> Object;
    destroy_surface = c"eglDestroySurface" (Object, Object) -> c_uint;
    make_current = c"eglMakeCurrent" (Object, Object, Object, Object) -> c_uint;
    swap_interval = c"eglSwapInterval" (Object, c_int) -> c_uint;
    swap_buffers = c"eglSwapBuffers" (Object, Object) -> c_uint;
    error = c"eglGetError" () -> c_int;
    function = c"eglGetProcAddress" (*const c_char) -> *mut c_void;
});

functions!(Gl {
    create_shader = c"glCreateShader" (c_uint) -> c_uint;
    shader_source = c"glShaderSource" (c_uint, c_int, *const *const c_char, *const c_int);
    compile_shader = c"glCompileShader" (c_uint);
    create_program = c"glCreateProgram" () -> c_uint;
    attach_shader = c"glAttachShader" (c_uint, c_uint);
    link_program = c"glLinkProgram" (c_uint);
    program_number = c"glGetProgramiv" (c_uint, c_uint, *mut c_int);
    use_program = c"glUseProgram" (c_uint);
    uniform_place = c"glGetUniformLocation" (c_uint, *const c_char) -> c_int;
    set_uniform = c"glUniform2f" (c_int, f32, f32);
    make_buffers = c"glGenBuffers" (c_int, *mut c_uint);
    bind_buffer = c"glBindBuffer" (c_uint, c_uint);
    buffer_data = c"glBufferData" (c_uint, isize, *const c_void, c_uint);
    buffer_part = c"glBufferSubData" (c_uint, isize, isize, *const c_void);
    attribute = c"glVertexAttribPointer" (c_uint, c_int, c_uint, u8, c_int, *const c_void);
    enable_attribute = c"glEnableVertexAttribArray" (c_uint);
    make_textures = c"glGenTextures" (c_int, *mut c_uint);
    delete_textures = c"glDeleteTextures" (c_int, *const c_uint);
    bind_texture = c"glBindTexture" (c_uint, c_uint);
    texture_option = c"glTexParameteri" (c_uint, c_uint, c_int);
    texture = c"glTexImage2D"
        (c_uint, c_int, c_int, c_int, c_int, c_int, c_uint, c_uint, *const c_void);
    texture_part = c"glTexSubImage2D"
        (c_uint, c_int, c_int, c_int, c_int, c_int, c_uint, c_uint, *const c_void);
    enable = c"glEnable" (c_uint);
    disable = c"glDisable" (c_uint);
    blend = c"glBlendFuncSeparate" (c_uint, c_uint, c_uint, c_uint);
    viewport = c"glViewport" (c_int, c_int, c_int, c_int);
    scissor = c"glScissor" (c_int, c_int, c_int, c_int);
    clear_color = c"glClearColor" (f32, f32, f32, f32);
    clear = c"glClear" (c_uint);
    draw = c"glDrawElements" (c_uint, c_int, c_uint, *const c_void);
    error = c"glGetError" () -> c_uint;
});

// EGL's numbers.
const PLATFORM_X11: c_uint = 0x31D5;
const PLATFORM_NONE: c_uint = 0x31DD;
const OPENGL_ES: c_uint = 0x30A0;
const NONE: c_int = 0x3038;
const VISUAL: c_int = 0x302E;
const VERSION_3: [c_int; 3] = [0x3098, 3, NONE];

// OpenGL's numbers.
const VERTICES: c_uint = 0x8892;
const INDICES: c_uint = 0x8893;
const STREAM: c_uint = 0x88E0;
const TEXTURE: c_uint = 0x0DE1;
const RGBA: c_uint = 0x1908;
const BYTE: c_uint = 0x1401;
const UINT: c_uint = 0x1405;
const FLOAT: c_uint = 0x1406;
const TRIANGLES: c_uint = 4;
const BLEND: c_uint = 0x0BE2;
const DITHER: c_uint = 0x0BD0;
const SCISSOR: c_uint = 0x0C11;
const COLOR: c_uint = 0x4000;
const LINKED: c_uint = 0x8B82;

/// The window's triangles: a colour times a picture, as in `direct3d.hlsl`. A place in the window
/// is multiplied by `to_clip`: from 0 at the left and the top to 2.
const CORNER: &CStr = c"#version 300 es
uniform vec2 to_clip;
layout(location = 0) in vec2 place;
layout(location = 1) in vec2 at;
layout(location = 2) in vec4 color;
out vec2 picture_at;
out vec4 tint;
void main() {
    gl_Position = vec4(place.x * to_clip.x - 1.0, 1.0 - place.y * to_clip.y, 0.0, 1.0);
    picture_at = at;
    tint = color;
}";
const PIXEL: &CStr = c"#version 300 es
precision highp float;
uniform sampler2D picture;
in vec2 picture_at;
in vec4 tint;
out vec4 color;
void main() {
    color = tint * texture(picture, picture_at);
}";

fn failure(what: &str) -> Error {
    Error::other(format!("OpenGL: {what}"))
}

/// The graphics card with everything SIECode has on it. It belongs to one thread.
pub struct Card {
    /// All that OpenGL made goes with its context.
    surface: Surface,
    gl: Gl,
    to_clip: c_int,
    vertices: Buffer,
    indices: Buffer,
    pictures: HashMap<TextureId, c_uint>,
}

/// Memory that is written anew for each frame. It only grows.
struct Buffer {
    memory: c_uint,
    room: usize,
    kind: c_uint,
}

/// Where the card draws: the window, or memory in the tests.
struct Surface {
    egl: Egl,
    display: Object,
    context: Object,
    surface: Object,
}

impl Drop for Surface {
    fn drop(&mut self) {
        // The display stays: another window may use it, and winit closes it.
        unsafe {
            (self.egl.make_current)(self.display, null_mut(), null_mut(), null_mut());
            (self.egl.destroy_surface)(self.display, self.surface);
            (self.egl.destroy_context)(self.display, self.context);
        }
    }
}

impl Surface {
    fn open(window: Handle) -> Result<Self> {
        // SAFETY: the library runs only its own start-up code, and stays until SIECode ends.
        let library = unsafe { libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_NOW) };
        if library.is_null() {
            return Err(failure("libEGL.so.1 is not installed"));
        }
        let egl = Egl::load(|name| unsafe { libc::dlsym(library, name.as_ptr()) })?;
        let failed = |what: &str| {
            let code = unsafe { (egl.error)() };
            failure(&format!("{what} (EGL error {code:#x})"))
        };
        unsafe {
            let display = match window.display.is_null() {
                false => (egl.display)(PLATFORM_X11, window.display, null()),
                true => (egl.display)(PLATFORM_NONE, null_mut(), null()),
            };
            if display.is_null()
                || (egl.initialize)(display, null_mut(), null_mut()) == 0
                || (egl.bind_api)(OPENGL_ES) == 0
            {
                return Err(failed("the screen can't be used"));
            }
            // Eight bits for each colour, for a window or for memory, with OpenGL ES 3.
            let target = if window.display.is_null() { 1 } else { 4 };
            let wanted = [
                0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3033, target, 0x3040, 0x40, NONE,
            ];
            let mut configs = [null_mut(); 256];
            let mut count = 0;
            let (place, room) = (configs.as_mut_ptr(), configs.len() as c_int);
            if (egl.choose)(display, wanted.as_ptr(), place, room, &mut count) == 0 {
                return Err(failed("no way to draw was found"));
            }
            // The window has a kind of its own already, and only the same kind can be drawn.
            let config = configs[..count as usize].iter().copied().find(|config| {
                let mut visual = 0;
                (egl.attribute)(display, *config, VISUAL, &mut visual);
                window.display.is_null() || visual as u64 == window.visual
            });
            let config = config.ok_or_else(|| failure("the window's kind can't be drawn"))?;
            let context = (egl.create_context)(display, config, null_mut(), VERSION_3.as_ptr());
            if context.is_null() {
                return Err(failed("version ES 3.0 is missing"));
            }
            let surface = if window.display.is_null() {
                let [width, height] = window.size.map(|side| side as c_int);
                let size = [0x3057, width, 0x3056, height, NONE];
                (egl.memory_surface)(display, config, size.as_ptr())
            } else {
                (egl.window_surface)(display, config, window.window as usize, null())
            };
            // From here on it is let go of also when something fails.
            let made = Self {
                egl,
                display,
                context,
                surface,
            };
            let egl = &made.egl;
            if surface.is_null() || (egl.make_current)(display, surface, surface, context) == 0 {
                let code = (egl.error)();
                return Err(failure(&format!(
                    "the window can't be drawn (EGL error {code:#x})"
                )));
            }
            // A frame waits for the screen, so an animation draws no more than can be seen.
            (egl.swap_interval)(display, 1);
            Ok(made)
        }
    }
}

impl Card {
    pub fn open(window: Handle) -> Result<Self> {
        let surface = Surface::open(window)?;
        let gl = Gl::load(|name| unsafe { (surface.egl.function)(name.as_ptr()) })?;
        unsafe {
            let program = (gl.create_program)();
            for (kind, source) in [(0x8B31, CORNER), (0x8B30, PIXEL)] {
                let shader = (gl.create_shader)(kind);
                (gl.shader_source)(shader, 1, &source.as_ptr(), null());
                (gl.compile_shader)(shader);
                (gl.attach_shader)(program, shader);
            }
            (gl.link_program)(program);
            let mut linked = 0;
            (gl.program_number)(program, LINKED, &mut linked);
            if linked == 0 {
                return Err(failure("the shaders can't be compiled"));
            }
            // All that is drawn has the same program and the same buffers.
            (gl.use_program)(program);
            let to_clip = (gl.uniform_place)(program, c"to_clip".as_ptr());
            let mut buffers = [0; 2];
            (gl.make_buffers)(2, buffers.as_mut_ptr());
            let [vertices, indices] = buffers;
            let buffer = |memory, kind| Buffer {
                memory,
                room: 0,
                kind,
            };
            for index in 0..3 {
                (gl.enable_attribute)(index);
            }
            (gl.enable)(SCISSOR);
            (gl.enable)(BLEND);
            (gl.disable)(DITHER);
            // The colours have been multiplied by how much they cover.
            const ONE: c_uint = 1;
            const REST_OF_SOURCE: c_uint = 0x0303;
            const REST_OF_UNDER: c_uint = 0x0304;
            (gl.blend)(ONE, REST_OF_SOURCE, REST_OF_UNDER, ONE);
            (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            Ok(Self {
                surface,
                to_clip,
                vertices: buffer(vertices, VERTICES),
                indices: buffer(indices, INDICES),
                gl,
                pictures: HashMap::new(),
            })
        }
    }

    pub fn forget_picture(&mut self, id: TextureId) {
        if let Some(texture) = self.pictures.remove(&id) {
            unsafe { (self.gl.delete_textures)(1, &texture) };
        }
    }

    /// Put a picture on the card, or a part of one that is there.
    pub fn change_picture(&mut self, id: TextureId, change: &ImageDelta) -> Result<()> {
        let [width, height] = change.image.size().map(|side| side as c_int);
        let made: Vec<Color32>;
        let pixels = match &change.image {
            ImageData::Color(image) => &image.pixels,
            ImageData::Font(image) => {
                made = image.srgba_pixels(None).collect();
                &made
            }
        };
        assert_eq!(pixels.len(), width as usize * height as usize);
        let (gl, pixels) = (&self.gl, pixels.as_ptr().cast());
        if let Some([x, y]) = change.pos {
            if let Some(texture) = self.pictures.get(&id) {
                let (x, y) = (x as c_int, y as c_int);
                unsafe {
                    (gl.bind_texture)(TEXTURE, *texture);
                    (gl.texture_part)(TEXTURE, 0, x, y, width, height, RGBA, BYTE, pixels);
                }
            }
            return self.check();
        }
        let filter = |filter| match filter {
            TextureFilter::Nearest => 0x2600,
            TextureFilter::Linear => 0x2601,
        };
        let outside = match change.options.wrap_mode {
            TextureWrapMode::ClampToEdge => 0x812F,
            TextureWrapMode::Repeat => 0x2901,
            TextureWrapMode::MirroredRepeat => 0x8370,
        };
        let texture = *self.pictures.entry(id).or_insert_with(|| {
            let mut texture = 0;
            unsafe { (gl.make_textures)(1, &mut texture) };
            texture
        });
        unsafe {
            (gl.bind_texture)(TEXTURE, texture);
            for (option, value) in [
                (0x2800, filter(change.options.magnification)),
                (0x2801, filter(change.options.minification)),
                (0x2802, outside),
                (0x2803, outside),
            ] {
                (gl.texture_option)(TEXTURE, option, value);
            }
            let kept = RGBA as c_int;
            (gl.texture)(TEXTURE, 0, kept, width, height, 0, RGBA, BYTE, pixels);
        }
        self.check()
    }

    pub fn draw(&mut self, size: [u32; 2], scale: f32, meshes: &[(Rect, &Mesh)]) -> Result<()> {
        let gl = &self.gl;
        let vertices = meshes.iter().map(|(_, mesh)| &mesh.vertices[..]);
        self.vertices.fill(gl, vertices);
        let indices = meshes.iter().map(|(_, mesh)| &mesh.indices[..]);
        self.indices.fill(gl, indices);
        let [width, height] = size.map(|side| side as c_int);
        unsafe {
            (gl.viewport)(0, 0, width, height);
            (gl.scissor)(0, 0, width, height);
            (gl.clear)(COLOR);
            let to_clip = [width, height].map(|side| 2.0 * scale / side as f32);
            (gl.set_uniform)(self.to_clip, to_clip[0], to_clip[1]);
        }
        let (mut first_index, mut first_vertex) = (0, 0);
        for (clip, mesh) in meshes {
            let (index, vertex) = (first_index, first_vertex);
            first_index += size_of_val(&mesh.indices[..]);
            first_vertex += size_of_val(&mesh.vertices[..]);
            let [left, top, right, bottom] = pixels(*clip, scale, size);
            let Some(texture) = self.pictures.get(&mesh.texture_id) else {
                continue;
            };
            if left >= right || top >= bottom {
                continue;
            }
            // An offset in the buffer is given as if it was a pointer.
            let at = |offset: usize| (vertex + offset) as *const c_void;
            let row = size_of::<Vertex>() as c_int;
            unsafe {
                (gl.bind_texture)(TEXTURE, *texture);
                // The mesh counts its corners from its own first.
                (gl.attribute)(0, 2, FLOAT, 0, row, at(offset_of!(Vertex, pos)));
                (gl.attribute)(1, 2, FLOAT, 0, row, at(offset_of!(Vertex, uv)));
                (gl.attribute)(2, 4, BYTE, 1, row, at(offset_of!(Vertex, color)));
                // OpenGL counts the rows from the bottom.
                (gl.scissor)(left, height - bottom, right - left, bottom - top);
                let count = mesh.indices.len() as c_int;
                (gl.draw)(TRIANGLES, count, UINT, index as *const c_void);
            }
        }
        self.check()
    }

    /// The failure of an earlier call, if there was one.
    fn check(&self) -> Result<()> {
        match unsafe { (self.gl.error)() } {
            0 => Ok(()),
            code => Err(failure(&format!("error {code:#x}"))),
        }
    }

    /// Show what was drawn once the screen is ready for it.
    pub fn present(&self) -> Result<bool> {
        let it = &self.surface;
        if unsafe { (it.egl.swap_buffers)(it.display, it.surface) } == 0 {
            let code = unsafe { (it.egl.error)() };
            return Err(failure(&format!("a frame was not shown ({code:#x})")));
        }
        Ok(true)
    }

    /// Bring what the card has drawn to the processor, as red, green and blue.
    #[cfg(test)]
    pub fn pixels(&self) -> Vec<[u8; 3]> {
        let [width, height] = TEST_SIZE.map(|side| side as usize);
        let mut bytes = vec![0u8; width * height * 4];
        let (across, down) = (width as c_int, height as c_int);
        let to = bytes.as_mut_ptr().cast();
        functions!(Reader {
            read = c"glReadPixels" (c_int, c_int, c_int, c_int, c_uint, c_uint, *mut c_void);
        });
        let find = self.surface.egl.function;
        let reader = Reader::load(|name| unsafe { find(name.as_ptr()) }).unwrap();
        unsafe { (reader.read)(0, 0, across, down, RGBA, BYTE, to) };
        self.check().unwrap();
        // The lowest row comes first.
        let rows = bytes.chunks(width * 4).rev();
        rows.flat_map(|row| row.chunks(4).map(|pixel| [pixel[0], pixel[1], pixel[2]]))
            .collect()
    }
}

impl Buffer {
    /// Write the parts one after another, in place of what the last frame had.
    fn fill<'a, T: 'a>(&mut self, gl: &Gl, parts: impl Iterator<Item = &'a [T]> + Clone) {
        let needed: usize = parts.clone().map(size_of_val).sum();
        self.room = self.room.max(needed.next_power_of_two());
        unsafe {
            (gl.bind_buffer)(self.kind, self.memory);
            // The card may still draw from the old content, and lets go of it by itself.
            (gl.buffer_data)(self.kind, self.room as isize, null(), STREAM);
            let mut at = 0;
            for part in parts {
                let bytes = size_of_val(part) as isize;
                (gl.buffer_part)(self.kind, at, bytes, part.as_ptr().cast());
                at += bytes;
            }
        }
    }
}

#[cfg(test)]
pub const TEST_SIZE: [u32; 2] = [200, 100];

/// Memory that the tests draw on, so they need no screen.
#[cfg(test)]
pub fn test_window() -> Handle {
    Handle {
        display: null_mut(),
        window: 0,
        visual: 0,
        size: TEST_SIZE,
    }
}
