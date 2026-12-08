// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The mascot, drawn cell by cell from its SVG so that it can move: the still one on the
//! start screen, and the busy one at the end of the conversation, which acts out what the
//! agent does and dozes while it waits for work in the background.
use super::overview::Kind;
use super::theme;
use eframe::egui::{Painter, Pos2, Rect, Sense, Ui, pos2, vec2};
use std::sync::LazyLock;
use std::time::Duration;

const SIZE: usize = 11;
/// The holes of the eyes in the drawing, as row and column.
const EYES: [(usize, usize); 2] = [(5, 5), (5, 8)];
/// The grin: the row whose cells from the tooth gap to the open corner close when it chews.
const MOUTH: (usize, std::ops::RangeInclusive<usize>) = (8, 3..=8);

struct Drawing {
    cells: [[bool; SIZE]; SIZE],
}

/// The mascot's SVG is pixel art on an 11 by 11 grid, drawn as one path of straight lines.
static DRAWING: LazyLock<Drawing> = LazyLock::new(|| {
    parse(include_str!("../../assets/siecode-mascot.svg")).unwrap_or(Drawing {
        cells: [[true; SIZE]; SIZE],
    })
});

fn parse(svg: &str) -> Option<Drawing> {
    let path = svg.split(" d=\"").nth(1)?.split('"').next()?;
    let mut shapes: Vec<Vec<(f32, f32)>> = Vec::new();
    let (mut x, mut y) = (0.0, 0.0);
    let mut tokens = path
        .split(|c: char| c.is_whitespace() || c == ',')
        .flat_map(|word| {
            // Commands are written against their numbers, as in "M49.28" or "V59.136H59.136".
            let mut parts = Vec::new();
            let mut start = 0;
            for (index, c) in word.char_indices() {
                if c.is_ascii_alphabetic() && c != 'e' {
                    parts.push(&word[start..index]);
                    parts.push(&word[index..index + 1]);
                    start = index + 1;
                }
            }
            parts.push(&word[start..]);
            parts
        })
        .filter(|part| !part.is_empty());
    while let Some(command) = tokens.next() {
        let mut number = || tokens.next()?.parse::<f32>().ok();
        match command {
            "M" => {
                (x, y) = (number()?, number()?);
                shapes.push(vec![(x, y)]);
            }
            "H" => x = number()?,
            "V" => y = number()?,
            "Z" => continue,
            _ => return None,
        }
        if command != "M" {
            shapes.last_mut()?.push((x, y));
        }
    }
    let cell = svg
        .split("viewBox=\"0 0 ")
        .nth(1)?
        .split(' ')
        .next()?
        .parse::<f32>()
        .ok()?
        / SIZE as f32;
    let mut cells = [[false; SIZE]; SIZE];
    for (row, line) in cells.iter_mut().enumerate() {
        for (column, filled) in line.iter_mut().enumerate() {
            let (px, py) = ((column as f32 + 0.5) * cell, (row as f32 + 0.5) * cell);
            // Even-odd filling: count the edges a ray to the right crosses.
            for shape in &shapes {
                for (index, &(x1, y1)) in shape.iter().enumerate() {
                    let (x2, y2) = shape[(index + 1) % shape.len()];
                    if (y1 > py) != (y2 > py) && px < x1 + (py - y1) * (x2 - x1) / (y2 - y1) {
                        *filled = !*filled;
                    }
                }
            }
        }
    }
    Some(Drawing { cells })
}

#[derive(Clone, Copy, Debug)]
enum Eyes {
    Open,
    /// Half shut, on the way into and out of a blink.
    Squint,
    Closed,
    /// Looking left or right by one cell.
    Look(i32),
}

/// One frame: how the cells are moved, and what is drawn around them.
struct Pose {
    /// Up is negative, in cells.
    lift: f32,
    /// Height relative to the drawing, with the feet kept on the ground.
    squash: f32,
    /// Width relative to the drawing; below zero the mascot is seen from behind, mirrored.
    turn: f32,
    /// Sideways shift of the top row, in cells; lower rows shift less.
    lean: f32,
    eyes: Eyes,
    mouth_shut: bool,
    /// Small squares around the mascot, in cells relative to its top left corner.
    bits: Vec<(f32, f32)>,
}

