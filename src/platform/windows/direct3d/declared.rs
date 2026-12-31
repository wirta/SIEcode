// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What SIECode uses of Direct3D 11, as it is in Microsoft's `d3d11.h` and `dxgi.h`, since
//! `windows-sys` does not describe it.
use crate::platform::win32::{Base, This};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::core::{GUID, HRESULT};

pub const HARDWARE: i32 = 1;
pub const SOFTWARE: i32 = 5;
pub const SINGLE_THREADED: u32 = 1;
pub const SDK_VERSION: u32 = 7;
pub const NO_ALT_ENTER: u32 = 2;
pub const RENDER_TARGET_OUTPUT: u32 = 0x20;
pub const FLIP_DISCARD: u32 = 4;
/// Nobody sees the window. This is no failure.
pub const OCCLUDED: HRESULT = 0x087A_0001;

pub const FLOAT2: u32 = 16;
pub const RGBA8: u32 = 28;
pub const INDEX_U32: u32 = 42;
pub const BGRA8: u32 = 87;

pub const USAGE_DEFAULT: u32 = 0;
pub const USAGE_DYNAMIC: u32 = 2;
pub const VERTICES: u32 = 1;
pub const INDICES: u32 = 2;
pub const CONSTANTS: u32 = 4;
pub const SHADER_RESOURCE: u32 = 8;
/// The processor writes into it.
pub const WRITE: u32 = 0x1_0000;
pub const WRITE_DISCARD: u32 = 4;

pub const TRIANGLES: u32 = 4;
pub const FILL_SOLID: u32 = 3;
pub const CULL_NONE: u32 = 1;
pub const COMPARE_NEVER: u32 = 1;
pub const BLEND_ONE: u32 = 2;
pub const BLEND_REST_OF_SOURCE: u32 = 6;
pub const BLEND_REST_OF_UNDER: u32 = 8;
pub const BLEND_ADD: u32 = 1;

/// `DXGI_SWAP_CHAIN_DESC`.
#[repr(C)]
pub struct ChainDesc {
    pub width: u32,
    pub height: u32,
    pub refresh: [u32; 2],
    pub format: u32,
    pub scanlines: u32,
    pub scaling: u32,
    pub samples: u32,
    pub quality: u32,
    pub usage: u32,
    pub buffers: u32,
    pub window: HWND,
    pub windowed: i32,
    pub effect: u32,
    pub flags: u32,
}

impl Default for ChainDesc {
    fn default() -> Self {
        // Numbers and a handle, for all of which zero is a value.
        unsafe { std::mem::zeroed() }
    }
}

/// `D3D11_BUFFER_DESC`.
#[repr(C)]
pub struct BufferDesc {
    pub bytes: u32,
    pub usage: u32,
    pub bind: u32,
    pub access: u32,
    pub misc: u32,
    pub stride: u32,
}

/// `D3D11_TEXTURE2D_DESC`.
#[repr(C)]
pub struct TextureDesc {
    pub width: u32,
    pub height: u32,
    pub levels: u32,
    pub count: u32,
    pub format: u32,
    pub samples: u32,
    pub quality: u32,
    pub usage: u32,
    pub bind: u32,
    pub access: u32,
    pub misc: u32,
}

/// `D3D11_SUBRESOURCE_DATA`.
#[repr(C)]
pub struct Content {
    pub data: *const c_void,
    pub row: u32,
    pub slice: u32,
}

/// `D3D11_MAPPED_SUBRESOURCE`.
#[repr(C)]
pub struct Mapped {
    pub data: *mut c_void,
    pub row: u32,
    pub slice: u32,
}

impl Default for Mapped {
    fn default() -> Self {
        Self {
            data: null_mut(),
            row: 0,
            slice: 0,
        }
    }
}

/// `D3D11_BOX`.
#[repr(C)]
pub struct Block {
    pub left: u32,
    pub top: u32,
    pub front: u32,
    pub right: u32,
    pub bottom: u32,
    pub back: u32,
}

/// `D3D11_VIEWPORT`.
#[repr(C)]
pub struct Viewport {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub nearest: f32,
    pub farthest: f32,
}

/// `D3D11_INPUT_ELEMENT_DESC`.
#[repr(C)]
pub struct InputPart {
    pub name: *const u8,
    pub index: u32,
    pub format: u32,
    pub slot: u32,
    pub offset: u32,
    pub class: u32,
    pub step: u32,
}

/// `D3D11_RENDER_TARGET_BLEND_DESC`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TargetBlend {
    pub enabled: i32,
    pub source: u32,
    pub under: u32,
    pub operation: u32,
    pub source_alpha: u32,
    pub under_alpha: u32,
    pub operation_alpha: u32,
    pub written: u8,
}

/// `D3D11_BLEND_DESC`.
#[repr(C)]
pub struct BlendDesc {
    pub alpha_to_coverage: i32,
    pub independent: i32,
    pub targets: [TargetBlend; 8],
}

/// `D3D11_RASTERIZER_DESC`.
#[repr(C)]
#[derive(Default)]
pub struct RasterizerDesc {
    pub fill: u32,
    pub cull: u32,
    pub counter_clockwise: i32,
    pub bias: i32,
    pub bias_clamp: f32,
    pub bias_slope: f32,
    pub depth_clip: i32,
    pub scissor: i32,
    pub multisample: i32,
    pub smooth_lines: i32,
}

/// `D3D11_SAMPLER_DESC`.
#[repr(C)]
pub struct SamplerDesc {
    pub filter: u32,
    pub outside: [u32; 3],
    pub bias: f32,
    pub anisotropy: u32,
    pub comparison: u32,
    pub border: [f32; 4],
    pub lowest: f32,
    pub highest: f32,
}

