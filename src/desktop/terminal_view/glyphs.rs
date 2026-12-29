// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Characters that programs build pictures of: lines, blocks and dots. They must meet from
//! cell to cell without gaps, so they are drawn to fill their cell instead of taken from a font.
use eframe::egui::{Color32, Painter, Rect, Stroke, emath::GuiRounding as _, lerp, pos2, vec2};

/// The line characters U+2500 to U+257F by their arms to the left, right, up and down, two bits
/// for each: none, light, heavy or double. Made from the characters' Unicode names. Dashed ones
/// are drawn whole and round corners sharp.
const LINES: [u8; 128] = [
    0x05, 0x0a, 0x50, 0xa0, 0x05, 0x0a, 0x50, 0xa0, 0x05, 0x0a, 0x50, 0xa0, //
    0x44, 0x48, 0x84, 0x88, 0x41, 0x42, 0x81, 0x82, 0x14, 0x18, 0x24, 0x28, //
    0x11, 0x12, 0x21, 0x22, 0x54, 0x58, 0x64, 0x94, 0xa4, 0x68, 0x98, 0xa8, //
    0x51, 0x52, 0x61, 0x91, 0xa1, 0x62, 0x92, 0xa2, 0x45, 0x46, 0x49, 0x4a, //
    0x85, 0x86, 0x89, 0x8a, 0x15, 0x16, 0x19, 0x1a, 0x25, 0x26, 0x29, 0x2a, //
    0x55, 0x56, 0x59, 0x5a, 0x65, 0x95, 0xa5, 0x66, 0x69, 0x96, 0x99, 0x6a, //
    0x9a, 0xa6, 0xa9, 0xaa, 0x05, 0x0a, 0x50, 0xa0, 0x0f, 0xf0, 0x4c, 0xc4, //
    0xcc, 0x43, 0xc1, 0xc3, 0x1c, 0x34, 0x3c, 0x13, 0x31, 0x33, 0x5c, 0xf4, //
    0xfc, 0x53, 0xf1, 0xf3, 0x4f, 0xc5, 0xcf, 0x1f, 0x35, 0x3f, 0x5f, 0xf5, //
    0xff, 0x44, 0x41, 0x11, 0x14, 0x00, 0x00, 0x00, 0x01, 0x10, 0x04, 0x40, //
    0x02, 0x20, 0x08, 0x80, 0x09, 0x90, 0x06, 0x60,
];
const NONE: u8 = 0;
const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;

/// The characters U+2596 to U+259F by the quarters they fill: upper left, upper right, lower
/// left and lower right, a bit for each.
const QUARTERS: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];

/// The dots of a braille character by the bits of its number, as a column and a row.
const DOTS: [(f32, f32); 8] = [
    (0.0, 0.0),
    (0.0, 1.0),
    (0.0, 2.0),
    (1.0, 0.0),
    (1.0, 1.0),
    (1.0, 2.0),
    (0.0, 3.0),
    (1.0, 3.0),
];

/// Draw a character that fills its cell. False when it is not one of them.
pub fn draw(painter: &Painter, cell: Rect, character: char, color: Color32) -> bool {
    let code = u32::from(character);
    match code {
        0x2571..=0x2573 => {
            let stroke = Stroke::new(thin(painter, cell), color);
            if code != 0x2572 {
                painter.line_segment([cell.left_bottom(), cell.right_top()], stroke);
            }
            if code != 0x2571 {
                painter.line_segment([cell.left_top(), cell.right_bottom()], stroke);
            }
        }
        0x2500..0x2580 => lines(painter, cell, LINES[code as usize - 0x2500], color),
        0x2580..0x25a0 => blocks(painter, cell, code, color),
        0x2800..0x2900 => {
            let dot = cell.width() / 4.0;
            for (bit, (column, row)) in DOTS.into_iter().enumerate() {
                if code >> bit & 1 == 1 {
                    let at = cell.lerp_inside(vec2(0.25 + column / 2.0, 0.125 + row / 4.0));
                    fill(painter, Rect::from_center_size(at, vec2(dot, dot)), color);
                }
            }
        }
        _ => return false,
    }
    true
}

/// A rectangle on whole pixels, so the edges of neighbours meet.
fn fill(painter: &Painter, rect: Rect, color: Color32) {
    let rect = rect.round_to_pixels(painter.pixels_per_point());
    painter.rect_filled(rect, 0.0, color);
}