impl Pose {
    fn still() -> Self {
        Self {
            lift: 0.0,
            squash: 1.0,
            turn: 1.0,
            lean: 0.0,
            eyes: Eyes::Open,
            mouth_shut: false,
            bits: Vec::new(),
        }
    }
}

/// What the agent is up to, which picks the mascot's act.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mood {
    Thinking,
    /// Writing its reply.
    Writing,
    /// Running a call of this kind.
    Calling(Kind),
    /// Waiting for the user's answer.
    Asking,
    /// Idle, while commands run in the background.
    Dozing,
}

/// An animation: the pose at a time in seconds.
type Act = fn(f32) -> Pose;

/// An act and the words that go with it.
type Play = (Act, &'static [&'static str]);

/// The acts that fit a mood. The mascot moves from one to the next every few seconds, so a
/// long stretch of the same work still varies.
fn plays(mood: Mood) -> &'static [Play] {
    match mood {
        Mood::Thinking => &[
            (ponder, &["Pondering", "Mulling it over", "Ruminating"]),
            (sparkle, &["Scheming", "Percolating", "Connecting dots"]),
            (wiggle, &["Noodling", "Weighing options"]),
        ],
        Mood::Writing => &[
            (
                sparkle,
                &["Scribbling", "Conjuring words", "Brewing a reply"],
            ),
            (juggle, &["Juggling words", "Arranging thoughts"]),
        ],
        Mood::Asking => &[(expect, &["Waiting for you"])],
        Mood::Dozing => &[(doze, &["Dozing", "Napping", "Snoozing", "Resting its eyes"])],
        Mood::Calling(kind) => match kind {
            Kind::Read => &[
                (munch, &["Munching", "Chomping", "Nibbling", "Crunching"]),
                (ponder, &["Digesting", "Chewing it over"]),
            ],
            Kind::Search => &[
                (dig, &["Digging", "Rummaging", "Sniffing around"]),
                (spin, &["Looking around", "Scanning"]),
            ],
            Kind::Map => &[
                (spin, &["Getting its bearings", "Reading the map"]),
                (sparkle, &["Consulting the stars", "Connecting dots"]),
            ],
            Kind::Edit => &[
                (juggle, &["Tinkering", "Juggling lines", "Shuffling bits"]),
                (wiggle, &["Patching", "Tidying up"]),
                (sparkle, &["Polishing", "Weaving it in"]),
            ],
            Kind::Test => &[
                (wiggle, &["Fidgeting", "Jiggling the bits"]),
                (ponder, &["Crossing fingers", "Awaiting the verdict"]),
                (dig, &["Poking at it", "Checking the corners"]),
            ],
            Kind::Build => &[
                (spin, &["Compiling", "Spinning up"]),
                (juggle, &["Stacking bricks", "Assembling"]),
                (doze, &["Waiting on the compiler"]),
            ],
            Kind::Wait => &[(doze, &["Dozing", "Napping", "Snoozing"])],
            Kind::Run | Kind::Other => &[
                (juggle, &["Juggling commands", "Tinkering"]),
                (dig, &["Rummaging", "Busy busy"]),
                (spin, &["Whirling", "Spinning up"]),
                (hop, &["Hopping along", "Bouncing around"]),
            ],
        },
    }
}

fn wave(t: f32, per_second: f32) -> f32 {
    (t * per_second * std::f32::consts::TAU).sin()
}

fn munch(t: f32) -> Pose {
    let shut = wave(t, 3.0) > 0.0;
    // Crumbs fall from the mouth and fade as new ones start.
    let bits = (0..3)
        .map(|n| {
            let age = (t * 1.5 + n as f32 / 3.0).fract();
            // The grin opens to the right, so crumbs drop from there.
            (8.5 + age * 1.5 + n as f32 * 0.4, 8.5 + age * 2.5)
        })
        .collect();
    Pose {
        squash: if shut { 0.94 } else { 1.0 },
        mouth_shut: shut,
        bits,
        ..Pose::still()
    }
}

