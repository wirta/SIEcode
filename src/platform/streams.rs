// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! What a program's terminal (`pty`) has in common on all systems: its size, and the threads that
//! carry its input and output.
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Duration;

/// How long the last output may still be on its way after the program has ended.
pub const LAST_OUTPUT: Duration = Duration::from_millis(60);

/// The size of a terminal in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

/// Carry what is sent to the returned end into the terminal, and give `hear` what comes out of it.
/// What `hear` returns is the answer to the program. Each way has a thread, which ends with it.
pub fn carry(
    mut input: impl Write + Send + 'static,
    mut output: impl Read + Send + 'static,
    hear: impl Fn(&[u8]) -> Vec<u8> + Send + 'static,
) -> mpsc::Sender<Vec<u8>> {
    let (sender, queued) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        while let Ok(bytes) = queued.recv() {
            if input.write_all(&bytes).is_err() {
                break;
            }
        }
    });
    let answers = sender.clone();
    std::thread::spawn(move || {
        let mut buffer = [0; 16 * 1024];
        // Linux tells the end as an error.
        while let Ok(count @ 1..) = output.read(&mut buffer) {
            let answer = hear(&buffer[..count]);
            if !answer.is_empty() {
                let _ = answers.send(answer);
            }
        }
    });
    sender
}
