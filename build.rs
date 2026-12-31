// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use artwork::Drawing;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::{ExtendedColorType, ImageFormat, RgbaImage};
use std::{env, fs, io::Cursor, path::PathBuf, process::Command};

#[path = "src/artwork.rs"]
mod artwork;

/// What the graphics card does with the window's triangles.
const SHADERS: &str = "src/platform/windows/direct3d.hlsl";

/// The colour that the drawing is filled with.
const COLOUR: [u8; 3] = [0xFF, 0xDB, 0xC8];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=assets/siecode-mascot.svg");
    println!("cargo:rerun-if-changed=src/artwork.rs");
    println!("cargo:rerun-if-changed={SHADERS}");
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (name, model) in [("corner", "vs_4_0"), ("pixel", "ps_4_0")] {
        fs::write(out.join(format!("{name}.dxbc")), shader(name, model)?)?;
    }
    let svg = include_str!("assets/siecode-mascot.svg");
    let mascot = Drawing::read(svg).ok_or("the mascot's drawing can't be read")?;
    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let [r, g, b] = COLOUR;
        let covered = mascot.coverage(size as usize, size as usize);
        let pixels = covered.into_iter().flat_map(|part| [r, g, b, part]);
        let icon = RgbaImage::from_raw(size, size, pixels.collect()).unwrap();
        let mut png = Cursor::new(Vec::new());
        icon.write_to(&mut png, ImageFormat::Png)?;
        let png = png.into_inner();
        frames.push(IcoFrame::with_encoded(
            png,
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    IcoEncoder::new(fs::File::create(out.join("mascot.ico"))?).encode_images(&frames)?;
    fs::write(out.join("icon.rc"), "1 ICON \"mascot.ico\"\n")?;

    // MSVC links compiled resources directly. MinGW expects a COFF object.
    let (mut compiler, resource) = if env::var("CARGO_CFG_TARGET_ENV")? == "msvc" {
        let rc = find_msvc_tools::find_windows_sdk(env::consts::ARCH)
            .and_then(|sdk| {
                sdk.path()
                    .map(|dir| dir.join("rc.exe"))
                    .find(|p| p.is_file())
            })
            .unwrap_or_else(|| "rc.exe".into());
        let mut rc = Command::new(rc);
        rc.args(["/nologo", "/fo", "icon.res", "icon.rc"]);
        (rc, "icon.res")
    } else {
        println!("cargo:rerun-if-env-changed=WINDRES");
        let mut rc = Command::new(env::var_os("WINDRES").unwrap_or_else(|| "windres".into()));
        rc.args(["-i", "icon.rc", "-O", "coff", "-o", "icon.o"]);
        (rc, "icon.o")
    };
    let status = compiler.current_dir(&out).status()?;
    assert!(
        status.success(),
        "Windows icon compilation failed: {status}"
    );
    println!(
        "cargo:rustc-link-arg-bin=siecode={}",
        out.join(resource).display()
    );
    Ok(())
}

/// Compile a function of the shaders with the compiler that Windows has.
#[cfg(windows)]
fn shader(name: &str, model: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::ffi::{CString, c_char, c_void};
    use std::ptr::{null, null_mut};
    /// `ID3DBlob`: bytes that the compiler made.
    #[repr(C)]
    struct Blob {
        base: [usize; 3],
        data: unsafe extern "system" fn(*mut *const Blob) -> *const u8,
        length: unsafe extern "system" fn(*mut *const Blob) -> usize,
    }
    #[link(name = "d3dcompiler_47", kind = "raw-dylib")]
    unsafe extern "system" {
        fn D3DCompile(
            source: *const u8,
            length: usize,
            file: *const c_char,
            defines: *const c_void,
            includes: *const c_void,
            function: *const c_char,
            model: *const c_char,
            options: u32,
            effect_options: u32,
            made: *mut *mut *const Blob,
            errors: *mut *mut *const Blob,
        ) -> i32;
    }
    /// The strictest reading of the language, and the most work on the result.
    const OPTIONS: u32 = 1 << 11 | 1 << 15;
    let source = fs::read(SHADERS)?;
    let [file, function, model] = [SHADERS, name, model].map(|text| CString::new(text).unwrap());
    let (mut made, mut errors) = (null_mut(), null_mut());
    let bytes = |blob: *mut *const Blob| unsafe {
        std::slice::from_raw_parts(((**blob).data)(blob), ((**blob).length)(blob)).to_vec()
    };
    // The texts end in a zero, and what comes back is read before this program ends.
    let result = unsafe {
        D3DCompile(
            source.as_ptr(),
            source.len(),
            file.as_ptr(),
            null(),
            null(),
            function.as_ptr(),
            model.as_ptr(),
            OPTIONS,
            0,
            &mut made,
            &mut errors,
        )
    };
    if result < 0 {
        let why = if errors.is_null() {
            format!("error {result:#x}")
        } else {
            String::from_utf8_lossy(&bytes(errors)).into_owned()
        };
        return Err(format!("{SHADERS} can't be compiled: {why}").into());
    }
    Ok(bytes(made))
}

#[cfg(not(windows))]
fn shader(_: &str, _: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Err("SIECode for Windows is built on Windows, whose shader compiler it needs".into())
}