fn ponder(t: f32) -> Pose {
    let look = match (t * 0.8) as i32 % 4 {
        1 => -1,
        3 => 1,
        _ => 0,
    };
    // Thought dots rise one after another above the head.
    let shown = ((t * 2.0) as usize % 5).min(3);
    let bits = (0..shown)
        .map(|n| (8.0 + n as f32 * 1.2, -1.5 - n as f32 * 1.3))
        .collect();
    Pose {
        lift: wave(t, 0.5) * 0.3,
        eyes: Eyes::Look(look),
        bits,
        ..Pose::still()
    }
}

fn hop(t: f32) -> Pose {
    let phase = (t * 1.4).fract();
    let (lift, squash) = if phase < 0.75 {
        let air = phase / 0.75;
        (
            -4.0 * air * (1.0 - air) * 3.0,
            1.0 + 0.08 * (1.0 - (air - 0.5).abs() * 2.0),
        )
    } else {
        // Landing squashes and springs back.
        (0.0, 1.0 - 0.18 * (1.0 - (phase - 0.75) / 0.25))
    };
    Pose {
        lift,
        squash,
        ..Pose::still()
    }
}

fn wiggle(t: f32) -> Pose {
    Pose {
        lean: wave(t, 2.0) * 1.2,
        eyes: if wave(t, 1.0) > 0.0 {
            Eyes::Look(1)
        } else {
            Eyes::Look(-1)
        },
        ..Pose::still()
    }
}

fn juggle(t: f32) -> Pose {
    let bits = (0..3)
        .map(|n| {
            let angle = (t * 0.9 + n as f32 / 3.0) * std::f32::consts::TAU;
            (5.5 + angle.cos() * 4.5, -2.0 - angle.sin().abs() * 3.0)
        })
        .collect();
    Pose {
        lift: wave(t, 2.7).abs() * -0.4,
        bits,
        ..Pose::still()
    }
}

fn sparkle(t: f32) -> Pose {
    const SPOTS: [(f32, f32); 6] = [
        (-1.5, 1.0),
        (11.5, 2.0),
        (12.0, 7.0),
        (-1.0, 8.0),
        (5.0, -2.0),
        (9.5, -1.5),
    ];
    let lit = (t * 4.0) as usize;
    let bits = (0..2).map(|n| SPOTS[(lit + n * 3) % SPOTS.len()]).collect();
    Pose {
        lift: wave(t, 0.7) * 0.25,
        eyes: if (t * 0.6).fract() < 0.5 {
            Eyes::Look(1)
        } else {
            Eyes::Open
        },
        bits,
        ..Pose::still()
    }
}

fn spin(t: f32) -> Pose {
    Pose {
        turn: (t * 0.8 * std::f32::consts::TAU).cos(),
        lift: wave(t, 1.6).abs() * -0.6,
        ..Pose::still()
    }
}

fn dig(t: f32) -> Pose {
    let stroke = wave(t, 2.5);
    // Dirt flies up behind the mascot.
    let bits = (0..3)
        .map(|n| {
            let age = (t * 2.5 + n as f32 / 3.0).fract();
            (-0.5 - age * 3.0, 10.0 - 4.0 * age * (1.0 - age) * 4.0)
        })
        .collect();
    Pose {
        lift: stroke.max(0.0) * 0.6,
        lean: stroke * 0.5,
        eyes: Eyes::Look(-1),
        bits,
        ..Pose::still()
    }
}

/// Waiting for the user, looking up now and then.
fn expect(t: f32) -> Pose {
    Pose {
        lift: wave(t, 0.4) * 0.2,
        eyes: if (t * 0.5).fract() < 0.3 {
            Eyes::Look(1)
        } else {
            Eyes::Open
        },
        ..Pose::still()
    }
}

/// Eyes shut and slow breaths, while z's drift up and away.
fn doze(t: f32) -> Pose {
    let bits = (0..3)
        .map(|n| {
            let age = (t * 0.35 + n as f32 / 3.0).fract();
            (9.5 + age * 2.0 + wave(age, 1.0) * 0.6, 1.0 - age * 5.0)
        })
        .collect();
    Pose {
        squash: 0.97 + wave(t, 0.25) * 0.03,
        eyes: Eyes::Closed,
        bits,
        ..Pose::still()
    }
}