/// `IDXGIDevice1`, `IDXGIFactory` and `ID3D11Texture2D`.
pub const TIMING: GUID = GUID::from_u128(0x77db970f_6276_48ba_ba28_070143b4392c);
pub const FACTORY: GUID = GUID::from_u128(0x7b7166ec_21c7_44ae_b21a_c9ae321ae369);
pub const TEXTURE: GUID = GUID::from_u128(0x6f15aaf2_d208_4e89_9ab4_489535d34f9c);

pub type Create<T> = unsafe extern "system" fn(This, *const T, *mut This) -> HRESULT;
pub type CreateShader =
    unsafe extern "system" fn(This, *const u8, usize, This, *mut This) -> HRESULT;
pub type CreateView = unsafe extern "system" fn(This, This, *const c_void, *mut This) -> HRESULT;
pub type SetSlots = unsafe extern "system" fn(This, u32, u32, *const This);
pub type SetShader = unsafe extern "system" fn(This, This, *const This, u32);

/// `ID3D11Device`.
#[repr(C)]
pub struct Device {
    pub base: Base,
    pub create_buffer:
        unsafe extern "system" fn(This, *const BufferDesc, *const Content, *mut This) -> HRESULT,
    skipped_1: usize,
    pub create_texture:
        unsafe extern "system" fn(This, *const TextureDesc, *const Content, *mut This) -> HRESULT,
    skipped_2: usize,
    pub create_shader_resource_view: CreateView,
    skipped_3: usize,
    pub create_render_target_view: CreateView,
    skipped_4: usize,
    pub create_input_layout: unsafe extern "system" fn(
        This,
        *const InputPart,
        u32,
        *const u8,
        usize,
        *mut This,
    ) -> HRESULT,
    pub create_vertex_shader: CreateShader,
    skipped_5: [usize; 2],
    pub create_pixel_shader: CreateShader,
    skipped_6: [usize; 4],
    pub create_blend_state: Create<BlendDesc>,
    skipped_7: usize,
    pub create_rasterizer_state: Create<RasterizerDesc>,
    pub create_sampler_state: Create<SamplerDesc>,
}

/// `ID3D11DeviceContext`.
#[repr(C)]
pub struct Context {
    pub base: Base,
    skipped_1: [usize; 4],
    pub set_vertex_constants: SetSlots,
    pub set_pixel_shader_resources: SetSlots,
    pub set_pixel_shader: SetShader,
    pub set_pixel_samplers: SetSlots,
    pub set_vertex_shader: SetShader,
    pub draw_indexed: unsafe extern "system" fn(This, u32, u32, i32),
    skipped_2: usize,
    pub map: unsafe extern "system" fn(This, This, u32, u32, u32, *mut Mapped) -> HRESULT,
    pub unmap: unsafe extern "system" fn(This, This, u32),
    skipped_3: usize,
    pub set_input_layout: unsafe extern "system" fn(This, This),
    pub set_vertex_buffers:
        unsafe extern "system" fn(This, u32, u32, *const This, *const u32, *const u32),
    pub set_index_buffer: unsafe extern "system" fn(This, This, u32, u32),
    skipped_4: [usize; 4],
    pub set_topology: unsafe extern "system" fn(This, u32),
    skipped_5: [usize; 8],
    pub set_render_targets: unsafe extern "system" fn(This, u32, *const This, This),
    skipped_6: usize,
    pub set_blend_state: unsafe extern "system" fn(This, This, *const f32, u32),
    skipped_7: [usize; 7],
    pub set_rasterizer_state: unsafe extern "system" fn(This, This),
    pub set_viewports: unsafe extern "system" fn(This, u32, *const Viewport),
    pub set_scissor_rects: unsafe extern "system" fn(This, u32, *const RECT),
    skipped_8: usize,
    /// Only the tests look at what was drawn.
    pub copy_resource: unsafe extern "system" fn(This, This, This),
    pub update_subresource:
        unsafe extern "system" fn(This, This, u32, *const Block, *const c_void, u32, u32),
    skipped_9: usize,
    pub clear_render_target_view: unsafe extern "system" fn(This, This, &[f32; 4]),
}

/// `IDXGISwapChain`.
#[repr(C)]
pub struct Chain {
    pub base: Base,
    skipped_1: [usize; 3],
    pub get_parent: unsafe extern "system" fn(This, *const GUID, *mut This) -> HRESULT,
    skipped_2: usize,
    pub present: unsafe extern "system" fn(This, u32, u32) -> HRESULT,
    pub get_buffer: unsafe extern "system" fn(This, u32, *const GUID, *mut This) -> HRESULT,
    skipped_3: [usize; 3],
    pub resize_buffers: unsafe extern "system" fn(This, u32, u32, u32, u32, u32) -> HRESULT,
}

/// `IDXGIFactory`.
#[repr(C)]
pub struct Factory {
    pub base: Base,
    skipped: [usize; 5],
    pub make_window_association: unsafe extern "system" fn(This, HWND, u32) -> HRESULT,
}

/// `IDXGIDevice1`.
#[repr(C)]
pub struct Timing {
    pub base: Base,
    skipped: [usize; 9],
    pub set_maximum_frame_latency: unsafe extern "system" fn(This, u32) -> HRESULT,
}

#[link(name = "d3d11", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn D3D11CreateDeviceAndSwapChain(
        adapter: This,
        driver: i32,
        software: *mut c_void,
        flags: u32,
        levels: *const i32,
        level_count: u32,
        sdk: u32,
        wanted: *const ChainDesc,
        chain: *mut This,
        device: *mut This,
        level: *mut i32,
        context: *mut This,
    ) -> HRESULT;
}
