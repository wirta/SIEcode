// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Writes a zip file. The content is packed with repeats and the fixed codes of DEFLATE, which is
//! enough for the logs that SIECode saves.
use std::collections::HashMap;

/// The bytes of a zip with these files, given by name and content.
pub fn pack(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let now = crate::platform::local_time();
    let time = (now.hour << 11 | now.minute << 5 | (now.second / 2)) as u16;
    let date = ((now.year - 1980) << 9 | now.month << 5 | now.day) as u16;
    let (mut zip, mut list) = (Vec::new(), Vec::new());
    let size =
        |length: usize| u32::try_from(length).map_err(|_| "The files are too large to save.");
    for (name, content) in files {
        let start = size(zip.len())?;
        let packed = deflate(content);
        // What both places say of the file: version 2.0, names in UTF-8, packed with DEFLATE.
        let mut about = Vec::new();
        for value in [20, 1 << 11, 8, time, date] {
            about.extend(u16::to_le_bytes(value));
        }
        for value in [checksum(content), size(packed.len())?, size(content.len())?] {
            about.extend(value.to_le_bytes());
        }
        about.extend((name.len() as u16).to_le_bytes());
        about.extend([0; 2]);
        zip.extend(b"PK\x03\x04");
        zip.extend(&about);
        zip.extend(name.as_bytes());
        zip.extend(packed);
        list.extend(b"PK\x01\x02\x14\0");
        list.extend(about);
        list.extend([0; 10]);
        list.extend(start.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let (start, length) = (size(zip.len())?, size(list.len())?);
    zip.extend(list);
    zip.extend(b"PK\x05\x06\0\0\0\0");
    let count = (files.len() as u16).to_le_bytes();
    zip.extend([count, count].concat());
    zip.extend(length.to_le_bytes());
    zip.extend(start.to_le_bytes());
    zip.extend([0; 2]);
    Ok(zip)
}

/// CRC-32, by which a reader of the zip sees that a file is whole.
fn checksum(bytes: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|index| {
        (0..8).fold(index as u32, |value, _| {
            value >> 1 ^ if value & 1 == 1 { 0xEDB8_8320 } else { 0 }
        })
    });
    !bytes.iter().fold(!0, |value, byte| {
        value >> 8 ^ table[usize::from(value as u8 ^ byte)]
    })
}

/// Bits in the order of DEFLATE, the lowest of each byte first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    held: u32,
    count: u32,
}

impl Bits {
    fn number(&mut self, value: u32, count: u32) {
        self.held |= value << self.count;
        self.count += count;
        while self.count >= 8 {
            self.bytes.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    /// A code starts with its highest bit.
    fn code(&mut self, code: u32, count: u32) {
        self.number(code.reverse_bits() >> (32 - count), count);
    }

    /// A byte, the end (256) or the length of a repeat, in the fixed codes.
    fn symbol(&mut self, symbol: u32) {
        match symbol {
            0..=143 => self.code(0x30 + symbol, 8),
            144..=255 => self.code(0x190 + symbol - 144, 9),
            256..=279 => self.code(symbol - 256, 7),
            _ => self.code(0xC0 + symbol - 280, 8),
        }
    }

    /// A length or a distance less its smallest: which step it is on, and the extra bits that say
    /// where on it. The first steps are 1 wide, and then each width comes `1 << fine` times.
    fn step(value: u32, fine: u32) -> (u32, u32, u32) {
        let extra = (value.max(1).ilog2() + 1).saturating_sub(fine + 1);
        (
            (extra << fine) + (value >> extra),
            value & ((1 << extra) - 1),
            extra,
        )
    }

    fn repeat(&mut self, length: usize, distance: usize) {
        // The longest has a code of its own.
        let (step, rest, extra) = match length {
            258 => (28, 0, 0),
            _ => Self::step(length as u32 - 3, 2),
        };
        self.symbol(257 + step);
        self.number(rest, extra);
        let (step, rest, extra) = Self::step(distance as u32 - 1, 1);
        self.code(step, 5);
        self.number(rest, extra);
    }
}

fn deflate(bytes: &[u8]) -> Vec<u8> {
    const FARTHEST: usize = 32 * 1024;
    const LONGEST: usize = 258;
    let mut bits = Bits::default();
    // The last block, and the first, with the fixed codes.
    bits.number(0b011, 3);
    // Where each four bytes were last.
    let mut last: HashMap<[u8; 4], usize> = HashMap::new();
    let mut at = 0;
    while at < bytes.len() {
        let mut length = 1;
        if let Some(start) = bytes.get(at..at + 4) {
            let before = last.insert(start.try_into().unwrap(), at);
            if let Some(before) = before.filter(|before| at - before <= FARTHEST) {
                let same = bytes[at..].iter().zip(&bytes[before..]).take(LONGEST);
                length = same.take_while(|(new, old)| new == old).count();
                bits.repeat(length, at - before);
            }
        }
        if length == 1 {
            bits.symbol(bytes[at].into());
        }
        for place in at + 1..at + length {
            if let Some(start) = bytes.get(place..place + 4) {
                last.insert(start.try_into().unwrap(), place);
            }
        }
        at += length;
    }
    bits.symbol(256);
    bits.number(0, 7);
    bits.bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zip_is_read_back_by_another_program() {
        // Text with repeats of every length and distance, bytes that repeat nowhere, and nothing.
        let mut mixed = Vec::new();
        let mut random = 1u32;
        for round in 0..3000usize {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            mixed.extend((random >> 8).to_le_bytes());
            let from = (random as usize >> 4) % mixed.len();
            let part = mixed[from..].iter().take(round % 300).copied();
            let part: Vec<u8> = part.collect();
            mixed.extend(part);
        }
        let files = [
            (
                "ä conversation.md".to_owned(),
                "the same line\n".repeat(5000).into_bytes(),
            ),
            ("mixed".to_owned(), mixed),
            ("empty".to_owned(), Vec::new()),
        ];
        let zip = pack(&files).unwrap();
        assert!(zip.len() < files[1].1.len());
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a.zip"), zip).unwrap();
        #[cfg(windows)]
        let unpack = "Expand-Archive -LiteralPath a.zip -DestinationPath out";
        #[cfg(not(windows))]
        let unpack = "python3 -m zipfile -e a.zip out";
        let status = crate::platform::script(unpack).current_dir(&root).status();
        assert!(status.unwrap().success());
        for (name, content) in &files {
            let read = std::fs::read(root.path().join("out").join(name));
            let there = std::fs::read_dir(root.path().join("out"));
            let there: Vec<_> = there.unwrap().flatten().map(|it| it.file_name()).collect();
            assert!(read.is_ok_and(|read| read == *content), "{name}: {there:?}");
        }
    }
}
