// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! Replace a file as a whole. The new bytes are first written to a file of their own beside it,
//! so a reader, a full disk or a power cut never leaves half a file under the real name.
use std::fs::{self, File};
use std::io::{ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// The new content, complete on the disk but not yet under its real name. Dropping it removes it.
pub struct Draft {
    path: PathBuf,
    target: PathBuf,
}

impl Draft {
    /// Write `bytes` beside `target`, in the same folder so that moving it doesn't copy it.
    pub fn new(target: &Path, bytes: &[u8]) -> Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let (path, mut file) = loop {
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let mut name = std::ffi::OsString::from(".");
            name.push(target.file_name().unwrap_or_default());
            name.push(format!(".{}-{count}.tmp", std::process::id()));
            let path = target.with_file_name(name);
            match File::create_new(&path) {
                Ok(file) => break (path, file),
                // Left behind by a SIECode that was stopped: take the next name.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        };
        let draft = Self {
            path,
            target: target.into(),
        };
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(draft)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Give the content its real name, in place of what was there.
    pub fn publish(self) -> Result<()> {
        fs::rename(&self.path, &self.target)
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        // Nothing is left under this name after it was published.
        let _ = fs::remove_file(&self.path);
    }
}

/// Replace `target` with `bytes`, or leave it as it was. Its folder is made when it's missing.
pub fn save(target: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(folder) = target.parent() {
        fs::create_dir_all(folder)?;
    }
    Draft::new(target, bytes)?.publish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_save_replaces_the_whole_file_and_leaves_nothing_else() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new/settings.json");
        save(&path, b"a longer first version").unwrap();
        save(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(names(path.parent().unwrap()), ["settings.json"]);
    }

    #[test]
    fn a_dropped_draft_changes_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("kept.txt");
        fs::write(&path, "kept").unwrap();
        let draft = Draft::new(&path, b"new").unwrap();
        assert_eq!(fs::read(draft.path()).unwrap(), b"new");
        assert_eq!(names(folder.path()).len(), 2);
        drop(draft);
        assert_eq!(fs::read(&path).unwrap(), b"kept");
        assert_eq!(names(folder.path()), ["kept.txt"]);
    }

    #[test]
    fn a_save_that_cannot_happen_leaves_no_draft() {
        let folder = tempfile::tempdir().unwrap();
        // A folder with something in it can't be replaced by a file.
        let path = folder.path().join("taken");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside"), "").unwrap();
        assert!(save(&path, b"new").is_err());
        assert_eq!(names(folder.path()), ["taken"]);
        // Nor can a file be a folder.
        fs::write(folder.path().join("file"), "").unwrap();
        assert!(save(&folder.path().join("file/inside"), b"new").is_err());
    }
}
