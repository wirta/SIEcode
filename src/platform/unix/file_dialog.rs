// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The desktop's own dialog for choosing files or a folder. The desktop portal shows it, which each
//! desktop has, and tells with a signal what was chosen.
use super::dbus::{Bus, Value, unescaped};
use crate::platform::Wanted;
use std::io::{Error, ErrorKind, Result};
use std::path::PathBuf;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const ANSWERED: &str = "org.freedesktop.portal.Request.Response";

/// Ask with a dialog over SIECode's window, and tell `done` what was chosen: nothing when it was
/// cancelled. The window goes on meanwhile, so `done` is called on a thread of its own.
pub fn choose(
    title: &'static str,
    wanted: Wanted,
    done: impl FnOnce(Result<Vec<PathBuf>>) + Send + 'static,
) {
    std::thread::spawn(move || done(ask(title, wanted)));
}

fn ask(title: &str, wanted: Wanted) -> Result<Vec<PathBuf>> {
    let mut bus = Bus::open()?;
    bus.listen(PORTAL, ANSWERED)?;
    let (folder, several, kinds) = match wanted {
        Wanted::Folder => (true, false, Vec::new()),
        Wanted::Files {
            kind,
            patterns,
            several,
        } => (false, several, vec![filter(kind, patterns)]),
    };
    let options = Value::options([
        ("modal", Value::Bool(true)),
        ("directory", Value::Bool(folder)),
        ("multiple", Value::Bool(several)),
        ("filters", Value::Array("(sa(us))".into(), kinds)),
    ]);
    let window =
        super::window::shown().map_or_else(String::new, |window| format!("x11:{window:x}"));
    let asked = bus.call(
        PORTAL,
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.FileChooser.OpenFile",
        &[Value::text(window), Value::text(title), options],
    );
    let asked = asked.map_err(|error| match error.kind() {
        ErrorKind::NotFound => Error::other(
            "The desktop has no dialog for files. Install xdg-desktop-portal and the part of it for your desktop, such as xdg-desktop-portal-gtk.",
        ),
        _ => Error::other(format!("The dialog did not open: {error}")),
    })?;
    let request = asked.first().and_then(Value::as_text).unwrap_or_default();
    let answer = bus.signal(request, ANSWERED)?;
    match answer.as_slice() {
        [Value::Number(0), results] => {
            let chosen = results.named("uris").map_or(&[][..], Value::items);
            let files = chosen.iter().filter_map(Value::as_text);
            let files = files.filter_map(|url| url.strip_prefix("file://"));
            Ok(files.map(unescaped).collect())
        }
        [Value::Number(1), _] => Ok(Vec::new()),
        _ => Err(Error::other("The dialog ended without an answer")),
    }
}

/// A kind of files and its patterns, which here tell large letters from small ones.
fn filter(kind: &str, patterns: &str) -> Value {
    let either = |letter: char| match letter.is_ascii_alphabetic() {
        true => format!(
            "[{}{}]",
            letter.to_ascii_lowercase(),
            letter.to_ascii_uppercase()
        ),
        false => letter.into(),
    };
    let pattern = |pattern: &str| {
        let pattern: String = pattern.chars().map(either).collect();
        Value::Struct(vec![Value::Number(0), Value::text(pattern)])
    };
    let patterns = patterns.split(';').map(pattern).collect();
    Value::Struct(vec![
        Value::text(kind),
        Value::Array("(us)".into(), patterns),
    ])
}
