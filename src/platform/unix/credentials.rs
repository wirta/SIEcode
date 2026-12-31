// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The API keys of model servers. They cannot be saved here yet, and are never written to a file
//! that others could read instead. `SIECODE_LLAMA_API_KEY` works.

/// The key saved for the server, if there is one.
pub fn read(_: &str) -> Result<Option<String>, String> {
    Ok(None)
}

pub fn write(_: &str, _: &str) -> Result<(), String> {
    Err("API keys cannot be saved on this system yet. Set SIECODE_LLAMA_API_KEY.".into())
}

/// Remove the server's key. One that was never saved is no error.
pub fn delete(_: &str) -> Result<(), String> {
    Ok(())
}
