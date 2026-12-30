// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a terminal has shown, kept as text in the project so agents can read it. Lines that
//! have left the screen stay in the file, and the screen's own text after them is written over
//! as it changes.
use std::io::{Result, Seek, SeekFrom, Write};
use std::path::PathBuf;

/// A longer log keeps its newer half.
const LIMIT: u64 = 512 * 1024;

pub struct Log {
    path: PathBuf,
    /// Where the screen's text starts in the file.
    screen: u64,
    /// How long the file was left. Another length means someone else wrote there.
    length: u64,
}

impl Log {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            screen: 0,
            length: 0,
        }
    }

    /// Go on in another file, with what this one has. A file already there belonged to a terminal
    /// that is gone.
    pub fn rename(&mut self, path: PathBuf) -> Result<()> {
        if self.path.exists() {
            std::fs::rename(&self.path, &path)?;
        }
        self.path = path;
        Ok(())
    }

    /// Add what has left the screen since the last call, and what the screen shows now.
    pub fn save(&mut self, left: &str, screen: &str) -> Result<()> {
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.path)?;
        let length = file.metadata()?.len();
        // Text of an earlier run, or of another window, is left as it is.
        if length != self.length {
            self.screen = length;
        }
        if self.screen > LIMIT {
            drop(file);
            self.shorten()?;
            file = std::fs::OpenOptions::new().write(true).open(&self.path)?;
        }
        file.seek(SeekFrom::Start(self.screen))?;
        file.write_all(format!("{left}{screen}").as_bytes())?;
        self.screen += left.len() as u64;
        self.length = self.screen + screen.len() as u64;
        file.set_len(self.length)
    }

    fn shorten(&mut self) -> Result<()> {
        let mut kept = std::fs::read(&self.path)?;
        kept.truncate(self.screen as usize);
        let half = kept.len() / 2;
        let line = kept[half..].iter().position(|byte| *byte == b'\n');
        kept.drain(..line.map_or(half, |at| half + at + 1));
        self.screen = kept.len() as u64;
        std::fs::write(&self.path, kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_is_written_over_and_the_lines_before_it_stay() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("new folder").join("terminal.log");
        let read = || std::fs::read_to_string(&path).unwrap();
        let mut log = Log::new(path.clone());
        log.save("", "one\ntwo\n").unwrap();
        log.save("one\n", "two\nthree\n").unwrap();
        log.save("", "x\n").unwrap();
        assert_eq!(read(), "one\nx\n");
        // The next run goes on after it, and one window does not write over another's text.
        let mut next = Log::new(path.clone());
        next.save("", "a\n").unwrap();
        next.save("", "b\n").unwrap();
        assert_eq!(read(), "one\nx\nb\n");
        log.save("y\n", "z\n").unwrap();
        assert_eq!(read(), "one\nx\nb\ny\nz\n");
    }

    #[test]
    fn a_long_log_keeps_its_newer_half() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("terminal.log");
        let mut log = Log::new(path.clone());
        let many: String = (0..20_000)
            .map(|number| format!("line {number}\n"))
            .collect();
        for _ in 0..4 {
            log.save(&many, "screen\n").unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.len() as u64 <= LIMIT + many.len() as u64,
            "{}",
            text.len()
        );
        assert!(text.starts_with("line ") && text.ends_with("line 19999\nscreen\n"));
        assert_eq!(text.matches("screen").count(), 1);
    }
}