/// Time is cut into slots of this many seconds, and each slot has one blink, or two in quick
/// succession, somewhere in its first `BLINK_WITHIN` seconds.
const BLINK_SLOT: f32 = 7.0;
const BLINK_WITHIN: f32 = 4.0;
/// One blink: squeezed, shut, squeezed again.
const BLINK: f32 = 0.2;
/// A double blink's second blink starts this long after its first.
const AGAIN: f32 = 0.32;

/// A few bits that differ from slot to slot but are the same every time a slot is asked about.
fn scramble(slot: u64) -> u64 {
    let mut bits = slot.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    bits ^= bits >> 31;
    bits = bits.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    bits ^ bits >> 29
}

/// When the blink in the slot starts, in seconds into it, and whether it blinks twice. The
/// gaps between blinks vary from three to eleven seconds; one slot in eight rests without a
/// blink, and one blink in twelve is a double.
fn slot_blink(slot: u64) -> Option<(f32, bool)> {
    let bits = scramble(slot);
    if bits.is_multiple_of(8) {
        return None;
    }
    let start = (bits >> 8) % 1000;
    let start = start as f32 / 1000.0 * BLINK_WITHIN;
    Some((start, scramble(slot + (1 << 32)).is_multiple_of(12)))
}

/// The eyes at time `t` while they blink.
fn blink(t: f32) -> Option<Eyes> {
    let slot = (t / BLINK_SLOT) as u64;
    let (start, double) = slot_blink(slot)?;
    let mut into = t - slot as f32 * BLINK_SLOT - start;
    if double && into >= AGAIN {
        into -= AGAIN;
    }
    match into {
        0.0..0.05 | 0.15..BLINK => Some(Eyes::Squint),
        0.05..0.15 => Some(Eyes::Closed),
        _ => None,
    }
}

/// Seconds until the eyes may next change, between blinks.
fn until_blink(t: f32) -> f32 {
    let slot = (t / BLINK_SLOT) as u64;
    let into = t - slot as f32 * BLINK_SLOT;
    let mut changes = vec![BLINK_SLOT];
    if let Some((start, double)) = slot_blink(slot) {
        changes.push(start);
        if double {
            changes.push(start + AGAIN);
        }
    }
    changes
        .into_iter()
        .filter(|&change| change > into)
        .fold(BLINK_SLOT, f32::min)
        - into
}

fn paint(painter: &Painter, at: Pos2, cell: f32, pose: &Pose) {
    // Neighbouring cells share their snapped edges, so no seam shows between them.
    let pixels = painter.ctx().pixels_per_point();
    let snap = |value: f32| (value * pixels).round() / pixels;
    let block = |left: f32, top: f32, width: f32, height: f32| {
        let min = pos2(snap(left), snap(top));
        Rect::from_min_max(min, pos2(snap(left + width), snap(top + height)))
    };
    let drawing = &*DRAWING;
    // The drawing's own fill is the first theme's; each theme colours it.
    let color = theme::colors().mascot;
    let mut cells = drawing.cells;
    match pose.eyes {
        Eyes::Open | Eyes::Squint => {}
        Eyes::Closed => EYES
            .iter()
            .for_each(|&(row, column)| cells[row][column] = true),
        Eyes::Look(side) => {
            for (row, column) in EYES {
                cells[row][column] = true;
                cells[row][(column as i32 + side).clamp(0, 10) as usize] = false;
            }
        }
    }
    if pose.mouth_shut {
        for column in MOUTH.1 {
            cells[MOUTH.0][column] = true;
        }
    }
    let width = cell * pose.turn.abs().max(0.08);
    let height = cell * pose.squash;
    let ground = at.y + SIZE as f32 * cell + pose.lift * cell;
    let middle = at.x + SIZE as f32 * cell / 2.0;
    for (row, line) in cells.iter().enumerate() {
        let shift = pose.lean * cell * (1.0 - row as f32 / (SIZE - 1) as f32);
        let top = ground - (SIZE - row) as f32 * height;
        for (column, &filled) in line.iter().enumerate() {
            if !filled {
                continue;
            }
            let column = if pose.turn < 0.0 {
                SIZE - 1 - column
            } else {
                column
            };
            let left = middle + (column as f32 - SIZE as f32 / 2.0) * width + shift;
            painter.rect_filled(block(left, top, width, height), 0.0, color);
        }
    }
    if let Eyes::Squint = pose.eyes {
        // The holes narrow to a slit from above and below.
        for (row, column) in EYES {
            let column = if pose.turn < 0.0 {
                SIZE - 1 - column
            } else {
                column
            };
            let shift = pose.lean * cell * (1.0 - row as f32 / (SIZE - 1) as f32);
            let top = ground - (SIZE - row) as f32 * height;
            let left = middle + (column as f32 - SIZE as f32 / 2.0) * width + shift;
            let lid = height * 0.35;
            painter.rect_filled(block(left, top, width, lid), 0.0, color);
            painter.rect_filled(block(left, top + height - lid, width, lid), 0.0, color);
        }
    }
    for &(x, y) in &pose.bits {
        let place = at + vec2(x, y) * cell;
        let size = (cell * 0.8).max(2.0);
        painter.rect_filled(block(place.x, place.y, size, size), 0.0, color);
    }
}

