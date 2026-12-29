// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! SIECode's own drawings, the logo and the mascot, read from their SVG files and turned into
//! pixels. The build script uses this file too, for the program's icon, so it needs nothing
//! but the standard library.

/// A straight piece of an outline, from its first point to its second.
type Edge = [(f32, f32); 2];

pub struct Drawing {
    width: f32,
    height: f32,
    edges: Vec<Edge>,
}

impl Drawing {
    /// Read the part of SVG that the drawings use: paths of one colour with absolute commands.
    /// None when a file uses anything else.
    pub fn read(svg: &str) -> Option<Self> {
        /// A curve is this many straight pieces, which is finer than a pixel for letters.
        const PIECES: usize = 8;
        let size = svg.split("viewBox=\"0 0 ").nth(1)?.split('"').next()?;
        let (width, height) = size.split_once(' ')?;
        let mut edges = Vec::new();
        for path in svg.split(" d=\"").skip(1) {
            let path = path.split('"').next()?;
            let mut outlines: Vec<Vec<(f32, f32)>> = Vec::new();
            // Commands are written against their numbers, as in "M49.28 49.28V59.136".
            let commands = path.match_indices(|c: char| c.is_ascii_alphabetic() && c != 'e');
            let starts: Vec<usize> = commands.map(|(at, _)| at).collect();
            for (index, &at) in starts.iter().enumerate() {
                let end = starts.get(index + 1).map_or(path.len(), |&next| next);
                let numbers = path[at + 1..end]
                    .split_whitespace()
                    .map(|number| number.parse().ok())
                    .collect::<Option<Vec<f32>>>()?;
                let command = &path[at..=at];
                if let ("M", &[x, y]) = (command, &numbers[..]) {
                    outlines.push(vec![(x, y)]);
                    continue;
                }
                let outline = outlines.last_mut()?;
                let mut pen = *outline.last()?;
                match (command, &numbers[..]) {
                    ("H", &[x]) => outline.push((x, pen.1)),
                    ("V", &[y]) => outline.push((pen.0, y)),
                    ("Z", []) => outline.push(outline[0]),
                    ("C", curves) if curves.len() % 6 == 0 => {
                        for curve in curves.chunks(6) {
                            outline.extend((1..=PIECES).map(|piece| {
                                let t = piece as f32 / PIECES as f32;
                                let s = 1.0 - t;
                                let along = |a: f32, b: f32, c: f32, d: f32| {
                                    a * s * s * s
                                        + 3.0 * (b * s * s * t + c * s * t * t)
                                        + d * t * t * t
                                };
                                (
                                    along(pen.0, curve[0], curve[2], curve[4]),
                                    along(pen.1, curve[1], curve[3], curve[5]),
                                )
                            }));
                            pen = (curve[4], curve[5]);
                        }
                    }
                    _ => return None,
                }
            }
            // An outline left open is filled as if it were closed.
            for outline in &outlines {
                let next = outline.iter().cycle().skip(1);
                edges.extend(outline.iter().zip(next).map(|(&from, &to)| [from, to]));
            }
        }
        Some(Self {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
            edges,
        })
    }

    /// The drawing stretched over an image of this size: how much of each pixel it covers, row
    /// by row, from 0 to 255.
    pub fn coverage(&self, width: usize, height: usize) -> Vec<u8> {
        /// Each row of pixels is measured along this many lines, exactly from side to side.
        const LINES: usize = 16;
        let (across, down) = (width as f32 / self.width, height as f32 / self.height);
        let mut pixels = Vec::with_capacity(width * height);
        for row in 0..height {
            let (top, bottom) = (row as f32 / down, (row + 1) as f32 / down);
            let near: Vec<&Edge> = self
                .edges
                .iter()
                .filter(|[a, b]| a.1.min(b.1) < bottom && a.1.max(b.1) > top)
                .collect();
            let mut covered = vec![0.0; width];
            for line in 0..LINES {
                let y = (row as f32 + (line as f32 + 0.5) / LINES as f32) / down;
                // Where the line meets the outlines, and whether they go down or up there.
                let mut meets: Vec<(f32, i32)> = near
                    .iter()
                    .filter(|[a, b]| (a.1 > y) != (b.1 > y))
                    .map(|[a, b]| {
                        let x = a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1);
                        (x * across, if b.1 > a.1 { 1 } else { -1 })
                    })
                    .collect();
                meets.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut winding = 0;
                for pair in meets.windows(2) {
                    winding += pair[0].1;
                    if winding == 0 {
                        continue;
                    }
                    let (from, to) = (pair[0].0, pair[1].0);
                    let columns = from as usize..(to.ceil() as usize).min(width);
                    for column in columns {
                        let left = column as f32;
                        covered[column] += to.min(left + 1.0) - from.max(left);
                    }
                }
            }
            pixels.extend(
                covered
                    .iter()
                    .map(|part| (part / LINES as f32 * 255.0).round() as u8),
            );
        }
        pixels
    }
}

#[cfg(test)]
mod tests {
    use super::Drawing;

    fn drawing(path: &str) -> Option<Drawing> {
        Drawing::read(&format!(
            "<svg viewBox=\"0 0 4 2\"><path d=\"{path}\"/></svg>"
        ))
    }

    #[test]
    fn a_drawing_covers_whole_and_partial_pixels() {
        // From x 0.5 to 3 and y 0 to 1.5, with the pixel from 1 to 2 cut out of its first row.
        let holed = "M0.5 0V1.5H3V0H0.5ZM1 0H2V1H1V0Z";
        let pixels = drawing(holed).unwrap().coverage(4, 2);
        assert_eq!(pixels, [128, 0, 255, 0, 64, 128, 128, 0]);
        // An outline inside another that goes the same way round isn't a hole.
        let nested = "M0 0V2H4V0H0ZM1 0V1H2V0H1Z";
        assert_eq!(drawing(nested).unwrap().coverage(4, 2), [255; 8]);
        // Twice the size measures the same drawing.
        let large = drawing(holed).unwrap().coverage(8, 4);
        assert_eq!(large[..8], [0, 255, 0, 0, 255, 255, 0, 0]);
    }

    #[test]
    fn a_curve_bulges_between_its_ends() {
        // Half a circle of radius 2 stands on the bottom edge, and covers half of pi times 2 * 2.
        let arc = "M0 2C0 0.8954 0.8954 0 2 0C3.1046 0 4 0.8954 4 2Z";
        let pixels = drawing(arc).unwrap().coverage(400, 200);
        let area = pixels.iter().map(|&part| part as f32 / 255.0).sum::<f32>() / 10_000.0;
        let exact = 2.0 * std::f32::consts::PI;
        assert!((area / exact - 1.0).abs() < 0.01, "{area}");
        // The numbers of a second curve may follow without a second letter.
        let joined = arc.replacen(" 0C", " 0 ", 1);
        assert_eq!(drawing(&joined).unwrap().coverage(400, 200), pixels);
    }

    #[test]
    fn an_unknown_command_is_refused() {
        assert!(drawing("M0 0l1 1Z").is_none());
        assert!(drawing("M0 0Hx").is_none());
        assert!(Drawing::read("<svg></svg>").is_none());
    }
}
