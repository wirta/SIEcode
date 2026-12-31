// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The dialog for choosing files or a folder. There is none here yet.
use crate::platform::Wanted;
use std::io::{Error, Result};
use std::path::PathBuf;

/// Ask with a dialog over the active window. Nothing is chosen when it was cancelled.
pub fn choose(_: &str, wanted: Wanted) -> Result<Vec<PathBuf>> {
    Err(Error::other(match wanted {
        Wanted::Folder => {
            "Folders cannot be chosen here yet. Start SIECode with: siecode gui --project FOLDER"
        }
        Wanted::Files { .. } => {
            "Files cannot be chosen here yet. Type the path, or copy images and paste them."
        }
    }))
}