/// The still mascot, which blinks now and then.
pub fn still(ui: &Ui, rect: Rect) {
    let t = ui.input(|input| input.time) as f32;
    let pose = Pose {
        eyes: blink(t).unwrap_or(Eyes::Open),
        ..Pose::still()
    };
    paint(ui.painter(), rect.min, rect.width() / SIZE as f32, &pose);
    // Each step of a blink is drawn; between blinks nothing moves.
    let wait = match blink(t) {
        Some(_) => 0.02,
        None => until_blink(t),
    };
    theme::animate(ui.ctx(), Duration::from_secs_f32(wait.max(0.02)));
}

/// What the agent is up to, for the busy line.
pub struct Busy<'a> {
    /// Seconds since the agent started, or since it began to wait.
    pub seconds: f32,
    /// A number that differs between runs, so each run starts with its own words.
    pub seed: u64,
    /// What it reported last, such as the file it reads.
    pub doing: &'a str,
    pub tokens: usize,
    pub mood: Mood,
}

/// One line at the end of the conversation: the mascot acting out what the agent does, a
/// playful word for it that changes every few seconds, the time and tokens so far, and what
/// the agent reported last.
pub fn busy(ui: &mut Ui, busy: &Busy<'_>) {
    const CELL: f32 = 4.0;
    const ACT_SECONDS: f32 = 7.0;
    let t = busy.seconds;
    let plays = plays(busy.mood);
    let round = (t / ACT_SECONDS) as u64 + busy.seed;
    let (act, words) = plays[(round % plays.len() as u64) as usize];
    let mut pose = act(t);
    if let (Eyes::Open, Some(eyes)) = (pose.eyes, blink(t)) {
        pose.eyes = eyes;
    }
    // Each time an act comes back, it brings its next word.
    let word = words[(round / plays.len() as u64 % words.len() as u64) as usize];
    let height = 62.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let figure = pos2(rect.left() + 14.0, rect.top() + 10.0);
    paint(ui.painter(), figure, CELL, &pose);
    let dots = ".".repeat(1 + (t * 2.0) as usize % 3);
    let mut status = format!("{word}{dots:<3}  {} s", t as u64);
    if busy.tokens > 0 {
        status.push_str(&format!(" Â· {} tokens", busy.tokens));
    }
    let text = pos2(
        rect.left() + 14.0 + CELL * SIZE as f32 + 22.0,
        rect.top() + 10.0,
    );
    let painter = ui.painter();
    theme::text_at(
        painter,
        text + vec2(0.0, 12.0),
        &status,
        19.0,
        theme::colors().text,
    );
    if !busy.doing.is_empty() {
        let room = rect.right() - text.x - 8.0;
        let line = busy.doing.replace(['\r', '\n'], " ");
        let galley = theme::single_line(painter, &line, 16.0, theme::colors().dim, room);
        painter.galley(text + vec2(0.0, 26.0), galley, theme::colors().dim);
    }
    // About 30 frames a second is smooth for pixel art and light on the processor; a doze
    // that may last long needs far fewer. Out of view it does not move; scrolling back
    // draws it again.
    let frame = if busy.mood == Mood::Dozing { 125 } else { 33 };
    if ui.is_rect_visible(rect) {
        theme::animate(ui.ctx(), Duration::from_millis(frame));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drawing_is_read_from_the_svg() {
        let drawing = parse(include_str!("../../assets/siecode-mascot.svg")).unwrap();
        let rows: Vec<String> = drawing
            .cells
            .iter()
            .map(|row| row.iter().map(|&on| if on { '#' } else { '.' }).collect())
            .collect();
        assert_eq!(rows[0], "....#####..");
        assert_eq!(rows[5], "#####.##.##");
        assert_eq!(rows[8], "###.#......");
        for (row, column) in EYES.into_iter().chain([(MOUTH.0, *MOUTH.1.start())]) {
            assert!(!drawing.cells[row][column], "{row} {column}");
        }
        // The grin is open towards its corner.
        assert!(!drawing.cells[MOUTH.0][*MOUTH.1.end()]);
        // The first theme keeps the colour the artwork was drawn in.
        let svg = include_str!("../../assets/siecode-mascot.svg");
        let [r, g, b, _] = theme::Theme::Ember.palette().mascot.to_array();
        assert!(svg.contains(&format!("fill=\"#{r:02X}{g:02X}{b:02X}\"")));
    }

    #[test]
    fn blinks_come_at_varying_gaps_and_sometimes_twice() {
        // Sampled every 10 ms over ten minutes, as frames would.
        let mut starts = Vec::new();
        let mut was = false;
        let mut squeezed_first = true;
        for step in 0..60_000 {
            let t = step as f32 * 0.01;
            let eyes = blink(t);
            if eyes.is_some() && !was {
                starts.push(t);
                squeezed_first &= matches!(eyes, Some(Eyes::Squint));
            }
            was = eyes.is_some();
            if eyes.is_none() {
                // Nothing is missed while waiting for the next change.
                assert!(blink(t + until_blink(t) - 0.001).is_none(), "{t}");
            }
        }
        assert!(squeezed_first);
        let gaps: Vec<f32> = starts.windows(2).map(|pair| pair[1] - pair[0]).collect();
        let doubles = gaps.iter().filter(|&&gap| gap < 0.4).count();
        let longest = gaps.iter().copied().fold(0.0, f32::max);
        let average = 600.0 / starts.len() as f32;
        let shortest = gaps
            .iter()
            .copied()
            .filter(|&gap| gap > 0.4)
            .fold(f32::MAX, f32::min);
        assert!(starts[0] < BLINK_SLOT * 2.0, "{}", starts[0]);
        assert!((1..=12).contains(&doubles), "{doubles}");
        assert!(shortest >= 2.9, "{shortest}");
        assert!(longest > 12.0 && longest < 22.0, "{longest}");
        assert!((6.0..10.0).contains(&average), "{average}");
    }

    #[test]
    fn every_act_has_words_and_stays_near_its_place() {
        let kinds = [
            Kind::Map,
            Kind::Search,
            Kind::Read,
            Kind::Edit,
            Kind::Test,
            Kind::Wait,
            Kind::Build,
            Kind::Run,
            Kind::Other,
        ];
        let moods = [Mood::Thinking, Mood::Writing, Mood::Asking, Mood::Dozing];
        let moods = moods.into_iter().chain(kinds.map(Mood::Calling));
        for &(act, words) in moods.flat_map(plays) {
            assert!(!words.is_empty());
            for step in 0..200 {
                let pose = act(step as f32 * 0.05);
                assert!(pose.lift.abs() <= 4.0 && pose.squash > 0.5 && pose.turn.abs() <= 1.0);
                for (x, y) in pose.bits {
                    assert!((-5.0..=16.0).contains(&x) && (-6.0..=14.0).contains(&y));
                }
            }
        }
    }
}
