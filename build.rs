// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

use image::ExtendedColorType;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use resvg::usvg::TreeParsing;
use resvg::{tiny_skia, usvg};
use std::{env, fs, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=assets/siecode-mascot.svg");
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let svg = usvg::Tree::from_str(
        include_str!("assets/siecode-mascot.svg"),
        &usvg::Options::default(),
    )?;
    let mascot = resvg::Tree::from_usvg(&svg);
    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let mut pixels = tiny_skia::Pixmap::new(size, size).unwrap();
        let scale = size as f32 / mascot.size.width();
        mascot.render(
            tiny_skia::Transform::from_scale(scale, scale),
            &mut pixels.as_mut(),
        );
        let png = pixels.encode_png()?;
        if size == 256 {
            fs::write(out.join("window.png"), &png)?;
        }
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