/// The width of a light line: whole pixels, and at least one.
fn thin(painter: &Painter, cell: Rect) -> f32 {
    let scale = painter.pixels_per_point();
    (cell.height() * scale / 16.0).round().max(1.0) / scale
}

fn lines(painter: &Painter, cell: Rect, arms: u8, color: Color32) {
    let thin = thin(painter, cell);
    // On whole pixels, so that the lines of every character are at the same place.
    let scale = painter.pixels_per_point();
    let center =
        (cell.center() - vec2(thin, thin) / 2.0).round_to_pixels(scale) + vec2(thin, thin) / 2.0;
    let [left, right, up, down] = [0, 2, 4, 6].map(|shift| arms >> shift & 3);
    // How far from the centre an arm's lines reach across it.
    let reach = |arm: u8| match arm {
        DOUBLE => thin * 1.5,
        HEAVY => thin,
        _ => thin / 2.0,
    };
    // Each arm with the one opposite to it, and those on its left or upper and other side.
    for (arm, out, opposite, low, high) in [
        (left, vec2(-1.0, 0.0), right, up, down),
        (right, vec2(1.0, 0.0), left, up, down),
        (up, vec2(0.0, -1.0), down, left, right),
        (down, vec2(0.0, 1.0), up, left, right),
    ] {
        if arm == NONE {
            continue;
        }
        let across = vec2(out.y.abs(), out.x.abs());
        let edge = if out.x == 0.0 {
            (if out.y < 0.0 {
                cell.top()
            } else {
                cell.bottom()
            } - center.y)
                .abs()
        } else {
            (if out.x < 0.0 {
                cell.left()
            } else {
                cell.right()
            } - center.x)
                .abs()
        };
        // From past the centre, or short of it when negative, to the cell's edge.
        let line = |beside: f32, past: f32, half: f32| {
            let from = center + across * (beside - half) - out * past;
            let to = center + across * (beside + half) + out * edge;
            fill(painter, Rect::from_two_pos(from, to), color);
        };
        if arm == DOUBLE {
            for (beside, near, far) in [(-thin, low, high), (thin, high, low)] {
                let past = match (near, far) {
                    (NONE, NONE) => 0.0,
                    (NONE, far) => reach(far),
                    // As far as the nearer line of the arm beside it.
                    (DOUBLE, _) => -thin / 2.0,
                    (near, _) => -reach(near),
                };
                line(beside, past, thin / 2.0);
            }
        } else {
            let doubled = low == DOUBLE || high == DOUBLE;
            let past = if doubled && opposite == NONE && low != NONE && high != NONE {
                -thin
            } else {
                reach(low.max(high))
            };
            line(0.0, past, reach(arm));
        }
    }
}

fn blocks(painter: &Painter, cell: Rect, code: u32, color: Color32) {
    let part = |left: f32, top: f32, right: f32, bottom: f32, color: Color32| {
        let at = |x: f32, y: f32| pos2(lerp(cell.x_range(), x), lerp(cell.y_range(), y));
        fill(
            painter,
            Rect::from_min_max(at(left, top), at(right, bottom)),
            color,
        );
    };
    let eighths = |from: u32| from as f32 / 8.0;
    match code {
        0x2580 => part(0.0, 0.0, 1.0, 0.5, color),
        0x2581..=0x2588 => part(0.0, 1.0 - eighths(code - 0x2580), 1.0, 1.0, color),
        0x2589..=0x258f => part(0.0, 0.0, eighths(0x2590 - code), 1.0, color),
        0x2590 => part(0.5, 0.0, 1.0, 1.0, color),
        0x2591..=0x2593 => {
            let shade = (code - 0x2590) as f32 / 4.0;
            part(0.0, 0.0, 1.0, 1.0, color.gamma_multiply(shade));
        }
        0x2594 => part(0.0, 0.0, 1.0, 0.125, color),
        0x2595 => part(0.875, 0.0, 1.0, 1.0, color),
        _ => {
            for quarter in 0..4_u8 {
                if QUARTERS[code as usize - 0x2596] >> quarter & 1 == 1 {
                    let (x, y) = (f32::from(quarter % 2) / 2.0, f32::from(quarter / 2) / 2.0);
                    part(x, y, x + 0.5, y + 0.5, color);
                }
            }
        }
    }
}
